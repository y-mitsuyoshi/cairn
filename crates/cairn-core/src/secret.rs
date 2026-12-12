//! Zeroizing secret wrapper and pure-Rust credential redactor.

use std::fmt;

use zeroize::Zeroizing;

/// Constant placeholder emitted whenever secrets are formatted or redacted.
pub const REDACTED_MARKER: &str = "[REDACTED]";

/// Memory-zeroizing secret string that never leaks through `Debug` or `Display`.
///
/// Intentionally does NOT implement `serde::Serialize` to prevent accidental
/// persistence in profile files, SQLite tables, or IPC responses.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString {
    inner: Zeroizing<String>,
}

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            inner: Zeroizing::new(value.into()),
        }
    }

    /// Explicitly access the underlying secret value at the point of use.
    pub fn expose(&self) -> &str {
        self.inner.as_str()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED_MARKER)
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED_MARKER)
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

/// Pure-Rust redaction pipeline for URIs, connection parameters, headers, and PEM blocks.
pub struct Redactor;

const SECRET_KEYS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "access_token",
    "refresh_token",
    "api_key",
    "apikey",
    "passphrase",
    "private_key",
    "client_secret",
];

impl Redactor {
    /// Redact known secret patterns from an arbitrary log, error, URI, or SQL string.
    pub fn redact(input: &str) -> String {
        let step1 = Self::redact_pem_blocks(input);
        let step2 = Self::redact_uri_credentials(&step1);
        let step3 = Self::redact_auth_headers(&step2);
        Self::redact_key_value_pairs(&step3)
    }

    fn redact_pem_blocks(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut rest = input;
        while let Some(begin_idx) = rest.find("-----BEGIN ") {
            let after_begin = &rest[begin_idx..];
            if let Some(header_end) = after_begin.find("-----") {
                let _ = header_end;
            }
            if let Some(priv_pos) = after_begin.find("PRIVATE KEY-----") {
                // Only match if PRIVATE KEY----- is on the same header line as -----BEGIN
                if !after_begin[..priv_pos].contains('\n') {
                    out.push_str(&rest[..begin_idx]);
                    out.push_str(REDACTED_MARKER);
                    if let Some(end_marker) = after_begin.find("-----END ") {
                        let tail = &after_begin[end_marker..];
                        if let Some(end_line_close) = tail.find("KEY-----") {
                            let consumed = end_marker + end_line_close + "KEY-----".len();
                            rest = &after_begin[consumed..];
                            continue;
                        }
                    }
                    // Unterminated PEM block: redact to end of input.
                    return out;
                }
            }
            let advance = begin_idx + "-----BEGIN ".len();
            out.push_str(&rest[..advance]);
            rest = &rest[advance..];
        }
        out.push_str(rest);
        out
    }

    fn redact_uri_credentials(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut cursor = 0usize;
        let bytes = input.as_bytes();

        while let Some(rel) = input[cursor..].find("://") {
            let sep_idx = cursor + rel;
            let auth_start = sep_idx + 3;
            // Find end of authority segment (whitespace, '/', '?', '#', '"', '\'')
            let mut auth_end = auth_start;
            while auth_end < bytes.len() {
                let b = bytes[auth_end];
                if b.is_ascii_whitespace()
                    || matches!(b, b'/' | b'?' | b'#' | b'"' | b'\'' | b')' | b'>')
                {
                    break;
                }
                auth_end += 1;
            }
            let authority = &input[auth_start..auth_end];
            if let Some(at_pos) = authority.rfind('@') {
                let userinfo = &authority[..at_pos];
                out.push_str(&input[cursor..auth_start]);
                if let Some(colon_pos) = userinfo.find(':') {
                    out.push_str(&userinfo[..=colon_pos]);
                    out.push_str(REDACTED_MARKER);
                } else {
                    out.push_str(REDACTED_MARKER);
                }
                out.push_str(&authority[at_pos..]);
                cursor = auth_end;
            } else {
                out.push_str(&input[cursor..auth_end]);
                cursor = auth_end;
            }
        }
        out.push_str(&input[cursor..]);
        out
    }

