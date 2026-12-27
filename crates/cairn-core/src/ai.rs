//! Pure-Rust BYOK (Bring Your Own Key) multi-provider AI engine for `cairn`.
//!
//! Supports:
//! - **Anthropic Claude** (`POST /v1/messages`)
//! - **OpenAI** (`POST /v1/chat/completions`)
//! - **Google Gemini** (`POST /v1beta/models/<model>:generateContent` with `x-goog-api-key` header)
//! - **Amazon Bedrock** (Converse API `POST /model/<model>/converse` signed with AWS SigV4)
//! - **OpenAI-Compatible** endpoints (HTTPS remote or HTTP loopback e.g. Ollama / LM Studio)
//!
//! Pure data types, system prompt builder, markdown code-block extractor + lexer-backed query
//! safety classifier, error redactor, and Air-Gap loopback guard are always compiled.
//! Async HTTP/TLS wire execution is gated behind `#[cfg(feature = "http-tls")]`.

use std::collections::HashSet;
use std::fmt;
use std::net::IpAddr;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::driver::{EngineId, Paradigm, SqlDialect};
use crate::error::{CairnError, CairnResult};
use crate::lexer::{split_statements, StatementKind};
use crate::secret::{Redactor, SecretString, REDACTED_MARKER};

#[cfg(feature = "http-tls")]
use std::borrow::Cow;
#[cfg(feature = "http-tls")]
use tokio_util::sync::CancellationToken;

#[cfg(feature = "http-tls")]
use crate::http_client::{
    format_amz_date_now, percent_encode_path_segment, sign_aws_sigv4, AwsSigV4Params, HttpClient,
    HttpClientConfig, HttpRequest, HttpResponse, HttpScheme,
};

/// Default request timeout for AI provider calls (45 seconds).
pub const DEFAULT_AI_TIMEOUT_MS: u64 = 45_000;

/// Minimum allowed AI request timeout (5 seconds).
pub const MIN_AI_TIMEOUT_MS: u64 = 5_000;

/// Maximum allowed AI request timeout (120 seconds).
pub const MAX_AI_TIMEOUT_MS: u64 = 120_000;

/// Hard response body cap for AI provider responses (512 KiB).
pub const MAX_AI_RESPONSE_BYTES: usize = 512 * 1024;

/// Default output token budget when `AiRequestConfig::max_tokens` is 0.
pub const DEFAULT_AI_MAX_TOKENS: u32 = 2048;

/// Minimum output token budget permitted per API request (allows tiny connection probes).
pub const MIN_AI_REQUEST_MAX_TOKENS: u32 = 1;

/// Maximum output token budget permitted per API request.
pub const MAX_AI_REQUEST_MAX_TOKENS: u32 = 8192;

/// Anthropic Messages API version header value.
pub const ANTHROPIC_API_VERSION: &str = "2023-06-01";

#[cfg(feature = "http-tls")]
const MAX_AI_MODEL_CHARS: usize = 128;
#[cfg(feature = "http-tls")]
const MAX_AI_AWS_REGION_BYTES: usize = 32;
const MAX_SUGGESTED_QUERIES: usize = 16;
#[cfg(feature = "http-tls")]
const MAX_ERROR_BODY_SNIPPET_CHARS: usize = 512;

/// Supported BYOK AI provider identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AiProviderId {
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
    #[serde(rename = "gemini")]
    Gemini,
    #[serde(rename = "bedrock")]
    Bedrock,
    #[serde(rename = "openai_compatible")]
    OpenAiCompatible,
}

impl AiProviderId {
    /// Complete ordered list of supported BYOK AI providers.
    pub const ALL: &'static [Self] = &[
        Self::Anthropic,
        Self::OpenAi,
        Self::Gemini,
        Self::Bedrock,
        Self::OpenAiCompatible,
    ];

    /// Stable snake_case identifier matching `cairn-store` settings and frontend IPC.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::Gemini => "gemini",
            Self::Bedrock => "bedrock",
            Self::OpenAiCompatible => "openai_compatible",
        }
    }

    /// Human-readable provider display name.
    pub fn display_label(self) -> &'static str {
        match self {
            Self::Anthropic => "Anthropic Claude",
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Google Gemini",
            Self::Bedrock => "Amazon Bedrock",
            Self::OpenAiCompatible => "OpenAI-Compatible",
        }
    }

    /// Parse a provider identifier (case-insensitive).
    pub fn parse_str(raw: &str) -> CairnResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "anthropic" => Ok(Self::Anthropic),
            "openai" => Ok(Self::OpenAi),
            "gemini" => Ok(Self::Gemini),
            "bedrock" => Ok(Self::Bedrock),
            "openai_compatible" => Ok(Self::OpenAiCompatible),
            other => Err(CairnError::invalid_input(format!(
                "unsupported AI provider `{other}`; expected one of: anthropic, openai, gemini, bedrock, openai_compatible"
            ))),
        }
    }

    /// Default model identifier used when the user leaves the model field blank.
    pub fn default_model(self) -> &'static str {
        match self {
            Self::Anthropic => "claude-sonnet-4-20250514",
            Self::OpenAi => "gpt-4.1-mini",
            Self::Gemini => "gemini-2.5-flash",
            Self::Bedrock => "us.anthropic.claude-sonnet-4-20250514-v1:0",
            Self::OpenAiCompatible => "llama3.2",
        }
    }

    /// Recommended current model presets for this provider.
    pub fn preset_models(self) -> &'static [&'static str] {
        match self {
            Self::Anthropic => &[
                "claude-sonnet-4-20250514",
                "claude-3-7-sonnet-latest",
                "claude-3-5-haiku-latest",
            ],
            Self::OpenAi => &["gpt-4.1-mini", "gpt-4.1", "o4-mini"],
            Self::Gemini => &["gemini-2.5-flash", "gemini-2.5-pro", "gemini-2.0-flash"],
            Self::Bedrock => &[
                "us.anthropic.claude-sonnet-4-20250514-v1:0",
                "anthropic.claude-3-5-sonnet-20241022-v2:0",
                "amazon.nova-pro-v1:0",
                "amazon.nova-lite-v1:0",
            ],
            Self::OpenAiCompatible => &["llama3.2", "qwen2.5-coder", "deepseek-coder-v2"],
        }
    }

    /// Returns `true` when this provider authenticates with AWS SigV4 credentials.
    pub fn requires_aws_credentials(self) -> bool {
        matches!(self, Self::Bedrock)
    }

    /// Returns `true` when this provider primarily uses a custom user-supplied base URL.
    pub fn supports_custom_base_url(self) -> bool {
        matches!(self, Self::OpenAiCompatible)
    }
}

impl fmt::Display for AiProviderId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AiProviderId {
    type Err = CairnError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_str(s)
    }
}

/// High-level task mode guiding system prompt framing and UI workflows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiTaskKind {
    Chat,
    GenerateQuery,
    FixError,
    ExplainQuery,
    OptimizePlan,
    InspectSchema,
    InlineEdit,
    IndexAdvisor,
    MigrationReview,
}

impl AiTaskKind {
    /// Stable snake_case task identifier matching serde and IPC contracts.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::GenerateQuery => "generate_query",
            Self::FixError => "fix_error",
            Self::ExplainQuery => "explain_query",
            Self::OptimizePlan => "optimize_plan",
            Self::InspectSchema => "inspect_schema",
            Self::InlineEdit => "inline_edit",
            Self::IndexAdvisor => "index_advisor",
            Self::MigrationReview => "migration_review",
        }
    }
}

/// Single conversation turn exchanged with an AI provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiChatMessage {
    /// Must be `"user"` or `"assistant"`.
    pub role: String,
    pub content: String,
}

impl AiChatMessage {
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into(),
        }
    }
}

/// Server-side safety classification assigned to extracted executable query blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiQuerySafety {
    Read,
    Write,
    Ddl,
    Destructive,
    Unknown,
}

impl AiQuerySafety {
    /// Returns `true` strictly for verified read-only queries (`AiQuerySafety::Read`).
    pub fn is_safe_read(self) -> bool {
        self == Self::Read
    }

    fn severity_rank(self) -> u8 {
        match self {
            Self::Read => 0,
            Self::Unknown => 1,
            Self::Write => 2,
            Self::Ddl => 3,
            Self::Destructive => 4,
        }
    }

    fn max_risk(self, other: Self) -> Self {
        if other.severity_rank() > self.severity_rank() {
            other
        } else {
            self
        }
    }
}

/// Executable query block extracted from an AI reply and classified server-side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSuggestedQuery {
    pub language: String,
    pub query: String,
    pub safety: AiQuerySafety,
    pub can_auto_run_read_only: bool,
    pub summary: Option<String>,
}

/// Token accounting reported by the AI provider (when available).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

