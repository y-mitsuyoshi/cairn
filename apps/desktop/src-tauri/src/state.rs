//! Composition root and shared runtime state for the Tauri desktop host.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cairn_core::{
    default_spill_dir, ArrowPageHandle, AuditSink, CairnResult, CloudTokenCache, ColumnStats,
    CredentialProvider, DataSourceDriver, DefaultSafetyPolicy, EnvironmentTag, ExportFormat,
    ExportOptions, ExportSummary, MemoryCredentialProvider, NdjsonPageHandle, PreExecutionPolicy,
    ProgressiveArrowHandle, ProgressiveSessionStatus, Redactor, SecretString,
};
use cairn_store::{KeyringCredentialProvider, Store, StoreAuditSink};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::mcp_commands::McpRuntimeState;
use crate::updater::{load_effective_enterprise_policy_fail_closed, EffectiveSecurityPolicy};

/// Install the Pure Rust `ring` `rustls::CryptoProvider` as the process-level default once.
///
/// Essential when unified workspace dependencies enable both `ring` (`cairn-drivers-sql`)
/// and `aws_lc_rs` (`mongodb` `rustls-tls`), which otherwise causes `rustls::ClientConfig::builder()`
/// to panic at runtime.
pub fn ensure_rustls_crypto_provider() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Maximum concurrent pending Microsoft Entra ID device-code login flows cached in memory.
pub const MAX_PENDING_AZURE_DEVICE_FLOWS: usize = 128;

/// Maximum concurrent live Arrow IPC result sessions retained per app instance (LRU evicted).
pub const MAX_LIVE_ARROW_SESSIONS: usize = 16;

/// Maximum concurrent live NDJSON document result sessions retained per app instance (LRU evicted).
pub const MAX_LIVE_NDJSON_SESSIONS: usize = 16;

/// Idle eviction timeout for unreferenced Arrow / NDJSON result sessions (30 minutes).
pub const RESULT_SESSION_IDLE_TTL: Duration = Duration::from_secs(30 * 60);

/// Backend-only state for an in-flight Microsoft Entra ID OAuth 2.0 Device Code flow.
///
/// Raw `device_code` secrets are strictly held in backend memory keyed by an opaque random UUID
/// handle and are NEVER serialized or returned to the WebView frontend.
#[derive(Clone)]
pub struct PendingAzureDeviceFlow {
    pub device_code: SecretString,
    pub tenant_id: String,
    pub client_id: String,
    pub scope: String,
    pub authority_url_override: Option<String>,
    pub expires_at_epoch_secs: u64,
}

impl fmt::Debug for PendingAzureDeviceFlow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingAzureDeviceFlow")
            .field("device_code", &"[REDACTED]")
            .field("tenant_id", &self.tenant_id)
            .field("client_id", &self.client_id)
            .field("scope", &self.scope)
            .field("authority_url_override", &self.authority_url_override)
            .field("expires_at_epoch_secs", &self.expires_at_epoch_secs)
            .finish()
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Maximum character length stored for a redacted in-flight operation preview.
const MAX_TRACKED_OPERATION_PREVIEW_CHARS: usize = 240;

/// Redacted metadata for an in-flight `cairn`-tracked operation on a connection.
#[derive(Debug, Clone)]
pub struct TrackedOperation {
    pub request_id: Uuid,
    pub connection_id: Uuid,
    pub started_at: Instant,
    pub state: String,
    pub query_preview: String,
}

fn sanitize_tracked_preview(raw: &str) -> String {
    let redacted = Redactor::redact(raw);
    let collapsed = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() > MAX_TRACKED_OPERATION_PREVIEW_CHARS {
        let mut out: String = collapsed
            .chars()
            .take(MAX_TRACKED_OPERATION_PREVIEW_CHARS)
            .collect();
        out.push_str("...");
        out
    } else {
        collapsed
    }
}

pub struct ActiveConnection {
    pub profile_id: Uuid,
    pub environment: EnvironmentTag,
    pub read_only: bool,
    pub driver: Arc<dyn DataSourceDriver>,
}

/// Unified Arrow IPC result session supporting both completed single-file handles
/// and live multi-segment progressive handles.
#[derive(Clone, Debug)]
pub enum ArrowSession {
    Static(Arc<ArrowPageHandle>),
    Progressive(Arc<ProgressiveArrowHandle>),
}

