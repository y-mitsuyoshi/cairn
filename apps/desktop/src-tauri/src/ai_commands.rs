//! Secure, Air-Gap-enforced, OS-Keychain-backed BYOK AI Assistant IPC commands.
//!
//! Security invariants:
//! - Secrets (`AiApiKey`, `AiAwsSecretKey`, `AiAwsSessionToken`) live EXCLUSIVELY in
//!   `AppState::credentials` (OS Keychain / `CredentialProvider`) under fixed deterministic
//!   per-provider UUIDs — NEVER persisted in `cairn.sqlite` (`app_settings`).
//! - `get_ai_config` returns boolean credential presence flags only, never raw keys.
//! - Every outbound AI call (`test_ai_connection`, `ai_assist`) dynamically re-evaluates
//!   `EffectiveSecurityPolicy` (`air_gapped`) BEFORE any network I/O and fails closed for
//!   all external providers (`anthropic`, `openai`, `gemini`, `bedrock`, remote `openai_compatible`).
//! - `ai_assist` builds strictly **Schema-ONLY** context (zero table rows, zero document bodies,
//!   zero KV values; `rows_sent` is structurally hardcoded to `0`) and NEVER executes generated
//!   queries directly — every suggested query is classified server-side and executed only through
//!   the user-initiated, `PreExecutionPolicy`-guarded IPC commands.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::time::Instant;

use cairn_core::ai::{
    build_ai_system_prompt, enforce_task_query_safety, is_loopback_ai_endpoint,
    redact_ai_error_text, send_ai_chat, AiChatMessage, AiChatRequest, AiCredentials, AiProviderId,
    AiRequestConfig, AiSuggestedQuery, AiTaskKind, AiUsage, DEFAULT_AI_TIMEOUT_MS,
};
use cairn_core::{
    AuditOutcome, CairnError, CairnResult, CollectionMeta, CredentialKind, EngineId,
    EnvironmentTag, ExecutionContext, RedactedAuditEvent, Redactor, RelationalSchema, SecretString,
    SqlDialect,
};
use cairn_store::{
    normalize_ai_aws_region, normalize_locale, validate_ai_base_url, AiSettings,
    DEFAULT_SCHEMA_CACHE_TTL_SECS,
};
use serde::{Deserialize, Serialize};
use tauri::State;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::commands::{
    lookup_connection, redacted_opt, resolve_effective_security_policy_async, run_store_blocking,
    IpcError,
};
use crate::state::AppState;

/// Hard input size caps for `ai_assist` payloads to prevent host OOM / prompt abuse.
pub const MAX_AI_PROMPT_BYTES: usize = 16 * 1024;
pub const MAX_AI_HISTORY_TURNS: usize = 12;
pub const MAX_AI_HISTORY_MESSAGE_BYTES: usize = 8 * 1024;
pub const MAX_AI_CURRENT_SQL_BYTES: usize = 32 * 1024;
pub const MAX_AI_ERROR_MESSAGE_BYTES: usize = 4 * 1024;
pub const MAX_AI_EXPLAIN_SUMMARY_BYTES: usize = 16 * 1024;
/// Hard cap on serialized schema-only metadata injected into the AI system prompt (24 KiB).
pub const MAX_AI_SCHEMA_CONTEXT_BYTES: usize = 24 * 1024;

/// Output token budget for connection probe requests.
/// Must be large enough for thinking/reasoning models (e.g. Gemini 2.5 Flash/Pro, OpenAI o4-mini)
/// whose internal thinking tokens count toward `maxOutputTokens` / `max_completion_tokens`.
pub const AI_TEST_CONNECTION_MAX_TOKENS: u32 = 256;
const AI_TEST_CONNECTION_TIMEOUT_MS: u64 = 15_000;
const AI_KV_SCAN_SAMPLE_COUNT: u32 = 50;
const AI_KV_MAX_PREFIX_GROUPS: usize = 40;

const AI_CREDENTIAL_KINDS: &[CredentialKind] = &[
    CredentialKind::AiApiKey,
    CredentialKind::AiAwsSecretKey,
    CredentialKind::AiAwsSessionToken,
];

/// Fixed deterministic OS Keychain namespace UUIDs per AI provider (RFC 4122 v4 layout).
const AI_KEYCHAIN_UUID_ANTHROPIC: Uuid = Uuid::from_u128(0xca14_a100_0001_4000_8000_0000_0000_0001);
const AI_KEYCHAIN_UUID_OPENAI: Uuid = Uuid::from_u128(0xca14_a100_0002_4000_8000_0000_0000_0002);
const AI_KEYCHAIN_UUID_GEMINI: Uuid = Uuid::from_u128(0xca14_a100_0003_4000_8000_0000_0000_0003);
const AI_KEYCHAIN_UUID_BEDROCK: Uuid = Uuid::from_u128(0xca14_a100_0004_4000_8000_0000_0000_0004);
const AI_KEYCHAIN_UUID_OPENAI_COMPATIBLE: Uuid =
    Uuid::from_u128(0xca14_a100_0005_4000_8000_0000_0000_0005);

