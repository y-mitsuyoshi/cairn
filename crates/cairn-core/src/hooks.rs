//! Open-core Dependency Injection (DI) hooks for credentials, execution policy, and audit logging.

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::RwLock;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::context::{now_epoch_ms, EnvironmentTag, ExecutionContext};
use crate::driver::EngineId;
use crate::error::{CairnError, CairnResult};
use crate::lexer::{SqlStatement, StatementKind};
use crate::secret::{Redactor, SecretString};

/// Secret slot classification managed by `CredentialProvider`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    DatabasePassword,
    ApiToken,
    SshPassword,
    SshPrivateKey,
    SshPassphrase,
    CloudCredential,
    AiApiKey,
    AiAwsSecretKey,
    AiAwsSessionToken,
    AwsAccessKeyId,
    AwsSecretAccessKey,
    AwsSessionToken,
    GcpServiceAccountJson,
    AzureClientSecret,
    AzureRefreshToken,
    SnowflakePrivateKeyPem,
    CosmosMasterKey,
}

impl CredentialKind {
    /// Complete slice of all credential slots for lifecycle cleanup and iteration.
    pub const ALL: &'static [Self] = &[
        Self::DatabasePassword,
        Self::ApiToken,
        Self::SshPassword,
        Self::SshPrivateKey,
        Self::SshPassphrase,
        Self::CloudCredential,
        Self::AiApiKey,
        Self::AiAwsSecretKey,
        Self::AiAwsSessionToken,
        Self::AwsAccessKeyId,
        Self::AwsSecretAccessKey,
        Self::AwsSessionToken,
        Self::GcpServiceAccountJson,
        Self::AzureClientSecret,
        Self::AzureRefreshToken,
        Self::SnowflakePrivateKeyPem,
        Self::CosmosMasterKey,
    ];

    /// Stable snake_case identifier for this credential slot.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DatabasePassword => "database_password",
            Self::ApiToken => "api_token",
            Self::SshPassword => "ssh_password",
            Self::SshPrivateKey => "ssh_private_key",
            Self::SshPassphrase => "ssh_passphrase",
            Self::CloudCredential => "cloud_credential",
            Self::AiApiKey => "ai_api_key",
            Self::AiAwsSecretKey => "ai_aws_secret_key",
            Self::AiAwsSessionToken => "ai_aws_session_token",
            Self::AwsAccessKeyId => "aws_access_key_id",
            Self::AwsSecretAccessKey => "aws_secret_access_key",
            Self::AwsSessionToken => "aws_session_token",
            Self::GcpServiceAccountJson => "gcp_service_account_json",
            Self::AzureClientSecret => "azure_client_secret",
            Self::AzureRefreshToken => "azure_refresh_token",
            Self::SnowflakePrivateKeyPem => "snowflake_private_key_pem",
            Self::CosmosMasterKey => "cosmos_master_key",
        }
    }

    /// Parse a snake_case credential slot identifier.
    pub fn parse_str(raw: &str) -> CairnResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "database_password" => Ok(Self::DatabasePassword),
            "api_token" => Ok(Self::ApiToken),
            "ssh_password" => Ok(Self::SshPassword),
            "ssh_private_key" => Ok(Self::SshPrivateKey),
            "ssh_passphrase" => Ok(Self::SshPassphrase),
            "cloud_credential" => Ok(Self::CloudCredential),
            "ai_api_key" => Ok(Self::AiApiKey),
            "ai_aws_secret_key" => Ok(Self::AiAwsSecretKey),
            "ai_aws_session_token" => Ok(Self::AiAwsSessionToken),
            "aws_access_key_id" => Ok(Self::AwsAccessKeyId),
            "aws_secret_access_key" => Ok(Self::AwsSecretAccessKey),
            "aws_session_token" => Ok(Self::AwsSessionToken),
            "gcp_service_account_json" => Ok(Self::GcpServiceAccountJson),
            "azure_client_secret" => Ok(Self::AzureClientSecret),
            "azure_refresh_token" => Ok(Self::AzureRefreshToken),
            "snowflake_private_key_pem" => Ok(Self::SnowflakePrivateKeyPem),
            "cosmos_master_key" => Ok(Self::CosmosMasterKey),
            other => Err(CairnError::invalid_input(format!(
                "unsupported credential kind `{other}`"
            ))),
        }
    }
}

impl fmt::Display for CredentialKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for CredentialKind {
    type Err = CairnError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse_str(s)
    }
}

