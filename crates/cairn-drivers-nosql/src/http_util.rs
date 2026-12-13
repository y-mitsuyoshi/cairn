//! Shared HTTP helpers for the Elasticsearch / OpenSearch, DynamoDB, and CouchDB drivers.

use cairn_core::http_client::{HttpClientConfig, HttpScheme};

/// Maximum bytes of a non-JSON HTTP error body echoed back inside driver error messages.
pub const MAX_ERROR_BODY_PREVIEW_BYTES: usize = 512;

/// Truncate `input` to at most `max_bytes` bytes WITHOUT splitting a multi-byte UTF-8 character
/// (byte-index slicing such as `&s[..512]` panics on a non-char-boundary).
pub fn truncate_utf8_preview(input: &str, max_bytes: usize) -> &str {
    if input.len() <= max_bytes {
        return input;
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input.get(..end).unwrap_or("")
}

/// Render a bounded, char-boundary-safe preview of an HTTP error body.
pub fn error_body_preview(body: &str) -> String {
    let trimmed = body.trim();
    let preview = truncate_utf8_preview(trimmed, MAX_ERROR_BODY_PREVIEW_BYTES);
    if preview.len() < trimmed.len() {
        format!("{preview}...")
    } else {
        preview.to_string()
    }
}

/// Returns `true` when an `http(s)://host[:port]/...` URL spells out an explicit port.
pub fn url_has_explicit_port(raw_url: &str) -> bool {
    let trimmed = raw_url.trim();
    let rest = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    if let Some(stripped) = host_port.strip_prefix('[') {
        return stripped
            .split_once(']')
            .is_some_and(|(_, after)| after.starts_with(':') && after.len() > 1);
    }
    host_port
        .rsplit_once(':')
        .is_some_and(|(_, port)| !port.is_empty())
}

/// Upgrade an `http://` endpoint to HTTPS when TLS is requested.
///
/// When the URL omitted the port, the default HTTP port `80` is replaced by `443` so the TLS
/// handshake (and SigV4 `Host`) never targets the plaintext port.
pub fn upgrade_to_https_if_requested(cfg: &mut HttpClientConfig, raw_url: &str, tls: bool) {
    if !tls || matches!(cfg.scheme, HttpScheme::Https) {
        return;
    }
    cfg.scheme = HttpScheme::Https;
    if !url_has_explicit_port(raw_url) && cfg.port == HttpScheme::Http.default_port() {
        cfg.port = HttpScheme::Https.default_port();
    }
}