/// Ephemeral BYOK credentials resolved from OS Keychain (`CredentialProvider`).
///
/// Intentionally does NOT implement `serde::Serialize` or `serde::Deserialize`, and
/// redacts every secret field in `fmt::Debug`.
#[derive(Clone, Default)]
pub struct AiCredentials {
    pub api_key: Option<SecretString>,
    pub aws_access_key_id: Option<String>,
    pub aws_secret_access_key: Option<SecretString>,
    pub aws_session_token: Option<SecretString>,
}

impl fmt::Debug for AiCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiCredentials")
            .field("api_key", &self.api_key.as_ref().map(|_| REDACTED_MARKER))
            .field(
                "aws_access_key_id",
                &self.aws_access_key_id.as_ref().map(|_| REDACTED_MARKER),
            )
            .field(
                "aws_secret_access_key",
                &self.aws_secret_access_key.as_ref().map(|_| REDACTED_MARKER),
            )
            .field(
                "aws_session_token",
                &self.aws_session_token.as_ref().map(|_| REDACTED_MARKER),
            )
            .finish()
    }
}

/// Non-secret execution parameters for an AI chat request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiRequestConfig {
    pub provider: AiProviderId,
    pub model: String,
    pub base_url: Option<String>,
    pub aws_region: String,
    pub max_tokens: u32,
    pub timeout_ms: u64,
}

impl AiRequestConfig {
    /// Return the resolved model identifier (falling back to `provider.default_model()`).
    pub fn effective_model(&self) -> &str {
        let trimmed = self.model.trim();
        if trimmed.is_empty() {
            self.provider.default_model()
        } else {
            trimmed
        }
    }

    /// Return the clamped output token budget (`1..=8192`, with `0` mapping to `2048`).
    pub fn effective_max_tokens(&self) -> u32 {
        if self.max_tokens == 0 {
            DEFAULT_AI_MAX_TOKENS
        } else {
            self.max_tokens
                .clamp(MIN_AI_REQUEST_MAX_TOKENS, MAX_AI_REQUEST_MAX_TOKENS)
        }
    }

    /// Return the clamped request timeout (`5s..=120s`, with `0` mapping to `45s`).
    pub fn effective_timeout(&self) -> Duration {
        let ms = if self.timeout_ms == 0 {
            DEFAULT_AI_TIMEOUT_MS
        } else {
            self.timeout_ms.clamp(MIN_AI_TIMEOUT_MS, MAX_AI_TIMEOUT_MS)
        };
        Duration::from_millis(ms)
    }
}

/// Outgoing prompt payload sent to an AI provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiChatRequest {
    pub system_prompt: String,
    pub messages: Vec<AiChatMessage>,
}

/// Normalized AI response with server-classified executable query suggestions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiChatResponse {
    pub reply: String,
    pub suggested_queries: Vec<AiSuggestedQuery>,
    pub provider: AiProviderId,
    pub model: String,
    pub usage: Option<AiUsage>,
}

/// Build a concise, dialect-aware, schema-only system prompt for the BYOK AI assistant.
pub fn build_ai_system_prompt(
    engine: Option<EngineId>,
    dialect: Option<SqlDialect>,
    task: AiTaskKind,
    locale: &str,
    schema_summary: Option<&str>,
) -> String {
    let effective_dialect = dialect.or_else(|| engine.and_then(EngineId::default_dialect));
    let paradigm = engine.map(EngineId::paradigm);

    let engine_label = engine
        .map(engine_display_name)
        .unwrap_or("Generic Database");
    let dialect_label = effective_dialect.map(dialect_display_name);
    let preferred_fence = preferred_code_fence_lang(engine, effective_dialect);

    let task_guidance = match task {
        AiTaskKind::Chat => {
            "Answer the user's database engineering question concisely and include runnable query blocks when helpful."
        }
        AiTaskKind::GenerateQuery => {
            "Generate an accurate, runnable query matching the user's request. Prefer safe read-only queries unless the user explicitly asks for data modification or DDL."
        }
        AiTaskKind::FixError => {
            "Diagnose the root cause of the reported query error and provide a corrected runnable query in a fenced code block."
        }
        AiTaskKind::ExplainQuery => {
            "Explain step-by-step what the provided query does, including joins, filters, aggregations, ordering, and notable edge cases."
        }
        AiTaskKind::OptimizePlan => {
            "Analyze the query and execution plan summary, pinpoint concrete performance bottlenecks (full scans, missing indexes, expensive sorts/joins), and suggest actionable query rewrites or index definitions."
        }
        AiTaskKind::InspectSchema => {
            "Summarize the schema structure, key table relationships, potential indexing or modeling gaps, and helpful read-only diagnostic queries."
        }
        AiTaskKind::InlineEdit => {
            "Edit or rewrite the provided SQL query or selected snippet according to the user's natural-language instruction. Return a single clean SQL replacement in the primary fenced code block followed by a brief summary of what changed."
        }
        AiTaskKind::IndexAdvisor => {
            "Analyze the provided schema metadata, SQL query, and optional EXPLAIN plan (schema-only, zero table rows). Recommend targeted, safe CREATE INDEX statements (preferring online/non-blocking syntax where supported by the dialect) and/or read-only query rewrites, noting selectivity and write-overhead trade-offs."
        }
        AiTaskKind::MigrationReview => {
            "Review the provided Schema Diff migration DDL (schema-only, zero table rows) for production safety. Flag table-locking hazards, data-loss or truncation risks, zero-downtime expand-and-contract alternatives, and concrete rollback DDL suggestions."
        }
    };

    let language_instruction = match locale.trim().to_ascii_lowercase().as_str() {
        "ja" => "Respond in concise, natural Japanese.",
        "zh-cn" | "zh" => "Respond in concise, natural Simplified Chinese.",
        "es" => "Respond in concise, natural Spanish.",
        _ => "Respond in concise, natural English.",
    };

    let mut prompt = String::with_capacity(1024);
    prompt.push_str("You are a database assistant embedded in cairn.\n");
    prompt.push_str(&format!("Active engine: {engine_label}"));
    if let Some(dl) = dialect_label {
        prompt.push_str(&format!(" (SQL dialect: {dl})"));
    }
    prompt.push('\n');
    prompt.push_str(&format!("Task: {task_guidance}\n"));
    prompt.push_str(&format!("Language: {language_instruction}\n"));
    prompt.push_str("Rules:\n");
    prompt.push_str(&format!(
        "- Emit executable queries inside fenced markdown code blocks using ```{preferred_fence} (or ```sql, ```cql, ```json, ```redis, ```memcached as appropriate).\n"
    ));
    prompt.push_str(
        "- Only schema metadata is shared (zero table row values). Never invent or assume tables, collections, or columns that are not shown in the schema metadata.\n",
    );
    prompt.push_str(
        "- Prefer safe read-only queries unless the user explicitly asks to mutate data or alter schema.\n",
    );
    match task {
        AiTaskKind::InlineEdit => {
            prompt.push_str(
                "- For inline edits, emit the clean replacement SQL in the first fenced code block and follow it with a brief change summary. Never invent columns or tables absent from the schema.\n",
            );
        }
        AiTaskKind::IndexAdvisor => {
            prompt.push_str(
                "- Base index and rewrite recommendations strictly on schema DDL and optional EXPLAIN plans (zero table rows). Emit each recommended CREATE INDEX DDL or query rewrite in its own fenced code block; DDL suggestions are never auto-executed.\n",
            );
        }
        AiTaskKind::MigrationReview => {
            prompt.push_str(
                "- Structure your review around: (1) table-locking hazards, (2) data-loss or constraint risks, (3) zero-downtime alternatives, and (4) rollback DDL in fenced code blocks. Migration and rollback DDL are never auto-executed.\n",
            );
        }
        _ => {}
    }
    if matches!(paradigm, Some(Paradigm::KeyValue)) {
        prompt.push_str(
            "- For Redis/Valkey, NEVER suggest `KEYS *`; always use cursor-based `SCAN`.\n",
        );
    }

    if let Some(schema) = schema_summary.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str("\n## Schema Metadata (schema only, 0 rows sent)\n");
        prompt.push_str(schema);
        if !schema.ends_with('\n') {
            prompt.push('\n');
        }
    }

    prompt
}

