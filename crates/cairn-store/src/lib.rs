//! Local metadata persistence store backed by bundled SQLite (`rusqlite`),
//! plus OS Keychain (`keyring` v3) separation and redacted local audit sink.
//!
//! Security boundary:
//! - Only non-secret connection metadata, TTL schema cache, SSH `known_hosts`
//!   fingerprints, redacted query history, and app settings live in SQLite.
//! - Passwords, API tokens, and SSH private keys MUST NEVER enter SQLite;
//!   they are stored exclusively via `KeyringCredentialProvider` / `CredentialProvider`.

pub mod audit_sink;
pub mod history_repo;
pub mod keychain;
pub mod known_hosts_repo;
pub mod migrations;
pub mod profile_repo;
pub mod schema_cache_repo;
pub mod settings_repo;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use cairn_core::{CairnError, CairnResult};
use rusqlite::Connection;

pub use audit_sink::StoreAuditSink;
pub use history_repo::{HistoryEntry, HistoryRepo};
pub use keychain::{KeyringCredentialProvider, DEFAULT_KEYRING_SERVICE};
pub use known_hosts_repo::{HostKeyCheckResult, KnownHostEntry, KnownHostsRepo};
pub use profile_repo::ProfileRepo;
pub use schema_cache_repo::{SchemaCacheRepo, DEFAULT_SCHEMA_CACHE_TTL_SECS};
pub use settings_repo::{AppSettings, SettingsRepo};

/// Thread-safe handle to the local `cairn-store` SQLite database.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    /// Open or create a file-backed `cairn-store` database with `0600` permissions on Unix.
    pub fn open(path: impl AsRef<Path>) -> CairnResult<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    let mut builder = fs::DirBuilder::new();
                    builder.recursive(true).mode(0o700);
                    builder.create(parent)?;
                }
                #[cfg(not(unix))]
                {
                    fs::create_dir_all(parent)?;
                }
            }
        }

        let conn = Connection::open(path).map_err(map_store_err)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = fs::Permissions::from_mode(0o600);
            fs::set_permissions(path, perms)?;
        }

        Self::initialize(conn)
    }

    /// Open an isolated in-memory store for deterministic unit tests.
    pub fn open_in_memory() -> CairnResult<Self> {
        let conn = Connection::open_in_memory().map_err(map_store_err)?;
        Self::initialize(conn)
    }

    fn initialize(conn: Connection) -> CairnResult<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(map_store_err)?;
        conn.pragma_update(None, "foreign_keys", true)
            .map_err(map_store_err)?;
        migrations::run_migrations(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn profiles(&self) -> ProfileRepo {
        ProfileRepo::new(Arc::clone(&self.conn))
    }

    pub fn history(&self) -> HistoryRepo {
        HistoryRepo::new(Arc::clone(&self.conn))
    }

    pub fn settings(&self) -> SettingsRepo {
        SettingsRepo::new(Arc::clone(&self.conn))
    }

    pub fn schema_cache(&self) -> SchemaCacheRepo {
        SchemaCacheRepo::new(Arc::clone(&self.conn))
    }

    pub fn known_hosts(&self) -> KnownHostsRepo {
        KnownHostsRepo::new(Arc::clone(&self.conn))
    }
}

pub(crate) fn map_store_err(err: rusqlite::Error) -> CairnError {
    CairnError::storage(err.to_string())
}
