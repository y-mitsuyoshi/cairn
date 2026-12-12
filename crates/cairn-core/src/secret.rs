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

/// Pure-Rust redaction pipeline for URIs, connection parameters, headers, SQL/Redis auth
/// statements, and private-key PEM blocks.
pub struct Redactor;

/// Normalized secret key names (camelCase split + `-` folded to `_` during lookup).
const SECRET_KEYS_NORMALIZED: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "secret",
    "token",
    "access_token",
    "refresh_token",
    "api_key",
    "apikey",
    "x_api_key",
    "passphrase",
    "private_key",
    "client_secret",
    "authorization",
    "aws_secret_access_key",
    "aws_session_token",
    "database_password",
    "api_token",
    "ssh_password",
    "ssh_private_key",
    "ssh_passphrase",
    "cloud_credential",
    "client_key_pem",
    "private_key_pem",
];

const SECRET_KEY_SUFFIXES: &[&str] = &[
    "_password",
    "_passwd",
    "_secret",
    "_token",
    "_api_key",
    "_apikey",
    "_passphrase",
    "_private_key",
    "_credential",
    "_key_pem",
];

fn normalize_secret_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 4);
    let bytes = key.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'-' {
            out.push('_');
        } else if b.is_ascii_uppercase() {
            let prev_lower_or_digit =
                idx > 0 && (bytes[idx - 1].is_ascii_lowercase() || bytes[idx - 1].is_ascii_digit());
            let acronym_word_start = idx > 0
                && bytes[idx - 1].is_ascii_uppercase()
                && idx + 1 < bytes.len()
                && bytes[idx + 1].is_ascii_lowercase();
            if prev_lower_or_digit || acronym_word_start {
                out.push('_');
            }
            out.push(b.to_ascii_lowercase() as char);
        } else {
            out.push(b as char);
        }
    }
    out
}