fn engine_display_name(engine: EngineId) -> &'static str {
    match engine {
        EngineId::Postgres => "PostgreSQL",
        EngineId::Mysql => "MySQL",
        EngineId::MariaDb => "MariaDB",
        EngineId::TiDb => "TiDB",
        EngineId::Sqlite => "SQLite",
        EngineId::CloudSpanner => "Google Cloud Spanner",
        EngineId::MongoDb => "MongoDB",
        EngineId::Redis => "Redis",
        EngineId::Valkey => "Valkey",
        EngineId::CockroachDb => "CockroachDB",
        EngineId::Redshift => "Amazon Redshift",
        EngineId::ClickHouse => "ClickHouse",
        EngineId::BigQuery => "Google BigQuery",
        EngineId::Libsql => "LibSQL / Turso",
        EngineId::Cassandra => "Apache Cassandra (CQL)",
        EngineId::SqlServer => "Microsoft SQL Server (T-SQL)",
        EngineId::Elasticsearch => "Elasticsearch / OpenSearch",
        EngineId::DynamoDb => "Amazon DynamoDB",
        EngineId::CouchDb => "Apache CouchDB",
        EngineId::Memcached => "Memcached",
        EngineId::DuckDb => "DuckDB",
        EngineId::Snowflake => "Snowflake",
        EngineId::Athena => "Amazon Athena",
        EngineId::Oracle => "Oracle Database",
        EngineId::CosmosDb => "Azure Cosmos DB",
        EngineId::Firestore => "Google Cloud Firestore",
    }
}

fn dialect_display_name(dialect: SqlDialect) -> &'static str {
    match dialect {
        SqlDialect::Ansi => "ANSI SQL",
        SqlDialect::Postgres => "PostgreSQL",
        SqlDialect::Mysql => "MySQL",
        SqlDialect::Sqlite => "SQLite",
        SqlDialect::SpannerGoogleSql => "Cloud Spanner GoogleSQL",
        SqlDialect::ClickHouse => "ClickHouse SQL",
        SqlDialect::BigQuery => "BigQuery GoogleSQL",
        SqlDialect::Cql => "Cassandra CQL",
        SqlDialect::TSql => "SQL Server T-SQL",
        SqlDialect::DuckDb => "DuckDB SQL",
        SqlDialect::Snowflake => "Snowflake SQL",
        SqlDialect::Athena => "Amazon Athena (Trino SQL)",
        SqlDialect::Oracle => "Oracle SQL",
    }
}

fn preferred_code_fence_lang(
    engine: Option<EngineId>,
    dialect: Option<SqlDialect>,
) -> &'static str {
    if matches!(dialect, Some(SqlDialect::Cql)) || matches!(engine, Some(EngineId::Cassandra)) {
        return "cql";
    }
    match engine.map(EngineId::paradigm) {
        Some(Paradigm::Document) => "json",
        Some(Paradigm::KeyValue) => {
            if matches!(engine, Some(EngineId::Memcached)) {
                "memcached"
            } else {
                "redis"
            }
        }
        Some(Paradigm::Relational) | None => "sql",
    }
}

/// Returns `true` strictly when the resolved AI endpoint targets a local loopback host
/// (`localhost`, `127.0.0.0/8`, or `[::1]`) via `AiProviderId::OpenAiCompatible`.
///
/// All 4 cloud providers (`Anthropic`, `OpenAi`, `Gemini`, `Bedrock`) are ALWAYS treated
/// as external (`false`) so Air-Gapped offline mode fails closed without exception.
pub fn is_loopback_ai_endpoint(provider: AiProviderId, base_url: Option<&str>) -> bool {
    if provider != AiProviderId::OpenAiCompatible {
        return false;
    }
    let Some(raw) = base_url else {
        return false;
    };
    if raw.chars().any(char::is_control) {
        return false;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    if rest.contains('?') || rest.contains('#') {
        return false;
    }
    let authority = match rest.find('/') {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    if authority.is_empty() || authority.contains('@') {
        return false;
    }

    let Some(host) = extract_authority_host_only(authority) else {
        return false;
    };
    is_loopback_host_str(host)
}

fn extract_authority_host_only(authority: &str) -> Option<&str> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open.find(']')?;
        let host = &after_open[..close];
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        let rem = &after_open[close + 1..];
        if !rem.is_empty() {
            let port_str = rem.strip_prefix(':')?;
            let port = port_str.parse::<u16>().ok()?;
            if port == 0 {
                return None;
            }
        }
        return Some(host);
    }

    let host = match authority.rsplit_once(':') {
        Some((h, port_str)) if !h.contains(':') => {
            let port = port_str.parse::<u16>().ok()?;
            if port == 0 {
                return None;
            }
            h
        }
        _ => authority,
    };

    if host.is_empty() || host.contains(':') {
        return None;
    }
    Some(host)
}

fn is_loopback_host_str(host: &str) -> bool {
    let stripped = host
        .trim()
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host.trim());
    if stripped.eq_ignore_ascii_case("localhost") {
        return true;
    }
    stripped.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Extract fenced executable query blocks (`sql`, `cql`, `json`, `mongodb`, `redis`, `memcached`)
/// from an AI reply and classify each block's safety server-side using `cairn-core`'s SQL lexer
/// and NoSQL/KV safety rules.
pub fn extract_and_classify_queries(
    reply: &str,
    engine: Option<EngineId>,
    dialect: Option<SqlDialect>,
) -> Vec<AiSuggestedQuery> {
    let mut results = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    let mut in_fence = false;
    let mut fence_char = '`';
    let mut fence_len = 0usize;
    let mut raw_lang = String::new();
    let mut current_block = String::new();
    let mut current_summary: Option<String> = None;
    let mut last_non_empty_prose: Option<String> = None;

    for line in reply.lines() {
        let trimmed_start = line.trim_start_matches(' ');
        let leading_spaces = line.len().saturating_sub(trimmed_start.len());

        if !in_fence {
            if leading_spaces <= 3 {
                if let Some((ch, count, rest)) = parse_opening_fence(trimmed_start) {
                    in_fence = true;
                    fence_char = ch;
                    fence_len = count;
                    raw_lang = rest
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    current_block.clear();
                    current_summary = last_non_empty_prose
                        .as_deref()
                        .and_then(clean_block_summary);
                    continue;
                }
            }
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                last_non_empty_prose = Some(trimmed.to_string());
            }
        } else if leading_spaces <= 3 && is_closing_fence(trimmed_start, fence_char, fence_len) {
            in_fence = false;
            maybe_push_classified_block(
                &raw_lang,
                &current_block,
                current_summary.take(),
                engine,
                dialect,
                &mut seen,
                &mut results,
            );
            current_block.clear();
            raw_lang.clear();
            last_non_empty_prose = None;
            if results.len() >= MAX_SUGGESTED_QUERIES {
                break;
            }
        } else {
            if !current_block.is_empty() {
                current_block.push('\n');
            }
            current_block.push_str(line);
        }
    }

    // Handle an unclosed trailing code fence safely as well.
    if in_fence && results.len() < MAX_SUGGESTED_QUERIES {
        maybe_push_classified_block(
            &raw_lang,
            &current_block,
            current_summary.take(),
            engine,
            dialect,
            &mut seen,
            &mut results,
        );
    }

    results
}

/// Enforce task-level auto-run safety invariants on server-classified query suggestions.
///
/// Guarantees:
/// - Non-read queries (`Write`, `Ddl`, `Destructive`, `Unknown`) can NEVER be auto-run.
/// - `AiTaskKind::MigrationReview` outputs are ALWAYS non-auto-runnable so migration and
///   rollback DDL must be explicitly reviewed and executed by the operator.
pub fn enforce_task_query_safety(task: AiTaskKind, queries: &mut [AiSuggestedQuery]) {
    for q in queries.iter_mut() {
        if !q.safety.is_safe_read() || matches!(task, AiTaskKind::MigrationReview) {
            q.can_auto_run_read_only = false;
        }
    }
}

fn parse_opening_fence(trimmed_start: &str) -> Option<(char, usize, &str)> {
    let first = trimmed_start.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed_start.chars().take_while(|&c| c == first).count();
    if count < 3 {
        return None;
    }
    let rest = &trimmed_start[count..];
    // Backtick info strings per CommonMark cannot contain backticks.
    if first == '`' && rest.contains('`') {
        return None;
    }
    Some((first, count, rest))
}

fn is_closing_fence(trimmed_start: &str, fence_char: char, min_len: usize) -> bool {
    let count = trimmed_start
        .chars()
        .take_while(|&c| c == fence_char)
        .count();
    count >= min_len && trimmed_start[count..].trim().is_empty()
}

