//! Hardened async Pure-Rust HTTP/1.1 + `rustls` (`ring`) transport and AWS SigV4 crypto helpers.
//!
//! Shared across ClickHouse, BigQuery, LibSQL/Turso, Elasticsearch/OpenSearch, DynamoDB,
//! CouchDB, and Cloud Spanner drivers with zero external HTTP client crates and zero OpenSSL.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use rustls::ClientConfig;
use sha2::{Digest, Sha256};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
    ReadBuf,
};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tokio_util::sync::CancellationToken;
use zeroize::{Zeroize, Zeroizing};

use crate::error::{CairnError, CairnResult};
use crate::secret::{Redactor, SecretString, REDACTED_MARKER};
use crate::tls::{build_rustls_config, default_rustls_config, parse_server_name, TlsConfig};

/// Default TCP + TLS connect timeout for HTTP/HTTPS database endpoints.
pub const DEFAULT_HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Default I/O timeout for HTTP request/response operations.
pub const DEFAULT_HTTP_IO_TIMEOUT: Duration = Duration::from_secs(60);

/// Hard upper bound on HTTP response headers (64 KiB) to prevent header-flood OOM.
pub const MAX_HTTP_HEADER_BYTES: usize = 64 * 1024;

/// Default maximum buffered response body size for `HttpClient::send` (64 MiB).
pub const DEFAULT_MAX_HTTP_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

const MAX_INTERIM_RESPONSES: usize = 8;
const MAX_CHUNK_LINE_BYTES: usize = 4 * 1024;
const MAX_CHUNK_TRAILER_BYTES: usize = 16 * 1024;

/// Transport scheme for `HttpClient`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpScheme {
    Http,
    Https,
}

impl HttpScheme {
    pub fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

/// Configuration for `HttpClient`.
#[derive(Debug, Clone)]
pub struct HttpClientConfig {
    pub scheme: HttpScheme,
    pub host: String,
    pub port: u16,
    /// Optional SSH tunnel local loopback endpoint. When set, TCP connects to this address
    /// while TLS SNI and the HTTP `Host` header strictly verify/target the real remote `host`.
    pub tunnel_local_addr: Option<SocketAddr>,
    pub tls: TlsConfig,
    pub connect_timeout: Duration,
    pub io_timeout: Duration,
    /// Maximum buffered response body bytes permitted by `HttpClient::send`.
    pub max_response_bytes: usize,
}

impl HttpClientConfig {
    pub fn new(scheme: HttpScheme, host: impl Into<String>, port: u16) -> Self {
        Self {
            scheme,
            host: host.into(),
            port,
            tunnel_local_addr: None,
            tls: TlsConfig {
                enabled: matches!(scheme, HttpScheme::Https),
                ..TlsConfig::default()
            },
            connect_timeout: DEFAULT_HTTP_CONNECT_TIMEOUT,
            io_timeout: DEFAULT_HTTP_IO_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_HTTP_RESPONSE_BYTES,
        }
    }

    /// Parse an endpoint URL (`http://`, `https://`, or `libsql://` mapped to `https://`)
    /// into `(HttpClientConfig, base_path)` without trailing slash on `base_path`.
    ///
    /// Rejects embedded userinfo (`user:pass@host`) and control characters so credentials
    /// never travel inside URL strings.
    pub fn from_url(raw_url: &str) -> CairnResult<(Self, String)> {
        let trimmed = raw_url.trim();
        if trimmed.is_empty()
            || trimmed
                .bytes()
                .any(|b| b == b'\r' || b == b'\n' || b == b'\0' || b.is_ascii_control())
        {
            return Err(CairnError::invalid_input(
                "HTTP endpoint URL must be non-empty and contain no control characters",
            ));
        }

        let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
            (HttpScheme::Https, r)
        } else if let Some(r) = trimmed.strip_prefix("http://") {
            (HttpScheme::Http, r)
        } else if let Some(r) = trimmed.strip_prefix("libsql://") {
            (HttpScheme::Https, r)
        } else {
            return Err(CairnError::invalid_input(
                "unsupported URL scheme (expected http://, https://, or libsql://)",
            ));
        };

        let (authority, raw_path) = match rest.find('/') {
            Some(slash) => (&rest[..slash], &rest[slash..]),
            None => (rest, ""),
        };

        if authority.is_empty() || authority.contains('@') {
            return Err(CairnError::invalid_input(
                "HTTP endpoint URL must have a valid host and must not embed userinfo credentials",
            ));
        }
        if authority.contains('?') || authority.contains('#') {
            return Err(CairnError::invalid_input(
                "HTTP endpoint authority must not contain query or fragment delimiters",
            ));
        }

        let (host, port) = parse_host_port(authority, scheme.default_port())?;
        validate_host(&host)?;

        let clean_path = raw_path
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .trim_end_matches('/')
            .to_string();
        if !clean_path.is_empty()
            && clean_path
                .bytes()
                .any(|b| b == b'\r' || b == b'\n' || b == b'\0' || b.is_ascii_whitespace())
        {
            return Err(CairnError::invalid_input(
                "HTTP endpoint base path contains invalid characters",
            ));
        }

        Ok((Self::new(scheme, host, port), clean_path))
    }

    /// Returns `true` when `host` resolves lexically to a loopback address (`localhost`,
    /// `127.0.0.0/8`, `::1`).
    pub fn is_loopback_host(&self) -> bool {
        is_loopback_host_str(&self.host)
    }