fn is_secret_key_normalized(norm: &str) -> bool {
    SECRET_KEYS_NORMALIZED.contains(&norm)
        || SECRET_KEY_SUFFIXES
            .iter()
            .any(|suffix| norm.ends_with(suffix))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RedisLineContext {
    None,
    AclSetUser,
    Hello,
    Migrate,
}

impl Redactor {
    /// Redact known secret patterns from an arbitrary log, error, URI, SQL, or KV command string.
    pub fn redact(input: &str) -> String {
        let step1 = Self::redact_pem_blocks(input);
        let step2 = Self::redact_uri_credentials(&step1);
        let step3 = Self::redact_auth_headers(&step2);
        let step4 = Self::redact_sql_and_redis_secrets(&step3);
        Self::redact_key_value_pairs(&step4)
    }

    fn redact_pem_blocks(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut rest = input;
        while let Some(begin_idx) = rest.find("-----BEGIN ") {
            let after_begin = &rest[begin_idx..];
            let header_tail = &after_begin["-----BEGIN ".len()..];
            if let Some(close_rel) = header_tail.find("-----") {
                let header_label = &header_tail[..close_rel];
                if !header_label.contains('\n')
                    && header_label.to_ascii_uppercase().contains("PRIVATE KEY")
                {
                    out.push_str(&rest[..begin_idx]);
                    out.push_str(REDACTED_MARKER);
                    let body_start = "-----BEGIN ".len() + close_rel + "-----".len();
                    let body = &after_begin[body_start..];
                    if let Some(end_idx) = body.find("-----END ") {
                        let end_tail = &body[end_idx + "-----END ".len()..];
                        if let Some(end_close) = end_tail.find("-----") {
                            let consumed = body_start
                                + end_idx
                                + "-----END ".len()
                                + end_close
                                + "-----".len();
                            rest = &after_begin[consumed..];
                            continue;
                        }
                    }
                    // Unterminated private key PEM block: redact to end of input.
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
            let mut scan_end = auth_start;
            while scan_end < bytes.len() {
                let b = bytes[scan_end];
                if b.is_ascii_whitespace() || matches!(b, b'/' | b'?' | b'#' | b'>') {
                    break;
                }
                scan_end += 1;
            }
            let candidate = &input[auth_start..scan_end];

            let mut matched_at = None;
            for (idx, ch) in candidate.char_indices().rev() {
                if ch == '@' {
                    let after_at = &candidate[idx + 1..];
                    let host_first = after_at.as_bytes().first().copied();
                    if host_first.is_some_and(|b| b.is_ascii_alphanumeric() || b == b'[') {
                        matched_at = Some(idx);
                        break;
                    }
                }
            }

            if let Some(at_pos) = matched_at {
                let userinfo = &candidate[..at_pos];
                let host_and_tail = &candidate[at_pos + 1..];
                let host_len = host_and_tail
                    .bytes()
                    .take_while(|b| !matches!(b, b'\'' | b'"' | b')' | b',' | b';'))
                    .count();
                let auth_end = auth_start + at_pos + 1 + host_len;

                out.push_str(&input[cursor..auth_start]);
                if let Some(colon_pos) = userinfo.find(':') {
                    out.push_str(&userinfo[..=colon_pos]);
                    out.push_str(REDACTED_MARKER);
                } else {
                    out.push_str(REDACTED_MARKER);
                }
                out.push('@');
                out.push_str(&host_and_tail[..host_len]);
                cursor = auth_end;
            } else {
                out.push_str(&input[cursor..scan_end]);
                cursor = scan_end;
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
            let next_bearer = lower[cursor..].find("bearer").map(|i| (cursor + i, 6usize));
            let next_basic = lower[cursor..].find("basic").map(|i| (cursor + i, 5usize));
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

            let prev_ok =
                pos == 0 || (!bytes[pos - 1].is_ascii_alphanumeric() && bytes[pos - 1] != b'_');
            let after_kw = pos + kw_len;
            let has_ws = after_kw < bytes.len() && bytes[after_kw].is_ascii_whitespace();
            if !prev_ok || !has_ws {
                out.push_str(&input[cursor..after_kw]);
                cursor = after_kw;
                continue;
            }

            let mut val_start = after_kw;
            while val_start < bytes.len() && bytes[val_start].is_ascii_whitespace() {
                val_start += 1;
            }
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

    /// Redact SQL whitespace-separated secret clauses (`PASSWORD '...'`, `PASSWORD $$...$$`,
    /// `IDENTIFIED BY '...'`, `SECRET '...'`) and Redis CLI secret commands (`AUTH ...`,
    /// `HELLO ... AUTH`, `MIGRATE ... AUTH/AUTH2`, `CONFIG SET requirepass ...`,
    /// `ACL SETUSER ... ><pass>`).
    fn redact_sql_and_redis_secrets(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let bytes = input.as_bytes();
        let len = bytes.len();
        let mut i = 0usize;
        let mut redis_ctx = RedisLineContext::None;

        while i < len {
            let b = bytes[i];
            if b == b'\n' || b == b';' {
                redis_ctx = RedisLineContext::None;
            }

            // Redact Redis `ACL SETUSER ... ><password>` / `<<password>` tokens.
            if redis_ctx == RedisLineContext::AclSetUser && (b == b'>' || b == b'<') {
                let prev_ws = i == 0 || bytes[i - 1].is_ascii_whitespace();
                if prev_ws && i + 1 < len && !bytes[i + 1].is_ascii_whitespace() {
                    out.push(b as char);
                    out.push_str(REDACTED_MARKER);
                    i += 1;
                    if bytes[i] == b'\'' || bytes[i] == b'"' {
                        i = consume_quoted_literal(bytes, i, bytes[i]);
                    } else {
                        while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b';' {
                            i += 1;
                        }
                    }
                    continue;
                }
            }

            if b.is_ascii_alphabetic() || b == b'_' {
                let word_start = i;
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &input[word_start..i];
                let upper = word.to_ascii_uppercase();

                // 1. SQL `PASSWORD '...'` / `PASSWORD $$...$$` / `SECRET '...'` / `SECRET $$...$$`
                if matches!(upper.as_str(), "PASSWORD" | "SECRET") {
                    if let Some((quote_start, quote_end, quote_char)) =
                        match_ws_quoted_literal(bytes, i)
                    {
                        out.push_str(&input[word_start..quote_start]);
                        out.push(quote_char as char);
                        out.push_str(REDACTED_MARKER);
                        out.push(quote_char as char);
                        i = quote_end;
                        continue;
                    }
                    if let Some((tag_start, tag_end, literal_end)) =
                        match_ws_dollar_quoted_literal(input, bytes, i)
                    {
                        let tag = &input[tag_start..=tag_end];
                        out.push_str(&input[word_start..tag_start]);
                        out.push_str(tag);
                        out.push_str(REDACTED_MARKER);
                        out.push_str(tag);
                        i = literal_end;
                        continue;
                    }
                }

                // 2. SQL `IDENTIFIED [WITH <plugin>] BY '...'` (or `$$...$$`)
                if upper == "IDENTIFIED" {
                    if let Some((new_i, replacement)) =
                        redact_identified_by_literal(input, bytes, word_start, i)
                    {
                        out.push_str(&replacement);
                        i = new_i;
                        continue;
                    }
                }

                // 3. Redis `HELLO ... AUTH <user> <pass>` and `MIGRATE ... AUTH <pass>` / `AUTH2 <user> <pass>`
                if upper == "HELLO" && is_command_start_boundary(bytes, word_start) {
                    redis_ctx = RedisLineContext::Hello;
                } else if upper == "MIGRATE" && is_command_start_boundary(bytes, word_start) {
                    redis_ctx = RedisLineContext::Migrate;
                }

                if upper == "AUTH" {
                    if redis_ctx == RedisLineContext::Hello {
                        if let Some((new_i, replacement)) =
                            redact_redis_two_arg_auth(input, bytes, word_start, i)
                        {
                            out.push_str(&replacement);
                            i = new_i;
                            continue;
                        }
                    } else if redis_ctx == RedisLineContext::Migrate {
                        if let Some((new_i, replacement)) =
                            redact_redis_one_arg_auth(input, bytes, word_start, i)
                        {
                            out.push_str(&replacement);
                            i = new_i;
                            continue;
                        }
                    } else if is_command_start_boundary(bytes, word_start) {
                        if let Some((new_i, replacement)) =
                            redact_redis_auth_args(input, bytes, word_start, i)
                        {
                            out.push_str(&replacement);
                            i = new_i;
                            continue;
                        }
                    }
                }

                if upper == "AUTH2" && redis_ctx == RedisLineContext::Migrate {
                    if let Some((new_i, replacement)) =
                        redact_redis_two_arg_auth(input, bytes, word_start, i)
                    {
                        out.push_str(&replacement);
                        i = new_i;
                        continue;
                    }
                }

                // 4. Redis `CONFIG SET requirepass <pass>` / `CONFIG SET masterauth <pass>`
                if upper == "CONFIG" {
                    if let Some((val_start, val_end)) =
                        match_redis_config_set_secret(input, bytes, i)
                    {
                        out.push_str(&input[word_start..val_start]);
                        out.push_str(REDACTED_MARKER);
                        i = val_end;
                        continue;
                    }
                }

                // 5. Redis `ACL SETUSER ...`
                if upper == "ACL" {
                    let mut scan = i;
                    while scan < len && bytes[scan].is_ascii_whitespace() && bytes[scan] != b'\n' {
                        scan += 1;
                    }
                    let sub_start = scan;
                    while scan < len && (bytes[scan].is_ascii_alphanumeric() || bytes[scan] == b'_')
                    {
                        scan += 1;
                    }
                    if input[sub_start..scan].eq_ignore_ascii_case("SETUSER") {
                        redis_ctx = RedisLineContext::AclSetUser;
                    }
                }

                out.push_str(word);
            } else {
                let ch_len = input[i..].chars().next().map(char::len_utf8).unwrap_or(1);
                out.push_str(&input[i..i + ch_len]);
                i += ch_len;
            }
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
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
                {
                    i += 1;
                }
                let key = &input[key_start..i];
                let key_norm = normalize_secret_key(key);

                if is_secret_key_normalized(&key_norm) {
                    let mut scan = i;
                    if scan < bytes.len() && (bytes[scan] == b'"' || bytes[scan] == b'\'') {
                        scan += 1;
                    }
                    while scan < bytes.len() && bytes[scan].is_ascii_whitespace() {
                        scan += 1;
                    }
                    if scan < bytes.len() && (bytes[scan] == b'=' || bytes[scan] == b':') {
                        let sep_pos = scan;
                        scan += 1;
                        while scan < bytes.len() && bytes[scan].is_ascii_whitespace() {
                            scan += 1;
                        }
                        if scan < bytes.len() {
                            // Preserve already-redacted `Authorization: Bearer [REDACTED]` / `Basic [REDACTED]`
                            if key_norm == "authorization"
                                && starts_with_redacted_auth_scheme(&input[scan..])
                            {
                                out.push_str(key);
                                continue;
                            }

                            out.push_str(&input[key_start..=sep_pos]);
                            out.push_str(&input[sep_pos + 1..scan]);

                            let quote = bytes[scan];
                            if quote == b'\'' || quote == b'"' {
                                out.push(quote as char);
                                out.push_str(REDACTED_MARKER);
                                out.push(quote as char);
                                scan = consume_quoted_literal(bytes, scan, quote);
                            } else {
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
                let ch_len = input[i..].chars().next().map(char::len_utf8).unwrap_or(1);
                out.push_str(&input[i..i + ch_len]);
                i += ch_len;
            }
        }
        out
    }
}

/// Check whether `word_start` is at the beginning of the input/line or immediately
/// follows a command boundary (`;` or `:`) after optional horizontal whitespace.
fn is_command_start_boundary(bytes: &[u8], word_start: usize) -> bool {
    let mut back = word_start;
    while back > 0 && matches!(bytes[back - 1], b' ' | b'\t') {
        back -= 1;
    }
    back == 0 || matches!(bytes[back - 1], b'\n' | b'\r' | b';' | b':')
}

fn starts_with_redacted_auth_scheme(rest: &str) -> bool {
    let lower = rest.to_ascii_lowercase();
    let after = if let Some(tail) = lower.strip_prefix("bearer") {
        tail
    } else if let Some(tail) = lower.strip_prefix("basic") {
        tail
    } else {
        return false;
    };
    let trimmed = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
    trimmed.len() < after.len() && trimmed.starts_with("[redacted]")
}

/// Consume a quoted literal starting at `quote_pos`, handling both `\` escapes and SQL `''`/`""` doubled quotes.
fn consume_quoted_literal(bytes: &[u8], quote_pos: usize, quote: u8) -> usize {
    let mut scan = quote_pos + 1;
    while scan < bytes.len() {
        if bytes[scan] == b'\\' && scan + 1 < bytes.len() {
            scan += 2;
            continue;
        }
        if bytes[scan] == quote {
            if scan + 1 < bytes.len() && bytes[scan + 1] == quote {
                scan += 2;
                continue;
            }
            scan += 1;
            break;
        }
        scan += 1;
    }
    scan
}

/// Match one or more ASCII whitespace characters followed by a single- or double-quoted literal.
fn match_ws_quoted_literal(bytes: &[u8], pos: usize) -> Option<(usize, usize, u8)> {
    let mut scan = pos;
    while scan < bytes.len() && bytes[scan].is_ascii_whitespace() {
        scan += 1;
    }
    if scan == pos || scan >= bytes.len() {
        return None;
    }
    let q = bytes[scan];
    if q != b'\'' && q != b'"' {
        return None;
    }
    let end = consume_quoted_literal(bytes, scan, q);
    Some((scan, end, q))
}

/// Match one or more ASCII whitespace characters followed by a PostgreSQL dollar-quoted literal
/// (`$$...$$` or `$tag$...$tag$`), returning `(tag_start, opening_tag_end, full_literal_end)`.
fn match_ws_dollar_quoted_literal(
    input: &str,
    bytes: &[u8],
    pos: usize,
) -> Option<(usize, usize, usize)> {
    let mut scan = pos;
    while scan < bytes.len() && bytes[scan].is_ascii_whitespace() {
        scan += 1;
    }
    if scan == pos || bytes.get(scan) != Some(&b'$') {
        return None;
    }
    let next = *bytes.get(scan + 1)?;
    let tag_end = if next == b'$' {
        scan + 1
    } else if next.is_ascii_alphabetic() || next == b'_' {
        let mut t = scan + 2;
        while t < bytes.len() && (bytes[t].is_ascii_alphanumeric() || bytes[t] == b'_') {
            t += 1;
        }
        if bytes.get(t) != Some(&b'$') {
            return None;
        }
        t
    } else {
        return None;
    };

    let tag = &input[scan..=tag_end];
    let content_start = tag_end + 1;
    let literal_end = match input[content_start..].find(tag) {
        Some(rel) => content_start + rel + tag.len(),
        None => input.len(),
    };
    Some((scan, tag_end, literal_end))
}

/// Match and redact `IDENTIFIED [WITH <plugin>] BY '...'` or `BY $$...$$`.
fn redact_identified_by_literal(
    input: &str,
    bytes: &[u8],
    word_start: usize,
    pos: usize,
) -> Option<(usize, String)> {
    let mut scan = pos;
    let skip_ws = |idx: &mut usize| -> bool {
        let before = *idx;
        while *idx < bytes.len() && bytes[*idx].is_ascii_whitespace() {
            *idx += 1;
        }
        *idx > before
    };

    if !skip_ws(&mut scan) {
        return None;
    }
    let w1_start = scan;
    while scan < bytes.len() && (bytes[scan].is_ascii_alphanumeric() || bytes[scan] == b'_') {
        scan += 1;
    }
    let w1 = &input[w1_start..scan];

    let after_by = if w1.eq_ignore_ascii_case("BY") {
        scan
    } else if w1.eq_ignore_ascii_case("WITH") {
        if !skip_ws(&mut scan) {
            return None;
        }
        while scan < bytes.len() && !bytes[scan].is_ascii_whitespace() {
            scan += 1;
        }
        if !skip_ws(&mut scan) {
            return None;
        }
        let by_start = scan;
        while scan < bytes.len() && (bytes[scan].is_ascii_alphanumeric() || bytes[scan] == b'_') {
            scan += 1;
        }
        if !input[by_start..scan].eq_ignore_ascii_case("BY") {
            return None;
        }
        scan
    } else {
        return None;
    };

    if let Some((quote_start, quote_end, quote_char)) = match_ws_quoted_literal(bytes, after_by) {
        let mut s = String::new();
        s.push_str(&input[word_start..quote_start]);
        s.push(quote_char as char);
        s.push_str(REDACTED_MARKER);
        s.push(quote_char as char);
        return Some((quote_end, s));
    }
    if let Some((tag_start, tag_end, literal_end)) =
        match_ws_dollar_quoted_literal(input, bytes, after_by)
    {
        let tag = &input[tag_start..=tag_end];
        let mut s = String::new();
        s.push_str(&input[word_start..tag_start]);
        s.push_str(tag);
        s.push_str(REDACTED_MARKER);
        s.push_str(tag);
        return Some((literal_end, s));
    }
    None
}

/// Read one CLI token (quoted or bare) stopping before `\n` / `\r` / `;`.
fn next_cli_token(bytes: &[u8], pos: usize) -> Option<(usize, usize)> {
    let mut scan = pos;
    while scan < bytes.len() && matches!(bytes[scan], b' ' | b'\t') {
        scan += 1;
    }
    if scan == pos || scan >= bytes.len() || matches!(bytes[scan], b'\n' | b'\r' | b';') {
        return None;
    }
    let start = scan;
    let b = bytes[scan];
    if b == b'\'' || b == b'"' {
        let end = consume_quoted_literal(bytes, scan, b);
        return Some((start, end));
    }
    while scan < bytes.len() && !bytes[scan].is_ascii_whitespace() && bytes[scan] != b';' {
        scan += 1;
    }
    Some((start, scan))
}

/// Redact Redis `AUTH <pass>` or `AUTH <user> <pass>`.
fn redact_redis_auth_args(
    input: &str,
    bytes: &[u8],
    word_start: usize,
    after_auth: usize,
) -> Option<(usize, String)> {
    let (tok1_start, tok1_end) = next_cli_token(bytes, after_auth)?;
    if let Some((tok2_start, tok2_end)) = next_cli_token(bytes, tok1_end) {
        let mut s = String::new();
        s.push_str(&input[word_start..tok2_start]);
        s.push_str(REDACTED_MARKER);
        return Some((tok2_end, s));
    }
    let mut s = String::new();
    s.push_str(&input[word_start..tok1_start]);
    s.push_str(REDACTED_MARKER);
    Some((tok1_end, s))
}

fn redact_redis_one_arg_auth(
    input: &str,
    bytes: &[u8],
    word_start: usize,
    after_auth: usize,
) -> Option<(usize, String)> {
    let (tok1_start, tok1_end) = next_cli_token(bytes, after_auth)?;
    let mut s = String::new();
    s.push_str(&input[word_start..tok1_start]);
    s.push_str(REDACTED_MARKER);
    Some((tok1_end, s))
}

fn redact_redis_two_arg_auth(
    input: &str,
    bytes: &[u8],
    word_start: usize,
    after_auth: usize,
) -> Option<(usize, String)> {
    let (_tok1_start, tok1_end) = next_cli_token(bytes, after_auth)?;
    if let Some((tok2_start, tok2_end)) = next_cli_token(bytes, tok1_end) {
        let mut s = String::new();
        s.push_str(&input[word_start..tok2_start]);
        s.push_str(REDACTED_MARKER);
        return Some((tok2_end, s));
    }
    redact_redis_one_arg_auth(input, bytes, word_start, after_auth)
}

/// Match Redis `CONFIG SET (requirepass|masterauth) <secret>`.
fn match_redis_config_set_secret(input: &str, bytes: &[u8], pos: usize) -> Option<(usize, usize)> {
    let (set_start, set_end) = next_cli_token(bytes, pos)?;
    if !input[set_start..set_end].eq_ignore_ascii_case("SET") {
        return None;
    }
    let (param_start, param_end) = next_cli_token(bytes, set_end)?;
    let param = input[param_start..param_end].trim_matches(|c| c == '"' || c == '\'');
    if !param.eq_ignore_ascii_case("requirepass") && !param.eq_ignore_ascii_case("masterauth") {
        return None;
    }
    next_cli_token(bytes, param_end)
}
