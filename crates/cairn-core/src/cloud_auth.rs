//! Pure-Rust Cloud IAM native authentication for AWS, GCP, and Microsoft Azure (Entra ID).
//!
//! Security & Architecture invariants:
//! - Zero OpenSSL: all HTTPS transport uses `cairn-core`'s Pure-Rust `HttpClient` (`rustls` + `ring`),
//!   and RS256 JWT signing uses `ring::signature::RsaKeyPair` directly.
//! - Zero secrets in logs or errors: every credential and token is wrapped in `SecretString` with
//!   redacted `Debug` / `Display` output, and error messages pass through `Redactor::redact`.
//! - Air-Gap fail-closed enforcement: every network method accepts `air_gapped: bool` (or
//!   `NetworkPolicy`) and immediately rejects non-loopback endpoints with `CairnError::PolicyDenied`.
//! - Config DTOs, local AWS INI/SSO cache parsers, GCP ADC detectors/loaders, Azure scope helpers,
//!   and the in-memory TTL `CloudTokenCache` are always compiled; async network & crypto operations
//!   are gated behind `#[cfg(feature = "http-tls")]`.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{CairnError, CairnResult};
use crate::secret::{SecretString, REDACTED_MARKER};

#[cfg(feature = "http-tls")]
use base64::Engine as _;
#[cfg(feature = "http-tls")]
use ring::rand::SystemRandom;
#[cfg(feature = "http-tls")]
use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
#[cfg(feature = "http-tls")]
use tokio_util::sync::CancellationToken;
#[cfg(feature = "http-tls")]
use zeroize::Zeroizing;

#[cfg(feature = "http-tls")]
use crate::http_client::{
    format_amz_date_from_unix_secs, format_amz_date_now, hmac_sha256,
    percent_encode_query_component, sha256_hex, sign_aws_sigv4, AwsSigV4Params, HttpClient,
    HttpClientConfig, HttpRequest,
};

/// Default refresh margin before token expiry (60 seconds).
pub const DEFAULT_TOKEN_REFRESH_MARGIN_SECS: u64 = 60;

/// Hard upper bound on entries retained in a single `CloudTokenCache` instance.
pub const MAX_CACHED_CLOUD_TOKENS: usize = 256;

/// Default AWS RDS IAM authentication token TTL per official AWS spec (15 minutes).
pub const AWS_RDS_IAM_TOKEN_EXPIRES_SECS: u64 = 900;

/// Default Google OAuth2 token exchange endpoint.
pub const DEFAULT_GCP_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

/// Standard GCP OAuth scope for Cloud Platform APIs (BigQuery, Spanner, Firestore, Cloud SQL Admin).
pub const GCP_CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";

/// Standard GCP OAuth scope for Cloud SQL IAM database login.
pub const GCP_CLOUD_SQL_LOGIN_SCOPE: &str = "https://www.googleapis.com/auth/sqlservice.login";

/// Default Microsoft Entra ID authority base URL.
pub const DEFAULT_AZURE_AUTHORITY_URL: &str = "https://login.microsoftonline.com";

const MAX_LOCAL_CREDENTIAL_FILE_BYTES: usize = 256 * 1024;
#[cfg(feature = "http-tls")]
const MAX_AUTH_RESPONSE_BYTES: usize = 512 * 1024;

/// Major cloud hyperscaler providers supported for IAM auth and Cloud Explorer discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudProvider {
    Aws,
    Gcp,
    Azure,
}

impl CloudProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aws => "aws",
            Self::Gcp => "gcp",
            Self::Azure => "azure",
        }
    }
}

impl fmt::Display for CloudProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Cloud IAM authentication mode persisted on non-secret connection profile metadata.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CloudAuthMode {
    #[default]
    None,
    AwsProfile,
    AwsRdsIam,
    AwsSso,
    GcpAdc,
    GcpCloudSqlIam,
    AzureEntraClientSecret,
    AzureEntraDeviceCode,
    AzureCli,
}

/// Non-secret cloud IAM & cloud-engine connection metadata stored on `ConnectionConfig`.
///
/// Secrets (AWS secret/session tokens, GCP service account JSON, Azure client secrets/refresh
/// tokens, Snowflake private key PEMs, Cosmos master keys) MUST NEVER be stored here; they live
/// exclusively in OS Keychain via `CredentialProvider` / `CredentialKind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CloudAuthConfig {
    pub provider: Option<CloudProvider>,
    pub auth_mode: CloudAuthMode,
    pub aws_profile: Option<String>,
    pub aws_region: Option<String>,
    pub aws_role_arn: Option<String>,
    pub gcp_project_id: Option<String>,
    pub gcp_cloud_sql_instance: Option<String>,
    pub azure_tenant_id: Option<String>,
    pub azure_client_id: Option<String>,
    pub azure_subscription_id: Option<String>,
    pub azure_scope: Option<String>,
    pub snowflake_account: Option<String>,
    pub snowflake_warehouse: Option<String>,
    pub snowflake_role: Option<String>,
    pub athena_workgroup: Option<String>,
    pub athena_output_location: Option<String>,
    pub athena_catalog: Option<String>,
    pub cosmos_database: Option<String>,
    pub firestore_database: Option<String>,
    pub oracle_ords_schema: Option<String>,
}

impl CloudAuthConfig {
    /// Returns `true` when all optional fields are `None` and `auth_mode` is `CloudAuthMode::None`.
    pub fn is_empty(&self) -> bool {
        self.provider.is_none()
            && self.auth_mode == CloudAuthMode::None
            && self.aws_profile.is_none()
            && self.aws_region.is_none()
            && self.aws_role_arn.is_none()
            && self.gcp_project_id.is_none()
            && self.gcp_cloud_sql_instance.is_none()
            && self.azure_tenant_id.is_none()
            && self.azure_client_id.is_none()
            && self.azure_subscription_id.is_none()
            && self.azure_scope.is_none()
            && self.snowflake_account.is_none()
            && self.snowflake_warehouse.is_none()
            && self.snowflake_role.is_none()
            && self.athena_workgroup.is_none()
            && self.athena_output_location.is_none()
            && self.athena_catalog.is_none()
            && self.cosmos_database.is_none()
            && self.firestore_database.is_none()
            && self.oracle_ords_schema.is_none()
    }
}

/// Network access policy passed to cloud IAM and discovery operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NetworkPolicy {
    pub air_gapped: bool,
}

impl NetworkPolicy {
    pub const fn online() -> Self {
        Self { air_gapped: false }
    }

    pub const fn air_gapped() -> Self {
        Self { air_gapped: true }
    }

    pub fn enforce_endpoint(self, endpoint_url: &str) -> CairnResult<()> {
        enforce_air_gap_policy(self.air_gapped, endpoint_url)
    }
}

/// Returns `true` when `raw_url` targets a local loopback address (`localhost`, `127.0.0.0/8`, `[::1]`).
pub fn is_loopback_url(raw_url: &str) -> bool {
    let trimmed = raw_url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = if let Some(after) = authority.strip_prefix('[') {
        match after.find(']') {
            Some(end) => &after[..end],
            None => return false,
        }
    } else {
        match authority.rsplit_once(':') {
            Some((h, _)) if !h.contains(':') => h,
            _ => authority,
        }
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Enforce Air-Gapped offline mode: rejects all non-loopback cloud endpoints with
/// `CairnError::PolicyDenied`, while still permitting local loopback emulators.
pub fn enforce_air_gap_policy(air_gapped: bool, endpoint_url: &str) -> CairnResult<()> {
    if air_gapped && !is_loopback_url(endpoint_url) {
        return Err(CairnError::policy_denied(format!(
            "Air-Gapped offline mode blocks outbound cloud request to `{endpoint_url}`"
        )));
    }
    Ok(())
}

/// Standard Microsoft Entra ID OAuth 2.0 scopes for Azure database & management services.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AzureScope {
    OssRdbms,
    AzureSql,
    CosmosDb,
    Management,
    Custom(String),
}

impl AzureScope {
    pub fn as_str(&self) -> &str {
        match self {
            Self::OssRdbms => "https://ossrdbms-aad.database.windows.net/.default",
            Self::AzureSql => "https://database.windows.net/.default",
            Self::CosmosDb => "https://cosmos.azure.com/.default",
            Self::Management => "https://management.azure.com/.default",
            Self::Custom(s) => s.as_str(),
        }
    }
}

impl fmt::Display for AzureScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Cached cloud access token paired with its UTC epoch expiration timestamp (seconds).
#[derive(Clone, PartialEq, Eq)]
pub struct CachedCloudToken {
    pub token: SecretString,
    pub expires_at_epoch_secs: u64,
}

impl fmt::Debug for CachedCloudToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedCloudToken")
            .field("token", &REDACTED_MARKER)
            .field("expires_at_epoch_secs", &self.expires_at_epoch_secs)
            .finish()
    }
}

