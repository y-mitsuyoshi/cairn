//! MongoDB driver (`mongodb >= 3.10.2`, Pure Rust `rustls-tls`) implementing
//! `DataSourceDriver` and `DocumentDriver`.
//!
//! Safety & fidelity invariants:
//! - Preserves BSON types (`ObjectId`, `Decimal128`, `DateTime`, `Binary`, `Int64`)
//!   losslessly via Extended JSON spilled to `0600` `NdjsonPageHandle` files.
//! - Enforces `maxTimeMS` and server-side `killOp` (correlated via unique `comment` with
//!   string + integer `opid` support and bounded retries) instead of relying on unsafe
//!   Rust Future cancellation/dropping.
//! - Uses an RAII drop guard (`KillOpGuard`) so watcher tasks and `active_requests` entries
//!   are ALWAYS cleaned up on early error returns or drops.
//! - Blocks write operations and `$out` / `$merge` aggregation stages in Read-Only mode.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bson::{doc, Bson, Document};
use cairn_core::{
    default_spill_dir, now_epoch_ms, CairnError, CairnResult, CollectionMeta, DataSourceDriver,
    DocumentDriver, DocumentExecutionOutcome, DocumentQuerySpec, EngineId, ExecutionContext,
    HealthStatus, NdjsonPageWriter, Paradigm, Redactor, ServerMetricItem, ServerMetricsSnapshot,
    ServerProcessEntry,
};
use futures_util::stream::{self, StreamExt, TryStreamExt};
use mongodb::options::{
    ClientOptions, FindOptions, ReadPreference, SelectionCriteria, Tls, TlsOptions,
};
use mongodb::Client;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::ensure_rustls_ring_provider;

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Document];
const KILL_OP_MAX_RETRIES: usize = 5;
const KILL_OP_RETRY_INTERVAL: Duration = Duration::from_millis(50);
const COUNT_CONCURRENCY: usize = 4;
const INSERT_BATCH_CHUNK_SIZE: usize = 1_000;

/// Default `maxTimeMS` applied when caller omits an explicit timeout.
pub const DEFAULT_MONGO_MAX_TIME_MS: u64 = 30_000;

/// Default connect / server-selection timeout applied when caller omits `connect_timeout_ms`.
pub const DEFAULT_MONGO_CONNECT_TIMEOUT_MS: u64 = 15_000;

/// Connection configuration for MongoDB.
///
/// Implements a custom redacted `Debug` so inline URI credentials are never exposed in logs.
#[derive(Clone)]
pub struct MongoConnectOptions {
    pub connection_uri: String,
    pub default_database: String,
    pub read_only: bool,
    pub prefer_secondary_read: bool,
    pub tls_enabled: bool,
    pub default_max_time_ms: Option<u64>,
    pub connect_timeout_ms: Option<u64>,
    pub spill_dir: Option<PathBuf>,
}

impl fmt::Debug for MongoConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MongoConnectOptions")
            .field("connection_uri", &Redactor::redact(&self.connection_uri))
            .field("default_database", &self.default_database)
            .field("read_only", &self.read_only)
            .field("prefer_secondary_read", &self.prefer_secondary_read)
            .field("tls_enabled", &self.tls_enabled)
            .field("default_max_time_ms", &self.default_max_time_ms)
            .field("connect_timeout_ms", &self.connect_timeout_ms)
            .field("spill_dir", &self.spill_dir)
            .finish()
    }
}

/// Build validated `mongodb::options::ClientOptions` from `MongoConnectOptions`,
/// ensuring `tls_enabled` enforces Pure Rust `rustls` TLS without erasing URI TLS settings
/// and enforcing a bounded connect/server-selection timeout (default 15s).
pub async fn build_mongo_client_options(opts: &MongoConnectOptions) -> CairnResult<ClientOptions> {
    ensure_rustls_ring_provider();

    let connect_timeout = Duration::from_millis(
        opts.connect_timeout_ms
            .filter(|&ms| ms > 0)
            .unwrap_or(DEFAULT_MONGO_CONNECT_TIMEOUT_MS),
    );

    let mut client_opts =
        tokio::time::timeout(connect_timeout, ClientOptions::parse(&opts.connection_uri))
            .await
            .map_err(|_| {
                CairnError::timeout(format!(
                    "MongoDB connection setup timed out after {} ms",
                    connect_timeout.as_millis()
                ))
            })?
            .map_err(map_mongo_error)?;
    client_opts.app_name = Some("cairn".to_string());

    if client_opts.connect_timeout.is_none() || opts.connect_timeout_ms.is_some() {
        client_opts.connect_timeout = Some(connect_timeout);
    }
    if client_opts.server_selection_timeout.is_none() || opts.connect_timeout_ms.is_some() {
        client_opts.server_selection_timeout = Some(connect_timeout);
    }
    // Desktop-appropriate pool caps: prevent default 10-100 connections/node & unbounded idle sockets.
    if client_opts.max_pool_size.is_none() {
        client_opts.max_pool_size = Some(4);
    }
    if client_opts.min_pool_size.is_none() {
        client_opts.min_pool_size = Some(0);
    }
    if client_opts.max_idle_time.is_none() {
        client_opts.max_idle_time = Some(Duration::from_secs(60));
    }

    if opts.tls_enabled && !matches!(client_opts.tls, Some(Tls::Enabled(_))) {
        client_opts.tls = Some(Tls::Enabled(TlsOptions::builder().build()));
    }

    if opts.read_only && opts.prefer_secondary_read {
        client_opts.selection_criteria = Some(SelectionCriteria::ReadPreference(
            ReadPreference::SecondaryPreferred { options: None },
        ));
    }

    Ok(client_opts)
}