    /// Format the RFC 9110 `Host` header value for this endpoint.
    pub fn host_header_value(&self) -> String {
        let stripped = strip_ipv6_brackets(&self.host);
        let formatted_host = if stripped.contains(':') {
            format!("[{stripped}]")
        } else {
            stripped.to_string()
        };
        if self.port == self.scheme.default_port() {
            formatted_host
        } else {
            format!("{formatted_host}:{}", self.port)
        }
    }
}

/// Outgoing HTTP/1.1 request with redacted `Debug` output.
#[derive(Clone)]
pub struct HttpRequest {
    pub method: String,
    pub path_and_query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn new(method: impl Into<String>, path_and_query: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            path_and_query: path_and_query.into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn get(path_and_query: impl Into<String>) -> Self {
        Self::new("GET", path_and_query)
    }

    pub fn head(path_and_query: impl Into<String>) -> Self {
        Self::new("HEAD", path_and_query)
    }

    pub fn post(path_and_query: impl Into<String>) -> Self {
        Self::new("POST", path_and_query)
    }

    pub fn put(path_and_query: impl Into<String>) -> Self {
        Self::new("PUT", path_and_query)
    }

    pub fn delete(path_and_query: impl Into<String>) -> Self {
        Self::new("DELETE", path_and_query)
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn headers<I, K, V>(mut self, iter: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        for (k, v) in iter {
            self.headers.push((k.into(), v.into()));
        }
        self
    }

    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }

    pub fn json_body(mut self, json: impl Into<String>) -> Self {
        let has_ct = self
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
        if !has_ct {
            self.headers
                .push(("Content-Type".to_string(), "application/json".to_string()));
        }
        self.body = json.into().into_bytes();
        self
    }
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let safe_headers: Vec<(&str, String)> = self
            .headers
            .iter()
            .map(|(k, v)| {
                let safe_v = if Redactor::is_secret_key(k) {
                    REDACTED_MARKER.to_string()
                } else {
                    Redactor::redact(v)
                };
                (k.as_str(), safe_v)
            })
            .collect();
        f.debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("path_and_query", &Redactor::redact(&self.path_and_query))
            .field("headers", &safe_headers)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

/// Buffered HTTP/1.1 response returned by `HttpClient::send` with redacted `Debug` output.
#[derive(Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let safe_headers: Vec<(&str, String)> = self
            .headers
            .iter()
            .map(|(k, v)| {
                let safe_v = if Redactor::is_secret_key(k) {
                    REDACTED_MARKER.to_string()
                } else {
                    Redactor::redact(v)
                };
                (k.as_str(), safe_v)
            })
            .collect();
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("headers", &safe_headers)
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

impl HttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn body_text(&self) -> CairnResult<&str> {
        std::str::from_utf8(&self.body).map_err(|e| {
            CairnError::protocol(format!("HTTP response body is not valid UTF-8: {e}"))
        })
    }

    pub fn body_string_lossy(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// Streaming HTTP/1.1 response returned by `HttpClient::send_streaming` for O(1)-RAM disk spill.
pub struct StreamingHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Box<dyn AsyncBufRead + Unpin + Send>,
}

impl StreamingHttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

impl fmt::Debug for StreamingHttpResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let safe_headers: Vec<(&str, String)> = self
            .headers
            .iter()
            .map(|(k, v)| {
                let safe_v = if Redactor::is_secret_key(k) {
                    REDACTED_MARKER.to_string()
                } else {
                    Redactor::redact(v)
                };
                (k.as_str(), safe_v)
            })
            .collect();
        f.debug_struct("StreamingHttpResponse")
            .field("status", &self.status)
            .field("headers", &safe_headers)
            .finish()
    }
}

/// Async Pure-Rust HTTP/1.1 + `tokio-rustls` client shared by all HTTP database drivers.
///
/// Deliberately disables automatic redirects so credentials (`Authorization`, `ApiKey`,
/// AWS SigV4, `X-ClickHouse-Key`) can NEVER leak cross-origin or downgrade HTTPS -> HTTP.
#[derive(Clone)]
pub struct HttpClient {
    config: HttpClientConfig,
    tls_config: Option<Arc<ClientConfig>>,
}

impl fmt::Debug for HttpClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpClient")
            .field("config", &self.config)
            .field("tls_configured", &self.tls_config.is_some())
            .finish()
    }
}

impl HttpClient {
    pub fn new(config: HttpClientConfig) -> CairnResult<Self> {
        validate_host(&config.host)?;
        if config.port == 0 {
            return Err(CairnError::invalid_input("HTTP port must be non-zero"));
        }
        if matches!(config.scheme, HttpScheme::Http) && config.tls.enabled {
            return Err(CairnError::invalid_input(
                "HTTP client config cannot enable TLS when scheme is plain Http",
            ));
        }

        let tls_config = if matches!(config.scheme, HttpScheme::Https) {
            let is_default_tls = config.tls.ca_cert_pem.is_none()
                && config.tls.client_cert_pem.is_none()
                && config.tls.client_key_pem.is_none()
                && !config.tls.accept_invalid_certs;
            if is_default_tls {
                Some(default_rustls_config()?)
            } else {
                Some(Arc::new(build_rustls_config(&config.tls)?))
            }
        } else {
            None
        };

        Ok(Self { config, tls_config })
    }

    pub fn config(&self) -> &HttpClientConfig {
        &self.config
    }

