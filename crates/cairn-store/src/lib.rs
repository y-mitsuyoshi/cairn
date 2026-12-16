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
pub mod saved_queries_repo;
pub mod schema_cache_repo;
pub mod settings_repo;

use std::fs::{self, OpenOptions};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[cfg(unix)]
use cairn_core::current_unix_uid;
use cairn_core::{ensure_spill_dir, is_symlink_or_reparse_point, CairnError, CairnResult};
use rusqlite::Connection;

pub use audit_sink::StoreAuditSink;
pub use history_repo::{HistoryEntry, HistoryRepo, MAX_HISTORY_ENTRIES, MAX_HISTORY_SQL_BYTES};
pub use keychain::{
    chunk_account_key, delete_secret_chunked, resolve_secret_chunked, split_secret_utf8_chunks,
    store_secret_chunked, KeyringCredentialProvider, KeyringSlotStore, DEFAULT_KEYRING_SERVICE,
    MAX_KEYRING_CHUNKS, MAX_KEYRING_SECRET_BYTES, WINDOWS_KEYRING_CHUNK_BYTES,
};
pub use known_hosts_repo::{HostKeyCheckResult, KnownHostEntry, KnownHostsRepo};
pub use profile_repo::{
    validate_profile_has_no_secrets, ImportProfilesResult, ProfileRepo, MAX_PROFILES_IMPORT_BYTES,
    MAX_PROFILES_IMPORT_COUNT, MAX_PROFILE_EXTRA_OPTIONS_BYTES,
};
pub use saved_queries_repo::{SavedQuery, SavedQueryRepo, MAX_SAVED_QUERY_TEXT_BYTES};
pub use schema_cache_repo::{SchemaCacheRepo, DEFAULT_SCHEMA_CACHE_TTL_SECS};
pub use settings_repo::{
    clamp_ui_zoom_percent, normalize_ai_aws_region, normalize_ai_provider, normalize_locale,
    normalize_update_channel, validate_ai_base_url, validate_update_feed_url, AiSettings,
    AppSettings, McpSettings, SettingsRepo, DEFAULT_AI_AWS_REGION, DEFAULT_AI_MAX_TOKENS,
    DEFAULT_AI_PROVIDER, DEFAULT_MCP_MAX_ROWS, DEFAULT_MCP_PORT, DEFAULT_UI_ZOOM_PERCENT,
    MAX_AI_MAX_TOKENS, MAX_MCP_ALLOWED_PROFILES, MAX_MCP_MAX_ROWS, MAX_UI_ZOOM_PERCENT,
    MIN_AI_MAX_TOKENS, MIN_MCP_MAX_ROWS, MIN_MCP_PORT, MIN_UI_ZOOM_PERCENT, SUPPORTED_AI_PROVIDERS,
    SUPPORTED_LOCALES, SUPPORTED_UPDATE_CHANNELS,
};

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
        conn.pragma_update(None, "busy_timeout", 5_000_i64)
            .map_err(map_store_err)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(map_store_err)?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(map_store_err)?;
        // Low-memory desktop SQLite caps: 8 MiB page cache cap, in-memory temp store,
        // zero mmap virtual bloat, and bounded 4 MiB WAL size.
        conn.pragma_update(None, "cache_size", -8_000_i64)
            .map_err(map_store_err)?;
        conn.pragma_update(None, "temp_store", "MEMORY")
            .map_err(map_store_err)?;
        conn.pragma_update(None, "mmap_size", 0_i64)
            .map_err(map_store_err)?;
        conn.pragma_update(None, "journal_size_limit", 4_194_304_i64)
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

    pub fn saved_queries(&self) -> SavedQueryRepo {
        SavedQueryRepo::new(Arc::clone(&self.conn))
    }
}

