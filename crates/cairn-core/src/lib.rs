//! Core engine abstractions for `cairn`.
//!
//! `cairn-core` has zero dependency on concrete database drivers or UI frameworks.
//! It defines:
//! - Multi-paradigm driver traits (`DataSourceDriver`, `RelationalDriver`, `DocumentDriver`, `KeyValueDriver`)
//! - Open-core DI hooks (`CredentialProvider`, `PreExecutionPolicy`, `AuditSink`)
//! - State-machine SQL lexer (`lex_sql`, `split_statements`)
//! - Secure temporary spill pagers (`ArrowPageHandle`, `NdjsonPageHandle`)
//! - Secret protection and redaction (`SecretString`, `Redactor`)

pub mod context;
pub mod driver;
pub mod error;
pub mod hooks;
pub mod lexer;
pub mod pager;
pub mod secret;

pub use context::{now_epoch_ms, EnvironmentTag, ExecutionContext};
pub use driver::{
    CollectionMeta, ColumnMeta, ColumnSummary, ConnectionConfig, DataSourceDriver, DocumentDriver,
    DocumentExecutionOutcome, DocumentQuerySpec, EngineId, HealthStatus, IndexMeta, KeyValueDriver,
    KvCommandOutcome, KvKeySummary, KvScanPage, KvTopology, KvValueEntry, KvValueType, Paradigm,
    QueryResultMeta, RelationalDriver, RelationalExecutionOutcome, RelationalSchema,
    SchemaNamespace, SqlDialect, TableMeta,
};
pub use error::{CairnError, CairnResult};
pub use hooks::{
    AuditOutcome, AuditSink, CredentialKind, CredentialProvider, DefaultSafetyPolicy,
    DocumentOpKind, ExecutionIntent, MemoryCredentialProvider, NoopAuditSink, PolicyDecision,
    PreExecutionPolicy, RedactedAuditEvent,
};
pub use lexer::{split_statements, SqlStatement, SqlToken, SqlTokenKind, StatementKind};
pub use pager::{
    default_spill_dir, sweep_orphan_spill_files, ArrowPageHandle, ArrowPageWriter,
    NdjsonPageHandle, NdjsonPageWriter,
};
pub use secret::{Redactor, SecretString};
