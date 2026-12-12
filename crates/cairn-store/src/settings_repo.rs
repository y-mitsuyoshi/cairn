//! Repository for local application settings (including Air-Gapped offline mode and UI locale).

use std::sync::{Arc, Mutex};

use cairn_core::{CairnError, CairnResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::map_store_err;

const SETTINGS_KEY: &str = "app_settings_v1";
const LOCALE_KEY: &str = "locale";

/// Supported UI locales persisted in `cairn-store`.
pub const SUPPORTED_LOCALES: &[&str] = &["en", "ja", "zh-CN", "es"];

fn default_locale() -> String {
    "en".to_string()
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// When `true`, all non-target external network traffic (including auto-updater) is blocked.
    pub air_gapped: bool,
    pub default_page_size: u32,
    pub theme: String,
    #[serde(default = "default_locale")]
    pub locale: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            air_gapped: false,
            default_page_size: 200,
            theme: "dark".to_string(),
            locale: default_locale(),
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
        Ok(settings)
    }

    pub fn set(&self, settings: &AppSettings) -> CairnResult<()> {
        let normalized_locale = normalize_locale(&settings.locale)?;
        let mut normalized = settings.clone();
        normalized.locale = normalized_locale.clone();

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
