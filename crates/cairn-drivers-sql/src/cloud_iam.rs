//! Shared Cloud IAM runtime authentication helper for built-in SQL drivers.
//!
//! Resolves short-lived cloud database passwords and bearer tokens for:
//! - AWS RDS / Aurora IAM (`CloudAuthMode::AwsRdsIam`) on PostgreSQL / MySQL / MariaDB / TiDB
//! - AWS Profile / SSO / STS AssumeRole (`CloudAuthMode::AwsProfile` / `AwsSso`) for Athena & RDS IAM
//! - GCP Cloud SQL IAM & ADC (`CloudAuthMode::GcpCloudSqlIam` / `GcpAdc`) on PostgreSQL / MySQL / BigQuery
//! - Microsoft Entra ID (`CloudAuthMode::AzureEntraClientSecret` / `AzureEntraDeviceCode` / `AzureCli`)
//!   on PostgreSQL / MySQL (`AzureScope::OssRdbms`) and SQL Server / Azure SQL (`AzureScope::AzureSql`)

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cairn_core::secret::REDACTED_MARKER;
use cairn_core::{
    assume_aws_sts_role, fetch_aws_sso_role_credentials, generate_aws_rds_iam_auth_token,
    is_loopback_url, list_aws_profiles, load_aws_profile_credentials, load_aws_sso_cached_token,
    load_gcp_adc, refresh_azure_token, request_azure_client_credentials_token, AwsCredentials,
    AzureScope, CairnError, CairnResult, CloudAuthConfig, CloudAuthMode, CloudTokenCache,
    ConnectionConfig, CredentialKind, CredentialProvider, EngineId, Redactor, SecretString,
    AWS_RDS_IAM_TOKEN_EXPIRES_SECS, GCP_CLOUD_PLATFORM_SCOPE, GCP_CLOUD_SQL_LOGIN_SCOPE,
};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

const AZURE_CLI_TIMEOUT: Duration = Duration::from_secs(15);

/// Runtime policy, caching, and optional test endpoint overrides for Cloud IAM resolution.
#[derive(Clone, Default)]
pub struct CloudIamRuntimeOptions {
    /// When `true`, blocks all outbound non-loopback cloud token exchanges.
    pub air_gapped: bool,
    /// Optional shared in-memory TTL cache for short-lived cloud IAM tokens.
    pub token_cache: Option<Arc<CloudTokenCache>>,
    /// Optional AWS SSO Portal endpoint override (for local mock testing).
    pub aws_sso_endpoint: Option<String>,
    /// Optional AWS STS endpoint override (for local mock testing).
    pub aws_sts_endpoint: Option<String>,
    /// Optional GCP OAuth2 token endpoint override (for local mock testing).
    pub gcp_token_uri: Option<String>,
    /// Optional Microsoft Entra ID authority base URL override (for local mock testing).
    pub azure_authority_url: Option<String>,
    /// Optional Azure CLI executable override (defaults to `"az"`).
    pub azure_cli_bin: Option<String>,
}

impl fmt::Debug for CloudIamRuntimeOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudIamRuntimeOptions")
            .field("air_gapped", &self.air_gapped)
            .field("has_token_cache", &self.token_cache.is_some())
            .field("aws_sso_endpoint", &self.aws_sso_endpoint)
            .field("aws_sts_endpoint", &self.aws_sts_endpoint)
            .field("gcp_token_uri", &self.gcp_token_uri)
            .field("azure_authority_url", &self.azure_authority_url)
            .field("azure_cli_bin", &self.azure_cli_bin)
            .finish()
    }
}

/// Classification of the resolved short-lived secret for SQL driver injection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedCloudSecretKind {
    /// Inject into the driver's database password slot (PostgreSQL / MySQL / MariaDB / TiDB).
    DatabasePassword,
    /// Inject into the driver's OAuth2 / FEDAUTH bearer access token slot (SQL Server / BigQuery).
    BearerToken,
}

/// Short-lived cloud IAM credential resolved at runtime for a SQL connection.
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedCloudIamSecret {
    pub secret: SecretString,
    pub kind: ResolvedCloudSecretKind,
    pub expires_at_epoch_secs: Option<u64>,
}