/// Parse a user-supplied MongoDB process/operation identifier into a BSON `opid`
/// (integer for standalone/replica-set, string for sharded `mongos`).
pub fn parse_mongo_kill_op_id(process_id: &str) -> CairnResult<Bson> {
    let trimmed = process_id.trim();
    if trimmed.is_empty() {
        return Err(CairnError::invalid_input(
            "MongoDB operation id cannot be empty",
        ));
    }
    if let Ok(id) = trimmed.parse::<i64>() {
        Ok(Bson::Int64(id))
    } else {
        Ok(Bson::String(trimmed.to_string()))
    }
}

/// Build the deterministic operation comment tag used to correlate `currentOp` + `killOp`.
pub fn build_operation_comment(request_id: Uuid) -> String {
    format!("cairn_req:{request_id}")
}

/// Resolve an effective non-zero `maxTimeMS` bound so `Some(0)` never disables server timeouts.
pub fn effective_mongo_max_time_ms(requested: Option<u64>, default_ms: u64) -> u64 {
    let fallback = if default_ms > 0 {
        default_ms
    } else {
        DEFAULT_MONGO_MAX_TIME_MS
    };
    requested.filter(|&ms| ms > 0).unwrap_or(fallback)
}

/// Build the `admin` database `currentOp` command matching a tracked `request_id` across both
/// initial commands (`command.comment`) and cursor `getMore` batches
/// (`cursor.originatingCommand.comment`).
pub fn build_current_op_command(request_id: Uuid) -> Document {
    let comment = build_operation_comment(request_id);
    doc! {
        "currentOp": 1,
        "active": true,
        "$or": [
            { "command.comment": comment.clone() },
            { "cursor.originatingCommand.comment": comment },
        ],
    }
}

/// Build the `admin` database `killOp` command for an integer server `opid`.
pub fn build_kill_op_command(op_id: i64) -> Document {
    build_kill_op_command_bson(Bson::Int64(op_id))
}

/// Build the `admin` database `killOp` command supporting both integer `opid` (standalone/RS)
/// and string `opid` (sharded `mongos`, e.g. `"shard01:12345"`).
pub fn build_kill_op_command_bson(op_id: Bson) -> Document {
    doc! {
        "killOp": 1,
        "op": op_id,
    }
}

/// Extract an integer or sharded string `opid` from a `currentOp` `inprog` entry.
pub fn extract_op_id(op_doc: &Document) -> Option<Bson> {
    match op_doc.get("opid") {
        Some(Bson::Int64(id)) => Some(Bson::Int64(*id)),
        Some(Bson::Int32(id)) => Some(Bson::Int64(i64::from(*id))),
        Some(Bson::String(s)) if !s.is_empty() => Some(Bson::String(s.clone())),
        _ => None,
    }
}

/// Serialize a BSON document to Canonical Extended JSON so `ObjectId`, `Decimal128`,
/// `Date`, `Binary`, and `Int64` never suffer JavaScript precision loss or type erasure.
pub fn document_to_extended_json(doc: &Document) -> CairnResult<String> {
    let ext = Bson::Document(doc.clone()).into_canonical_extjson();
    Ok(serde_json::to_string(&ext)?)
}

/// Parse an Extended JSON object string into a BSON `Document`.
pub fn parse_extended_json_document(input: &str) -> CairnResult<Document> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return Ok(Document::new());
    }
    let json_val: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|e| CairnError::invalid_input(format!("invalid JSON document: {e}")))?;
    let bson_val = Bson::try_from(json_val)
        .map_err(|e| CairnError::invalid_input(format!("invalid Extended JSON BSON: {e}")))?;
    match bson_val {
        Bson::Document(d) => Ok(d),
        _ => Err(CairnError::invalid_input(
            "MongoDB filter/projection/sort/document must be a JSON object",
        )),
    }
}

/// Parse a MongoDB filter JSON object for mutating operations (`replace_one` / `delete_one`),
/// rejecting empty `{}` filters so callers never accidentally mutate an arbitrary document.
pub fn parse_non_empty_mongo_filter(filter_json: &str) -> CairnResult<Document> {
    let filter = parse_extended_json_document(filter_json)?;
    if filter.is_empty() {
        return Err(CairnError::invalid_input(
            "MongoDB mutation filter cannot be empty `{}`; specify a filter such as `{\"_id\": ...}`",
        ));
    }
    Ok(filter)
}