    /// Execute an HTTP/1.1 request and return a streaming `AsyncBufRead` response body.
    ///
    /// Automatically skips `1xx` interim responses, decodes `Transfer-Encoding: chunked`
    /// incrementally, enforces exact `Content-Length` truncation checks, and NEVER follows
    /// `3xx` redirects.
    pub async fn send_streaming(
        &self,
        req: &HttpRequest,
        cancel: &CancellationToken,
    ) -> CairnResult<StreamingHttpResponse> {
        let wire_head = self.build_request_head(req)?;
        let mut stream = self.connect(cancel).await?;

        run_cancellable_timeout(
            self.config.io_timeout,
            cancel,
            "writing HTTP request",
            async {
                stream
                    .write_all(&wire_head)
                    .await
                    .map_err(|e| CairnError::network(format!("HTTP request write failed: {e}")))?;
                if !req.body.is_empty() {
                    stream.write_all(&req.body).await.map_err(|e| {
                        CairnError::network(format!("HTTP request body write failed: {e}"))
                    })?;
                }
                stream
                    .flush()
                    .await
                    .map_err(|e| CairnError::network(format!("HTTP request flush failed: {e}")))?;
                Ok(())
            },
        )
        .await?;

        let mut reader = BufReader::with_capacity(16 * 1024, stream);
        let (status, headers) = run_cancellable_timeout(
            self.config.io_timeout,
            cancel,
            "reading HTTP response headers",
            read_response_headers(&mut reader),
        )
        .await?;

        let framing = determine_response_framing(&req.method, status, &headers)?;
        let body: Box<dyn AsyncBufRead + Unpin + Send> = match framing {
            ResponseFraming::Empty => Box::new(tokio::io::empty()),
            ResponseFraming::Chunked => Box::new(BufReader::with_capacity(
                16 * 1024,
                ChunkedBodyReader::new(reader),
            )),
            ResponseFraming::ContentLength(len) => Box::new(ExactLengthReader::new(reader, len)),
            ResponseFraming::CloseDelimited => Box::new(reader),
        };

        Ok(StreamingHttpResponse {
            status,
            headers,
            body,
        })
    }

    /// Execute an HTTP/1.1 request and buffer the complete response body up to
    /// `config.max_response_bytes` (default: 64 MiB).
    pub async fn send(
        &self,
        req: &HttpRequest,
        cancel: &CancellationToken,
    ) -> CairnResult<HttpResponse> {
        let mut streaming = self.send_streaming(req, cancel).await?;
        let max_bytes = self.config.max_response_bytes;

        if let Some(cl_raw) = streaming.header("content-length") {
            if let Ok(cl) = cl_raw.trim().parse::<u64>() {
                if cl > max_bytes as u64 {
                    return Err(CairnError::protocol(format!(
                        "HTTP response Content-Length ({cl} bytes) exceeds safety limit ({max_bytes} bytes)"
                    )));
                }
            }
        }

        let body = run_cancellable_timeout(
            self.config.io_timeout,
            cancel,
            "reading HTTP response body",
            async {
                let mut out = Vec::new();
                let mut chunk = [0u8; 16 * 1024];
                loop {
                    let n = streaming.body.read(&mut chunk).await.map_err(|e| {
                        CairnError::protocol(format!("HTTP response body read failed: {e}"))
                    })?;
                    if n == 0 {
                        break;
                    }
                    if out.len().saturating_add(n) > max_bytes {
                        return Err(CairnError::protocol(format!(
                            "HTTP response body exceeded safety limit ({max_bytes} bytes)"
                        )));
                    }
                    out.extend_from_slice(&chunk[..n]);
                }
                Ok(out)
            },
        )
        .await?;

        Ok(HttpResponse {
            status: streaming.status,
            headers: streaming.headers,
            body,
        })
    }

    async fn connect(&self, cancel: &CancellationToken) -> CairnResult<HttpStream> {
        let tcp = run_cancellable_timeout(
            self.config.connect_timeout,
            cancel,
            "connecting TCP socket",
            async {
                if let Some(tunnel_addr) = self.config.tunnel_local_addr {
                    TcpStream::connect(tunnel_addr).await.map_err(|e| {
                        CairnError::network(format!(
                            "failed to connect via SSH tunnel `{tunnel_addr}`: {e}"
                        ))
                    })
                } else {
                    let target_host = strip_ipv6_brackets(&self.config.host);
                    TcpStream::connect((target_host, self.config.port))
                        .await
                        .map_err(|e| {
                            CairnError::network(format!(
                                "failed to connect to `{}:{}`: {e}",
                                self.config.host, self.config.port
                            ))
                        })
                }
            },
        )
        .await?;

        let _ = tcp.set_nodelay(true);

        if let Some(tls_cfg) = self.tls_config.as_ref() {
            let server_name = parse_server_name(&self.config.host)?;
            let connector = TlsConnector::from(Arc::clone(tls_cfg));
            let tls_stream = run_cancellable_timeout(
                self.config.connect_timeout,
                cancel,
                "performing TLS handshake",
                async {
                    connector.connect(server_name, tcp).await.map_err(|e| {
                        CairnError::tls(format!(
                            "TLS handshake with `{}` failed: {e}",
                            self.config.host
                        ))
                    })
                },
            )
            .await?;
            Ok(HttpStream::Tls(Box::new(tls_stream)))
        } else {
            Ok(HttpStream::Plain(tcp))
        }
    }