impl ArrowSession {
    pub fn session_id(&self) -> Uuid {
        match self {
            Self::Static(h) => h.session_id,
            Self::Progressive(h) => h.session_id,
        }
    }

    pub fn primary_file_path(&self) -> Option<PathBuf> {
        match self {
            Self::Static(h) => Some(h.file_path.clone()),
            Self::Progressive(h) => h.first_segment_path(),
        }
    }

    pub fn read_slice_ipc(&self, offset: u64, limit: usize) -> CairnResult<Vec<u8>> {
        match self {
            Self::Static(h) => h.read_slice_ipc(offset, limit),
            Self::Progressive(h) => h.read_slice_ipc(offset, limit),
        }
    }

    pub fn export_to_writer<W: std::io::Write>(
        &self,
        format: ExportFormat,
        opts: &ExportOptions,
        writer: &mut W,
        cancel: &CancellationToken,
    ) -> CairnResult<ExportSummary> {
        match self {
            Self::Static(h) => h.export_to_writer(format, opts, writer, cancel),
            Self::Progressive(h) => h.export_to_writer(format, opts, writer, cancel),
        }
    }

    pub fn compute_column_stats(
        &self,
        column_index: usize,
        top_k: usize,
        cancel: &CancellationToken,
    ) -> CairnResult<ColumnStats> {
        match self {
            Self::Static(h) => h.compute_column_stats(column_index, top_k, cancel),
            Self::Progressive(h) => h.compute_column_stats(column_index, top_k, cancel),
        }
    }

    pub fn evict_cache(&self) {
        match self {
            Self::Static(h) => h.evict_cache(),
            Self::Progressive(h) => h.evict_cache(),
        }
    }

    pub fn cancel(&self) {
        if let Self::Progressive(h) = self {
            h.cancel();
        }
    }

    pub fn status(&self) -> ProgressiveSessionStatus {
        match self {
            Self::Static(h) => ProgressiveSessionStatus {
                session_id: h.session_id,
                total_rows: h.total_rows,
                is_streaming: false,
                elapsed_ms: 0,
                error: None,
            },
            Self::Progressive(h) => h.status(),
        }
    }
}

/// Thread-safe application state wired through open-core DI trait hooks.
pub struct AppState {
    pub connections: RwLock<HashMap<Uuid, ActiveConnection>>,
    pub result_sessions: RwLock<HashMap<Uuid, ArrowSession>>,
    pub ndjson_sessions: RwLock<HashMap<Uuid, Arc<NdjsonPageHandle>>>,
    pub result_session_last_used: RwLock<HashMap<Uuid, (Instant, u64)>>,
    pub ndjson_session_last_used: RwLock<HashMap<Uuid, (Instant, u64)>>,
    session_access_seq: AtomicU64,
    max_arrow_sessions: usize,
    max_ndjson_sessions: usize,
    result_session_idle_ttl: Duration,
    pub session_owners: RwLock<HashMap<Uuid, Uuid>>,
    pub active_cancels: Arc<RwLock<HashMap<Uuid, CancellationToken>>>,
    pub cancel_owners: Arc<RwLock<HashMap<Uuid, Uuid>>>,
    pub tracked_operations: Arc<RwLock<HashMap<Uuid, TrackedOperation>>>,
    pub cloud_tokens: Arc<CloudTokenCache>,
    pub azure_device_flows: RwLock<HashMap<Uuid, PendingAzureDeviceFlow>>,
    pub credentials: Arc<dyn CredentialProvider>,
    pub policy: Arc<dyn PreExecutionPolicy>,
    pub audit: Arc<dyn AuditSink>,
    pub store: Store,
    pub spill_dir: PathBuf,
    pub data_dir: Option<PathBuf>,
    pub enterprise_policy_path: Option<PathBuf>,
    pub updater_registered: AtomicBool,
    pub mcp_runtime: Arc<tokio::sync::Mutex<McpRuntimeState>>,
}