impl fmt::Debug for ResolvedCloudIamSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedCloudIamSecret")
            .field("secret", &REDACTED_MARKER)
            .field("kind", &self.kind)
            .field("expires_at_epoch_secs", &self.expires_at_epoch_secs)
            .finish()
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return false;
    }
    let clean = crate::strip_ipv6_brackets(trimmed);
    let url = if clean.contains(':') {
        format!("http://[{clean}]")
    } else {
        format!("http://{clean}")
    };
    is_loopback_url(&url)
}

/// Best-effort AWS region extraction from an RDS / Aurora hostname such as
/// `mydb.c1234567890.us-east-1.rds.amazonaws.com`.
pub fn infer_aws_region_from_rds_host(host: &str) -> Option<String> {
    let clean = host.trim().trim_end_matches('.');
    let labels: Vec<&str> = clean.split('.').collect();
    for idx in 0..labels.len() {
        if labels[idx].eq_ignore_ascii_case("rds") && idx >= 1 {
            let candidate = labels[idx - 1];
            if !candidate.is_empty()
                && candidate.contains('-')
                && candidate
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return Some(candidate.to_ascii_lowercase());
            }
        }
    }
    None
}

/// Resolve AWS IAM credentials for `config` using:
/// 1. OS Keychain static/session credentials (`AwsAccessKeyId` + `AwsSecretAccessKey` + optional `AwsSessionToken`),
/// 2. Local `~/.aws/credentials` / `~/.aws/config` profile (`aws_profile`, defaulting to `"default"`),
/// 3. Cached AWS IAM Identity Center (SSO) bearer token -> `fetch_aws_sso_role_credentials`, and
/// 4. Optional STS `AssumeRole` when `cloud_auth.aws_role_arn` (or profile `role_arn`) is set.
pub async fn resolve_aws_credentials(
    config: &ConnectionConfig,
    creds: &dyn CredentialProvider,
    runtime: &CloudIamRuntimeOptions,
    cancel: &CancellationToken,
) -> CairnResult<AwsCredentials> {
    if cancel.is_cancelled() {
        return Err(CairnError::Cancelled);
    }

    let cloud_auth = config.cloud_auth.as_ref();
    let profile_name = cloud_auth
        .and_then(|c| c.aws_profile.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default");

    let profile_summary = list_aws_profiles()
        .ok()
        .and_then(|list| list.into_iter().find(|p| p.name == profile_name));

    let keychain_ak = creds
        .resolve_secret(config.profile_id, CredentialKind::AwsAccessKeyId)
        .await?
        .filter(|s| !s.expose().trim().is_empty());
    let keychain_sk = creds
        .resolve_secret(config.profile_id, CredentialKind::AwsSecretAccessKey)
        .await?
        .filter(|s| !s.expose().trim().is_empty());
    let keychain_st = creds
        .resolve_secret(config.profile_id, CredentialKind::AwsSessionToken)
        .await?
        .filter(|s| !s.expose().trim().is_empty());

    let auth_mode = cloud_auth
        .map(|c| c.auth_mode)
        .unwrap_or(CloudAuthMode::None);

    let mut base_creds = if let (Some(ak), Some(sk)) = (keychain_ak, keychain_sk) {
        AwsCredentials {
            access_key_id: ak.expose().trim().to_string(),
            secret_access_key: sk,
            session_token: keychain_st,
            expiration_epoch_secs: None,
        }
    } else if auth_mode == CloudAuthMode::AwsSso
        || profile_summary.as_ref().is_some_and(|p| {
            !p.has_static_credentials
                && p.sso_start_url.is_some()
                && p.sso_account_id.is_some()
                && p.sso_role_name.is_some()
        })
    {
        let summary = profile_summary.as_ref().ok_or_else(|| {
            CairnError::not_found(format!(
                "AWS SSO profile `{profile_name}` not found in ~/.aws/config"
            ))
        })?;
        let start_url = summary.sso_start_url.as_deref().ok_or_else(|| {
            CairnError::invalid_input(format!(
                "AWS SSO profile `{profile_name}` is missing `sso_start_url`"
            ))
        })?;
        let account_id = summary.sso_account_id.as_deref().ok_or_else(|| {
            CairnError::invalid_input(format!(
                "AWS SSO profile `{profile_name}` is missing `sso_account_id`"
            ))
        })?;
        let role_name = summary.sso_role_name.as_deref().ok_or_else(|| {
            CairnError::invalid_input(format!(
                "AWS SSO profile `{profile_name}` is missing `sso_role_name`"
            ))
        })?;
        let cached = load_aws_sso_cached_token(start_url)?.ok_or_else(|| {
            CairnError::auth_failed(format!(
                "AWS SSO cached token not found for `{start_url}`; run `aws sso login --profile {profile_name}`"
            ))
        })?;
        if cached.expires_at_epoch_secs <= now_epoch_secs() {
            return Err(CairnError::auth_failed(format!(
                "AWS SSO cached token for `{profile_name}` has expired; run `aws sso login --profile {profile_name}`"
            )));
        }
        let sso_region = summary
            .sso_region
            .as_deref()
            .or(cached.region.as_deref())
            .or_else(|| cloud_auth.and_then(|c| c.aws_region.as_deref()))
            .or(summary.region.as_deref())
            .ok_or_else(|| {
                CairnError::invalid_input(format!(
                    "AWS SSO profile `{profile_name}` is missing `sso_region`"
                ))
            })?;
        fetch_aws_sso_role_credentials(
            sso_region,
            account_id,
            role_name,
            &cached.access_token,
            runtime.aws_sso_endpoint.as_deref(),
            runtime.air_gapped,
            cancel,
        )
        .await?
    } else if let Some(src_profile) = profile_summary
        .as_ref()
        .filter(|p| !p.has_static_credentials)
        .and_then(|p| p.source_profile.as_deref())
    {
        load_aws_profile_credentials(src_profile)?
    } else {
        load_aws_profile_credentials(profile_name)?
    };

    let effective_role_arn = cloud_auth
        .and_then(|c| c.aws_role_arn.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            profile_summary
                .as_ref()
                .and_then(|p| p.role_arn.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    if let Some(role_arn) = effective_role_arn {
        let region = cloud_auth
            .and_then(|c| c.aws_region.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                profile_summary
                    .as_ref()
                    .and_then(|p| p.region.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or("us-east-1");
        base_creds = assume_aws_sts_role(
            &base_creds,
            region,
            role_arn,
            "cairn-session",
            None,
            Some(3600),
            runtime.aws_sts_endpoint.as_deref(),
            runtime.air_gapped,
            cancel,
        )
        .await?;
    }

    Ok(base_creds)
}

pub fn cache_key_for_config(config: &ConnectionConfig, cloud_auth: &CloudAuthConfig) -> String {
    format!(
        "sql-iam:{}:{:?}:{:?}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}",
        config.profile_id,
        config.engine,
        cloud_auth.auth_mode,
        config.host.as_deref().unwrap_or(""),
        config.port.unwrap_or(0),
        config.username.as_deref().unwrap_or(""),
        cloud_auth.aws_profile.as_deref().unwrap_or(""),
        cloud_auth.aws_region.as_deref().unwrap_or(""),
        cloud_auth.aws_role_arn.as_deref().unwrap_or(""),
        cloud_auth.gcp_project_id.as_deref().unwrap_or(""),
        cloud_auth.azure_tenant_id.as_deref().unwrap_or(""),
        cloud_auth.azure_client_id.as_deref().unwrap_or(""),
        cloud_auth.azure_scope.as_deref().unwrap_or(""),
    )
}

/// Resolve ordered Azure CLI executable candidates for the target OS.
///
/// On Windows, Azure CLI is distributed as `az.cmd` (a batch shim), so `Command::new("az")`
/// fails with `NotFound` under `CreateProcess` unless `az.cmd` is tried first.
pub fn azure_cli_candidates_for_os(explicit_bin: Option<&str>, is_windows: bool) -> Vec<String> {
    if let Some(bin) = explicit_bin.map(str::trim).filter(|s| !s.is_empty()) {
        if is_windows && bin.eq_ignore_ascii_case("az") {
            return vec!["az.cmd".to_string(), "az".to_string()];
        }
        return vec![bin.to_string()];
    }
    if is_windows {
        vec!["az.cmd".to_string(), "az".to_string()]
    } else {
        vec!["az".to_string()]
    }
}

fn secret_kind_for_engine(engine: EngineId) -> ResolvedCloudSecretKind {
    match engine {
        EngineId::SqlServer | EngineId::BigQuery => ResolvedCloudSecretKind::BearerToken,
        _ => ResolvedCloudSecretKind::DatabasePassword,
    }
}

fn default_azure_scope_for_engine(engine: EngineId, cloud_auth: &CloudAuthConfig) -> String {
    if let Some(explicit) = cloud_auth
        .azure_scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return explicit.to_string();
    }
    match engine {
        EngineId::SqlServer => AzureScope::AzureSql.as_str().to_string(),
        _ => AzureScope::OssRdbms.as_str().to_string(),
    }
}

async fn acquire_azure_cli_token(
    scope: &str,
    runtime: &CloudIamRuntimeOptions,
    cancel: &CancellationToken,
) -> CairnResult<(SecretString, u64)> {
    if runtime.air_gapped {
        return Err(CairnError::policy_denied(
            "Air-Gapped offline mode blocks Azure CLI (`az`) cloud token acquisition",
        ));
    }
    if cancel.is_cancelled() {
        return Err(CairnError::Cancelled);
    }

    let resource = scope
        .trim()
        .strip_suffix("/.default")
        .unwrap_or(scope.trim())
        .trim_end_matches('/');
    if resource.is_empty()
        || resource
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(CairnError::invalid_input(
            "invalid Azure resource scope for Azure CLI token acquisition",
        ));
    }

    let candidates = azure_cli_candidates_for_os(runtime.azure_cli_bin.as_deref(), cfg!(windows));
    let mut used_bin = candidates
        .first()
        .cloned()
        .unwrap_or_else(|| "az".to_string());
    let mut output_opt = None;

    for (idx, bin) in candidates.iter().enumerate() {
        let mut cmd = Command::new(bin);
        cmd.args([
            "account",
            "get-access-token",
            "--resource",
            resource,
            "--output",
            "json",
        ])
        .kill_on_drop(true);

        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let attempt = tokio::select! {
            () = cancel.cancelled() => return Err(CairnError::Cancelled),
            res = tokio::time::timeout(AZURE_CLI_TIMEOUT, cmd.output()) => res,
        };

        match attempt {
            Ok(Ok(out)) => {
                used_bin = bin.clone();
                output_opt = Some(out);
                break;
            }
            Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {
                if idx + 1 < candidates.len() {
                    continue;
                }
                return Err(CairnError::auth_failed(format!(
                    "Azure CLI (`{bin}`) was not found on PATH; install Azure CLI and run `az login`, or use Entra Client Secret / Device Code authentication"
                )));
            }
            Ok(Err(err)) => {
                return Err(CairnError::auth_failed(format!(
                    "failed to invoke Azure CLI (`{bin}`): {err}"
                )));
            }
            Err(_) => {
                return Err(CairnError::timeout(format!(
                    "Azure CLI token request timed out after {}s",
                    AZURE_CLI_TIMEOUT.as_secs()
                )));
            }
        }
    }

    let output = output_opt.ok_or_else(|| {
        CairnError::auth_failed(
            "Azure CLI (`az`) was not found on PATH; install Azure CLI and run `az login`",
        )
    })?;

    if !output.status.success() {
        let stderr = Redactor::redact(&String::from_utf8_lossy(&output.stderr));
        return Err(CairnError::auth_failed(format!(
            "Azure CLI (`{used_bin} account get-access-token`) failed: {}",
            stderr.trim()
        )));
    }

    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|e| {
        CairnError::protocol(format!("invalid JSON from Azure CLI get-access-token: {e}"))
    })?;
    let access_token = parsed
        .get("accessToken")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            CairnError::protocol("Azure CLI get-access-token output missing `accessToken`")
        })?;
    let expires_at = parsed
        .get("expires_on")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        })
        .unwrap_or_else(|| now_epoch_secs().saturating_add(3600));

    Ok((SecretString::new(access_token), expires_at))
}