/// Thread-safe in-memory TTL cache for short-lived cloud IAM tokens (GCP OAuth2, Azure Entra ID,
/// AWS STS / RDS IAM tokens). Automatically treats tokens within `refresh_margin_secs` (default
/// 60s) of expiry as stale so callers proactively refresh before expiration.
pub struct CloudTokenCache {
    refresh_margin_secs: u64,
    entries: RwLock<HashMap<String, CachedCloudToken>>,
}

impl Default for CloudTokenCache {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for CloudTokenCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.entries.read().map(|g| g.len()).unwrap_or(0);
        f.debug_struct("CloudTokenCache")
            .field("refresh_margin_secs", &self.refresh_margin_secs)
            .field("cached_entries", &count)
            .finish()
    }
}

impl CloudTokenCache {
    pub fn new() -> Self {
        Self::with_refresh_margin_secs(DEFAULT_TOKEN_REFRESH_MARGIN_SECS)
    }

    pub fn with_refresh_margin_secs(refresh_margin_secs: u64) -> Self {
        Self {
            refresh_margin_secs,
            entries: RwLock::new(HashMap::new()),
        }
    }

    /// Return a cached token if present and strictly more than `refresh_margin_secs` remain.
    pub fn get_valid(&self, key: &str) -> Option<SecretString> {
        self.get_valid_at(key, now_epoch_secs())
    }

    /// Deterministic clock variant of `get_valid` for unit tests.
    pub fn get_valid_at(&self, key: &str, now_secs: u64) -> Option<SecretString> {
        let guard = self.entries.read().ok()?;
        let entry = guard.get(key)?;
        if entry.expires_at_epoch_secs > now_secs.saturating_add(self.refresh_margin_secs) {
            Some(entry.token.clone())
        } else {
            None
        }
    }

    /// Insert or replace a cached token with an explicit UTC epoch expiration timestamp (seconds).
    ///
    /// Automatically prunes expired entries (zeroizing dropped `SecretString`s) and enforces
    /// `MAX_CACHED_CLOUD_TOKENS` by evicting the earliest-expiring entry when full.
    pub fn insert(&self, key: impl Into<String>, token: SecretString, expires_at_epoch_secs: u64) {
        self.insert_at(key, token, expires_at_epoch_secs, now_epoch_secs());
    }

    /// Deterministic clock variant of `insert` for unit tests.
    pub fn insert_at(
        &self,
        key: impl Into<String>,
        token: SecretString,
        expires_at_epoch_secs: u64,
        now_secs: u64,
    ) {
        if let Ok(mut guard) = self.entries.write() {
            let key_str = key.into();
            let cutoff = now_secs.saturating_add(self.refresh_margin_secs);
            guard.retain(|_, v| v.expires_at_epoch_secs > cutoff);
            if !guard.contains_key(&key_str) && guard.len() >= MAX_CACHED_CLOUD_TOKENS {
                if let Some(evict_key) = guard
                    .iter()
                    .min_by_key(|(_, v)| v.expires_at_epoch_secs)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&evict_key);
                }
            }
            guard.insert(
                key_str,
                CachedCloudToken {
                    token,
                    expires_at_epoch_secs,
                },
            );
        }
    }

    /// Insert or replace a cached token using a relative TTL in seconds from `now`.
    pub fn insert_with_ttl(&self, key: impl Into<String>, token: SecretString, ttl_secs: u64) {
        let exp = now_epoch_secs().saturating_add(ttl_secs);
        self.insert(key, token, exp);
    }

    /// Evict a single cached token (dropping & zeroizing its `SecretString`).
    pub fn invalidate(&self, key: &str) {
        if let Ok(mut guard) = self.entries.write() {
            guard.remove(key);
        }
    }

    /// Evict all cached tokens (dropping & zeroizing all `SecretString` values).
    pub fn clear(&self) {
        if let Ok(mut guard) = self.entries.write() {
            guard.clear();
        }
    }

    pub fn len(&self) -> usize {
        self.entries.read().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Non-secret summary of a locally configured AWS profile discovered from `~/.aws/config`
/// and `~/.aws/credentials`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsProfileSummary {
    pub name: String,
    pub region: Option<String>,
    pub sso_start_url: Option<String>,
    pub sso_region: Option<String>,
    pub sso_account_id: Option<String>,
    pub sso_role_name: Option<String>,
    pub sso_session: Option<String>,
    pub role_arn: Option<String>,
    pub source_profile: Option<String>,
    pub has_static_credentials: bool,
}

/// Resolved AWS IAM credentials with zeroized secret material and redacted `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: SecretString,
    pub session_token: Option<SecretString>,
    pub expiration_epoch_secs: Option<u64>,
}

impl fmt::Debug for AwsCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsCredentials")
            .field("access_key_id", &REDACTED_MARKER)
            .field("secret_access_key", &REDACTED_MARKER)
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| REDACTED_MARKER),
            )
            .field("expiration_epoch_secs", &self.expiration_epoch_secs)
            .finish()
    }
}

/// Cached AWS IAM Identity Center (SSO) access token read from `~/.aws/sso/cache/*.json`.
#[derive(Clone, PartialEq, Eq)]
pub struct AwsSsoCachedToken {
    pub start_url: String,
    pub region: Option<String>,
    pub access_token: SecretString,
    pub expires_at_epoch_secs: u64,
}

impl fmt::Debug for AwsSsoCachedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsSsoCachedToken")
            .field("start_url", &self.start_url)
            .field("region", &self.region)
            .field("access_token", &REDACTED_MARKER)
            .field("expires_at_epoch_secs", &self.expires_at_epoch_secs)
            .finish()
    }
}

/// Classification of discovered Google Cloud Application Default Credentials (ADC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GcpAdcKind {
    AuthorizedUser,
    ServiceAccount,
}

/// Non-secret detection result for local GCP Application Default Credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GcpAdcDetection {
    pub found: bool,
    pub kind: Option<GcpAdcKind>,
    pub source: String,
    pub project_id: Option<String>,
    pub client_email: Option<String>,
}

/// Parsed GCP ADC credentials with zeroized secret fields and redacted `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub enum GcpAdcCredentials {
    AuthorizedUser {
        client_id: String,
        client_secret: SecretString,
        refresh_token: SecretString,
        quota_project_id: Option<String>,
        token_uri: String,
    },
    ServiceAccount {
        project_id: Option<String>,
        client_email: String,
        private_key_pem: SecretString,
        private_key_id: Option<String>,
        token_uri: String,
    },
}

impl fmt::Debug for GcpAdcCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AuthorizedUser {
                client_id,
                quota_project_id,
                token_uri,
                ..
            } => f
                .debug_struct("GcpAdcCredentials::AuthorizedUser")
                .field("client_id", client_id)
                .field("client_secret", &REDACTED_MARKER)
                .field("refresh_token", &REDACTED_MARKER)
                .field("quota_project_id", quota_project_id)
                .field("token_uri", token_uri)
                .finish(),
            Self::ServiceAccount {
                project_id,
                client_email,
                private_key_id,
                token_uri,
                ..
            } => f
                .debug_struct("GcpAdcCredentials::ServiceAccount")
                .field("project_id", project_id)
                .field("client_email", client_email)
                .field("private_key_pem", &REDACTED_MARKER)
                .field("private_key_id", private_key_id)
                .field("token_uri", token_uri)
                .finish(),
        }
    }
}

/// OAuth 2.0 token response returned by Microsoft Entra ID.
#[derive(Clone, PartialEq, Eq)]
pub struct AzureTokenResponse {
    pub access_token: SecretString,
    pub refresh_token: Option<SecretString>,
    pub expires_in: u64,
    pub token_type: String,
    pub scope: Option<String>,
}

impl fmt::Debug for AzureTokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AzureTokenResponse")
            .field("access_token", &REDACTED_MARKER)
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| REDACTED_MARKER),
            )
            .field("expires_in", &self.expires_in)
            .field("token_type", &self.token_type)
            .field("scope", &self.scope)
            .finish()
    }
}

/// Interactive Device Code challenge returned by Microsoft Entra ID `/oauth2/v2.0/devicecode`.
#[derive(Clone, PartialEq, Eq)]
pub struct AzureDeviceCodeChallenge {
    pub device_code: SecretString,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
    pub message: String,
}

impl fmt::Debug for AzureDeviceCodeChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AzureDeviceCodeChallenge")
            .field("device_code", &REDACTED_MARKER)
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .field("message", &self.message)
            .finish()
    }
}