/// Map an `AiProviderId` to its deterministic OS Keychain profile UUID.
pub fn ai_provider_keychain_id(provider: AiProviderId) -> Uuid {
    match provider {
        AiProviderId::Anthropic => AI_KEYCHAIN_UUID_ANTHROPIC,
        AiProviderId::OpenAi => AI_KEYCHAIN_UUID_OPENAI,
        AiProviderId::Gemini => AI_KEYCHAIN_UUID_GEMINI,
        AiProviderId::Bedrock => AI_KEYCHAIN_UUID_BEDROCK,
        AiProviderId::OpenAiCompatible => AI_KEYCHAIN_UUID_OPENAI_COMPATIBLE,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderPresetView {
    pub id: String,
    pub label: String,
    pub default_model: String,
    pub models: Vec<String>,
    pub requires_aws_credentials: bool,
    pub supports_custom_base_url: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderCredentialStatus {
    pub has_api_key: bool,
    pub has_aws_secret_key: bool,
    pub has_aws_session_token: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConfigView {
    pub provider: String,
    pub model: String,
    pub effective_model: String,
    pub base_url: Option<String>,
    pub aws_region: String,
    pub aws_access_key_id: Option<String>,
    pub max_tokens: u32,
    pub include_schema_context: bool,
    pub has_api_key: bool,
    pub has_aws_secret_key: bool,
    pub has_aws_session_token: bool,
    pub air_gapped: bool,
    pub blocked_by_air_gap: bool,
    pub provider_presets: Vec<AiProviderPresetView>,
    pub provider_credentials: HashMap<String, AiProviderCredentialStatus>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveAiConfigRequest {
    pub provider: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub aws_region: Option<String>,
    #[serde(default)]
    pub aws_access_key_id: Option<String>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub include_schema_context: Option<bool>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub aws_secret_access_key: Option<String>,
    #[serde(default)]
    pub aws_session_token: Option<String>,
    #[serde(default)]
    pub clear_secrets: Option<bool>,
}

impl fmt::Debug for SaveAiConfigRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaveAiConfigRequest")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("base_url", &self.base_url.as_deref().map(Redactor::redact))
            .field("aws_region", &self.aws_region)
            .field("aws_access_key_id", &redacted_opt(&self.aws_access_key_id))
            .field("max_tokens", &self.max_tokens)
            .field("include_schema_context", &self.include_schema_context)
            .field("api_key", &redacted_opt(&self.api_key))
            .field(
                "aws_secret_access_key",
                &redacted_opt(&self.aws_secret_access_key),
            )
            .field("aws_session_token", &redacted_opt(&self.aws_session_token))
            .field("clear_secrets", &self.clear_secrets)
            .finish()
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestAiConnectionRequest {
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub aws_region: Option<String>,
    #[serde(default)]
    pub aws_access_key_id: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub aws_secret_access_key: Option<String>,
    #[serde(default)]
    pub aws_session_token: Option<String>,
}

impl fmt::Debug for TestAiConnectionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestAiConnectionRequest")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("base_url", &self.base_url.as_deref().map(Redactor::redact))
            .field("aws_region", &self.aws_region)
            .field("aws_access_key_id", &redacted_opt(&self.aws_access_key_id))
            .field("api_key", &redacted_opt(&self.api_key))
            .field(
                "aws_secret_access_key",
                &redacted_opt(&self.aws_secret_access_key),
            )
            .field("aws_session_token", &redacted_opt(&self.aws_session_token))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConnectionTestResult {
    pub ok: bool,
    pub provider: String,
    pub model: String,
    pub latency_ms: u64,
    pub detail: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiAssistRequest {
    #[serde(default, alias = "connectionId")]
    pub session_id: Option<String>,
    pub task_kind: AiTaskKind,
    pub prompt: String,
    #[serde(default)]
    pub history: Vec<AiChatMessage>,
    #[serde(default, alias = "selectedSql", alias = "migrationDdl")]
    pub current_sql: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub explain_plan_summary: Option<String>,
    #[serde(default)]
    pub locale: Option<String>,
    #[serde(default)]
    pub include_schema_context: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSchemaContextSummary {
    pub tables_included: usize,
    pub columns_included: usize,
    /// Structurally locked to `0` — `cairn` NEVER transmits table row data to AI providers.
    pub rows_sent: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiAssistResponse {
    pub reply: String,
    pub suggested_queries: Vec<AiSuggestedQuery>,
    pub provider: String,
    pub model: String,
    pub usage: Option<AiUsage>,
    pub context_summary: AiSchemaContextSummary,
}

/// Internal schema-only context resolved from an optional active database connection.
#[derive(Debug, Clone)]
pub struct ResolvedAiSchemaContext {
    pub engine: Option<EngineId>,
    pub dialect: Option<SqlDialect>,
    pub profile_id: Uuid,
    pub environment: EnvironmentTag,
    pub read_only: bool,
    pub schema_text: Option<String>,
    pub summary: AiSchemaContextSummary,
}

fn build_provider_presets() -> Vec<AiProviderPresetView> {
    AiProviderId::ALL
        .iter()
        .map(|&p| AiProviderPresetView {
            id: p.as_str().to_string(),
            label: p.display_label().to_string(),
            default_model: p.default_model().to_string(),
            models: p.preset_models().iter().map(|s| (*s).to_string()).collect(),
            requires_aws_credentials: p.requires_aws_credentials(),
            supports_custom_base_url: p.supports_custom_base_url(),
        })
        .collect()
}

async fn has_non_empty_secret(state: &AppState, keychain_id: Uuid, kind: CredentialKind) -> bool {
    match state.credentials.resolve_secret(keychain_id, kind).await {
        Ok(Some(secret)) => !secret.expose().trim().is_empty(),
        Ok(None) | Err(_) => false,
    }
}

async fn query_provider_credential_status(
    state: &AppState,
    provider: AiProviderId,
) -> AiProviderCredentialStatus {
    let keychain_id = ai_provider_keychain_id(provider);
    AiProviderCredentialStatus {
        has_api_key: has_non_empty_secret(state, keychain_id, CredentialKind::AiApiKey).await,
        has_aws_secret_key: has_non_empty_secret(
            state,
            keychain_id,
            CredentialKind::AiAwsSecretKey,
        )
        .await,
        has_aws_session_token: has_non_empty_secret(
            state,
            keychain_id,
            CredentialKind::AiAwsSessionToken,
        )
        .await,
    }
}

async fn load_provider_credentials(
    state: &AppState,
    provider: AiProviderId,
    aws_access_key_id: Option<String>,
    inline_api_key: Option<&str>,
    inline_aws_secret_key: Option<&str>,
    inline_aws_session_token: Option<&str>,
) -> CairnResult<AiCredentials> {
    let keychain_id = ai_provider_keychain_id(provider);

    let api_key = match inline_api_key.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => Some(SecretString::new(v.to_string())),
        None => state
            .credentials
            .resolve_secret(keychain_id, CredentialKind::AiApiKey)
            .await?
            .filter(|s| !s.expose().trim().is_empty()),
    };

    let aws_secret_access_key = match inline_aws_secret_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(v) => Some(SecretString::new(v.to_string())),
        None => state
            .credentials
            .resolve_secret(keychain_id, CredentialKind::AiAwsSecretKey)
            .await?
            .filter(|s| !s.expose().trim().is_empty()),
    };

    let aws_session_token = match inline_aws_session_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(v) => Some(SecretString::new(v.to_string())),
        None => state
            .credentials
            .resolve_secret(keychain_id, CredentialKind::AiAwsSessionToken)
            .await?
            .filter(|s| !s.expose().trim().is_empty()),
    };

    Ok(AiCredentials {
        api_key,
        aws_access_key_id: aws_access_key_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        aws_secret_access_key,
        aws_session_token,
    })
}

async fn delete_provider_ai_credentials(
    state: &AppState,
    provider: AiProviderId,
) -> CairnResult<()> {
    let keychain_id = ai_provider_keychain_id(provider);
    for &kind in AI_CREDENTIAL_KINDS {
        state.credentials.delete_secret(keychain_id, kind).await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn record_ai_audit(
    state: &AppState,
    profile_id: Uuid,
    engine: EngineId,
    environment: EnvironmentTag,
    read_only: bool,
    command_summary: &str,
    outcome: AuditOutcome,
    elapsed_ms: u64,
    error_code: Option<String>,
) {
    let ctx = ExecutionContext::new(profile_id, environment, read_only);
    let _ = state
        .audit
        .record(RedactedAuditEvent::new(
            &ctx,
            engine,
            command_summary,
            outcome,
            elapsed_ms,
            None,
            error_code,
        ))
        .await;
}

fn effective_model_for(provider: AiProviderId, configured_model: &str) -> String {
    let trimmed = configured_model.trim();
    if trimmed.is_empty() {
        provider.default_model().to_string()
    } else {
        trimmed.to_string()
    }
}

fn task_kind_label(task: AiTaskKind) -> &'static str {
    task.as_str()
}

/// Format a compact, strictly **schema-only** summary of a `RelationalSchema` capped to `max_bytes`.
/// Never contains any row values.
pub fn format_relational_schema_only_summary(
    schema: &RelationalSchema,
    max_bytes: usize,
) -> (String, AiSchemaContextSummary) {
    let mut out = String::new();
    let mut tables_included = 0usize;
    let mut columns_included = 0usize;

    'outer: for ns in &schema.namespaces {
        let ns_prefix = if ns.name.trim().is_empty() {
            String::new()
        } else {
            format!("{}.", ns.name.trim())
        };

        for table in &ns.tables {
            let mut block = String::new();
            block.push_str(&format!(
                "{} {}{}",
                table.kind.trim(),
                ns_prefix,
                table.name.trim()
            ));
            if let Some(parent) = table
                .parent_table
                .as_deref()
                .filter(|p| !p.trim().is_empty())
            {
                block.push_str(&format!(" (INTERLEAVE IN PARENT {})", parent.trim()));
            }
            block.push_str(" (");
            for (idx, col) in table.columns.iter().enumerate() {
                if idx > 0 {
                    block.push_str(", ");
                }
                block.push_str(col.name.trim());
                block.push(' ');
                block.push_str(col.data_type.trim());
                if col.is_primary_key {
                    block.push_str(" PK");
                }
                if !col.nullable {
                    block.push_str(" NOT NULL");
                }
            }
            block.push(')');

            if !table.foreign_keys.is_empty() {
                block.push_str(" | FK: ");
                for (idx, fk) in table.foreign_keys.iter().enumerate() {
                    if idx > 0 {
                        block.push_str("; ");
                    }
                    block.push_str(&format!(
                        "({})->{}({})",
                        fk.columns.join(","),
                        fk.referenced_table,
                        fk.referenced_columns.join(",")
                    ));
                }
            }

            if !table.indexes.is_empty() {
                block.push_str(" | IDX: ");
                for (idx, index) in table.indexes.iter().take(6).enumerate() {
                    if idx > 0 {
                        block.push_str("; ");
                    }
                    if index.unique {
                        block.push_str("UNIQUE ");
                    }
                    block.push_str(&format!("{}({})", index.name, index.columns.join(",")));
                }
            }
            block.push('\n');

            if out.len().saturating_add(block.len()) > max_bytes {
                let note = "... [schema truncated to 24 KiB limit]\n";
                if out.len().saturating_add(note.len()) <= max_bytes {
                    out.push_str(note);
                }
                break 'outer;
            }
            out.push_str(&block);
            tables_included = tables_included.saturating_add(1);
            columns_included = columns_included.saturating_add(table.columns.len());
        }
    }

    (
        out,
        AiSchemaContextSummary {
            tables_included,
            columns_included,
            rows_sent: 0,
        },
    )
}

fn format_document_collections_summary(
    collections: &[CollectionMeta],
    max_bytes: usize,
) -> (String, AiSchemaContextSummary) {
    let mut out = String::new();
    let mut count = 0usize;

    for coll in collections {
        let line = match coll.estimated_document_count {
            Some(est) => format!(
                "COLLECTION {}.{} (~{} docs)\n",
                coll.database, coll.name, est
            ),
            None => format!("COLLECTION {}.{}\n", coll.database, coll.name),
        };
        if out.len().saturating_add(line.len()) > max_bytes {
            break;
        }
        out.push_str(&line);
        count = count.saturating_add(1);
    }

    (
        out,
        AiSchemaContextSummary {
            tables_included: count,
            columns_included: 0,
            rows_sent: 0,
        },
    )
}

fn format_kv_key_prefix_summary(
    keys: &[cairn_core::KvKeySummary],
    max_bytes: usize,
) -> (String, AiSchemaContextSummary) {
    // Emit only coarse key prefixes (never raw values or full leaf identifiers) so PII
    // embedded in leaf keys (e.g. `session:user@example.com`) is never sent to AI providers.
    let mut prefixes: BTreeSet<String> = BTreeSet::new();
    for entry in keys {
        let trimmed = entry.key.trim();
        if trimmed.is_empty() {
            continue;
        }
        let prefix = if let Some((head, _)) = trimmed.split_once(':') {
            format!("{head}:*")
        } else if let Some((head, _)) = trimmed.split_once('/') {
            format!("{head}/*")
        } else if let Some((head, _)) = trimmed.split_once('.') {
            format!("{head}.*")
        } else {
            "<unprefixed-keys>".to_string()
        };
        prefixes.insert(prefix);
        if prefixes.len() >= AI_KV_MAX_PREFIX_GROUPS {
            break;
        }
    }

    let mut out = String::new();
    let mut included = 0usize;
    for prefix in prefixes {
        let line = format!("KEY_PREFIX {prefix}\n");
        if out.len().saturating_add(line.len()) > max_bytes {
            break;
        }
        out.push_str(&line);
        included = included.saturating_add(1);
    }

    (
        out,
        AiSchemaContextSummary {
            tables_included: included,
            columns_included: 0,
            rows_sent: 0,
        },
    )
}

/// Build strictly **schema-only** context for an optional active connection ID (`session_id`).
///
/// Guarantees:
/// - `summary.rows_sent` is ALWAYS `0`.
/// - Never executes `SELECT` queries, document `find()`, or KV `GET` value reads.
/// - Output is hard-capped to `MAX_AI_SCHEMA_CONTEXT_BYTES` (24 KiB).
pub async fn build_schema_only_context(
    state: &AppState,
    session_id: Option<&str>,
    include_schema_context: bool,
) -> CairnResult<ResolvedAiSchemaContext> {
    let Some(raw_session_id) = session_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(ResolvedAiSchemaContext {
            engine: None,
            dialect: None,
            profile_id: Uuid::nil(),
            environment: EnvironmentTag::Development,
            read_only: true,
            schema_text: None,
            summary: AiSchemaContextSummary::default(),
        });
    };

    let connection_id = Uuid::parse_str(raw_session_id).map_err(|_| {
        CairnError::invalid_input(format!("invalid sessionId UUID `{raw_session_id}`"))
    })?;
    let (driver, profile_id, environment, read_only) =
        lookup_connection(state, connection_id).await?;
    let engine = driver.engine_id();
    let dialect = driver
        .relational()
        .map(|r| r.dialect())
        .or_else(|| engine.default_dialect());

    if !include_schema_context {
        return Ok(ResolvedAiSchemaContext {
            engine: Some(engine),
            dialect,
            profile_id,
            environment,
            read_only,
            schema_text: None,
            summary: AiSchemaContextSummary::default(),
        });
    }

    let ctx = ExecutionContext::new(profile_id, environment, true);
    let (schema_text, summary) = if let Some(rel) = driver.relational() {
        let cached = run_store_blocking(state.store.clone(), move |store| {
            store.schema_cache().get_fresh(profile_id)
        })
        .await
        .ok()
        .flatten();

        let schema_opt = match cached {
            Some(s) => Some(s),
            None => match rel.introspect_schema(&ctx).await {
                Ok(fresh) => {
                    let for_cache = fresh.clone();
                    let _ = run_store_blocking(state.store.clone(), move |store| {
                        store.schema_cache().put(
                            profile_id,
                            &for_cache,
                            DEFAULT_SCHEMA_CACHE_TTL_SECS,
                        )
                    })
                    .await;
                    Some(fresh)
                }
                Err(_) => None,
            },
        };

        match schema_opt {
            Some(schema) => {
                let (text, summary) =
                    format_relational_schema_only_summary(&schema, MAX_AI_SCHEMA_CONTEXT_BYTES);
                if text.is_empty() {
                    (None, summary)
                } else {
                    (Some(text), summary)
                }
            }
            None => (None, AiSchemaContextSummary::default()),
        }
    } else if let Some(doc) = driver.document() {
        match doc.list_collections(&ctx).await {
            Ok(collections) => {
                let (text, summary) =
                    format_document_collections_summary(&collections, MAX_AI_SCHEMA_CONTEXT_BYTES);
                if text.is_empty() {
                    (None, summary)
                } else {
                    (Some(text), summary)
                }
            }
            Err(_) => (None, AiSchemaContextSummary::default()),
        }
    } else if let Some(kv) = driver.key_value() {
        // Strictly cursor-based SCAN only — NEVER `KEYS *`, NEVER `get_value`.
        match kv.scan_keys(&ctx, 0, None, AI_KV_SCAN_SAMPLE_COUNT).await {
            Ok(page) => {
                let (text, summary) =
                    format_kv_key_prefix_summary(&page.keys, MAX_AI_SCHEMA_CONTEXT_BYTES);
                if text.is_empty() {
                    (None, summary)
                } else {
                    (Some(text), summary)
                }
            }
            Err(_) => (None, AiSchemaContextSummary::default()),
        }
    } else {
        (None, AiSchemaContextSummary::default())
    };

    Ok(ResolvedAiSchemaContext {
        engine: Some(engine),
        dialect,
        profile_id,
        environment,
        read_only,
        schema_text,
        summary: AiSchemaContextSummary {
            rows_sent: 0,
            ..summary
        },
    })
}

/// Service implementation for `get_ai_config`.
pub async fn get_ai_config_impl(state: &AppState) -> CairnResult<AiConfigView> {
    let settings = run_store_blocking(state.store.clone(), |store| store.settings().get()).await?;
    let effective = resolve_effective_security_policy_async(state).await?;

    let provider =
        AiProviderId::parse_str(&settings.ai.provider).unwrap_or(AiProviderId::Anthropic);
    let effective_model = effective_model_for(provider, &settings.ai.model);
    let blocked_by_air_gap =
        effective.air_gapped && !is_loopback_ai_endpoint(provider, settings.ai.base_url.as_deref());

    let mut provider_credentials = HashMap::with_capacity(AiProviderId::ALL.len());
    for &p in AiProviderId::ALL {
        let status = query_provider_credential_status(state, p).await;
        provider_credentials.insert(p.as_str().to_string(), status);
    }
    let active_status = provider_credentials
        .get(provider.as_str())
        .copied()
        .unwrap_or_default();

    Ok(AiConfigView {
        provider: provider.as_str().to_string(),
        model: settings.ai.model,
        effective_model,
        base_url: settings.ai.base_url,
        aws_region: settings.ai.aws_region,
        aws_access_key_id: settings.ai.aws_access_key_id,
        max_tokens: settings.ai.max_tokens,
        include_schema_context: settings.ai.include_schema_context,
        has_api_key: active_status.has_api_key,
        has_aws_secret_key: active_status.has_aws_secret_key,
        has_aws_session_token: active_status.has_aws_session_token,
        air_gapped: effective.air_gapped,
        blocked_by_air_gap,
        provider_presets: build_provider_presets(),
        provider_credentials,
    })
}

/// Service implementation for `save_ai_config`.
pub async fn save_ai_config_impl(
    state: &AppState,
    request: SaveAiConfigRequest,
) -> CairnResult<AiConfigView> {
    let provider = AiProviderId::parse_str(&request.provider)?;

    let new_model = request.model.clone();
    let new_base_url = request.base_url.clone();
    let new_aws_region = request.aws_region.clone();
    let new_aws_access_key_id = request.aws_access_key_id.clone();
    let new_max_tokens = request.max_tokens;
    let new_include_schema = request.include_schema_context;
    let provider_str = provider.as_str().to_string();

    let saved_ai = run_store_blocking(state.store.clone(), move |store| {
        let mut settings = store.settings().get()?;
        let same_provider = settings.ai.provider.eq_ignore_ascii_case(&provider_str);

        let updated_model = match new_model {
            Some(m) => m,
            None if same_provider => settings.ai.model.clone(),
            None => String::new(),
        };
        let updated_base_url = match new_base_url {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(validate_ai_base_url(trimmed)?)
                }
            }
            None if same_provider => settings.ai.base_url.clone(),
            None => None,
        };
        let updated_aws_region = match new_aws_region.as_deref().map(str::trim) {
            Some(r) if !r.is_empty() => normalize_ai_aws_region(r)?,
            _ => settings.ai.aws_region.clone(),
        };
        let updated_aws_access_key_id = match new_aws_access_key_id {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            None => settings.ai.aws_access_key_id.clone(),
        };

        settings.ai = AiSettings {
            provider: provider_str,
            model: updated_model,
            base_url: updated_base_url,
            aws_region: updated_aws_region,
            aws_access_key_id: updated_aws_access_key_id,
            max_tokens: new_max_tokens.unwrap_or(settings.ai.max_tokens),
            include_schema_context: new_include_schema
                .unwrap_or(settings.ai.include_schema_context),
        };
        store.settings().set(&settings)?;
        Ok(settings.ai)
    })
    .await?;

    let keychain_id = ai_provider_keychain_id(provider);
    if request.clear_secrets == Some(true) {
        delete_provider_ai_credentials(state, provider).await?;
    }

    if let Some(api_key) = request
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        state
            .credentials
            .store_secret(
                keychain_id,
                CredentialKind::AiApiKey,
                SecretString::new(api_key.to_string()),
            )
            .await?;
    }
    if let Some(secret_key) = request
        .aws_secret_access_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        state
            .credentials
            .store_secret(
                keychain_id,
                CredentialKind::AiAwsSecretKey,
                SecretString::new(secret_key.to_string()),
            )
            .await?;
    }
    if let Some(session_token) = request
        .aws_session_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        state
            .credentials
            .store_secret(
                keychain_id,
                CredentialKind::AiAwsSessionToken,
                SecretString::new(session_token.to_string()),
            )
            .await?;
    }

    let eff_model = effective_model_for(provider, &saved_ai.model);
    record_ai_audit(
        state,
        keychain_id,
        EngineId::Sqlite,
        EnvironmentTag::Development,
        false,
        &format!(
            "AI_SAVE_CONFIG provider={} model={}",
            provider.as_str(),
            eff_model
        ),
        AuditOutcome::Succeeded,
        0,
        None,
    )
    .await;

    get_ai_config_impl(state).await
}

