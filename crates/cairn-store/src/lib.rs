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

use std::fs::{self, OpenOptions};
use std::path::Path;
use std::sync::{Arc, Mutex};

use cairn_core::{ensure_spill_dir, CairnError, CairnResult};
use rusqlite::Connection;

pub use audit_sink::StoreAuditSink;
pub use history_repo::{HistoryEntry, HistoryRepo, MAX_HISTORY_ENTRIES};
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
    /// Open or create a file-backed `cairn-store` database with `0700` parent directory,
    /// TOCTOU-free `0600` pre-creation on Unix (plus `-wal`/`-shm` tightening),
    /// and owner-only inheritable directory ACL on Windows.
    pub fn open(path: impl AsRef<Path>) -> CairnResult<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                ensure_store_parent_dir(parent)?;
            }
        }

        prepare_secure_db_file(path)?;

        let conn = Connection::open(path).map_err(map_store_err)?;
        let store = Self::initialize(conn)?;

        tighten_sqlite_file_permissions(path)?;
        Ok(store)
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

fn ensure_store_parent_dir(parent: &Path) -> CairnResult<()> {
    // Delegate to `ensure_spill_dir`, which rejects symlinks, enforces `0700` on Unix
    // even when the directory already exists, and applies an owner-only DACL on Windows.
    ensure_spill_dir(parent)
}

fn prepare_secure_db_file(path: &Path) -> CairnResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(CairnError::storage(format!(
                    "refusing to open symlinked store database `{}`",
                    path.display()
                )));
            }
            if !meta.is_file() {
                return Err(CairnError::storage(format!(
                    "store database path `{}` is not a regular file",
                    path.display()
                )));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut opts = OpenOptions::new();
            opts.create_new(true).read(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let _file = opts.open(path)?;
        }
        Err(err) => return Err(CairnError::io(err)),
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }

    Ok(())
}

#[cfg(unix)]
fn sidecar_path(base: &Path, suffix: &str) -> std::path::PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(suffix);
    std::path::PathBuf::from(os)
}

fn tighten_sqlite_file_permissions(path: &Path) -> CairnResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o600);
        for candidate in [
            path.to_path_buf(),
            sidecar_path(path, "-wal"),
            sidecar_path(path, "-shm"),
        ] {
            if let Ok(meta) = fs::symlink_metadata(&candidate) {
                if meta.is_file() && !meta.file_type().is_symlink() {
                    fs::set_permissions(&candidate, perms.clone())?;
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

pub(crate) fn map_store_err(err: rusqlite::Error) -> CairnError {
    CairnError::storage(err.to_string())
}