    fn build_request_head(&self, req: &HttpRequest) -> CairnResult<Vec<u8>> {
        validate_http_method(&req.method)?;
        validate_http_target(&req.path_and_query)?;

        let mut has_host = false;
        let mut has_user_agent = false;
        let mut has_accept_encoding = false;

        for (name, value) in &req.headers {
            validate_header_name(name)?;
            validate_header_value(value)?;
            if name.eq_ignore_ascii_case("host") {
                has_host = true;
            } else if name.eq_ignore_ascii_case("user-agent") {
                has_user_agent = true;
            } else if name.eq_ignore_ascii_case("accept-encoding") {
                has_accept_encoding = true;
            } else if name.eq_ignore_ascii_case("transfer-encoding") {
                return Err(CairnError::invalid_input(
                    "caller-supplied Transfer-Encoding header is not permitted",
                ));
            }
        }

        let mut head = String::with_capacity(256);
        head.push_str(&req.method);
        head.push(' ');
        head.push_str(&req.path_and_query);
        head.push_str(" HTTP/1.1\r\n");

        if !has_host {
            head.push_str("Host: ");
            head.push_str(&self.config.host_header_value());
            head.push_str("\r\n");
        }
        if !has_user_agent {
            head.push_str("User-Agent: cairn/0.1\r\n");
        }
        if !has_accept_encoding {
            head.push_str("Accept-Encoding: identity\r\n");
        }
        head.push_str("Connection: close\r\n");

        for (name, value) in &req.headers {
            if name.eq_ignore_ascii_case("connection")
                || name.eq_ignore_ascii_case("content-length")
            {
                continue;
            }
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }

        let needs_content_length =
            !req.body.is_empty() || matches!(req.method.as_str(), "POST" | "PUT" | "PATCH");
        if needs_content_length {
            head.push_str(&format!("Content-Length: {}\r\n", req.body.len()));
        }
        head.push_str("\r\n");
        Ok(head.into_bytes())
    }
}

/// Percent-encode a single URL path segment per RFC 3986 unreserved characters,
/// additionally encoding literal `.` and `..` segments to prevent path traversal.
pub fn percent_encode_path_segment(segment: &str) -> String {
    if segment == "." {
        return "%2E".to_string();
    }
    if segment == ".." {
        return "%2E%2E".to_string();
    }
    percent_encode_rfc3986(segment)
}

/// Percent-encode a URL query key or value per RFC 3986 unreserved characters.
pub fn percent_encode_query_component(value: &str) -> String {
    percent_encode_rfc3986(value)
}

fn percent_encode_rfc3986(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if is_rfc3986_unreserved(byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn is_rfc3986_unreserved(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~')
}

/// Build an HTTP `Basic <base64>` Authorization header value while zeroizing the
/// intermediate `username:password` buffer.
pub fn encode_basic_auth(username: &str, password: &str) -> String {
    let raw = Zeroizing::new(format!("{username}:{password}"));
    let encoded = base64::engine::general_purpose::STANDARD.encode(raw.as_bytes());
    format!("Basic {encoded}")
}

/// Lowercase hexadecimal SHA-256 digest.
pub fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    hex_lower(&digest)
}

/// Pure-Rust RFC 2104 HMAC-SHA256 backed by `sha2::Sha256` with zeroized key pads.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for idx in 0..BLOCK_SIZE {
        ipad[idx] ^= key_block[idx];
        opad[idx] ^= key_block[idx];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let outer_hash = outer.finalize();

    key_block.zeroize();
    ipad.zeroize();
    opad.zeroize();

    let mut out = [0u8; 32];
    out.copy_from_slice(&outer_hash);
    out
}

/// Format current UTC wall-clock time as AWS SigV4 `YYYYMMDDTHHMMSSZ`.
pub fn format_amz_date_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_amz_date_from_unix_secs(secs)
}

/// Format Unix epoch seconds as AWS SigV4 UTC timestamp `YYYYMMDDTHHMMSSZ`.
pub fn format_amz_date_from_unix_secs(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

    // Howard Hinnant civil-from-days algorithm (days since 1970-01-01).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}{m:02}{d:02}T{hour:02}{min:02}{sec:02}Z")
}

/// Parameters for AWS Signature Version 4 request signing (DynamoDB, OpenSearch, etc.).
pub struct AwsSigV4Params<'a> {
    pub method: &'a str,
    pub host: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub region: &'a str,
    pub service: &'a str,
    pub access_key_id: &'a str,
    pub secret_access_key: &'a SecretString,
    pub session_token: Option<&'a SecretString>,
    /// UTC timestamp formatted as `YYYYMMDDTHHMMSSZ` (see `format_amz_date_now`).
    pub amz_date: &'a str,
    /// Additional request headers to include in the canonical signature (e.g. `Content-Type`,
    /// `X-Amz-Target`). Callers should also attach these headers to the outgoing `HttpRequest`.
    pub extra_headers: &'a [(&'a str, &'a str)],
    pub payload: &'a [u8],
    /// When `true`, signs and emits `X-Amz-Content-Sha256` (recommended for DynamoDB / OpenSearch).
    pub include_payload_sha256_header: bool,
}

impl fmt::Debug for AwsSigV4Params<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsSigV4Params")
            .field("method", &self.method)
            .field("host", &self.host)
            .field("path", &self.path)
            .field("region", &self.region)
            .field("service", &self.service)
            .field("access_key_id", &REDACTED_MARKER)
            .field("secret_access_key", &REDACTED_MARKER)
            .field(
                "session_token",
                &self.session_token.map(|_| REDACTED_MARKER),
            )
            .field("amz_date", &self.amz_date)
            .field("payload_bytes", &self.payload.len())
            .finish()
    }
}