/// Result of polling Microsoft Entra ID `/oauth2/v2.0/token` for an active Device Code flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AzureDeviceCodePollOutcome {
    Pending,
    SlowDown {
        suggested_interval_secs: Option<u64>,
    },
    Issued(AzureTokenResponse),
}

// ---------------------------------------------------------------------------
// Local AWS INI & SSO Cache Parsers
// ---------------------------------------------------------------------------

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

fn resolve_aws_config_path() -> Option<PathBuf> {
    if let Some(val) = std::env::var_os("AWS_CONFIG_FILE").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(val));
    }
    user_home_dir().map(|h| h.join(".aws").join("config"))
}

fn resolve_aws_credentials_path() -> Option<PathBuf> {
    if let Some(val) = std::env::var_os("AWS_SHARED_CREDENTIALS_FILE").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(val));
    }
    user_home_dir().map(|h| h.join(".aws").join("credentials"))
}

fn resolve_aws_sso_cache_dir() -> Option<PathBuf> {
    if let Some(val) = std::env::var_os("AWS_SSO_CACHE_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(val));
    }
    user_home_dir().map(|h| h.join(".aws").join("sso").join("cache"))
}

fn read_bounded_file(path: &Path) -> CairnResult<Option<String>> {
    match fs::metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(CairnError::io(err)),
        Ok(meta) => {
            if meta.len() > MAX_LOCAL_CREDENTIAL_FILE_BYTES as u64 {
                return Err(CairnError::invalid_input(format!(
                    "credential config file `{}` exceeds {} KiB safety limit",
                    path.display(),
                    MAX_LOCAL_CREDENTIAL_FILE_BYTES / 1024
                )));
            }
        }
    }
    let text = fs::read_to_string(path)?;
    Ok(Some(text))
}

/// Safe pure-Rust INI parser for AWS `~/.aws/config` and `~/.aws/credentials`.
///
/// Supports `#` and `;` comments, whitespace trimming, and optional matching single/double quotes.
pub fn parse_aws_ini(content: &str) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut current_section: Option<String> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(inner) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            let section_name = inner.trim();
            if !section_name.is_empty() {
                current_section = Some(section_name.to_string());
                sections.entry(section_name.to_string()).or_default();
            }
            continue;
        }
        if let Some(section) = current_section.as_deref() {
            if let Some((raw_k, raw_v)) = line.split_once('=') {
                let key = raw_k.trim().to_ascii_lowercase();
                if key.is_empty() {
                    continue;
                }
                let val_trimmed = raw_v.trim();
                let val = strip_matching_quotes(val_trimmed).to_string();
                if let Some(map) = sections.get_mut(section) {
                    map.insert(key, val);
                }
            }
        }
    }

    sections
}

fn strip_matching_quotes(s: &str) -> &str {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn normalize_aws_config_profile_section(section: &str) -> Option<String> {
    let trimmed = section.trim();
    if trimmed.eq_ignore_ascii_case("default") {
        return Some("default".to_string());
    }
    if let Some(rest) = trimmed.strip_prefix("profile ") {
        let name = rest.trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    } else if let Some(rest) = trimmed.strip_prefix("profile\t") {
        let name = rest.trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    None
}

fn normalize_aws_sso_session_section(section: &str) -> Option<String> {
    let trimmed = section.trim();
    let rest = trimmed
        .strip_prefix("sso-session ")
        .or_else(|| trimmed.strip_prefix("sso-session\t"))?;
    let name = rest.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// Discover all AWS profiles configured in `~/.aws/config` and `~/.aws/credentials`
/// (honoring `AWS_CONFIG_FILE` and `AWS_SHARED_CREDENTIALS_FILE` environment overrides).
pub fn list_aws_profiles() -> CairnResult<Vec<AwsProfileSummary>> {
    let config_sections = match resolve_aws_config_path() {
        Some(path) => read_bounded_file(&path)?
            .map(|c| parse_aws_ini(&c))
            .unwrap_or_default(),
        None => BTreeMap::new(),
    };
    let cred_sections = match resolve_aws_credentials_path() {
        Some(path) => read_bounded_file(&path)?
            .map(|c| parse_aws_ini(&c))
            .unwrap_or_default(),
        None => BTreeMap::new(),
    };

    let mut sso_sessions: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut profiles: BTreeMap<String, AwsProfileSummary> = BTreeMap::new();

    for (sec_name, kv) in &config_sections {
        if let Some(session_name) = normalize_aws_sso_session_section(sec_name) {
            sso_sessions.insert(session_name, kv.clone());
        }
    }

    for (sec_name, kv) in &config_sections {
        let Some(profile_name) = normalize_aws_config_profile_section(sec_name) else {
            continue;
        };
        let sso_session = kv.get("sso_session").cloned();
        let session_kv = sso_session.as_deref().and_then(|s| sso_sessions.get(s));

        let sso_start_url = kv
            .get("sso_start_url")
            .or_else(|| session_kv.and_then(|s| s.get("sso_start_url")))
            .cloned();
        let sso_region = kv
            .get("sso_region")
            .or_else(|| session_kv.and_then(|s| s.get("sso_region")))
            .cloned();

        let has_static =
            kv.contains_key("aws_access_key_id") && kv.contains_key("aws_secret_access_key");

        profiles.insert(
            profile_name.clone(),
            AwsProfileSummary {
                name: profile_name,
                region: kv.get("region").cloned(),
                sso_start_url,
                sso_region,
                sso_account_id: kv.get("sso_account_id").cloned(),
                sso_role_name: kv.get("sso_role_name").cloned(),
                sso_session,
                role_arn: kv.get("role_arn").cloned(),
                source_profile: kv.get("source_profile").cloned(),
                has_static_credentials: has_static,
            },
        );
    }

    for (sec_name, kv) in &cred_sections {
        let profile_name = sec_name.trim().to_string();
        if profile_name.is_empty() {
            continue;
        }
        let has_static =
            kv.contains_key("aws_access_key_id") && kv.contains_key("aws_secret_access_key");
        profiles
            .entry(profile_name.clone())
            .and_modify(|p| {
                if has_static {
                    p.has_static_credentials = true;
                }
                if p.region.is_none() {
                    p.region = kv.get("region").cloned();
                }
            })
            .or_insert_with(|| AwsProfileSummary {
                name: profile_name,
                region: kv.get("region").cloned(),
                sso_start_url: None,
                sso_region: None,
                sso_account_id: None,
                sso_role_name: None,
                sso_session: None,
                role_arn: kv.get("role_arn").cloned(),
                source_profile: kv.get("source_profile").cloned(),
                has_static_credentials: has_static,
            });
    }

    Ok(profiles.into_values().collect())
}

/// Load static or session credentials for `profile_name` from `~/.aws/credentials` (falling back to
/// `~/.aws/config`, honoring `AWS_SHARED_CREDENTIALS_FILE` and `AWS_CONFIG_FILE`).
pub fn load_aws_profile_credentials(profile_name: &str) -> CairnResult<AwsCredentials> {
    let target = profile_name.trim();
    if target.is_empty() {
        return Err(CairnError::invalid_input(
            "AWS profile name must not be empty",
        ));
    }

    if let Some(cred_path) = resolve_aws_credentials_path() {
        if let Some(content) = read_bounded_file(&cred_path)? {
            let sections = parse_aws_ini(&content);
            if let Some(kv) = sections.get(target) {
                if let Some(creds) = extract_aws_creds_from_map(kv) {
                    return Ok(creds);
                }
            }
        }
    }

    if let Some(cfg_path) = resolve_aws_config_path() {
        if let Some(content) = read_bounded_file(&cfg_path)? {
            let sections = parse_aws_ini(&content);
            for (sec_name, kv) in &sections {
                if normalize_aws_config_profile_section(sec_name).as_deref() == Some(target) {
                    if let Some(creds) = extract_aws_creds_from_map(kv) {
                        return Ok(creds);
                    }
                }
            }
        }
    }

    Err(CairnError::not_found(format!(
        "AWS credentials not found for profile `{target}`"
    )))
}

fn extract_aws_creds_from_map(kv: &BTreeMap<String, String>) -> Option<AwsCredentials> {
    let access_key_id = kv
        .get("aws_access_key_id")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())?
        .to_string();
    let secret_access_key = kv
        .get("aws_secret_access_key")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())?;
    let session_token = kv
        .get("aws_session_token")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(SecretString::new);
    Some(AwsCredentials {
        access_key_id,
        secret_access_key: SecretString::new(secret_access_key),
        session_token,
        expiration_epoch_secs: None,
    })
}

/// Load the freshest cached AWS SSO bearer token matching `sso_start_url` from `~/.aws/sso/cache`
/// (honoring `AWS_SSO_CACHE_DIR` for deterministic tests).
pub fn load_aws_sso_cached_token(sso_start_url: &str) -> CairnResult<Option<AwsSsoCachedToken>> {
    let target_url = sso_start_url.trim().trim_end_matches('/');
    if target_url.is_empty() {
        return Err(CairnError::invalid_input(
            "AWS SSO start URL must not be empty",
        ));
    }

    let Some(cache_dir) = resolve_aws_sso_cache_dir() else {
        return Ok(None);
    };
    let entries = match fs::read_dir(&cache_dir) {
        Ok(rd) => rd,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(CairnError::io(err)),
    };

    let mut best: Option<AwsSsoCachedToken> = None;
    for entry_res in entries {
        let Ok(entry) = entry_res else {
            continue;
        };
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(Some(text)) = read_bounded_file(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let Some(start_url) = val.get("startUrl").and_then(|v| v.as_str()) else {
            continue;
        };
        if !start_url
            .trim()
            .trim_end_matches('/')
            .eq_ignore_ascii_case(target_url)
        {
            continue;
        }
        let Some(access_token) = val
            .get("accessToken")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        else {
            continue;
        };
        let Some(expires_raw) = val.get("expiresAt").and_then(|v| v.as_str()) else {
            continue;
        };
        let Ok(expires_at_epoch_secs) = parse_rfc3339_epoch_secs(expires_raw) else {
            continue;
        };

        let candidate = AwsSsoCachedToken {
            start_url: start_url.to_string(),
            region: val
                .get("region")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            access_token: SecretString::new(access_token),
            expires_at_epoch_secs,
        };
        if best
            .as_ref()
            .is_none_or(|prev| candidate.expires_at_epoch_secs > prev.expires_at_epoch_secs)
        {
            best = Some(candidate);
        }
    }

    Ok(best)
}

// ---------------------------------------------------------------------------
// Local GCP ADC Detection & Loading
// ---------------------------------------------------------------------------

fn default_gcp_adc_paths() -> Vec<(String, PathBuf)> {
    let mut paths = Vec::new();
    if let Some(env_path) =
        std::env::var_os("GOOGLE_APPLICATION_CREDENTIALS").filter(|v| !v.is_empty())
    {
        paths.push((
            "GOOGLE_APPLICATION_CREDENTIALS".to_string(),
            PathBuf::from(env_path),
        ));
    }
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        paths.push((
            "%APPDATA%\\gcloud\\application_default_credentials.json".to_string(),
            PathBuf::from(appdata)
                .join("gcloud")
                .join("application_default_credentials.json"),
        ));
    }
    if let Some(home) = user_home_dir() {
        paths.push((
            "~/.config/gcloud/application_default_credentials.json".to_string(),
            home.join(".config")
                .join("gcloud")
                .join("application_default_credentials.json"),
        ));
    }
    paths
}

/// Parse GCP ADC JSON (`authorized_user` or `service_account`) into `GcpAdcCredentials`.
pub fn parse_gcp_adc_json(raw_json: &str) -> CairnResult<GcpAdcCredentials> {
    let val: serde_json::Value = serde_json::from_str(raw_json.trim())
        .map_err(|e| CairnError::invalid_input(format!("invalid GCP ADC JSON: {e}")))?;
    let cred_type = val
        .get("type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CairnError::invalid_input("GCP ADC JSON missing `type` field"))?;

    let token_uri = val
        .get("token_uri")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_GCP_TOKEN_URI)
        .to_string();

    match cred_type {
        "authorized_user" => {
            let client_id = require_json_string(&val, "client_id")?;
            let client_secret = require_json_string(&val, "client_secret")?;
            let refresh_token = require_json_string(&val, "refresh_token")?;
            let quota_project_id = val
                .get("quota_project_id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            Ok(GcpAdcCredentials::AuthorizedUser {
                client_id,
                client_secret: SecretString::new(client_secret),
                refresh_token: SecretString::new(refresh_token),
                quota_project_id,
                token_uri,
            })
        }
        "service_account" => {
            let client_email = require_json_string(&val, "client_email")?;
            let private_key = require_json_string(&val, "private_key")?;
            let project_id = val
                .get("project_id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let private_key_id = val
                .get("private_key_id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            Ok(GcpAdcCredentials::ServiceAccount {
                project_id,
                client_email,
                private_key_pem: SecretString::new(private_key),
                private_key_id,
                token_uri,
            })
        }
        other => Err(CairnError::unsupported(format!(
            "unsupported GCP ADC credential type `{other}` (expected `authorized_user` or `service_account`)"
        ))),
    }
}

