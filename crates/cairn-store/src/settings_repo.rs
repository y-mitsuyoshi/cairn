//! Repository for local application settings (including Air-Gapped offline mode, UI locale,
//! in-app updater preferences, and non-secret BYOK AI configuration).

use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use cairn_core::{CairnError, CairnResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::map_store_err;

const SETTINGS_KEY: &str = "app_settings_v1";
const LOCALE_KEY: &str = "locale";
const MAX_UPDATE_FEED_URL_BYTES: usize = 512;
const MAX_SKIPPED_VERSION_BYTES: usize = 64;
const MAX_AI_MODEL_CHARS: usize = 128;
const MAX_AI_BASE_URL_BYTES: usize = 512;
const MAX_AI_AWS_REGION_BYTES: usize = 32;
const MAX_AI_AWS_ACCESS_KEY_ID_BYTES: usize = 128;

/// Supported UI locales persisted in `cairn-store`.
pub const SUPPORTED_LOCALES: &[&str] = &["en", "ja", "zh-CN", "es"];

/// Supported in-app release update channels persisted in `cairn-store`.
pub const SUPPORTED_UPDATE_CHANNELS: &[&str] = &["stable", "beta"];

/// Supported BYOK AI providers persisted in `cairn-store`.
pub const SUPPORTED_AI_PROVIDERS: &[&str] = &[
    "anthropic",
    "openai",
    "gemini",
    "bedrock",
    "openai_compatible",
];

pub const DEFAULT_AI_PROVIDER: &str = "anthropic";
pub const DEFAULT_AI_AWS_REGION: &str = "us-east-1";
pub const DEFAULT_AI_MAX_TOKENS: u32 = 2048;
pub const MIN_AI_MAX_TOKENS: u32 = 256;
pub const MAX_AI_MAX_TOKENS: u32 = 8192;

pub const DEFAULT_MCP_PORT: u16 = 47321;
pub const MIN_MCP_PORT: u16 = 1024;
pub const DEFAULT_MCP_MAX_ROWS: u32 = 100;
pub const MIN_MCP_MAX_ROWS: u32 = 1;
pub const MAX_MCP_MAX_ROWS: u32 = 500;
pub const MAX_MCP_ALLOWED_PROFILES: usize = 256;
const MAX_MCP_PROFILE_ID_BYTES: usize = 128;

pub const DEFAULT_UI_ZOOM_PERCENT: u16 = 100;
pub const MIN_UI_ZOOM_PERCENT: u16 = 75;
pub const MAX_UI_ZOOM_PERCENT: u16 = 175;

pub fn clamp_ui_zoom_percent(raw: u16) -> u16 {
    raw.clamp(MIN_UI_ZOOM_PERCENT, MAX_UI_ZOOM_PERCENT)
}

fn default_ui_zoom_percent() -> u16 {
    DEFAULT_UI_ZOOM_PERCENT
}

fn default_locale() -> String {
    "en".to_string()
}

fn default_auto_check_updates() -> bool {
    true
}

fn default_update_channel() -> String {
    "stable".to_string()
}

fn default_ai_provider() -> String {
    DEFAULT_AI_PROVIDER.to_string()
}

fn default_ai_aws_region() -> String {
    DEFAULT_AI_AWS_REGION.to_string()
}

fn default_ai_max_tokens() -> u32 {
    DEFAULT_AI_MAX_TOKENS
}

fn default_include_schema_context() -> bool {
    true
}

fn default_mcp_port() -> u16 {
    DEFAULT_MCP_PORT
}

fn default_mcp_max_rows() -> u32 {
    DEFAULT_MCP_MAX_ROWS
}

/// Validate and canonicalize a locale tag against `SUPPORTED_LOCALES` (`en`, `ja`, `zh-CN`, `es`).
pub fn normalize_locale(raw: &str) -> CairnResult<String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("en") {
        return Ok("en".to_string());
    }
    if trimmed.eq_ignore_ascii_case("ja") {
        return Ok("ja".to_string());
    }
    if trimmed.eq_ignore_ascii_case("zh-cn") {
        return Ok("zh-CN".to_string());
    }
    if trimmed.eq_ignore_ascii_case("es") {
        return Ok("es".to_string());
    }
    Err(CairnError::invalid_input(format!(
        "unsupported locale `{trimmed}`; expected one of: {}",
        SUPPORTED_LOCALES.join(", ")
    )))
}