/// Compute AWS Signature Version 4 authentication headers (`Host`, `X-Amz-Date`, optional
/// `X-Amz-Content-Sha256`, optional `X-Amz-Security-Token`, and `Authorization`).
pub fn sign_aws_sigv4(params: &AwsSigV4Params<'_>) -> CairnResult<Vec<(String, String)>> {
    validate_http_method(params.method)?;
    validate_header_value(params.host)?;
    validate_header_value(params.region)?;
    validate_header_value(params.service)?;
    validate_header_value(params.access_key_id)?;
    if params.host.trim().is_empty()
        || params.region.trim().is_empty()
        || params.service.trim().is_empty()
        || params.access_key_id.trim().is_empty()
    {
        return Err(CairnError::invalid_input(
            "AWS SigV4 requires non-empty host, region, service, and access_key_id",
        ));
    }

    let date_bytes = params.amz_date.as_bytes();
    let valid_date = date_bytes.len() == 16
        && date_bytes[8] == b'T'
        && date_bytes[15] == b'Z'
        && date_bytes[..8].iter().all(u8::is_ascii_digit)
        && date_bytes[9..15].iter().all(u8::is_ascii_digit);
    if !valid_date {
        return Err(CairnError::invalid_input(
            "AWS SigV4 amz_date must match YYYYMMDDTHHMMSSZ",
        ));
    }
    let date_stamp = &params.amz_date[..8];

    let payload_hash = sha256_hex(params.payload);
    let canonical_uri = build_sigv4_canonical_uri(params.path);
    let canonical_query = build_sigv4_canonical_query(params.query);

    let mut header_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut push_header = |k: &str, v: &str| -> CairnResult<()> {
        validate_header_name(k)?;
        validate_header_value(v)?;
        let lower = k.to_ascii_lowercase();
        if lower == "authorization" {
            return Ok(());
        }
        header_map
            .entry(lower)
            .or_default()
            .push(normalize_sigv4_header_value(v));
        Ok(())
    };

    push_header("host", params.host)?;
    push_header("x-amz-date", params.amz_date)?;
    if params.include_payload_sha256_header {
        push_header("x-amz-content-sha256", &payload_hash)?;
    }
    if let Some(tok) = params.session_token {
        push_header("x-amz-security-token", tok.expose())?;
    }
    for (k, v) in params.extra_headers {
        let lower = k.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host" | "x-amz-date" | "x-amz-security-token"
        ) || (params.include_payload_sha256_header && lower == "x-amz-content-sha256")
        {
            continue;
        }
        push_header(k, v)?;
    }

    let mut canonical_headers = String::new();
    let mut signed_header_names = Vec::with_capacity(header_map.len());
    for (name, values) in &header_map {
        canonical_headers.push_str(name);
        canonical_headers.push(':');
        canonical_headers.push_str(&values.join(","));
        canonical_headers.push('\n');
        signed_header_names.push(name.as_str());
    }
    let signed_headers = signed_header_names.join(";");

    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        params.method,
        canonical_uri,
        canonical_query,
        canonical_headers,
        signed_headers,
        payload_hash
    );

    let credential_scope = format!(
        "{date_stamp}/{}/{}/aws4_request",
        params.region, params.service
    );
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{credential_scope}\n{}",
        params.amz_date,
        sha256_hex(canonical_request.as_bytes())
    );

    let k_secret = Zeroizing::new(format!("AWS4{}", params.secret_access_key.expose()));
    let k_date = Zeroizing::new(hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes()));
    let k_region = Zeroizing::new(hmac_sha256(k_date.as_slice(), params.region.as_bytes()));
    let k_service = Zeroizing::new(hmac_sha256(k_region.as_slice(), params.service.as_bytes()));
    let k_signing = Zeroizing::new(hmac_sha256(k_service.as_slice(), b"aws4_request"));
    let signature = hex_lower(&hmac_sha256(
        k_signing.as_slice(),
        string_to_sign.as_bytes(),
    ));

    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}",
        params.access_key_id
    );

    let mut out = vec![
        ("Host".to_string(), params.host.trim().to_string()),
        ("X-Amz-Date".to_string(), params.amz_date.to_string()),
    ];
    if params.include_payload_sha256_header {
        out.push(("X-Amz-Content-Sha256".to_string(), payload_hash));
    }
    if let Some(tok) = params.session_token {
        out.push(("X-Amz-Security-Token".to_string(), tok.expose().to_string()));
    }
    out.push(("Authorization".to_string(), authorization));
    Ok(out)
}

fn build_sigv4_canonical_uri(path: &str) -> String {
    if path.is_empty() || path == "/" {
        return "/".to_string();
    }
    let normalized = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    normalized
        .split('/')
        .map(encode_preserving_percent_hex)
        .collect::<Vec<_>>()
        .join("/")
}

fn build_sigv4_canonical_query(query: &str) -> String {
    let trimmed = query.trim_start_matches('?');
    if trimmed.is_empty() {
        return String::new();
    }
    let mut pairs: Vec<(String, String)> = trimmed
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((k, v)) => (
                encode_preserving_percent_hex(k),
                encode_preserving_percent_hex(v),
            ),
            None => (encode_preserving_percent_hex(part), String::new()),
        })
        .collect();
    pairs.sort();
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

fn encode_preserving_percent_hex(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            out.push('%');
            out.push((bytes[i + 1] as char).to_ascii_uppercase());
            out.push((bytes[i + 2] as char).to_ascii_uppercase());
            i += 3;
            continue;
        }
        if is_rfc3986_unreserved(b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
        i += 1;
    }
    out
}

