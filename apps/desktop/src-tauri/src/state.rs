//! Composition root and shared runtime state for the Tauri desktop host.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use cairn_core::{
    default_spill_dir, ArrowPageHandle, AuditSink, CairnResult, CredentialProvider,
    DataSourceDriver, DefaultSafetyPolicy, EnvironmentTag, MemoryCredentialProvider,
    NdjsonPageHandle, PreExecutionPolicy,
};
use cairn_store::{KeyringCredentialProvider, Store, StoreAuditSink};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub struct ActiveConnection {
    pub profile_id: Uuid,
    pub environment: EnvironmentTag,
    pub read_only: bool,
    pub driver: Arc<dyn DataSourceDriver>,
}

/// Thread-safe application state wired through open-core DI trait hooks.
pub struct AppState {
    pub connections: RwLock<HashMap<Uuid, ActiveConnection>>,
    pub result_sessions: RwLock<HashMap<Uuid, Arc<ArrowPageHandle>>>,
    pub ndjson_sessions: RwLock<HashMap<Uuid, Arc<NdjsonPageHandle>>>,
    pub active_cancels: RwLock<HashMap<Uuid, CancellationToken>>,
    pub credentials: Arc<dyn CredentialProvider>,
    pub policy: Arc<dyn PreExecutionPolicy>,
    pub audit: Arc<dyn AuditSink>,
    pub store: Store,
    pub spill_dir: PathBuf,
}

impl AppState {
    pub fn new(
        store: Store,
        spill_dir: PathBuf,
        credentials: Arc<dyn CredentialProvider>,
        policy: Arc<dyn PreExecutionPolicy>,
        audit: Arc<dyn AuditSink>,
    ) -> Self {
        Self {
            connections: RwLock::new(HashMap::new()),
            result_sessions: RwLock::new(HashMap::new()),
            ndjson_sessions: RwLock::new(HashMap::new()),
            active_cancels: RwLock::new(HashMap::new()),
            credentials,
            policy,
            audit,
            store,
            spill_dir,
        }
    }

    /// Standard OSS composition root backed by OS Keychain (`keyring` v3),
    /// `DefaultSafetyPolicy`, and redacted `StoreAuditSink`.
    pub fn default_oss(store: Store, spill_dir: Option<PathBuf>) -> Self {
        let audit = Arc::new(StoreAuditSink::new(store.clone()));
        Self::new(
            store,
            spill_dir.unwrap_or_else(default_spill_dir),
            Arc::new(KeyringCredentialProvider::default()),
            Arc::new(DefaultSafetyPolicy::new()),
            audit,
        )
    }

    /// Isolated in-memory composition root for deterministic automated tests.
    pub fn in_memory_for_test(spill_dir: PathBuf) -> CairnResult<Self> {
        let store = Store::open_in_memory()?;
        let audit = Arc::new(StoreAuditSink::new(store.clone()));
        Ok(Self::new(
            store,
            spill_dir,
            Arc::new(MemoryCredentialProvider::new()),
            Arc::new(DefaultSafetyPolicy::new()),
            audit,
        ))
    }
}