fn clean_block_summary(raw: &str) -> Option<String> {
    let cleaned = raw
        .trim()
        .trim_start_matches(['#', '-', '*', '>'])
        .trim()
        .trim_end_matches(':')
        .trim();
    if cleaned.is_empty() || cleaned.len() > 120 {
        return None;
    }
    Some(cleaned.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecognizedBlockKind {
    Sql(Option<SqlDialect>),
    Cql,
    Json,
    MongoDb,
    Redis,
    Memcached,
}

fn recognize_fence_language(raw_lang: &str) -> Option<(&'static str, RecognizedBlockKind)> {
    match raw_lang {
        "sql" => Some(("sql", RecognizedBlockKind::Sql(None))),
        "postgres" | "postgresql" | "pgsql" | "psql" => {
            Some(("sql", RecognizedBlockKind::Sql(Some(SqlDialect::Postgres))))
        }
        "mysql" | "mariadb" | "tidb" => {
            Some(("sql", RecognizedBlockKind::Sql(Some(SqlDialect::Mysql))))
        }
        "sqlite" | "sqlite3" | "libsql" => {
            Some(("sql", RecognizedBlockKind::Sql(Some(SqlDialect::Sqlite))))
        }
        "tsql" | "mssql" | "sqlserver" => {
            Some(("sql", RecognizedBlockKind::Sql(Some(SqlDialect::TSql))))
        }
        "clickhouse" => Some((
            "sql",
            RecognizedBlockKind::Sql(Some(SqlDialect::ClickHouse)),
        )),
        "bigquery" => Some(("sql", RecognizedBlockKind::Sql(Some(SqlDialect::BigQuery)))),
        "googlesql" | "spanner" => Some((
            "sql",
            RecognizedBlockKind::Sql(Some(SqlDialect::SpannerGoogleSql)),
        )),
        "duckdb" => Some(("sql", RecognizedBlockKind::Sql(Some(SqlDialect::DuckDb)))),
        "snowflake" => Some(("sql", RecognizedBlockKind::Sql(Some(SqlDialect::Snowflake)))),
        "athena" | "trino" | "presto" => {
            Some(("sql", RecognizedBlockKind::Sql(Some(SqlDialect::Athena))))
        }
        "oracle" | "plsql" => Some(("sql", RecognizedBlockKind::Sql(Some(SqlDialect::Oracle)))),
        "cql" | "cassandra" => Some(("cql", RecognizedBlockKind::Cql)),
        "json" => Some(("json", RecognizedBlockKind::Json)),
        "mongodb" | "mongo" | "mql" => Some(("mongodb", RecognizedBlockKind::MongoDb)),
        "redis" | "valkey" => Some(("redis", RecognizedBlockKind::Redis)),
        "memcached" => Some(("memcached", RecognizedBlockKind::Memcached)),
        _ => None,
    }
}

fn maybe_push_classified_block(
    raw_lang: &str,
    raw_body: &str,
    summary: Option<String>,
    engine: Option<EngineId>,
    dialect: Option<SqlDialect>,
    seen: &mut HashSet<(String, String)>,
    out: &mut Vec<AiSuggestedQuery>,
) {
    let query = raw_body.trim();
    if query.is_empty() {
        return;
    }
    let Some((canonical_lang, block_kind)) = recognize_fence_language(raw_lang) else {
        return;
    };
    let dedupe_key = (canonical_lang.to_string(), query.to_string());
    if !seen.insert(dedupe_key) {
        return;
    }

    let (safety, can_auto_run_read_only) = match block_kind {
        RecognizedBlockKind::Sql(fence_dialect) => {
            let eff_dialect = dialect
                .or_else(|| engine.and_then(EngineId::default_dialect))
                .or(fence_dialect)
                .unwrap_or(SqlDialect::Ansi);
            classify_sql_block(query, eff_dialect)
        }
        RecognizedBlockKind::Cql => classify_sql_block(query, SqlDialect::Cql),
        RecognizedBlockKind::Json | RecognizedBlockKind::MongoDb => classify_document_block(query),
        RecognizedBlockKind::Redis => classify_redis_block(query),
        RecognizedBlockKind::Memcached => classify_memcached_block(query),
    };

    out.push(AiSuggestedQuery {
        language: canonical_lang.to_string(),
        query: query.to_string(),
        safety,
        can_auto_run_read_only,
        summary,
    });
}

fn classify_sql_block(sql: &str, dialect: SqlDialect) -> (AiQuerySafety, bool) {
    let statements = split_statements(sql, dialect);
    if statements.is_empty() {
        return (AiQuerySafety::Unknown, false);
    }

    let mut overall = AiQuerySafety::Read;
    let mut all_strictly_read = true;

    for stmt in &statements {
        let kw = stmt.first_keyword.as_deref().unwrap_or("");
        let stmt_safety = if stmt.is_destructive_ddl
            || (matches!(kw, "DELETE" | "UPDATE") && !stmt.has_where_clause)
            || kw == "SHUTDOWN"
        {
            AiQuerySafety::Destructive
        } else {
            match stmt.kind {
                StatementKind::Read => AiQuerySafety::Read,
                StatementKind::Write => AiQuerySafety::Write,
                StatementKind::Ddl => AiQuerySafety::Ddl,
                StatementKind::Transaction | StatementKind::Unknown => AiQuerySafety::Unknown,
            }
        };

        if stmt.kind != StatementKind::Read
            || stmt.is_destructive_ddl
            || stmt_safety != AiQuerySafety::Read
        {
            all_strictly_read = false;
        }
        overall = overall.max_risk(stmt_safety);
    }

    let can_auto_run = all_strictly_read && overall == AiQuerySafety::Read;
    (overall, can_auto_run)
}

fn classify_document_block(query: &str) -> (AiQuerySafety, bool) {
    let lower = query.to_ascii_lowercase();

    // Catch MongoDB shell / destructive method syntax if emitted inside a mongodb fence.
    if lower.contains(".drop(")
        || lower.contains("dropdatabase")
        || lower.contains("dropcollection")
    {
        return (AiQuerySafety::Destructive, false);
    }
    if lower.contains("deletemany(")
        || lower.contains("deleteone(")
        || lower.contains("updatemany(")
        || lower.contains("updateone(")
        || lower.contains("replaceone(")
        || lower.contains("insertone(")
        || lower.contains("insertmany(")
        || lower.contains("bulkwrite(")
    {
        return (AiQuerySafety::Write, false);
    }

    let Ok(val) = serde_json::from_str::<serde_json::Value>(query) else {
        return (AiQuerySafety::Unknown, false);
    };

    match val {
        serde_json::Value::Array(stages) => {
            if stages.is_empty() || !stages.iter().all(serde_json::Value::is_object) {
                return (AiQuerySafety::Unknown, false);
            }
            if json_contains_any_key(&serde_json::Value::Array(stages), &["$out", "$merge"]) {
                (AiQuerySafety::Write, false)
            } else {
                // Read-only aggregation pipeline (keep auto-run false for raw JSON blocks).
                (AiQuerySafety::Read, false)
            }
        }
        serde_json::Value::Object(ref map) => {
            if map.contains_key("drop") || map.contains_key("dropDatabase") {
                return (AiQuerySafety::Destructive, false);
            }
            if json_contains_any_key(
                &val,
                &[
                    "$set",
                    "$unset",
                    "$inc",
                    "$mul",
                    "$rename",
                    "$push",
                    "$pull",
                    "$addToSet",
                    "$pop",
                    "$out",
                    "$merge",
                ],
            ) {
                return (AiQuerySafety::Write, false);
            }
            (AiQuerySafety::Read, false)
        }
        _ => (AiQuerySafety::Unknown, false),
    }
}

fn json_contains_any_key(val: &serde_json::Value, keys: &[&str]) -> bool {
    match val {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                if keys.iter().any(|target| k.eq_ignore_ascii_case(target)) {
                    return true;
                }
                if json_contains_any_key(v, keys) {
                    return true;
                }
            }
            false
        }
        serde_json::Value::Array(items) => {
            items.iter().any(|item| json_contains_any_key(item, keys))
        }
        _ => false,
    }
}

const REDIS_READ_COMMANDS: &[&str] = &[
    "GET",
    "MGET",
    "STRLEN",
    "GETRANGE",
    "HGET",
    "HMGET",
    "HGETALL",
    "HKEYS",
    "HVALS",
    "HLEN",
    "HSCAN",
    "HEXISTS",
    "LRANGE",
    "LLEN",
    "LINDEX",
    "SMEMBERS",
    "SCARD",
    "SISMEMBER",
    "SSCAN",
    "ZRANGE",
    "ZREVRANGE",
    "ZCARD",
    "ZSCORE",
    "ZRANK",
    "ZSCAN",
    "XRANGE",
    "XREVRANGE",
    "XLEN",
    "TTL",
    "PTTL",
    "TYPE",
    "EXISTS",
    "SCAN",
    "PING",
    "ECHO",
    "INFO",
    "DBSIZE",
    "TIME",
    "ROLE",
];

const REDIS_DESTRUCTIVE_COMMANDS: &[&str] = &[
    "FLUSHALL",
    "FLUSHDB",
    "KEYS",
    "SHUTDOWN",
    "DEBUG",
    "SLAVEOF",
    "REPLICAOF",
    "SWAPDB",
    "CONFIG",
    "ACL",
    "MODULE",
    "FAILOVER",
];