/// Parse an Extended JSON array string into a MongoDB Aggregation Pipeline (`Vec<Document>`).
pub fn parse_extended_json_array(input: &str) -> CairnResult<Vec<Document>> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed == "[]" {
        return Ok(Vec::new());
    }
    let json_val: serde_json::Value = serde_json::from_str(trimmed).map_err(|e| {
        CairnError::invalid_input(format!("invalid aggregation pipeline JSON: {e}"))
    })?;
    let serde_json::Value::Array(items) = json_val else {
        return Err(CairnError::invalid_input(
            "MongoDB aggregation pipeline must be a JSON array of stage objects",
        ));
    };
    let mut stages = Vec::with_capacity(items.len());
    for (idx, item) in items.into_iter().enumerate() {
        let bson_val = Bson::try_from(item).map_err(|e| {
            CairnError::invalid_input(format!(
                "invalid Extended JSON at pipeline stage {idx}: {e}"
            ))
        })?;
        match bson_val {
            Bson::Document(d) => stages.push(d),
            _ => {
                return Err(CairnError::invalid_input(format!(
                    "aggregation pipeline stage {idx} must be a JSON object"
                )));
            }
        }
    }
    Ok(stages)
}

/// Detect whether an Aggregation Pipeline contains write stages (`$out` or `$merge`).
pub fn contains_write_aggregation_stage(pipeline: &[Document]) -> bool {
    pipeline
        .iter()
        .any(|stage| stage.contains_key("$out") || stage.contains_key("$merge"))
}

/// RAII drop guard ensuring `killOp` watcher tasks and `active_requests` entries are
/// deterministically cleaned up even on early `?` error returns or Future cancellation.
pub struct KillOpGuard {
    request_id: Uuid,
    done: CancellationToken,
    active_requests: Arc<Mutex<HashSet<Uuid>>>,
}

impl KillOpGuard {
    pub fn new(
        request_id: Uuid,
        done: CancellationToken,
        active_requests: Arc<Mutex<HashSet<Uuid>>>,
    ) -> Self {
        if let Ok(mut guard) = active_requests.lock() {
            guard.insert(request_id);
        }
        Self {
            request_id,
            done,
            active_requests,
        }
    }
}

impl Drop for KillOpGuard {
    fn drop(&mut self) {
        self.done.cancel();
        if let Ok(mut guard) = self.active_requests.lock() {
            guard.remove(&self.request_id);
        }
    }
}

struct MongoOpTokenGuard {
    request_id: Uuid,
    active_tokens: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

impl MongoOpTokenGuard {
    fn new(
        request_id: Uuid,
        cancel: CancellationToken,
        active_tokens: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
    ) -> Self {
        if let Ok(mut guard) = active_tokens.lock() {
            guard.insert(request_id, cancel);
        }
        Self {
            request_id,
            active_tokens,
        }
    }
}

impl Drop for MongoOpTokenGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active_tokens.lock() {
            guard.remove(&self.request_id);
        }
    }
}

/// Pure-Rust async MongoDB driver (`mongodb >= 3.10.2`, `rustls-tls`).
pub struct MongoDriver {
    client: RwLock<Option<Client>>,
    active_database: RwLock<String>,
    read_only: bool,
    default_max_time_ms: u64,
    spill_dir: PathBuf,
    active_requests: Arc<Mutex<HashSet<Uuid>>>,
    active_tokens: Arc<Mutex<HashMap<Uuid, CancellationToken>>>,
}