/// Return all `CredentialKind` variants (for profile secret save/delete cleanup).
pub fn all_credential_kinds() -> &'static [CredentialKind] {
    CredentialKind::ALL
}

/// DI Hook 1: Secret storage and dynamic credential resolution.
#[async_trait]
pub trait CredentialProvider: Send + Sync {
    async fn resolve_secret(
        &self,
        profile_id: Uuid,
        kind: CredentialKind,
    ) -> CairnResult<Option<SecretString>>;

    async fn store_secret(
        &self,
        profile_id: Uuid,
        kind: CredentialKind,
        secret: SecretString,
    ) -> CairnResult<()>;

    async fn delete_secret(&self, profile_id: Uuid, kind: CredentialKind) -> CairnResult<()>;
}

/// In-memory `CredentialProvider` suitable for ephemeral sessions and deterministic tests.
#[derive(Default)]
pub struct MemoryCredentialProvider {
    secrets: RwLock<HashMap<(Uuid, CredentialKind), SecretString>>,
}

impl MemoryCredentialProvider {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl CredentialProvider for MemoryCredentialProvider {
    async fn resolve_secret(
        &self,
        profile_id: Uuid,
        kind: CredentialKind,
    ) -> CairnResult<Option<SecretString>> {
        let guard = self
            .secrets
            .read()
            .map_err(|_| CairnError::internal("credential lock poisoned"))?;
        Ok(guard.get(&(profile_id, kind)).cloned())
    }

    async fn store_secret(
        &self,
        profile_id: Uuid,
        kind: CredentialKind,
        secret: SecretString,
    ) -> CairnResult<()> {
        let mut guard = self
            .secrets
            .write()
            .map_err(|_| CairnError::internal("credential lock poisoned"))?;
        guard.insert((profile_id, kind), secret);
        Ok(())
    }

    async fn delete_secret(&self, profile_id: Uuid, kind: CredentialKind) -> CairnResult<()> {
        let mut guard = self
            .secrets
            .write()
            .map_err(|_| CairnError::internal("credential lock poisoned"))?;
        guard.remove(&(profile_id, kind));
        Ok(())
    }
}

/// Operation kinds for Document paradigm policy evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentOpKind {
    Find,
    AggregateReadOnly,
    AggregateWithWriteStage,
    Insert,
    ReplaceOne,
    UpdateMany,
    DeleteOne,
    DeleteMany,
    DropCollection,
    DropDatabase,
}

impl DocumentOpKind {
    pub fn is_read_only(self) -> bool {
        matches!(self, Self::Find | Self::AggregateReadOnly)
    }
}

/// Normalized intent submitted to `PreExecutionPolicy::evaluate` before any driver runs.
#[derive(Debug, Clone)]
pub enum ExecutionIntent {
    RelationalSql {
        context: ExecutionContext,
        engine: EngineId,
        sql: String,
        statements: Vec<SqlStatement>,
    },
    DocumentOperation {
        context: ExecutionContext,
        engine: EngineId,
        database: String,
        collection: String,
        operation: DocumentOpKind,
        empty_filter: bool,
    },
    KeyValueCommand {
        context: ExecutionContext,
        engine: EngineId,
        command: Vec<String>,
    },
}

/// Policy evaluation decision returned by `PreExecutionPolicy`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PolicyDecision {
    Allow,
    RequireConfirmation { reason: String },
    Deny { reason: String },
}

/// DI Hook 2: Execution pre-flight safety and governance gate.
#[async_trait]
pub trait PreExecutionPolicy: Send + Sync {
    async fn evaluate(&self, intent: &ExecutionIntent) -> CairnResult<PolicyDecision>;
}

const KV_READ_ONLY_COMMANDS: &[&str] = &[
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
    "SELECT",
    "ROLE",
];

const KV_CLUSTER_READ_ONLY_SUBCOMMANDS: &[&str] = &[
    "INFO",
    "NODES",
    "SLOTS",
    "SHARDS",
    "KEYSLOT",
    "COUNTKEYSINSLOT",
    "GETKEYSINSLOT",
    "LINKS",
    "MYID",
    "MYSHARDID",
];

const KV_SENTINEL_READ_ONLY_SUBCOMMANDS: &[&str] = &[
    "MASTERS",
    "MASTER",
    "REPLICAS",
    "SLAVES",
    "SENTINELS",
    "GET-MASTER-ADDR-BY-NAME",
    "CKQUORUM",
    "MYID",
];

const KV_MEMORY_READ_ONLY_SUBCOMMANDS: &[&str] = &["USAGE", "STATS", "DOCTOR", "MALLOC-STATS"];