fn require_json_string(val: &serde_json::Value, key: &str) -> CairnResult<String> {
    val.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| CairnError::invalid_input(format!("GCP ADC JSON missing `{key}` field")))
}

/// Probe standard GCP ADC locations without exposing any secret values.
pub fn detect_gcp_adc() -> GcpAdcDetection {
    for (source_label, path) in default_gcp_adc_paths() {
        let Ok(Some(text)) = read_bounded_file(&path) else {
            continue;
        };
        if let Ok(creds) = parse_gcp_adc_json(&text) {
            return match creds {
                GcpAdcCredentials::AuthorizedUser {
                    quota_project_id, ..
                } => GcpAdcDetection {
                    found: true,
                    kind: Some(GcpAdcKind::AuthorizedUser),
                    source: source_label,
                    project_id: quota_project_id,
                    client_email: None,
                },
                GcpAdcCredentials::ServiceAccount {
                    project_id,
                    client_email,
                    ..
                } => GcpAdcDetection {
                    found: true,
                    kind: Some(GcpAdcKind::ServiceAccount),
                    source: source_label,
                    project_id,
                    client_email: Some(client_email),
                },
            };
        }
    }

    GcpAdcDetection {
        found: false,
        kind: None,
        source: "none".to_string(),
        project_id: None,
        client_email: None,
    }
}

/// Load GCP ADC credentials from either:
/// - explicit JSON payload (e.g., Service Account JSON retrieved from OS Keychain),
/// - explicit filesystem path, or
/// - standard ADC discovery chain (`GOOGLE_APPLICATION_CREDENTIALS`, `%APPDATA%\gcloud\...`,
///   `~/.config/gcloud/application_default_credentials.json`).
pub fn load_gcp_adc(explicit_path_or_json: Option<&str>) -> CairnResult<GcpAdcCredentials> {
    if let Some(raw) = explicit_path_or_json
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if raw.starts_with('{') {
            return parse_gcp_adc_json(raw);
        }
        let path = Path::new(raw);
        let text = read_bounded_file(path)?.ok_or_else(|| {
            CairnError::not_found(format!("GCP ADC file not found at `{}`", path.display()))
        })?;
        return parse_gcp_adc_json(&text);
    }

    for (_, path) in default_gcp_adc_paths() {
        if let Some(text) = read_bounded_file(&path)? {
            return parse_gcp_adc_json(&text);
        }
    }

    Err(CairnError::not_found(
        "Google Cloud Application Default Credentials not found; run `gcloud auth application-default login` or configure a Service Account JSON in OS Keychain",
    ))
}

// ---------------------------------------------------------------------------
// Time & RFC 3339 Helpers
// ---------------------------------------------------------------------------

