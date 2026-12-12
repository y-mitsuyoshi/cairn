//! Multi-paradigm database driver traits and shared metadata DTOs.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::context::{EnvironmentTag, ExecutionContext};
use crate::error::{CairnError, CairnResult};
use crate::pager::{ArrowPageHandle, NdjsonPageHandle};

/// Supported database engines across Relational, Document, and Key-Value paradigms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineId {
    Postgres,
    Mysql,
    MariaDb,
    TiDb,
    Sqlite,
    CloudSpanner,
    MongoDb,
    Redis,
    Valkey,
}

impl EngineId {
    pub fn default_dialect(self) -> Option<SqlDialect> {
        match self {
            Self::Postgres => Some(SqlDialect::Postgres),
            Self::Mysql | Self::MariaDb | Self::TiDb => Some(SqlDialect::Mysql),
            Self::Sqlite => Some(SqlDialect::Sqlite),
            Self::CloudSpanner => Some(SqlDialect::SpannerGoogleSql),
            Self::MongoDb | Self::Redis | Self::Valkey => None,
        }
    }
}

/// First-class data model paradigms supported by `cairn`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Paradigm {
    Relational,
    Document,
    KeyValue,
}

/// SQL dialect flags affecting lexical rules (comments, escapes, dollar quotes, identifier quotes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SqlDialect {
    #[default]
    Ansi,
    Postgres,
    Mysql,
    Sqlite,
    SpannerGoogleSql,
}

/// Non-secret connection profile metadata persisted in `cairn-store`.
///
/// Secrets (passwords, tokens, SSH passphrases/private keys) MUST NEVER be stored here;
/// they are resolved exclusively via `CredentialProvider`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionConfig {
    pub profile_id: Uuid,
    pub name: String,
    pub engine: EngineId,
    pub environment: EnvironmentTag,
    pub read_only: bool,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub database: Option<String>,
    pub username: Option<String>,
    pub file_path: Option<String>,
    pub tls_enabled: bool,
    pub ssh_enabled: bool,
    #[serde(default)]
    pub extra_options_json: Option<String>,
}

/// Result of a driver connectivity / health check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthStatus {
    pub ok: bool,
    pub latency_ms: u64,
    pub server_version: Option<String>,
    pub detail: Option<String>,
}

/// Relational column definition returned during schema introspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnMeta {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub is_primary_key: bool,
    pub default_expr: Option<String>,
}

/// Relational index metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexMeta {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
}

/// Relational foreign key constraint metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForeignKeyMeta {
    pub name: String,
    pub columns: Vec<String>,
    pub referenced_table: String,
    pub referenced_columns: Vec<String>,
}

/// Relational table or view metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableMeta {
    pub name: String,
    pub kind: String,
    pub columns: Vec<ColumnMeta>,
    pub indexes: Vec<IndexMeta>,
    #[serde(default)]
    pub foreign_keys: Vec<ForeignKeyMeta>,
}

/// Namespace (database / schema) containing tables and views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaNamespace {
    pub name: String,
    pub tables: Vec<TableMeta>,
}

/// Full relational schema snapshot returned by `RelationalDriver::introspect_schema`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationalSchema {
    pub namespaces: Vec<SchemaNamespace>,
}

/// Lightweight summary of a query result column returned in JSON metadata before Binary IPC paging.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnSummary {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
}

/// Lightweight query execution metadata returned to the frontend while row payloads stay on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryResultMeta {
    pub session_id: Option<Uuid>,
    pub columns: Vec<ColumnSummary>,
    pub total_rows: u64,
    pub rows_affected: Option<u64>,
    pub elapsed_ms: u64,
    pub is_result_set: bool,
}

/// Outcome of executing a relational SQL statement.
///
/// `ResultSet` holds `ArrowPageHandle` directly (including its cached `FileReader`) rather than
/// boxing it to preserve public field ergonomics across driver crates; each query produces at most
/// one `RelationalExecutionOutcome` per statement so stack footprint is negligible.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum RelationalExecutionOutcome {
    ResultSet {
        handle: ArrowPageHandle,
        columns: Vec<ColumnSummary>,
        elapsed_ms: u64,
    },
    Affected {
        rows_affected: u64,
        elapsed_ms: u64,
    },
}

/// Metadata describing a Document paradigm collection (e.g. MongoDB).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionMeta {
    pub database: String,
    pub name: String,
    pub estimated_document_count: Option<u64>,
}

/// Specification for a Document paradigm query (`find` or `aggregate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentQuerySpec {
    pub database: String,
    pub collection: String,
    pub filter_json: String,
    pub projection_json: Option<String>,
    pub sort_json: Option<String>,
    pub limit: Option<u64>,
    pub max_time_ms: Option<u64>,
}

/// Outcome of executing a Document paradigm query spilled to an NDJSON pager.
#[derive(Debug)]
pub struct DocumentExecutionOutcome {
    pub handle: NdjsonPageHandle,
    pub elapsed_ms: u64,
}

/// Redis / Valkey deployment topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KvTopology {
    Standalone,
    Cluster,
    Sentinel,
}

/// Key-Value entry data type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KvValueType {
    String,
    Hash,
    List,
    Set,
    ZSet,
    Stream,
    Unknown,
}

/// Summary of a single key returned by `SCAN`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KvKeySummary {
    pub key: String,
    pub value_type: Option<KvValueType>,
    pub ttl_seconds: Option<i64>,
}

/// Cursor-based page returned by `KeyValueDriver::scan_keys`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KvScanPage {
    pub next_cursor: u64,
    pub keys: Vec<KvKeySummary>,
}

/// Full value payload for a single inspected key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KvValueEntry {
    pub key: String,
    pub value_type: KvValueType,
    pub ttl_seconds: Option<i64>,
    pub payload_json: String,
}