const KV_CLIENT_READ_ONLY_SUBCOMMANDS: &[&str] = &["LIST", "INFO", "ID", "GETNAME", "GETREDIR"];

const KV_SLOWLOG_READ_ONLY_SUBCOMMANDS: &[&str] = &["GET", "LEN"];

const KV_OBJECT_READ_ONLY_SUBCOMMANDS: &[&str] =
    &["ENCODING", "FREQ", "IDLETIME", "REFCOUNT", "HELP"];

const KV_DANGEROUS_COMMANDS: &[&str] = &[
    "FLUSHALL",
    "FLUSHDB",
    "KEYS",
    "CONFIG",
    "SHUTDOWN",
    "DEBUG",
    "SLAVEOF",
    "REPLICAOF",
    "EVAL",
    "EVALSHA",
    "EVAL_RO",
    "EVALSHA_RO",
    "FCALL",
    "FCALL_RO",
    "FUNCTION",
    "MODULE",
    "SAVE",
    "FAILOVER",
    "SCRIPT",
    "ACL",
    "SWAPDB",
    "RESTORE",
    "MIGRATE",
    "BGSAVE",
    "BGREWRITEAOF",
];

const MEMCACHED_READ_ONLY_COMMANDS: &[&str] = &["GET", "GETS", "VERSION"];

const MEMCACHED_READ_ONLY_STATS_SUBCOMMANDS: &[&str] =
    &["ITEMS", "SLABS", "SETTINGS", "SIZES", "CONNS", "CACHEDUMP"];

/// Default open-source `PreExecutionPolicy` enforcing Read-Only mode, Production safeguards,
/// destructive SQL/Document checks, and Redis/Valkey `KEYS *` / flush guards.
#[derive(Debug, Default, Clone)]
pub struct DefaultSafetyPolicy;

impl DefaultSafetyPolicy {
    pub fn new() -> Self {
        Self
    }

    fn evaluate_relational(ctx: &ExecutionContext, statements: &[SqlStatement]) -> PolicyDecision {
        for stmt in statements {
            if ctx.read_only && stmt.kind != StatementKind::Read {
                return PolicyDecision::Deny {
                    reason: format!(
                        "Read-only mode blocks {:?} statement (`{}`)",
                        stmt.kind,
                        stmt.first_keyword.as_deref().unwrap_or("UNKNOWN")
                    ),
                };
            }
        }

        for stmt in statements {
            if stmt.is_destructive_ddl && !ctx.confirmed_dangerous {
                return PolicyDecision::RequireConfirmation {
                    reason: format!(
                        "Destructive DDL (`{}`) on {} environment requires explicit confirmation",
                        stmt.first_keyword.as_deref().unwrap_or("DDL"),
                        ctx.environment.as_str()
                    ),
                };
            }

            let kw = stmt.first_keyword.as_deref().unwrap_or("");
            if matches!(kw, "UPDATE" | "DELETE")
                && !stmt.has_where_clause
                && !ctx.confirmed_dangerous
            {
                return PolicyDecision::RequireConfirmation {
                    reason: format!(
                        "{kw} without a top-level WHERE clause on {} environment requires explicit confirmation",
                        ctx.environment.as_str()
                    ),
                };
            }

            if ctx.environment.is_production()
                && matches!(
                    stmt.kind,
                    StatementKind::Write | StatementKind::Ddl | StatementKind::Unknown
                )
                && !ctx.confirmed_dangerous
            {
                return PolicyDecision::RequireConfirmation {
                    reason: format!(
                        "Modifying operation (`{}`) on Production environment requires explicit confirmation",
                        stmt.first_keyword.as_deref().unwrap_or("UNKNOWN")
                    ),
                };
            }
        }

        PolicyDecision::Allow
    }

    fn evaluate_document(
        ctx: &ExecutionContext,
        database: &str,
        collection: &str,
        operation: DocumentOpKind,
        empty_filter: bool,
    ) -> PolicyDecision {
        if ctx.read_only && !operation.is_read_only() {
            return PolicyDecision::Deny {
                reason: format!(
                    "Read-only mode blocks document operation `{operation:?}` on `{database}.{collection}`"
                ),
            };
        }

        let is_destructive = matches!(
            operation,
            DocumentOpKind::DropCollection | DocumentOpKind::DropDatabase
        ) || (matches!(
            operation,
            DocumentOpKind::DeleteMany | DocumentOpKind::UpdateMany | DocumentOpKind::ReplaceOne
        ) && empty_filter);

        if is_destructive && !ctx.confirmed_dangerous {
            return PolicyDecision::RequireConfirmation {
                reason: format!(
                    "Destructive document operation `{operation:?}` on `{database}.{collection}` ({}) requires explicit confirmation",
                    ctx.environment.as_str()
                ),
            };
        }

        if ctx.environment.is_production() && !operation.is_read_only() && !ctx.confirmed_dangerous
        {
            return PolicyDecision::RequireConfirmation {
                reason: format!(
                    "Write document operation `{operation:?}` on Production `{database}.{collection}` requires explicit confirmation"
                ),
            };
        }

        PolicyDecision::Allow
    }