/// Validate and canonicalize an update channel against `SUPPORTED_UPDATE_CHANNELS` (`stable`, `beta`).
pub fn normalize_update_channel(raw: &str) -> CairnResult<String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("stable") {
        return Ok("stable".to_string());
    }
    if trimmed.eq_ignore_ascii_case("beta") {
        return Ok("beta".to_string());
    }
    Err(CairnError::invalid_input(format!(
        "unsupported update channel `{trimmed}`; expected one of: {}",
        SUPPORTED_UPDATE_CHANNELS.join(", ")
    )))
}

/// Validate a custom HTTPS update feed URL (e.g. a Cloudflare release Worker origin).
///
/// Enforces `https://`, rejects whitespace, control characters, embedded `user:pass@`
/// userinfo, query strings (`?`), fragments (`#`), and values exceeding 512 bytes,
/// and strips trailing `/` characters.
pub fn validate_update_feed_url(raw: &str) -> CairnResult<String> {
    if raw.bytes().any(|b| b.is_ascii_control()) {
        return Err(CairnError::invalid_input(
            "update feed URL must not contain control characters",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_UPDATE_FEED_URL_BYTES {
        return Err(CairnError::invalid_input(format!(
            "update feed URL must be 1..={MAX_UPDATE_FEED_URL_BYTES} bytes"
        )));
    }
    if trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(CairnError::invalid_input(
            "update feed URL must not contain whitespace",
        ));
    }
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err(CairnError::invalid_input(
            "update feed URL must use the https:// scheme",
        ));
    };
    if rest.contains('?') || rest.contains('#') {
        return Err(CairnError::invalid_input(
            "update feed URL must not contain query or fragment delimiters",
        ));
    }
    let (authority, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(CairnError::invalid_input(
            "update feed URL must have a valid host without embedded userinfo credentials",
        ));
    }
    let _ = validate_authority_host(authority, "update feed URL")?;
    if path_part.split('/').any(|seg| seg == "..") {
        return Err(CairnError::invalid_input(
            "update feed URL path must not contain `..` traversal segments",
        ));
    }

    let normalized_path = path_part.trim_end_matches('/');
    Ok(format!("https://{authority}{normalized_path}"))
}

fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn validate_authority_host<'a>(authority: &'a str, label: &str) -> CairnResult<&'a str> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            return Err(CairnError::invalid_input(format!(
                "unclosed IPv6 bracket in {label}"
            )));
        };
        let host = &after_open[..close];
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(CairnError::invalid_input(format!(
                "invalid IPv6 host in {label}"
            )));
        }
        let rem = &after_open[close + 1..];
        if !rem.is_empty() {
            let Some(port_str) = rem.strip_prefix(':') else {
                return Err(CairnError::invalid_input(format!(
                    "invalid port syntax after IPv6 host in {label}"
                )));
            };
            let port = port_str
                .parse::<u16>()
                .map_err(|_| CairnError::invalid_input(format!("invalid port in {label}")))?;
            if port == 0 {
                return Err(CairnError::invalid_input(format!(
                    "{label} port must be non-zero"
                )));
            }
        }
        return Ok(host);
    }

    let host = match authority.rsplit_once(':') {
        Some((h, port_str)) => {
            let port = port_str
                .parse::<u16>()
                .map_err(|_| CairnError::invalid_input(format!("invalid port in {label}")))?;
            if port == 0 {
                return Err(CairnError::invalid_input(format!(
                    "{label} port must be non-zero"
                )));
            }
            h
        }
        None => authority,
    };

    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || host.contains(':')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
    {
        return Err(CairnError::invalid_input(format!(
            "invalid hostname in {label}"
        )));
    }
    Ok(host)
}

/// Validate and canonicalize an AI provider identifier against `SUPPORTED_AI_PROVIDERS`.
pub fn normalize_ai_provider(raw: &str) -> CairnResult<String> {
    let trimmed = raw.trim();
    for &supported in SUPPORTED_AI_PROVIDERS {
        if trimmed.eq_ignore_ascii_case(supported) {
            return Ok(supported.to_string());
        }
    }
    Err(CairnError::invalid_input(format!(
        "unsupported AI provider `{trimmed}`; expected one of: {}",
        SUPPORTED_AI_PROVIDERS.join(", ")
    )))
}

