//! Core engine abstractions for `cairn`.
//!
//! `cairn-core` has zero dependency on concrete database drivers or UI frameworks.
//! It defines:
//! - Multi-paradigm driver traits (`DataSourceDriver`, `RelationalDriver`, `DocumentDriver`, `KeyValueDriver`)
//! - Open-core DI hooks (`CredentialProvider`, `PreExecutionPolicy`, `AuditSink`)
//! - State-machine SQL lexer, dialect quoting/escaping, cursor statement extraction, and SQL formatter
//! - Pure read-only DDL preview generators and table schema diff engine (`ddl`)
//! - Lexer-safe SQL parameter extraction and dialect-aware binding (`extract_query_params`, `bind_query_params`)
//! - Unified structured `EXPLAIN` query plan parsers (`explain`)
//! - Secure temporary spill pagers, O(1)-RAM column stats, and streaming export (`ArrowPageHandle`, `NdjsonPageHandle`, `ColumnStats`)
//! - Pure-Rust streaming CSV/JSON/NDJSON import parser (`import`)
//! - Optional Pure-Rust HTTP/1.1 + `rustls` transport and AWS SigV4 helpers (`http-tls` feature)
//! - Secret protection and redaction (`SecretString`, `Redactor`)

pub mod ai;
pub mod cloud_auth;
pub mod cloud_explorer;
pub mod context;
pub mod ddl;
pub mod driver;
pub mod error;
pub mod explain;
pub mod hooks;
#[cfg(feature = "http-tls")]
pub mod http_client;
pub mod import;
pub mod lexer;
pub mod pager;
pub mod params;
pub mod schema_diff;
pub mod secret;
pub mod stats;
#[cfg(feature = "http-tls")]
pub mod tls;