const REDIS_WRITE_COMMANDS: &[&str] = &[
    "SET",
    "MSET",
    "SETEX",
    "PSETEX",
    "SETNX",
    "APPEND",
    "INCR",
    "DECR",
    "INCRBY",
    "DECRBY",
    "DEL",
    "UNLINK",
    "EXPIRE",
    "PEXPIRE",
    "PERSIST",
    "RENAME",
    "RENAMENX",
    "HSET",
    "HMSET",
    "HDEL",
    "HINCRBY",
    "LPUSH",
    "RPUSH",
    "LPOP",
    "RPOP",
    "LSET",
    "LTRIM",
    "SADD",
    "SREM",
    "SPOP",
    "ZADD",
    "ZREM",
    "ZINCRBY",
    "XADD",
    "XDEL",
    "XTRIM",
    "EVAL",
    "EVALSHA",
    "FCALL",
    "RESTORE",
    "MIGRATE",
    "SCRIPT",
    "FUNCTION",
    "SAVE",
    "BGSAVE",
    "BGREWRITEAOF",
];

fn classify_redis_block(query: &str) -> (AiQuerySafety, bool) {
    let lines: Vec<&str> = query
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("//"))
        .collect();
    if lines.is_empty() {
        return (AiQuerySafety::Unknown, false);
    }

    let mut overall = AiQuerySafety::Read;
    for line in &lines {
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            overall = overall.max_risk(AiQuerySafety::Unknown);
            continue;
        };
        let cmd = first.to_ascii_uppercase();
        let sub = parts.next().map(str::to_ascii_uppercase);

        let line_safety = if REDIS_DESTRUCTIVE_COMMANDS.contains(&cmd.as_str()) {
            AiQuerySafety::Destructive
        } else if is_redis_read_command(&cmd, sub.as_deref()) {
            AiQuerySafety::Read
        } else if REDIS_WRITE_COMMANDS.contains(&cmd.as_str()) {
            AiQuerySafety::Write
        } else {
            AiQuerySafety::Unknown
        };
        overall = overall.max_risk(line_safety);
    }

    let can_auto_run = lines.len() == 1 && overall == AiQuerySafety::Read;
    (overall, can_auto_run)
}

fn is_redis_read_command(cmd: &str, sub: Option<&str>) -> bool {
    if REDIS_READ_COMMANDS.contains(&cmd) {
        return true;
    }
    match cmd {
        "MEMORY" => matches!(sub, Some("USAGE" | "STATS" | "DOCTOR" | "MALLOC-STATS")),
        "CLUSTER" => matches!(
            sub,
            Some(
                "INFO"
                    | "NODES"
                    | "SLOTS"
                    | "SHARDS"
                    | "KEYSLOT"
                    | "COUNTKEYSINSLOT"
                    | "GETKEYSINSLOT"
                    | "LINKS"
                    | "MYID"
                    | "MYSHARDID"
            )
        ),
        "CLIENT" => matches!(sub, Some("LIST" | "INFO" | "ID" | "GETNAME" | "GETREDIR")),
        "SLOWLOG" => matches!(sub, Some("GET" | "LEN")),
        "OBJECT" => matches!(
            sub,
            Some("ENCODING" | "FREQ" | "IDLETIME" | "REFCOUNT" | "HELP")
        ),
        _ => false,
    }
}

fn classify_memcached_block(query: &str) -> (AiQuerySafety, bool) {
    let lines: Vec<&str> = query
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    if lines.is_empty() {
        return (AiQuerySafety::Unknown, false);
    }

    let mut overall = AiQuerySafety::Read;
    for line in &lines {
        let mut parts = line.split_whitespace();
        let Some(first) = parts.next() else {
            overall = overall.max_risk(AiQuerySafety::Unknown);
            continue;
        };
        let cmd = first.to_ascii_uppercase();
        let sub = parts.next().map(str::to_ascii_uppercase);

        let line_safety = match cmd.as_str() {
            "FLUSH_ALL" => AiQuerySafety::Destructive,
            "GET" | "GETS" | "VERSION" => AiQuerySafety::Read,
            "STATS"
                if matches!(
                    sub.as_deref(),
                    None | Some("ITEMS" | "SLABS" | "SETTINGS" | "SIZES" | "CONNS" | "CACHEDUMP")
                ) =>
            {
                AiQuerySafety::Read
            }
            "LRU_CRAWLER" if sub.as_deref() == Some("METADUMP") => AiQuerySafety::Read,
            "SET" | "ADD" | "REPLACE" | "APPEND" | "PREPEND" | "CAS" | "DELETE" | "INCR"
            | "DECR" | "TOUCH" => AiQuerySafety::Write,
            _ => AiQuerySafety::Unknown,
        };
        overall = overall.max_risk(line_safety);
    }

    let can_auto_run = lines.len() == 1 && overall == AiQuerySafety::Read;
    (overall, can_auto_run)
}

/// Returns `true` when an OpenAI model uses the newer/reasoning Chat Completions schema
/// requiring `"max_completion_tokens"` instead of `"max_tokens"` (case-insensitive; supports
/// optional provider prefix like `"openai/o4-mini"`).
pub fn is_openai_reasoning_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    let bare = lower.rsplit('/').next().unwrap_or(lower.as_str());
    bare == "o1"
        || bare.starts_with("o1-")
        || bare == "o3"
        || bare.starts_with("o3-")
        || bare == "o4"
        || bare.starts_with("o4-")
        || bare == "gpt-5"
        || bare.starts_with("gpt-5-")
        || bare.starts_with("gpt-5.")
}

/// Normalize a user-supplied Gemini model identifier by stripping any leading `/` or
/// `"models/"` resource prefix (case-insensitive), e.g. `"models/gemini-2.5-flash"` ->
/// `"gemini-2.5-flash"`, preventing `/v1beta/models/models/...` 404 errors.
pub fn normalize_gemini_model_id(raw: &str) -> String {
    let mut s = raw.trim();
    while let Some(stripped) = s.strip_prefix('/') {
        s = stripped;
    }
    if s.len() >= 7 && s[..7].eq_ignore_ascii_case("models/") {
        s = &s[7..];
    }
    s.trim().to_string()
}

/// Normalize conversation history for providers enforcing strict alternating `user`/`assistant`
/// turns (Anthropic Messages, Amazon Bedrock Converse, Google Gemini):
/// - Trims role names and skips empty messages.
/// - Drops leading `"assistant"` turns so the conversation always begins with `"user"`.
/// - Coalesces consecutive same-role messages cleanly (deduplicating identical retries and
///   joining distinct consecutive messages with `"\n\n"`).
pub fn normalize_alternating_messages(messages: &[AiChatMessage]) -> Vec<AiChatMessage> {
    let mut normalized: Vec<AiChatMessage> = Vec::with_capacity(messages.len());
    for msg in messages {
        let role = msg.role.trim();
        let trimmed_content = msg.content.trim();
        if trimmed_content.is_empty() || (role != "user" && role != "assistant") {
            continue;
        }
        if normalized.is_empty() && role == "assistant" {
            continue;
        }
        if let Some(last) = normalized.last_mut() {
            if last.role == role {
                if last.content.trim() != trimmed_content {
                    last.content.push_str("\n\n");
                    last.content.push_str(&msg.content);
                }
                continue;
            }
        }
        normalized.push(AiChatMessage {
            role: role.to_string(),
            content: msg.content.clone(),
        });
    }
    normalized
}

#[cfg(feature = "http-tls")]
fn is_gemini_2_5_flash_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    lower.starts_with("gemini-2.5-flash")
}

#[cfg(feature = "http-tls")]
fn is_gemini_2_5_pro_model(model: &str) -> bool {
    let lower = model.trim().to_ascii_lowercase();
    lower.starts_with("gemini-2.5-pro")
}

/// Scrub any literal credentials present in `credentials` and run `Redactor::redact` so
/// upstream provider error messages can NEVER leak API keys or AWS secrets.
pub fn redact_ai_error_text(raw: &str, credentials: &AiCredentials) -> String {
    let mut scrubbed = raw.to_string();
    for secret in [
        credentials.api_key.as_ref().map(SecretString::expose),
        credentials
            .aws_secret_access_key
            .as_ref()
            .map(SecretString::expose),
        credentials
            .aws_session_token
            .as_ref()
            .map(SecretString::expose),
        credentials.aws_access_key_id.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let trimmed = secret.trim();
        if !trimmed.is_empty() {
            scrubbed = scrubbed.replace(trimmed, REDACTED_MARKER);
        }
    }
    Redactor::redact(&scrubbed)
}

// ---------------------------------------------------------------------------
// Pure-Rust HTTP/TLS Provider Wire Implementations (`http-tls` feature)
// ---------------------------------------------------------------------------

/// Prepared wire-level HTTP client config + signed request for an AI provider call.
#[cfg(feature = "http-tls")]
#[derive(Debug, Clone)]
pub struct PreparedAiHttpCall {
    pub client_config: HttpClientConfig,
    pub request: HttpRequest,
    pub effective_model: String,
}