/// Outcome of an interactive Key-Value command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KvCommandOutcome {
    pub reply_text: String,
    pub elapsed_ms: u64,
}

/// Common lifecycle trait implemented by every built-in and Sidecar database driver.
#[async_trait]
pub trait DataSourceDriver: Send + Sync {
    fn engine_id(&self) -> EngineId;
    fn supported_paradigms(&self) -> &'static [Paradigm];

    async fn ping(&self, ctx: &ExecutionContext) -> CairnResult<HealthStatus>;
    async fn disconnect(&self) -> CairnResult<()>;

    fn relational(&self) -> Option<&dyn RelationalDriver> {
        None
    }

    fn document(&self) -> Option<&dyn DocumentDriver> {
        None
    }

    fn key_value(&self) -> Option<&dyn KeyValueDriver> {
        None
    }
}

/// Paradigm 1: Relational SQL capability trait.
#[async_trait]
pub trait RelationalDriver: Send + Sync {
    fn dialect(&self) -> SqlDialect;

    async fn introspect_schema(&self, ctx: &ExecutionContext) -> CairnResult<RelationalSchema>;

    async fn execute_query(
        &self,
        ctx: &ExecutionContext,
        sql: &str,
    ) -> CairnResult<RelationalExecutionOutcome>;

    async fn cancel_query(&self, request_id: Uuid) -> CairnResult<()>;

    async fn get_table_ddl(
        &self,
        _ctx: &ExecutionContext,
        _namespace: Option<&str>,
        _table: &str,
    ) -> CairnResult<String> {
        Err(CairnError::unsupported(
            "table DDL introspection is not supported by this driver",
        ))
    }

    async fn set_read_only(&self, _read_only: bool) -> CairnResult<()> {
        Err(CairnError::unsupported(
            "runtime read-only toggle is not supported by this driver",
        ))
    }
}

/// Paradigm 2: Document capability trait (implemented by MongoDB in Milestone 3).
#[async_trait]
pub trait DocumentDriver: Send + Sync {
    async fn list_collections(&self, ctx: &ExecutionContext) -> CairnResult<Vec<CollectionMeta>>;

    async fn execute_find(
        &self,
        ctx: &ExecutionContext,
        spec: DocumentQuerySpec,
    ) -> CairnResult<DocumentExecutionOutcome>;

    async fn cancel_operation(&self, request_id: Uuid) -> CairnResult<()>;

    async fn list_databases(&self, _ctx: &ExecutionContext) -> CairnResult<Vec<String>> {
        Err(CairnError::unsupported(
            "database listing is not supported by this driver",
        ))
    }

    async fn execute_aggregate(
        &self,
        _ctx: &ExecutionContext,
        _database: &str,
        _collection: &str,
        _pipeline_json: &str,
        _max_time_ms: Option<u64>,
    ) -> CairnResult<DocumentExecutionOutcome> {
        Err(CairnError::unsupported(
            "aggregation pipeline execution is not supported by this driver",
        ))
    }

    async fn insert_document(
        &self,
        _ctx: &ExecutionContext,
        _database: &str,
        _collection: &str,
        _document_json: &str,
    ) -> CairnResult<String> {
        Err(CairnError::unsupported(
            "document insertion is not supported by this driver",
        ))
    }

    async fn replace_document(
        &self,
        _ctx: &ExecutionContext,
        _database: &str,
        _collection: &str,
        _filter_json: &str,
        _replacement_json: &str,
    ) -> CairnResult<u64> {
        Err(CairnError::unsupported(
            "document replacement is not supported by this driver",
        ))
    }

    async fn delete_document(
        &self,
        _ctx: &ExecutionContext,
        _database: &str,
        _collection: &str,
        _filter_json: &str,
    ) -> CairnResult<u64> {
        Err(CairnError::unsupported(
            "document deletion is not supported by this driver",
        ))
    }
}

/// Paradigm 3: Key-Value capability trait (implemented by Redis/Valkey in Milestone 3).
///
/// Structural safety invariant: this trait intentionally exposes ONLY cursor-based
/// `scan_keys` (`SCAN`) and defines NO API method for automatic `KEYS *` enumeration.
#[async_trait]
pub trait KeyValueDriver: Send + Sync {
    async fn topology_info(&self, ctx: &ExecutionContext) -> CairnResult<KvTopology>;

    async fn scan_keys(
        &self,
        ctx: &ExecutionContext,
        cursor: u64,
        pattern: Option<&str>,
        count: u32,
    ) -> CairnResult<KvScanPage>;

    async fn get_value(&self, ctx: &ExecutionContext, key: &str) -> CairnResult<KvValueEntry>;

    async fn execute_command(
        &self,
        ctx: &ExecutionContext,
        command: &[String],
    ) -> CairnResult<KvCommandOutcome>;

    async fn set_value(
        &self,
        _ctx: &ExecutionContext,
        _key: &str,
        _value_type: KvValueType,
        _value_json: &str,
        _ttl_seconds: Option<i64>,
    ) -> CairnResult<()> {
        Err(CairnError::unsupported(
            "structured key mutation is not supported by this driver",
        ))
    }

    async fn update_ttl(
        &self,
        _ctx: &ExecutionContext,
        _key: &str,
        _ttl_seconds: Option<i64>,
    ) -> CairnResult<bool> {
        Err(CairnError::unsupported(
            "key TTL update is not supported by this driver",
        ))
    }

    async fn delete_keys(&self, _ctx: &ExecutionContext, _keys: &[String]) -> CairnResult<u64> {
        Err(CairnError::unsupported(
            "key deletion is not supported by this driver",
        ))
    }
}