impl AppState {
    pub fn new(
        store: Store,
        spill_dir: PathBuf,
        credentials: Arc<dyn CredentialProvider>,
        policy: Arc<dyn PreExecutionPolicy>,
        audit: Arc<dyn AuditSink>,
    ) -> Self {
        ensure_rustls_crypto_provider();
        let initial_mcp = store.settings().get().map(|s| s.mcp).unwrap_or_default();
        Self {
            connections: RwLock::new(HashMap::new()),
            result_sessions: RwLock::new(HashMap::new()),
            ndjson_sessions: RwLock::new(HashMap::new()),
            result_session_last_used: RwLock::new(HashMap::new()),
            ndjson_session_last_used: RwLock::new(HashMap::new()),
            session_access_seq: AtomicU64::new(1),
            max_arrow_sessions: MAX_LIVE_ARROW_SESSIONS,
            max_ndjson_sessions: MAX_LIVE_NDJSON_SESSIONS,
            result_session_idle_ttl: RESULT_SESSION_IDLE_TTL,
            session_owners: RwLock::new(HashMap::new()),
            active_cancels: Arc::new(RwLock::new(HashMap::new())),
            cancel_owners: Arc::new(RwLock::new(HashMap::new())),
            tracked_operations: Arc::new(RwLock::new(HashMap::new())),
            cloud_tokens: Arc::new(CloudTokenCache::new()),
            azure_device_flows: RwLock::new(HashMap::new()),
            credentials,
            policy,
            audit,
            store,
            spill_dir,
            data_dir: None,
            enterprise_policy_path: None,
            updater_registered: AtomicBool::new(false),
            mcp_runtime: Arc::new(tokio::sync::Mutex::new(McpRuntimeState::from_settings(
                &initial_mcp,
            ))),
        }
    }

    /// Override the maximum retained live Arrow / NDJSON result sessions (clamped to `>= 1`).
    pub fn with_max_result_sessions(mut self, max_sessions: usize) -> Self {
        let clamped = max_sessions.max(1);
        self.max_arrow_sessions = clamped;
        self.max_ndjson_sessions = clamped;
        self
    }

    /// Override the idle eviction TTL for Arrow / NDJSON result sessions.
    pub fn with_result_session_idle_ttl(mut self, ttl: Duration) -> Self {
        self.result_session_idle_ttl = ttl;
        self
    }

    fn next_session_access(&self) -> (Instant, u64) {
        let seq = self.session_access_seq.fetch_add(1, Ordering::Relaxed);
        (Instant::now(), seq)
    }

    pub fn set_updater_registered(&self, registered: bool) {
        self.updater_registered.store(registered, Ordering::Release);
    }

    pub fn is_updater_registered(&self) -> bool {
        self.updater_registered.load(Ordering::Acquire)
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
        let isolated_policy_path = spill_dir.join("__test_enterprise_policy_absent.json");
        let isolated_data_dir = spill_dir
            .parent()
            .map(|p| p.join("data"))
            .unwrap_or_else(|| spill_dir.join("data"));
        let mut state = Self::new(
            store,
            spill_dir,
            Arc::new(MemoryCredentialProvider::new()),
            Arc::new(DefaultSafetyPolicy::new()),
            audit,
        );
        state.data_dir = Some(isolated_data_dir);
        state.enterprise_policy_path = Some(isolated_policy_path);
        Ok(state)
    }

    /// Configure the application data directory used for local SQLite demos and scratch paths.
    pub fn with_data_dir(mut self, dir: PathBuf) -> Self {
        self.data_dir = Some(dir);
        self
    }

    /// Resolve the application data directory (preferring Tauri's `app_data_dir`).
    pub fn resolve_data_dir(&self) -> PathBuf {
        if let Some(dir) = &self.data_dir {
            return dir.clone();
        }
        default_app_data_dir()
    }

    /// Override the enterprise policy file path (for deterministic enterprise policy testing).
    pub fn with_enterprise_policy_path(mut self, path: PathBuf) -> Self {
        self.enterprise_policy_path = Some(path);
        self
    }

    /// Resolve effective runtime security posture combining user settings and the
    /// fail-closed OS-managed enterprise policy file(s).
    pub fn resolve_effective_security_policy(&self) -> CairnResult<EffectiveSecurityPolicy> {
        let settings = self.store.settings().get()?;
        let enterprise =
            load_effective_enterprise_policy_fail_closed(self.enterprise_policy_path.as_deref());
        Ok(EffectiveSecurityPolicy::resolve(
            &settings,
            enterprise.as_ref(),
        ))
    }

    /// Look up an active Arrow result session and refresh its LRU access timestamp.
    pub async fn get_arrow_session(&self, session_id: Uuid) -> Option<ArrowSession> {
        let handle = {
            let sessions = self.result_sessions.read().await;
            sessions.get(&session_id).cloned()
        };
        if handle.is_some() {
            let stamp = self.next_session_access();
            let mut last_used = self.result_session_last_used.write().await;
            last_used.insert(session_id, stamp);
        }
        handle
    }

