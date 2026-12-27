//! Cloud Spanner Sidecar Plugin (`cairn-plugin-spanner`).
//!
//! Runs as an isolated child process communicating with `cairn-plugin-host` via
//! `CRNP` multiplexed stdio framing (`0x01` JSON-RPC 2.0 + `0x02` Apache Arrow IPC).
//!
//! Supports:
//! - Pure-Rust Cloud Spanner REST v1 HTTP/1.1 client (plain HTTP for local Spanner Emulator
//!   and `rustls` + `ring` HTTPS for Google Cloud Spanner — zero OpenSSL, zero `brotli`).
//! - GoogleSQL and PostgreSQL interface dialects on Cloud Spanner.
//! - Read-Only transactions with Stale Read (`exactStaleness` / `readTimestamp`).
//! - Real `INFORMATION_SCHEMA` introspection including Interleaved Tables (`PARENT_TABLE_NAME`).
//! - Concurrent execution with real `driver.cancel` notification cancellation via `CancellationToken`.
//! - Deterministic offline mock mode (`mock://...` or unreachable/omitted emulator in local tests).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex as StdMutex, Once, OnceLock};
use std::time::{Duration, Instant};

use arrow_array::builder::{
    BinaryBuilder, BooleanBuilder, Float32Builder, Float64Builder, Int64Builder, StringBuilder,
};
use arrow_array::{ArrayRef, Int64Array, RecordBatch, StringArray};
use arrow_ipc::writer::StreamWriter;
use arrow_schema::{DataType, Field, Schema};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use cairn_core::driver::TableInfoSummary;
use cairn_core::{
    split_statements, ColumnMeta, ColumnSummary, ForeignKeyMeta, HealthStatus, IndexMeta,
    RelationalSchema, SchemaNamespace, SecretString, SqlDialect, StatementKind, TableMeta,
};
use cairn_plugin_host::{
    encode_arrow_frame_payload, read_frame, write_frame, FrameType, JsonRpcRequest, JsonRpcResponse,
};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::io::{stdin, stdout, Stdout};
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const STREAM_BATCH_ROWS: usize = 4_096;
const HTTP_IO_TIMEOUT: Duration = Duration::from_secs(60);
const DDL_LRO_TIMEOUT: Duration = Duration::from_secs(300);
const DDL_LRO_INITIAL_POLL_DELAY: Duration = Duration::from_millis(100);
const DDL_LRO_MAX_POLL_DELAY: Duration = Duration::from_secs(2);
/// Hard cap on buffered HTTP response size (64 MiB) to prevent OOM DoS (H1).
const MAX_HTTP_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const MAX_GCP_RESOURCE_ID_LEN: usize = 128;

fn validate_gcp_resource_id(label: &str, value: &str) -> Result<(), HttpJsonError> {
    if value.is_empty() || value.len() > MAX_GCP_RESOURCE_ID_LEN {
        return Err(HttpJsonError {
            rpc_code: -32602,
            message: format!("{label} must be 1..={MAX_GCP_RESOURCE_ID_LEN} characters"),
        });
    }
    if value == "." || value == ".." || value.contains("..") {
        return Err(HttpJsonError {
            rpc_code: -32602,
            message: format!("{label} must not contain path traversal segments"),
        });
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(HttpJsonError {
            rpc_code: -32602,
            message: format!(
                "{label} contains invalid characters (allowed: A-Z, a-z, 0-9, ., _, -)"
            ),
        });
    }
    Ok(())
}

fn validate_http_token_no_ctl(label: &str, value: &str) -> Result<(), String> {
    if value
        .bytes()
        .any(|b| b < 0x20 || b == 0x7F || b.is_ascii_whitespace())
    {
        return Err(format!(
            "{label} contains forbidden whitespace or HTTP control characters"
        ));
    }
    Ok(())
}

fn is_google_spanner_official_host(host: &str) -> bool {
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    lower == "spanner.googleapis.com"
        || lower.ends_with(".spanner.googleapis.com")
        || lower == "googleapis.com"
        || lower.ends_with(".googleapis.com")
}

fn validate_spanner_session_name(
    project_id: &str,
    instance_id: &str,
    database_id: &str,
    session_name: &str,
) -> Result<(), HttpJsonError> {
    let expected_prefix =
        format!("projects/{project_id}/instances/{instance_id}/databases/{database_id}/sessions/");
    let Some(suffix) = session_name.strip_prefix(&expected_prefix) else {
        return Err(HttpJsonError {
            rpc_code: -32000,
            message: "Spanner server returned unexpected session_name prefix".to_string(),
        });
    };
    if suffix.is_empty()
        || suffix.len() > 256
        || suffix.contains("..")
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(HttpJsonError {
            rpc_code: -32000,
            message: "Spanner server returned invalid session identifier".to_string(),
        });
    }
    Ok(())
}

fn validate_spanner_operation_name(
    project_id: &str,
    instance_id: &str,
    database_id: &str,
    op_name: &str,
) -> Result<(), HttpJsonError> {
    let expected_prefix = format!(
        "projects/{project_id}/instances/{instance_id}/databases/{database_id}/operations/"
    );
    let Some(suffix) = op_name.strip_prefix(&expected_prefix) else {
        return Err(HttpJsonError {
            rpc_code: -32000,
            message: "Spanner server returned unexpected DDL operation name prefix".to_string(),
        });
    };
    if suffix.is_empty()
        || suffix.len() > 256
        || suffix.contains("..")
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(HttpJsonError {
            rpc_code: -32000,
            message: "Spanner server returned invalid DDL operation identifier".to_string(),
        });
    }
    Ok(())
}

fn extract_spanner_lro_error(op: &serde_json::Value) -> Option<HttpJsonError> {
    let err_obj = op.get("error").filter(|v| !v.is_null())?;
    let grpc_code = err_obj.get("code").and_then(serde_json::Value::as_i64);
    let msg = err_obj
        .get("message")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| err_obj.to_string());
    let rpc_code = match grpc_code {
        Some(1) => -32002,      // CANCELLED
        Some(3) => -32602,      // INVALID_ARGUMENT
        Some(5) => -32004,      // NOT_FOUND
        Some(7 | 16) => -32003, // PERMISSION_DENIED | UNAUTHENTICATED
        _ => -32000,
    };
    Some(HttpJsonError {
        rpc_code,
        message: format!("Spanner DDL operation failed: {msg}"),
    })
}

#[allow(clippy::too_many_arguments)]
async fn wait_for_spanner_lro(
    endpoint: &RestEndpoint,
    project_id: &str,
    instance_id: &str,
    database_id: &str,
    initial_op: serde_json::Value,
    cancel: &CancellationToken,
    timeout: Duration,
    initial_poll_delay: Duration,
    max_poll_delay: Duration,
) -> Result<serde_json::Value, HttpJsonError> {
    if let Some(err) = extract_spanner_lro_error(&initial_op) {
        return Err(err);
    }
    if initial_op.get("done").and_then(serde_json::Value::as_bool) == Some(true) {
        return Ok(initial_op);
    }

    let op_name = initial_op
        .get("name")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| HttpJsonError {
            rpc_code: -32000,
            message: "Spanner DDL operation response missing `name`".to_string(),
        })?
        .to_string();
    validate_spanner_operation_name(project_id, instance_id, database_id, &op_name)?;

    let poll_path = format!("/v1/{op_name}");
    let deadline = Instant::now() + timeout;
    let mut delay = initial_poll_delay.max(Duration::from_millis(1));
    let max_delay = max_poll_delay.max(delay);

    loop {
        if cancel.is_cancelled() {
            return Err(HttpJsonError {
                rpc_code: -32002,
                message: "Spanner DDL operation cancelled".to_string(),
            });
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(HttpJsonError {
                rpc_code: -32000,
                message: format!(
                    "Spanner DDL operation `{op_name}` timed out after {}s",
                    timeout.as_secs()
                ),
            });
        }
        let remaining = deadline.saturating_duration_since(now);
        let sleep_dur = delay.min(remaining);

        tokio::select! {
            () = cancel.cancelled() => {
                return Err(HttpJsonError {
                    rpc_code: -32002,
                    message: "Spanner DDL operation cancelled".to_string(),
                });
            }
            () = tokio::time::sleep(sleep_dur) => {}
        }

        let rem_io = deadline.saturating_duration_since(Instant::now());
        if rem_io.is_zero() {
            return Err(HttpJsonError {
                rpc_code: -32000,
                message: format!(
                    "Spanner DDL operation `{op_name}` timed out after {}s",
                    timeout.as_secs()
                ),
            });
        }

        let polled = http_json_request(
            endpoint.clone(),
            "GET",
            poll_path.clone(),
            None,
            Duration::from_secs(10).min(rem_io),
            HTTP_IO_TIMEOUT.min(rem_io),
            cancel,
        )
        .await?;

        if let Some(err) = extract_spanner_lro_error(&polled) {
            return Err(err);
        }
        if polled.get("done").and_then(serde_json::Value::as_bool) == Some(true) {
            return Ok(polled);
        }

        delay = delay.saturating_mul(2).min(max_delay);
    }
}

static RUSTLS_PROVIDER_INIT: Once = Once::new();
static TLS_CLIENT_CONFIG: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();

fn ensure_rustls_ring_provider() {
    RUSTLS_PROVIDER_INIT.call_once(|| {
        #[allow(deprecated)]
        {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
    });
}

fn deserialize_opt_secret<'de, D>(deserializer: D) -> Result<Option<SecretString>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    Ok(opt.map(SecretString::new))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum SpannerDialect {
    #[default]
    GoogleSql,
    Postgres,
}