/// Build the exact HTTP/1.1 request and TLS client configuration for `config`, `credentials`,
/// and `request` using the current UTC timestamp for AWS SigV4 (Bedrock).
#[cfg(feature = "http-tls")]
pub fn build_ai_http_call(
    config: &AiRequestConfig,
    credentials: &AiCredentials,
    request: &AiChatRequest,
) -> CairnResult<PreparedAiHttpCall> {
    let amz_date = format_amz_date_now();
    build_ai_http_call_with_amz_date(config, credentials, request, &amz_date)
}

/// Deterministic variant of `build_ai_http_call` accepting an explicit AWS `amz_date`
/// (`YYYYMMDDTHHMMSSZ`) for reproducible SigV4 request construction and testing.
#[cfg(feature = "http-tls")]
pub fn build_ai_http_call_with_amz_date(
    config: &AiRequestConfig,
    credentials: &AiCredentials,
    request: &AiChatRequest,
    amz_date: &str,
) -> CairnResult<PreparedAiHttpCall> {
    validate_ai_chat_request(request)?;
    let raw_model: Cow<'_, str> = if config.provider == AiProviderId::Gemini {
        Cow::Owned(normalize_gemini_model_id(config.effective_model()))
    } else {
        Cow::Borrowed(config.effective_model())
    };
    let effective_model = validate_effective_model(&raw_model)?;
    let max_tokens = config.effective_max_tokens();
    let timeout = config.effective_timeout();

    let (mut client_config, base_path) = resolve_provider_endpoint(config)?;
    client_config.connect_timeout = timeout.min(Duration::from_secs(20));
    client_config.io_timeout = timeout;
    client_config.max_response_bytes = MAX_AI_RESPONSE_BYTES;

    let http_request = match config.provider {
        AiProviderId::Anthropic => build_anthropic_request(
            &base_path,
            &effective_model,
            max_tokens,
            credentials,
            request,
        )?,
        AiProviderId::OpenAi => build_openai_request(
            &base_path,
            &effective_model,
            max_tokens,
            credentials,
            request,
            false,
        )?,
        AiProviderId::OpenAiCompatible => build_openai_request(
            &base_path,
            &effective_model,
            max_tokens,
            credentials,
            request,
            client_config.is_loopback_host(),
        )?,
        AiProviderId::Gemini => build_gemini_request(
            &base_path,
            &effective_model,
            max_tokens,
            credentials,
            request,
        )?,
        AiProviderId::Bedrock => build_bedrock_request(
            &client_config,
            &base_path,
            &config.aws_region,
            &effective_model,
            max_tokens,
            credentials,
            request,
            amz_date,
        )?,
    };

    Ok(PreparedAiHttpCall {
        client_config,
        request: http_request,
        effective_model,
    })
}

/// Execute an AI chat completion request over Pure-Rust `HttpClient` (`rustls`) and return the
/// parsed reply, usage metadata, and server-classified `suggested_queries`.
#[cfg(feature = "http-tls")]
pub async fn send_ai_chat(
    config: &AiRequestConfig,
    credentials: &AiCredentials,
    request: &AiChatRequest,
    engine: Option<EngineId>,
    dialect: Option<SqlDialect>,
    cancel: &CancellationToken,
) -> CairnResult<AiChatResponse> {
    let prepared = build_ai_http_call(config, credentials, request)?;
    let client = HttpClient::new(prepared.client_config)
        .map_err(|err| CairnError::protocol(redact_ai_error_text(&err.to_string(), credentials)))?;
    let response = client
        .send(&prepared.request, cancel)
        .await
        .map_err(|err| match err {
            CairnError::Cancelled => CairnError::Cancelled,
            CairnError::Timeout(msg) => {
                CairnError::timeout(redact_ai_error_text(&msg, credentials))
            }
            CairnError::Tls(msg) => CairnError::tls(redact_ai_error_text(&msg, credentials)),
            CairnError::Network(msg) => {
                CairnError::network(redact_ai_error_text(&msg, credentials))
            }
            other => CairnError::protocol(redact_ai_error_text(&other.to_string(), credentials)),
        })?;

    parse_ai_http_response(
        config.provider,
        &prepared.effective_model,
        &response,
        credentials,
        engine,
        dialect,
    )
}

/// Parse an HTTP response returned by any of the 5 AI providers into a normalized `AiChatResponse`,
/// redacting any secrets from error responses.
#[cfg(feature = "http-tls")]
pub fn parse_ai_http_response(
    provider: AiProviderId,
    model: &str,
    response: &HttpResponse,
    credentials: &AiCredentials,
    engine: Option<EngineId>,
    dialect: Option<SqlDialect>,
) -> CairnResult<AiChatResponse> {
    if !response.is_success() {
        let raw_snippet = extract_provider_error_snippet(response);
        let safe_snippet = redact_ai_error_text(&raw_snippet, credentials);
        let msg = format!(
            "{} API returned HTTP {}: {}",
            provider.display_label(),
            response.status,
            safe_snippet
        );
        return match response.status {
            401 | 403 => Err(CairnError::auth_failed(msg)),
            _ => Err(CairnError::protocol(msg)),
        };
    }

    let body_text = response.body_text()?;
    let json: serde_json::Value = serde_json::from_str(body_text).map_err(|e| {
        CairnError::protocol(format!(
            "invalid JSON response from {} API: {e}",
            provider.display_label()
        ))
    })?;

    let (reply, usage) = match provider {
        AiProviderId::Anthropic => parse_anthropic_json(&json)?,
        AiProviderId::OpenAi | AiProviderId::OpenAiCompatible => parse_openai_json(&json)?,
        AiProviderId::Gemini => parse_gemini_json(&json)?,
        AiProviderId::Bedrock => parse_bedrock_json(&json)?,
    };

    let suggested_queries = extract_and_classify_queries(&reply, engine, dialect);
    Ok(AiChatResponse {
        reply,
        suggested_queries,
        provider,
        model: model.to_string(),
        usage,
    })
}

#[cfg(feature = "http-tls")]
fn validate_ai_chat_request(request: &AiChatRequest) -> CairnResult<()> {
    if request.messages.is_empty() {
        return Err(CairnError::invalid_input(
            "AI chat request must contain at least one message",
        ));
    }
    for msg in &request.messages {
        let role = msg.role.trim();
        if role != "user" && role != "assistant" {
            return Err(CairnError::invalid_input(format!(
                "AI chat message role must be `user` or `assistant`, got `{role}`"
            )));
        }
        if msg.content.trim().is_empty() {
            return Err(CairnError::invalid_input(
                "AI chat message content must not be empty",
            ));
        }
    }
    Ok(())
}