    /// Look up an active NDJSON result session and refresh its LRU access timestamp.
    pub async fn get_ndjson_session(&self, session_id: Uuid) -> Option<Arc<NdjsonPageHandle>> {
        let handle = {
            let sessions = self.ndjson_sessions.read().await;
            sessions.get(&session_id).cloned()
        };
        if handle.is_some() {
            let stamp = self.next_session_access();
            let mut last_used = self.ndjson_session_last_used.write().await;
            last_used.insert(session_id, stamp);
        }
        handle
    }

    /// Evict Arrow and NDJSON result sessions that have been idle longer than `result_session_idle_ttl`,
    /// closing file descriptors and deleting temp spill files on drop.
    pub async fn evict_idle_result_sessions(&self) -> usize {
        let now = Instant::now();
        let ttl = self.result_session_idle_ttl;

        let expired_arrow: Vec<Uuid> = {
            let last_used = self.result_session_last_used.read().await;
            last_used
                .iter()
                .filter_map(|(&id, &(ts, _))| {
                    (now.saturating_duration_since(ts) >= ttl).then_some(id)
                })
                .collect()
        };
        let expired_ndjson: Vec<Uuid> = {
            let last_used = self.ndjson_session_last_used.read().await;
            last_used
                .iter()
                .filter_map(|(&id, &(ts, _))| {
                    (now.saturating_duration_since(ts) >= ttl).then_some(id)
                })
                .collect()
        };

        let mut evicted_count = 0usize;
        if !expired_arrow.is_empty() {
            let mut dropped_handles = Vec::with_capacity(expired_arrow.len());
            {
                let mut sessions = self.result_sessions.write().await;
                let mut last_used = self.result_session_last_used.write().await;
                let mut owners = self.session_owners.write().await;
                for id in expired_arrow {
                    let still_expired = last_used
                        .get(&id)
                        .is_none_or(|&(ts, _)| now.saturating_duration_since(ts) >= ttl);
                    if still_expired {
                        if let Some(h) = sessions.remove(&id) {
                            dropped_handles.push(h);
                            evicted_count = evicted_count.saturating_add(1);
                        }
                        last_used.remove(&id);
                        owners.remove(&id);
                    }
                }
            }
            for h in &dropped_handles {
                h.cancel();
            }
            drop(dropped_handles);
        }

        if !expired_ndjson.is_empty() {
            let mut dropped_handles = Vec::with_capacity(expired_ndjson.len());
            {
                let mut sessions = self.ndjson_sessions.write().await;
                let mut last_used = self.ndjson_session_last_used.write().await;
                let mut owners = self.session_owners.write().await;
                for id in expired_ndjson {
                    let still_expired = last_used
                        .get(&id)
                        .is_none_or(|&(ts, _)| now.saturating_duration_since(ts) >= ttl);
                    if still_expired {
                        if let Some(h) = sessions.remove(&id) {
                            dropped_handles.push(h);
                            evicted_count = evicted_count.saturating_add(1);
                        }
                        last_used.remove(&id);
                        owners.remove(&id);
                    }
                }
            }
            drop(dropped_handles);
        }

        evicted_count
    }

    async fn register_arrow_session_entry(&self, connection_id: Uuid, entry: ArrowSession) -> Uuid {
        let _ = self.evict_idle_result_sessions().await;
        let session_id = entry.session_id();
        let stamp = self.next_session_access();
        let mut evicted_handles = Vec::new();
        {
            let mut sessions = self.result_sessions.write().await;
            let mut last_used = self.result_session_last_used.write().await;
            let mut owners = self.session_owners.write().await;
            while sessions.len() >= self.max_arrow_sessions && !sessions.contains_key(&session_id) {
                let victim = sessions
                    .keys()
                    .copied()
                    .min_by_key(|id| last_used.get(id).copied().unwrap_or((stamp.0, 0)));
                let Some(evict_id) = victim else {
                    break;
                };
                if let Some(old) = sessions.remove(&evict_id) {
                    evicted_handles.push(old);
                }
                last_used.remove(&evict_id);
                owners.remove(&evict_id);
            }
            sessions.insert(session_id, entry);
            last_used.insert(session_id, stamp);
            owners.insert(session_id, connection_id);
        }
        // Cancel and drop evicted handles outside locks so temp Arrow IPC spill files unlink immediately.
        for h in &evicted_handles {
            h.cancel();
        }
        drop(evicted_handles);
        session_id
    }