fn normalize_sigv4_header_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_space = false;
    for ch in raw.trim().chars() {
        if ch == ' ' || ch == '\t' {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn strip_ipv6_brackets(host: &str) -> &str {
    let trimmed = host.trim();
    trimmed
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(trimmed)
}

fn is_loopback_host_str(host: &str) -> bool {
    let stripped = strip_ipv6_brackets(host);
    if stripped.eq_ignore_ascii_case("localhost") {
        return true;
    }
    stripped.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn parse_host_port(authority: &str, default_port: u16) -> CairnResult<(String, u16)> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            return Err(CairnError::invalid_input(
                "unclosed IPv6 bracket in HTTP URL",
            ));
        };
        let host = after_open[..close].to_string();
        let rem = &after_open[close + 1..];
        let port = if rem.is_empty() {
            default_port
        } else if let Some(port_str) = rem.strip_prefix(':') {
            port_str
                .parse::<u16>()
                .map_err(|_| CairnError::invalid_input("invalid TCP port in HTTP URL"))?
        } else {
            return Err(CairnError::invalid_input(
                "unexpected trailing characters after IPv6 host in HTTP URL",
            ));
        };
        return Ok((host, port));
    }

    match authority.rsplit_once(':') {
        Some((h, port_str)) if !h.contains(':') => {
            let port = port_str
                .parse::<u16>()
                .map_err(|_| CairnError::invalid_input("invalid TCP port in HTTP URL"))?;
            Ok((h.to_string(), port))
        }
        _ => Ok((authority.to_string(), default_port)),
    }
}

fn validate_host(host: &str) -> CairnResult<()> {
    let stripped = strip_ipv6_brackets(host);
    if stripped.is_empty() {
        return Err(CairnError::invalid_input("HTTP host must not be empty"));
    }
    if stripped.bytes().any(|b| {
        b == b'\r'
            || b == b'\n'
            || b == b'\0'
            || b.is_ascii_whitespace()
            || b.is_ascii_control()
            || matches!(b, b'/' | b'?' | b'#' | b'@')
    }) {
        return Err(CairnError::invalid_input(
            "HTTP host contains illegal delimiter or control characters",
        ));
    }
    if stripped.contains(':') && stripped.parse::<std::net::Ipv6Addr>().is_err() {
        return Err(CairnError::invalid_input(
            "HTTP host may contain `:` only for valid IPv6 addresses",
        ));
    }
    Ok(())
}

fn validate_http_method(method: &str) -> CairnResult<()> {
    if method.is_empty() || !method.bytes().all(|b| b.is_ascii_uppercase() || b == b'-') {
        return Err(CairnError::invalid_input(
            "HTTP method must be a non-empty uppercase ASCII token",
        ));
    }
    Ok(())
}

fn validate_http_target(target: &str) -> CairnResult<()> {
    if !target.starts_with('/') {
        return Err(CairnError::invalid_input(
            "HTTP request path must start with `/`",
        ));
    }
    if target.bytes().any(|b| {
        b == b'\r' || b == b'\n' || b == b'\0' || b.is_ascii_whitespace() || b.is_ascii_control()
    }) {
        return Err(CairnError::invalid_input(
            "HTTP request target contains forbidden whitespace or control bytes",
        ));
    }
    Ok(())
}

fn validate_header_name(name: &str) -> CairnResult<()> {
    if name.is_empty() || !name.bytes().all(is_http_token_byte) {
        return Err(CairnError::invalid_input(
            "HTTP header name contains invalid token characters",
        ));
    }
    Ok(())
}

fn validate_header_value(value: &str) -> CairnResult<()> {
    if value
        .bytes()
        .any(|b| b == b'\r' || b == b'\n' || b == b'\0')
    {
        return Err(CairnError::invalid_input(
            "HTTP header value must not contain CR, LF, or NUL bytes",
        ));
    }
    Ok(())
}

fn is_http_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

async fn run_cancellable_timeout<T, F>(
    timeout: Duration,
    cancel: &CancellationToken,
    stage: &'static str,
    fut: F,
) -> CairnResult<T>
where
    F: Future<Output = CairnResult<T>>,
{
    if cancel.is_cancelled() {
        return Err(CairnError::Cancelled);
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(CairnError::Cancelled),
        res = tokio::time::timeout(timeout, fut) => {
            match res {
                Ok(inner) => inner,
                Err(_) => Err(CairnError::timeout(format!(
                    "HTTP operation timed out after {}ms while {stage}",
                    timeout.as_millis()
                ))),
            }
        }
    }
}

enum ResponseFraming {
    Empty,
    Chunked,
    ContentLength(u64),
    CloseDelimited,
}

fn determine_response_framing(
    method: &str,
    status: u16,
    headers: &[(String, String)],
) -> CairnResult<ResponseFraming> {
    if method.eq_ignore_ascii_case("HEAD")
        || status == 204
        || status == 304
        || (100..200).contains(&status)
    {
        return Ok(ResponseFraming::Empty);
    }

    let is_chunked = headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding")
            && v.split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("chunked"))
    });
    if is_chunked {
        return Ok(ResponseFraming::Chunked);
    }

    let mut content_length: Option<u64> = None;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("content-length") {
            let parsed = v.trim().parse::<u64>().map_err(|_| {
                CairnError::protocol("HTTP response contains invalid Content-Length header")
            })?;
            if let Some(prev) = content_length {
                if prev != parsed {
                    return Err(CairnError::protocol(
                        "HTTP response contains conflicting Content-Length headers",
                    ));
                }
            } else {
                content_length = Some(parsed);
            }
        }
    }

    if let Some(len) = content_length {
        return Ok(ResponseFraming::ContentLength(len));
    }

    Ok(ResponseFraming::CloseDelimited)
}