impl SpannerDialect {
    fn to_core_dialect(self) -> SqlDialect {
        match self {
            Self::GoogleSql => SqlDialect::SpannerGoogleSql,
            Self::Postgres => SqlDialect::Postgres,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::GoogleSql => "GoogleSQL",
            Self::Postgres => "PostgreSQL",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpannerConnectParams {
    project_id: String,
    instance_id: String,
    database_id: String,
    #[serde(default)]
    dialect: SpannerDialect,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    stale_read_secs: Option<u64>,
    #[serde(default)]
    read_timestamp_rfc3339: Option<String>,
    #[serde(default)]
    emulator_host: Option<String>,
    #[serde(
        default,
        alias = "cloudCredential",
        deserialize_with = "deserialize_opt_secret"
    )]
    access_token: Option<SecretString>,
    #[serde(default)]
    allow_mock_fallback: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecuteParams {
    request_id: String,
    sql: String,
    #[serde(default)]
    read_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExplainParams {
    #[serde(default)]
    request_id: String,
    sql: String,
    #[serde(default)]
    analyze: bool,
    #[serde(default)]
    read_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CancelParams {
    request_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TableDdlParams {
    #[serde(default)]
    namespace: Option<String>,
    table: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetReadOnlyParams {
    read_only: bool,
}

#[derive(Debug, Clone)]
struct RestEndpoint {
    https: bool,
    host: String,
    port: u16,
    base_path: String,
    access_token: Option<SecretString>,
}

impl RestEndpoint {
    fn parse(raw: &str, access_token: Option<SecretString>) -> Result<Self, String> {
        let trimmed = raw.trim().trim_end_matches('/');
        validate_http_token_no_ctl("Spanner endpoint", trimmed)?;

        let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = trimmed.strip_prefix("http://") {
            (false, r)
        } else {
            (false, trimmed)
        };

        let (authority, path_part) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, ""),
        };

        if authority.is_empty() {
            return Err("empty Spanner REST host".to_string());
        }
        if authority.contains('@') || authority.contains('?') || authority.contains('#') {
            return Err("invalid authority syntax in Spanner endpoint".to_string());
        }
        if path_part.contains('?') || path_part.contains('#') || path_part.contains("..") {
            return Err("invalid path syntax in Spanner endpoint".to_string());
        }

        let default_port = if https { 443 } else { 80 };
        let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
            let (ipv6, tail) = stripped
                .split_once(']')
                .ok_or_else(|| "malformed IPv6 host in Spanner endpoint".to_string())?;
            let port = if tail.is_empty() {
                default_port
            } else if let Some(p_str) = tail.strip_prefix(':') {
                p_str
                    .parse::<u16>()
                    .map_err(|_| format!("invalid port `{p_str}` in Spanner endpoint"))?
            } else {
                return Err(format!(
                    "invalid IPv6 host/port syntax `{authority}` in Spanner endpoint"
                ));
            };
            (ipv6.to_string(), port)
        } else if let Some((h, p_str)) = authority.rsplit_once(':') {
            let port = p_str
                .parse::<u16>()
                .map_err(|_| format!("invalid port `{p_str}` in Spanner endpoint"))?;
            (h.to_string(), port)
        } else {
            (authority.to_string(), default_port)
        };

        if host.is_empty() {
            return Err("empty Spanner REST host".to_string());
        }
        validate_http_token_no_ctl("Spanner host", &host)?;

        // H1: Never attach OAuth2 bearer tokens to plaintext HTTP or non-googleapis.com endpoints.
        let safe_token = if https && is_google_spanner_official_host(&host) {
            if let Some(tok) = access_token {
                validate_http_token_no_ctl("Spanner accessToken", tok.expose())?;
                Some(tok)
            } else {
                None
            }
        } else {
            None
        };

        Ok(Self {
            https,
            host,
            port,
            base_path: path_part.trim_end_matches('/').to_string(),
            access_token: safe_token,
        })
    }

    fn host_header(&self) -> String {
        let host_part = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if (self.https && self.port == 443) || (!self.https && self.port == 80) {
            host_part
        } else {
            format!("{host_part}:{}", self.port)
        }
    }
}

#[derive(Debug)]
struct HttpJsonError {
    rpc_code: i64,
    message: String,
}

fn cached_tls_client_config() -> Result<Arc<ClientConfig>, HttpJsonError> {
    let init = TLS_CLIENT_CONFIG.get_or_init(|| {
        ensure_rustls_ring_provider();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut root_store = RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        for cert in rustls_native_certs::load_native_certs().certs {
            let _ = root_store.add(cert);
        }
        let cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS init failed: {e}"))?
            .with_root_certificates(root_store)
            .with_no_client_auth();
        Ok(Arc::new(cfg))
    });
    match init {
        Ok(cfg) => Ok(Arc::clone(cfg)),
        Err(msg) => Err(HttpJsonError {
            rpc_code: -32000,
            message: msg.clone(),
        }),
    }
}

fn decode_chunked_body(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut seen_terminator = false;
    while pos < raw.len() {
        let Some(crlf_rel) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Err("truncated HTTP chunked response (missing chunk size CRLF)".to_string());
        };
        let size_line = std::str::from_utf8(&raw[pos..pos + crlf_rel])
            .map_err(|e| format!("invalid chunked size header: {e}"))?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        if hex_part.is_empty() || hex_part.starts_with('+') {
            return Err(format!("invalid hex chunk size `{hex_part}`"));
        }
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|e| format!("invalid hex chunk size `{hex_part}`: {e}"))?;
        pos += crlf_rel + 2;
        if chunk_len == 0 {
            // Require terminating CRLF (or trailers followed by CRLF CRLF).
            let rem = &raw[pos..];
            if rem.starts_with(b"\r\n") || rem.windows(4).any(|w| w == b"\r\n\r\n") {
                seen_terminator = true;
                break;
            }
            return Err(
                "truncated HTTP chunked response (missing 0-chunk trailer CRLF)".to_string(),
            );
        }
        let end = pos
            .checked_add(chunk_len)
            .ok_or_else(|| "chunked response length overflow".to_string())?;
        let after_crlf = end
            .checked_add(2)
            .ok_or_else(|| "chunked response length overflow".to_string())?;
        if after_crlf > raw.len() {
            return Err("truncated HTTP chunked response body".to_string());
        }
        if out.len().saturating_add(chunk_len) > MAX_HTTP_RESPONSE_BYTES {
            return Err(format!(
                "Spanner HTTP chunked response exceeded {} MiB safety limit",
                MAX_HTTP_RESPONSE_BYTES / (1024 * 1024)
            ));
        }
        out.extend_from_slice(&raw[pos..end]);
        if &raw[end..after_crlf] != b"\r\n" {
            return Err("malformed HTTP chunked body (missing chunk CRLF delimiter)".to_string());
        }
        pos = after_crlf;
    }
    if !seen_terminator {
        return Err("truncated HTTP chunked response (missing 0-length terminator)".to_string());
    }
    Ok(out)
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), HttpJsonError> {
    let mut slice = raw;
    let (status_code, header_str, body_raw) = loop {
        let Some(header_end) = slice.windows(4).position(|w| w == b"\r\n\r\n") else {
            return Err(HttpJsonError {
                rpc_code: -32000,
                message:
                    "malformed HTTP response from Spanner endpoint (missing header terminator)"
                        .to_string(),
            });
        };
        let header_str = std::str::from_utf8(&slice[..header_end]).map_err(|e| HttpJsonError {
            rpc_code: -32000,
            message: format!("invalid UTF-8 in Spanner HTTP headers: {e}"),
        })?;
        let status_line = header_str.lines().next().unwrap_or("");
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| HttpJsonError {
                rpc_code: -32000,
                message: format!("invalid HTTP status line from Spanner: `{status_line}`"),
            })?;
        let rest = &slice[header_end + 4..];
        // Skip interim 1xx responses (e.g. `100 Continue`) and parse the final response block.
        if (100..200).contains(&status_code) {
            slice = rest;
            continue;
        }
        break (status_code, header_str, rest);
    };

    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;
    for line in header_str.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let trimmed_name = name.trim();
        if trimmed_name.eq_ignore_ascii_case("transfer-encoding")
            && value.to_ascii_lowercase().contains("chunked")
        {
            is_chunked = true;
        } else if trimmed_name.eq_ignore_ascii_case("content-length") {
            if let Ok(len) = value.trim().parse::<usize>() {
                content_length = Some(len);
            }
        }
    }

    let body = if is_chunked {
        decode_chunked_body(body_raw).map_err(|msg| HttpJsonError {
            rpc_code: -32000,
            message: msg,
        })?
    } else if let Some(expected) = content_length {
        if expected > MAX_HTTP_RESPONSE_BYTES {
            return Err(HttpJsonError {
                rpc_code: -32000,
                message: format!(
                    "Spanner HTTP response Content-Length ({expected} bytes) exceeds 64 MiB limit"
                ),
            });
        }
        if body_raw.len() < expected {
            return Err(HttpJsonError {
                rpc_code: -32000,
                message: format!(
                    "truncated HTTP response body: expected {expected} bytes, got {}",
                    body_raw.len()
                ),
            });
        }
        body_raw[..expected].to_vec()
    } else {
        if body_raw.len() > MAX_HTTP_RESPONSE_BYTES {
            return Err(HttpJsonError {
                rpc_code: -32000,
                message: "Spanner HTTP response body exceeds 64 MiB limit".to_string(),
            });
        }
        body_raw.to_vec()
    };

    Ok((status_code, body))
}

fn read_http_response_bytes<R: Read>(
    reader: &mut R,
    response_bytes: &mut Vec<u8>,
) -> Result<(), HttpJsonError> {
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                if response_bytes.len().saturating_add(n) > MAX_HTTP_RESPONSE_BYTES {
                    return Err(HttpJsonError {
                        rpc_code: -32000,
                        message: "Spanner HTTP response exceeded 64 MiB safety limit".to_string(),
                    });
                }
                response_bytes.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => {
                // Some TLS servers close TCP cleanly without sending TLS close_notify after
                // delivering the full HTTP response; only accept if HTTP response is complete.
                if !response_bytes.is_empty() && parse_http_response(response_bytes).is_ok() {
                    return Ok(());
                }
                return Err(HttpJsonError {
                    rpc_code: -32000,
                    message: format!("unexpected EOF reading Spanner HTTP response: {e}"),
                });
            }
            Err(e) => {
                return Err(HttpJsonError {
                    rpc_code: -32000,
                    message: format!("I/O error reading Spanner HTTP response: {e}"),
                });
            }
        }
    }
}

#[derive(Clone, Copy)]
struct HttpTimeouts {
    connect: Duration,
    io: Duration,
}

fn http_json_request_blocking(
    endpoint: &RestEndpoint,
    method: &str,
    path: &str,
    body_json: Option<&serde_json::Value>,
    timeouts: HttpTimeouts,
    active_socket: &Arc<StdMutex<Option<TcpStream>>>,
    cancel: &CancellationToken,
) -> Result<serde_json::Value, HttpJsonError> {
    if cancel.is_cancelled() {
        return Err(HttpJsonError {
            rpc_code: -32002,
            message: "Spanner query cancelled".to_string(),
        });
    }

    let addr_display = if endpoint.host.contains(':') {
        format!("[{}]:{}", endpoint.host, endpoint.port)
    } else {
        format!("{}:{}", endpoint.host, endpoint.port)
    };
    let sock_addr = (endpoint.host.as_str(), endpoint.port)
        .to_socket_addrs()
        .map_err(|e| HttpJsonError {
            rpc_code: -32000,
            message: format!("failed resolving Spanner host `{addr_display}`: {e}"),
        })?
        .next()
        .ok_or_else(|| HttpJsonError {
            rpc_code: -32000,
            message: format!("Spanner host `{addr_display}` resolved to no addresses"),
        })?;

    let stream =
        TcpStream::connect_timeout(&sock_addr, timeouts.connect).map_err(|e| HttpJsonError {
            rpc_code: -32000,
            message: format!("failed connecting to Spanner endpoint `{addr_display}`: {e}"),
        })?;
    let _ = stream.set_read_timeout(Some(timeouts.io));
    let _ = stream.set_write_timeout(Some(timeouts.io));

    // Register cloned socket handle so `driver.cancel` can call `shutdown(Both)` immediately.
    if let Ok(cloned) = stream.try_clone() {
        if let Ok(mut guard) = active_socket.lock() {
            *guard = Some(cloned);
        }
    }
    if cancel.is_cancelled() {
        let _ = stream.shutdown(Shutdown::Both);
        if let Ok(mut guard) = active_socket.lock() {
            guard.take();
        }
        return Err(HttpJsonError {
            rpc_code: -32002,
            message: "Spanner query cancelled".to_string(),
        });
    }

    let payload_bytes = match body_json {
        Some(v) => serde_json::to_vec(v).map_err(|e| HttpJsonError {
            rpc_code: -32602,
            message: format!("failed serializing Spanner REST request body: {e}"),
        })?,
        None => Vec::new(),
    };

    let full_path = format!("{}{}", endpoint.base_path, path);
    let host_header = endpoint.host_header();
    validate_http_token_no_ctl("HTTP method", method).map_err(|msg| HttpJsonError {
        rpc_code: -32602,
        message: msg,
    })?;
    validate_http_token_no_ctl("HTTP request path", &full_path).map_err(|msg| HttpJsonError {
        rpc_code: -32602,
        message: msg,
    })?;
    validate_http_token_no_ctl("HTTP Host header", &host_header).map_err(|msg| HttpJsonError {
        rpc_code: -32602,
        message: msg,
    })?;

    let mut req_head = format!(
        "{method} {full_path} HTTP/1.1\r\nHost: {host_header}\r\nAccept: application/json\r\nAccept-Encoding: identity\r\nConnection: close\r\n"
    );
    if endpoint.https && is_google_spanner_official_host(&endpoint.host) {
        if let Some(token) = endpoint
            .access_token
            .as_ref()
            .map(SecretString::expose)
            .filter(|t| !t.trim().is_empty())
        {
            validate_http_token_no_ctl("Authorization token", token).map_err(|msg| {
                HttpJsonError {
                    rpc_code: -32602,
                    message: msg,
                }
            })?;
            let _ = write!(&mut req_head, "Authorization: Bearer {token}\r\n");
        }
    }
    if body_json.is_some() {
        let _ = write!(
            &mut req_head,
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload_bytes.len()
        );
    }
    req_head.push_str("\r\n");

    let mut req_bytes = Vec::with_capacity(req_head.len() + payload_bytes.len());
    req_bytes.extend_from_slice(req_head.as_bytes());
    req_bytes.extend_from_slice(&payload_bytes);

    let mut response_bytes = Vec::new();
    let io_res = if endpoint.https {
        let tls_cfg = cached_tls_client_config()?;
        let server_name =
            ServerName::try_from(endpoint.host.clone()).map_err(|e| HttpJsonError {
                rpc_code: -32000,
                message: format!("invalid TLS server name `{}`: {e}", endpoint.host),
            })?;
        let conn = ClientConnection::new(tls_cfg, server_name).map_err(|e| HttpJsonError {
            rpc_code: -32000,
            message: format!("TLS connection init failed: {e}"),
        })?;
        let mut tls_stream = StreamOwned::new(conn, stream);
        tls_stream
            .write_all(&req_bytes)
            .and_then(|()| tls_stream.flush())
            .map_err(|e| HttpJsonError {
                rpc_code: -32000,
                message: format!("TLS write to Spanner failed: {e}"),
            })?;
        read_http_response_bytes(&mut tls_stream, &mut response_bytes)
    } else {
        let mut plain_stream = stream;
        plain_stream
            .write_all(&req_bytes)
            .and_then(|()| plain_stream.flush())
            .map_err(|e| HttpJsonError {
                rpc_code: -32000,
                message: format!("HTTP write to Spanner failed: {e}"),
            })?;
        read_http_response_bytes(&mut plain_stream, &mut response_bytes)
    };

    if let Ok(mut guard) = active_socket.lock() {
        guard.take();
    }

    if cancel.is_cancelled() {
        return Err(HttpJsonError {
            rpc_code: -32002,
            message: "Spanner query cancelled".to_string(),
        });
    }
    io_res?;

    let (status, body) = parse_http_response(&response_bytes)?;
    if status >= 400 {
        let body_text = String::from_utf8_lossy(&body).into_owned();
        let detail = serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(|m| m.as_str())
                    .map(str::to_string)
            })
            .unwrap_or(body_text);
        let rpc_code = match status {
            401 | 403 => -32003,
            404 => -32004,
            400 => -32602,
            _ => -32000,
        };
        return Err(HttpJsonError {
            rpc_code,
            message: format!("Spanner REST HTTP {status}: {detail}"),
        });
    }

    if body.is_empty() {
        return Ok(serde_json::json!({}));
    }
    serde_json::from_slice(&body).map_err(|e| HttpJsonError {
        rpc_code: -32000,
        message: format!("invalid JSON response from Spanner REST endpoint: {e}"),
    })
}