    fn evaluate_kv(ctx: &ExecutionContext, engine: EngineId, command: &[String]) -> PolicyDecision {
        let Some(first) = command.first() else {
            return PolicyDecision::Deny {
                reason: "Empty Key-Value command".to_string(),
            };
        };
        let cmd = first.trim().to_ascii_uppercase();
        if cmd.is_empty() {
            return PolicyDecision::Deny {
                reason: "Empty Key-Value command".to_string(),
            };
        }

        if engine == EngineId::Memcached {
            let subcmd = command.get(1).map(|s| s.trim().to_ascii_uppercase());
            let is_read = match cmd.as_str() {
                "LRU_CRAWLER" => subcmd.as_deref() == Some("METADUMP"),
                "STATS" => match subcmd.as_deref() {
                    None | Some("") => true,
                    Some(sub) => MEMCACHED_READ_ONLY_STATS_SUBCOMMANDS.contains(&sub),
                },
                _ => MEMCACHED_READ_ONLY_COMMANDS.contains(&cmd.as_str()),
            };
            let display_cmd = match (cmd.as_str(), subcmd.as_deref()) {
                ("LRU_CRAWLER" | "STATS", Some(sub)) if !sub.is_empty() => {
                    format!("{cmd} {sub}")
                }
                _ => cmd.clone(),
            };
            if ctx.read_only && !is_read {
                return PolicyDecision::Deny {
                    reason: format!("Read-only mode blocks Memcached command `{display_cmd}`"),
                };
            }
            if cmd == "FLUSH_ALL" && !ctx.confirmed_dangerous {
                return PolicyDecision::RequireConfirmation {
                    reason: format!(
                        "Dangerous Memcached command `FLUSH_ALL` on {} environment requires explicit confirmation",
                        ctx.environment.as_str()
                    ),
                };
            }
            if ctx.environment.is_production() && !is_read && !ctx.confirmed_dangerous {
                return PolicyDecision::RequireConfirmation {
                    reason: format!(
                        "Mutating Memcached command `{display_cmd}` on Production environment requires explicit confirmation"
                    ),
                };
            }
            return PolicyDecision::Allow;
        }

        // Structurally guard KEYS even in read-only mode because KEYS blocks production Redis/Valkey.
        if cmd == "KEYS" {
            if ctx.read_only {
                return PolicyDecision::Deny {
                    reason:
                        "KEYS command is blocked in read-only mode; use cursor-based SCAN instead"
                            .to_string(),
                };
            }
            if !ctx.confirmed_dangerous {
                return PolicyDecision::RequireConfirmation {
                    reason: "KEYS can block the Redis/Valkey event loop; prefer SCAN or explicitly confirm"
                        .to_string(),
                };
            }
        }

        let subcmd = command.get(1).map(|s| s.trim().to_ascii_uppercase());
        let (is_read, is_dangerous_subcmd) = match cmd.as_str() {
            "CLUSTER" => {
                let ro = subcmd
                    .as_deref()
                    .is_some_and(|s| KV_CLUSTER_READ_ONLY_SUBCOMMANDS.contains(&s));
                (ro, !ro)
            }
            "SENTINEL" => {
                let ro = subcmd
                    .as_deref()
                    .is_some_and(|s| KV_SENTINEL_READ_ONLY_SUBCOMMANDS.contains(&s));
                (ro, !ro)
            }
            "MEMORY" => {
                let ro = subcmd
                    .as_deref()
                    .is_some_and(|s| KV_MEMORY_READ_ONLY_SUBCOMMANDS.contains(&s));
                (ro, !ro)
            }
            "CLIENT" => {
                let ro = subcmd
                    .as_deref()
                    .is_some_and(|s| KV_CLIENT_READ_ONLY_SUBCOMMANDS.contains(&s));
                let dangerous = matches!(subcmd.as_deref(), Some("KILL" | "PAUSE"));
                (ro, dangerous)
            }
            "SLOWLOG" => {
                let ro = subcmd
                    .as_deref()
                    .is_some_and(|s| KV_SLOWLOG_READ_ONLY_SUBCOMMANDS.contains(&s));
                (ro, !ro)
            }
            "OBJECT" => {
                let ro = subcmd
                    .as_deref()
                    .is_some_and(|s| KV_OBJECT_READ_ONLY_SUBCOMMANDS.contains(&s));
                (ro, false)
            }
            _ => (KV_READ_ONLY_COMMANDS.contains(&cmd.as_str()), false),
        };

        let display_cmd = match (cmd.as_str(), subcmd.as_deref()) {
            ("CLUSTER" | "SENTINEL" | "MEMORY" | "CLIENT" | "SLOWLOG" | "OBJECT", Some(sub))
                if !sub.is_empty() =>
            {
                format!("{cmd} {sub}")
            }
            _ => cmd.clone(),
        };

        if ctx.read_only && !is_read {
            return PolicyDecision::Deny {
                reason: format!("Read-only mode blocks Key-Value command `{display_cmd}`"),
            };
        }

        if (is_dangerous_subcmd || KV_DANGEROUS_COMMANDS.contains(&cmd.as_str()))
            && !ctx.confirmed_dangerous
        {
            return PolicyDecision::RequireConfirmation {
                reason: format!(
                    "Dangerous Key-Value command `{display_cmd}` on {} environment requires explicit confirmation",
                    ctx.environment.as_str()
                ),
            };
        }

        if ctx.environment.is_production() && !is_read && !ctx.confirmed_dangerous {
            return PolicyDecision::RequireConfirmation {
                reason: format!(
                    "Mutating Key-Value command `{display_cmd}` on Production environment requires explicit confirmation"
                ),
            };
        }

        PolicyDecision::Allow
    }
}

