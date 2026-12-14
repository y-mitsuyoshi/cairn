//! Open-standard MCP Streamable HTTP transport (`127.0.0.1` loopback-only).
//!
//! Security invariants:
//! - Strictly binds to `127.0.0.1:<port>` (NEVER `0.0.0.0` or external interfaces).
//! - Authenticates `POST /mcp`, `GET /mcp`, and `DELETE /mcp` via constant-time Bearer token
//!   verification against an in-memory `SecretString` (never persisted to disk).
//! - Validates `Origin` headers against loopback / `tauri://localhost` only, returning
//!   `403 Forbidden` for external origins (DNS rebinding & CSRF protection).
//! - Enforces a hard `1 MiB` request body cap and clean `CancellationToken` shutdown.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use cairn_core::{CairnError, CairnResult, SecretString};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::server::McpServer;
use crate::{constant_time_eq, McpAuditStatus};

/// Default loopback TCP port for `cairn`'s Streamable HTTP MCP server.
pub const DEFAULT_MCP_HTTP_PORT: u16 = 47321;

/// Maximum request body size accepted by `POST /mcp` (`1 MiB`).
pub const MAX_MCP_HTTP_BODY_BYTES: usize = 1024 * 1024;

/// Maximum concurrent TCP connections / SSE streams accepted by the loopback MCP HTTP server.
pub const MAX_MCP_HTTP_CONCURRENT_CONNECTIONS: usize = 64;

const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(10);
const SSE_PING_INTERVAL: Duration = Duration::from_secs(15);
const MAX_ACTIVE_SESSIONS: usize = 256;

/// Configuration for starting the Streamable HTTP MCP server on `127.0.0.1`.
#[derive(Clone)]
pub struct McpHttpServerConfig {
    /// Loopback port (`0` selects an OS-assigned ephemeral port on `127.0.0.1`).
    pub port: u16,
    /// Shared ephemeral Bearer token slot (zeroized when cleared on stop).
    pub bearer_token: Arc<RwLock<Option<SecretString>>>,
}

/// Handle to a running Streamable HTTP MCP server bound on `127.0.0.1:<port>`.
pub struct McpHttpServerHandle {
    pub bound_addr: SocketAddr,
    pub cancel: CancellationToken,
    pub join_handle: JoinHandle<()>,
}

impl McpHttpServerHandle {
    pub fn endpoint_url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.bound_addr.port())
    }

    pub async fn shutdown(self) {
        self.cancel.cancel();
        let _ = self.join_handle.await;
    }
}

/// Validate an HTTP `Origin` header value against loopback and Tauri desktop origins only.
///
/// Allowed origins:
/// - `http://127.0.0.1` or `http://127.0.0.1:<port>`
/// - `http://localhost` or `http://localhost:<port>`
/// - `http://[::1]` or `http://[::1]:<port>`
/// - `tauri://localhost`
///
/// Rejects any external web origin or spoofing prefix (such as `http://localhost.evil.example`).
pub fn is_allowed_mcp_origin(origin: &str) -> bool {
    let trimmed = origin.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("tauri://localhost") {
        return true;
    }
    let Some(rest) = strip_prefix_ci(trimmed, "http://") else {
        return false;
    };
    if rest.contains('/') || rest.contains('?') || rest.contains('#') || rest.contains('@') {
        return false;
    }
    if let Some(after_host) = strip_prefix_ci(rest, "127.0.0.1") {
        return is_empty_or_valid_port(after_host);
    }
    if let Some(after_host) = strip_prefix_ci(rest, "localhost") {
        return is_empty_or_valid_port(after_host);
    }
    if let Some(after_host) = rest.strip_prefix("[::1]") {
        return is_empty_or_valid_port(after_host);
    }
    false
}

fn strip_prefix_ci<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let head = value.as_bytes().get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix.as_bytes()) {
        value.get(prefix.len()..)
    } else {
        None
    }
}

fn is_empty_or_valid_port(suffix: &str) -> bool {
    if suffix.is_empty() {
        return true;
    }
    let Some(port_str) = suffix.strip_prefix(':') else {
        return false;
    };
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    port_str.parse::<u16>().is_ok_and(|p| p > 0)
}