/// Validate an optional custom AI endpoint base URL (for `openai_compatible` or HTTPS gateways).
///
/// Allows `https://` for remote hosts and `http://` strictly for loopback hosts
/// (`localhost`, `127.0.0.1` / `127.0.0.0/8`, `[::1]`). Rejects embedded `user:pass@`
/// userinfo, control characters, whitespace, query/fragment delimiters, `..` path traversal,
/// and URLs exceeding 512 bytes. Strips trailing `/` characters.
pub fn validate_ai_base_url(raw: &str) -> CairnResult<String> {
    if raw.chars().any(char::is_control) {
        return Err(CairnError::invalid_input(
            "AI base URL must not contain control characters",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_AI_BASE_URL_BYTES {
        return Err(CairnError::invalid_input(format!(
            "AI base URL must be 1..={MAX_AI_BASE_URL_BYTES} bytes"
        )));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(CairnError::invalid_input(
            "AI base URL must not contain whitespace",
        ));
    }

    let (scheme_prefix, is_http, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        ("https://", false, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        ("http://", true, r)
    } else {
        return Err(CairnError::invalid_input(
            "AI base URL must use https:// (or http:// strictly for loopback hosts)",
        ));
    };

    if rest.contains('?') || rest.contains('#') {
        return Err(CairnError::invalid_input(
            "AI base URL must not contain query or fragment delimiters",
        ));
    }
    let (authority, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(CairnError::invalid_input(
            "AI base URL must have a valid host without embedded userinfo credentials",
        ));
    }
    let host = validate_authority_host(authority, "AI base URL")?;
    if is_http && !is_loopback_host(host) {
        return Err(CairnError::invalid_input(
            "AI base URL must use https:// for remote hosts (http:// is allowed only for localhost, 127.0.0.1, or [::1])",
        ));
    }
    if path_part.split('/').any(|seg| seg == "..") {
        return Err(CairnError::invalid_input(
            "AI base URL path must not contain `..` traversal segments",
        ));
    }

    let normalized_path = path_part.trim_end_matches('/');
    Ok(format!("{scheme_prefix}{authority}{normalized_path}"))
}

/// Validate an AWS region identifier (`^[a-z0-9-]+$`, 1..=32 chars, no leading/trailing `-`).
pub fn normalize_ai_aws_region(raw: &str) -> CairnResult<String> {
    if raw.chars().any(char::is_control) {
        return Err(CairnError::invalid_input(
            "AWS region must not contain control characters",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_AI_AWS_REGION_BYTES {
        return Err(CairnError::invalid_input(format!(
            "AWS region must be 1..={MAX_AI_AWS_REGION_BYTES} characters"
        )));
    }
    if trimmed.starts_with('-')
        || trimmed.ends_with('-')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(CairnError::invalid_input(format!(
            "invalid AWS region `{trimmed}`; expected lowercase alphanumeric and `-` (e.g. `us-east-1`)"
        )));
    }
    Ok(trimmed.to_string())
}

fn normalize_ai_model(raw: &str) -> CairnResult<String> {
    if raw.chars().any(char::is_control) {
        return Err(CairnError::invalid_input(
            "AI model identifier must not contain control characters",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_AI_MODEL_CHARS {
        return Err(CairnError::invalid_input(format!(
            "AI model identifier exceeds {MAX_AI_MODEL_CHARS} characters"
        )));
    }
    Ok(trimmed.to_string())
}

fn normalize_ai_aws_access_key_id(raw: Option<&str>) -> CairnResult<Option<String>> {
    let Some(raw_str) = raw else {
        return Ok(None);
    };
    if raw_str.chars().any(char::is_control) {
        return Err(CairnError::invalid_input(
            "AWS access key ID must not contain control characters",
        ));
    }
    let trimmed = raw_str.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_AI_AWS_ACCESS_KEY_ID_BYTES {
        return Err(CairnError::invalid_input(format!(
            "AWS access key ID exceeds {MAX_AI_AWS_ACCESS_KEY_ID_BYTES} bytes"
        )));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(CairnError::invalid_input(
            "AWS access key ID must not contain whitespace",
        ));
    }
    Ok(Some(trimmed.to_string()))
}

fn validate_and_normalize_ai_settings(ai: &AiSettings) -> CairnResult<AiSettings> {
    let provider = normalize_ai_provider(&ai.provider)?;
    let model = normalize_ai_model(&ai.model)?;
    let base_url = match ai
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(url) => Some(validate_ai_base_url(url)?),
        None => None,
    };
    let aws_region = normalize_ai_aws_region(&ai.aws_region)?;
    let aws_access_key_id = normalize_ai_aws_access_key_id(ai.aws_access_key_id.as_deref())?;
    let max_tokens = ai.max_tokens.clamp(MIN_AI_MAX_TOKENS, MAX_AI_MAX_TOKENS);
    Ok(AiSettings {
        provider,
        model,
        base_url,
        aws_region,
        aws_access_key_id,
        max_tokens,
        include_schema_context: ai.include_schema_context,
    })
}

fn sanitize_ai_settings_on_read(ai: &AiSettings) -> AiSettings {
    AiSettings {
        provider: normalize_ai_provider(&ai.provider).unwrap_or_else(|_| default_ai_provider()),
        model: normalize_ai_model(&ai.model).unwrap_or_default(),
        base_url: ai
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| validate_ai_base_url(s).ok()),
        aws_region: normalize_ai_aws_region(&ai.aws_region)
            .unwrap_or_else(|_| default_ai_aws_region()),
        aws_access_key_id: normalize_ai_aws_access_key_id(ai.aws_access_key_id.as_deref())
            .ok()
            .flatten(),
        max_tokens: ai.max_tokens.clamp(MIN_AI_MAX_TOKENS, MAX_AI_MAX_TOKENS),
        include_schema_context: ai.include_schema_context,
    }
}

fn validate_and_normalize_mcp_settings(mcp: &McpSettings) -> CairnResult<McpSettings> {
    if mcp.port < MIN_MCP_PORT {
        return Err(CairnError::invalid_input(format!(
            "MCP HTTP port must be in range {MIN_MCP_PORT}..=65535"
        )));
    }
    if mcp.allowed_profile_ids.len() > MAX_MCP_ALLOWED_PROFILES {
        return Err(CairnError::invalid_input(format!(
            "MCP allowed_profile_ids exceeds maximum of {MAX_MCP_ALLOWED_PROFILES} entries"
        )));
    }
    let mut normalized_ids = Vec::with_capacity(mcp.allowed_profile_ids.len());
    for raw in &mcp.allowed_profile_ids {
        if raw.chars().any(char::is_control) {
            return Err(CairnError::invalid_input(
                "MCP allowed profile ID must not contain control characters",
            ));
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.len() > MAX_MCP_PROFILE_ID_BYTES || trimmed.chars().any(char::is_whitespace) {
            return Err(CairnError::invalid_input(
                "MCP allowed profile ID is invalid or exceeds maximum length",
            ));
        }
        if !normalized_ids
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            normalized_ids.push(trimmed.to_string());
        }
    }
    Ok(McpSettings {
        port: mcp.port,
        allowed_profile_ids: normalized_ids,
        include_production_profiles: mcp.include_production_profiles,
        max_rows: mcp.max_rows.clamp(MIN_MCP_MAX_ROWS, MAX_MCP_MAX_ROWS),
    })
}

fn sanitize_mcp_settings_on_read(mcp: &McpSettings) -> McpSettings {
    let port = if mcp.port < MIN_MCP_PORT {
        DEFAULT_MCP_PORT
    } else {
        mcp.port
    };
    let mut normalized_ids = Vec::new();
    for raw in mcp
        .allowed_profile_ids
        .iter()
        .take(MAX_MCP_ALLOWED_PROFILES)
    {
        if raw.chars().any(char::is_control) {
            continue;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_MCP_PROFILE_ID_BYTES
            || trimmed.chars().any(char::is_whitespace)
        {
            continue;
        }
        if !normalized_ids
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            normalized_ids.push(trimmed.to_string());
        }
    }
    McpSettings {
        port,
        allowed_profile_ids: normalized_ids,
        include_production_profiles: mcp.include_production_profiles,
        max_rows: mcp.max_rows.clamp(MIN_MCP_MAX_ROWS, MAX_MCP_MAX_ROWS),
    }
}

fn normalize_skipped_version(raw: Option<&str>) -> CairnResult<Option<String>> {
    let Some(raw_str) = raw else {
        return Ok(None);
    };
    if raw_str.chars().any(char::is_control) {
        return Err(CairnError::invalid_input(
            "skipped update version must not contain control characters",
        ));
    }
    let val = raw_str.trim();
    if val.is_empty() {
        return Ok(None);
    }
    if val.len() > MAX_SKIPPED_VERSION_BYTES {
        return Err(CairnError::invalid_input(format!(
            "skipped update version exceeds {MAX_SKIPPED_VERSION_BYTES} bytes"
        )));
    }
    if val.chars().any(char::is_whitespace) {
        return Err(CairnError::invalid_input(
            "skipped update version must not contain internal whitespace",
        ));
    }
    Ok(Some(val.to_string()))
}

/// Non-secret BYOK AI assistant settings persisted in `cairn-store`.
///
/// Secrets (`api_key`, `aws_secret_access_key`, `aws_session_token`) MUST NEVER be
/// added to this struct; they live exclusively in OS Keychain via `CredentialProvider`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSettings {
    #[serde(default = "default_ai_provider")]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default = "default_ai_aws_region")]
    pub aws_region: String,
    #[serde(default)]
    pub aws_access_key_id: Option<String>,
    #[serde(default = "default_ai_max_tokens")]
    pub max_tokens: u32,
    #[serde(default = "default_include_schema_context")]
    pub include_schema_context: bool,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            provider: default_ai_provider(),
            model: String::new(),
            base_url: None,
            aws_region: default_ai_aws_region(),
            aws_access_key_id: None,
            max_tokens: default_ai_max_tokens(),
            include_schema_context: default_include_schema_context(),
        }
    }
}

/// Non-secret local MCP server configuration persisted in `cairn-store`.
///
/// Bearer tokens MUST NEVER be added to this struct; they exist strictly as ephemeral
/// in-memory `SecretString` values zeroized when the HTTP server stops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSettings {
    #[serde(default = "default_mcp_port")]
    pub port: u16,
    #[serde(default)]
    pub allowed_profile_ids: Vec<String>,
    #[serde(default)]
    pub include_production_profiles: bool,
    #[serde(default = "default_mcp_max_rows")]
    pub max_rows: u32,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self {
            port: default_mcp_port(),
            allowed_profile_ids: Vec::new(),
            include_production_profiles: false,
            max_rows: default_mcp_max_rows(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// When `true`, all non-target external network traffic (including auto-updater) is blocked.
    pub air_gapped: bool,
    pub default_page_size: u32,
    pub theme: String,
    #[serde(default = "default_locale")]
    pub locale: String,
    /// Native WebView UI zoom / text scale percentage (`75..=175`, default `100`).
    #[serde(default = "default_ui_zoom_percent")]
    pub ui_zoom_percent: u16,
    /// When `true`, `cairn` checks for updates on startup (always suppressed when `air_gapped`
    /// or enterprise `disable_updater` is active).
    #[serde(default = "default_auto_check_updates")]
    pub auto_check_updates: bool,
    #[serde(default = "default_update_channel")]
    pub update_channel: String,
    #[serde(default)]
    pub update_feed_url: Option<String>,
    #[serde(default)]
    pub skipped_update_version: Option<String>,
    /// Non-secret BYOK AI provider preferences (keys remain strictly in OS Keychain).
    #[serde(default)]
    pub ai: AiSettings,
    /// Non-secret local MCP server preferences (Bearer tokens are ephemeral RAM-only).
    #[serde(default)]
    pub mcp: McpSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            air_gapped: false,
            default_page_size: 200,
            theme: "dark".to_string(),
            locale: default_locale(),
            ui_zoom_percent: default_ui_zoom_percent(),
            auto_check_updates: default_auto_check_updates(),
            update_channel: default_update_channel(),
            update_feed_url: None,
            skipped_update_version: None,
            ai: AiSettings::default(),
            mcp: McpSettings::default(),
        }
    }
}

pub struct SettingsRepo {
    conn: Arc<Mutex<Connection>>,
}

impl SettingsRepo {
    pub(crate) fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    fn get_locked(guard: &Connection) -> CairnResult<AppSettings> {
        let raw: Option<String> = guard
            .query_row(
                "SELECT value FROM app_settings WHERE key = ?1",
                params![SETTINGS_KEY],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_store_err)?;

        let mut settings: AppSettings = match raw {
            Some(json) => serde_json::from_str(&json)?,
            None => AppSettings::default(),
        };

        let locale_row: Option<String> = guard
            .query_row(
                "SELECT value FROM app_settings WHERE key = ?1",
                params![LOCALE_KEY],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_store_err)?;

        if let Some(loc) = locale_row {
            if let Ok(normalized) = normalize_locale(&loc) {
                settings.locale = normalized;
            }
        }

        settings.locale = normalize_locale(&settings.locale).unwrap_or_else(|_| default_locale());
        settings.ui_zoom_percent = clamp_ui_zoom_percent(settings.ui_zoom_percent);
        settings.update_channel = normalize_update_channel(&settings.update_channel)
            .unwrap_or_else(|_| default_update_channel());
        settings.update_feed_url = settings
            .update_feed_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| validate_update_feed_url(s).ok());
        settings.skipped_update_version =
            normalize_skipped_version(settings.skipped_update_version.as_deref())
                .ok()
                .flatten();
        settings.ai = sanitize_ai_settings_on_read(&settings.ai);
        settings.mcp = sanitize_mcp_settings_on_read(&settings.mcp);
        Ok(settings)
    }

    fn normalize_for_save(settings: &AppSettings) -> CairnResult<AppSettings> {
        let normalized_locale = normalize_locale(&settings.locale)?;
        let normalized_channel = normalize_update_channel(&settings.update_channel)?;
        let normalized_feed_url = match settings
            .update_feed_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(url) => Some(validate_update_feed_url(url)?),
            None => None,
        };
        let normalized_skipped =
            normalize_skipped_version(settings.skipped_update_version.as_deref())?;
        let normalized_ai = validate_and_normalize_ai_settings(&settings.ai)?;
        let normalized_mcp = validate_and_normalize_mcp_settings(&settings.mcp)?;

        let mut normalized = settings.clone();
        normalized.locale = normalized_locale;
        normalized.ui_zoom_percent = clamp_ui_zoom_percent(settings.ui_zoom_percent);
        normalized.update_channel = normalized_channel;
        normalized.update_feed_url = normalized_feed_url;
        normalized.skipped_update_version = normalized_skipped;
        normalized.ai = normalized_ai;
        normalized.mcp = normalized_mcp;
        Ok(normalized)
    }

    fn write_locked(guard: &Connection, normalized: &AppSettings) -> CairnResult<()> {
        let json = serde_json::to_string(normalized)?;
        guard
            .execute(
                "INSERT INTO app_settings(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![SETTINGS_KEY, json],
            )
            .map_err(map_store_err)?;
        guard
            .execute(
                "INSERT INTO app_settings(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![LOCALE_KEY, normalized.locale],
            )
            .map_err(map_store_err)?;
        Ok(())
    }

    pub fn get(&self) -> CairnResult<AppSettings> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        Self::get_locked(&guard)
    }

    pub fn set(&self, settings: &AppSettings) -> CairnResult<()> {
        let normalized = Self::normalize_for_save(settings)?;
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        Self::write_locked(&guard, &normalized)
    }

    /// Atomically update general application settings (theme, locale, air-gapped, updater,
    /// page size) while preserving existing persisted `ai` and `mcp` sub-configurations so
    /// saving general preferences never clobbers BYOK AI or MCP server settings.
    pub fn set_general_preserving_subconfigs(
        &self,
        general: &AppSettings,
    ) -> CairnResult<AppSettings> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        let existing = Self::get_locked(&guard)?;
        let mut merged = general.clone();
        merged.ai = existing.ai;
        merged.mcp = existing.mcp;
        let normalized = Self::normalize_for_save(&merged)?;
        Self::write_locked(&guard, &normalized)?;
        Ok(normalized)
    }
}
