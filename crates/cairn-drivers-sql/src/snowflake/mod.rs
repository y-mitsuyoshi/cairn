//! Pure-Rust Snowflake SQL REST API v2 driver built on `cairn-core::http_client`.
//!
//! Features:
//! - Pure Rust TLS (`rustls` + `ring`) against `https://{account}.snowflakecomputing.com/api/v2/statements`
//!   or custom PrivateLink / local mock endpoints (`endpoint_url`).
//! - Air-Gap enforcement via `enforce_air_gap_policy` and plaintext HTTP credential leak guard.
//! - Dual auth: Bearer PAT / OAuth2 token AND RS256 Key-Pair JWT (`cairn_core::sign_rs256_jwt`)
//!   with automatic pure-Rust RSA SPKI SHA-256 fingerprint derivation from PKCS#8 or PKCS#1 PEM keys.
//! - Full sync (`200 OK`) and async (`202 Accepted`) statement polling with multi-partition paging,
//!   typed Arrow `RecordBatch` spill (`0600`), and native `POST /api/v2/statements/{handle}/cancel`.
//! - `INFORMATION_SCHEMA.{TABLES,COLUMNS}` introspection, `SHOW DATABASES`, `GET_DDL`,
//!   `EXPLAIN USING JSON` (`parse_snowflake_explain_json`), and `SqlDialect::Snowflake` Read-Only guard.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use arrow_array::builder::{
    BinaryBuilder, BooleanBuilder, Float64Builder, Int64Builder, StringBuilder,
};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use cairn_core::secret::REDACTED_MARKER;
use cairn_core::{
    default_spill_dir, enforce_air_gap_policy, explain_sql_template, parse_snowflake_explain_json,
    parse_text_explain_plan, percent_encode_path_segment, percent_encode_query_component,
    sign_rs256_jwt, split_statements, ArrowPageWriter, CairnError, CairnResult, ColumnMeta,
    ColumnSummary, DataSourceDriver, EngineId, ExecutionContext, ExplainPlanResult, HealthStatus,
    HttpClient, HttpClientConfig, HttpRequest, HttpScheme, Paradigm, Redactor, RelationalDriver,
    RelationalExecutionOutcome, RelationalSchema, SchemaNamespace, SecretString, SqlDialect,
    StatementKind, TableMeta, DEFAULT_HTTP_IO_TIMEOUT,
};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::ssh::DEFAULT_CONNECT_TIMEOUT;
use crate::strip_leading_explain_prefix;
use crate::tls::{ensure_rustls_ring_provider, TlsConfig};

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Relational];
const DEFAULT_STATEMENT_TIMEOUT_SECS: u64 = 120;
const CANCEL_RPC_TIMEOUT: Duration = Duration::from_secs(5);
const JWT_LIFETIME_SECS: u64 = 3540;
const JWT_REFRESH_MARGIN_SECS: u64 = 60;

/// Authentication method for Snowflake SQL REST API v2.
#[derive(Clone)]
pub enum SnowflakeAuth {
    /// OAuth 2.0 access token or Programmatic Access Token (PAT).
    BearerToken {
        token: SecretString,
        /// Optional explicit `X-Snowflake-Authorization-Token-Type` header value
        /// (e.g. `"OAUTH"` or `"PROGRAMMATIC_ACCESS_TOKEN"`).
        token_type: Option<String>,
    },
    /// Snowflake Key-Pair Authentication signed with RS256 JWT (`cairn_core::sign_rs256_jwt`).
    KeyPairJwt {
        username: String,
        private_key_pem: SecretString,
        /// Optional pre-computed `SHA256:<base64>` public key fingerprint. When `None`, derived
        /// automatically in pure Rust from `private_key_pem`.
        public_key_fp_sha256: Option<String>,
    },
}

impl fmt::Debug for SnowflakeAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BearerToken { token_type, .. } => f
                .debug_struct("SnowflakeAuth::BearerToken")
                .field("token", &REDACTED_MARKER)
                .field("token_type", token_type)
                .finish(),
            Self::KeyPairJwt {
                username,
                public_key_fp_sha256,
                ..
            } => f
                .debug_struct("SnowflakeAuth::KeyPairJwt")
                .field("username", username)
                .field("private_key_pem", &REDACTED_MARKER)
                .field("public_key_fp_sha256", public_key_fp_sha256)
                .finish(),
        }
    }
}

/// Connection parameters for Snowflake SQL REST API v2.
#[derive(Clone)]
pub struct SnowflakeConnectOptions {
    /// Snowflake account identifier (e.g. `"orgname-accountname"` or `"xy12345.us-east-1"`).
    pub account: String,
    pub auth: SnowflakeAuth,
    pub warehouse: Option<String>,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub role: Option<String>,
    /// Optional endpoint URL override (defaults to `https://{account}.snowflakecomputing.com`).
    pub endpoint_url: Option<String>,
    pub read_only: bool,
    pub air_gapped: bool,
    pub tls: TlsConfig,
    pub spill_dir: Option<PathBuf>,
    pub connect_timeout: Option<Duration>,
    pub io_timeout: Option<Duration>,
    /// Initial poll interval for async `202` statements (defaults to 100ms).
    pub poll_interval: Option<Duration>,
}

impl fmt::Debug for SnowflakeConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SnowflakeConnectOptions")
            .field("account", &self.account)
            .field("auth", &self.auth)
            .field("warehouse", &self.warehouse)
            .field("database", &self.database)
            .field("schema", &self.schema)
            .field("role", &self.role)
            .field("endpoint_url", &self.endpoint_url)
            .field("read_only", &self.read_only)
            .field("air_gapped", &self.air_gapped)
            .field("tls", &self.tls)
            .field("spill_dir", &self.spill_dir)
            .field("connect_timeout", &self.connect_timeout)
            .field("io_timeout", &self.io_timeout)
            .finish()
    }
}