async fn http_json_request(
    endpoint: RestEndpoint,
    method: &'static str,
    path: String,
    body_json: Option<serde_json::Value>,
    connect_timeout: Duration,
    io_timeout: Duration,
    cancel: &CancellationToken,
) -> Result<serde_json::Value, HttpJsonError> {
    if cancel.is_cancelled() {
        return Err(HttpJsonError {
            rpc_code: -32002,
            message: "Spanner query cancelled".to_string(),
        });
    }
    let active_socket: Arc<StdMutex<Option<TcpStream>>> = Arc::new(StdMutex::new(None));
    let sock_for_worker = Arc::clone(&active_socket);
    let cancel_for_worker = cancel.clone();
    let timeouts = HttpTimeouts {
        connect: connect_timeout,
        io: io_timeout,
    };
    let handle = tokio::task::spawn_blocking(move || {
        http_json_request_blocking(
            &endpoint,
            method,
            &path,
            body_json.as_ref(),
            timeouts,
            &sock_for_worker,
            &cancel_for_worker,
        )
    });

    tokio::select! {
        () = cancel.cancelled() => {
            // Immediately close the underlying TCP socket so the blocking worker exits cleanly.
            if let Ok(mut guard) = active_socket.lock() {
                if let Some(sock) = guard.take() {
                    let _ = sock.shutdown(Shutdown::Both);
                }
            }
            Err(HttpJsonError {
                rpc_code: -32002,
                message: "Spanner query cancelled".to_string(),
            })
        }
        join_res = handle => {
            match join_res {
                Ok(inner) => inner,
                Err(e) => Err(HttpJsonError {
                    rpc_code: -32000,
                    message: format!("Spanner REST worker failed: {e}"),
                }),
            }
        }
    }
}

#[derive(Debug, Clone)]
enum RestExecKind {
    Read,
    Write,
    Ddl(Vec<String>),
}

#[derive(Debug, Clone)]
struct RestSessionState {
    endpoint: RestEndpoint,
    session_name: String,
}

#[derive(Debug, Clone)]
enum SessionBackend {
    Rest(RestSessionState),
    Mock {
        singers: Vec<(i64, String, String)>,
        albums: Vec<(i64, i64, String)>,
    },
}

#[derive(Debug, Clone)]
struct SpannerSession {
    config: SpannerConnectParams,
    backend: SessionBackend,
}

impl SpannerSession {
    fn new_mock(config: SpannerConnectParams) -> Self {
        Self {
            config,
            backend: SessionBackend::Mock {
                singers: vec![
                    (1, "Elena".to_string(), "Vance".to_string()),
                    (
                        9_007_199_254_740_993,
                        "Kenji".to_string(),
                        "Sato".to_string(),
                    ),
                    (3, "Amara".to_string(), "Okafor".to_string()),
                ],
                albums: vec![
                    (1, 10, "Northern Lights".to_string()),
                    (9_007_199_254_740_993, 20, "Kyoto Echoes".to_string()),
                ],
            },
        }
    }

    async fn connect(config: SpannerConnectParams) -> Result<Self, HttpJsonError> {
        validate_gcp_resource_id("projectId", &config.project_id)?;
        validate_gcp_resource_id("instanceId", &config.instance_id)?;
        validate_gcp_resource_id("databaseId", &config.database_id)?;

        let emu_raw = config
            .emulator_host
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let has_token = config
            .access_token
            .as_ref()
            .is_some_and(|t| !t.expose().trim().is_empty());

        let endpoint_opt = match emu_raw {
            Some(h) if h.starts_with("mock://") => None,
            Some(h) => {
                let ep = RestEndpoint::parse(h, config.access_token.clone()).map_err(|msg| {
                    HttpJsonError {
                        rpc_code: -32602,
                        message: msg,
                    }
                })?;
                Some(ep)
            }
            None => {
                if has_token {
                    let ep = RestEndpoint::parse(
                        "https://spanner.googleapis.com",
                        config.access_token.clone(),
                    )
                    .map_err(|msg| HttpJsonError {
                        rpc_code: -32602,
                        message: msg,
                    })?;
                    Some(ep)
                } else if config.allow_mock_fallback {
                    None
                } else {
                    return Err(HttpJsonError {
                        rpc_code: -32003,
                        message: "Cloud Spanner requires an OAuth2 access token (`accessToken` / Cloud Credential), or set `emulatorHost` (e.g. `http://127.0.0.1:9020` or `mock://local`)".to_string(),
                    });
                }
            }
        };

        let Some(endpoint) = endpoint_opt else {
            return Ok(Self::new_mock(config));
        };

        let create_path = format!(
            "/v1/projects/{}/instances/{}/databases/{}/sessions",
            config.project_id, config.instance_id, config.database_id
        );
        let cancel = CancellationToken::new();

        match http_json_request(
            endpoint.clone(),
            "POST",
            create_path,
            Some(serde_json::json!({})),
            Duration::from_secs(10),
            HTTP_IO_TIMEOUT,
            &cancel,
        )
        .await
        {
            Ok(resp) => {
                let session_name = resp
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .ok_or_else(|| HttpJsonError {
                        rpc_code: -32000,
                        message: "Spanner REST sessions.create response missing `name`".to_string(),
                    })?;
                validate_spanner_session_name(
                    &config.project_id,
                    &config.instance_id,
                    &config.database_id,
                    &session_name,
                )?;
                Ok(Self {
                    config,
                    backend: SessionBackend::Rest(RestSessionState {
                        endpoint,
                        session_name,
                    }),
                })
            }
            Err(_) if config.allow_mock_fallback => Ok(Self::new_mock(config)),
            Err(err) => Err(err),
        }
    }

    fn read_only_transaction_options(&self) -> serde_json::Value {
        if let Some(secs) = self.config.stale_read_secs {
            serde_json::json!({
                "singleUse": {
                    "readOnly": {
                        "exactStaleness": format!("{secs}s")
                    }
                }
            })
        } else if let Some(ts) = self
            .config
            .read_timestamp_rfc3339
            .as_deref()
            .filter(|t| !t.trim().is_empty())
        {
            serde_json::json!({
                "singleUse": {
                    "readOnly": {
                        "readTimestamp": ts
                    }
                }
            })
        } else {
            serde_json::json!({
                "singleUse": {
                    "readOnly": {
                        "strong": true
                    }
                }
            })
        }
    }