#[cfg(feature = "http-tls")]
pub use ai::{
    build_ai_http_call, build_ai_http_call_with_amz_date, parse_ai_http_response, send_ai_chat,
    PreparedAiHttpCall,
};
pub use ai::{
    build_ai_system_prompt, extract_and_classify_queries, is_loopback_ai_endpoint,
    is_openai_reasoning_model, normalize_alternating_messages, normalize_gemini_model_id,
    redact_ai_error_text, AiChatMessage, AiChatRequest, AiChatResponse, AiCredentials,
    AiProviderId, AiQuerySafety, AiRequestConfig, AiSuggestedQuery, AiTaskKind, AiUsage,
    ANTHROPIC_API_VERSION, DEFAULT_AI_MAX_TOKENS, DEFAULT_AI_TIMEOUT_MS, MAX_AI_REQUEST_MAX_TOKENS,
    MAX_AI_RESPONSE_BYTES, MAX_AI_TIMEOUT_MS, MIN_AI_REQUEST_MAX_TOKENS, MIN_AI_TIMEOUT_MS,
};
#[cfg(feature = "http-tls")]
pub use cloud_auth::{
    assume_aws_sts_role, build_gcp_service_account_jwt, exchange_gcp_oauth_token,
    fetch_aws_sso_role_credentials, generate_aws_rds_iam_auth_token, poll_azure_device_code_token,
    refresh_azure_token, request_azure_client_credentials_token, sign_rs256_jwt,
    start_azure_device_code_flow,
};
pub use cloud_auth::{
    detect_gcp_adc, enforce_air_gap_policy, is_loopback_url, list_aws_profiles,
    load_aws_profile_credentials, load_aws_sso_cached_token, load_gcp_adc, parse_aws_ini,
    parse_gcp_adc_json, parse_rfc3339_epoch_secs, AwsCredentials, AwsProfileSummary,
    AwsSsoCachedToken, AzureDeviceCodeChallenge, AzureDeviceCodePollOutcome, AzureScope,
    AzureTokenResponse, CachedCloudToken, CloudAuthConfig, CloudAuthMode, CloudProvider,
    CloudTokenCache, GcpAdcCredentials, GcpAdcDetection, GcpAdcKind, NetworkPolicy,
    AWS_RDS_IAM_TOKEN_EXPIRES_SECS, DEFAULT_AZURE_AUTHORITY_URL, DEFAULT_GCP_TOKEN_URI,
    DEFAULT_TOKEN_REFRESH_MARGIN_SECS, GCP_CLOUD_PLATFORM_SCOPE, GCP_CLOUD_SQL_LOGIN_SCOPE,
};
#[cfg(feature = "http-tls")]
pub use cloud_explorer::{
    discover_aws_resources, discover_azure_resources, discover_gcp_resources,
    parse_aws_athena_workgroups_json, parse_aws_dynamodb_tables_json, parse_aws_rds_instances_xml,
    parse_aws_redshift_clusters_xml,
};
pub use cloud_explorer::{
    AwsExplorerEndpoints, AzureExplorerEndpoints, CloudConnectionPreset, CloudDiscoveredResource,
    CloudDiscoveryReport, GcpExplorerEndpoints,
};
pub use context::{now_epoch_ms, EnvironmentTag, ExecutionContext};
pub use ddl::{
    build_ddl_sql, build_schema_migration_sql, diff_table_schemas, AddColumnSpec, ColumnDefSpec,
    ColumnDiffItem, CreateDatabaseSpec, CreateIndexSpec, CreateTableSpec, DdlAction,
    DiffChangeKind, DropColumnSpec, DropIndexSpec, DropTableSpec, ForeignKeyDiffItem,
    IndexDiffItem, SchemaDiffResult, TruncateTableSpec,
};
pub use driver::{
    CollectionMeta, ColumnMeta, ColumnSummary, ConnectionConfig, DataSourceDriver, DocumentDriver,
    DocumentExecutionOutcome, DocumentQuerySpec, EngineId, ForeignKeyMeta, HealthStatus, IndexMeta,
    KeyValueDriver, KvCommandOutcome, KvKeySummary, KvScanPage, KvTopology, KvValueEntry,
    KvValueType, Paradigm, ProgressiveExecutionOutcome, QueryResultMeta, RelationalDriver,
    RelationalExecutionOutcome, RelationalSchema, SchemaNamespace, ServerMetricItem,
    ServerMetricsSnapshot, ServerProcessEntry, SqlDialect, TableInfoSummary, TableMeta,
};
pub use error::{CairnError, CairnResult};
pub use explain::{
    explain_sql_template, parse_clickhouse_explain_json, parse_duckdb_explain_json,
    parse_mysql_explain_json, parse_mysql_explain_tree, parse_postgres_explain_json,
    parse_snowflake_explain_json, parse_spanner_explain_json, parse_sqlite_explain_rows,
    parse_text_explain_plan, ExplainPlanNode, ExplainPlanResult, ExplainWarning,
    ExplainWarningSeverity,
};
pub use hooks::{
    all_credential_kinds, AuditOutcome, AuditSink, CredentialKind, CredentialProvider,
    DefaultSafetyPolicy, DocumentOpKind, ExecutionIntent, MemoryCredentialProvider, NoopAuditSink,
    PolicyDecision, PreExecutionPolicy, RedactedAuditEvent,
};
#[cfg(feature = "http-tls")]
pub use http_client::{
    encode_basic_auth, format_amz_date_from_unix_secs, format_amz_date_now, hmac_sha256,
    percent_encode_path_segment, percent_encode_query_component, sha256_hex, sign_aws_sigv4,
    AwsSigV4Params, HttpClient, HttpClientConfig, HttpRequest, HttpResponse, HttpScheme,
    StreamingHttpResponse, DEFAULT_HTTP_CONNECT_TIMEOUT, DEFAULT_HTTP_IO_TIMEOUT,
    DEFAULT_MAX_HTTP_RESPONSE_BYTES, MAX_HTTP_HEADER_BYTES,
};
pub use import::{
    detect_csv_delimiter, detect_import_format, format_typed_sql_literal,
    parse_import_json_documents, parse_import_rows, preview_import_text, ImportColumnInfo,
    ImportFormat, ImportPreview, ImportRowBatch, MAX_IMPORT_BYTES,
};
pub use lexer::{
    format_sql, format_sql_literal, lex_sql, quote_sql_identifier, split_statements,
    statement_at_cursor, SqlStatement, SqlToken, SqlTokenKind, StatementKind,
};
#[cfg(unix)]
pub use pager::current_unix_uid;
pub use pager::{
    default_spill_dir, ensure_spill_dir, is_safe_windows_principal, is_symlink_or_reparse_point,
    needs_csv_formula_guard, parse_windows_whoami_sid, pid_spill_dir, sweep_orphan_spill_files,
    validate_windows_system_root, ArrowPageHandle, ArrowPageWriter, ExportFormat, ExportOptions,
    ExportSummary, NdjsonPageHandle, NdjsonPageWriter, ProgressiveArrowHandle,
    ProgressiveSessionStatus,
};
pub use params::{
    bind_query_params, extract_query_params, ParamBindValue, ParamStyle, QueryParamSpec,
};
pub use schema_diff::{
    collect_snapshot_namespaces, diff_schemas, SchemaDiffItem, SchemaDiffObjectKind,
    SchemaDiffOptions, SchemaDiffReport, SchemaDiffSummary, SchemaSnapshot,
};
pub use secret::{Redactor, SecretString};
pub use stats::{ColumnStats, TopValueBucket};
#[cfg(feature = "http-tls")]
pub use tls::{
    build_rustls_config, default_rustls_config, ensure_rustls_ring_provider, parse_server_name,
    TlsConfig,
};