fn validate_snowflake_account(account: &str) -> CairnResult<String> {
    let trimmed = account.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || trimmed.contains("..")
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(CairnError::invalid_input(
            "Snowflake account identifier must be 1..=256 characters matching [A-Za-z0-9._-]",
        ));
    }
    Ok(trimmed.to_string())
}

/// Normalize a Snowflake account identifier for Key-Pair JWT `iss`/`sub` claims:
/// strips optional `.snowflakecomputing.com` suffix, removes legacy region qualifiers after `.`,
/// and uppercases.
pub fn normalize_snowflake_jwt_account(account: &str) -> String {
    let stripped = account
        .trim()
        .strip_suffix(".snowflakecomputing.com")
        .unwrap_or(account.trim());
    let base = stripped.split('.').next().unwrap_or(stripped);
    base.to_ascii_uppercase()
}

// ---------------------------------------------------------------------------
// Minimal Pure-Rust ASN.1 DER RSA Public Key Fingerprint Extraction
// ---------------------------------------------------------------------------

fn read_der_tlv(input: &[u8], expected_tag: u8) -> CairnResult<(&[u8], &[u8])> {
    let (&tag, rest) = input
        .split_first()
        .ok_or_else(|| CairnError::invalid_input("truncated ASN.1 DER input"))?;
    if tag != expected_tag {
        return Err(CairnError::invalid_input(format!(
            "unexpected ASN.1 DER tag 0x{tag:02x} (expected 0x{expected_tag:02x})"
        )));
    }
    let (&first_len, rest) = rest
        .split_first()
        .ok_or_else(|| CairnError::invalid_input("truncated ASN.1 DER length"))?;
    let (len, rest) = if first_len & 0x80 == 0 {
        (usize::from(first_len), rest)
    } else {
        let num_bytes = usize::from(first_len & 0x7f);
        if num_bytes == 0 || num_bytes > 4 || rest.len() < num_bytes {
            return Err(CairnError::invalid_input(
                "invalid ASN.1 DER long-form length",
            ));
        }
        let mut len = 0usize;
        for &b in &rest[..num_bytes] {
            len = (len << 8) | usize::from(b);
        }
        (len, &rest[num_bytes..])
    };
    if rest.len() < len {
        return Err(CairnError::invalid_input(
            "ASN.1 DER value exceeds buffer length",
        ));
    }
    Ok((&rest[..len], &rest[len..]))
}

fn encode_der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 6);
    out.push(tag);
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push((len & 0xff) as u8);
    } else {
        out.push(0x83);
        out.push((len >> 16) as u8);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
    }
    out.extend_from_slice(content);
    out
}

fn extract_pem_section<'a>(pem: &'a str, begin: &str, end: &str) -> Option<&'a str> {
    let start = pem.find(begin)? + begin.len();
    let rest = &pem[start..];
    let end_idx = rest.find(end)?;
    Some(&rest[..end_idx])
}

/// Derive Snowflake's `SHA256:<base64>` SubjectPublicKeyInfo (SPKI) fingerprint directly from an
/// unencrypted PKCS#8 (`BEGIN PRIVATE KEY`) or PKCS#1 (`BEGIN RSA PRIVATE KEY`) RSA private key PEM.
pub fn derive_rsa_public_key_fp_sha256(private_key_pem: &SecretString) -> CairnResult<String> {
    let normalized = private_key_pem.expose().replace("\\n", "\n");
    let (is_pkcs8, body) = if let Some(inner) = extract_pem_section(
        &normalized,
        "-----BEGIN PRIVATE KEY-----",
        "-----END PRIVATE KEY-----",
    ) {
        (true, inner)
    } else if let Some(inner) = extract_pem_section(
        &normalized,
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----END RSA PRIVATE KEY-----",
    ) {
        (false, inner)
    } else {
        return Err(CairnError::invalid_input(
            "expected PEM-encoded PKCS#8 or PKCS#1 RSA private key for Snowflake Key-Pair auth",
        ));
    };

    let clean_b64: Zeroizing<String> = Zeroizing::new(
        body.chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect::<String>(),
    );
    let der = Zeroizing::new(
        BASE64_STANDARD
            .decode(clean_b64.as_bytes())
            .map_err(|_| CairnError::invalid_input("invalid base64 in RSA private key PEM"))?,
    );

    let pkcs1_bytes: &[u8] = if is_pkcs8 {
        // PrivateKeyInfo ::= SEQUENCE { version INTEGER, algorithm SEQUENCE, privateKey OCTET STRING }
        let (seq, _) = read_der_tlv(&der, 0x30)?;
        let (_, rest) = read_der_tlv(seq, 0x02)?;
        let (_, rest) = read_der_tlv(rest, 0x30)?;
        let (octets, _) = read_der_tlv(rest, 0x04)?;
        octets
    } else {
        &der
    };

    // RSAPrivateKey ::= SEQUENCE { version INTEGER, n INTEGER, e INTEGER, ... }
    let (rsa_seq, _) = read_der_tlv(pkcs1_bytes, 0x30)?;
    let (_, rest) = read_der_tlv(rsa_seq, 0x02)?; // version
    let (modulus, rest) = read_der_tlv(rest, 0x02)?; // n
    let (exponent, _) = read_der_tlv(rest, 0x02)?; // e

    let mut pub_seq_body = Vec::with_capacity(modulus.len() + exponent.len() + 16);
    pub_seq_body.extend_from_slice(&encode_der_tlv(0x02, modulus));
    pub_seq_body.extend_from_slice(&encode_der_tlv(0x02, exponent));
    let rsa_pub_der = encode_der_tlv(0x30, &pub_seq_body);

    // rsaEncryption OID 1.2.840.113549.1.1.1 + NULL
    const RSA_ALG_ID: &[u8] = &[
        0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
    ];
    let mut bit_str_content = Vec::with_capacity(1 + rsa_pub_der.len());
    bit_str_content.push(0x00); // zero unused bits
    bit_str_content.extend_from_slice(&rsa_pub_der);
    let bit_str = encode_der_tlv(0x03, &bit_str_content);

    let mut spki_body = Vec::with_capacity(RSA_ALG_ID.len() + bit_str.len());
    spki_body.extend_from_slice(RSA_ALG_ID);
    spki_body.extend_from_slice(&bit_str);
    let spki_der = encode_der_tlv(0x30, &spki_body);

    let digest = Sha256::digest(&spki_der);
    Ok(format!("SHA256:{}", BASE64_STANDARD.encode(digest)))
}