/// Service implementation for `clear_ai_credentials`.
pub async fn clear_ai_credentials_impl(
    state: &AppState,
    provider: String,
) -> CairnResult<AiConfigView> {
    let provider_id = AiProviderId::parse_str(&provider)?;
    delete_provider_ai_credentials(state, provider_id).await?;

    record_ai_audit(
        state,
        ai_provider_keychain_id(provider_id),
        EngineId::Sqlite,
        EnvironmentTag::Development,
        false,
        &format!("AI_CLEAR_CREDENTIALS provider={}", provider_id.as_str()),
        AuditOutcome::Succeeded,
        0,
        None,
    )
    .await;

    get_ai_config_impl(state).await
}

/// Service implementation for `test_ai_connection`.
pub async fn test_ai_connection_impl(
    state: &AppState,
    request: Option<TestAiConnectionRequest>,
) -> CairnResult<AiConnectionTestResult> {
    let settings = run_store_blocking(state.store.clone(), |store| store.settings().get()).await?;
    let effective = resolve_effective_security_policy_async(state).await?;
    let req = request.unwrap_or_default();

    let provider = match req
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(p) => AiProviderId::parse_str(p)?,
        None => AiProviderId::parse_str(&settings.ai.provider).unwrap_or(AiProviderId::Anthropic),
    };
    let same_provider = settings.ai.provider.eq_ignore_ascii_case(provider.as_str());

    let model_raw = match req.model.as_deref() {
        Some(m) => m.trim().to_string(),
        None if same_provider => settings.ai.model.clone(),
        None => String::new(),
    };
    let effective_model = effective_model_for(provider, &model_raw);

    let base_url = match req.base_url.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(validate_ai_base_url(trimmed)?)
            }
        }
        None if same_provider => settings.ai.base_url.clone(),
        None => None,
    };

    let aws_region = match req.aws_region.as_deref().map(str::trim) {
        Some(r) if !r.is_empty() => normalize_ai_aws_region(r)?,
        _ => settings.ai.aws_region.clone(),
    };

    let aws_access_key_id = match req.aws_access_key_id.as_deref() {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        None => settings.ai.aws_access_key_id.clone(),
    };

    let keychain_id = ai_provider_keychain_id(provider);

    // Fail-closed Air-Gap enforcement BEFORE any outbound network call.
    if effective.air_gapped && !is_loopback_ai_endpoint(provider, base_url.as_deref()) {
        record_ai_audit(
            state,
            keychain_id,
            EngineId::Sqlite,
            EnvironmentTag::Development,
            true,
            &format!(
                "AI_TEST_CONNECTION provider={} model={}",
                provider.as_str(),
                effective_model
            ),
            AuditOutcome::Denied,
            0,
            Some("POLICY_DENIED".to_string()),
        )
        .await;
        return Err(CairnError::policy_denied(
            "AI requests to external providers are blocked in Air-Gapped offline mode",
        ));
    }

    let creds = load_provider_credentials(
        state,
        provider,
        aws_access_key_id,
        req.api_key.as_deref(),
        req.aws_secret_access_key.as_deref(),
        req.aws_session_token.as_deref(),
    )
    .await?;

    let ai_config = AiRequestConfig {
        provider,
        model: effective_model.clone(),
        base_url,
        aws_region,
        max_tokens: AI_TEST_CONNECTION_MAX_TOKENS,
        timeout_ms: AI_TEST_CONNECTION_TIMEOUT_MS,
    };
    let probe_req = AiChatRequest {
        system_prompt: "Connectivity probe. Reply concisely with OK.".to_string(),
        messages: vec![AiChatMessage::user("Reply with OK")],
    };

    let started = Instant::now();
    let cancel = CancellationToken::new();
    match send_ai_chat(&ai_config, &creds, &probe_req, None, None, &cancel).await {
        Ok(resp) => {
            let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            record_ai_audit(
                state,
                keychain_id,
                EngineId::Sqlite,
                EnvironmentTag::Development,
                true,
                &format!(
                    "AI_TEST_CONNECTION provider={} model={}",
                    provider.as_str(),
                    resp.model
                ),
                AuditOutcome::Succeeded,
                latency_ms,
                None,
            )
            .await;
            Ok(AiConnectionTestResult {
                ok: true,
                provider: provider.as_str().to_string(),
                model: resp.model,
                latency_ms,
                detail: format!("Connected ({latency_ms} ms)"),
            })
        }
        Err(err) => {
            let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let detail = redact_ai_error_text(&err.to_string(), &creds);
            record_ai_audit(
                state,
                keychain_id,
                EngineId::Sqlite,
                EnvironmentTag::Development,
                true,
                &format!(
                    "AI_TEST_CONNECTION provider={} model={}",
                    provider.as_str(),
                    effective_model
                ),
                AuditOutcome::Failed,
                latency_ms,
                Some(err.code().to_string()),
            )
            .await;
            Ok(AiConnectionTestResult {
                ok: false,
                provider: provider.as_str().to_string(),
                model: effective_model,
                latency_ms,
                detail,
            })
        }
    }
}