/// Bind and launch the Streamable HTTP MCP server strictly on `127.0.0.1:<port>`.
pub async fn start_http_server(
    server: Arc<McpServer>,
    config: McpHttpServerConfig,
) -> CairnResult<McpHttpServerHandle> {
    let bind_addr = SocketAddr::from((Ipv4Addr::LOCALHOST, config.port));
    let listener = TcpListener::bind(bind_addr).await.map_err(|err| {
        CairnError::network(format!(
            "failed to bind MCP HTTP server on 127.0.0.1:{}: {err}",
            config.port
        ))
    })?;
    let bound_addr = listener.local_addr().map_err(CairnError::io)?;

    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    let sessions: Arc<RwLock<HashSet<String>>> = Arc::new(RwLock::new(HashSet::new()));
    let conn_semaphore = Arc::new(Semaphore::new(MAX_MCP_HTTP_CONCURRENT_CONNECTIONS));
    let bearer_token = config.bearer_token;

    let join_handle = tokio::spawn(async move {
        loop {
            let accept_res = tokio::select! {
                _ = task_cancel.cancelled() => break,
                res = listener.accept() => res,
            };

            let Ok((mut stream, _peer)) = accept_res else {
                continue;
            };

            let Ok(permit) = Arc::clone(&conn_semaphore).try_acquire_owned() else {
                let mut drain = [0u8; 512];
                let _ =
                    tokio::time::timeout(Duration::from_millis(25), stream.read(&mut drain)).await;
                let _ = write_json_response(
                    &mut stream,
                    503,
                    "Service Unavailable",
                    None,
                    None,
                    "{\"error\":\"MCP HTTP server concurrent connection limit reached\"}",
                )
                .await;
                let _ = stream.shutdown().await;
                continue;
            };

            let conn_server = Arc::clone(&server);
            let conn_token = Arc::clone(&bearer_token);
            let conn_sessions = Arc::clone(&sessions);
            let conn_cancel = task_cancel.clone();

            tokio::spawn(async move {
                let _permit = permit;
                let _ =
                    handle_connection(stream, conn_server, conn_token, conn_sessions, conn_cancel)
                        .await;
            });
        }
    });

    Ok(McpHttpServerHandle {
        bound_addr,
        cancel,
        join_handle,
    })
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

enum HttpParseError {
    BadRequest(&'static str),
    PayloadTooLarge,
    Io,
}

async fn handle_connection(
    mut stream: TcpStream,
    server: Arc<McpServer>,
    bearer_token: Arc<RwLock<Option<SecretString>>>,
    sessions: Arc<RwLock<HashSet<String>>>,
    cancel: CancellationToken,
) -> CairnResult<()> {
    let req = match read_http_request(&mut stream, &cancel).await {
        Ok(Some(r)) => r,
        Ok(None) => return Ok(()),
        Err(HttpParseError::PayloadTooLarge) => {
            write_json_response(
                &mut stream,
                413,
                "Payload Too Large",
                None,
                None,
                "{\"error\":\"Request body exceeds 1 MiB limit\"}",
            )
            .await?;
            return Ok(());
        }
        Err(HttpParseError::BadRequest(msg)) => {
            write_json_response(
                &mut stream,
                400,
                "Bad Request",
                None,
                None,
                &format!("{{\"error\":\"{msg}\"}}"),
            )
            .await?;
            return Ok(());
        }
        Err(HttpParseError::Io) => return Ok(()),
    };

    // Strict Origin validation on EVERY request when Origin header is present.
    let origin_header = req.headers.get("origin").cloned();
    if let Some(origin) = origin_header.as_deref() {
        if !is_allowed_mcp_origin(origin) {
            server.audit_log().record(
                "http/origin_denied",
                None,
                None,
                McpAuditStatus::Denied,
                0,
                "Rejected MCP HTTP request with non-loopback Origin header",
            );
            write_json_response(
                &mut stream,
                403,
                "Forbidden",
                None,
                None,
                "{\"error\":\"Origin not allowed; MCP HTTP server accepts loopback origins only\"}",
            )
            .await?;
            return Ok(());
        }
    }

    let path = req.path.split('?').next().unwrap_or(req.path.as_str());

    if path == "/health" {
        if req.method != "GET" {
            write_json_response(
                &mut stream,
                405,
                "Method Not Allowed",
                origin_header.as_deref(),
                None,
                "{\"error\":\"Method not allowed\"}",
            )
            .await?;
            return Ok(());
        }
        write_json_response(
            &mut stream,
            200,
            "OK",
            origin_header.as_deref(),
            None,
            "{\"status\":\"ok\",\"transport\":\"streamable-http\"}",
        )
        .await?;
        return Ok(());
    }

    if path != "/mcp" {
        write_json_response(
            &mut stream,
            404,
            "Not Found",
            origin_header.as_deref(),
            None,
            "{\"error\":\"Not found\"}",
        )
        .await?;
        return Ok(());
    }

    if req.method == "OPTIONS" {
        write_empty_response(
            &mut stream,
            204,
            "No Content",
            origin_header.as_deref(),
            None,
        )
        .await?;
        return Ok(());
    }

    // All /mcp operations require a valid Bearer token verified in constant time.
    if !verify_bearer_auth(
        req.headers.get("authorization").map(String::as_str),
        &bearer_token,
    ) {
        server.audit_log().record(
            "http/auth_denied",
            None,
            None,
            McpAuditStatus::Denied,
            0,
            "Rejected unauthenticated or invalid Bearer token on /mcp",
        );
        write_unauthorized_response(&mut stream, origin_header.as_deref()).await?;
        return Ok(());
    }

    match req.method.as_str() {
        "POST" => {
            let body_str = match std::str::from_utf8(&req.body) {
                Ok(s) => s,
                Err(_) => {
                    write_json_response(
                        &mut stream,
                        400,
                        "Bad Request",
                        origin_header.as_deref(),
                        None,
                        "{\"error\":\"Request body must be valid UTF-8 JSON\"}",
                    )
                    .await?;
                    return Ok(());
                }
            };

            let session_id = resolve_or_create_session_id(
                req.headers.get("mcp-session-id").map(String::as_str),
                &sessions,
            );

            match server.handle_json_str(body_str).await {
                Some(resp) => {
                    let json_body = serde_json::to_string(&resp)?;
                    write_json_response(
                        &mut stream,
                        200,
                        "OK",
                        origin_header.as_deref(),
                        Some(&session_id),
                        &json_body,
                    )
                    .await?;
                }
                None => {
                    write_empty_response(
                        &mut stream,
                        202,
                        "Accepted",
                        origin_header.as_deref(),
                        Some(&session_id),
                    )
                    .await?;
                }
            }
        }
        "GET" => {
            let session_id = resolve_or_create_session_id(
                req.headers.get("mcp-session-id").map(String::as_str),
                &sessions,
            );
            serve_sse_stream(&mut stream, origin_header.as_deref(), &session_id, cancel).await?;
        }
        "DELETE" => {
            if let Some(sid) = req
                .headers
                .get("mcp-session-id")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                if let Ok(mut guard) = sessions.write() {
                    guard.remove(sid);
                }
            }
            write_empty_response(
                &mut stream,
                204,
                "No Content",
                origin_header.as_deref(),
                None,
            )
            .await?;
        }
        _ => {
            write_json_response(
                &mut stream,
                405,
                "Method Not Allowed",
                origin_header.as_deref(),
                None,
                "{\"error\":\"Method not allowed; use POST, GET, or DELETE on /mcp\"}",
            )
            .await?;
        }
    }

    Ok(())
}

fn verify_bearer_auth(
    auth_header: Option<&str>,
    expected_slot: &Arc<RwLock<Option<SecretString>>>,
) -> bool {
    let Some(raw_header) = auth_header else {
        return false;
    };
    let trimmed = raw_header.trim();
    let Some(token_part) = strip_prefix_ci(trimmed, "Bearer ") else {
        return false;
    };
    let presented = token_part.trim();
    if presented.is_empty() {
        return false;
    }
    let Ok(guard) = expected_slot.read() else {
        return false;
    };
    let Some(expected) = guard.as_ref() else {
        return false;
    };
    constant_time_eq(presented.as_bytes(), expected.expose().as_bytes())
}

fn resolve_or_create_session_id(
    incoming: Option<&str>,
    sessions: &Arc<RwLock<HashSet<String>>>,
) -> String {
    let sid = incoming
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
        .map(str::to_string)
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    if let Ok(mut guard) = sessions.write() {
        if guard.len() >= MAX_ACTIVE_SESSIONS && !guard.contains(&sid) {
            if let Some(first) = guard.iter().next().cloned() {
                guard.remove(&first);
            }
        }
        guard.insert(sid.clone());
    }
    sid
}

async fn read_http_request(
    stream: &mut TcpStream,
    cancel: &CancellationToken,
) -> Result<Option<ParsedHttpRequest>, HttpParseError> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let header_end: usize;

    loop {
        if buf.len() > MAX_HTTP_HEADER_BYTES {
            return Err(HttpParseError::BadRequest("HTTP headers exceed size limit"));
        }

        let read_fut = tokio::time::timeout(HTTP_READ_TIMEOUT, stream.read(&mut chunk));
        let n = tokio::select! {
            _ = cancel.cancelled() => return Ok(None),
            res = read_fut => match res {
                Ok(Ok(n)) => n,
                _ => return Err(HttpParseError::Io),
            }
        };

        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            return Err(HttpParseError::BadRequest("Unexpected EOF in HTTP headers"));
        }

        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_delimiter(&buf) {
            header_end = pos;
            break;
        }
    }

    let header_str = std::str::from_utf8(&buf[..header_end])
        .map_err(|_| HttpParseError::BadRequest("Invalid UTF-8 in HTTP headers"))?;
    let mut lines = header_str.split("\r\n");
    let request_line = lines
        .next()
        .ok_or(HttpParseError::BadRequest("Missing HTTP request line"))?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or(HttpParseError::BadRequest("Missing HTTP method"))?
        .to_ascii_uppercase();
    let path = parts
        .next()
        .ok_or(HttpParseError::BadRequest("Missing HTTP request path"))?
        .to_string();
    let version = parts
        .next()
        .ok_or(HttpParseError::BadRequest("Missing HTTP version"))?;
    if !version.starts_with("HTTP/1.") {
        return Err(HttpParseError::BadRequest("Unsupported HTTP version"));
    }

    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, val)) = line.split_once(':') else {
            return Err(HttpParseError::BadRequest("Malformed HTTP header"));
        };
        headers.insert(name.trim().to_ascii_lowercase(), val.trim().to_string());
    }

    if headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        return Err(HttpParseError::BadRequest(
            "Chunked transfer-encoding is not supported; provide Content-Length",
        ));
    }

    let content_length = match headers.get("content-length") {
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| HttpParseError::BadRequest("Invalid Content-Length header"))?,
        None => 0,
    };

    if content_length > MAX_MCP_HTTP_BODY_BYTES {
        return Err(HttpParseError::PayloadTooLarge);
    }

    let body_start = header_end + 4;
    let mut body = Vec::with_capacity(content_length);
    if body_start < buf.len() {
        let already = &buf[body_start..];
        let take = already.len().min(content_length);
        body.extend_from_slice(&already[..take]);
    }

    while body.len() < content_length {
        let remaining = content_length - body.len();
        let to_read = remaining.min(chunk.len());
        let read_fut = tokio::time::timeout(HTTP_READ_TIMEOUT, stream.read(&mut chunk[..to_read]));
        let n = tokio::select! {
            _ = cancel.cancelled() => return Ok(None),
            res = read_fut => match res {
                Ok(Ok(n)) => n,
                _ => return Err(HttpParseError::Io),
            }
        };
        if n == 0 {
            return Err(HttpParseError::BadRequest("Unexpected EOF in HTTP body"));
        }
        body.extend_from_slice(&chunk[..n]);
    }

    Ok(Some(ParsedHttpRequest {
        method,
        path,
        headers,
        body,
    }))
}

