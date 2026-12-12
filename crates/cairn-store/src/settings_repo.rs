//! Repository for local application settings (including Air-Gapped offline mode).

use std::sync::{Arc, Mutex};

use cairn_core::{CairnError, CairnResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::map_store_err;

const SETTINGS_KEY: &str = "app_settings_v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// When `true`, all non-target external network traffic (including auto-updater) is blocked.
    pub air_gapped: bool,
    pub default_page_size: u32,
    pub theme: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            air_gapped: false,
            default_page_size: 200,
            theme: "dark".to_string(),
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

        match raw {
            Some(json) => Ok(serde_json::from_str(&json)?),
            None => Ok(AppSettings::default()),
        }
    }

    pub fn set(&self, settings: &AppSettings) -> CairnResult<()> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        let json = serde_json::to_string(settings)?;
        guard
            .execute(
                "INSERT INTO app_settings(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![SETTINGS_KEY, json],
            )
            .map_err(map_store_err)?;
        Ok(())
    }
}