fn validate_bounded_optional<'a>(
    value: Option<&'a str>,
    max_bytes: usize,
    label: &str,
) -> CairnResult<Option<&'a str>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > max_bytes {
        return Err(CairnError::invalid_input(format!(
            "{label} exceeds maximum allowed size of {max_bytes} bytes"
        )));
    }
    Ok(Some(trimmed))
}

fn sanitize_chat_history(history: &[AiChatMessage]) -> CairnResult<Vec<AiChatMessage>> {
    let start = history.len().saturating_sub(MAX_AI_HISTORY_TURNS);
    let mut sanitized: Vec<AiChatMessage> = Vec::with_capacity(history.len().saturating_sub(start));
    for msg in &history[start..] {
        let role = msg.role.trim().to_ascii_lowercase();
        if role != "user" && role != "assistant" {
            return Err(CairnError::invalid_input(format!(
                "invalid AI chat history role `{}` (expected `user` or `assistant`)",
                msg.role
            )));
        }
        let content = msg.content.trim();
        if content.is_empty() {
            continue;
        }
        if content.len() > MAX_AI_HISTORY_MESSAGE_BYTES {
            return Err(CairnError::invalid_input(format!(
                "AI chat history message exceeds maximum allowed size of {MAX_AI_HISTORY_MESSAGE_BYTES} bytes"
            )));
        }
        // Providers such as Anthropic and Bedrock require conversation history to start with
        // a `user` turn and strictly alternate `user` / `assistant`.
        if sanitized.is_empty() && role != "user" {
            continue;
        }
        if let Some(prev) = sanitized.last_mut() {
            if prev.role == role {
                if role == "user" {
                    // Replace an earlier unanswered (failed) `user` turn with the latest `user` turn
                    // so retry after an error never sends consecutive `user` roles (HTTP 400).
                    prev.content = content.to_string();
                } else {
                    // Keep consecutive `assistant` content bounded and valid within the cap.
                    if prev
                        .content
                        .len()
                        .saturating_add(2)
                        .saturating_add(content.len())
                        <= MAX_AI_HISTORY_MESSAGE_BYTES
                    {
                        prev.content.push_str("\n\n");
                        prev.content.push_str(content);
                    } else {
                        prev.content = content.to_string();
                    }
                }
                continue;
            }
        }
        sanitized.push(AiChatMessage {
            role,
            content: content.to_string(),
        });
    }
    // `ai_assist_impl` always appends the new `user` prompt right after sanitized history.
    // Drop any trailing unanswered `user` turn left over from a prior failed request so the
    // final payload strictly alternates `user -> assistant -> ... -> user`.
    while sanitized.last().is_some_and(|m| m.role == "user") {
        sanitized.pop();
    }
    Ok(sanitized)
}

