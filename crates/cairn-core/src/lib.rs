//! Core engine abstractions for `cairn`.
//!
//! `cairn-core` has zero dependency on concrete database drivers or UI frameworks.
//! It defines:
//! - Multi-paradigm driver traits (`DataSourceDriver`, `RelationalDriver`, `DocumentDriver`, `KeyValueDriver`)
//! - Open-core DI hooks (`CredentialProvider`, `PreExecutionPolicy`, `AuditSink`)
//! - State-machine SQL lexer, dialect quoting/escaping, and SQL formatter (`lex_sql`, `split_statements`, `format_sql`)
//! - Lexer-safe SQL parameter extraction and dialect-aware binding (`extract_query_params`, `bind_query_params`)
//! - Unified structured `EXPLAIN` query plan parsers (`explain`)
//! - Secure temporary spill pagers, O(1)-RAM column stats, and streaming export (`ArrowPageHandle`, `NdjsonPageHandle`, `ColumnStats`)
//! - Pure-Rust streaming CSV/JSON/NDJSON import parser (`import`)
//! - Secret protection and redaction (`SecretString`, `Redactor`)

pub mod context;
pub mod driver;
pub mod error;
pub mod explain;
pub mod hooks;
pub mod import;
pub mod lexer;
pub mod pager;
pub mod params;
pub mod secret;
pub mod stats;

pub use context::{now_epoch_ms, EnvironmentTag, ExecutionContext};
pub use driver::{
    CollectionMeta, ColumnMeta, ColumnSummary, ConnectionConfig, DataSourceDriver, DocumentDriver,
    DocumentExecutionOutcome, DocumentQuerySpec, EngineId, ForeignKeyMeta, HealthStatus, IndexMeta,
    KeyValueDriver, KvCommandOutcome, KvKeySummary, KvScanPage, KvTopology, KvValueEntry,
    KvValueType, Paradigm, QueryResultMeta, RelationalDriver, RelationalExecutionOutcome,
    RelationalSchema, SchemaNamespace, ServerMetricItem, ServerMetricsSnapshot, ServerProcessEntry,
    SqlDialect, TableMeta,
};
pub use error::{CairnError, CairnResult};
pub use explain::{
    parse_mysql_explain_json, parse_mysql_explain_tree, parse_postgres_explain_json,
    parse_spanner_explain_json, parse_sqlite_explain_rows, ExplainPlanNode, ExplainPlanResult,
    ExplainWarning, ExplainWarningSeverity,
};
pub use hooks::{
    all_credential_kinds, AuditOutcome, AuditSink, CredentialKind, CredentialProvider,
    DefaultSafetyPolicy, DocumentOpKind, ExecutionIntent, MemoryCredentialProvider, NoopAuditSink,
    PolicyDecision, PreExecutionPolicy, RedactedAuditEvent,
};
pub use import::{
    detect_csv_delimiter, detect_import_format, format_typed_sql_literal,
    parse_import_json_documents, parse_import_rows, preview_import_text, ImportColumnInfo,
    ImportFormat, ImportPreview, ImportRowBatch, MAX_IMPORT_BYTES,
};
pub use lexer::{
    format_sql, format_sql_literal, lex_sql, quote_sql_identifier, split_statements, SqlStatement,
    SqlToken, SqlTokenKind, StatementKind,
};
pub use pager::{
    default_spill_dir, ensure_spill_dir, parse_windows_whoami_sid, pid_spill_dir,
    sweep_orphan_spill_files, ArrowPageHandle, ArrowPageWriter, ExportFormat, ExportOptions,
    ExportSummary, NdjsonPageHandle, NdjsonPageWriter,
};
pub use params::{
    bind_query_params, extract_query_params, ParamBindValue, ParamStyle, QueryParamSpec,
};
pub use secret::{Redactor, SecretString};
pub use stats::{ColumnStats, TopValueBucket};
