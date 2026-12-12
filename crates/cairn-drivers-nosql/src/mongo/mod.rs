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

use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bson::{doc, Bson, Document};
use cairn_core::{
    default_spill_dir, CairnError, CairnResult, CollectionMeta, DataSourceDriver, DocumentDriver,
    DocumentExecutionOutcome, DocumentQuerySpec, EngineId, ExecutionContext, HealthStatus,
    NdjsonPageWriter, Paradigm, Redactor,
};
use futures_util::stream::{self, StreamExt, TryStreamExt};
use mongodb::options::{ClientOptions, FindOptions, ReadPreference, SelectionCriteria};
use mongodb::Client;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::ensure_rustls_ring_provider;

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Document];
const KILL_OP_MAX_RETRIES: usize = 5;
const KILL_OP_RETRY_INTERVAL: Duration = Duration::from_millis(50);
const COUNT_CONCURRENCY: usize = 8;

/// Default `maxTimeMS` applied when caller omits an explicit timeout.
pub const DEFAULT_MONGO_MAX_TIME_MS: u64 = 30_000;

/// Connection configuration for MongoDB.
///
/// Implements a custom redacted `Debug` so inline URI credentials are never exposed in logs.
#[derive(Clone)]
pub struct MongoConnectOptions {
    pub connection_uri: String,
    pub default_database: String,
    pub read_only: bool,
    pub prefer_secondary_read: bool,
    pub default_max_time_ms: Option<u64>,
    pub spill_dir: Option<PathBuf>,
}

impl fmt::Debug for MongoConnectOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MongoConnectOptions")
            .field("connection_uri", &Redactor::redact(&self.connection_uri))
            .field("default_database", &self.default_database)
            .field("read_only", &self.read_only)
            .field("prefer_secondary_read", &self.prefer_secondary_read)
            .field("default_max_time_ms", &self.default_max_time_ms)
            .field("spill_dir", &self.spill_dir)
            .finish()
    }
}

/// Build the deterministic operation comment tag used to correlate `currentOp` + `killOp`.
pub fn build_operation_comment(request_id: Uuid) -> String {
    format!("cairn_req:{request_id}")
}

/// Build the `admin` database `currentOp` command matching a tracked `request_id`.
pub fn build_current_op_command(request_id: Uuid) -> Document {
    doc! {
        "currentOp": 1,
        "active": true,
        "command.comment": build_operation_comment(request_id),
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

/// Pure-Rust async MongoDB driver (`mongodb >= 3.10.2`, `rustls-tls`).
pub struct MongoDriver {
    client: RwLock<Option<Client>>,
    default_database: String,
    read_only: bool,
    default_max_time_ms: u64,
    spill_dir: PathBuf,
    active_requests: Arc<Mutex<HashSet<Uuid>>>,
}

impl MongoDriver {
    pub async fn connect(opts: MongoConnectOptions) -> CairnResult<Self> {
        ensure_rustls_ring_provider();

        let mut client_opts = ClientOptions::parse(&opts.connection_uri)
            .await
            .map_err(map_mongo_error)?;
        client_opts.app_name = Some("cairn".to_string());

        if opts.read_only && opts.prefer_secondary_read {
            client_opts.selection_criteria = Some(SelectionCriteria::ReadPreference(
                ReadPreference::SecondaryPreferred { options: None },
            ));
        }

        let client = Client::with_options(client_opts).map_err(map_mongo_error)?;

        Ok(Self {
            client: RwLock::new(Some(client)),
            default_database: opts.default_database,
            read_only: opts.read_only,
            default_max_time_ms: opts
                .default_max_time_ms
                .unwrap_or(DEFAULT_MONGO_MAX_TIME_MS),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            active_requests: Arc::new(Mutex::new(HashSet::new())),
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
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
        let effective_max_ms = max_time_ms.unwrap_or(self.default_max_time_ms);
        let comment = build_operation_comment(ctx.request_id);

        let _guard = self.spawn_kill_op_watcher(&client, ctx);
        let coll = client.database(database).collection::<Document>(collection);

        let mut cursor = coll
            .aggregate(pipeline)
            .max_time(Duration::from_millis(effective_max_ms))
            .comment(Bson::String(comment))
            .await
            .map_err(map_mongo_error)?;

        let mut writer = NdjsonPageWriter::create(&self.spill_dir)?;
        while let Some(doc) = cursor.try_next().await.map_err(map_mongo_error)? {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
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
        let filter = parse_extended_json_document(filter_json)?;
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
        let filter = parse_extended_json_document(filter_json)?;
        let client = self.get_client()?;
        let coll = client.database(database).collection::<Document>(collection);
        let res = coll.delete_one(filter).await.map_err(map_mongo_error)?;
        Ok(res.deleted_count)
    }

    fn spawn_kill_op_watcher(&self, client: &Client, ctx: &ExecutionContext) -> KillOpGuard {
        let done = CancellationToken::new();
        let done_child = done.clone();
        let cancel_ctx = ctx.cancel.clone();
        let client_clone = client.clone();
        let req_id = ctx.request_id;
        let guard = KillOpGuard::new(req_id, done, Arc::clone(&self.active_requests));

        tokio::spawn(async move {
            tokio::select! {
                () = cancel_ctx.cancelled() => {
                    // Retry briefly in case cancellation arrived before the op registered in currentOp.
                    for _ in 0..KILL_OP_MAX_RETRIES {
                        match Self::issue_kill_op(&client_clone, req_id).await {
                            Ok(killed) if killed > 0 => break,
                            _ => {}
                        }
                        tokio::select! {
                            () = done_child.cancelled() => break,
                            () = tokio::time::sleep(KILL_OP_RETRY_INTERVAL) => {}
                        }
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
        let db = client.database(&self.default_database);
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
        if ctx.cancel.is_cancelled() {
            return Err(CairnError::Cancelled);
        }
        let client = self.get_client()?;
        let db = client.database(&self.default_database);
        let names = db.list_collection_names().await.map_err(map_mongo_error)?;
        let default_db = self.default_database.clone();
        let cancel = ctx.cancel.clone();

        let mut results: Vec<CollectionMeta> = stream::iter(names.into_iter().map(|name| {
            let db_ref = db.clone();
            let db_name = default_db.clone();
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
        let effective_max_ms = spec.max_time_ms.unwrap_or(self.default_max_time_ms);
        let comment = build_operation_comment(ctx.request_id);

        let mut opts = FindOptions::builder()
            .max_time(Duration::from_millis(effective_max_ms))
            .comment(Bson::String(comment))
            .build();
        opts.projection = projection;
        opts.sort = sort;
        opts.limit = spec.limit.and_then(|l| i64::try_from(l).ok());

        let started = Instant::now();
        let _guard = self.spawn_kill_op_watcher(&client, ctx);

        let coll = client
            .database(&spec.database)
            .collection::<Document>(&spec.collection);
        let mut cursor = coll
            .find(filter)
            .with_options(opts)
            .await
            .map_err(map_mongo_error)?;

        let mut writer = NdjsonPageWriter::create(&self.spill_dir)?;
        while let Some(doc) = cursor.try_next().await.map_err(map_mongo_error)? {
            if ctx.cancel.is_cancelled() {
                return Err(CairnError::Cancelled);
            }
            let line = document_to_extended_json(&doc)?;
            writer.push_json_line(&line)?;
        }

        let handle = writer.finish()?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(DocumentExecutionOutcome { handle, elapsed_ms })
    }

    async fn cancel_operation(&self, request_id: Uuid) -> CairnResult<()> {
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
}