    fn redact_auth_headers(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let lower = input.to_ascii_lowercase();
        let mut cursor = 0usize;
        let bytes = input.as_bytes();

        while cursor < input.len() {
            let next_bearer = lower[cursor..]
                .find("bearer ")
                .map(|i| (cursor + i, 7usize));
            let next_basic = lower[cursor..].find("basic ").map(|i| (cursor + i, 6usize));
            let chosen = match (next_bearer, next_basic) {
                (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };

            let Some((pos, kw_len)) = chosen else {
                out.push_str(&input[cursor..]);
                break;
            };

            // Verify word boundary before Bearer/Basic
            let prev_ok =
                pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric() && bytes[pos - 1] != b'_';
            if !prev_ok {
                out.push_str(&input[cursor..pos + kw_len]);
                cursor = pos + kw_len;
                continue;
            }

            let val_start = pos + kw_len;
            let mut val_end = val_start;
            while val_end < bytes.len()
                && !bytes[val_end].is_ascii_whitespace()
                && !matches!(bytes[val_end], b'"' | b'\'' | b',' | b';' | b')' | b'}')
            {
                val_end += 1;
            }

            out.push_str(&input[cursor..val_start]);
            if val_end > val_start {
                out.push_str(REDACTED_MARKER);
            }
            cursor = val_end;
        }
        out
    }

    fn redact_key_value_pairs(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let bytes = input.as_bytes();
        let mut i = 0usize;

        while i < bytes.len() {
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let key_start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let key = &input[key_start..i];
                let key_lower = key.to_ascii_lowercase();

                if SECRET_KEYS.contains(&key_lower.as_str()) {
                    // Allow optional closing quote if JSON-like `"password": "..."`
                    let mut scan = i;
                    let mut closing_quote = None;
                    if scan < bytes.len() && (bytes[scan] == b'"' || bytes[scan] == b'\'') {
                        closing_quote = Some(bytes[scan]);
                        scan += 1;
                    }
                    while scan < bytes.len() && bytes[scan] == b' ' {
                        scan += 1;
                    }
                    if scan < bytes.len() && (bytes[scan] == b'=' || bytes[scan] == b':') {
                        let sep_pos = scan;
                        scan += 1;
                        while scan < bytes.len() && bytes[scan] == b' ' {
                            scan += 1;
                        }
                        if scan < bytes.len() {
                            out.push_str(&input[key_start..=sep_pos]);
                            // Preserve spaces between separator and value
                            out.push_str(&input[sep_pos + 1..scan]);

                            let quote = bytes[scan];
                            if quote == b'\'' || quote == b'"' {
                                out.push(quote as char);
                                out.push_str(REDACTED_MARKER);
                                out.push(quote as char);
                                scan += 1;
                                while scan < bytes.len() {
                                    if bytes[scan] == b'\\' && scan + 1 < bytes.len() {
                                        scan += 2;
                                        continue;
                                    }
                                    if bytes[scan] == quote {
                                        scan += 1;
                                        break;
                                    }
                                    scan += 1;
                                }
                            } else {
                                let _ = closing_quote;
                                while scan < bytes.len()
                                    && !bytes[scan].is_ascii_whitespace()
                                    && !matches!(
                                        bytes[scan],
                                        b';' | b'&' | b',' | b')' | b'}' | b']'
                                    )
                                {
                                    scan += 1;
                                }
                                out.push_str(REDACTED_MARKER);
                            }
                            i = scan;
                            continue;
                        }
                    }
                }
                out.push_str(key);
            } else {
                // Advance safely by one UTF-8 character
                let ch_len = input[i..].chars().next().map(char::len_utf8).unwrap_or(1);
                out.push_str(&input[i..i + ch_len]);
                i += ch_len;
            }
        }
        out
    }
}