    pub async fn register_arrow_session(
        &self,
        connection_id: Uuid,
        handle: ArrowPageHandle,
    ) -> Uuid {
        self.register_arrow_session_entry(connection_id, ArrowSession::Static(Arc::new(handle)))
            .await
    }

    pub async fn register_progressive_session(
        &self,
        connection_id: Uuid,
        handle: Arc<ProgressiveArrowHandle>,
    ) -> Uuid {
        self.register_arrow_session_entry(connection_id, ArrowSession::Progressive(handle))
            .await
    }

    pub async fn register_ndjson_session(
        &self,
        connection_id: Uuid,
        handle: NdjsonPageHandle,
    ) -> Uuid {
        let _ = self.evict_idle_result_sessions().await;
        let session_id = handle.session_id;
        let stamp = self.next_session_access();
        let mut evicted_handles = Vec::new();
        {
            let mut sessions = self.ndjson_sessions.write().await;
            let mut last_used = self.ndjson_session_last_used.write().await;
            let mut owners = self.session_owners.write().await;
            while sessions.len() >= self.max_ndjson_sessions && !sessions.contains_key(&session_id)
            {
                let victim = sessions
                    .keys()
                    .copied()
                    .min_by_key(|id| last_used.get(id).copied().unwrap_or((stamp.0, 0)));
                let Some(evict_id) = victim else {
                    break;
                };
                if let Some(old) = sessions.remove(&evict_id) {
                    evicted_handles.push(old);
                }
                last_used.remove(&evict_id);
                owners.remove(&evict_id);
            }
            sessions.insert(session_id, Arc::new(handle));
            last_used.insert(session_id, stamp);
            owners.insert(session_id, connection_id);
        }
        // Drop evicted handles outside locks so temp NDJSON spill files unlink immediately.
        drop(evicted_handles);
        session_id
    }

    pub async fn remove_arrow_session(&self, session_id: Uuid) {
        let removed = {
            let mut sessions = self.result_sessions.write().await;
            let mut last_used = self.result_session_last_used.write().await;
            let mut owners = self.session_owners.write().await;
            last_used.remove(&session_id);
            owners.remove(&session_id);
            sessions.remove(&session_id)
        };
        if let Some(h) = &removed {
            h.cancel();
        }
        drop(removed);
    }

    pub async fn remove_ndjson_session(&self, session_id: Uuid) {
        let removed = {
            let mut sessions = self.ndjson_sessions.write().await;
            let mut last_used = self.ndjson_session_last_used.write().await;
            let mut owners = self.session_owners.write().await;
            last_used.remove(&session_id);
            owners.remove(&session_id);
            sessions.remove(&session_id)
        };
        drop(removed);
    }

    pub async fn register_cancel(
        &self,
        request_id: Uuid,
        connection_id: Uuid,
        token: CancellationToken,
    ) {
        {
            let mut cancels = self.active_cancels.write().await;
            cancels.insert(request_id, token);
        }
        {
            let mut owners = self.cancel_owners.write().await;
            owners.insert(request_id, connection_id);
        }
    }

    pub async fn register_tracked_operation(
        &self,
        request_id: Uuid,
        connection_id: Uuid,
        state: impl Into<String>,
        query_preview: &str,
    ) {
        let op = TrackedOperation {
            request_id,
            connection_id,
            started_at: Instant::now(),
            state: state.into(),
            query_preview: sanitize_tracked_preview(query_preview),
        };
        let mut ops = self.tracked_operations.write().await;
        ops.insert(request_id, op);
    }

    pub async fn list_tracked_operations(&self, connection_id: Uuid) -> Vec<TrackedOperation> {
        let mut result: Vec<TrackedOperation> = {
            let ops = self.tracked_operations.read().await;
            ops.values()
                .filter(|op| op.connection_id == connection_id)
                .cloned()
                .collect()
        };
        let cancel_ids: Vec<Uuid> = {
            let owners = self.cancel_owners.read().await;
            owners
                .iter()
                .filter_map(|(&req_id, &cid)| (cid == connection_id).then_some(req_id))
                .collect()
        };
        for req_id in cancel_ids {
            if !result.iter().any(|op| op.request_id == req_id) {
                result.push(TrackedOperation {
                    request_id: req_id,
                    connection_id,
                    started_at: Instant::now(),
                    state: "running".to_string(),
                    query_preview: "Active cairn operation".to_string(),
                });
            }
        }
        result.sort_by_key(|op| op.started_at);
        result
    }