#[cfg(feature = "http-tls")]
fn validate_effective_model(raw: &str) -> CairnResult<String> {
    if raw.chars().any(char::is_control) {
        return Err(CairnError::invalid_input(
            "AI model identifier must not contain control characters",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_AI_MODEL_CHARS {
        return Err(CairnError::invalid_input(format!(
            "AI model identifier must be 1..={MAX_AI_MODEL_CHARS} characters"
        )));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(CairnError::invalid_input(
            "AI model identifier must not contain whitespace",
        ));
    }
    Ok(trimmed.to_string())
}

#[cfg(feature = "http-tls")]
fn validate_aws_region(raw: &str) -> CairnResult<String> {
    if raw.chars().any(char::is_control) {
        return Err(CairnError::invalid_input(
            "AWS region must not contain control characters",
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_AI_AWS_REGION_BYTES
        || trimmed.starts_with('-')
        || trimmed.ends_with('-')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(CairnError::invalid_input(format!(
            "invalid AWS region `{trimmed}`; expected lowercase alphanumeric and `-` (e.g. `us-east-1`)"
        )));
    }
    Ok(trimmed.to_string())
}

#[cfg(feature = "http-tls")]
fn resolve_provider_endpoint(config: &AiRequestConfig) -> CairnResult<(HttpClientConfig, String)> {
    let custom_url = config
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let raw_url = match (config.provider, custom_url) {
        (AiProviderId::OpenAiCompatible, None) => {
            return Err(CairnError::invalid_input(
                "OpenAI-Compatible provider requires a base URL (e.g. http://127.0.0.1:11434/v1 or https://...)",
            ));
        }
        (AiProviderId::OpenAiCompatible, Some(url)) => url.to_string(),
        (AiProviderId::Anthropic, Some(url)) => url.to_string(),
        (AiProviderId::Anthropic, None) => "https://api.anthropic.com".to_string(),
        (AiProviderId::OpenAi, Some(url)) => url.to_string(),
        (AiProviderId::OpenAi, None) => "https://api.openai.com/v1".to_string(),
        (AiProviderId::Gemini, Some(url)) => url.to_string(),
        (AiProviderId::Gemini, None) => "https://generativelanguage.googleapis.com".to_string(),
        (AiProviderId::Bedrock, Some(url)) => url.to_string(),
        (AiProviderId::Bedrock, None) => {
            let region = validate_aws_region(&config.aws_region)?;
            format!("https://bedrock-runtime.{region}.amazonaws.com")
        }
    };

    if raw_url.contains('?') || raw_url.contains('#') {
        return Err(CairnError::invalid_input(
            "AI base URL must not contain query or fragment delimiters",
        ));
    }
    if raw_url.starts_with("libsql://") {
        return Err(CairnError::invalid_input(
            "AI base URL must use https:// (or http:// strictly for loopback OpenAI-Compatible endpoints)",
        ));
    }

    let (client_cfg, base_path) = HttpClientConfig::from_url(&raw_url)?;
    if base_path.split('/').any(|seg| seg == "..") {
        return Err(CairnError::invalid_input(
            "AI base URL path must not contain `..` traversal segments",
        ));
    }

    if matches!(client_cfg.scheme, HttpScheme::Http) {
        let loopback_ok =
            config.provider == AiProviderId::OpenAiCompatible && client_cfg.is_loopback_host();
        if !loopback_ok {
            return Err(CairnError::invalid_input(
                "plain http:// AI endpoints are permitted only for loopback OpenAI-Compatible hosts (localhost, 127.0.0.1, [::1])",
            ));
        }
    }

    Ok((client_cfg, base_path))
}

#[cfg(feature = "http-tls")]
fn require_api_key(provider: AiProviderId, credentials: &AiCredentials) -> CairnResult<&str> {
    let key = credentials
        .api_key
        .as_ref()
        .map(SecretString::expose)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    key.ok_or_else(|| {
        CairnError::auth_failed(format!(
            "{} API key is not configured",
            provider.display_label()
        ))
    })
}

#[cfg(feature = "http-tls")]
fn build_anthropic_request(
    base_path: &str,
    model: &str,
    max_tokens: u32,
    credentials: &AiCredentials,
    request: &AiChatRequest,
) -> CairnResult<HttpRequest> {
    let api_key = require_api_key(AiProviderId::Anthropic, credentials)?;
    let path = if base_path.ends_with("/v1/messages") {
        base_path.to_string()
    } else if base_path.ends_with("/v1") {
        format!("{base_path}/messages")
    } else {
        format!("{base_path}/v1/messages")
    };

    let normalized_messages = normalize_alternating_messages(&request.messages);
    if normalized_messages.is_empty() {
        return Err(CairnError::invalid_input(
            "AI chat request must contain at least one user message",
        ));
    }
    let messages: Vec<serde_json::Value> = normalized_messages
        .iter()
        .map(|m| {
            serde_json::json!({
                "role": m.role,
                "content": m.content,
            })
        })
        .collect();

    let mut payload = serde_json::Map::new();
    payload.insert("model".to_string(), serde_json::json!(model));
    payload.insert("max_tokens".to_string(), serde_json::json!(max_tokens));
    if !request.system_prompt.trim().is_empty() {
        payload.insert(
            "system".to_string(),
            serde_json::json!(request.system_prompt),
        );
    }
    payload.insert("messages".to_string(), serde_json::Value::Array(messages));

    let body = serde_json::to_string(&serde_json::Value::Object(payload))?;
    Ok(HttpRequest::post(path)
        .header("x-api-key", api_key)
        .header("anthropic-version", ANTHROPIC_API_VERSION)
        .header("accept", "application/json")
        .json_body(body))
}

#[cfg(feature = "http-tls")]
fn build_openai_request(
    base_path: &str,
    model: &str,
    max_tokens: u32,
    credentials: &AiCredentials,
    request: &AiChatRequest,
    allow_anonymous_loopback: bool,
) -> CairnResult<HttpRequest> {
    let api_key = credentials
        .api_key
        .as_ref()
        .map(SecretString::expose)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if api_key.is_none() && !allow_anonymous_loopback {
        return Err(CairnError::auth_failed(
            "API key is required for remote OpenAI / OpenAI-Compatible endpoints",
        ));
    }

    let path = if base_path.ends_with("/chat/completions") {
        base_path.to_string()
    } else {
        format!("{base_path}/chat/completions")
    };

    let mut messages = Vec::with_capacity(request.messages.len() + 1);
    if !request.system_prompt.trim().is_empty() {
        messages.push(serde_json::json!({
            "role": "system",
            "content": request.system_prompt,
        }));
    }
    for m in &request.messages {
        messages.push(serde_json::json!({
            "role": m.role.trim(),
            "content": m.content,
        }));
    }

    let mut payload = serde_json::Map::new();
    payload.insert("model".to_string(), serde_json::json!(model));
    let token_field = if is_openai_reasoning_model(model) {
        "max_completion_tokens"
    } else {
        "max_tokens"
    };
    payload.insert(token_field.to_string(), serde_json::json!(max_tokens));
    payload.insert("messages".to_string(), serde_json::Value::Array(messages));
    let body = serde_json::to_string(&serde_json::Value::Object(payload))?;

    let mut req = HttpRequest::post(path)
        .header("Accept", "application/json")
        .json_body(body);
    if let Some(key) = api_key {
        req = req.header("Authorization", format!("Bearer {key}"));
    }
    Ok(req)
}

#[cfg(feature = "http-tls")]
fn build_gemini_request(
    base_path: &str,
    model: &str,
    max_tokens: u32,
    credentials: &AiCredentials,
    request: &AiChatRequest,
) -> CairnResult<HttpRequest> {
    let api_key = require_api_key(AiProviderId::Gemini, credentials)?;
    let clean_model = normalize_gemini_model_id(model);
    let encoded_model = percent_encode_path_segment(&clean_model);
    let path = if base_path.ends_with("/v1beta") {
        format!("{base_path}/models/{encoded_model}:generateContent")
    } else {
        format!("{base_path}/v1beta/models/{encoded_model}:generateContent")
    };

    let normalized_messages = normalize_alternating_messages(&request.messages);
    if normalized_messages.is_empty() {
        return Err(CairnError::invalid_input(
            "AI chat request must contain at least one user message",
        ));
    }
    let contents: Vec<serde_json::Value> = normalized_messages
        .iter()
        .map(|m| {
            let gemini_role = if m.role == "assistant" {
                "model"
            } else {
                "user"
            };
            serde_json::json!({
                "role": gemini_role,
                "parts": [{ "text": m.content }],
            })
        })
        .collect();

    let mut payload = serde_json::Map::new();
    if !request.system_prompt.trim().is_empty() {
        payload.insert(
            "systemInstruction".to_string(),
            serde_json::json!({
                "parts": [{ "text": request.system_prompt }],
            }),
        );
    }
    payload.insert("contents".to_string(), serde_json::Value::Array(contents));

    let mut generation_config = serde_json::Map::new();
    if is_gemini_2_5_flash_model(&clean_model) && max_tokens <= 256 {
        generation_config.insert("maxOutputTokens".to_string(), serde_json::json!(max_tokens));
        // Disable hidden thinking budget for tiny connection-probe/ping calls on Gemini 2.5 Flash
        // so thinking tokens cannot exhaust the output budget before emitting visible text.
        generation_config.insert(
            "thinkingConfig".to_string(),
            serde_json::json!({ "thinkingBudget": 0 }),
        );
    } else if is_gemini_2_5_pro_model(&clean_model) && max_tokens < 512 {
        // Gemini 2.5 Pro requires thinking to remain enabled; ensure enough output tokens for
        // short connection-probe/ping requests so thinking tokens do not starve the visible reply.
        generation_config.insert(
            "maxOutputTokens".to_string(),
            serde_json::json!(max_tokens.max(512)),
        );
    } else {
        generation_config.insert("maxOutputTokens".to_string(), serde_json::json!(max_tokens));
    }
    payload.insert(
        "generationConfig".to_string(),
        serde_json::Value::Object(generation_config),
    );

    let body = serde_json::to_string(&serde_json::Value::Object(payload))?;
    // Security invariant: Gemini API key is passed STRICTLY in `x-goog-api-key` header, NEVER in URL query.
    Ok(HttpRequest::post(path)
        .header("x-goog-api-key", api_key)
        .header("Accept", "application/json")
        .json_body(body))
}

#[cfg(feature = "http-tls")]
#[allow(clippy::too_many_arguments)]
fn build_bedrock_request(
    client_config: &HttpClientConfig,
    base_path: &str,
    aws_region: &str,
    model: &str,
    max_tokens: u32,
    credentials: &AiCredentials,
    request: &AiChatRequest,
    amz_date: &str,
) -> CairnResult<HttpRequest> {
    let region = validate_aws_region(aws_region)?;
    let access_key_id = credentials
        .aws_access_key_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CairnError::auth_failed("Amazon Bedrock requires an AWS Access Key ID"))?;
    let secret_access_key = credentials
        .aws_secret_access_key
        .as_ref()
        .filter(|s| !s.expose().trim().is_empty())
        .ok_or_else(|| {
            CairnError::auth_failed("Amazon Bedrock requires an AWS Secret Access Key")
        })?;
    let session_token = credentials
        .aws_session_token
        .as_ref()
        .filter(|s| !s.expose().trim().is_empty());

    let encoded_model = percent_encode_path_segment(model);
    let wire_path = format!("{base_path}/model/{encoded_model}/converse");

    // AWS SigV4 (non-S3 services including Bedrock) double-encodes percent-encoded path segments
    // (e.g. `:` -> `%3A` on the wire -> `%253A` in the SigV4 Canonical URI).
    let sigv4_double_encoded_model = encoded_model.replace('%', "%25");
    let sigv4_path = format!("{base_path}/model/{sigv4_double_encoded_model}/converse");

    let normalized_messages = normalize_alternating_messages(&request.messages);
    if normalized_messages.is_empty() {
        return Err(CairnError::invalid_input(
            "AI chat request must contain at least one user message",
        ));
    }
    let messages: Vec<serde_json::Value> = normalized_messages
        .iter()
        .map(|m| {
            serde_json::json!({
                "role": m.role,
                "content": [{ "text": m.content }],
            })
        })
        .collect();

    let mut payload = serde_json::Map::new();
    if !request.system_prompt.trim().is_empty() {
        payload.insert(
            "system".to_string(),
            serde_json::json!([{ "text": request.system_prompt }]),
        );
    }
    payload.insert("messages".to_string(), serde_json::Value::Array(messages));
    payload.insert(
        "inferenceConfig".to_string(),
        serde_json::json!({
            "maxTokens": max_tokens,
        }),
    );

    let body_bytes = serde_json::to_vec(&serde_json::Value::Object(payload))?;
    let host_header = client_config.host_header_value();
    let extra_headers = [
        ("content-type", "application/json"),
        ("accept", "application/json"),
    ];
    let signed_headers = sign_aws_sigv4(&AwsSigV4Params {
        method: "POST",
        host: &host_header,
        path: &sigv4_path,
        query: "",
        region: &region,
        service: "bedrock",
        access_key_id,
        secret_access_key,
        session_token,
        amz_date,
        extra_headers: &extra_headers,
        payload: &body_bytes,
        include_payload_sha256_header: true,
    })?;

    Ok(HttpRequest::post(wire_path)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .headers(signed_headers)
        .body(body_bytes))
}

#[cfg(feature = "http-tls")]
fn parse_anthropic_json(json: &serde_json::Value) -> CairnResult<(String, Option<AiUsage>)> {
    let parts = json
        .get("content")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| CairnError::protocol("Anthropic response missing `content` array"))?;

    let mut texts = Vec::new();
    for item in parts {
        let is_text = item
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|t| t == "text");
        if is_text {
            if let Some(t) = item.get("text").and_then(serde_json::Value::as_str) {
                texts.push(t);
            }
        }
    }
    if texts.is_empty() {
        return Err(CairnError::protocol(
            "Anthropic response contained no text content",
        ));
    }

    let usage = json.get("usage").map(|u| AiUsage {
        input_tokens: u.get("input_tokens").and_then(serde_json::Value::as_u64),
        output_tokens: u.get("output_tokens").and_then(serde_json::Value::as_u64),
    });

    Ok((texts.join("\n"), usage))
}

#[cfg(feature = "http-tls")]
fn parse_openai_json(json: &serde_json::Value) -> CairnResult<(String, Option<AiUsage>)> {
    let first_choice = json
        .get("choices")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| arr.first())
        .ok_or_else(|| CairnError::protocol("OpenAI response missing `choices[0]`"))?;

    let content_val = first_choice
        .get("message")
        .and_then(|m| m.get("content"))
        .ok_or_else(|| {
            CairnError::protocol("OpenAI response missing `choices[0].message.content`")
        })?;

    let reply = if let Some(s) = content_val.as_str() {
        s.to_string()
    } else if let Some(parts) = content_val.as_array() {
        let texts: Vec<&str> = parts
            .iter()
            .filter_map(|p| p.get("text").and_then(serde_json::Value::as_str))
            .collect();
        if texts.is_empty() {
            return Err(CairnError::protocol(
                "OpenAI response content parts contained no text",
            ));
        }
        texts.join("\n")
    } else {
        return Err(CairnError::protocol(
            "OpenAI response `choices[0].message.content` was not text",
        ));
    };

    let usage = json.get("usage").map(|u| AiUsage {
        input_tokens: u.get("prompt_tokens").and_then(serde_json::Value::as_u64),
        output_tokens: u
            .get("completion_tokens")
            .and_then(serde_json::Value::as_u64),
    });

    Ok((reply, usage))
}

#[cfg(feature = "http-tls")]
fn parse_gemini_json(json: &serde_json::Value) -> CairnResult<(String, Option<AiUsage>)> {
    let first_candidate = json
        .get("candidates")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| arr.first())
        .ok_or_else(|| CairnError::protocol("Gemini response missing `candidates[0]`"))?;

    let finish_reason = first_candidate
        .get("finishReason")
        .and_then(serde_json::Value::as_str);

    let parts = first_candidate
        .get("content")
        .and_then(|c| c.get("parts"))
        .and_then(serde_json::Value::as_array);

    let mut visible_texts: Vec<&str> = Vec::new();
    let mut thought_texts: Vec<&str> = Vec::new();
    if let Some(parts) = parts {
        for part in parts {
            if let Some(text) = part.get("text").and_then(serde_json::Value::as_str) {
                if text.is_empty() {
                    continue;
                }
                let is_thought = part
                    .get("thought")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                if is_thought {
                    thought_texts.push(text);
                } else {
                    visible_texts.push(text);
                }
            }
        }
    }

    let reply = if !visible_texts.is_empty() {
        visible_texts.join("\n")
    } else if finish_reason == Some("MAX_TOKENS") {
        return Err(CairnError::protocol(
            "Gemini response reached maxOutputTokens before emitting visible text (thinking tokens exhausted the budget); increase max_tokens",
        ));
    } else if !thought_texts.is_empty() {
        thought_texts.join("\n")
    } else if let Some(reason) = finish_reason {
        return Err(CairnError::protocol(format!(
            "Gemini response contained no text parts (finishReason: {reason})"
        )));
    } else if parts.is_none() {
        return Err(CairnError::protocol(
            "Gemini response missing `candidates[0].content.parts`",
        ));
    } else {
        return Err(CairnError::protocol(
            "Gemini response contained no text parts",
        ));
    };

    let usage = json.get("usageMetadata").map(|u| {
        let prompt_tokens = u
            .get("promptTokenCount")
            .and_then(serde_json::Value::as_u64);
        let output_tokens = u
            .get("candidatesTokenCount")
            .and_then(serde_json::Value::as_u64)
            .or_else(|| {
                u.get("thoughtsTokenCount")
                    .and_then(serde_json::Value::as_u64)
            });
        AiUsage {
            input_tokens: prompt_tokens,
            output_tokens,
        }
    });

    Ok((reply, usage))
}