pub(crate) fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Pure-Rust RFC 3339 UTC/offset timestamp parser (e.g. `2026-12-14T10:30:00Z`,
/// `2026-12-14T10:30:00.123+09:00`) returning Unix epoch seconds.
pub fn parse_rfc3339_epoch_secs(raw: &str) -> CairnResult<u64> {
    let s = raw.trim();
    if s.len() < 20 {
        return Err(CairnError::protocol(format!(
            "invalid RFC 3339 timestamp `{s}`"
        )));
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return Err(CairnError::protocol(format!(
            "malformed RFC 3339 timestamp `{s}`"
        )));
    }

    let year: i64 = s[0..4]
        .parse()
        .map_err(|_| CairnError::protocol("invalid RFC 3339 year"))?;
    let month: u32 = s[5..7]
        .parse()
        .map_err(|_| CairnError::protocol("invalid RFC 3339 month"))?;
    let day: u32 = s[8..10]
        .parse()
        .map_err(|_| CairnError::protocol("invalid RFC 3339 day"))?;
    let hour: i64 = s[11..13]
        .parse()
        .map_err(|_| CairnError::protocol("invalid RFC 3339 hour"))?;
    let minute: i64 = s[14..16]
        .parse()
        .map_err(|_| CairnError::protocol("invalid RFC 3339 minute"))?;
    let second: i64 = s[17..19]
        .parse()
        .map_err(|_| CairnError::protocol("invalid RFC 3339 second"))?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return Err(CairnError::protocol(format!(
            "out-of-range RFC 3339 timestamp `{s}`"
        )));
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return Err(CairnError::protocol(
                "invalid fractional seconds in RFC 3339",
            ));
        }
        rest = &after_dot[digits..];
    }

    let tz_offset_secs: i64 = if rest.eq_ignore_ascii_case("z") {
        0
    } else if rest.len() == 6 && (rest.starts_with('+') || rest.starts_with('-')) {
        let sign: i64 = if rest.starts_with('+') { 1 } else { -1 };
        if rest.as_bytes()[3] != b':' {
            return Err(CairnError::protocol("malformed RFC 3339 timezone offset"));
        }
        let tz_h: i64 = rest[1..3]
            .parse()
            .map_err(|_| CairnError::protocol("invalid RFC 3339 timezone hour"))?;
        let tz_m: i64 = rest[4..6]
            .parse()
            .map_err(|_| CairnError::protocol("invalid RFC 3339 timezone minute"))?;
        if tz_h > 23 || tz_m > 59 {
            return Err(CairnError::protocol(
                "out-of-range RFC 3339 timezone offset",
            ));
        }
        sign * (tz_h * 3600 + tz_m * 60)
    } else if rest.eq_ignore_ascii_case("utc") {
        0
    } else {
        return Err(CairnError::protocol(format!(
            "unsupported RFC 3339 timezone suffix `{rest}`"
        )));
    };

    let days = days_from_civil(year, month, day);
    let total_secs = days
        .saturating_mul(86_400)
        .saturating_add(hour * 3_600 + minute * 60 + second)
        .saturating_sub(tz_offset_secs);
    u64::try_from(total_secs)
        .map_err(|_| CairnError::protocol("RFC 3339 timestamp predates Unix epoch"))
}

/// Howard Hinnant days-from-civil algorithm (days since 1970-01-01).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

// ---------------------------------------------------------------------------
// Network & Cryptographic Operations (`#[cfg(feature = "http-tls")]`)
// ---------------------------------------------------------------------------

#[cfg(feature = "http-tls")]
fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(feature = "http-tls")]
fn validate_cloud_segment(label: &str, value: &str) -> CairnResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.bytes().any(|b| {
            b == b'/'
                || b == b'?'
                || b == b'#'
                || b == b'\\'
                || b == b'@'
                || b.is_ascii_whitespace()
                || b.is_ascii_control()
        })
    {
        return Err(CairnError::invalid_input(format!(
            "{label} must be non-empty and contain no path or control characters"
        )));
    }
    Ok(trimmed.to_string())
}

/// Generate an official AWS RDS IAM database authentication token using Pure-Rust SigV4
/// query-string presigning (`service = "rds-db"`, `Action=connect`, `X-Amz-Expires=900`).
///
/// Strips the `https://` scheme prefix per the official AWS RDS IAM authentication token format:
/// `<host>:<port>/?Action=connect&DBUser=...&X-Amz-Algorithm=AWS4-HMAC-SHA256&...&X-Amz-Signature=...`
#[cfg(feature = "http-tls")]
pub fn generate_aws_rds_iam_auth_token(
    host: &str,
    port: u16,
    db_user: &str,
    region: &str,
    creds: &AwsCredentials,
    now: SystemTime,
) -> CairnResult<SecretString> {
    let clean_host = validate_cloud_segment("RDS host", host)?;
    let clean_region = validate_cloud_segment("AWS region", region)?;
    let clean_user = db_user.trim();
    if clean_user.is_empty() || clean_user.bytes().any(|b| b.is_ascii_control()) {
        return Err(CairnError::invalid_input(
            "RDS IAM db_user must be non-empty and contain no control characters",
        ));
    }
    if port == 0 {
        return Err(CairnError::invalid_input("RDS port must be non-zero"));
    }
    if creds.access_key_id.trim().is_empty() || creds.secret_access_key.is_empty() {
        return Err(CairnError::invalid_input(
            "AWS credentials must contain non-empty access_key_id and secret_access_key",
        ));
    }

    let unix_secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let amz_date = format_amz_date_from_unix_secs(unix_secs);
    let date_stamp = &amz_date[..8];
    let service = "rds-db";
    let credential_scope = format!("{date_stamp}/{clean_region}/{service}/aws4_request");
    let credential = format!("{}/{credential_scope}", creds.access_key_id.trim());
    let authority = format!("{clean_host}:{port}");

    let mut params: Vec<(&str, String)> = vec![
        ("Action", "connect".to_string()),
        ("DBUser", percent_encode_query_component(clean_user)),
        ("X-Amz-Algorithm", "AWS4-HMAC-SHA256".to_string()),
        (
            "X-Amz-Credential",
            percent_encode_query_component(&credential),
        ),
        ("X-Amz-Date", amz_date.clone()),
        ("X-Amz-Expires", AWS_RDS_IAM_TOKEN_EXPIRES_SECS.to_string()),
        ("X-Amz-SignedHeaders", "host".to_string()),
    ];
    if let Some(tok) = creds.session_token.as_ref().filter(|t| !t.is_empty()) {
        params.push((
            "X-Amz-Security-Token",
            percent_encode_query_component(tok.expose()),
        ));
    }
    params.sort_by(|a, b| a.0.cmp(b.0));

    let canonical_query = params
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");

    let empty_payload_hash = sha256_hex(b"");
    let canonical_request =
        format!("GET\n/\n{canonical_query}\nhost:{authority}\n\nhost\n{empty_payload_hash}");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );

    let k_secret = Zeroizing::new(format!("AWS4{}", creds.secret_access_key.expose()));
    let k_date = Zeroizing::new(hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes()));
    let k_region = Zeroizing::new(hmac_sha256(k_date.as_slice(), clean_region.as_bytes()));
    let k_service = Zeroizing::new(hmac_sha256(k_region.as_slice(), service.as_bytes()));
    let k_signing = Zeroizing::new(hmac_sha256(k_service.as_slice(), b"aws4_request"));
    let signature = hex_lower(&hmac_sha256(
        k_signing.as_slice(),
        string_to_sign.as_bytes(),
    ));

    let token = format!("{authority}/?{canonical_query}&X-Amz-Signature={signature}");
    Ok(SecretString::new(token))
}

/// Fetch temporary AWS role credentials from AWS IAM Identity Center (SSO) Portal:
/// `GET https://portal.sso.<sso_region>.amazonaws.com/federation/credentials`.
#[cfg(feature = "http-tls")]
pub async fn fetch_aws_sso_role_credentials(
    sso_region: &str,
    account_id: &str,
    role_name: &str,
    access_token: &SecretString,
    endpoint_override: Option<&str>,
    air_gapped: bool,
    cancel: &CancellationToken,
) -> CairnResult<AwsCredentials> {
    let clean_region = validate_cloud_segment("AWS SSO region", sso_region)?;
    let clean_account = validate_cloud_segment("AWS SSO account_id", account_id)?;
    let clean_role = role_name.trim();
    if clean_role.is_empty() {
        return Err(CairnError::invalid_input(
            "AWS SSO role_name must not be empty",
        ));
    }
    if access_token.is_empty() {
        return Err(CairnError::invalid_input(
            "AWS SSO bearer token must not be empty",
        ));
    }

    let base_url = endpoint_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://portal.sso.{clean_region}.amazonaws.com"));
    enforce_air_gap_policy(air_gapped, &base_url)?;

    let (mut cfg, base_path) = HttpClientConfig::from_url(&base_url)?;
    cfg.max_response_bytes = MAX_AUTH_RESPONSE_BYTES;
    let client = HttpClient::new(cfg)?;

    let path_and_query = format!(
        "{base_path}/federation/credentials?account_id={}&role_name={}",
        percent_encode_query_component(&clean_account),
        percent_encode_query_component(clean_role)
    );
    let req = HttpRequest::get(path_and_query)
        .header("x-amz-sso_bearer_token", access_token.expose())
        .header("Accept", "application/json");

    let resp = client.send(&req, cancel).await?;
    if !resp.is_success() {
        return Err(CairnError::auth_failed(format!(
            "AWS SSO GetRoleCredentials failed with HTTP {}: {}",
            resp.status,
            truncate_snippet(&resp.body_string_lossy(), 256)
        )));
    }

    let parsed: serde_json::Value = serde_json::from_slice(&resp.body).map_err(|e| {
        CairnError::protocol(format!("invalid AWS SSO GetRoleCredentials JSON: {e}"))
    })?;
    let rc = parsed.get("roleCredentials").ok_or_else(|| {
        CairnError::protocol("AWS SSO GetRoleCredentials response missing `roleCredentials`")
    })?;

    let access_key_id = rc
        .get("accessKeyId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CairnError::protocol("AWS SSO response missing `accessKeyId`"))?
        .to_string();
    let secret_access_key = rc
        .get("secretAccessKey")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CairnError::protocol("AWS SSO response missing `secretAccessKey`"))?;
    let session_token = rc
        .get("sessionToken")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(SecretString::new);
    let expiration_epoch_secs = rc.get("expiration").and_then(|v| v.as_u64()).map(|ms| {
        if ms > 10_000_000_000 {
            ms / 1_000
        } else {
            ms
        }
    });

    Ok(AwsCredentials {
        access_key_id,
        secret_access_key: SecretString::new(secret_access_key),
        session_token,
        expiration_epoch_secs,
    })
}