    pub async fn remove_cancel(&self, request_id: Uuid) {
        {
            let mut cancels = self.active_cancels.write().await;
            cancels.remove(&request_id);
        }
        {
            let mut owners = self.cancel_owners.write().await;
            owners.remove(&request_id);
        }
        {
            let mut ops = self.tracked_operations.write().await;
            ops.remove(&request_id);
        }
    }

    /// Cancel all active requests and drop all Arrow/NDJSON spill sessions owned by `connection_id`.
    /// Returns the list of cancelled `request_id`s so callers can also notify driver cancel hooks.
    pub async fn cleanup_connection_resources(&self, connection_id: Uuid) -> Vec<Uuid> {
        let cancel_ids: Vec<Uuid> = {
            let mut owners = self.cancel_owners.write().await;
            let ids: Vec<Uuid> = owners
                .iter()
                .filter_map(|(&req_id, &cid)| (cid == connection_id).then_some(req_id))
                .collect();
            for id in &ids {
                owners.remove(id);
            }
            ids
        };

        {
            let mut cancels = self.active_cancels.write().await;
            for req_id in &cancel_ids {
                if let Some(tok) = cancels.remove(req_id) {
                    tok.cancel();
                }
            }
        }
        {
            let mut ops = self.tracked_operations.write().await;
            ops.retain(|_, op| op.connection_id != connection_id);
        }

        let owned_sessions: Vec<Uuid> = {
            let mut owners = self.session_owners.write().await;
            let ids: Vec<Uuid> = owners
                .iter()
                .filter_map(|(&sid, &cid)| (cid == connection_id).then_some(sid))
                .collect();
            for id in &ids {
                owners.remove(id);
            }
            ids
        };

        if !owned_sessions.is_empty() {
            let mut dropped_arrow = Vec::new();
            let mut dropped_ndjson = Vec::new();
            {
                let mut arrow = self.result_sessions.write().await;
                let mut arrow_ts = self.result_session_last_used.write().await;
                for sid in &owned_sessions {
                    if let Some(h) = arrow.remove(sid) {
                        dropped_arrow.push(h);
                    }
                    arrow_ts.remove(sid);
                }
            }
            {
                let mut ndjson = self.ndjson_sessions.write().await;
                let mut ndjson_ts = self.ndjson_session_last_used.write().await;
                for sid in &owned_sessions {
                    if let Some(h) = ndjson.remove(sid) {
                        dropped_ndjson.push(h);
                    }
                    ndjson_ts.remove(sid);
                }
            }
            for h in &dropped_arrow {
                h.cancel();
            }
            drop(dropped_arrow);
            drop(dropped_ndjson);
        }

        cancel_ids
    }

    /// Store an in-flight Microsoft Entra ID device-code flow in the bounded-TTL backend map.
    pub async fn insert_azure_device_flow(&self, flow_id: Uuid, flow: PendingAzureDeviceFlow) {
        let now = now_epoch_secs();
        let mut flows = self.azure_device_flows.write().await;
        flows.retain(|_, f| f.expires_at_epoch_secs > now);
        while flows.len() >= MAX_PENDING_AZURE_DEVICE_FLOWS {
            let oldest_key = flows
                .iter()
                .min_by_key(|(_, f)| f.expires_at_epoch_secs)
                .map(|(&k, _)| k);
            if let Some(k) = oldest_key {
                flows.remove(&k);
            } else {
                break;
            }
        }
        flows.insert(flow_id, flow);
    }

    /// Look up a non-expired Microsoft Entra ID device-code flow by opaque handle.
    pub async fn get_azure_device_flow(&self, flow_id: Uuid) -> Option<PendingAzureDeviceFlow> {
        let now = now_epoch_secs();
        let mut flows = self.azure_device_flows.write().await;
        match flows.get(&flow_id) {
            Some(flow) if flow.expires_at_epoch_secs > now => Some(flow.clone()),
            Some(_) => {
                flows.remove(&flow_id);
                None
            }
            None => None,
        }
    }

    /// Remove a completed or cancelled Microsoft Entra ID device-code flow.
    pub async fn remove_azure_device_flow(&self, flow_id: Uuid) {
        let mut flows = self.azure_device_flows.write().await;
        flows.remove(&flow_id);
    }

