//! Composition root and shared runtime state for the Tauri desktop host.

use std::collections::HashMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use cairn_core::{
    default_spill_dir, ArrowPageHandle, AuditSink, CairnResult, CloudTokenCache,
    CredentialProvider, DataSourceDriver, DefaultSafetyPolicy, EnvironmentTag,
    MemoryCredentialProvider, NdjsonPageHandle, PreExecutionPolicy, Redactor, SecretString,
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

/// Thread-safe application state wired through open-core DI trait hooks.
pub struct AppState {
    pub connections: RwLock<HashMap<Uuid, ActiveConnection>>,
    pub result_sessions: RwLock<HashMap<Uuid, Arc<ArrowPageHandle>>>,
    pub ndjson_sessions: RwLock<HashMap<Uuid, Arc<NdjsonPageHandle>>>,
    pub session_owners: RwLock<HashMap<Uuid, Uuid>>,
    pub active_cancels: RwLock<HashMap<Uuid, CancellationToken>>,
    pub cancel_owners: RwLock<HashMap<Uuid, Uuid>>,
    pub tracked_operations: RwLock<HashMap<Uuid, TrackedOperation>>,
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
            session_owners: RwLock::new(HashMap::new()),
            active_cancels: RwLock::new(HashMap::new()),
            cancel_owners: RwLock::new(HashMap::new()),
            tracked_operations: RwLock::new(HashMap::new()),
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

    pub async fn register_arrow_session(
        &self,
        connection_id: Uuid,
        handle: ArrowPageHandle,
    ) -> Uuid {
        let session_id = handle.session_id;
        {
            let mut sessions = self.result_sessions.write().await;
            sessions.insert(session_id, Arc::new(handle));
        }
        {
            let mut owners = self.session_owners.write().await;
            owners.insert(session_id, connection_id);
        }
        session_id
    }

    pub async fn register_ndjson_session(
        &self,
        connection_id: Uuid,
        handle: NdjsonPageHandle,
    ) -> Uuid {
        let session_id = handle.session_id;
        {
            let mut sessions = self.ndjson_sessions.write().await;
            sessions.insert(session_id, Arc::new(handle));
        }
        {
            let mut owners = self.session_owners.write().await;
            owners.insert(session_id, connection_id);
        }
        session_id
    }

    pub async fn remove_arrow_session(&self, session_id: Uuid) {
        {
            let mut sessions = self.result_sessions.write().await;
            sessions.remove(&session_id);
        }
        {
            let mut owners = self.session_owners.write().await;
            owners.remove(&session_id);
        }
    }

    pub async fn remove_ndjson_session(&self, session_id: Uuid) {
        {
            let mut sessions = self.ndjson_sessions.write().await;
            sessions.remove(&session_id);
        }
        {
            let mut owners = self.session_owners.write().await;
            owners.remove(&session_id);
        }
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
            {
                let mut arrow = self.result_sessions.write().await;
                for sid in &owned_sessions {
                    arrow.remove(sid);
                }
            }
            {
                let mut ndjson = self.ndjson_sessions.write().await;
                for sid in &owned_sessions {
                    ndjson.remove(sid);
                }
            }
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