async fn read_response_headers<R: AsyncBufRead + Unpin>(
    reader: &mut R,
) -> CairnResult<(u16, Vec<(String, String)>)> {
    let mut interim_count = 0usize;
    let mut total_bytes = 0usize;

    loop {
        let mut status_line = Vec::new();
        let read_len = read_line_bounded(
            reader,
            &mut status_line,
            MAX_HTTP_HEADER_BYTES.saturating_sub(total_bytes),
        )
        .await?;
        if read_len == 0 {
            return Err(CairnError::protocol(
                "HTTP server closed connection before sending status line",
            ));
        }
        total_bytes += read_len;

        let status_str = std::str::from_utf8(&status_line)
            .map_err(|_| CairnError::protocol("HTTP status line is not valid UTF-8"))?
            .trim_end_matches(['\r', '\n']);

        let status = parse_status_line(status_str)?;
        let mut headers = Vec::new();

        loop {
            let mut line = Vec::new();
            let line_len = read_line_bounded(
                reader,
                &mut line,
                MAX_HTTP_HEADER_BYTES.saturating_sub(total_bytes),
            )
            .await?;
            if line_len == 0 {
                return Err(CairnError::protocol(
                    "HTTP response truncated inside headers",
                ));
            }
            total_bytes += line_len;

            let line_str = std::str::from_utf8(&line)
                .map_err(|_| CairnError::protocol("HTTP response header is not valid UTF-8"))?
                .trim_end_matches(['\r', '\n']);
            if line_str.is_empty() {
                break;
            }
            let Some((name, val)) = line_str.split_once(':') else {
                return Err(CairnError::protocol(
                    "malformed HTTP response header (missing colon)",
                ));
            };
            headers.push((name.trim().to_string(), val.trim().to_string()));
        }

        if (100..200).contains(&status) {
            interim_count += 1;
            if interim_count > MAX_INTERIM_RESPONSES {
                return Err(CairnError::protocol(
                    "HTTP server sent excessive 1xx interim responses",
                ));
            }
            continue;
        }

        return Ok((status, headers));
    }
}

fn parse_status_line(line: &str) -> CairnResult<u16> {
    let mut parts = line.split_ascii_whitespace();
    let Some(version) = parts.next() else {
        return Err(CairnError::protocol("empty HTTP status line"));
    };
    if !version.starts_with("HTTP/1.") {
        return Err(CairnError::protocol(format!(
            "unsupported HTTP response version `{version}`"
        )));
    }
    let Some(code_str) = parts.next() else {
        return Err(CairnError::protocol("missing HTTP status code"));
    };
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(CairnError::protocol("malformed HTTP status code"));
    }
    code_str
        .parse::<u16>()
        .map_err(|_| CairnError::protocol("invalid HTTP status code"))
}

async fn read_line_bounded<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> CairnResult<usize> {
    let mut total = 0usize;
    loop {
        let available = reader
            .fill_buf()
            .await
            .map_err(|e| CairnError::network(format!("HTTP header read failed: {e}")))?;
        if available.is_empty() {
            return Ok(total);
        }
        let (take, done) = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => (pos + 1, true),
            None => (available.len(), false),
        };
        if total.saturating_add(take) > max_bytes {
            return Err(CairnError::protocol(format!(
                "HTTP response headers exceeded safety limit ({MAX_HTTP_HEADER_BYTES} bytes)"
            )));
        }
        out.extend_from_slice(&available[..take]);
        reader.consume(take);
        total += take;
        if done {
            return Ok(total);
        }
    }
}

enum HttpStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl AsyncRead for HttpStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for HttpStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

/// Exact-length HTTP body reader that surfaces `UnexpectedEof` on truncated `Content-Length` bodies.
struct ExactLengthReader<R> {
    inner: R,
    remaining: u64,
}

impl<R> ExactLengthReader<R> {
    fn new(inner: R, remaining: u64) -> Self {
        Self { inner, remaining }
    }
}

impl<R: AsyncBufRead + Unpin> AsyncRead for ExactLengthReader<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.remaining == 0 || buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let rem = this.remaining;
        match Pin::new(&mut this.inner).poll_fill_buf(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(err)) => Poll::Ready(Err(err)),
            Poll::Ready(Ok(available)) => {
                if available.is_empty() {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("truncated HTTP response body ({rem} bytes remaining)"),
                    )));
                }
                let to_copy = available
                    .len()
                    .min(buf.remaining())
                    .min(usize::try_from(rem).unwrap_or(usize::MAX));
                buf.put_slice(&available[..to_copy]);
                Pin::new(&mut this.inner).consume(to_copy);
                this.remaining -= to_copy as u64;
                Poll::Ready(Ok(()))
            }
        }
    }
}

impl<R: AsyncBufRead + Unpin> AsyncBufRead for ExactLengthReader<R> {
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        let this = self.get_mut();
        let rem = this.remaining;
        if rem == 0 {
            return Poll::Ready(Ok(&[]));
        }
        match Pin::new(&mut this.inner).poll_fill_buf(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(err)) => Poll::Ready(Err(err)),
            Poll::Ready(Ok(available)) => {
                if available.is_empty() {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        format!("truncated HTTP response body ({rem} bytes remaining)"),
                    )));
                }
                let cap = available
                    .len()
                    .min(usize::try_from(rem).unwrap_or(usize::MAX));
                Poll::Ready(Ok(&available[..cap]))
            }
        }
    }

    fn consume(self: Pin<&mut Self>, amt: usize) {
        let this = self.get_mut();
        let capped = amt.min(usize::try_from(this.remaining).unwrap_or(usize::MAX));
        Pin::new(&mut this.inner).consume(capped);
        this.remaining -= capped as u64;
    }
}

enum ChunkedState {
    ReadSizeLine { line: Vec<u8> },
    ReadData { remaining: usize },
    ExpectDataCr,
    ExpectDataLf,
    ReadTrailers { line: Vec<u8>, total_bytes: usize },
    Done,
}

