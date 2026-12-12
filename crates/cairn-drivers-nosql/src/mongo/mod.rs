//! MongoDB driver (`mongodb >= 3.10.2`, Pure Rust `rustls-tls`) implementing
//! `DataSourceDriver` and `DocumentDriver`.
//!
//! Safety & fidelity invariants:
//! - Preserves BSON types (`ObjectId`, `Decimal128`, `DateTime`, `Binary`, `Int64`)
//!   losslessly via Extended JSON spilled to `0600` `NdjsonPageHandle` files.
//! - Enforces `maxTimeMS` and server-side `killOp` (correlated via unique `comment`)
//!   instead of relying on unsafe Rust Future cancellation/dropping.
//! - Blocks write operations and `$out` / `$merge` aggregation stages in Read-Only mode.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bson::{doc, Bson, Document};
use cairn_core::{
    default_spill_dir, CairnError, CairnResult, CollectionMeta, DataSourceDriver, DocumentDriver,
    DocumentExecutionOutcome, DocumentQuerySpec, EngineId, ExecutionContext, HealthStatus,
    NdjsonPageWriter, Paradigm,
};
use futures_util::TryStreamExt;
use mongodb::options::{ClientOptions, FindOptions, ReadPreference, SelectionCriteria};
use mongodb::Client;
use uuid::Uuid;

const SUPPORTED_PARADIGMS: &[Paradigm] = &[Paradigm::Document];

/// Default `maxTimeMS` applied when caller omits an explicit timeout.
pub const DEFAULT_MONGO_MAX_TIME_MS: u64 = 30_000;

/// Connection configuration for MongoDB.
#[derive(Debug, Clone)]
pub struct MongoConnectOptions {
    pub connection_uri: String,
    pub default_database: String,
    pub read_only: bool,
    pub prefer_secondary_read: bool,
    pub default_max_time_ms: Option<u64>,
    pub spill_dir: Option<PathBuf>,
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

/// Build the `admin` database `killOp` command for a discovered server `opid`.
pub fn build_kill_op_command(op_id: i64) -> Document {
    doc! {
        "killOp": 1,
        "op": op_id,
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
            "MongoDB filter/projection/sort must be a JSON object",
        )),
    }
}

/// Detect whether an Aggregation Pipeline contains write stages (`$out` or `$merge`).
pub fn contains_write_aggregation_stage(pipeline: &[Document]) -> bool {
    pipeline
        .iter()
        .any(|stage| stage.contains_key("$out") || stage.contains_key("$merge"))
}

/// Pure-Rust async MongoDB driver (`mongodb >= 3.10.2`, `rustls-tls`).
pub struct MongoDriver {
    client: Client,
    default_database: String,
    read_only: bool,
    default_max_time_ms: u64,
    spill_dir: PathBuf,
    active_requests: Arc<Mutex<Vec<Uuid>>>,
}

impl MongoDriver {
    pub async fn connect(opts: MongoConnectOptions) -> CairnResult<Self> {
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
            client,
            default_database: opts.default_database,
            read_only: opts.read_only,
            default_max_time_ms: opts
                .default_max_time_ms
                .unwrap_or(DEFAULT_MONGO_MAX_TIME_MS),
            spill_dir: opts.spill_dir.unwrap_or_else(default_spill_dir),
            active_requests: Arc::new(Mutex::new(Vec::new())),
        })
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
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

        let started = Instant::now();
        let effective_max_ms = max_time_ms.unwrap_or(self.default_max_time_ms);
        let comment = build_operation_comment(ctx.request_id);

        let watcher_done = self.spawn_kill_op_watcher(ctx);
        let coll = self
            .client
            .database(database)
            .collection::<Document>(collection);

        let mut cursor = coll
            .aggregate(pipeline)
            .max_time(Duration::from_millis(effective_max_ms))
            .comment(Bson::String(comment))
            .await
            .map_err(map_mongo_error)?;

        let mut writer = NdjsonPageWriter::create(&self.spill_dir)?;
        while let Some(doc) = cursor.try_next().await.map_err(map_mongo_error)? {
            let line = document_to_extended_json(&doc)?;
            writer.push_json_line(&line)?;
        }

        watcher_done.cancel();
        let handle = writer.finish()?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(DocumentExecutionOutcome { handle, elapsed_ms })
    }

    fn spawn_kill_op_watcher(&self, ctx: &ExecutionContext) -> tokio_util::sync::CancellationToken {
        let done = tokio_util::sync::CancellationToken::new();
        let done_child = done.clone();
        let cancel_ctx = ctx.cancel.clone();
        let client = self.client.clone();
        let req_id = ctx.request_id;

        if let Ok(mut guard) = self.active_requests.lock() {
            guard.push(req_id);
        }

        tokio::spawn(async move {
            tokio::select! {
                () = cancel_ctx.cancelled() => {
                    let _ = Self::issue_kill_op(&client, req_id).await;
                }
                () = done_child.cancelled() => {}
            }
        });
        done
    }

    /// Look up active operation by comment tag on `admin` and issue `killOp` safely on the server.
    async fn issue_kill_op(client: &Client, request_id: Uuid) -> CairnResult<()> {
        let admin = client.database("admin");
        let resp = admin
            .run_command(build_current_op_command(request_id))
            .await
            .map_err(map_mongo_error)?;

        if let Ok(inprog) = resp.get_array("inprog") {
            for item in inprog {
                if let Some(op_doc) = item.as_document() {
                    let op_id = op_doc
                        .get_i64("opid")
                        .ok()
                        .or_else(|| op_doc.get_i32("opid").ok().map(i64::from));
                    if let Some(id) = op_id {
                        let _ = admin.run_command(build_kill_op_command(id)).await;
                    }
                }
            }
        }
        Ok(())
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
        let started = Instant::now();
        let db = self.client.database(&self.default_database);
        let _ = db
            .run_command(doc! { "ping": 1 })
            .await
            .map_err(map_mongo_error)?;

        let version = self
            .client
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
        let db = self.client.database(&self.default_database);
        let names = db.list_collection_names().await.map_err(map_mongo_error)?;
        let mut results = Vec::with_capacity(names.len());
        for name in names {
            let est = db
                .collection::<Document>(&name)
                .estimated_document_count()
                .await
                .ok();
            results.push(CollectionMeta {
                database: self.default_database.clone(),
                name,
                estimated_document_count: est,
            });
        }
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
        let watcher_done = self.spawn_kill_op_watcher(ctx);

        let coll = self
            .client
            .database(&spec.database)
            .collection::<Document>(&spec.collection);
        let mut cursor = coll
            .find(filter)
            .with_options(opts)
            .await
            .map_err(map_mongo_error)?;

        let mut writer = NdjsonPageWriter::create(&self.spill_dir)?;
        while let Some(doc) = cursor.try_next().await.map_err(map_mongo_error)? {
            let line = document_to_extended_json(&doc)?;
            writer.push_json_line(&line)?;
        }

        watcher_done.cancel();
        let handle = writer.finish()?;
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(DocumentExecutionOutcome { handle, elapsed_ms })
    }

    async fn cancel_operation(&self, request_id: Uuid) -> CairnResult<()> {
        Self::issue_kill_op(&self.client, request_id).await
    }
}