/// Build an RS256-signed JWT for Snowflake Key-Pair Authentication using `cairn_core::sign_rs256_jwt`.
pub fn build_snowflake_keypair_jwt(
    account: &str,
    username: &str,
    private_key_pem: &SecretString,
    public_key_fp_sha256: Option<&str>,
    now_epoch_secs: u64,
) -> CairnResult<SecretString> {
    let norm_account = normalize_snowflake_jwt_account(account);
    let norm_user = username.trim().to_ascii_uppercase();
    if norm_account.is_empty() || norm_user.is_empty() {
        return Err(CairnError::invalid_input(
            "Snowflake Key-Pair JWT requires non-empty account and username",
        ));
    }

    let fp = match public_key_fp_sha256
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => {
            if raw.starts_with("SHA256:") {
                raw.to_string()
            } else {
                format!("SHA256:{raw}")
            }
        }
        None => derive_rsa_public_key_fp_sha256(private_key_pem)?,
    };

    let qualified_user = format!("{norm_account}.{norm_user}");
    let iss = format!("{qualified_user}.{fp}");
    let header = serde_json::json!({
        "alg": "RS256",
        "typ": "JWT",
    });
    let claims = serde_json::json!({
        "iss": iss,
        "sub": qualified_user,
        "iat": now_epoch_secs,
        "exp": now_epoch_secs.saturating_add(JWT_LIFETIME_SECS),
    });

    sign_rs256_jwt(&header.to_string(), &claims.to_string(), private_key_pem)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SfArrowKind {
    Int64,
    Float64,
    Bool,
    Binary,
    Utf8,
}

impl SfArrowKind {
    fn from_row_type(sf_type: &str, scale: Option<i64>, precision: Option<i64>) -> Self {
        match sf_type.trim().to_ascii_lowercase().as_str() {
            "fixed" => {
                // Only exact integers with known precision 1..=18 fit losslessly in Int64.
                // Any non-zero scale (`NUMBER(p, s)` / `DECIMAL`) or wide/unspecified precision
                // (>18 digits / >53-bit float precision) stays exact Utf8 string.
                match (precision, scale) {
                    (Some(p), Some(0)) if (1..=18).contains(&p) => Self::Int64,
                    _ => Self::Utf8,
                }
            }
            "real" | "float" | "float4" | "float8" | "double" => Self::Float64,
            "boolean" => Self::Bool,
            "binary" => Self::Binary,
            _ => Self::Utf8,
        }
    }

    fn arrow_type(self) -> DataType {
        match self {
            Self::Int64 => DataType::Int64,
            Self::Float64 => DataType::Float64,
            Self::Bool => DataType::Boolean,
            Self::Binary => DataType::Binary,
            Self::Utf8 => DataType::Utf8,
        }
    }
}

fn decode_hex_bytes(hex: &str) -> CairnResult<Vec<u8>> {
    let trimmed = hex.trim();
    if trimmed.len() % 2 != 0 {
        return Err(CairnError::protocol(
            "Snowflake BINARY hex payload has odd length",
        ));
    }
    let mut out = Vec::with_capacity(trimmed.len() / 2);
    let bytes = trimmed.as_bytes();
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])
            .ok_or_else(|| CairnError::protocol("invalid hex digit in Snowflake BINARY value"))?;
        let lo = hex_nibble(pair[1])
            .ok_or_else(|| CairnError::protocol("invalid hex digit in Snowflake BINARY value"))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_sf_schema(
    meta: &serde_json::Value,
) -> (Arc<Schema>, Vec<ColumnSummary>, Vec<SfArrowKind>) {
    let row_types = meta.get("rowType").and_then(serde_json::Value::as_array);
    let mut fields = Vec::new();
    let mut summaries = Vec::new();
    let mut kinds = Vec::new();

    if let Some(cols) = row_types {
        for (idx, col) in cols.iter().enumerate() {
            let name = col
                .get("name")
                .and_then(serde_json::Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("col_{idx}"));
            let sf_type = col
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("text");
            let scale = col.get("scale").and_then(serde_json::Value::as_i64);
            let precision = col.get("precision").and_then(serde_json::Value::as_i64);
            let nullable = col
                .get("nullable")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            let kind = SfArrowKind::from_row_type(sf_type, scale, precision);

            fields.push(Field::new(&name, kind.arrow_type(), true));
            summaries.push(ColumnSummary {
                name,
                data_type: sf_type.to_ascii_uppercase(),
                nullable,
            });
            kinds.push(kind);
        }
    }

    (Arc::new(Schema::new(fields)), summaries, kinds)
}

fn sf_cell_at(row: &serde_json::Value, col_idx: usize) -> Option<&serde_json::Value> {
    row.as_array().and_then(|arr| arr.get(col_idx))
}