impl MongoDriver {
    pub async fn connect(opts: MongoConnectOptions) -> CairnResult<Self> {
        let client_opts = build_mongo_client_options(&opts).await?;
        let client = Client::with_options(client_opts).map_err(map_mongo_error)?;

        Ok(Self {
            client: RwLock::new(Some(client)),
            active_database: RwLock::new(opts.default_database),
            read_only: opts.read_only,
            default_max_time_ms: effective_mongo_max_time_ms(
                opts.default_max_time_ms,
                DEFAULT_MONGO_MAX_TIME_MS,
            ),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            active_requests: Arc::new(Mutex::new(HashSet::new())),
            active_tokens: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Return the currently selected database name.
    pub fn active_database(&self) -> CairnResult<String> {
        self.active_database
            .read()
            .map(|guard| guard.clone())
            .map_err(|_| CairnError::internal("mongodb active_database lock poisoned"))
    }

    /// Switch the active default database used by collection listing and diagnostics.
    pub fn switch_database_impl(&self, database: &str) -> CairnResult<()> {
        let trimmed = database.trim();
        if trimmed.is_empty() {
            return Err(CairnError::invalid_input(
                "MongoDB database name cannot be empty",
            ));
        }
        let mut guard = self
            .active_database
            .write()
            .map_err(|_| CairnError::internal("mongodb active_database lock poisoned"))?;
        *guard = trimmed.to_string();
        Ok(())
    }

    fn get_client(&self) -> CairnResult<Client> {
        let guard = self
            .client
            .read()
            .map_err(|_| CairnError::internal("mongodb client lock poisoned"))?;
        guard
            .clone()
            .ok_or_else(|| CairnError::network("MongoDB client has been disconnected"))
    }

    /// List all databases visible to the authenticated MongoDB user.
    pub async fn list_databases_impl(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let client = self.get_client()?;
        let mut names = client
            .list_database_names()
            .await
            .map_err(map_mongo_error)?;
        names.sort();
        Ok(names)
    }

    /// Execute an Aggregation Pipeline spilled to a `0600` NDJSON pager.
    /// Automatically blocks `$out` / `$merge` stages in Read-Only mode.
    pub async fn execute_aggregate(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        pipeline: Vec<Document>,
        max_time_ms: Option<u64>,
    ) -> CairnResult<DocumentExecutionOutcome> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if (self.read_only || ctx.read_only) && contains_write_aggregation_stage(&pipeline) {
            return Err(CairnError::read_only_violation(
                "Aggregation stages `$out` and `$merge` are blocked in read-only mode",
            ));
        }

        let client = self.get_client()?;
        let started = Instant::now();
        let effective_max_ms = effective_mongo_max_time_ms(max_time_ms, self.default_max_time_ms);
        let comment = build_operation_comment(ctx.request_id);

        let op_cancel = ctx.cancel.child_token();
        let _token_guard = MongoOpTokenGuard::new(
            ctx.request_id,
            op_cancel.clone(),
            Arc::clone(&self.active_tokens),
        );
        let _guard = self.spawn_kill_op_watcher(&client, ctx.request_id, op_cancel.clone());
        let coll = client.database(database).collection::<Document>(collection);

        let mut cursor = tokio::select! {
            biased;
            () = op_cancel.cancelled() => return Err(CairnError::Cancelled),
            res = coll
                .aggregate(pipeline)
                .max_time(Duration::from_millis(effective_max_ms))
                .comment(Bson::String(comment)) => res.map_err(map_mongo_error)?,
        };

        let mut writer = NdjsonPageWriter::create(&self.spill_dir)?;
        loop {
            let next_doc = tokio::select! {
                biased;
                () = op_cancel.cancelled() => return Err(CairnError::Cancelled),
                res = cursor.try_next() => res.map_err(map_mongo_error)?,
            };
            let Some(doc) = next_doc else {
                break;
            };
            let line = document_to_extended_json(&doc)?;
            writer.push_json_line(&line)?;
        }

        let handle = writer.finish()?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(DocumentExecutionOutcome { handle, elapsed_ms })
    }

    /// Parse a JSON aggregation pipeline string and execute it with Read-Only `$out`/`$merge` enforcement.
    pub async fn execute_aggregate_json(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        pipeline_json: &str,
        max_time_ms: Option<u64>,
    ) -> CairnResult<DocumentExecutionOutcome> {
        let pipeline = parse_extended_json_array(pipeline_json)?;
        self.execute_aggregate(ctx, database, collection, pipeline, max_time_ms)
            .await
    }

    /// Insert a single Extended JSON document into `database.collection`.
    pub async fn insert_document_impl(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        document_json: &str,
    ) -> CairnResult<String> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "MongoDB insert_document is blocked in read-only mode",
            ));
        }
        let doc = parse_extended_json_document(document_json)?;
        let client = self.get_client()?;
        let coll = client.database(database).collection::<Document>(collection);
        let res = coll.insert_one(doc).await.map_err(map_mongo_error)?;
        let ext = res.inserted_id.into_canonical_extjson();
        Ok(serde_json::to_string(&ext)?)
    }

    /// Insert a batch of Extended JSON documents into `database.collection` in 1,000-doc chunks.
    pub async fn insert_documents_batch_impl(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        documents_json: &[String],
    ) -> CairnResult<u64> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "MongoDB insert_documents_batch is blocked in read-only mode",
            ));
        }
        if documents_json.is_empty() {
            return Ok(0);
        }

        // Parse and validate every document upfront before mutating the collection.
        let mut parsed_docs = Vec::with_capacity(documents_json.len());
        for (idx, raw) in documents_json.iter().enumerate() {
            let doc = parse_extended_json_document(raw).map_err(|e| {
                CairnError::invalid_input(format!("invalid document at index {idx}: {e}"))
            })?;
            parsed_docs.push(doc);
        }

        let client = self.get_client()?;
        let coll = client.database(database).collection::<Document>(collection);
        let mut total_inserted = 0u64;

        for chunk in parsed_docs.chunks(INSERT_BATCH_CHUNK_SIZE) {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let res = coll
                .insert_many(chunk.iter().cloned())
                .await
                .map_err(map_mongo_error)?;
            total_inserted = total_inserted.saturating_add(res.inserted_ids.len() as u64);
        }
        Ok(total_inserted)
    }

    /// List collections in a specific database (or the active database when `database` is `None`).
    pub async fn list_collections_in_database_impl(
        &self,
        ctx: &ExecutionContext,
        database: Option<&str>,
    ) -> CairnResult<Vec<CollectionMeta>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let target_db = match database.map(str::trim).filter(|s| !s.is_empty()) {
            Some(db_name) => db_name.to_string(),
            None => self.active_database()?,
        };
        let client = self.get_client()?;
        let db = client.database(&target_db);
        let names = db.list_collection_names().await.map_err(map_mongo_error)?;
        let cancel = ctx.cancel.clone();

        let mut results: Vec<CollectionMeta> = stream::iter(names.into_iter().map(|name| {
            let db_ref = db.clone();
            let db_name = target_db.clone();
            let cancel_ref = cancel.clone();
            async move {
                let est = if cancel_ref.is_cancelled() {
                    None
                } else {
                    db_ref
                        .collection::<Document>(&name)
                        .estimated_document_count()
                        .await
                        .ok()
                };
                CollectionMeta {
                    database: db_name,
                    name,
                    estimated_document_count: est,
                }
            }
        }))
        .buffer_unordered(COUNT_CONCURRENCY)
        .collect()
        .await;

        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        results.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(results)
    }

    /// List active MongoDB operations via `admin` `currentOp`.
    pub async fn list_processes_impl(
        &self,
        ctx: &ExecutionContext,
    ) -> CairnResult<Vec<ServerProcessEntry>> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let client = self.get_client()?;
        let resp = client
            .database("admin")
            .run_command(doc! { "currentOp": 1, "active": true })
            .await
            .map_err(map_mongo_error)?;

        let mut entries = Vec::new();
        if let Ok(inprog) = resp.get_array("inprog") {
            for item in inprog {
                let Some(op_doc) = item.as_document() else {
                    continue;
                };
                let id = match extract_op_id(op_doc) {
                    Some(Bson::Int64(n)) => n.to_string(),
                    Some(Bson::Int32(n)) => n.to_string(),
                    Some(Bson::String(s)) => s,
                    _ => continue,
                };
                let user = op_doc
                    .get_array("effectiveUsers")
                    .ok()
                    .and_then(|arr| arr.first())
                    .and_then(Bson::as_document)
                    .and_then(|u| u.get_str("user").ok())
                    .map(str::to_string);
                let host = op_doc
                    .get_str("client")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let database = op_doc
                    .get_str("ns")
                    .ok()
                    .and_then(|ns| ns.split('.').next())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let command = op_doc
                    .get_str("op")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let state = if op_doc.get_bool("waitingForLock").unwrap_or(false) {
                    Some("waiting_for_lock".to_string())
                } else {
                    op_doc
                        .get_str("desc")
                        .ok()
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                };
                let duration_ms = op_doc
                    .get("microsecs_running")
                    .and_then(|v| match v {
                        Bson::Int64(us) => u64::try_from(*us).ok().map(|u| u / 1_000),
                        Bson::Int32(us) => u64::try_from(*us).ok().map(|u| u / 1_000),
                        _ => None,
                    })
                    .or_else(|| {
                        op_doc.get("secs_running").and_then(|v| match v {
                            Bson::Int64(s) => u64::try_from(*s).ok().map(|u| u * 1_000),
                            Bson::Int32(s) => u64::try_from(*s).ok().map(|u| u * 1_000),
                            _ => None,
                        })
                    });
                let info = op_doc
                    .get_document("command")
                    .ok()
                    .and_then(|cmd_doc| document_to_extended_json(cmd_doc).ok())
                    .map(|raw| Redactor::redact(&raw));

                entries.push(ServerProcessEntry {
                    id,
                    user,
                    host,
                    database,
                    command,
                    state,
                    duration_ms,
                    info,
                });
            }
        }
        Ok(entries)
    }

    /// Terminate an active MongoDB operation by `opid` (integer or sharded string).
    pub async fn kill_process_impl(
        &self,
        ctx: &ExecutionContext,
        process_id: &str,
    ) -> CairnResult<bool> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "MongoDB killOp is blocked in read-only mode",
            ));
        }
        let op_id = parse_mongo_kill_op_id(process_id)?;
        let client = self.get_client()?;
        let resp = client
            .database("admin")
            .run_command(build_kill_op_command_bson(op_id))
            .await
            .map_err(map_mongo_error)?;
        let ok = match resp.get("ok") {
            Some(Bson::Double(f)) => *f >= 1.0,
            Some(Bson::Int32(i)) => *i >= 1,
            Some(Bson::Int64(i)) => *i >= 1,
            _ => true,
        };
        Ok(ok)
    }

    /// Collect live MongoDB `dbStats` (and optional `serverStatus`) diagnostics.
    pub async fn server_metrics_impl(
        &self,
        ctx: &ExecutionContext,
    ) -> CairnResult<ServerMetricsSnapshot> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let client = self.get_client()?;
        let active_db = self.active_database()?;
        let stats = client
            .database(&active_db)
            .run_command(doc! { "dbStats": 1 })
            .await
            .map_err(map_mongo_error)?;

        let bson_num = |doc: &Document, key: &str| -> Option<f64> {
            match doc.get(key)? {
                Bson::Int32(v) => Some(f64::from(*v)),
                Bson::Int64(v) => Some(*v as f64),
                Bson::Double(v) if v.is_finite() => Some(*v),
                _ => None,
            }
        };

        let mut metrics = Vec::new();
        if let Some(colls) = bson_num(&stats, "collections") {
            metrics.push(ServerMetricItem {
                key: "collections".to_string(),
                label: "Collections".to_string(),
                value: format!("{colls:.0}"),
                unit: None,
                category: "storage".to_string(),
            });
        }
        if let Some(objs) = bson_num(&stats, "objects") {
            metrics.push(ServerMetricItem {
                key: "objects".to_string(),
                label: "Documents".to_string(),
                value: format!("{objs:.0}"),
                unit: None,
                category: "storage".to_string(),
            });
        }
        if let Some(data_bytes) = bson_num(&stats, "dataSize") {
            metrics.push(ServerMetricItem {
                key: "data_size_mb".to_string(),
                label: "Data Size".to_string(),
                value: format!("{:.2}", data_bytes / (1024.0 * 1024.0)),
                unit: Some("MiB".to_string()),
                category: "storage".to_string(),
            });
        }
        if let Some(storage_bytes) = bson_num(&stats, "storageSize") {
            metrics.push(ServerMetricItem {
                key: "storage_size_mb".to_string(),
                label: "Storage Size".to_string(),
                value: format!("{:.2}", storage_bytes / (1024.0 * 1024.0)),
                unit: Some("MiB".to_string()),
                category: "storage".to_string(),
            });
        }
        if let Some(idx_bytes) = bson_num(&stats, "indexSize") {
            metrics.push(ServerMetricItem {
                key: "index_size_mb".to_string(),
                label: "Index Size".to_string(),
                value: format!("{:.2}", idx_bytes / (1024.0 * 1024.0)),
                unit: Some("MiB".to_string()),
                category: "storage".to_string(),
            });
        }

        if let Ok(srv) = client
            .database("admin")
            .run_command(doc! { "serverStatus": 1 })
            .await
        {
            if let Ok(conns) = srv.get_document("connections") {
                if let Some(cur) = bson_num(conns, "current") {
                    metrics.push(ServerMetricItem {
                        key: "connections_current".to_string(),
                        label: "Active Connections".to_string(),
                        value: format!("{cur:.0}"),
                        unit: None,
                        category: "connections".to_string(),
                    });
                }
                if let Some(avail) = bson_num(conns, "available") {
                    metrics.push(ServerMetricItem {
                        key: "connections_available".to_string(),
                        label: "Available Connections".to_string(),
                        value: format!("{avail:.0}"),
                        unit: None,
                        category: "connections".to_string(),
                    });
                }
            }
            if let Ok(mem) = srv.get_document("mem") {
                if let Some(res) = bson_num(mem, "resident") {
                    metrics.push(ServerMetricItem {
                        key: "mem_resident_mb".to_string(),
                        label: "Resident Memory".to_string(),
                        value: format!("{res:.0}"),
                        unit: Some("MiB".to_string()),
                        category: "memory".to_string(),
                    });
                }
            }
            if let Some(uptime) = bson_num(&srv, "uptime") {
                metrics.push(ServerMetricItem {
                    key: "uptime_seconds".to_string(),
                    label: "Uptime".to_string(),
                    value: format!("{uptime:.0}"),
                    unit: Some("s".to_string()),
                    category: "server".to_string(),
                });
            }
        }

        Ok(ServerMetricsSnapshot {
            engine: EngineId::MongoDb,
            summary: format!("MongoDB database `{active_db}`"),
            metrics,
            collected_at_ms: now_epoch_ms(),
        })
    }

    /// Replace a single document matching `filter_json` in `database.collection`.
    pub async fn replace_document_impl(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        filter_json: &str,
        replacement_json: &str,
    ) -> CairnResult<u64> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "MongoDB replace_document is blocked in read-only mode",
            ));
        }
        let filter = parse_non_empty_mongo_filter(filter_json)?;
        let replacement = parse_extended_json_document(replacement_json)?;
        let client = self.get_client()?;
        let coll = client.database(database).collection::<Document>(collection);
        let res = coll
            .replace_one(filter, replacement)
            .await
            .map_err(map_mongo_error)?;
        Ok(res.modified_count)
    }

    /// Delete a single document matching `filter_json` in `database.collection`.
    pub async fn delete_document_impl(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        filter_json: &str,
    ) -> CairnResult<u64> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        if self.read_only || ctx.read_only {
            return Err(CairnError::read_only_violation(
                "MongoDB delete_document is blocked in read-only mode",
            ));
        }
        let filter = parse_non_empty_mongo_filter(filter_json)?;
        let client = self.get_client()?;
        let coll = client.database(database).collection::<Document>(collection);
        let res = coll.delete_one(filter).await.map_err(map_mongo_error)?;
        Ok(res.deleted_count)
    }

    fn spawn_kill_op_watcher(
        &self,
        client: &Client,
        req_id: Uuid,
        cancel_ctx: CancellationToken,
    ) -> KillOpGuard {
        let done = CancellationToken::new();
        let done_child = done.clone();
        let client_clone = client.clone();
        let guard = KillOpGuard::new(req_id, done, Arc::clone(&self.active_requests));

        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = cancel_ctx.cancelled() => {
                    // Retry briefly in case cancellation arrived before the op registered in
                    // currentOp, even after the client cursor loop has already exited.
                    for _ in 0..KILL_OP_MAX_RETRIES {
                        match Self::issue_kill_op(&client_clone, req_id).await {
                            Ok(killed) if killed > 0 => break,
                            _ => {}
                        }
                        tokio::time::sleep(KILL_OP_RETRY_INTERVAL).await;
                    }
                }
                () = done_child.cancelled() => {}
            }
        });
        guard
    }

    /// Look up active operation by comment tag on `admin` and issue `killOp` safely on the server.
    /// Supports both integer `opid` (standalone/replica set) and string `opid` (sharded `mongos`).
    /// Returns the number of matching operations signaled.
    async fn issue_kill_op(client: &Client, request_id: Uuid) -> CairnResult<usize> {
        let admin = client.database("admin");
        let resp = admin
            .run_command(build_current_op_command(request_id))
            .await
            .map_err(map_mongo_error)?;

        let mut killed = 0usize;
        if let Ok(inprog) = resp.get_array("inprog") {
            for item in inprog {
                if let Some(op_doc) = item.as_document() {
                    if let Some(op_id) = extract_op_id(op_doc) {
                        if admin
                            .run_command(build_kill_op_command_bson(op_id))
                            .await
                            .is_ok()
                        {
                            killed += 1;
                        }
                    }
                }
            }
        }
        Ok(killed)
    }
}