fn find_header_delimiter(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn append_common_headers(out: &mut String, origin: Option<&str>, session_id: Option<&str>) {
    out.push_str("X-Content-Type-Options: nosniff\r\n");
    out.push_str("Cache-Control: no-store\r\n");
    if let Some(orig) = origin {
        out.push_str(&format!("Access-Control-Allow-Origin: {orig}\r\n"));
        out.push_str("Vary: Origin\r\n");
        out.push_str(
            "Access-Control-Allow-Headers: Authorization, Content-Type, Accept, Mcp-Session-Id\r\n",
        );
        out.push_str("Access-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\n");
        out.push_str("Access-Control-Expose-Headers: Mcp-Session-Id\r\n");
    }
    if let Some(sid) = session_id {
        out.push_str(&format!("Mcp-Session-Id: {sid}\r\n"));
    }
}

async fn write_json_response(
    stream: &mut TcpStream,
    status_code: u16,
    reason: &str,
    origin: Option<&str>,
    session_id: Option<&str>,
    body: &str,
) -> CairnResult<()> {
    let mut resp = format!(
        "HTTP/1.1 {status_code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    append_common_headers(&mut resp, origin, session_id);
    resp.push_str("\r\n");
    resp.push_str(body);
    stream
        .write_all(resp.as_bytes())
        .await
        .map_err(CairnError::io)?;
    stream.flush().await.map_err(CairnError::io)?;
    Ok(())
}

async fn write_unauthorized_response(
    stream: &mut TcpStream,
    origin: Option<&str>,
) -> CairnResult<()> {
    let body = "{\"error\":\"Unauthorized; valid Authorization: Bearer <token> required\"}";
    let mut resp = format!(
        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Bearer realm=\"cairn-mcp\"\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    append_common_headers(&mut resp, origin, None);
    resp.push_str("\r\n");
    resp.push_str(body);
    stream
        .write_all(resp.as_bytes())
        .await
        .map_err(CairnError::io)?;
    stream.flush().await.map_err(CairnError::io)?;
    Ok(())
}

async fn write_empty_response(
    stream: &mut TcpStream,
    status_code: u16,
    reason: &str,
    origin: Option<&str>,
    session_id: Option<&str>,
) -> CairnResult<()> {
    let mut resp =
        format!("HTTP/1.1 {status_code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n");
    append_common_headers(&mut resp, origin, session_id);
    resp.push_str("\r\n");
    stream
        .write_all(resp.as_bytes())
        .await
        .map_err(CairnError::io)?;
    stream.flush().await.map_err(CairnError::io)?;
    Ok(())
}

async fn serve_sse_stream(
    stream: &mut TcpStream,
    origin: Option<&str>,
    session_id: &str,
    cancel: CancellationToken,
) -> CairnResult<()> {
    let mut header = String::from(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n",
    );
    header.push_str("X-Content-Type-Options: nosniff\r\n");
    header.push_str(&format!("Mcp-Session-Id: {session_id}\r\n"));
    if let Some(orig) = origin {
        header.push_str(&format!("Access-Control-Allow-Origin: {orig}\r\n"));
        header.push_str("Vary: Origin\r\n");
        header.push_str("Access-Control-Expose-Headers: Mcp-Session-Id\r\n");
    }
    header.push_str("\r\n");
    header.push_str("event: endpoint\ndata: /mcp\n\n: ping\n\n");

    if stream.write_all(header.as_bytes()).await.is_err() || stream.flush().await.is_err() {
        return Ok(());
    }

    let mut ticker = tokio::time::interval(SSE_PING_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Skip immediate first tick since we already sent initial ping.
    ticker.tick().await;

    loop {
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = ticker.tick() => {
                if stream.write_all(b": ping\n\n").await.is_err() || stream.flush().await.is_err() {
                    break;
                }
            }
        }
    }

    Ok(())
}