fn compose_user_prompt(
    task_kind: AiTaskKind,
    prompt: &str,
    current_sql: Option<&str>,
    error_message: Option<&str>,
    explain_plan_summary: Option<&str>,
) -> String {
    let mut out = Redactor::redact(prompt);

    if let Some(sql) = current_sql {
        let redacted_sql = Redactor::redact(sql);
        let heading = match task_kind {
            AiTaskKind::InlineEdit => "Target SQL / selection to edit",
            AiTaskKind::IndexAdvisor => "Query / schema DDL to analyze",
            AiTaskKind::MigrationReview => "Schema Diff migration DDL to review",
            _ => "Current query",
        };
        out.push_str(&format!("\n\n{heading}:\n```sql\n"));
        out.push_str(&redacted_sql);
        out.push_str("\n```");
    }
    if let Some(err) = error_message {
        let redacted = Redactor::redact(err);
        out.push_str("\n\nError message:\n```\n");
        out.push_str(&redacted);
        out.push_str("\n```");
    }
    if let Some(plan) = explain_plan_summary {
        let redacted = Redactor::redact(plan);
        out.push_str("\n\nEXPLAIN plan summary:\n```\n");
        out.push_str(&redacted);
        out.push_str("\n```");
    }

    out
}

/// Service implementation for `ai_assist`.
pub async fn ai_assist_impl(
    state: &AppState,
    request: AiAssistRequest,
) -> CairnResult<AiAssistResponse> {
    let prompt = request.prompt.trim();
    if prompt.is_empty() {
        return Err(CairnError::invalid_input("AI prompt must not be empty"));
    }
    if prompt.len() > MAX_AI_PROMPT_BYTES {
        return Err(CairnError::invalid_input(format!(
            "AI prompt exceeds maximum allowed size of {MAX_AI_PROMPT_BYTES} bytes"
        )));
    }

    let current_sql = validate_bounded_optional(
        request.current_sql.as_deref(),
        MAX_AI_CURRENT_SQL_BYTES,
        "currentSql",
    )?;
    let error_message = validate_bounded_optional(
        request.error_message.as_deref(),
        MAX_AI_ERROR_MESSAGE_BYTES,
        "errorMessage",
    )?;
    let explain_plan_summary = validate_bounded_optional(
        request.explain_plan_summary.as_deref(),
        MAX_AI_EXPLAIN_SUMMARY_BYTES,
        "explainPlanSummary",
    )?;
    let mut messages = sanitize_chat_history(&request.history)?;

    let settings = run_store_blocking(state.store.clone(), |store| store.settings().get()).await?;
    let effective = resolve_effective_security_policy_async(state).await?;

    let provider =
        AiProviderId::parse_str(&settings.ai.provider).unwrap_or(AiProviderId::Anthropic);
    let effective_model = effective_model_for(provider, &settings.ai.model);
    let task_label = task_kind_label(request.task_kind);

    // 1. Fail-closed Air-Gap enforcement BEFORE any schema lookup or network call.
    if effective.air_gapped && !is_loopback_ai_endpoint(provider, settings.ai.base_url.as_deref()) {
        record_ai_audit(
            state,
            ai_provider_keychain_id(provider),
            EngineId::Sqlite,
            EnvironmentTag::Development,
            true,
            &format!(
                "AI_ASSIST provider={} model={} task={task_label} rows=0",
                provider.as_str(),
                effective_model
            ),
            AuditOutcome::Denied,
            0,
            Some("POLICY_DENIED".to_string()),
        )
        .await;
        return Err(CairnError::policy_denied(
            "AI requests to external providers are blocked in Air-Gapped offline mode",
        ));
    }

    // 2. Build strictly Schema-ONLY context (ZERO table rows, ZERO document bodies, ZERO KV values).
    let include_schema = request
        .include_schema_context
        .unwrap_or(settings.ai.include_schema_context);
    let schema_ctx =
        build_schema_only_context(state, request.session_id.as_deref(), include_schema).await?;

    let locale = request
        .locale
        .as_deref()
        .and_then(|l| normalize_locale(l).ok())
        .unwrap_or_else(|| settings.locale.clone());

    let system_prompt = build_ai_system_prompt(
        schema_ctx.engine,
        schema_ctx.dialect,
        request.task_kind,
        &locale,
        schema_ctx.schema_text.as_deref(),
    );

    messages.push(AiChatMessage::user(compose_user_prompt(
        request.task_kind,
        prompt,
        current_sql,
        error_message,
        explain_plan_summary,
    )));

    let creds = load_provider_credentials(
        state,
        provider,
        settings.ai.aws_access_key_id.clone(),
        None,
        None,
        None,
    )
    .await?;

    let ai_config = AiRequestConfig {
        provider,
        model: effective_model.clone(),
        base_url: settings.ai.base_url.clone(),
        aws_region: settings.ai.aws_region.clone(),
        max_tokens: settings.ai.max_tokens,
        timeout_ms: DEFAULT_AI_TIMEOUT_MS,
    };
    let chat_req = AiChatRequest {
        system_prompt,
        messages,
    };

    let audit_engine = schema_ctx.engine.unwrap_or(EngineId::Sqlite);
    let audit_summary = format!(
        "AI_ASSIST provider={} model={} task={task_label} tables={} rows=0",
        provider.as_str(),
        effective_model,
        schema_ctx.summary.tables_included
    );

    let started = Instant::now();
    let cancel = CancellationToken::new();
    match send_ai_chat(
        &ai_config,
        &creds,
        &chat_req,
        schema_ctx.engine,
        schema_ctx.dialect,
        &cancel,
    )
    .await
    {
        Ok(mut resp) => {
            enforce_task_query_safety(request.task_kind, &mut resp.suggested_queries);
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            record_ai_audit(
                state,
                schema_ctx.profile_id,
                audit_engine,
                schema_ctx.environment,
                schema_ctx.read_only,
                &audit_summary,
                AuditOutcome::Succeeded,
                elapsed_ms,
                None,
            )
            .await;

            // NEVER execute suggested queries here; return classified blocks to UI.
            Ok(AiAssistResponse {
                reply: resp.reply,
                suggested_queries: resp.suggested_queries,
                provider: resp.provider.as_str().to_string(),
                model: resp.model,
                usage: resp.usage,
                context_summary: AiSchemaContextSummary {
                    rows_sent: 0,
                    ..schema_ctx.summary
                },
            })
        }
        Err(err) => {
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            record_ai_audit(
                state,
                schema_ctx.profile_id,
                audit_engine,
                schema_ctx.environment,
                schema_ctx.read_only,
                &audit_summary,
                AuditOutcome::Failed,
                elapsed_ms,
                Some(err.code().to_string()),
            )
            .await;
            Err(match err {
                CairnError::PolicyDenied(msg) => {
                    CairnError::policy_denied(redact_ai_error_text(&msg, &creds))
                }
                CairnError::InvalidInput(msg) => {
                    CairnError::invalid_input(redact_ai_error_text(&msg, &creds))
                }
                CairnError::AuthFailed(msg) => {
                    CairnError::auth_failed(redact_ai_error_text(&msg, &creds))
                }
                CairnError::Network(msg) => CairnError::network(redact_ai_error_text(&msg, &creds)),
                CairnError::Tls(msg) => CairnError::tls(redact_ai_error_text(&msg, &creds)),
                CairnError::Timeout(msg) => CairnError::timeout(redact_ai_error_text(&msg, &creds)),
                CairnError::Cancelled => CairnError::Cancelled,
                CairnError::Protocol(msg) => {
                    CairnError::protocol(redact_ai_error_text(&msg, &creds))
                }
                other => CairnError::internal(redact_ai_error_text(&other.to_string(), &creds)),
            })
        }
    }
}