#[cfg(feature = "http-tls")]
fn parse_bedrock_json(json: &serde_json::Value) -> CairnResult<(String, Option<AiUsage>)> {
    let parts = json
        .get("output")
        .and_then(|o| o.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| {
            CairnError::protocol("Bedrock Converse response missing `output.message.content`")
        })?;

    let texts: Vec<&str> = parts
        .iter()
        .filter_map(|p| p.get("text").and_then(serde_json::Value::as_str))
        .collect();
    if texts.is_empty() {
        return Err(CairnError::protocol(
            "Bedrock Converse response contained no text content",
        ));
    }

    let usage = json.get("usage").map(|u| AiUsage {
        input_tokens: u.get("inputTokens").and_then(serde_json::Value::as_u64),
        output_tokens: u.get("outputTokens").and_then(serde_json::Value::as_u64),
    });

    Ok((texts.join("\n"), usage))
}

#[cfg(feature = "http-tls")]
fn extract_provider_error_snippet(response: &HttpResponse) -> String {
    let raw = response.body_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "empty error response body".to_string();
    }
    let extracted = if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        val.get("error")
            .and_then(|e| e.get("message").and_then(serde_json::Value::as_str))
            .or_else(|| val.get("message").and_then(serde_json::Value::as_str))
            .or_else(|| val.get("Message").and_then(serde_json::Value::as_str))
            .or_else(|| val.get("detail").and_then(serde_json::Value::as_str))
            .map(str::to_owned)
            .unwrap_or_else(|| trimmed.to_string())
    } else {
        trimmed.to_string()
    };

    if extracted.chars().count() > MAX_ERROR_BODY_SNIPPET_CHARS {
        let mut out: String = extracted
            .chars()
            .take(MAX_ERROR_BODY_SNIPPET_CHARS)
            .collect();
        out.push_str("...[truncated]");
        out
    } else {
        extracted
    }
}