    async fn ping(&self, cancel: &CancellationToken) -> Result<HealthStatus, HttpJsonError> {
        let started = Instant::now();
        let mode_label = match &self.backend {
            SessionBackend::Rest(rest) => {
                let path = format!("/v1/{}:executeSql", rest.session_name);
                let body = serde_json::json!({
                    "sql": "SELECT 1",
                    "transaction": self.read_only_transaction_options(),
                });
                let _ = http_json_request(
                    rest.endpoint.clone(),
                    "POST",
                    path,
                    Some(body),
                    Duration::from_secs(10),
                    Duration::from_secs(15),
                    cancel,
                )
                .await?;
                "rest-v1"
            }
            SessionBackend::Mock { .. } => "mock",
        };

        let stale_detail = if let Some(secs) = self.config.stale_read_secs {
            format!("stale_read={secs}s")
        } else if let Some(ts) = &self.config.read_timestamp_rfc3339 {
            format!("read_timestamp={ts}")
        } else {
            "strong_read".to_string()
        };
        let emu_tag = self
            .config
            .emulator_host
            .as_deref()
            .map(|h| format!(", emulator={h}"))
            .unwrap_or_default();

        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
            server_version: Some(format!(
                "Cloud Spanner ({}{emu_tag})",
                self.config.dialect.as_str()
            )),
            detail: Some(format!(
                "{}, {}, {mode_label}",
                if self.config.read_only {
                    "read-only"
                } else {
                    "read-write"
                },
                stale_detail
            )),
        })
    }

    async fn introspect(
        &self,
        cancel: &CancellationToken,
    ) -> Result<RelationalSchema, HttpJsonError> {
        match &self.backend {
            SessionBackend::Mock { .. } => Ok(self.introspect_mock()),
            SessionBackend::Rest(rest) => self.introspect_rest(rest, cancel).await,
        }
    }

    fn introspect_mock(&self) -> RelationalSchema {
        let singers_table = TableMeta {
            name: "Singers".to_string(),
            kind: "table".to_string(),
            columns: vec![
                ColumnMeta {
                    name: "SingerId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                    is_primary_key: true,
                    default_expr: None,
                },
                ColumnMeta {
                    name: "FirstName".to_string(),
                    data_type: "STRING(1024)".to_string(),
                    nullable: true,
                    is_primary_key: false,
                    default_expr: None,
                },
                ColumnMeta {
                    name: "LastName".to_string(),
                    data_type: "STRING(1024)".to_string(),
                    nullable: true,
                    is_primary_key: false,
                    default_expr: None,
                },
            ],
            indexes: vec![IndexMeta {
                name: "PRIMARY_KEY".to_string(),
                columns: vec!["SingerId".to_string()],
                unique: true,
            }],
            foreign_keys: Vec::new(),
            parent_table: None,
        };

        let albums_table = TableMeta {
            name: "Albums".to_string(),
            kind: "interleaved_table(parent=Singers)".to_string(),
            columns: vec![
                ColumnMeta {
                    name: "SingerId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                    is_primary_key: true,
                    default_expr: None,
                },
                ColumnMeta {
                    name: "AlbumId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                    is_primary_key: true,
                    default_expr: None,
                },
                ColumnMeta {
                    name: "AlbumTitle".to_string(),
                    data_type: "STRING(MAX)".to_string(),
                    nullable: true,
                    is_primary_key: false,
                    default_expr: None,
                },
            ],
            indexes: vec![IndexMeta {
                name: "PRIMARY_KEY".to_string(),
                columns: vec!["SingerId".to_string(), "AlbumId".to_string()],
                unique: true,
            }],
            foreign_keys: vec![ForeignKeyMeta {
                name: "INTERLEAVE_Singers".to_string(),
                columns: vec!["SingerId".to_string()],
                referenced_table: "Singers".to_string(),
                referenced_columns: vec!["SingerId".to_string()],
            }],
            parent_table: Some("Singers".to_string()),
        };

        RelationalSchema {
            namespaces: vec![SchemaNamespace {
                name: format!(
                    "{}/{}/{}",
                    self.config.project_id, self.config.instance_id, self.config.database_id
                ),
                tables: vec![singers_table, albums_table],
            }],
        }
    }

    async fn rest_query_rows(
        &self,
        rest: &RestSessionState,
        sql: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<Vec<serde_json::Value>>, HttpJsonError> {
        let path = format!("/v1/{}:executeSql", rest.session_name);
        let body = serde_json::json!({
            "sql": sql,
            "transaction": self.read_only_transaction_options(),
        });
        let resp = http_json_request(
            rest.endpoint.clone(),
            "POST",
            path,
            Some(body),
            Duration::from_secs(10),
            HTTP_IO_TIMEOUT,
            cancel,
        )
        .await?;
        let mut out = Vec::new();
        if let Some(rows) = resp.get("rows").and_then(|v| v.as_array()) {
            for r in rows {
                if let Some(cells) = r.as_array() {
                    out.push(cells.clone());
                }
            }
        }
        Ok(out)
    }

    async fn introspect_rest(
        &self,
        rest: &RestSessionState,
        cancel: &CancellationToken,
    ) -> Result<RelationalSchema, HttpJsonError> {
        let schema_filter = match self.config.dialect {
            SpannerDialect::GoogleSql => "TABLE_SCHEMA = ''",
            SpannerDialect::Postgres => "table_schema = 'public'",
        };

        let tables_sql = format!(
            "SELECT TABLE_NAME, TABLE_TYPE, PARENT_TABLE_NAME \
             FROM INFORMATION_SCHEMA.TABLES \
             WHERE {schema_filter} \
             ORDER BY TABLE_NAME"
        );
        let table_rows = self.rest_query_rows(rest, &tables_sql, cancel).await?;

        let cols_sql = format!(
            "SELECT TABLE_NAME, COLUMN_NAME, SPANNER_TYPE, IS_NULLABLE, COLUMN_DEFAULT \
             FROM INFORMATION_SCHEMA.COLUMNS \
             WHERE {schema_filter} \
             ORDER BY TABLE_NAME, ORDINAL_POSITION"
        );
        let col_rows = self.rest_query_rows(rest, &cols_sql, cancel).await?;

        let idx_sql = format!(
            "SELECT i.TABLE_NAME, i.INDEX_NAME, i.IS_UNIQUE, ic.COLUMN_NAME \
             FROM INFORMATION_SCHEMA.INDEXES i \
             JOIN INFORMATION_SCHEMA.INDEX_COLUMNS ic \
               ON ic.TABLE_SCHEMA = i.TABLE_SCHEMA \
              AND ic.TABLE_NAME = i.TABLE_NAME \
              AND ic.INDEX_NAME = i.INDEX_NAME \
             WHERE i.{schema_filter} \
             ORDER BY i.TABLE_NAME, i.INDEX_NAME, ic.ORDINAL_POSITION"
        );
        let idx_rows = self
            .rest_query_rows(rest, &idx_sql, cancel)
            .await
            .unwrap_or_default();

        let mut pk_cols: HashMap<String, Vec<String>> = HashMap::new();
        let mut idx_by_table: HashMap<String, HashMap<String, (bool, Vec<String>)>> =
            HashMap::new();
        for r in idx_rows {
            let tname = json_cell_str(r.first()).unwrap_or_default();
            let iname = json_cell_str(r.get(1)).unwrap_or_default();
            let unique = match r.get(2) {
                Some(serde_json::Value::Bool(b)) => *b,
                Some(serde_json::Value::String(s)) => {
                    s.eq_ignore_ascii_case("YES")
                        || s.eq_ignore_ascii_case("TRUE")
                        || s.eq_ignore_ascii_case("T")
                }
                _ => false,
            } || iname == "PRIMARY_KEY";
            let cname = json_cell_str(r.get(3)).unwrap_or_default();
            if iname == "PRIMARY_KEY" {
                pk_cols
                    .entry(tname.clone())
                    .or_default()
                    .push(cname.clone());
            }
            let entry = idx_by_table
                .entry(tname)
                .or_default()
                .entry(iname)
                .or_insert_with(|| (unique, Vec::new()));
            entry.1.push(cname);
        }

        let mut cols_by_table: HashMap<String, Vec<ColumnMeta>> = HashMap::new();
        for r in col_rows {
            let tname = json_cell_str(r.first()).unwrap_or_default();
            let cname = json_cell_str(r.get(1)).unwrap_or_default();
            let dtype = json_cell_str(r.get(2)).unwrap_or_else(|| "STRING".to_string());
            let nullable = json_cell_str(r.get(3))
                .map(|s| s.eq_ignore_ascii_case("YES"))
                .unwrap_or(true);
            let default_expr = json_cell_str(r.get(4));
            let is_primary_key = pk_cols
                .get(&tname)
                .is_some_and(|pks| pks.iter().any(|pk| pk == &cname));
            cols_by_table.entry(tname).or_default().push(ColumnMeta {
                name: cname,
                data_type: dtype,
                nullable,
                is_primary_key,
                default_expr,
            });
        }

        let mut tables = Vec::with_capacity(table_rows.len());
        for r in table_rows {
            let tname = json_cell_str(r.first()).unwrap_or_default();
            let ttype = json_cell_str(r.get(1)).unwrap_or_else(|| "BASE TABLE".to_string());
            let parent = json_cell_str(r.get(2)).filter(|p| !p.trim().is_empty());

            let kind = if let Some(ref parent_name) = parent {
                format!("interleaved_table(parent={parent_name})")
            } else if ttype.to_ascii_uppercase().contains("VIEW") {
                "view".to_string()
            } else {
                "table".to_string()
            };

            let columns = cols_by_table.remove(&tname).unwrap_or_default();
            let mut indexes: Vec<IndexMeta> = idx_by_table
                .remove(&tname)
                .map(|m| {
                    m.into_iter()
                        .map(|(name, (unique, columns))| IndexMeta {
                            name,
                            columns,
                            unique,
                        })
                        .collect()
                })
                .unwrap_or_default();
            indexes.sort_by(|a, b| a.name.cmp(&b.name));

            let mut foreign_keys = Vec::new();
            if let Some(ref parent_name) = parent {
                let shared_pks: Vec<String> = columns
                    .iter()
                    .filter(|c| c.is_primary_key)
                    .take(1)
                    .map(|c| c.name.clone())
                    .collect();
                if !shared_pks.is_empty() {
                    foreign_keys.push(ForeignKeyMeta {
                        name: format!("INTERLEAVE_{parent_name}"),
                        columns: shared_pks.clone(),
                        referenced_table: parent_name.clone(),
                        referenced_columns: shared_pks,
                    });
                }
            }

            tables.push(TableMeta {
                name: tname,
                kind,
                columns,
                indexes,
                foreign_keys,
                parent_table: parent,
            });
        }

        Ok(RelationalSchema {
            namespaces: vec![SchemaNamespace {
                name: format!(
                    "{}/{}/{}",
                    self.config.project_id, self.config.instance_id, self.config.database_id
                ),
                tables,
            }],
        })
    }

    async fn table_ddl(
        &self,
        _namespace: Option<&str>,
        table: &str,
        cancel: &CancellationToken,
    ) -> Result<String, HttpJsonError> {
        let schema = self.introspect(cancel).await?;
        let found = schema
            .namespaces
            .into_iter()
            .flat_map(|ns| ns.tables)
            .find(|t| t.name.eq_ignore_ascii_case(table));
        let Some(tbl) = found else {
            return Err(HttpJsonError {
                rpc_code: -32004,
                message: format!("Spanner table `{table}` not found"),
            });
        };

        let is_pg = self.config.dialect == SpannerDialect::Postgres;
        let quote_ident = |ident: &str| -> String {
            if is_pg {
                format!("\"{}\"", ident.replace('"', "\"\""))
            } else {
                format!("`{}`", ident.replace('`', "``"))
            }
        };

        let mut col_lines = Vec::with_capacity(tbl.columns.len());
        let mut pks = Vec::new();
        for col in &tbl.columns {
            if col.is_primary_key {
                pks.push(quote_ident(&col.name));
            }
            let mut line = format!("  {} {}", quote_ident(&col.name), col.data_type);
            if !col.nullable {
                line.push_str(" NOT NULL");
            }
            if let Some(def) = &col.default_expr {
                if is_pg {
                    let _ = write!(&mut line, " DEFAULT {def}");
                } else {
                    let _ = write!(&mut line, " DEFAULT ({def})");
                }
            }
            col_lines.push(line);
        }

        let mut ddl = if is_pg {
            if !pks.is_empty() {
                col_lines.push(format!("  PRIMARY KEY ({})", pks.join(", ")));
            }
            format!(
                "CREATE TABLE {} (\n{}\n)",
                quote_ident(&tbl.name),
                col_lines.join(",\n"),
            )
        } else {
            format!(
                "CREATE TABLE {} (\n{}\n) PRIMARY KEY ({})",
                quote_ident(&tbl.name),
                col_lines.join(",\n"),
                pks.join(", ")
            )
        };
        if let Some(parent) = tbl.parent_table.as_deref().or_else(|| {
            tbl.kind
                .strip_prefix("interleaved_table(parent=")
                .and_then(|r| r.strip_suffix(')'))
        }) {
            if is_pg {
                let _ = write!(
                    &mut ddl,
                    " INTERLEAVE IN PARENT {} ON DELETE CASCADE",
                    quote_ident(parent)
                );
            } else {
                let _ = write!(
                    &mut ddl,
                    ",\n  INTERLEAVE IN PARENT {} ON DELETE CASCADE",
                    quote_ident(parent)
                );
            }
        }
        ddl.push(';');
        Ok(ddl)
    }

    async fn table_info(
        &self,
        namespace: Option<&str>,
        table: &str,
        cancel: &CancellationToken,
    ) -> Result<TableInfoSummary, HttpJsonError> {
        let schema = self.introspect(cancel).await?;
        let default_ns = schema.namespaces.first().map(|ns| ns.name.clone());
        let found = schema
            .namespaces
            .into_iter()
            .flat_map(|ns| ns.tables)
            .find(|t| t.name.eq_ignore_ascii_case(table));
        let Some(tbl) = found else {
            return Err(HttpJsonError {
                rpc_code: -32004,
                message: format!("Spanner table `{table}` not found"),
            });
        };

        let exact_row_count = match &self.backend {
            SessionBackend::Mock { singers, albums } => {
                if tbl.name.eq_ignore_ascii_case("Albums") {
                    Some(albums.len() as u64)
                } else if tbl.name.eq_ignore_ascii_case("Singers") {
                    Some(singers.len() as u64)
                } else {
                    Some(0)
                }
            }
            SessionBackend::Rest(rest) => {
                let quoted = match self.config.dialect {
                    SpannerDialect::GoogleSql => format!("`{}`", tbl.name.replace('`', "``")),
                    SpannerDialect::Postgres => format!("\"{}\"", tbl.name.replace('"', "\"\"")),
                };
                let count_sql = format!("SELECT COUNT(*) FROM {quoted}");
                self.rest_query_rows(rest, &count_sql, cancel)
                    .await
                    .ok()
                    .and_then(|rows| rows.first().and_then(|r| json_cell_str(r.first())))
                    .and_then(|s| s.parse::<u64>().ok())
            }
        };

        let ddl = self.table_ddl(namespace, &tbl.name, cancel).await.ok();
        let parent_table = tbl.parent_table.clone().or_else(|| {
            tbl.kind
                .strip_prefix("interleaved_table(parent=")
                .and_then(|r| r.strip_suffix(')'))
                .map(str::to_string)
        });
        let table_type = if parent_table.is_some() {
            "interleaved_table".to_string()
        } else {
            tbl.kind.clone()
        };

        Ok(TableInfoSummary {
            table_name: tbl.name,
            namespace: namespace
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or(default_ns),
            table_type,
            exact_row_count,
            data_size_bytes: None,
            index_size_bytes: None,
            total_size_bytes: None,
            engine_name: Some(format!("Cloud Spanner ({})", self.config.dialect.as_str())),
            collation: None,
            comment: None,
            parent_table,
            ddl,
        })
    }

    async fn execute_rest(
        &self,
        rest: &RestSessionState,
        sql: &str,
        exec_kind: RestExecKind,
        req_uuid: Uuid,
        writer: &Arc<AsyncMutex<Stdout>>,
        cancel: &CancellationToken,
    ) -> Result<serde_json::Value, HttpJsonError> {
        if let RestExecKind::Ddl(ddl_statements) = exec_kind {
            let ddl_path = format!(
                "/v1/projects/{}/instances/{}/databases/{}/ddl",
                self.config.project_id, self.config.instance_id, self.config.database_id
            );
            let initial_op = http_json_request(
                rest.endpoint.clone(),
                "PATCH",
                ddl_path,
                Some(serde_json::json!({ "statements": ddl_statements })),
                Duration::from_secs(10),
                HTTP_IO_TIMEOUT,
                cancel,
            )
            .await?;

            let _completed_op = wait_for_spanner_lro(
                &rest.endpoint,
                &self.config.project_id,
                &self.config.instance_id,
                &self.config.database_id,
                initial_op,
                cancel,
                DDL_LRO_TIMEOUT,
                DDL_LRO_INITIAL_POLL_DELAY,
                DDL_LRO_MAX_POLL_DELAY,
            )
            .await?;

            return Ok(serde_json::json!({
                "is_result_set": false,
                "rows_affected": 0,
                "columns": []
            }));
        }

        if matches!(exec_kind, RestExecKind::Write) {
            let begin_path = format!("/v1/{}:beginTransaction", rest.session_name);
            let begin_resp = http_json_request(
                rest.endpoint.clone(),
                "POST",
                begin_path,
                Some(serde_json::json!({ "options": { "readWrite": {} } })),
                Duration::from_secs(10),
                HTTP_IO_TIMEOUT,
                cancel,
            )
            .await?;
            let tx_id = begin_resp
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .ok_or_else(|| HttpJsonError {
                    rpc_code: -32000,
                    message: "Spanner beginTransaction response missing `id`".to_string(),
                })?;

            let exec_path = format!("/v1/{}:executeSql", rest.session_name);
            let exec_res = http_json_request(
                rest.endpoint.clone(),
                "POST",
                exec_path,
                Some(serde_json::json!({
                    "sql": sql,
                    "transaction": { "id": tx_id },
                })),
                Duration::from_secs(10),
                HTTP_IO_TIMEOUT,
                cancel,
            )
            .await;

            let exec_val = match exec_res {
                Ok(v) => v,
                Err(err) => {
                    let rb_path = format!("/v1/{}:rollback", rest.session_name);
                    let rb_cancel = CancellationToken::new();
                    let _ = http_json_request(
                        rest.endpoint.clone(),
                        "POST",
                        rb_path,
                        Some(serde_json::json!({ "transactionId": tx_id })),
                        Duration::from_secs(5),
                        Duration::from_secs(5),
                        &rb_cancel,
                    )
                    .await;
                    return Err(err);
                }
            };

            let commit_path = format!("/v1/{}:commit", rest.session_name);
            let _ = http_json_request(
                rest.endpoint.clone(),
                "POST",
                commit_path,
                Some(serde_json::json!({ "transactionId": tx_id })),
                Duration::from_secs(10),
                HTTP_IO_TIMEOUT,
                cancel,
            )
            .await?;

            let rows_affected = exec_val
                .get("stats")
                .and_then(|s| {
                    s.get("rowCountExact")
                        .or_else(|| s.get("rowCountLowerBound"))
                })
                .and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
                })
                .unwrap_or(0);

            return Ok(serde_json::json!({
                "is_result_set": false,
                "rows_affected": rows_affected,
                "columns": []
            }));
        }

        let exec_path = format!("/v1/{}:executeSql", rest.session_name);
        let resp = http_json_request(
            rest.endpoint.clone(),
            "POST",
            exec_path,
            Some(serde_json::json!({
                "sql": sql,
                "transaction": self.read_only_transaction_options(),
            })),
            Duration::from_secs(10),
            HTTP_IO_TIMEOUT,
            cancel,
        )
        .await?;

        let (schema, columns, spanner_codes) = parse_spanner_rest_schema(&resp);
        let rows = resp
            .get("rows")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        for chunk in rows.chunks(STREAM_BATCH_ROWS) {
            if cancel.is_cancelled() {
                return Err(HttpJsonError {
                    rpc_code: -32002,
                    message: "Spanner query cancelled".to_string(),
                });
            }
            let arrow_bytes = build_spanner_rest_arrow_chunk(&schema, &spanner_codes, chunk)
                .map_err(|msg| HttpJsonError {
                    rpc_code: -32000,
                    message: msg,
                })?;
            let payload = encode_arrow_frame_payload(req_uuid, &arrow_bytes);
            let mut w = writer.lock().await;
            write_frame(&mut *w, FrameType::ArrowIpc, &payload)
                .await
                .map_err(|e| HttpJsonError {
                    rpc_code: -32000,
                    message: e.to_string(),
                })?;
        }

        Ok(serde_json::json!({
            "is_result_set": true,
            "columns": columns,
            "rows_affected": 0
        }))
    }

    fn execute_mock_to_arrow(
        singers: &[(i64, String, String)],
        albums: &[(i64, i64, String)],
        sql: &str,
    ) -> Result<(Option<Vec<u8>>, Vec<ColumnSummary>), String> {
        let lower = sql.to_ascii_lowercase();
        let force_empty = lower.contains("where 1 = 0")
            || lower.contains("where 1=0")
            || lower.contains("limit 0");

        let (schema, batch_opt, columns) = if lower.contains("albums") {
            let schema = Arc::new(Schema::new(vec![
                Field::new("SingerId", DataType::Int64, false),
                Field::new("AlbumId", DataType::Int64, false),
                Field::new("AlbumTitle", DataType::Utf8, false),
            ]));
            let cols = vec![
                ColumnSummary {
                    name: "SingerId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                },
                ColumnSummary {
                    name: "AlbumId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                },
                ColumnSummary {
                    name: "AlbumTitle".to_string(),
                    data_type: "STRING".to_string(),
                    nullable: false,
                },
            ];
            let batch_opt = if force_empty {
                None
            } else {
                let sids: Vec<i64> = albums.iter().map(|r| r.0).collect();
                let aids: Vec<i64> = albums.iter().map(|r| r.1).collect();
                let titles: Vec<String> = albums.iter().map(|r| r.2.clone()).collect();
                Some(
                    RecordBatch::try_new(
                        Arc::clone(&schema),
                        vec![
                            Arc::new(Int64Array::from(sids)),
                            Arc::new(Int64Array::from(aids)),
                            Arc::new(StringArray::from(titles)),
                        ],
                    )
                    .map_err(|e| e.to_string())?,
                )
            };
            (schema, batch_opt, cols)
        } else {
            let schema = Arc::new(Schema::new(vec![
                Field::new("SingerId", DataType::Int64, false),
                Field::new("FirstName", DataType::Utf8, false),
                Field::new("LastName", DataType::Utf8, false),
            ]));
            let cols = vec![
                ColumnSummary {
                    name: "SingerId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                },
                ColumnSummary {
                    name: "FirstName".to_string(),
                    data_type: "STRING".to_string(),
                    nullable: false,
                },
                ColumnSummary {
                    name: "LastName".to_string(),
                    data_type: "STRING".to_string(),
                    nullable: false,
                },
            ];
            let batch_opt = if force_empty {
                None
            } else {
                let ids: Vec<i64> = singers.iter().map(|r| r.0).collect();
                let firsts: Vec<String> = singers.iter().map(|r| r.1.clone()).collect();
                let lasts: Vec<String> = singers.iter().map(|r| r.2.clone()).collect();
                Some(
                    RecordBatch::try_new(
                        Arc::clone(&schema),
                        vec![
                            Arc::new(Int64Array::from(ids)),
                            Arc::new(StringArray::from(firsts)),
                            Arc::new(StringArray::from(lasts)),
                        ],
                    )
                    .map_err(|e| e.to_string())?,
                )
            };
            (schema, batch_opt, cols)
        };

        let Some(batch) = batch_opt else {
            return Ok((None, columns));
        };

        let mut bytes = Vec::new();
        let mut writer = StreamWriter::try_new(&mut bytes, &schema).map_err(|e| e.to_string())?;
        writer.write(&batch).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
        drop(writer);
        Ok((Some(bytes), columns))
    }

    async fn explain(
        &self,
        sql: &str,
        analyze: bool,
        cancel: &CancellationToken,
    ) -> Result<serde_json::Value, HttpJsonError> {
        let cleaned = strip_spanner_explain_prefix(sql);
        let query_mode = if analyze { "PROFILE" } else { "PLAN" };
        match &self.backend {
            SessionBackend::Rest(rest) => {
                let path = format!("/v1/{}:executeSql", rest.session_name);
                let resp = http_json_request(
                    rest.endpoint.clone(),
                    "POST",
                    path,
                    Some(serde_json::json!({
                        "sql": cleaned,
                        "queryMode": query_mode,
                        "transaction": self.read_only_transaction_options(),
                    })),
                    Duration::from_secs(10),
                    HTTP_IO_TIMEOUT,
                    cancel,
                )
                .await?;
                // Cloud Spanner REST v1 returns `stats.queryPlan` & `stats.queryStats`; normalize
                // to top-level `queryPlan` & `queryStats` expected by `parse_spanner_explain_json`.
                if let Some(stats) = resp.get("stats").and_then(serde_json::Value::as_object) {
                    if let Some(qp) = stats.get("queryPlan") {
                        let mut normalized = serde_json::Map::new();
                        normalized.insert("queryPlan".to_string(), qp.clone());
                        if let Some(qs) = stats.get("queryStats") {
                            normalized.insert("queryStats".to_string(), qs.clone());
                        }
                        return Ok(serde_json::Value::Object(normalized));
                    }
                }
                Ok(resp)
            }
            SessionBackend::Mock { singers, albums } => {
                let is_albums = cleaned.to_ascii_lowercase().contains("albums");
                let table_name = if is_albums { "Albums" } else { "Singers" };
                let row_count = if is_albums {
                    albums.len()
                } else {
                    singers.len()
                };
                let stats_obj = if analyze {
                    serde_json::json!({
                        "rows": { "total": row_count.to_string() },
                        "latency": { "total": "1.2", "unit": "msecs" }
                    })
                } else {
                    serde_json::Value::Null
                };
                Ok(serde_json::json!({
                    "queryPlan": {
                        "planNodes": [
                            {
                                "index": 0,
                                "kind": "RELATIONAL",
                                "displayName": "Distributed Union",
                                "childLinks": [{ "childIndex": 1 }],
                                "executionStats": stats_obj
                            },
                            {
                                "index": 1,
                                "kind": "RELATIONAL",
                                "displayName": "Table Scan",
                                "metadata": {
                                    "scan_target": table_name,
                                    "scan_type": "TableScan"
                                },
                                "childLinks": [],
                                "executionStats": stats_obj
                            }
                        ]
                    },
                    "queryStats": if analyze {
                        serde_json::json!({
                            "elapsed_time": "1.2 msecs",
                            "rows_returned": row_count.to_string()
                        })
                    } else {
                        serde_json::json!({})
                    }
                }))
            }
        }
    }

    async fn disconnect(&self) {
        if let SessionBackend::Rest(rest) = &self.backend {
            let path = format!("/v1/{}", rest.session_name);
            let cancel = CancellationToken::new();
            let _ = http_json_request(
                rest.endpoint.clone(),
                "DELETE",
                path,
                None,
                Duration::from_secs(3),
                Duration::from_secs(3),
                &cancel,
            )
            .await;
        }
    }
}

fn strip_spanner_explain_prefix(sql: &str) -> &str {
    let trimmed = sql.trim();
    if !trimmed
        .as_bytes()
        .get(..7)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"EXPLAIN"))
    {
        return trimmed;
    }
    let Some(after_explain) = trimmed.get(7..) else {
        return trimmed;
    };
    if !after_explain.starts_with(|c: char| c.is_ascii_whitespace() || c == '(') {
        return trimmed;
    }
    let mut rest = after_explain.trim_start();
    loop {
        if rest.starts_with('(') {
            if let Some(close_idx) = rest.find(')') {
                rest = rest[close_idx + 1..].trim_start();
                continue;
            }
            break;
        }
        let mut matched = false;
        for kw in ["ANALYZE", "ANALYSE", "VERBOSE"] {
            if rest
                .as_bytes()
                .get(..kw.len())
                .is_some_and(|b| b.eq_ignore_ascii_case(kw.as_bytes()))
            {
                if let Some(tail) = rest.get(kw.len()..) {
                    if tail.is_empty() || tail.starts_with(|c: char| c.is_ascii_whitespace()) {
                        rest = tail.trim_start();
                        matched = true;
                        break;
                    }
                }
            }
        }
        if !matched {
            break;
        }
    }
    if rest.is_empty() {
        trimmed
    } else {
        rest
    }
}