/// Assume an AWS IAM role via `POST https://sts.<region>.amazonaws.com/` signed with SigV4.
#[cfg(feature = "http-tls")]
#[allow(clippy::too_many_arguments)]
pub async fn assume_aws_sts_role(
    base_creds: &AwsCredentials,
    region: &str,
    role_arn: &str,
    role_session_name: &str,
    external_id: Option<&str>,
    duration_secs: Option<u32>,
    endpoint_override: Option<&str>,
    air_gapped: bool,
    cancel: &CancellationToken,
) -> CairnResult<AwsCredentials> {
    let clean_region = validate_cloud_segment("AWS STS region", region)?;
    let clean_role_arn = role_arn.trim();
    let clean_session = role_session_name.trim();
    if clean_role_arn.is_empty() || clean_session.is_empty() {
        return Err(CairnError::invalid_input(
            "AWS STS AssumeRole requires non-empty role_arn and role_session_name",
        ));
    }

    let base_url = endpoint_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://sts.{clean_region}.amazonaws.com"));
    enforce_air_gap_policy(air_gapped, &base_url)?;

    let (mut cfg, base_path) = HttpClientConfig::from_url(&base_url)?;
    cfg.max_response_bytes = MAX_AUTH_RESPONSE_BYTES;
    let host_header = cfg.host_header_value();
    let client = HttpClient::new(cfg)?;

    let mut form_parts = vec![
        "Action=AssumeRole".to_string(),
        "Version=2011-06-15".to_string(),
        format!("RoleArn={}", percent_encode_query_component(clean_role_arn)),
        format!(
            "RoleSessionName={}",
            percent_encode_query_component(clean_session)
        ),
    ];
    if let Some(ext) = external_id.map(str::trim).filter(|s| !s.is_empty()) {
        form_parts.push(format!(
            "ExternalId={}",
            percent_encode_query_component(ext)
        ));
    }
    if let Some(dur) = duration_secs {
        form_parts.push(format!("DurationSeconds={dur}"));
    }
    let body_str = form_parts.join("&");
    let path = if base_path.is_empty() {
        "/".to_string()
    } else {
        base_path
    };

    let amz_date = format_amz_date_now();
    let extra_headers = [("content-type", "application/x-www-form-urlencoded")];
    let sig_headers = sign_aws_sigv4(&AwsSigV4Params {
        method: "POST",
        host: &host_header,
        path: &path,
        query: "",
        region: &clean_region,
        service: "sts",
        access_key_id: &base_creds.access_key_id,
        secret_access_key: &base_creds.secret_access_key,
        session_token: base_creds.session_token.as_ref(),
        amz_date: &amz_date,
        extra_headers: &extra_headers,
        payload: body_str.as_bytes(),
        include_payload_sha256_header: false,
    })?;

    let req = HttpRequest::post(path)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .headers(sig_headers)
        .body(body_str.into_bytes());

    let resp = client.send(&req, cancel).await?;
    let body_text = resp.body_string_lossy();
    if !resp.is_success() {
        return Err(CairnError::auth_failed(format!(
            "AWS STS AssumeRole failed with HTTP {}: {}",
            resp.status,
            truncate_snippet(&body_text, 256)
        )));
    }

    parse_sts_assume_role_xml(&body_text)
}

#[cfg(feature = "http-tls")]
pub(crate) fn parse_sts_assume_role_xml(xml: &str) -> CairnResult<AwsCredentials> {
    let creds_block = extract_xml_tag(xml, "Credentials").unwrap_or(xml);
    let access_key_id = extract_xml_tag(creds_block, "AccessKeyId")
        .map(unescape_xml)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CairnError::protocol("AWS STS AssumeRole XML missing <AccessKeyId>"))?;
    let secret_access_key = extract_xml_tag(creds_block, "SecretAccessKey")
        .map(unescape_xml)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CairnError::protocol("AWS STS AssumeRole XML missing <SecretAccessKey>"))?;
    let session_token = extract_xml_tag(creds_block, "SessionToken")
        .map(unescape_xml)
        .filter(|s| !s.is_empty())
        .map(SecretString::new);
    let expiration_epoch_secs = extract_xml_tag(creds_block, "Expiration")
        .map(unescape_xml)
        .and_then(|s| parse_rfc3339_epoch_secs(&s).ok());

    Ok(AwsCredentials {
        access_key_id,
        secret_access_key: SecretString::new(secret_access_key),
        session_token,
        expiration_epoch_secs,
    })
}

/// Sign an arbitrary JWT header and claims JSON using Pure-Rust `ring` RS256
/// (`RSA_PKCS1_SHA256`), accepting either PKCS#8 (`-----BEGIN PRIVATE KEY-----`) or
/// PKCS#1 (`-----BEGIN RSA PRIVATE KEY-----`) PEM keys.
///
/// Reusable across GCP Service Account OAuth2 JWT-bearer assertions and Snowflake Key-Pair Auth.
#[cfg(feature = "http-tls")]
pub fn sign_rs256_jwt(
    header_json: &str,
    claims_json: &str,
    private_key_pem: &SecretString,
) -> CairnResult<SecretString> {
    let key_pair = parse_rsa_key_pair_from_pem(private_key_pem.expose())?;
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header_b64 = b64.encode(header_json.as_bytes());
    let claims_b64 = b64.encode(claims_json.as_bytes());
    let signing_input = format!("{header_b64}.{claims_b64}");

    let rng = SystemRandom::new();
    let mut sig = vec![0u8; key_pair.public().modulus_len()];
    key_pair
        .sign(&RSA_PKCS1_SHA256, &rng, signing_input.as_bytes(), &mut sig)
        .map_err(|_| CairnError::auth_failed("RS256 JWT signing failed"))?;

    let sig_b64 = b64.encode(&sig);
    Ok(SecretString::new(format!("{signing_input}.{sig_b64}")))
}

#[cfg(feature = "http-tls")]
fn parse_rsa_key_pair_from_pem(pem: &str) -> CairnResult<RsaKeyPair> {
    let normalized = pem.replace("\\n", "\n");
    let (is_pkcs8, body) = if let Some(inner) = extract_pem_body(
        &normalized,
        "-----BEGIN PRIVATE KEY-----",
        "-----END PRIVATE KEY-----",
    ) {
        (true, inner)
    } else if let Some(inner) = extract_pem_body(
        &normalized,
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----END RSA PRIVATE KEY-----",
    ) {
        (false, inner)
    } else {
        return Err(CairnError::invalid_input(
            "expected PEM-encoded PKCS#8 (`BEGIN PRIVATE KEY`) or PKCS#1 (`BEGIN RSA PRIVATE KEY`) RSA private key",
        ));
    };

    let clean_b64: Zeroizing<String> = Zeroizing::new(
        body.chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect::<String>(),
    );
    let der = Zeroizing::new(
        base64::engine::general_purpose::STANDARD
            .decode(clean_b64.as_bytes())
            .map_err(|_| CairnError::invalid_input("invalid base64 inside RSA private key PEM"))?,
    );

    if is_pkcs8 {
        RsaKeyPair::from_pkcs8(&der)
            .map_err(|_| CairnError::invalid_input("invalid PKCS#8 RSA private key"))
    } else {
        RsaKeyPair::from_der(&der)
            .map_err(|_| CairnError::invalid_input("invalid PKCS#1 RSA private key"))
    }
}

#[cfg(feature = "http-tls")]
fn extract_pem_body<'a>(pem: &'a str, begin: &str, end: &str) -> Option<&'a str> {
    let start_idx = pem.find(begin)? + begin.len();
    let rest = &pem[start_idx..];
    let end_idx = rest.find(end)?;
    Some(&rest[..end_idx])
}