fn build_sf_batch(
    schema: &Arc<Schema>,
    kinds: &[SfArrowKind],
    rows: &[serde_json::Value],
) -> CairnResult<RecordBatch> {
    let n = rows.len();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(kinds.len());

    for (col_idx, &kind) in kinds.iter().enumerate() {
        let array: ArrayRef = match kind {
            SfArrowKind::Int64 => {
                let mut b = Int64Builder::with_capacity(n);
                for row in rows {
                    match sf_cell_at(row, col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => {
                            let v = s.trim().parse::<i64>().map_err(|e| {
                                CairnError::protocol(format!(
                                    "Snowflake INT64 parse failed `{s}`: {e}"
                                ))
                            })?;
                            b.append_value(v);
                        }
                        Some(serde_json::Value::Number(num)) => {
                            let v = num.as_i64().ok_or_else(|| {
                                CairnError::protocol(format!("Snowflake INT64 overflow: {num}"))
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected Snowflake INT64 value: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            SfArrowKind::Float64 => {
                let mut b = Float64Builder::with_capacity(n);
                for row in rows {
                    match sf_cell_at(row, col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => match s.trim() {
                            "NaN" | "nan" => b.append_value(f64::NAN),
                            "Infinity" | "inf" => b.append_value(f64::INFINITY),
                            "-Infinity" | "-inf" => b.append_value(f64::NEG_INFINITY),
                            other => {
                                let v = other.parse::<f64>().map_err(|e| {
                                    CairnError::protocol(format!(
                                        "Snowflake FLOAT64 parse failed `{other}`: {e}"
                                    ))
                                })?;
                                b.append_value(v);
                            }
                        },
                        Some(serde_json::Value::Number(num)) => {
                            let v = num.as_f64().ok_or_else(|| {
                                CairnError::protocol(format!("Snowflake FLOAT64 invalid: {num}"))
                            })?;
                            b.append_value(v);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected Snowflake FLOAT64 value: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            SfArrowKind::Bool => {
                let mut b = BooleanBuilder::with_capacity(n);
                for row in rows {
                    match sf_cell_at(row, col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::Bool(v)) => b.append_value(*v),
                        Some(serde_json::Value::String(s)) => {
                            let trimmed = s.trim();
                            b.append_value(trimmed == "1" || trimmed.eq_ignore_ascii_case("true"));
                        }
                        Some(serde_json::Value::Number(num)) => {
                            b.append_value(num.as_i64().unwrap_or(0) != 0);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected Snowflake BOOLEAN value: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            SfArrowKind::Binary => {
                let mut b = BinaryBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match sf_cell_at(row, col_idx) {
                        None | Some(serde_json::Value::Null) => b.append_null(),
                        Some(serde_json::Value::String(s)) => {
                            let bytes = decode_hex_bytes(s)?;
                            b.append_value(bytes);
                        }
                        Some(other) => {
                            return Err(CairnError::protocol(format!(
                                "unexpected Snowflake BINARY value: {other}"
                            )));
                        }
                    }
                }
                Arc::new(b.finish())
            }
            SfArrowKind::Utf8 => {
                let mut b = StringBuilder::with_capacity(n, n * 16);
                for row in rows {
                    match sf_cell_at(row, col_idx) {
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

    Ok(RecordBatch::try_new(Arc::clone(schema), arrays)?)
}

fn map_sf_http_error(status: u16, body: &str) -> CairnError {
    let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
    let msg = parsed
        .as_ref()
        .and_then(|v| v.get("message").and_then(serde_json::Value::as_str))
        .unwrap_or_else(|| body.trim());
    let code = parsed
        .as_ref()
        .and_then(|v| v.get("code").and_then(serde_json::Value::as_str))
        .unwrap_or("");
    let safe_msg = Redactor::redact(msg);
    if code == "000604" || safe_msg.to_ascii_lowercase().contains("canceled") {
        return CairnError::Cancelled;
    }
    match status {
        401 | 403 => CairnError::auth_failed(format!("Snowflake HTTP {status}: {safe_msg}")),
        404 => CairnError::not_found(format!("Snowflake resource not found: {safe_msg}")),
        _ => {
            if code.is_empty() {
                CairnError::protocol(format!("Snowflake HTTP {status}: {safe_msg}"))
            } else {
                CairnError::protocol(format!("Snowflake HTTP {status} (code {code}): {safe_msg}"))
            }
        }
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn escape_sf_str(val: &str) -> String {
    val.replace('\'', "''")
}

/// Pure-Rust Snowflake SQL REST API v2 driver.
pub struct SnowflakeDriver {
    client: HttpClient,
    base_path: String,
    account: String,
    auth: SnowflakeAuth,
    cached_jwt: Mutex<Option<(SecretString, u64)>>,
    warehouse: Option<String>,
    active_database: RwLock<Option<String>>,
    active_schema: RwLock<Option<String>>,
    role: Option<String>,
    active_handles: Arc<Mutex<HashMap<Uuid, String>>>,
    spill_dir: PathBuf,
    read_only: Arc<AtomicBool>,
    poll_interval: Duration,
}

impl SnowflakeDriver {
    /// Connect to Snowflake SQL REST API v2 (or custom/mock endpoint).
    pub async fn connect(opts: SnowflakeConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();
        let account = validate_snowflake_account(&opts.account)?;

        let raw_endpoint = opts
            .endpoint_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://{account}.snowflakecomputing.com"));
        enforce_air_gap_policy(opts.air_gapped, &raw_endpoint)?;

        let (mut cfg, base_path) = HttpClientConfig::from_url(&raw_endpoint)?;
        if matches!(cfg.scheme, HttpScheme::Http) && !cfg.is_loopback_host() {
            return Err(CairnError::tls(
                "Snowflake credentials cannot be sent over plaintext HTTP to non-loopback hosts",
            ));
        }

        cfg.tls = TlsConfig {
            enabled: matches!(cfg.scheme, HttpScheme::Https),
            ..opts.tls.clone()
        };
        cfg.connect_timeout = opts
            .connect_timeout
            .filter(|d| !d.is_zero())
            .unwrap_or(DEFAULT_CONNECT_TIMEOUT);
        cfg.io_timeout = opts
            .io_timeout
            .filter(|d| !d.is_zero())
            .unwrap_or(DEFAULT_HTTP_IO_TIMEOUT);

        let client = HttpClient::new(cfg)?;
        let driver = Self {
            client,
            base_path,
            account,
            auth: opts.auth,
            cached_jwt: Mutex::new(None),
            warehouse: opts
                .warehouse
                .map(|w| w.trim().to_string())
                .filter(|w| !w.is_empty()),
            active_database: RwLock::new(
                opts.database
                    .map(|d| d.trim().to_string())
                    .filter(|d| !d.is_empty()),
            ),
            active_schema: RwLock::new(
                opts.schema
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
            ),
            role: opts
                .role
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty()),
            active_handles: Arc::new(Mutex::new(HashMap::new())),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            read_only: Arc::new(AtomicBool::new(opts.read_only)),
            poll_interval: opts
                .poll_interval
                .filter(|d| !d.is_zero())
                .unwrap_or(Duration::from_millis(100)),
        };

        // Verify auth & connectivity via lightweight query
        let cancel = CancellationToken::new();
        let _ = driver
            .submit_and_collect_statement("SELECT CURRENT_VERSION()", Uuid::new_v4(), &cancel)
            .await?;

        Ok(driver)
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn active_database(&self) -> Option<String> {
        self.active_database.read().ok().and_then(|g| g.clone())
    }

    pub fn active_schema(&self) -> Option<String> {
        self.active_schema.read().ok().and_then(|g| g.clone())
    }

    fn resolve_auth_headers(&self) -> CairnResult<(SecretString, Option<&'static str>)> {
        match &self.auth {
            SnowflakeAuth::BearerToken { token, token_type } => {
                if token.expose().trim().is_empty() {
                    return Err(CairnError::auth_failed(
                        "Snowflake Bearer token must not be empty",
                    ));
                }
                let hdr = match token_type.as_deref().map(str::trim) {
                    Some(t) if t.eq_ignore_ascii_case("OAUTH") => Some("OAUTH"),
                    Some(t) if t.eq_ignore_ascii_case("PROGRAMMATIC_ACCESS_TOKEN") => {
                        Some("PROGRAMMATIC_ACCESS_TOKEN")
                    }
                    Some(t) if t.eq_ignore_ascii_case("KEYPAIR_JWT") => Some("KEYPAIR_JWT"),
                    _ => None,
                };
                Ok((token.clone(), hdr))
            }
            SnowflakeAuth::KeyPairJwt {
                username,
                private_key_pem,
                public_key_fp_sha256,
            } => {
                let now = now_epoch_secs();
                if let Ok(guard) = self.cached_jwt.lock() {
                    if let Some((ref tok, exp)) = *guard {
                        if exp > now.saturating_add(JWT_REFRESH_MARGIN_SECS) {
                            return Ok((tok.clone(), Some("KEYPAIR_JWT")));
                        }
                    }
                }
                let jwt = build_snowflake_keypair_jwt(
                    &self.account,
                    username,
                    private_key_pem,
                    public_key_fp_sha256.as_deref(),
                    now,
                )?;
                let exp = now.saturating_add(JWT_LIFETIME_SECS);
                if let Ok(mut guard) = self.cached_jwt.lock() {
                    *guard = Some((jwt.clone(), exp));
                }
                Ok((jwt, Some("KEYPAIR_JWT")))
            }
        }
    }

    async fn send_sf_json(
        &self,
        method: &str,
        sub_path: &str,
        body: Option<&serde_json::Value>,
        cancel: &CancellationToken,
    ) -> CairnResult<(u16, serde_json::Value)> {
        let (token, token_type) = self.resolve_auth_headers()?;
        let full_path = format!("{}{}", self.base_path, sub_path);
        let mut req = HttpRequest::new(method, full_path)
            .header("Accept", "application/json")
            .header("Authorization", format!("Bearer {}", token.expose()));
        if let Some(tt) = token_type {
            req = req.header("X-Snowflake-Authorization-Token-Type", tt);
        }
        if let Some(val) = body {
            req = req.json_body(serde_json::to_string(val)?);
        }

        let resp = self.client.send(&req, cancel).await?;
        let text = resp.body_string_lossy();
        if !resp.is_success() {
            return Err(map_sf_http_error(resp.status, &text));
        }
        if text.trim().is_empty() {
            return Ok((resp.status, serde_json::json!({})));
        }
        let parsed: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
            CairnError::protocol(format!("invalid Snowflake SQL REST JSON response: {e}"))
        })?;
        Ok((resp.status, parsed))
    }

    async fn cancel_handle_on_server(
        client: HttpClient,
        base_path: String,
        token: SecretString,
        token_type: Option<&'static str>,
        handle: String,
    ) -> CairnResult<()> {
        let sub_path = format!(
            "/api/v2/statements/{}/cancel",
            percent_encode_path_segment(&handle)
        );
        let mut req = HttpRequest::post(format!("{base_path}{sub_path}"))
            .header("Accept", "application/json")
            .header("Authorization", format!("Bearer {}", token.expose()));
        if let Some(tt) = token_type {
            req = req.header("X-Snowflake-Authorization-Token-Type", tt);
        }
        let cancel = CancellationToken::new();
        let resp = tokio::time::timeout(CANCEL_RPC_TIMEOUT, client.send(&req, &cancel))
            .await
            .map_err(|_| CairnError::timeout("Snowflake cancel RPC timed out after 5s"))??;
        if !resp.is_success() {
            return Err(map_sf_http_error(resp.status, &resp.body_string_lossy()));
        }
        Ok(())
    }

    fn enforce_read_only_sql(sql: &str) -> CairnResult<()> {
        let stmts = split_statements(sql, SqlDialect::Snowflake);
        for stmt in &stmts {
            if stmt.kind != StatementKind::Read {
                return Err(CairnError::read_only_violation(format!(
                    "Snowflake read-only mode blocks {:?} statement (`{}`)",
                    stmt.kind,
                    stmt.first_keyword.as_deref().unwrap_or("UNKNOWN")
                )));
            }
        }
        Ok(())
    }

    async fn submit_and_collect_statement(
        &self,
        sql: &str,
        request_id: Uuid,
        cancel: &CancellationToken,
    ) -> CairnResult<serde_json::Value> {
        let mut payload = serde_json::Map::new();
        payload.insert(
            "statement".to_string(),
            serde_json::Value::String(sql.to_string()),
        );
        payload.insert(
            "timeout".to_string(),
            serde_json::Value::Number(serde_json::Number::from(DEFAULT_STATEMENT_TIMEOUT_SECS)),
        );
        if let Some(ref wh) = self.warehouse {
            payload.insert(
                "warehouse".to_string(),
                serde_json::Value::String(wh.clone()),
            );
        }
        if let Some(db) = self.active_database() {
            payload.insert("database".to_string(), serde_json::Value::String(db));
        }
        if let Some(sch) = self.active_schema() {
            payload.insert("schema".to_string(), serde_json::Value::String(sch));
        }
        if let Some(ref role) = self.role {
            payload.insert("role".to_string(), serde_json::Value::String(role.clone()));
        }

        let submit_path = format!(
            "/api/v2/statements?requestId={}",
            percent_encode_query_component(&request_id.to_string())
        );
        let (mut status, mut body) = self
            .send_sf_json(
                "POST",
                &submit_path,
                Some(&serde_json::Value::Object(payload)),
                cancel,
            )
            .await?;

        let handle = body
            .get("statementHandle")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);

        if let Some(ref h) = handle {
            if let Ok(mut guard) = self.active_handles.lock() {
                guard.insert(request_id, h.clone());
            }
        }

        let mut delay = self.poll_interval;
        while status == 202 {
            let Some(ref h) = handle else {
                return Err(CairnError::protocol(
                    "Snowflake returned HTTP 202 without `statementHandle`",
                ));
            };
            tokio::select! {
                () = cancel.cancelled() => {
                    if let Ok((tok, tt)) = self.resolve_auth_headers() {
                        let _ = Self::cancel_handle_on_server(
                            self.client.clone(),
                            self.base_path.clone(),
                            tok,
                            tt,
                            h.clone(),
                        ).await;
                    }
                    if let Ok(mut guard) = self.active_handles.lock() {
                        guard.remove(&request_id);
                    }
                    return Err(CairnError::Cancelled);
                }
                () = tokio::time::sleep(delay) => {}
            }
            delay = (delay * 2).min(Duration::from_millis(1000));

            let poll_path = format!("/api/v2/statements/{}", percent_encode_path_segment(h));
            match self.send_sf_json("GET", &poll_path, None, cancel).await {
                Ok((st, val)) => {
                    status = st;
                    body = val;
                }
                Err(CairnError::Cancelled) => {
                    if let Ok((tok, tt)) = self.resolve_auth_headers() {
                        let _ = Self::cancel_handle_on_server(
                            self.client.clone(),
                            self.base_path.clone(),
                            tok,
                            tt,
                            h.clone(),
                        )
                        .await;
                    }
                    if let Ok(mut guard) = self.active_handles.lock() {
                        guard.remove(&request_id);
                    }
                    return Err(CairnError::Cancelled);
                }
                Err(err) => {
                    if let Ok(mut guard) = self.active_handles.lock() {
                        guard.remove(&request_id);
                    }
                    return Err(err);
                }
            }
        }

        if let Ok(mut guard) = self.active_handles.lock() {
            guard.remove(&request_id);
        }

        Ok(body)
    }

    async fn query_string_rows(
        &self,
        sql: &str,
        cancel: &CancellationToken,
    ) -> CairnResult<Vec<Vec<Option<String>>>> {
        let body = self
            .submit_and_collect_statement(sql, Uuid::new_v4(), cancel)
            .await?;
        let mut out = Vec::new();
        if let Some(rows) = body.get("data").and_then(serde_json::Value::as_array) {
            for r in rows {
                if let Some(cells) = r.as_array() {
                    let vals = cells
                        .iter()
                        .map(|c| match c {
                            serde_json::Value::Null => None,
                            serde_json::Value::String(s) => Some(s.clone()),
                            other => Some(other.to_string()),
                        })
                        .collect();
                    out.push(vals);
                }
            }
        }
        Ok(out)
    }
}

#[async_trait]
impl DataSourceDriver for SnowflakeDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::Snowflake
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let started = Instant::now();
        let rows = self
            .query_string_rows("SELECT CURRENT_VERSION()", &ctx.cancel)
            .await?;
        let ver = rows
            .first()
            .and_then(|r| r.first())
            .and_then(|c| c.clone())
            .unwrap_or_else(|| "unknown".to_string());
        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: Some(format!("Snowflake {ver}")),
            detail: Some(if self.is_read_only() {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        let handles: Vec<String> = self
            .active_handles
            .lock()
            .map(|mut g| g.drain().map(|(_, h)| h).collect())
            .unwrap_or_default();
        if !handles.is_empty() {
            if let Ok((tok, tt)) = self.resolve_auth_headers() {
                for h in handles {
                    let _ = Self::cancel_handle_on_server(
                        self.client.clone(),
                        self.base_path.clone(),
                        tok.clone(),
                        tt,
                        h,
                    )
                    .await;
                }
            }
        }
        Ok(())
    }

    fn relational(&self) -> Option<&dyn RelationalDriver> {
        Some(self)
    }
}

#[async_trait]
impl RelationalDriver for SnowflakeDriver {
    fn dialect(&self) -> SqlDialect {
        SqlDialect::Snowflake
    }

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let schema_filter = self
            .active_schema()
            .map(|s| format!("AND TABLE_SCHEMA = '{}'", escape_sf_str(&s)))
            .unwrap_or_else(|| "AND TABLE_SCHEMA <> 'INFORMATION_SCHEMA'".to_string());

        let tables_sql = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, TABLE_TYPE \
             FROM INFORMATION_SCHEMA.TABLES \
             WHERE 1=1 {schema_filter} \
             ORDER BY TABLE_SCHEMA, TABLE_NAME"
        );
        let cols_sql = format!(
            "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, DATA_TYPE, IS_NULLABLE, COLUMN_DEFAULT \
             FROM INFORMATION_SCHEMA.COLUMNS \
             WHERE 1=1 {schema_filter} \
             ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION"
        );

        let table_rows = self.query_string_rows(&tables_sql, &ctx.cancel).await?;
        let col_rows = self.query_string_rows(&cols_sql, &ctx.cancel).await?;

        let mut cols_by_table: HashMap<(String, String), Vec<ColumnMeta>> = HashMap::new();
        for r in col_rows {
            let (Some(Some(sch)), Some(Some(tbl)), Some(Some(cname))) =
                (r.first(), r.get(1), r.get(2))
            else {
                continue;
            };
            let dtype = r
                .get(3)
                .and_then(|v| v.clone())
                .unwrap_or_else(|| "TEXT".to_string());
            let nullable = r
                .get(4)
                .and_then(|v| v.as_deref())
                .map(|s| !s.eq_ignore_ascii_case("NO"))
                .unwrap_or(true);
            let default_expr = r.get(5).and_then(|v| v.clone()).filter(|s| !s.is_empty());
            cols_by_table
                .entry((sch.clone(), tbl.clone()))
                .or_default()
                .push(ColumnMeta {
                    name: cname.clone(),
                    data_type: dtype,
                    nullable,
                    is_primary_key: false,
                    default_expr,
                });
        }

        let mut ns_map: BTreeMap<String, Vec<TableMeta>> = BTreeMap::new();
        for r in table_rows {
            let (Some(Some(sch)), Some(Some(tbl))) = (r.first(), r.get(1)) else {
                continue;
            };
            let raw_type = r
                .get(2)
                .and_then(|v| v.as_deref())
                .unwrap_or("")
                .to_ascii_uppercase();
            let kind = if raw_type.contains("MATERIALIZED") {
                "materialized_view".to_string()
            } else if raw_type.contains("VIEW") {
                "view".to_string()
            } else {
                "table".to_string()
            };
            let columns = cols_by_table
                .remove(&(sch.clone(), tbl.clone()))
                .unwrap_or_default();
            ns_map.entry(sch.clone()).or_default().push(TableMeta {
                name: tbl.clone(),
                kind,
                columns,
                indexes: Vec::new(),
                foreign_keys: Vec::new(),
                parent_table: None,
            });
        }

        let namespaces = ns_map
            .into_iter()
            .map(|(name, tables)| SchemaNamespace { name, tables })
            .collect();
        Ok(RelationalSchema { namespaces })
    }

    async fn execute_query(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
    ) -> CairnResult<RelationalExecutionOutcome> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let effective_ro = self.is_read_only() || ctx.read_only;
        if effective_ro {
            Self::enforce_read_only_sql(sql)?;
        }

        let started = Instant::now();
        let body = self
            .submit_and_collect_statement(sql, ctx.request_id, &ctx.cancel)
            .await?;

        let stmts = split_statements(sql, SqlDialect::Snowflake);
        let is_read = stmts.is_empty() || stmts.iter().all(|s| s.kind == StatementKind::Read);

        let meta = body
            .get("resultSetMetaData")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let (schema, columns, kinds) = parse_sf_schema(&meta);

        // If this was a DML/DDL with stats and no result columns, return Affected.
        if !is_read && columns.is_empty() {
            let stats = body.get("stats");
            let affected = stats
                .map(|s| {
                    let ins = s
                        .get("numRowsInserted")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let upd = s
                        .get("numRowsUpdated")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    let del = s
                        .get("numRowsDeleted")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0);
                    ins.saturating_add(upd).saturating_add(del)
                })
                .unwrap_or(0);
            return Ok(RelationalExecutionOutcome::Affected {
                rows_affected: affected,
                elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            });
        }

        let mut writer = ArrowPageWriter::create(&self.spill_dir, Arc::clone(&schema))?;
        if let Some(rows) = body.get("data").and_then(serde_json::Value::as_array) {
            if !rows.is_empty() {
                let batch = build_sf_batch(&schema, &kinds, rows)?;
                writer.write_batch(&batch)?;
            }
        }

        // Fetch any remaining partitions (partition 1..N)
        let partition_count = meta
            .get("partitionInfo")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len)
            .unwrap_or(1);
        if partition_count > 1 {
            if let Some(handle) = body
                .get("statementHandle")
                .and_then(serde_json::Value::as_str)
            {
                for part_idx in 1..partition_count {
                    if ctx.cancel.is_cancelled() {
                        return Err(CairnError::Cancelled);
                    }
                    let part_path = format!(
                        "/api/v2/statements/{}?partition={part_idx}",
                        percent_encode_path_segment(handle)
                    );
                    let (_, part_body) = self
                        .send_sf_json("GET", &part_path, None, &ctx.cancel)
                        .await?;
                    if let Some(rows) = part_body.get("data").and_then(serde_json::Value::as_array)
                    {
                        if !rows.is_empty() {
                            let batch = build_sf_batch(&schema, &kinds, rows)?;
                            writer.write_batch(&batch)?;
                        }
                    }
                }
            }
        }

        let handle = writer.finish()?;
        Ok(RelationalExecutionOutcome::ResultSet {
            handle,
            columns,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()> {
        let handle = self
            .active_handles
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&request_id));
        if let Some(h) = handle {
            let (tok, tt) = self.resolve_auth_headers()?;
            Self::cancel_handle_on_server(self.client.clone(), self.base_path.clone(), tok, tt, h)
                .await?;
        }
        Ok(())
    }

    async fn set_read_only(&self, read_only: bool) -> CairnResult<()> {
        self.read_only.store(read_only, Ordering::SeqCst);
        Ok(())
    }

    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        let rows = self
            .query_string_rows("SHOW DATABASES", &ctx.cancel)
            .await?;
        let mut dbs = Vec::with_capacity(rows.len());
        for r in rows {
            // Snowflake SHOW DATABASES puts name in column 1 (0 is created_on), or column 0 in mocks.
            let candidate = r
                .get(1)
                .and_then(|v| v.clone())
                .or_else(|| r.first().and_then(|v| v.clone()));
            if let Some(name) = candidate.filter(|s| !s.is_empty()) {
                dbs.push(name);
            }
        }
        Ok(dbs)
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        let trimmed = database.trim();
        if trimmed.is_empty() {
            return Err(CairnError::invalid_input(
                "Snowflake database name must not be empty",
            ));
        }
        if let Ok(mut guard) = self.active_database.write() {
            *guard = Some(trimmed.to_string());
        }
        Ok(())
    }

    async fn get_table_ddl(
        &self,
        ctx: &ExecutionContext,
        namespace: Option<&str>,
        table: &str,
    ) -> CairnResult<String> {
        let fqn = match namespace.map(str::trim).filter(|s| !s.is_empty()) {
            Some(ns) => format!("{ns}.{table}"),
            None => table.to_string(),
        };
        let sql = format!("SELECT GET_DDL('TABLE', '{}')", escape_sf_str(&fqn));
        let rows = self.query_string_rows(&sql, &ctx.cancel).await?;
        rows.first()
            .and_then(|r| r.first())
            .and_then(|c| c.clone())
            .ok_or_else(|| CairnError::not_found(format!("Snowflake DDL not found for `{fqn}`")))
    }

    async fn explain_structured(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
        analyze: bool,
    ) -> CairnResult<ExplainPlanResult> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let clean = strip_leading_explain_prefix(sql);
        let explain_sql = explain_sql_template(SqlDialect::Snowflake, clean, analyze);
        let rows = self.query_string_rows(&explain_sql, &ctx.cancel).await?;
        let raw_plan = rows
            .first()
            .and_then(|r| r.first())
            .and_then(|c| c.clone())
            .unwrap_or_default();

        if let Ok(parsed) = parse_snowflake_explain_json(&raw_plan, analyze) {
            return Ok(parsed);
        }
        Ok(parse_text_explain_plan(
            &raw_plan,
            EngineId::Snowflake,
            SqlDialect::Snowflake,
            analyze,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::StringArray;

    #[test]
    fn snowflake_fixed_decimal_preserves_exact_string_precision() {
        assert_eq!(
            SfArrowKind::from_row_type("fixed", Some(0), Some(10)),
            SfArrowKind::Int64
        );
        assert_eq!(
            SfArrowKind::from_row_type("fixed", Some(0), Some(18)),
            SfArrowKind::Int64
        );
        // Non-zero scale or precision > 18 or missing precision MUST stay exact Utf8
        assert_eq!(
            SfArrowKind::from_row_type("fixed", Some(2), Some(10)),
            SfArrowKind::Utf8
        );
        assert_eq!(
            SfArrowKind::from_row_type("fixed", Some(4), Some(15)),
            SfArrowKind::Utf8
        );
        assert_eq!(
            SfArrowKind::from_row_type("fixed", Some(0), Some(38)),
            SfArrowKind::Utf8
        );
        assert_eq!(
            SfArrowKind::from_row_type("fixed", Some(0), None),
            SfArrowKind::Utf8
        );
        assert_eq!(
            SfArrowKind::from_row_type("real", None, None),
            SfArrowKind::Float64
        );

        let meta = serde_json::json!({
            "rowType": [
                {"name": "AMOUNT", "type": "fixed", "scale": 2, "precision": 10, "nullable": true},
                {"name": "PRECISE", "type": "fixed", "scale": 6, "precision": 38, "nullable": true}
            ]
        });
        let (schema, _cols, kinds) = parse_sf_schema(&meta);
        let rows = vec![serde_json::json!(["19.90", "9007199254740993.123456"])];
        let batch = build_sf_batch(&schema, &kinds, &rows).unwrap();
        assert_eq!(schema.field(0).data_type(), &DataType::Utf8);
        assert_eq!(schema.field(1).data_type(), &DataType::Utf8);
        assert_eq!(
            batch
                .column(0)
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap()
                .value(0),
            "19.90"
        );
        assert_eq!(
            batch
                .column(1)
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap()
                .value(0),
            "9007199254740993.123456"
        );
    }
}