    /// Cache an issued Microsoft Entra ID access token keyed by an opaque random session handle
    /// (never returned raw to JS).
    pub fn store_azure_session_token(
        &self,
        session_token_id: Uuid,
        access_token: SecretString,
        expires_in_secs: u64,
    ) {
        let key = format!("azure_session:{session_token_id}");
        self.cloud_tokens
            .insert_with_ttl(key, access_token, expires_in_secs);
    }

    /// Resolve a cached Microsoft Entra ID access token from an opaque `session_token_id`.
    pub fn resolve_azure_session_token(&self, session_token_id: &str) -> Option<SecretString> {
        let trimmed = session_token_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let key = format!("azure_session:{trimmed}");
        self.cloud_tokens.get_valid(&key)
    }
}

/// Resolve `cairn`'s standard per-user application data directory (`dev.cairn.desktop`)
/// for both GUI and headless `--mcp-stdio` operation.
pub fn default_app_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("dev.cairn.desktop");
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Roaming")
                .join("dev.cairn.desktop");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("dev.cairn.desktop");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("dev.cairn.desktop");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("dev.cairn.desktop");
        }
    }
    std::env::temp_dir().join("cairn-data")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use arrow_array::{Int64Array, RecordBatch};
    use arrow_schema::{DataType, Field, Schema};
    use cairn_core::ArrowPageWriter;
    use tempfile::tempdir;
    use uuid::Uuid;

    use super::AppState;

    fn make_arrow_handle(spill_dir: &std::path::Path, val: i64) -> cairn_core::ArrowPageHandle {
        let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Int64, false)]));
        let mut writer =
            ArrowPageWriter::create(spill_dir, Arc::clone(&schema)).expect("create arrow writer");
        let batch = RecordBatch::try_new(schema, vec![Arc::new(Int64Array::from(vec![val]))])
            .expect("build batch");
        writer.write_batch(&batch).expect("write batch");
        writer.finish().expect("finish arrow writer")
    }

    #[tokio::test]
    async fn arrow_result_sessions_evict_lru_and_delete_temp_spill_files() {
        let dir = tempdir().expect("tempdir");
        let state = AppState::in_memory_for_test(dir.path().join("spill"))
            .expect("in_memory_for_test")
            .with_max_result_sessions(2);
        let conn_id = Uuid::new_v4();

        let h1 = make_arrow_handle(&state.spill_dir, 1);
        let p1 = h1.file_path.clone();
        let id1 = state.register_arrow_session(conn_id, h1).await;

        let h2 = make_arrow_handle(&state.spill_dir, 2);
        let p2 = h2.file_path.clone();
        let id2 = state.register_arrow_session(conn_id, h2).await;

        assert!(p1.exists());
        assert!(p2.exists());

        // Touch session 1 so session 2 becomes the least-recently-used victim.
        assert!(state.get_arrow_session(id1).await.is_some());

        let h3 = make_arrow_handle(&state.spill_dir, 3);
        let p3 = h3.file_path.clone();
        let id3 = state.register_arrow_session(conn_id, h3).await;

        assert_eq!(state.result_sessions.read().await.len(), 2);
        assert!(state.get_arrow_session(id1).await.is_some());
        assert!(state.get_arrow_session(id2).await.is_none());
        assert!(state.get_arrow_session(id3).await.is_some());
        assert!(p1.exists());
        assert!(
            !p2.exists(),
            "evicted LRU Arrow IPC spill file must be deleted"
        );
        assert!(p3.exists());
    }

    #[tokio::test]
    async fn arrow_result_sessions_evict_after_idle_ttl() {
        let dir = tempdir().expect("tempdir");
        let state = AppState::in_memory_for_test(dir.path().join("spill"))
            .expect("in_memory_for_test")
            .with_result_session_idle_ttl(Duration::from_millis(20));
        let conn_id = Uuid::new_v4();

        let h1 = make_arrow_handle(&state.spill_dir, 42);
        let p1 = h1.file_path.clone();
        let id1 = state.register_arrow_session(conn_id, h1).await;
        assert!(p1.exists());

        tokio::time::sleep(Duration::from_millis(35)).await;
        let evicted = state.evict_idle_result_sessions().await;
        assert_eq!(evicted, 1);
        assert!(state.get_arrow_session(id1).await.is_none());
        assert!(!p1.exists(), "idle-evicted spill file must be deleted");
    }
}