/// Build an RS256-signed OAuth 2.0 JWT assertion for a GCP Service Account.
#[cfg(feature = "http-tls")]
pub fn build_gcp_service_account_jwt(
    client_email: &str,
    private_key_pem: &SecretString,
    private_key_id: Option<&str>,
    token_uri: &str,
    scopes: &[&str],
    now_epoch_secs: u64,
) -> CairnResult<SecretString> {
    let email = client_email.trim();
    if email.is_empty() {
        return Err(CairnError::invalid_input(
            "GCP service account client_email must not be empty",
        ));
    }
    let scope_str = if scopes.is_empty() {
        GCP_CLOUD_PLATFORM_SCOPE.to_string()
    } else {
        scopes
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };

    let mut header = serde_json::json!({
        "alg": "RS256",
        "typ": "JWT",
    });
    if let Some(kid) = private_key_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(obj) = header.as_object_mut() {
            obj.insert(
                "kid".to_string(),
                serde_json::Value::String(kid.to_string()),
            );
        }
    }
    let claims = serde_json::json!({
        "iss": email,
        "scope": scope_str,
        "aud": token_uri,
        "iat": now_epoch_secs,
        "exp": now_epoch_secs.saturating_add(3600),
    });

    sign_rs256_jwt(&header.to_string(), &claims.to_string(), private_key_pem)
}

/// Exchange GCP ADC credentials (`authorized_user` refresh token or `service_account` RS256 JWT)
/// for a short-lived OAuth 2.0 Bearer access token.
#[cfg(feature = "http-tls")]
pub async fn exchange_gcp_oauth_token(
    creds: &GcpAdcCredentials,
    scopes: &[&str],
    token_uri_override: Option<&str>,
    air_gapped: bool,
    cancel: &CancellationToken,
) -> CairnResult<CachedCloudToken> {
    let target_url = match token_uri_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(url) => url.to_string(),
        None => match creds {
            GcpAdcCredentials::AuthorizedUser { token_uri, .. }
            | GcpAdcCredentials::ServiceAccount { token_uri, .. } => token_uri.clone(),
        },
    };
    enforce_air_gap_policy(air_gapped, &target_url)?;

    let (mut cfg, path) = HttpClientConfig::from_url(&target_url)?;
    cfg.max_response_bytes = MAX_AUTH_RESPONSE_BYTES;
    let client = HttpClient::new(cfg)?;
    let req_path = if path.is_empty() {
        "/".to_string()
    } else {
        path
    };

    let form_body = match creds {
        GcpAdcCredentials::AuthorizedUser {
            client_id,
            client_secret,
            refresh_token,
            ..
        } => Zeroizing::new(format!(
            "grant_type=refresh_token&client_id={}&client_secret={}&refresh_token={}",
            percent_encode_query_component(client_id),
            percent_encode_query_component(client_secret.expose()),
            percent_encode_query_component(refresh_token.expose()),
        )),
        GcpAdcCredentials::ServiceAccount {
            client_email,
            private_key_pem,
            private_key_id,
            ..
        } => {
            let assertion = build_gcp_service_account_jwt(
                client_email,
                private_key_pem,
                private_key_id.as_deref(),
                &target_url,
                scopes,
                now_epoch_secs(),
            )?;
            Zeroizing::new(format!(
                "grant_type={}&assertion={}",
                percent_encode_query_component("urn:ietf:params:oauth:grant-type:jwt-bearer"),
                percent_encode_query_component(assertion.expose()),
            ))
        }
    };

    let req = HttpRequest::post(req_path)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(form_body.as_bytes().to_vec());

    let resp = client.send(&req, cancel).await?;
    if !resp.is_success() {
        return Err(CairnError::auth_failed(format!(
            "GCP OAuth2 token exchange failed with HTTP {}: {}",
            resp.status,
            truncate_snippet(&resp.body_string_lossy(), 256)
        )));
    }

    let parsed: serde_json::Value = serde_json::from_slice(&resp.body).map_err(|e| {
        CairnError::protocol(format!("invalid GCP OAuth2 token response JSON: {e}"))
    })?;
    let access_token = parsed
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CairnError::protocol("GCP OAuth2 response missing `access_token`"))?;
    let expires_in = parsed
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);

    Ok(CachedCloudToken {
        token: SecretString::new(access_token),
        expires_at_epoch_secs: now_epoch_secs().saturating_add(expires_in),
    })
}

// ---------------------------------------------------------------------------
// Microsoft Entra ID (Azure AD) OAuth 2.0 Flows
// ---------------------------------------------------------------------------

#[cfg(feature = "http-tls")]
fn build_azure_oauth_url(
    tenant_id: &str,
    suffix: &str,
    endpoint_override: Option<&str>,
) -> CairnResult<String> {
    let clean_tenant = validate_cloud_segment("Azure tenant_id", tenant_id)?;
    let authority = endpoint_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_AZURE_AUTHORITY_URL)
        .trim_end_matches('/');
    Ok(format!("{authority}/{clean_tenant}/oauth2/v2.0/{suffix}"))
}

#[cfg(feature = "http-tls")]
fn parse_azure_token_response(body: &[u8]) -> CairnResult<AzureTokenResponse> {
    let parsed: serde_json::Value = serde_json::from_slice(body)
        .map_err(|e| CairnError::protocol(format!("invalid Azure token response JSON: {e}")))?;
    let access_token = parsed
        .get("access_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CairnError::protocol("Azure OAuth2 response missing `access_token`"))?;
    let refresh_token = parsed
        .get("refresh_token")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(SecretString::new);
    let expires_in = parsed
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);
    let token_type = parsed
        .get("token_type")
        .and_then(|v| v.as_str())
        .unwrap_or("Bearer")
        .to_string();
    let scope = parsed
        .get("scope")
        .and_then(|v| v.as_str())
        .map(str::to_string);

    Ok(AzureTokenResponse {
        access_token: SecretString::new(access_token),
        refresh_token,
        expires_in,
        token_type,
        scope,
    })
}

/// Request an Azure Entra ID access token via OAuth 2.0 Client Credentials flow:
/// `POST https://login.microsoftonline.com/{tenant_id}/oauth2/v2.0/token`.
#[cfg(feature = "http-tls")]
pub async fn request_azure_client_credentials_token(
    tenant_id: &str,
    client_id: &str,
    client_secret: &SecretString,
    scope: &str,
    endpoint_override: Option<&str>,
    air_gapped: bool,
    cancel: &CancellationToken,
) -> CairnResult<AzureTokenResponse> {
    let clean_client_id = client_id.trim();
    let clean_scope = scope.trim();
    if clean_client_id.is_empty() || client_secret.is_empty() || clean_scope.is_empty() {
        return Err(CairnError::invalid_input(
            "Azure client credentials flow requires non-empty client_id, client_secret, and scope",
        ));
    }

    let url = build_azure_oauth_url(tenant_id, "token", endpoint_override)?;
    enforce_air_gap_policy(air_gapped, &url)?;

    let (mut cfg, path) = HttpClientConfig::from_url(&url)?;
    cfg.max_response_bytes = MAX_AUTH_RESPONSE_BYTES;
    let client = HttpClient::new(cfg)?;

    let form_body = Zeroizing::new(format!(
        "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
        percent_encode_query_component(clean_client_id),
        percent_encode_query_component(client_secret.expose()),
        percent_encode_query_component(clean_scope),
    ));

    let req = HttpRequest::post(path)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(form_body.as_bytes().to_vec());

    let resp = client.send(&req, cancel).await?;
    if !resp.is_success() {
        return Err(CairnError::auth_failed(format!(
            "Azure Entra ID client_credentials failed with HTTP {}: {}",
            resp.status,
            truncate_snippet(&resp.body_string_lossy(), 256)
        )));
    }

    parse_azure_token_response(&resp.body)
}