fn ensure_store_parent_dir(parent: &Path) -> CairnResult<()> {
    match fs::symlink_metadata(parent) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            // Newly created app directory: enforce `0700` on Unix and owner-only DACL on Windows.
            ensure_spill_dir(parent)
        }
        Ok(meta) => {
            if is_symlink_or_reparse_point(&meta) {
                return Err(CairnError::storage(format!(
                    "refusing to use symlinked or reparse store parent directory `{}`",
                    parent.display()
                )));
            }
            if !meta.is_dir() {
                return Err(CairnError::storage(format!(
                    "store parent path `{}` exists and is not a directory",
                    parent.display()
                )));
            }

            // Avoid attempting to chmod/re-ACL shared or non-app-owned directories (such as
            // root-owned `/tmp` in tests); the SQLite DB and `-wal`/`-shm` files themselves
            // are still hardened to `0600`.
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let is_sticky = (meta.mode() & 0o1000) != 0;
                let is_shared_tmp = parent == Path::new("/tmp")
                    || parent == Path::new("/var/tmp")
                    || parent == std::env::temp_dir();
                let owned_by_other = current_unix_uid().is_some_and(|uid| meta.uid() != uid);
                if is_sticky || is_shared_tmp || owned_by_other {
                    return Ok(());
                }
                ensure_spill_dir(parent)
            }

            #[cfg(not(unix))]
            {
                let is_root = parent.parent().is_none();
                let is_shared_tmp = parent == std::env::temp_dir();
                if is_root || is_shared_tmp {
                    return Ok(());
                }
                ensure_spill_dir(parent)
            }
        }
        Err(err) => Err(CairnError::io(err)),
    }
}

#[cfg(unix)]
fn unix_o_nofollow() -> i32 {
    #[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
    {
        0o100_000
    }
    #[cfg(all(
        target_os = "linux",
        not(any(target_arch = "aarch64", target_arch = "arm"))
    ))]
    {
        0o400_000
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        0x0100
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    {
        0
    }
}

fn sidecar_path(base: &Path, suffix: &str) -> std::path::PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(suffix);
    std::path::PathBuf::from(os)
}

fn verify_sqlite_sidecars_not_symlinks(path: &Path) -> CairnResult<()> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let candidate = sidecar_path(path, suffix);
        match fs::symlink_metadata(&candidate) {
            Ok(meta) => {
                if is_symlink_or_reparse_point(&meta) {
                    return Err(CairnError::storage(format!(
                        "refusing to follow symlinked or reparse SQLite sidecar `{}`",
                        candidate.display()
                    )));
                }
                if !meta.is_file() {
                    return Err(CairnError::storage(format!(
                        "SQLite sidecar path `{}` is not a regular file",
                        candidate.display()
                    )));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(CairnError::io(err)),
        }
    }
    Ok(())
}

fn prepare_secure_db_file(path: &Path) -> CairnResult<()> {
    verify_sqlite_sidecars_not_symlinks(path)?;

    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse_point(&meta) {
                return Err(CairnError::storage(format!(
                    "refusing to open symlinked or reparse store database `{}`",
                    path.display()
                )));
            }
            if !meta.is_file() {
                return Err(CairnError::storage(format!(
                    "store database path `{}` is not a regular file",
                    path.display()
                )));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .custom_flags(unix_o_nofollow())
                    .open(path)
                    .map_err(|err| {
                        CairnError::storage(format!(
                            "failed to safely open store database `{}`: {err}",
                            path.display()
                        ))
                    })?;
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut opts = OpenOptions::new();
            opts.create_new(true).read(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                opts.mode(0o600).custom_flags(unix_o_nofollow());
                let file = opts.open(path)?;
                file.set_permissions(fs::Permissions::from_mode(0o600))?;
            }
            #[cfg(not(unix))]
            {
                let _file = opts.open(path)?;
            }
        }
        Err(err) => return Err(CairnError::io(err)),
    }

    Ok(())
}

fn tighten_sqlite_file_permissions(path: &Path) -> CairnResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let perms = fs::Permissions::from_mode(0o600);
        for candidate in [
            path.to_path_buf(),
            sidecar_path(path, "-wal"),
            sidecar_path(path, "-shm"),
            sidecar_path(path, "-journal"),
        ] {
            if let Ok(meta) = fs::symlink_metadata(&candidate) {
                if is_symlink_or_reparse_point(&meta) {
                    return Err(CairnError::storage(format!(
                        "refusing to modify symlinked SQLite file `{}`",
                        candidate.display()
                    )));
                }
                if meta.is_file() {
                    let file = OpenOptions::new()
                        .read(true)
                        .custom_flags(unix_o_nofollow())
                        .open(&candidate)?;
                    file.set_permissions(perms.clone())?;
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        verify_sqlite_sidecars_not_symlinks(path)?;
    }
    Ok(())
}

pub(crate) fn map_store_err(err: rusqlite::Error) -> CairnError {
    CairnError::storage(err.to_string())
}