/// Resolve the runtime database password or OAuth2 bearer token for a SQL `ConnectionConfig`
/// configured with Cloud IAM (`AwsRdsIam`, `GcpCloudSqlIam`, `GcpAdc`, `AzureEntraClientSecret`,
/// `AzureEntraDeviceCode`, `AzureCli`).
///
/// Returns `Ok(None)` when `config.cloud_auth` is absent or does not require IAM token injection
/// (e.g. `CloudAuthMode::None`, `AwsProfile`, or `AwsSso`).
pub async fn resolve_sql_cloud_iam_secret(
    config: &ConnectionConfig,
    creds: &dyn CredentialProvider,
    runtime: &CloudIamRuntimeOptions,
    cancel: &CancellationToken,
) -> CairnResult<Option<ResolvedCloudIamSecret>> {
    if cancel.is_cancelled() {
        return Err(CairnError::Cancelled);
    }

    let Some(cloud_auth) = config.cloud_auth.as_ref() else {
        return Ok(None);
    };

    match cloud_auth.auth_mode {
        CloudAuthMode::None | CloudAuthMode::AwsProfile | CloudAuthMode::AwsSso => return Ok(None),
        CloudAuthMode::AwsRdsIam
        | CloudAuthMode::GcpAdc
        | CloudAuthMode::GcpCloudSqlIam
        | CloudAuthMode::AzureEntraClientSecret
        | CloudAuthMode::AzureEntraDeviceCode
        | CloudAuthMode::AzureCli => {}
    }

    let kind = secret_kind_for_engine(config.engine);
    let cache_key = cache_key_for_config(config, cloud_auth);
    if let Some(cache) = runtime.token_cache.as_ref() {
        if let Some(cached_secret) = cache.get_valid(&cache_key) {
            return Ok(Some(ResolvedCloudIamSecret {
                secret: cached_secret,
                kind,
                expires_at_epoch_secs: None,
            }));
        }
    }

    let (secret, expires_at_epoch_secs) = match cloud_auth.auth_mode {
        CloudAuthMode::AwsRdsIam => {
            if !config.tls_enabled {
                return Err(CairnError::tls(
                    "AWS RDS / Aurora IAM authentication requires TLS to be enabled",
                ));
            }
            let host = config
                .host
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CairnError::invalid_input("AWS RDS IAM authentication requires a database host")
                })?;
            let port = config
                .port
                .or_else(|| config.engine.default_port())
                .ok_or_else(|| {
                    CairnError::invalid_input("AWS RDS IAM authentication requires a database port")
                })?;
            let username = config
                .username
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CairnError::invalid_input(
                        "AWS RDS IAM authentication requires a database username",
                    )
                })?;

            let profile_region = cloud_auth
                .aws_profile
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|prof| {
                    list_aws_profiles()
                        .ok()
                        .and_then(|list| list.into_iter().find(|p| p.name == prof))
                        .and_then(|p| p.region)
                });
            let region = cloud_auth
                .aws_region
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or(profile_region)
                .or_else(|| infer_aws_region_from_rds_host(host))
                .ok_or_else(|| {
                    CairnError::invalid_input(
                        "AWS RDS IAM authentication requires `cloud_auth.aws_region` (or an *.rds.amazonaws.com hostname)",
                    )
                })?;

            let aws_creds = resolve_aws_credentials(config, creds, runtime, cancel).await?;
            let now = SystemTime::now();
            let token =
                generate_aws_rds_iam_auth_token(host, port, username, &region, &aws_creds, now)?;
            let exp = now_epoch_secs().saturating_add(AWS_RDS_IAM_TOKEN_EXPIRES_SECS);
            (token, exp)
        }
        CloudAuthMode::GcpCloudSqlIam | CloudAuthMode::GcpAdc => {
            if cloud_auth.auth_mode == CloudAuthMode::GcpCloudSqlIam
                && !config.tls_enabled
                && !config.host.as_deref().is_some_and(is_loopback_host)
            {
                return Err(CairnError::tls(
                    "GCP Cloud SQL IAM authentication requires TLS for non-loopback hosts",
                ));
            }
            let explicit_sa = creds
                .resolve_secret(config.profile_id, CredentialKind::GcpServiceAccountJson)
                .await?
                .filter(|s| !s.expose().trim().is_empty());
            let adc = load_gcp_adc(explicit_sa.as_ref().map(SecretString::expose))?;
            let scopes: &[&str] = if cloud_auth.auth_mode == CloudAuthMode::GcpCloudSqlIam
                || matches!(
                    config.engine,
                    EngineId::Postgres
                        | EngineId::CockroachDb
                        | EngineId::Mysql
                        | EngineId::MariaDb
                        | EngineId::TiDb
                ) {
                &[GCP_CLOUD_SQL_LOGIN_SCOPE]
            } else {
                &[GCP_CLOUD_PLATFORM_SCOPE]
            };
            let exchanged = cairn_core::exchange_gcp_oauth_token(
                &adc,
                scopes,
                runtime.gcp_token_uri.as_deref(),
                runtime.air_gapped,
                cancel,
            )
            .await?;
            (exchanged.token, exchanged.expires_at_epoch_secs)
        }
        CloudAuthMode::AzureEntraClientSecret => {
            if !config.tls_enabled && !config.host.as_deref().is_some_and(is_loopback_host) {
                return Err(CairnError::tls(
                    "Microsoft Entra ID database authentication requires TLS for non-loopback hosts",
                ));
            }
            let tenant_id = cloud_auth
                .azure_tenant_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CairnError::invalid_input(
                        "Azure Entra ID authentication requires `cloud_auth.azure_tenant_id`",
                    )
                })?;
            let client_id = cloud_auth
                .azure_client_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CairnError::invalid_input(
                        "Azure Entra ID authentication requires `cloud_auth.azure_client_id`",
                    )
                })?;
            let client_secret = creds
                .resolve_secret(config.profile_id, CredentialKind::AzureClientSecret)
                .await?
                .filter(|s| !s.expose().trim().is_empty())
                .ok_or_else(|| {
                    CairnError::auth_failed(
                        "Azure Entra ID Client Secret is not stored in OS Keychain",
                    )
                })?;
            let scope = default_azure_scope_for_engine(config.engine, cloud_auth);
            let resp = request_azure_client_credentials_token(
                tenant_id,
                client_id,
                &client_secret,
                &scope,
                runtime.azure_authority_url.as_deref(),
                runtime.air_gapped,
                cancel,
            )
            .await?;
            let exp = now_epoch_secs().saturating_add(resp.expires_in);
            (resp.access_token, exp)
        }
        CloudAuthMode::AzureEntraDeviceCode => {
            if !config.tls_enabled && !config.host.as_deref().is_some_and(is_loopback_host) {
                return Err(CairnError::tls(
                    "Microsoft Entra ID database authentication requires TLS for non-loopback hosts",
                ));
            }
            let tenant_id = cloud_auth
                .azure_tenant_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CairnError::invalid_input(
                        "Azure Entra ID Device Code auth requires `cloud_auth.azure_tenant_id`",
                    )
                })?;
            let client_id = cloud_auth
                .azure_client_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CairnError::invalid_input(
                        "Azure Entra ID Device Code auth requires `cloud_auth.azure_client_id`",
                    )
                })?;
            let refresh_token = creds
                .resolve_secret(config.profile_id, CredentialKind::AzureRefreshToken)
                .await?
                .filter(|s| !s.expose().trim().is_empty())
                .ok_or_else(|| {
                    CairnError::auth_failed(
                        "Azure Entra ID refresh token not found in OS Keychain; complete Device Code sign-in first",
                    )
                })?;
            let scope = default_azure_scope_for_engine(config.engine, cloud_auth);
            let resp = refresh_azure_token(
                tenant_id,
                client_id,
                &refresh_token,
                &scope,
                runtime.azure_authority_url.as_deref(),
                runtime.air_gapped,
                cancel,
            )
            .await?;
            // Persist Entra ID rolling/rotated refresh token so subsequent refreshes succeed.
            if let Some(rotated_refresh) = resp
                .refresh_token
                .filter(|rt| !rt.expose().trim().is_empty())
            {
                let _ = creds
                    .store_secret(
                        config.profile_id,
                        CredentialKind::AzureRefreshToken,
                        rotated_refresh,
                    )
                    .await;
            }
            let exp = now_epoch_secs().saturating_add(resp.expires_in);
            (resp.access_token, exp)
        }
        CloudAuthMode::AzureCli => {
            if !config.tls_enabled && !config.host.as_deref().is_some_and(is_loopback_host) {
                return Err(CairnError::tls(
                    "Azure CLI database authentication requires TLS for non-loopback hosts",
                ));
            }
            let scope = default_azure_scope_for_engine(config.engine, cloud_auth);
            acquire_azure_cli_token(&scope, runtime, cancel).await?
        }
        CloudAuthMode::None | CloudAuthMode::AwsProfile | CloudAuthMode::AwsSso => unreachable!(),
    };

    if let Some(cache) = runtime.token_cache.as_ref() {
        cache.insert(cache_key, secret.clone(), expires_at_epoch_secs);
    }

    Ok(Some(ResolvedCloudIamSecret {
        secret,
        kind,
        expires_at_epoch_secs: Some(expires_at_epoch_secs),
    }))
}