pub fn map_mongo_error(err: mongodb::error::Error) -> CairnError {
    let msg = err.to_string();
    if msg.contains("MaxTimeMSExpired") || msg.contains("code 50") {
        return CairnError::timeout(msg);
    }
    if msg.contains("Interrupted") || msg.contains("code 11601") {
        return CairnError::Cancelled;
    }
    if msg.contains("AuthenticationFailed") || msg.contains("code 18") {
        return CairnError::auth_failed(msg);
    }
    CairnError::protocol(msg)
}

#[async_trait]
impl DataSourceDriver for MongoDriver {
    fn engine_id(&self) -> EngineId {
        EngineId::MongoDb
    }

    fn supported_paradigms(&self) -> &'static [Paradigm] {
        SUPPORTED_PARADIGMS
    }

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let client = self.get_client()?;
        let started = Instant::now();
        let active_db = self.active_database()?;
        let db = client.database(&active_db);
        let _ = db
            .run_command(doc! { "ping": 1 })
            .await
            .map_err(map_mongo_error)?;

        let version = client
            .database("admin")
            .run_command(doc! { "buildInfo": 1 })
            .await
            .ok()
            .and_then(|d| d.get_str("version").ok().map(|v| format!("MongoDB {v}")));

        Ok(HealthStatus {
            ok: true,
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            server_version: version,
            detail: Some(if self.read_only {
                "read-only".to_string()
            } else {
                "read-write".to_string()
            }),
        })
    }

    async fn disconnect(&self) -> CairnResult<()> {
        if let Ok(mut guard) = self.active_tokens.lock() {
            for (_, tok) in guard.drain() {
                tok.cancel();
            }
        }
        let active_ids: Vec<Uuid> = self
            .active_requests
            .lock()
            .map(|mut guard| guard.drain().collect())
            .unwrap_or_default();

        if let Ok(client) = self.get_client() {
            for req_id in active_ids {
                let _ = Self::issue_kill_op(&client, req_id).await;
            }
        }

        let taken_client = self
            .client
            .write()
            .map_err(|_| CairnError::internal("mongodb client lock poisoned"))?
            .take();

        if let Some(client) = taken_client {
            let _ = tokio::time::timeout(Duration::from_secs(5), client.shutdown()).await;
        }
        Ok(())
    }

    fn document(&self) -> Option<&dyn DocumentDriver> {
        Some(self)
    }
}