fn json_cell_str(cell: Option<&serde_json::Value>) -> Option<String> {
    match cell? {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn parse_mock_delay_ms(sql: &str) -> Option<u64> {
    let marker = "/* sleep_ms=";
    let start = sql.find(marker)? + marker.len();
    let tail = &sql[start..];
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u64>().ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpannerArrowKind {
    Int64,
    Float32,
    Float64,
    Bool,
    Binary,
    Utf8,
}

impl SpannerArrowKind {
    fn from_code(code: &str) -> Self {
        match code.trim().to_ascii_uppercase().as_str() {
            "INT64" => Self::Int64,
            "FLOAT32" => Self::Float32,
            "FLOAT64" => Self::Float64,
            "BOOL" => Self::Bool,
            "BYTES" => Self::Binary,
            _ => Self::Utf8,
        }
    }

    fn arrow_type(self) -> DataType {
        match self {
            Self::Int64 => DataType::Int64,
            Self::Float32 => DataType::Float32,
            Self::Float64 => DataType::Float64,
            Self::Bool => DataType::Boolean,
            Self::Binary => DataType::Binary,
            Self::Utf8 => DataType::Utf8,
        }
    }
}

fn parse_spanner_rest_schema(
    resp: &serde_json::Value,
) -> (Arc<Schema>, Vec<ColumnSummary>, Vec<SpannerArrowKind>) {
    let raw_fields = resp
        .get("metadata")
        .and_then(|m| m.get("rowType"))
        .and_then(|rt| rt.get("fields"))
        .and_then(|f| f.as_array());

    let mut fields = Vec::new();
    let mut summaries = Vec::new();
    let mut kinds = Vec::new();

    if let Some(list) = raw_fields {
        for (idx, item) in list.iter().enumerate() {
            let name = item
                .get("name")
                .and_then(|n| n.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("col_{idx}"));
            let code = item
                .get("type")
                .and_then(|t| t.get("code"))
                .and_then(|c| c.as_str())
                .unwrap_or("STRING");
            let kind = SpannerArrowKind::from_code(code);
            fields.push(Field::new(&name, kind.arrow_type(), true));
            summaries.push(ColumnSummary {
                name,
                data_type: code.to_string(),
                nullable: true,
            });
            kinds.push(kind);
        }
    }

    (Arc::new(Schema::new(fields)), summaries, kinds)
}

fn build_spanner_rest_arrow_chunk(
    schema: &Arc<Schema>,
    kinds: &[SpannerArrowKind],
    rows: &[serde_json::Value],
) -> Result<Vec<u8>, String> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(kinds.len());

    for (col_idx, &kind) in kinds.iter().enumerate() {
        let array: ArrayRef = match kind {
            SpannerArrowKind::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    let cell = row.as_array().and_then(|arr| arr.get(col_idx));
                    match cell {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(num)) => match num.as_i64() {
                            Some(v) => b.append_value(v),
                            None => {
                                return Err(format!(
                                    "Spanner INT64 column {col_idx} value out of range: {num}"
                                ));
                            }
                        },
                        Some(serde_json::Value::String(s)) => {
                            let v = s.parse::<i64>().map_err(|e| {
                                format!("invalid Spanner INT64 `{s}` in column {col_idx}: {e}")
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(format!(
                                "unexpected Spanner INT64 JSON value in column {col_idx}: {other}"
                            ));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            SpannerArrowKind::Float32 => {
                let mut b = Float32Builder::with_capacity(n);
                for row in rows {
                    let cell = row.as_array().and_then(|arr| arr.get(col_idx));
                    match cell {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(num)) => match num.as_f64() {
                            Some(v) => b.append_value(v as f32),
                            None => {
                                return Err(format!(
                                    "Spanner FLOAT32 column {col_idx} invalid number: {num}"
                                ));
                            }
                        },
                        Some(serde_json::Value::String(s)) => match s.as_str() {
                            "NaN" => b.append_value(f32::NAN),
                            "Infinity" => b.append_value(f32::INFINITY),
                            "-Infinity" => b.append_value(f32::NEG_INFINITY),
                            other => {
                                let v = other.parse::<f32>().map_err(|e| {
                                    format!("invalid Spanner FLOAT32 `{other}`: {e}")
                                })?;
                                b.append_value(v);
                            }
                        },
                        Some(other) => {
                            return Err(format!(
                                "unexpected Spanner FLOAT32 JSON value in column {col_idx}: {other}"
                            ));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            SpannerArrowKind::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    let cell = row.as_array().and_then(|arr| arr.get(col_idx));
                    match cell {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Number(num)) => match num.as_f64() {
                            Some(v) => b.append_value(v),
                            None => {
                                return Err(format!(
                                    "Spanner FLOAT64 column {col_idx} invalid number: {num}"
                                ));
                            }
                        },
                        Some(serde_json::Value::String(s)) => match s.as_str() {
                            "NaN" => b.append_value(f64::NAN),
                            "Infinity" => b.append_value(f64::INFINITY),
                            "-Infinity" => b.append_value(f64::NEG_INFINITY),
                            other => {
                                let v = other.parse::<f64>().map_err(|e| {
                                    format!("invalid Spanner FLOAT64 `{other}`: {e}")
                                })?;
                                b.append_value(v);
                            }
                        },
                        Some(other) => {
                            return Err(format!(
                                "unexpected Spanner FLOAT64 JSON value in column {col_idx}: {other}"
                            ));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            SpannerArrowKind::Bool => {
                let mut b = BooleanBuilder::with_capacity(n);
                for row in rows {
                    let cell = row.as_array().and_then(|arr| arr.get(col_idx));
                    match cell {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Bool(v)) => b.append_value(*v),
                        Some(serde_json::Value::String(s)) => {
                            b.append_value(s.eq_ignore_ascii_case("true"));
                        }
                        Some(other) => {
                            return Err(format!(
                                "unexpected Spanner BOOL JSON value in column {col_idx}: {other}"
                            ));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            SpannerArrowKind::Binary => {
                let mut b = BinaryBuilder::with_capacity(n, n * 16);
                for row in rows {
                    let cell = row.as_array().and_then(|arr| arr.get(col_idx));
                    match cell {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => {
                            let decoded = BASE64_STANDARD.decode(s).map_err(|e| {
                                format!("invalid Spanner BYTES base64 in column {col_idx}: {e}")
                            })?;
                            b.append_value(decoded);
                        }
                        Some(other) => {
                            return Err(format!(
                                "unexpected Spanner BYTES JSON value in column {col_idx}: {other}"
                            ));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            SpannerArrowKind::Utf8 => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    let cell = row.as_array().and_then(|arr| arr.get(col_idx));
                    match cell {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => b.append_value(s),
                        Some(other) => b.append_value(other.to_string()),
                    }
                }
                Arc::new(b.finish())
            }
        };
        arrays.push(array);
    }

    let batch = RecordBatch::try_new(Arc::clone(schema), arrays).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    let mut writer = StreamWriter::try_new(&mut bytes, schema).map_err(|e| e.to_string())?;
    writer.write(&batch).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    drop(writer);
    Ok(bytes)
}

async fn send_rpc_response(
    writer: &Arc<AsyncMutex<Stdout>>,
    resp: &JsonRpcResponse,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let resp_bytes = serde_json::to_vec(resp)?;
    let mut w = writer.lock().await;
    write_frame(&mut *w, FrameType::JsonRpc, &resp_bytes).await?;
    Ok(())
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    ensure_rustls_ring_provider();
    if let Err(err) = run_loop().await {
        eprintln!("cairn-plugin-spanner fatal error: {err}");
        std::process::exit(1);
    }
}

async fn run_loop() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut reader = stdin();
    let writer = Arc::new(AsyncMutex::new(stdout()));
    let session: Arc<AsyncMutex<Option<SpannerSession>>> = Arc::new(AsyncMutex::new(None));
    let active_cancels: Arc<StdMutex<HashMap<Uuid, CancellationToken>>> =
        Arc::new(StdMutex::new(HashMap::new()));

    while let Some(frame) = read_frame(&mut reader).await? {
        if frame.frame_type != FrameType::JsonRpc {
            continue;
        }
        let req: JsonRpcRequest = serde_json::from_slice(&frame.payload)?;

        // Handle JSON-RPC notifications (id == None), including cooperative `driver.cancel`.
        let Some(id) = req.id else {
            if req.method == "driver.cancel" {
                let token_opt = serde_json::from_value::<CancelParams>(req.params)
                    .ok()
                    .and_then(|p| Uuid::parse_str(&p.request_id).ok())
                    .and_then(|req_uuid| {
                        active_cancels
                            .lock()
                            .ok()
                            .and_then(|map| map.get(&req_uuid).cloned())
                    });
                if let Some(tok) = token_opt {
                    tok.cancel();
                }
            }
            continue;
        };

        match req.method.as_str() {
            "plugin.handshake" => {
                let resp = JsonRpcResponse::ok(
                    id,
                    serde_json::json!({
                        "pluginId": "cairn-plugin-spanner",
                        "protocolVersion": 1,
                        "engine": "cloud_spanner",
                        "paradigms": ["relational"],
                        "dialects": ["google_sql", "postgres"],
                        "supportsStaleRead": true,
                        "supportsInterleavedTables": true,
                        "supportsRestV1": true
                    }),
                );
                send_rpc_response(&writer, &resp).await?;
            }
            "driver.connect" => {
                let resp = match serde_json::from_value::<SpannerConnectParams>(req.params) {
                    Ok(params) => {
                        if params.project_id.trim().is_empty()
                            || params.instance_id.trim().is_empty()
                            || params.database_id.trim().is_empty()
                        {
                            JsonRpcResponse::err(
                                id,
                                -32602,
                                "projectId, instanceId, and databaseId are required",
                            )
                        } else {
                            match SpannerSession::connect(params).await {
                                Ok(new_session) => {
                                    let mode = match &new_session.backend {
                                        SessionBackend::Rest(_) => "rest-v1",
                                        SessionBackend::Mock { .. } => "mock",
                                    };
                                    *session.lock().await = Some(new_session);
                                    JsonRpcResponse::ok(
                                        id,
                                        serde_json::json!({ "connected": true, "mode": mode }),
                                    )
                                }
                                Err(err) => JsonRpcResponse::err(id, err.rpc_code, err.message),
                            }
                        }
                    }
                    Err(e) => {
                        JsonRpcResponse::err(id, -32602, format!("invalid connect params: {e}"))
                    }
                };
                send_rpc_response(&writer, &resp).await?;
            }
            "driver.ping" => {
                let sess_opt = session.lock().await.clone();
                let resp = match sess_opt {
                    Some(s) => {
                        let cancel = CancellationToken::new();
                        match s.ping(&cancel).await {
                            Ok(status) => JsonRpcResponse::ok(id, serde_json::to_value(status)?),
                            Err(err) => JsonRpcResponse::err(id, err.rpc_code, err.message),
                        }
                    }
                    None => JsonRpcResponse::err(id, -32003, "spanner session not connected"),
                };
                send_rpc_response(&writer, &resp).await?;
            }
            "driver.set_read_only" => {
                let resp = match serde_json::from_value::<SetReadOnlyParams>(req.params) {
                    Ok(params) => {
                        let mut guard = session.lock().await;
                        match guard.as_mut() {
                            Some(s) => {
                                s.config.read_only = params.read_only;
                                JsonRpcResponse::ok(
                                    id,
                                    serde_json::json!({ "readOnly": params.read_only }),
                                )
                            }
                            None => {
                                JsonRpcResponse::err(id, -32003, "spanner session not connected")
                            }
                        }
                    }
                    Err(e) => JsonRpcResponse::err(
                        id,
                        -32602,
                        format!("invalid set_read_only params: {e}"),
                    ),
                };
                send_rpc_response(&writer, &resp).await?;
            }
            "relational.introspect" => {
                let sess_opt = session.lock().await.clone();
                let resp = match sess_opt {
                    Some(s) => {
                        let cancel = CancellationToken::new();
                        match s.introspect(&cancel).await {
                            Ok(schema) => JsonRpcResponse::ok(id, serde_json::to_value(schema)?),
                            Err(err) => JsonRpcResponse::err(id, err.rpc_code, err.message),
                        }
                    }
                    None => JsonRpcResponse::err(id, -32003, "spanner session not connected"),
                };
                send_rpc_response(&writer, &resp).await?;
            }
            "relational.table_ddl" => {
                let sess_opt = session.lock().await.clone();
                let resp = match (
                    sess_opt,
                    serde_json::from_value::<TableDdlParams>(req.params),
                ) {
                    (Some(s), Ok(params)) => {
                        let cancel = CancellationToken::new();
                        match s
                            .table_ddl(params.namespace.as_deref(), &params.table, &cancel)
                            .await
                        {
                            Ok(ddl) => JsonRpcResponse::ok(id, serde_json::json!({ "ddl": ddl })),
                            Err(err) => JsonRpcResponse::err(id, err.rpc_code, err.message),
                        }
                    }
                    (None, _) => JsonRpcResponse::err(id, -32003, "spanner session not connected"),
                    (_, Err(e)) => {
                        JsonRpcResponse::err(id, -32602, format!("invalid table_ddl params: {e}"))
                    }
                };
                send_rpc_response(&writer, &resp).await?;
            }
            "relational.table_info" => {
                let sess_opt = session.lock().await.clone();
                let resp = match (
                    sess_opt,
                    serde_json::from_value::<TableDdlParams>(req.params),
                ) {
                    (Some(s), Ok(params)) => {
                        let cancel = CancellationToken::new();
                        match s
                            .table_info(params.namespace.as_deref(), &params.table, &cancel)
                            .await
                        {
                            Ok(info) => JsonRpcResponse::ok(id, serde_json::to_value(info)?),
                            Err(err) => JsonRpcResponse::err(id, err.rpc_code, err.message),
                        }
                    }
                    (None, _) => JsonRpcResponse::err(id, -32003, "spanner session not connected"),
                    (_, Err(e)) => {
                        JsonRpcResponse::err(id, -32602, format!("invalid table_info params: {e}"))
                    }
                };
                send_rpc_response(&writer, &resp).await?;
            }
            "relational.explain" => {
                let sess_opt = session.lock().await.clone();
                match (
                    sess_opt,
                    serde_json::from_value::<ExplainParams>(req.params),
                ) {
                    (Some(s), Ok(exp)) => {
                        let req_uuid =
                            Uuid::parse_str(&exp.request_id).unwrap_or_else(|_| Uuid::new_v4());
                        let cancel_token = CancellationToken::new();
                        if let Ok(mut map) = active_cancels.lock() {
                            map.insert(req_uuid, cancel_token.clone());
                        }
                        let writer_clone = Arc::clone(&writer);
                        let cancels_clone = Arc::clone(&active_cancels);
                        tokio::spawn(async move {
                            let effective_ro = s.config.read_only || exp.read_only;
                            let stmts =
                                split_statements(&exp.sql, s.config.dialect.to_core_dialect());
                            let is_write = stmts.iter().any(|st| st.kind != StatementKind::Read);

                            let resp = if effective_ro && exp.analyze && is_write {
                                JsonRpcResponse::err(
                                    id,
                                    -32001,
                                    "Cloud Spanner PROFILE/ANALYZE on non-read SQL is blocked in read-only mode",
                                )
                            } else {
                                match s.explain(&exp.sql, exp.analyze, &cancel_token).await {
                                    Ok(plan_val) => JsonRpcResponse::ok(id, plan_val),
                                    Err(err) => JsonRpcResponse::err(id, err.rpc_code, err.message),
                                }
                            };
                            if let Ok(mut map) = cancels_clone.lock() {
                                map.remove(&req_uuid);
                            }
                            let _ = send_rpc_response(&writer_clone, &resp).await;
                        });
                    }
                    (None, _) => {
                        let resp =
                            JsonRpcResponse::err(id, -32003, "spanner session not connected");
                        send_rpc_response(&writer, &resp).await?;
                    }
                    (_, Err(e)) => {
                        let resp = JsonRpcResponse::err(
                            id,
                            -32602,
                            format!("invalid explain params: {e}"),
                        );
                        send_rpc_response(&writer, &resp).await?;
                    }
                }
            }
            "relational.execute" => {
                let sess_opt = session.lock().await.clone();
                match (
                    sess_opt,
                    serde_json::from_value::<ExecuteParams>(req.params),
                ) {
                    (Some(s), Ok(exec)) => {
                        let req_uuid =
                            Uuid::parse_str(&exec.request_id).unwrap_or_else(|_| Uuid::new_v4());
                        let cancel_token = CancellationToken::new();
                        if let Ok(mut map) = active_cancels.lock() {
                            map.insert(req_uuid, cancel_token.clone());
                        }

                        // Spawn query execution concurrently so stdin continues reading `driver.cancel`.
                        let writer_clone = Arc::clone(&writer);
                        let cancels_clone = Arc::clone(&active_cancels);
                        tokio::spawn(async move {
                            let effective_ro = s.config.read_only || exec.read_only;
                            let stmts =
                                split_statements(&exec.sql, s.config.dialect.to_core_dialect());
                            let is_ddl = stmts.iter().any(|st| st.kind == StatementKind::Ddl);
                            let is_write = stmts.iter().any(|st| st.kind != StatementKind::Read);
                            let ddl_statements: Vec<String> = stmts
                                .iter()
                                .map(|st| {
                                    st.raw_slice.trim().trim_end_matches(';').trim().to_string()
                                })
                                .filter(|st| !st.is_empty())
                                .collect();

                            let resp = if effective_ro && is_write {
                                JsonRpcResponse::err(
                                    id,
                                    -32001,
                                    "Cloud Spanner ReadOnlyTransaction blocks non-read SQL statements",
                                )
                            } else {
                                match &s.backend {
                                    SessionBackend::Rest(rest) => {
                                        let exec_kind = if is_ddl {
                                            RestExecKind::Ddl(ddl_statements)
                                        } else if is_write {
                                            RestExecKind::Write
                                        } else {
                                            RestExecKind::Read
                                        };
                                        match s
                                            .execute_rest(
                                                rest,
                                                &exec.sql,
                                                exec_kind,
                                                req_uuid,
                                                &writer_clone,
                                                &cancel_token,
                                            )
                                            .await
                                        {
                                            Ok(val) => JsonRpcResponse::ok(id, val),
                                            Err(err) => {
                                                JsonRpcResponse::err(id, err.rpc_code, err.message)
                                            }
                                        }
                                    }
                                    SessionBackend::Mock { singers, albums } => {
                                        if let Some(delay_ms) = parse_mock_delay_ms(&exec.sql) {
                                            tokio::select! {
                                                () = cancel_token.cancelled() => {
                                                    if let Ok(mut map) = cancels_clone.lock() {
                                                        map.remove(&req_uuid);
                                                    }
                                                    let _ = send_rpc_response(
                                                        &writer_clone,
                                                        &JsonRpcResponse::err(id, -32002, "Spanner query cancelled"),
                                                    ).await;
                                                    return;
                                                }
                                                () = tokio::time::sleep(Duration::from_millis(delay_ms.min(30_000))) => {}
                                            }
                                        }
                                        if cancel_token.is_cancelled() {
                                            JsonRpcResponse::err(
                                                id,
                                                -32002,
                                                "Spanner query cancelled",
                                            )
                                        } else if is_write {
                                            JsonRpcResponse::ok(
                                                id,
                                                serde_json::json!({
                                                    "is_result_set": false,
                                                    "rows_affected": 1,
                                                    "columns": []
                                                }),
                                            )
                                        } else {
                                            match SpannerSession::execute_mock_to_arrow(
                                                singers, albums, &exec.sql,
                                            ) {
                                                Ok((maybe_arrow_bytes, columns)) => {
                                                    if let Some(arrow_bytes) = maybe_arrow_bytes {
                                                        let payload = encode_arrow_frame_payload(
                                                            req_uuid,
                                                            &arrow_bytes,
                                                        );
                                                        let mut w = writer_clone.lock().await;
                                                        let _ = write_frame(
                                                            &mut *w,
                                                            FrameType::ArrowIpc,
                                                            &payload,
                                                        )
                                                        .await;
                                                    }
                                                    JsonRpcResponse::ok(
                                                        id,
                                                        serde_json::json!({
                                                            "is_result_set": true,
                                                            "columns": columns,
                                                            "rows_affected": 0
                                                        }),
                                                    )
                                                }
                                                Err(msg) => JsonRpcResponse::err(id, -32000, msg),
                                            }
                                        }
                                    }
                                }
                            };

                            if let Ok(mut map) = cancels_clone.lock() {
                                map.remove(&req_uuid);
                            }
                            let _ = send_rpc_response(&writer_clone, &resp).await;
                        });
                    }
                    (None, _) => {
                        let resp =
                            JsonRpcResponse::err(id, -32003, "spanner session not connected");
                        send_rpc_response(&writer, &resp).await?;
                    }
                    (_, Err(e)) => {
                        let resp = JsonRpcResponse::err(
                            id,
                            -32602,
                            format!("invalid execute params: {e}"),
                        );
                        send_rpc_response(&writer, &resp).await?;
                    }
                }
            }
            "driver.disconnect" => {
                if let Ok(mut map) = active_cancels.lock() {
                    for (_, tok) in map.drain() {
                        tok.cancel();
                    }
                }
                let old_session = session.lock().await.take();
                if let Some(s) = old_session {
                    s.disconnect().await;
                }
                let resp = JsonRpcResponse::ok(id, serde_json::json!({ "disconnected": true }));
                send_rpc_response(&writer, &resp).await?;
                break;
            }
            other => {
                let resp = JsonRpcResponse::err(id, -32601, format!("unknown method `{other}`"));
                send_rpc_response(&writer, &resp).await?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_decoder_requires_zero_terminator_and_parses_extensions() {
        let valid = b"5;ext=1\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_chunked_body(valid).unwrap(), b"hello world");

        let with_trailer = b"4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\nX-Trailer: ok\r\n\r\n";
        assert_eq!(decode_chunked_body(with_trailer).unwrap(), b"{\"a\":1}");

        // Missing 0\r\n\r\n terminator MUST fail (never silently return truncated JSON)
        let missing_zero = b"5\r\nhello\r\n";
        assert!(decode_chunked_body(missing_zero).is_err());

        // 0\r\n without trailing CRLF MUST fail
        let missing_trailer_crlf = b"5\r\nhello\r\n0\r\n";
        assert!(decode_chunked_body(missing_trailer_crlf).is_err());
    }

    #[test]
    fn http_response_parser_handles_100_continue_and_validates_content_length() {
        let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n{\"ok\":123}";
        let (status, body) = parse_http_response(raw).unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"{\"ok\":123}");

        // Truncated Content-Length body MUST error
        let truncated = b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n{\"short\":1}";
        assert!(parse_http_response(truncated).is_err());
    }

    #[test]
    fn spanner_access_token_is_redacted_in_debug_output() {
        let params: SpannerConnectParams = serde_json::from_value(serde_json::json!({
            "projectId": "proj",
            "instanceId": "inst",
            "databaseId": "db",
            "accessToken": "ya29.SUPER_SECRET_OAUTH_TOKEN_9999"
        }))
        .unwrap();
        let params_dbg = format!("{params:?}");
        assert!(params_dbg.contains("[REDACTED]"));
        assert!(!params_dbg.contains("SUPER_SECRET_OAUTH_TOKEN_9999"));

        let ep = RestEndpoint::parse(
            "https://spanner.googleapis.com",
            params.access_token.clone(),
        )
        .unwrap();
        let ep_dbg = format!("{ep:?}");
        assert!(ep_dbg.contains("[REDACTED]"));
        assert!(!ep_dbg.contains("SUPER_SECRET_OAUTH_TOKEN_9999"));
    }

    #[tokio::test]
    async fn spanner_connect_rejects_missing_auth_and_unreachable_emulator_without_mock_flag() {
        // 1. Missing token and no emulatorHost -> explicit -32003 error (no silent mock)
        let no_auth: SpannerConnectParams = serde_json::from_value(serde_json::json!({
            "projectId": "proj",
            "instanceId": "inst",
            "databaseId": "db"
        }))
        .unwrap();
        let err = SpannerSession::connect(no_auth).await.unwrap_err();
        assert_eq!(err.rpc_code, -32003);

        // 2. Unreachable bare host:port without allowMockFallback -> fails loudly
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_port = listener.local_addr().unwrap().port();
        drop(listener);
        let dead_emu: SpannerConnectParams = serde_json::from_value(serde_json::json!({
            "projectId": "proj",
            "instanceId": "inst",
            "databaseId": "db",
            "emulatorHost": format!("127.0.0.1:{dead_port}")
        }))
        .unwrap();
        assert!(SpannerSession::connect(dead_emu).await.is_err());

        // 3. Explicit mock:// enters mock mode cleanly
        let mock_params: SpannerConnectParams = serde_json::from_value(serde_json::json!({
            "projectId": "proj",
            "instanceId": "inst",
            "databaseId": "db",
            "emulatorHost": "mock://local"
        }))
        .unwrap();
        let sess = SpannerSession::connect(mock_params).await.unwrap();
        assert!(matches!(sess.backend, SessionBackend::Mock { .. }));
    }

    #[test]
    fn spanner_explain_prefix_stripper_avoids_invalid_explain_keyword() {
        assert_eq!(
            strip_spanner_explain_prefix("EXPLAIN SELECT * FROM Singers"),
            "SELECT * FROM Singers"
        );
        assert_eq!(
            strip_spanner_explain_prefix("EXPLAIN (ANALYZE) SELECT 1"),
            "SELECT 1"
        );
        assert_eq!(
            strip_spanner_explain_prefix("SELECT * FROM Singers"),
            "SELECT * FROM Singers"
        );
    }

    #[test]
    fn spanner_h1_security_guards_block_crlf_traversal_token_leak_and_oversized_response() {
        // 1. GCP resource ID validation blocks path traversal, slashes, whitespace, CRLF
        assert!(validate_gcp_resource_id("projectId", "my-proj_1.0").is_ok());
        assert!(validate_gcp_resource_id("projectId", "../other").is_err());
        assert!(validate_gcp_resource_id("instanceId", "inst/evil").is_err());
        assert!(validate_gcp_resource_id("databaseId", "db\r\nX-Injected: 1").is_err());
        assert!(validate_gcp_resource_id("databaseId", "db?query=1").is_err());

        // 2. HTTP CRLF / header injection rejected in endpoint & token
        assert!(RestEndpoint::parse("http://127.0.0.1:9020\r\nX-Bad: 1", None).is_err());
        assert!(RestEndpoint::parse(
            "https://spanner.googleapis.com",
            Some(SecretString::new("ya29.tok\r\nEvil: 1"))
        )
        .is_err());

        // 3. OAuth2 Bearer token MUST be stripped for plaintext HTTP and non-googleapis hosts
        let plain_ep = RestEndpoint::parse(
            "http://127.0.0.1:9020",
            Some(SecretString::new("ya29.SECRET_DO_NOT_SEND")),
        )
        .unwrap();
        assert!(plain_ep.access_token.is_none());

        let custom_https_ep = RestEndpoint::parse(
            "https://evil.example.com",
            Some(SecretString::new("ya29.SECRET_DO_NOT_SEND")),
        )
        .unwrap();
        assert!(custom_https_ep.access_token.is_none());

        let gcp_ep = RestEndpoint::parse(
            "https://spanner.googleapis.com",
            Some(SecretString::new("ya29.VALID_TOKEN")),
        )
        .unwrap();
        assert!(gcp_ep.access_token.is_some());

        // 4. Server-returned session_name prefix & suffix validation
        assert!(validate_spanner_session_name(
            "proj",
            "inst",
            "db",
            "projects/proj/instances/inst/databases/db/sessions/abc_123-xyz"
        )
        .is_ok());
        assert!(validate_spanner_session_name(
            "proj",
            "inst",
            "db",
            "projects/other/instances/inst/databases/db/sessions/abc"
        )
        .is_err());
        assert!(validate_spanner_session_name(
            "proj",
            "inst",
            "db",
            "projects/proj/instances/inst/databases/db/sessions/abc\r\nEvil: 1"
        )
        .is_err());
        assert!(validate_spanner_session_name(
            "proj",
            "inst",
            "db",
            "projects/proj/instances/inst/databases/db/sessions/../../ddl"
        )
        .is_err());

        // 5. Response size cap blocks >64 MiB Content-Length headers immediately
        let huge_header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            MAX_HTTP_RESPONSE_BYTES + 1
        );
        assert!(parse_http_response(huge_header.as_bytes()).is_err());

        // 6. Round-5: UTF-8 explain prefix stripping (zero panics), IPv6 Host bracketing & chunked +N guard
        assert_eq!(
            strip_spanner_explain_prefix("-- 日本語\nSELECT 1"),
            "-- 日本語\nSELECT 1"
        );
        assert_eq!(strip_spanner_explain_prefix("EXPLAIN 日本語"), "日本語");

        let ipv6_ep = RestEndpoint::parse("http://[::1]:9020", None).unwrap();
        assert_eq!(ipv6_ep.host, "::1");
        assert_eq!(ipv6_ep.port, 9020);
        assert_eq!(ipv6_ep.host_header(), "[::1]:9020");
        assert!(RestEndpoint::parse("http://[::1]:notaport", None).is_err());

        assert!(decode_chunked_body(b"+4\r\ntest\r\n0\r\n\r\n").is_err());
    }

    #[tokio::test]
    async fn spanner_postgres_dialect_table_ddl_uses_double_quotes_and_inline_pk() {
        let params: SpannerConnectParams = serde_json::from_value(serde_json::json!({
            "projectId": "demo-proj",
            "instanceId": "demo-inst",
            "databaseId": "demo-pg-db",
            "dialect": "postgres",
            "emulatorHost": "mock://pg"
        }))
        .unwrap();
        let sess = SpannerSession::connect(params).await.unwrap();
        let ddl = sess
            .table_ddl(None, "Singers", &CancellationToken::new())
            .await
            .unwrap();
        assert!(ddl.contains("CREATE TABLE \"Singers\""));
        assert!(ddl.contains("PRIMARY KEY (\"SingerId\")\n)"));
        assert!(!ddl.contains('`'));
    }

    #[test]
    fn spanner_float32_emits_float32_arrow_type_and_bytes_rejects_invalid_base64() {
        use arrow_array::{Array, BinaryArray, Float32Array};
        use arrow_ipc::reader::StreamReader;
        use std::io::Cursor;

        let resp = serde_json::json!({
            "metadata": {
                "rowType": {
                    "fields": [
                        { "name": "score", "type": { "code": "FLOAT32" } },
                        { "name": "payload", "type": { "code": "BYTES" } }
                    ]
                }
            },
            "rows": [
                [1.5, BASE64_STANDARD.encode(b"\xde\xad\xbe\xef")],
                ["Infinity", null],
                [null, BASE64_STANDARD.encode(b"ok")]
            ]
        });

        let (schema, summaries, kinds) = parse_spanner_rest_schema(&resp);
        assert_eq!(
            kinds,
            vec![SpannerArrowKind::Float32, SpannerArrowKind::Binary]
        );
        assert_eq!(schema.field(0).data_type(), &DataType::Float32);
        assert_eq!(summaries[0].data_type, "FLOAT32");
        assert_eq!(schema.field(1).data_type(), &DataType::Binary);

        let rows = resp["rows"].as_array().unwrap();
        let ipc = build_spanner_rest_arrow_chunk(&schema, &kinds, rows).unwrap();
        let mut reader = StreamReader::try_new(Cursor::new(ipc), None).unwrap();
        let batch = reader.next().unwrap().unwrap();
        let f32_col = batch
            .column(0)
            .as_any()
            .downcast_ref::<Float32Array>()
            .expect("FLOAT32 must emit Float32Array");
        assert!((f32_col.value(0) - 1.5f32).abs() < 1e-6);
        assert!(f32_col.value(1).is_infinite() && f32_col.value(1).is_sign_positive());
        assert!(f32_col.is_null(2));

        let bin_col = batch
            .column(1)
            .as_any()
            .downcast_ref::<BinaryArray>()
            .unwrap();
        assert_eq!(bin_col.value(0), b"\xde\xad\xbe\xef");
        assert!(bin_col.is_null(1));
        assert_eq!(bin_col.value(2), b"ok");

        // Invalid base64 in BYTES MUST return an explicit error (never silently corrupt)
        let bad_rows = vec![serde_json::json!([1.0, "!!!not-valid-base64!!!"])];
        let err = build_spanner_rest_arrow_chunk(&schema, &kinds, &bad_rows).unwrap_err();
        assert!(
            err.contains("invalid Spanner BYTES base64"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn spanner_ddl_lro_polls_until_done_handles_errors_cancel_and_path_validation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ok_polls = Arc::new(AtomicUsize::new(0));
        let err_polls = Arc::new(AtomicUsize::new(0));
        let ok_polls_bg = Arc::clone(&ok_polls);
        let err_polls_bg = Arc::clone(&err_polls);

        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let ok_p = Arc::clone(&ok_polls_bg);
                let err_p = Arc::clone(&err_polls_bg);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let Ok(n) = sock.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    let req_line = String::from_utf8_lossy(&buf[..n])
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_string();
                    let body = if req_line.contains("/operations/op-ok") {
                        let count = ok_p.fetch_add(1, Ordering::SeqCst);
                        if count < 2 {
                            serde_json::json!({
                                "name": "projects/p/instances/i/databases/d/operations/op-ok",
                                "done": false
                            })
                        } else {
                            serde_json::json!({
                                "name": "projects/p/instances/i/databases/d/operations/op-ok",
                                "done": true,
                                "response": {}
                            })
                        }
                    } else if req_line.contains("/operations/op-fail") {
                        let count = err_p.fetch_add(1, Ordering::SeqCst);
                        if count == 0 {
                            serde_json::json!({
                                "name": "projects/p/instances/i/databases/d/operations/op-fail",
                                "done": false
                            })
                        } else {
                            serde_json::json!({
                                "name": "projects/p/instances/i/databases/d/operations/op-fail",
                                "done": true,
                                "error": {
                                    "code": 3,
                                    "message": "Duplicate column name: Email"
                                }
                            })
                        }
                    } else {
                        serde_json::json!({
                            "name": "projects/p/instances/i/databases/d/operations/op-slow",
                            "done": false
                        })
                    }
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });

        let ep = RestEndpoint::parse(&format!("http://127.0.0.1:{port}"), None).unwrap();
        let cancel = CancellationToken::new();

        // 1. Success after 3 polls (2 pending + 1 done)
        let init_ok = serde_json::json!({
            "name": "projects/p/instances/i/databases/d/operations/op-ok",
            "done": false
        });
        let done = wait_for_spanner_lro(
            &ep,
            "p",
            "i",
            "d",
            init_ok,
            &cancel,
            Duration::from_secs(5),
            Duration::from_millis(5),
            Duration::from_millis(20),
        )
        .await
        .unwrap();
        assert_eq!(done["done"], true);
        assert_eq!(ok_polls.load(Ordering::SeqCst), 3);

        // 2. Async operation error surfaced cleanly
        let init_fail = serde_json::json!({
            "name": "projects/p/instances/i/databases/d/operations/op-fail",
            "done": false
        });
        let err = wait_for_spanner_lro(
            &ep,
            "p",
            "i",
            "d",
            init_fail,
            &cancel,
            Duration::from_secs(5),
            Duration::from_millis(5),
            Duration::from_millis(20),
        )
        .await
        .unwrap_err();
        assert_eq!(err.rpc_code, -32602);
        assert!(err.message.contains("Duplicate column name: Email"));
        assert_eq!(err_polls.load(Ordering::SeqCst), 2);

        // 3. Cancellation stops polling immediately
        let cancel_tok = CancellationToken::new();
        cancel_tok.cancel();
        let init_slow = serde_json::json!({
            "name": "projects/p/instances/i/databases/d/operations/op-slow",
            "done": false
        });
        let cancel_err = wait_for_spanner_lro(
            &ep,
            "p",
            "i",
            "d",
            init_slow,
            &cancel_tok,
            Duration::from_secs(5),
            Duration::from_millis(5),
            Duration::from_millis(20),
        )
        .await
        .unwrap_err();
        assert_eq!(cancel_err.rpc_code, -32002);

        // 4. Path traversal operation name is rejected before any GET poll
        let init_bad = serde_json::json!({
            "name": "projects/p/instances/i/databases/d/operations/../../evil",
            "done": false
        });
        let bad_err = wait_for_spanner_lro(
            &ep,
            "p",
            "i",
            "d",
            init_bad,
            &cancel,
            Duration::from_secs(5),
            Duration::from_millis(5),
            Duration::from_millis(20),
        )
        .await
        .unwrap_err();
        assert!(bad_err.message.contains("invalid DDL operation identifier"));

        server.abort();
    }
}