#[tauri::command]
pub async fn get_ai_config(state: State<'_, AppState>) -> Result<AiConfigView, IpcError> {
    get_ai_config_impl(&state).await.map_err(Into::into)
}

#[tauri::command]
pub async fn save_ai_config(
    state: State<'_, AppState>,
    request: SaveAiConfigRequest,
) -> Result<AiConfigView, IpcError> {
    save_ai_config_impl(&state, request)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn clear_ai_credentials(
    state: State<'_, AppState>,
    provider: String,
) -> Result<AiConfigView, IpcError> {
    clear_ai_credentials_impl(&state, provider)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn test_ai_connection(
    state: State<'_, AppState>,
    request: Option<TestAiConnectionRequest>,
) -> Result<AiConnectionTestResult, IpcError> {
    test_ai_connection_impl(&state, request)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn ai_assist(
    state: State<'_, AppState>,
    request: AiAssistRequest,
) -> Result<AiAssistResponse, IpcError> {
    ai_assist_impl(&state, request).await.map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_connection_token_budget_accommodates_reasoning_models() {
        const { assert!(AI_TEST_CONNECTION_MAX_TOKENS >= 256) };
    }

    #[test]
    fn sanitize_chat_history_drops_trailing_and_consecutive_unanswered_user_turns() {
        let history = vec![
            AiChatMessage::assistant("orphaned leading assistant"),
            AiChatMessage::user("failed first attempt"),
            AiChatMessage::user("successful question"),
            AiChatMessage::assistant("helpful answer"),
            AiChatMessage::user("unanswered failed follow-up"),
        ];
        let sanitized = sanitize_chat_history(&history).expect("valid history");
        assert_eq!(sanitized.len(), 2);
        assert_eq!(sanitized[0].role, "user");
        assert_eq!(sanitized[0].content, "successful question");
        assert_eq!(sanitized[1].role, "assistant");
        assert_eq!(sanitized[1].content, "helpful answer");
    }

    #[test]
    fn sanitize_chat_history_merges_consecutive_assistant_turns() {
        let history = vec![
            AiChatMessage::user("q1"),
            AiChatMessage::assistant("part 1"),
            AiChatMessage::assistant("part 2"),
        ];
        let sanitized = sanitize_chat_history(&history).expect("valid history");
        assert_eq!(sanitized.len(), 2);
        assert_eq!(sanitized[1].role, "assistant");
        assert_eq!(sanitized[1].content, "part 1\n\npart 2");
    }
}