#[async_trait]
impl DocumentDriver for MongoDriver {
    async fn list_collections(&self, ctx: &ExecutionContext) -> CairnResult<Vec<CollectionMeta>> {
        self.list_collections_in_database_impl(ctx, None).await
    }

    async fn execute_find(
        &self,
        ctx: &ExecutionContext,
        spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome> {
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }

        let filter = parse_extended_json_document(&spec.filter_json)?;
        let projection = spec
            .projection_json
            .as_deref()
            .map(parse_extended_json_document)
            .transpose()?;
        let sort = spec
            .sort_json
            .as_deref()
            .map(parse_extended_json_document)
            .transpose()?;

        let client = self.get_client()?;
        let started = Instant::now();
        if spec.limit == Some(0) {
            let writer = NdjsonPageWriter::create(&self.spill_dir)?;
            let handle = writer.finish()?;
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            return Ok(DocumentExecutionOutcome { handle, elapsed_ms });
        }

        let effective_max_ms =
            effective_mongo_max_time_ms(spec.max_time_ms, self.default_max_time_ms);
        let comment = build_operation_comment(ctx.request_id);

        let mut opts = FindOptions::builder()
            .max_time(Duration::from_millis(effective_max_ms))
            .comment(Bson::String(comment))
            .build();
        opts.projection = projection;
        opts.sort = sort;
        opts.limit = spec.limit.and_then(|l| i64::try_from(l).ok());

        let op_cancel = ctx.cancel.child_token();
        let _token_guard = MongoOpTokenGuard::new(
            ctx.request_id,
            op_cancel.clone(),
            Arc::clone(&self.active_tokens),
        );
        let _guard = self.spawn_kill_op_watcher(&client, ctx.request_id, op_cancel.clone());

        let coll = client
            .database(&spec.database)
            .collection::<Document>(&spec.collection);
        let mut cursor = tokio::select! {
            biased;
            () = op_cancel.cancelled() => return Err(CairnError::Cancelled),
            res = coll.find(filter).with_options(opts) => res.map_err(map_mongo_error)?,
        };

        let mut writer = NdjsonPageWriter::create(&self.spill_dir)?;
        loop {
            let next_doc = tokio::select! {
                biased;
                () = op_cancel.cancelled() => return Err(CairnError::Cancelled),
                res = cursor.try_next() => res.map_err(map_mongo_error)?,
            };
            let Some(doc) = next_doc else {
                break;
            };
            let line = document_to_extended_json(&doc)?;
            writer.push_json_line(&line)?;
        }

        let handle = writer.finish()?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(DocumentExecutionOutcome { handle, elapsed_ms })
    }