/// Initiate a Microsoft Entra ID OAuth 2.0 Device Authorization Grant flow:
/// `POST https://login.microsoftonline.com/{tenant_id}/oauth2/v2.0/devicecode`.
#[cfg(feature = "http-tls")]
pub async fn start_azure_device_code_flow(
    tenant_id: &str,
    client_id: &str,
    scope: &str,
    endpoint_override: Option<&str>,
    air_gapped: bool,
    cancel: &CancellationToken,
) -> CairnResult<AzureDeviceCodeChallenge> {
    let clean_client_id = client_id.trim();
    let clean_scope = scope.trim();
    if clean_client_id.is_empty() || clean_scope.is_empty() {
        return Err(CairnError::invalid_input(
            "Azure device code flow requires non-empty client_id and scope",
        ));
    }

    let url = build_azure_oauth_url(tenant_id, "devicecode", endpoint_override)?;
    enforce_air_gap_policy(air_gapped, &url)?;

    let (mut cfg, path) = HttpClientConfig::from_url(&url)?;
    cfg.max_response_bytes = MAX_AUTH_RESPONSE_BYTES;
    let client = HttpClient::new(cfg)?;

    let form_body = format!(
        "client_id={}&scope={}",
        percent_encode_query_component(clean_client_id),
        percent_encode_query_component(clean_scope),
    );
    let req = HttpRequest::post(path)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(form_body.into_bytes());

    let resp = client.send(&req, cancel).await?;
    if !resp.is_success() {
        return Err(CairnError::auth_failed(format!(
            "Azure Entra ID devicecode start failed with HTTP {}: {}",
            resp.status,
            truncate_snippet(&resp.body_string_lossy(), 256)
        )));
    }

    let parsed: serde_json::Value = serde_json::from_slice(&resp.body).map_err(|e| {
        CairnError::protocol(format!("invalid Azure devicecode response JSON: {e}"))
    })?;
    let device_code = parsed
        .get("device_code")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CairnError::protocol("Azure devicecode response missing `device_code`"))?;
    let user_code = parsed
        .get("user_code")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| CairnError::protocol("Azure devicecode response missing `user_code`"))?
        .to_string();
    let verification_uri = parsed
        .get("verification_uri")
        .or_else(|| parsed.get("verification_url"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CairnError::protocol("Azure devicecode response missing `verification_uri`")
        })?
        .to_string();
    let expires_in = parsed
        .get("expires_in")
        .and_then(|v| v.as_u64())
        .unwrap_or(900);
    let interval = parsed.get("interval").and_then(|v| v.as_u64()).unwrap_or(5);
    let message = parsed
        .get("message")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            format!("Open {verification_uri} and enter code {user_code} to authenticate.")
        });

    Ok(AzureDeviceCodeChallenge {
        device_code: SecretString::new(device_code),
        user_code,
        verification_uri,
        expires_in,
        interval,
        message,
    })
}

/// Poll Microsoft Entra ID `/oauth2/v2.0/token` for completion of a Device Code challenge.
#[cfg(feature = "http-tls")]
pub async fn poll_azure_device_code_token(
    tenant_id: &str,
    client_id: &str,
    device_code: &SecretString,
    endpoint_override: Option<&str>,
    air_gapped: bool,
    cancel: &CancellationToken,
) -> CairnResult<AzureDeviceCodePollOutcome> {
    let clean_client_id = client_id.trim();
    if clean_client_id.is_empty() || device_code.is_empty() {
        return Err(CairnError::invalid_input(
            "Azure device code polling requires non-empty client_id and device_code",
        ));
    }

    let url = build_azure_oauth_url(tenant_id, "token", endpoint_override)?;
    enforce_air_gap_policy(air_gapped, &url)?;

    let (mut cfg, path) = HttpClientConfig::from_url(&url)?;
    cfg.max_response_bytes = MAX_AUTH_RESPONSE_BYTES;
    let client = HttpClient::new(cfg)?;

    let form_body = Zeroizing::new(format!(
        "grant_type={}&client_id={}&device_code={}",
        percent_encode_query_component("urn:ietf:params:oauth:grant-type:device_code"),
        percent_encode_query_component(clean_client_id),
        percent_encode_query_component(device_code.expose()),
    ));

    let req = HttpRequest::post(path)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(form_body.as_bytes().to_vec());

    let resp = client.send(&req, cancel).await?;
    if resp.is_success() {
        let token = parse_azure_token_response(&resp.body)?;
        return Ok(AzureDeviceCodePollOutcome::Issued(token));
    }

    if let Ok(err_json) = serde_json::from_slice::<serde_json::Value>(&resp.body) {
        if let Some(code) = err_json.get("error").and_then(|v| v.as_str()) {
            match code {
                "authorization_pending" => return Ok(AzureDeviceCodePollOutcome::Pending),
                "slow_down" => {
                    let suggested = err_json.get("interval").and_then(|v| v.as_u64());
                    return Ok(AzureDeviceCodePollOutcome::SlowDown {
                        suggested_interval_secs: suggested,
                    });
                }
                _ => {
                    let desc = err_json
                        .get("error_description")
                        .and_then(|v| v.as_str())
                        .unwrap_or(code);
                    return Err(CairnError::auth_failed(format!(
                        "Azure Entra ID device code flow failed ({code}): {}",
                        truncate_snippet(desc, 256)
                    )));
                }
            }
        }
    }

    Err(CairnError::auth_failed(format!(
        "Azure Entra ID device code poll failed with HTTP {}: {}",
        resp.status,
        truncate_snippet(&resp.body_string_lossy(), 256)
    )))
}

/// Refresh an Azure Entra ID OAuth 2.0 access token using a stored refresh token.
#[cfg(feature = "http-tls")]
pub async fn refresh_azure_token(
    tenant_id: &str,
    client_id: &str,
    refresh_token: &SecretString,
    scope: &str,
    endpoint_override: Option<&str>,
    air_gapped: bool,
    cancel: &CancellationToken,
) -> CairnResult<AzureTokenResponse> {
    let clean_client_id = client_id.trim();
    let clean_scope = scope.trim();
    if clean_client_id.is_empty() || refresh_token.is_empty() || clean_scope.is_empty() {
        return Err(CairnError::invalid_input(
            "Azure token refresh requires non-empty client_id, refresh_token, and scope",
        ));
    }

    let url = build_azure_oauth_url(tenant_id, "token", endpoint_override)?;
    enforce_air_gap_policy(air_gapped, &url)?;

    let (mut cfg, path) = HttpClientConfig::from_url(&url)?;
    cfg.max_response_bytes = MAX_AUTH_RESPONSE_BYTES;
    let client = HttpClient::new(cfg)?;

    let form_body = Zeroizing::new(format!(
        "grant_type=refresh_token&client_id={}&refresh_token={}&scope={}",
        percent_encode_query_component(clean_client_id),
        percent_encode_query_component(refresh_token.expose()),
        percent_encode_query_component(clean_scope),
    ));

    let req = HttpRequest::post(path)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .body(form_body.as_bytes().to_vec());

    let resp = client.send(&req, cancel).await?;
    if !resp.is_success() {
        return Err(CairnError::auth_failed(format!(
            "Azure Entra ID token refresh failed with HTTP {}: {}",
            resp.status,
            truncate_snippet(&resp.body_string_lossy(), 256)
        )));
    }

    parse_azure_token_response(&resp.body)
}

// ---------------------------------------------------------------------------
// Minimal Pure-Rust XML Tag & Snippet Utilities (shared with cloud_explorer)
// ---------------------------------------------------------------------------

#[cfg(feature = "http-tls")]
pub(crate) fn extract_xml_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let open_prefix = format!("<{tag} ");
    let close = format!("</{tag}>");

    let start = if let Some(idx) = xml.find(&open) {
        idx + open.len()
    } else {
        let idx = xml.find(&open_prefix)?;
        let rest = &xml[idx + open_prefix.len()..];
        let gt = rest.find('>')?;
        idx + open_prefix.len() + gt + 1
    };

    let end = xml[start..].find(&close)?;
    Some(xml[start..start + end].trim())
}

#[cfg(feature = "http-tls")]
pub(crate) fn extract_all_xml_blocks<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}>");
    let open_prefix = format!("<{tag} ");
    let close = format!("</{tag}>");
    let mut blocks = Vec::new();
    let mut rest = xml;

    loop {
        let next_open = match (rest.find(&open), rest.find(&open_prefix)) {
            (Some(a), Some(b)) => {
                if a <= b {
                    Some((a, a + open.len()))
                } else {
                    rest[b + open_prefix.len()..]
                        .find('>')
                        .map(|gt| (b, b + open_prefix.len() + gt + 1))
                }
            }
            (Some(a), None) => Some((a, a + open.len())),
            (None, Some(b)) => rest[b + open_prefix.len()..]
                .find('>')
                .map(|gt| (b, b + open_prefix.len() + gt + 1)),
            (None, None) => None,
        };

        let Some((_, content_start)) = next_open else {
            break;
        };
        let after_open = &rest[content_start..];
        let Some(close_rel) = after_open.find(&close) else {
            break;
        };
        blocks.push(&after_open[..close_rel]);
        rest = &after_open[close_rel + close.len()..];
    }

    blocks
}

#[cfg(feature = "http-tls")]
pub(crate) fn unescape_xml(raw: &str) -> String {
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

#[cfg(feature = "http-tls")]
pub(crate) fn truncate_snippet(raw: &str, max_chars: usize) -> String {
    let mut out: String = raw.trim().chars().take(max_chars).collect();
    if raw.trim().chars().count() > max_chars {
        out.push_str("...");
    }
    out
}
