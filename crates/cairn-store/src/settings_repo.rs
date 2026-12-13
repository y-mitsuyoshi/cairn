//! Repository for local application settings (including Air-Gapped offline mode, UI locale,
//! and in-app updater preferences).

use std::sync::{Arc, Mutex};

use cairn_core::{CairnError, CairnResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::map_store_err;

const SETTINGS_KEY: &str = "app_settings_v1";
const LOCALE_KEY: &str = "locale";
const MAX_UPDATE_FEED_URL_BYTES: usize = 512;
const MAX_SKIPPED_VERSION_BYTES: usize = 64;

/// Supported UI locales persisted in `cairn-store`.
pub const SUPPORTED_LOCALES: &[&str] = &["en", "ja", "zh-CN", "es"];

/// Supported in-app release update channels persisted in `cairn-store`.
pub const SUPPORTED_UPDATE_CHANNELS: &[&str] = &["stable", "beta"];

fn default_locale() -> String {
    "en".to_string()
}

fn default_auto_check_updates() -> bool {
    true
}

fn default_update_channel() -> String {
    "stable".to_string()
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
    validate_feed_authority(authority)?;
    if path_part.split('/').any(|seg| seg == "..") {
        return Err(CairnError::invalid_input(
            "update feed URL path must not contain `..` traversal segments",
        ));
    }

    let normalized_path = path_part.trim_end_matches('/');
    Ok(format!("https://{authority}{normalized_path}"))
}

fn validate_feed_authority(authority: &str) -> CairnResult<()> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            return Err(CairnError::invalid_input(
                "unclosed IPv6 bracket in update feed URL",
            ));
        };
        let host = &after_open[..close];
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(CairnError::invalid_input(
                "invalid IPv6 host in update feed URL",
            ));
        }
        let rem = &after_open[close + 1..];
        if !rem.is_empty() {
            let Some(port_str) = rem.strip_prefix(':') else {
                return Err(CairnError::invalid_input(
                    "invalid port syntax after IPv6 host in update feed URL",
                ));
            };
            let port = port_str
                .parse::<u16>()
                .map_err(|_| CairnError::invalid_input("invalid port in update feed URL"))?;
            if port == 0 {
                return Err(CairnError::invalid_input(
                    "update feed URL port must be non-zero",
                ));
            }
        }
        return Ok(());
    }

    let host = match authority.rsplit_once(':') {
        Some((h, port_str)) => {
            let port = port_str
                .parse::<u16>()
                .map_err(|_| CairnError::invalid_input("invalid port in update feed URL"))?;
            if port == 0 {
                return Err(CairnError::invalid_input(
                    "update feed URL port must be non-zero",
                ));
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
        return Err(CairnError::invalid_input(
            "invalid hostname in update feed URL",
        ));
    }
    Ok(())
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// When `true`, all non-target external network traffic (including auto-updater) is blocked.
    pub air_gapped: bool,
    pub default_page_size: u32,
    pub theme: String,
    #[serde(default = "default_locale")]
    pub locale: String,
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
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            air_gapped: false,
            default_page_size: 200,
            theme: "dark".to_string(),
            locale: default_locale(),
            auto_check_updates: default_auto_check_updates(),
            update_channel: default_update_channel(),
            update_feed_url: None,
            skipped_update_version: None,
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

    pub fn get(&self) -> CairnResult<AppSettings> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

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
        Ok(settings)
    }

    pub fn set(&self, settings: &AppSettings) -> CairnResult<()> {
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

        let mut normalized = settings.clone();
        normalized.locale = normalized_locale.clone();
        normalized.update_channel = normalized_channel;
        normalized.update_feed_url = normalized_feed_url;
        normalized.skipped_update_version = normalized_skipped;

        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        let json = serde_json::to_string(&normalized)?;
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
                params![LOCALE_KEY, normalized_locale],
            )
            .map_err(map_store_err)?;
        Ok(())
    }
}