    async fn cancel_operation(&self, request_id: Uuid) -> CairnResult<()> {
        // Cancel the client-side per-request token immediately so any active cursor loop exits
        // without waiting for server-side `killOp` round-trips.
        if let Ok(guard) = self.active_tokens.lock() {
            if let Some(tok) = guard.get(&request_id) {
                tok.cancel();
            }
        }
        let client = self.get_client()?;
        let _ = Self::issue_kill_op(&client, request_id).await?;
        Ok(())
    }

    async fn list_databases(&self, ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        self.list_databases_impl(ctx).await
    }

    async fn execute_aggregate(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        pipeline_json: &str,
        max_time_ms: Option<u64>,
    ) -> CairnResult<DocumentExecutionOutcome> {
        self.execute_aggregate_json(ctx, database, collection, pipeline_json, max_time_ms)
            .await
    }

    async fn insert_document(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        document_json: &str,
    ) -> CairnResult<String> {
        self.insert_document_impl(ctx, database, collection, document_json)
            .await
    }

    async fn replace_document(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        filter_json: &str,
        replacement_json: &str,
    ) -> CairnResult<u64> {
        self.replace_document_impl(ctx, database, collection, filter_json, replacement_json)
            .await
    }

    async fn delete_document(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        filter_json: &str,
    ) -> CairnResult<u64> {
        self.delete_document_impl(ctx, database, collection, filter_json)
            .await
    }

    async fn list_collections_in_database(
        &self,
        ctx: &ExecutionContext,
        database: Option<&str>,
    ) -> CairnResult<Vec<CollectionMeta>> {
        self.list_collections_in_database_impl(ctx, database).await
    }

    async fn switch_database(&self, database: &str) -> CairnResult<()> {
        self.switch_database_impl(database)
    }

    async fn insert_documents_batch(
        &self,
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        documents_json: &[String],
    ) -> CairnResult<u64> {
        self.insert_documents_batch_impl(ctx, database, collection, documents_json)
            .await
    }

    async fn list_processes(&self, ctx: &ExecutionContext) -> CairnResult<Vec<ServerProcessEntry>> {
        self.list_processes_impl(ctx).await
    }

    async fn kill_process(&self, ctx: &ExecutionContext, process_id: &str) -> CairnResult<bool> {
        self.kill_process_impl(ctx, process_id).await
    }

    async fn server_metrics(&self, ctx: &ExecutionContext) -> CairnResult<ServerMetricsSnapshot> {
        self.server_metrics_impl(ctx).await
    }
}