#[async_trait]
impl PreExecutionPolicy for DefaultSafetyPolicy {
    async fn evaluate(&self, intent: &ExecutionIntent) -> CairnResult<PolicyDecision> {
        let decision = match intent {
            ExecutionIntent::RelationalSql {
                context,
                statements,
                ..
            } => Self::evaluate_relational(context, statements),
            ExecutionIntent::DocumentOperation {
                context,
                database,
                collection,
                operation,
                empty_filter,
                ..
            } => Self::evaluate_document(context, database, collection, *operation, *empty_filter),
            ExecutionIntent::KeyValueCommand {
                context,
                engine,
                command,
            } => Self::evaluate_kv(context, *engine, command),
        };
        Ok(decision)
    }
}

/// High-level outcome recorded by `AuditSink`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    Succeeded,
    Denied,
    ConfirmationRequired,
    Cancelled,
    Failed,
}

/// Redacted audit record guaranteed to contain no raw secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactedAuditEvent {
    pub event_id: Uuid,
    pub request_id: Uuid,
    pub profile_id: Uuid,
    pub engine: EngineId,
    pub environment: EnvironmentTag,
    pub read_only: bool,
    pub redacted_command: String,
    pub outcome: AuditOutcome,
    pub elapsed_ms: u64,
    pub rows_count: Option<u64>,
    pub error_code: Option<String>,
    pub timestamp_epoch_ms: u64,
}

impl RedactedAuditEvent {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        ctx: &ExecutionContext,
        engine: EngineId,
        raw_command: &str,
        outcome: AuditOutcome,
        elapsed_ms: u64,
        rows_count: Option<u64>,
        error_code: Option<String>,
    ) -> Self {
        Self {
            event_id: Uuid::new_v4(),
            request_id: ctx.request_id,
            profile_id: ctx.profile_id,
            engine,
            environment: ctx.environment,
            read_only: ctx.read_only,
            redacted_command: Redactor::redact(raw_command),
            outcome,
            elapsed_ms,
            rows_count,
            error_code,
            timestamp_epoch_ms: now_epoch_ms(),
        }
    }
}

/// DI Hook 3: Redacted audit event sink.
#[async_trait]
pub trait AuditSink: Send + Sync {
    async fn record(&self, event: RedactedAuditEvent) -> CairnResult<()>;
}

/// Default no-op `AuditSink` used when no external or persistent sink is configured.
#[derive(Debug, Default, Clone)]
pub struct NoopAuditSink;

#[async_trait]
impl AuditSink for NoopAuditSink {
    async fn record(&self, _event: RedactedAuditEvent) -> CairnResult<()> {
        Ok(())
    }
}