/// Incremental RFC 9112 `Transfer-Encoding: chunked` streaming decoder.
struct ChunkedBodyReader<R> {
    inner: R,
    state: ChunkedState,
}

impl<R> ChunkedBodyReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            state: ChunkedState::ReadSizeLine { line: Vec::new() },
        }
    }
}

impl<R: AsyncBufRead + Unpin> AsyncRead for ChunkedBodyReader<R> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let this = self.get_mut();

        loop {
            let mut next_state: Option<ChunkedState> = None;
            let mut produced_bytes = false;

            match &mut this.state {
                ChunkedState::Done => return Poll::Ready(Ok(())),
                ChunkedState::ReadSizeLine { line } => {
                    let available = match Pin::new(&mut this.inner).poll_fill_buf(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                        Poll::Ready(Ok(data)) => data,
                    };
                    if available.is_empty() {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "truncated HTTP chunked response (missing chunk size line)",
                        )));
                    }
                    let (take, saw_nl) = match available.iter().position(|&b| b == b'\n') {
                        Some(pos) => (pos + 1, true),
                        None => (available.len(), false),
                    };
                    if line.len().saturating_add(take) > MAX_CHUNK_LINE_BYTES {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "HTTP chunk size line exceeded safety limit",
                        )));
                    }
                    line.extend_from_slice(&available[..take]);
                    Pin::new(&mut this.inner).consume(take);

                    if saw_nl {
                        if !line.ends_with(b"\r\n") {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "malformed HTTP chunk size line (missing CRLF)",
                            )));
                        }
                        let raw_str = match std::str::from_utf8(&line[..line.len() - 2]) {
                            Ok(s) => s,
                            Err(_) => {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "invalid UTF-8 in HTTP chunk size line",
                                )));
                            }
                        };
                        let hex_part = raw_str.split(';').next().unwrap_or("").trim();
                        if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "invalid HTTP chunk size header",
                            )));
                        }
                        let chunk_len = match usize::from_str_radix(hex_part, 16) {
                            Ok(len) => len,
                            Err(_) => {
                                return Poll::Ready(Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "invalid hex HTTP chunk size",
                                )));
                            }
                        };
                        if chunk_len == 0 {
                            next_state = Some(ChunkedState::ReadTrailers {
                                line: Vec::new(),
                                total_bytes: 0,
                            });
                        } else {
                            next_state = Some(ChunkedState::ReadData {
                                remaining: chunk_len,
                            });
                        }
                    }
                }
                ChunkedState::ReadData { remaining } => {
                    let available = match Pin::new(&mut this.inner).poll_fill_buf(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                        Poll::Ready(Ok(data)) => data,
                    };
                    if available.is_empty() {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "truncated HTTP chunked response body",
                        )));
                    }
                    let to_copy = available.len().min(buf.remaining()).min(*remaining);
                    buf.put_slice(&available[..to_copy]);
                    Pin::new(&mut this.inner).consume(to_copy);
                    *remaining -= to_copy;
                    if *remaining == 0 {
                        next_state = Some(ChunkedState::ExpectDataCr);
                    }
                    produced_bytes = true;
                }
                ChunkedState::ExpectDataCr => {
                    let available = match Pin::new(&mut this.inner).poll_fill_buf(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                        Poll::Ready(Ok(data)) => data,
                    };
                    if available.is_empty() {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "truncated HTTP chunked response (missing chunk CR)",
                        )));
                    }
                    if available[0] != b'\r' {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "malformed HTTP chunked body (expected CR)",
                        )));
                    }
                    Pin::new(&mut this.inner).consume(1);
                    next_state = Some(ChunkedState::ExpectDataLf);
                }
                ChunkedState::ExpectDataLf => {
                    let available = match Pin::new(&mut this.inner).poll_fill_buf(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                        Poll::Ready(Ok(data)) => data,
                    };
                    if available.is_empty() {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "truncated HTTP chunked response (missing chunk LF)",
                        )));
                    }
                    if available[0] != b'\n' {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "malformed HTTP chunked body (expected LF)",
                        )));
                    }
                    Pin::new(&mut this.inner).consume(1);
                    next_state = Some(ChunkedState::ReadSizeLine { line: Vec::new() });
                }
                ChunkedState::ReadTrailers { line, total_bytes } => {
                    let available = match Pin::new(&mut this.inner).poll_fill_buf(cx) {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                        Poll::Ready(Ok(data)) => data,
                    };
                    if available.is_empty() {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "truncated HTTP chunked response (missing 0-chunk terminator CRLF)",
                        )));
                    }
                    let (take, saw_nl) = match available.iter().position(|&b| b == b'\n') {
                        Some(pos) => (pos + 1, true),
                        None => (available.len(), false),
                    };
                    if total_bytes.saturating_add(take) > MAX_CHUNK_TRAILER_BYTES {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "HTTP chunked trailers exceeded safety limit",
                        )));
                    }
                    line.extend_from_slice(&available[..take]);
                    *total_bytes += take;
                    Pin::new(&mut this.inner).consume(take);

                    if saw_nl {
                        if line.as_slice() == b"\r\n" {
                            next_state = Some(ChunkedState::Done);
                        } else if !line.ends_with(b"\r\n") {
                            return Poll::Ready(Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "malformed HTTP chunked trailer line",
                            )));
                        } else {
                            line.clear();
                        }
                    }
                }
            }

            if let Some(state) = next_state {
                this.state = state;
            }
            if produced_bytes {
                return Poll::Ready(Ok(()));
            }
        }
    }
}
