//! Tauri v2 IPC commands for Cloud IAM Authentication (AWS / GCP / Microsoft Entra ID)
//! and Cloud Explorer Resource Discovery.
//!
//! Security & Privacy invariants:
//! - Air-Gap fail-closed: rejects all non-loopback cloud auth and discovery endpoints immediately
//!   with `CairnError::PolicyDenied` when `EffectiveSecurityPolicy::air_gapped == true`.
//! - Zero secret leakage to WebView: raw Azure `device_code`, access tokens, and refresh tokens
//!   are strictly held in backend `AppState` (`azure_device_flows`, `cloud_tokens`) or OS Keychain
//!   (`CredentialProvider`) and are NEVER serialized over IPC.
//! - Zero secret leakage in logs/errors: every request implements redacted `fmt::Debug`, and every
//!   error message and warning string passes through `Redactor::redact`.
//! - Loopback-only endpoint overrides: custom authority/discovery endpoint overrides are permitted
//!   strictly for loopback addresses (`127.0.0.1`, `localhost`, `[::1]`) to prevent SSRF or
//!   credential exfiltration.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use cairn_core::{
    detect_gcp_adc as core_detect_gcp_adc, discover_aws_resources, discover_azure_resources,
    discover_gcp_resources, enforce_air_gap_policy, exchange_gcp_oauth_token, is_loopback_url,
    list_aws_profiles as core_list_aws_profiles, load_gcp_adc, parse_gcp_adc_json,
    poll_azure_device_code_token, refresh_azure_token, request_azure_client_credentials_token,
    start_azure_device_code_flow, AwsExplorerEndpoints, AwsProfileSummary,
    AzureDeviceCodePollOutcome, AzureExplorerEndpoints, AzureScope, CairnError, CairnResult,
    CloudAuthConfig, CloudAuthMode, CloudDiscoveryReport, CloudProvider, ConnectionConfig,
    CredentialKind, CredentialProvider, EngineId, EnvironmentTag, GcpAdcCredentials,
    GcpAdcDetection, GcpExplorerEndpoints, Redactor, SecretString, DEFAULT_AZURE_AUTHORITY_URL,
    DEFAULT_GCP_TOKEN_URI, GCP_CLOUD_PLATFORM_SCOPE,
};
use cairn_drivers_sql::{
    resolve_aws_credentials, resolve_sql_cloud_iam_secret, CloudIamRuntimeOptions,
};
use serde::{Deserialize, Serialize};
use tauri::State;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::commands::{redacted_opt, resolve_effective_security_policy_async, IpcError};
use crate::state::{AppState, PendingAzureDeviceFlow};

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Scrub every `CairnError` variant through `Redactor::redact` before crossing the IPC boundary.
pub(crate) fn redact_cairn_error(err: CairnError) -> CairnError {
    match err {
        CairnError::AuthFailed(msg) => CairnError::AuthFailed(Redactor::redact(&msg)),
        CairnError::PolicyDenied(msg) => CairnError::PolicyDenied(Redactor::redact(&msg)),
        CairnError::ConfirmationRequired(msg) => {
            CairnError::ConfirmationRequired(Redactor::redact(&msg))
        }
        CairnError::ReadOnlyViolation(msg) => CairnError::ReadOnlyViolation(Redactor::redact(&msg)),
        CairnError::Cancelled => CairnError::Cancelled,
        CairnError::Timeout(msg) => CairnError::Timeout(Redactor::redact(&msg)),
        CairnError::Network(msg) => CairnError::Network(Redactor::redact(&msg)),
        CairnError::Tls(msg) => CairnError::Tls(Redactor::redact(&msg)),
        CairnError::Protocol(msg) => CairnError::Protocol(Redactor::redact(&msg)),
        CairnError::SidecarCrashed(msg) => CairnError::SidecarCrashed(Redactor::redact(&msg)),
        CairnError::NotFound(msg) => CairnError::NotFound(Redactor::redact(&msg)),
        CairnError::InvalidInput(msg) => CairnError::InvalidInput(Redactor::redact(&msg)),
        CairnError::Storage(msg) => CairnError::Storage(Redactor::redact(&msg)),
        CairnError::Unsupported(msg) => CairnError::Unsupported(Redactor::redact(&msg)),
        CairnError::Io(msg) => CairnError::Io(Redactor::redact(&msg)),
        CairnError::Internal(msg) => CairnError::Internal(Redactor::redact(&msg)),
    }
}

/// Overlay `CredentialProvider` combining ephemeral inline secrets from an IPC request with an
/// optional H4-pinned OS Keychain fallback.
pub(crate) struct InlineOverlayCredentialProvider {
    inline: HashMap<CredentialKind, SecretString>,
    fallback: Option<Arc<dyn CredentialProvider>>,
}

impl InlineOverlayCredentialProvider {
    pub(crate) fn new(fallback: Option<Arc<dyn CredentialProvider>>) -> Self {
        Self {
            inline: HashMap::new(),
            fallback,
        }
    }

    pub(crate) fn with_secret_opt(mut self, kind: CredentialKind, value: Option<String>) -> Self {
        if let Some(v) = value.filter(|s| !s.is_empty()) {
            self.inline.insert(kind, SecretString::new(v));
        }
        self
    }

    pub(crate) fn has_inline(&self, kind: CredentialKind) -> bool {
        self.inline.contains_key(&kind)
    }
}

#[async_trait]
impl CredentialProvider for InlineOverlayCredentialProvider {
    async fn resolve_secret(
        &self,
        profile_id: Uuid,
        kind: CredentialKind,
    ) -> CairnResult<Option<SecretString>> {
        if let Some(secret) = self.inline.get(&kind) {
            return Ok(Some(secret.clone()));
        }
        if let Some(fb) = &self.fallback {
            return fb.resolve_secret(profile_id, kind).await;
        }
        Ok(None)
    }

    async fn store_secret(
        &self,
        _profile_id: Uuid,
        _kind: CredentialKind,
        _secret: SecretString,
    ) -> CairnResult<()> {
        Err(CairnError::unsupported(
            "InlineOverlayCredentialProvider is read-only",
        ))
    }

    async fn delete_secret(&self, _profile_id: Uuid, _kind: CredentialKind) -> CairnResult<()> {
        Err(CairnError::unsupported(
            "InlineOverlayCredentialProvider is read-only",
        ))
    }
}

/// Guard custom test/emulator endpoint overrides so a WebView caller can never redirect cloud
/// authentication or discovery traffic to an untrusted remote domain.
fn validate_loopback_override<'a>(
    label: &str,
    override_url: Option<&'a str>,
) -> CairnResult<Option<&'a str>> {
    let Some(trimmed) = override_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if !is_loopback_url(trimmed) {
        return Err(CairnError::policy_denied(format!(
            "custom {label} override must point to a local loopback address"
        )));
    }
    Ok(Some(trimmed))
}

fn validate_aws_explorer_overrides(overrides: Option<&AwsExplorerEndpoints>) -> CairnResult<()> {
    let Some(ep) = overrides else {
        return Ok(());
    };
    validate_loopback_override("AWS RDS endpoint", ep.rds_endpoint.as_deref())?;
    validate_loopback_override("AWS DynamoDB endpoint", ep.dynamodb_endpoint.as_deref())?;
    validate_loopback_override("AWS Redshift endpoint", ep.redshift_endpoint.as_deref())?;
    validate_loopback_override("AWS Athena endpoint", ep.athena_endpoint.as_deref())?;
    Ok(())
}

fn validate_gcp_explorer_overrides(overrides: Option<&GcpExplorerEndpoints>) -> CairnResult<()> {
    let Some(ep) = overrides else {
        return Ok(());
    };
    validate_loopback_override("GCP SQL Admin endpoint", ep.sqladmin_endpoint.as_deref())?;
    validate_loopback_override("GCP Spanner endpoint", ep.spanner_endpoint.as_deref())?;
    validate_loopback_override("GCP BigQuery endpoint", ep.bigquery_endpoint.as_deref())?;
    validate_loopback_override("GCP Firestore endpoint", ep.firestore_endpoint.as_deref())?;
    Ok(())
}

fn validate_azure_explorer_overrides(
    overrides: Option<&AzureExplorerEndpoints>,
) -> CairnResult<()> {
    let Some(ep) = overrides else {
        return Ok(());
    };
    validate_loopback_override("Azure ARM endpoint", ep.arm_endpoint.as_deref())?;
    Ok(())
}

// ---------------------------------------------------------------------------
// DTOs (aligned with `apps/desktop/src/ipc/tauriClient.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartAzureDeviceLoginRequest {
    pub tenant_id: String,
    pub client_id: String,
    #[serde(default)]
    pub scope: Option<String>,
    /// Optional loopback-only authority base URL override for local mock tests.
    #[serde(default)]
    pub authority_url_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AzureDeviceLoginChallengeResponse {
    /// Opaque random UUID handle referencing the backend-held `device_code`.
    pub device_code_handle: Uuid,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
    pub message: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollAzureDeviceLoginRequest {
    #[serde(alias = "flowId")]
    pub device_code_handle: Uuid,
    pub tenant_id: String,
    pub client_id: String,
    #[serde(default)]
    pub profile_id: Option<Uuid>,
    #[serde(default)]
    pub scope: Option<String>,
    /// Optional loopback-only authority base URL override for local mock tests.
    #[serde(default)]
    pub authority_url_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PollAzureDeviceLoginResponse {
    pub status: String,
    pub suggested_interval_secs: Option<u64>,
    pub expires_in: Option<u64>,
    pub scope: Option<String>,
    pub saved_to_keychain: bool,
    /// Opaque handle referencing the cached access token inside backend `AppState`.
    /// NEVER a raw OAuth2 access or refresh token.
    pub session_token_id: Option<Uuid>,
    pub message: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverCloudResourcesRequest {
    pub provider: CloudProvider,
    #[serde(default)]
    pub aws_profile: Option<String>,
    #[serde(default)]
    pub aws_region: Option<String>,
    #[serde(default)]
    pub aws_role_arn: Option<String>,
    #[serde(default)]
    pub aws_access_key_id: Option<String>,
    #[serde(default)]
    pub aws_secret_access_key: Option<String>,
    #[serde(default)]
    pub aws_session_token: Option<String>,
    #[serde(default)]
    pub gcp_project_id: Option<String>,
    #[serde(default)]
    pub gcp_service_account_json: Option<String>,
    #[serde(default)]
    pub azure_tenant_id: Option<String>,
    #[serde(default)]
    pub azure_client_id: Option<String>,
    #[serde(default)]
    pub azure_subscription_id: Option<String>,
    #[serde(default)]
    pub azure_client_secret: Option<String>,
    #[serde(default)]
    pub azure_session_token_id: Option<String>,
    #[serde(default)]
    pub azure_auth_mode: Option<String>,
    #[serde(default)]
    pub profile_id: Option<Uuid>,
    /// Optional loopback-only endpoint overrides for local mock tests.
    #[serde(default)]
    pub aws_endpoints: Option<AwsExplorerEndpoints>,
    #[serde(default)]
    pub gcp_endpoints: Option<GcpExplorerEndpoints>,
    #[serde(default)]
    pub azure_endpoints: Option<AzureExplorerEndpoints>,
    #[serde(default)]
    pub gcp_token_uri_override: Option<String>,
    #[serde(default)]
    pub azure_authority_url_override: Option<String>,
}

impl fmt::Debug for DiscoverCloudResourcesRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DiscoverCloudResourcesRequest")
            .field("provider", &self.provider)
            .field("aws_profile", &self.aws_profile)
            .field("aws_region", &self.aws_region)
            .field("aws_role_arn", &self.aws_role_arn)
            .field("aws_access_key_id", &redacted_opt(&self.aws_access_key_id))
            .field(
                "aws_secret_access_key",
                &redacted_opt(&self.aws_secret_access_key),
            )
            .field("aws_session_token", &redacted_opt(&self.aws_session_token))
            .field("gcp_project_id", &self.gcp_project_id)
            .field(
                "gcp_service_account_json",
                &redacted_opt(&self.gcp_service_account_json),
            )
            .field("azure_tenant_id", &self.azure_tenant_id)
            .field("azure_client_id", &self.azure_client_id)
            .field("azure_subscription_id", &self.azure_subscription_id)
            .field(
                "azure_client_secret",
                &redacted_opt(&self.azure_client_secret),
            )
            .field("azure_session_token_id", &self.azure_session_token_id)
            .field("azure_auth_mode", &self.azure_auth_mode)
            .field("profile_id", &self.profile_id)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Testable `_impl` Service Functions
// ---------------------------------------------------------------------------

/// Discover locally configured AWS profiles from `~/.aws/config` and `~/.aws/credentials`.
pub async fn list_aws_profiles_impl() -> CairnResult<Vec<AwsProfileSummary>> {
    tokio::task::spawn_blocking(core_list_aws_profiles)
        .await
        .map_err(|e| CairnError::internal(format!("AWS profile discovery worker failed: {e}")))?
        .map_err(redact_cairn_error)
}

/// Detect local Google Cloud Application Default Credentials (non-secret metadata only).
pub async fn detect_gcp_adc_impl() -> CairnResult<GcpAdcDetection> {
    tokio::task::spawn_blocking(core_detect_gcp_adc)
        .await
        .map_err(|e| CairnError::internal(format!("GCP ADC detection worker failed: {e}")))
}

/// Initiate an interactive Microsoft Entra ID OAuth 2.0 Device Code flow.
///
/// Stores the raw `device_code` strictly in `AppState::azure_device_flows` keyed by an opaque
/// random UUID handle and returns only public challenge fields (`user_code`, `verification_uri`,
/// `flow_id` / `device_code_handle`, `expires_in`, `interval`, `message`).
pub async fn start_azure_device_login_impl(
    state: &AppState,
    request: StartAzureDeviceLoginRequest,
) -> CairnResult<AzureDeviceLoginChallengeResponse> {
    let effective_policy = resolve_effective_security_policy_async(state).await?;
    let override_url = validate_loopback_override(
        "Azure authority URL",
        request.authority_url_override.as_deref(),
    )?;
    let target_authority = override_url.unwrap_or(DEFAULT_AZURE_AUTHORITY_URL);
    enforce_air_gap_policy(effective_policy.air_gapped, target_authority)
        .map_err(redact_cairn_error)?;

    let scope = request
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(AzureScope::Management.as_str())
        .to_string();

    let tenant_id = request.tenant_id.trim().to_string();
    let client_id = request.client_id.trim().to_string();
    let cancel = CancellationToken::new();

    let challenge = start_azure_device_code_flow(
        &tenant_id,
        &client_id,
        &scope,
        override_url,
        effective_policy.air_gapped,
        &cancel,
    )
    .await
    .map_err(redact_cairn_error)?;

    let flow_id = Uuid::new_v4();
    let expires_at_epoch_secs = now_epoch_secs().saturating_add(challenge.expires_in.max(60));
    state
        .insert_azure_device_flow(
            flow_id,
            PendingAzureDeviceFlow {
                device_code: challenge.device_code,
                tenant_id,
                client_id,
                scope,
                authority_url_override: override_url.map(str::to_string),
                expires_at_epoch_secs,
            },
        )
        .await;

    Ok(AzureDeviceLoginChallengeResponse {
        device_code_handle: flow_id,
        user_code: challenge.user_code,
        verification_uri: challenge.verification_uri,
        expires_in: challenge.expires_in,
        interval: challenge.interval,
        message: Redactor::redact(&challenge.message),
    })
}

/// Poll an in-flight Microsoft Entra ID Device Code flow by its opaque `device_code_handle`.
///
/// On `Issued`, caches the access token inside backend `AppState::cloud_tokens` keyed by a new
/// opaque `session_token_id` UUID (and persists `refresh_token` in OS Keychain when `profile_id`
/// is supplied). NEVER returns raw access or refresh tokens over IPC.
pub async fn poll_azure_device_login_impl(
    state: &AppState,
    request: PollAzureDeviceLoginRequest,
) -> CairnResult<PollAzureDeviceLoginResponse> {
    let effective_policy = resolve_effective_security_policy_async(state).await?;
    let req_override = validate_loopback_override(
        "Azure authority URL",
        request.authority_url_override.as_deref(),
    )?;

    // Enforce Air-Gap upfront before touching backend flow state when targeting default authority.
    let preflight_url = req_override.unwrap_or(DEFAULT_AZURE_AUTHORITY_URL);
    enforce_air_gap_policy(effective_policy.air_gapped, preflight_url)
        .map_err(redact_cairn_error)?;

    let flow = state
        .get_azure_device_flow(request.device_code_handle)
        .await
        .ok_or_else(|| {
            CairnError::not_found(
                "Microsoft Entra ID device login session not found or has expired; start a new sign-in",
            )
        })?;

    if flow.tenant_id != request.tenant_id.trim() || flow.client_id != request.client_id.trim() {
        return Err(CairnError::policy_denied(
            "Microsoft Entra ID device login handle does not match the requested tenant or client ID",
        ));
    }

    let effective_override = req_override.or(flow.authority_url_override.as_deref());
    let effective_authority = effective_override.unwrap_or(DEFAULT_AZURE_AUTHORITY_URL);
    enforce_air_gap_policy(effective_policy.air_gapped, effective_authority)
        .map_err(redact_cairn_error)?;

    let cancel = CancellationToken::new();
    let outcome = poll_azure_device_code_token(
        &flow.tenant_id,
        &flow.client_id,
        &flow.device_code,
        effective_override,
        effective_policy.air_gapped,
        &cancel,
    )
    .await
    .map_err(redact_cairn_error)?;

    match outcome {
        AzureDeviceCodePollOutcome::Pending => Ok(PollAzureDeviceLoginResponse {
            status: "pending".to_string(),
            suggested_interval_secs: None,
            expires_in: None,
            scope: Some(flow.scope),
            saved_to_keychain: false,
            session_token_id: None,
            message: Some("Waiting for sign-in confirmation in browser".to_string()),
        }),
        AzureDeviceCodePollOutcome::SlowDown {
            suggested_interval_secs,
        } => Ok(PollAzureDeviceLoginResponse {
            status: "slow_down".to_string(),
            suggested_interval_secs,
            expires_in: None,
            scope: Some(flow.scope),
            saved_to_keychain: false,
            session_token_id: None,
            message: Some(
                "Polling too quickly; please wait a few seconds before retrying".to_string(),
            ),
        }),
        AzureDeviceCodePollOutcome::Issued(tok) => {
            state
                .remove_azure_device_flow(request.device_code_handle)
                .await;

            let session_token_id = Uuid::new_v4();
            let effective_scope = tok
                .scope
                .clone()
                .or(request.scope.clone())
                .unwrap_or_else(|| flow.scope.clone());

            state.store_azure_session_token(
                session_token_id,
                tok.access_token.clone(),
                tok.expires_in,
            );
            let cache_key = format!(
                "azure_entra:{}:{}:{}",
                flow.tenant_id, flow.client_id, effective_scope
            );
            state
                .cloud_tokens
                .insert_with_ttl(cache_key, tok.access_token, tok.expires_in);

            let mut saved_to_keychain = false;
            if let (Some(pid), Some(refresh_token)) = (request.profile_id, tok.refresh_token) {
                state
                    .credentials
                    .store_secret(pid, CredentialKind::AzureRefreshToken, refresh_token)
                    .await
                    .map_err(redact_cairn_error)?;
                saved_to_keychain = true;
            }

            Ok(PollAzureDeviceLoginResponse {
                status: "issued".to_string(),
                suggested_interval_secs: None,
                expires_in: Some(tok.expires_in),
                scope: Some(effective_scope),
                saved_to_keychain,
                session_token_id: Some(session_token_id),
                message: Some("Signed in with Microsoft Entra ID".to_string()),
            })
        }
    }
}

/// Discover managed database resources across AWS, GCP, or Microsoft Azure.
///
/// Strictly enforces Air-Gap policy, validates loopback-only overrides, resolves credentials
/// exclusively from local CLI/ADC/OS Keychain/opaque backend session handles/ephemeral inline
/// request fields, and scrubs all errors and warnings via `Redactor`.
pub async fn discover_cloud_resources_impl(
    state: &AppState,
    request: DiscoverCloudResourcesRequest,
) -> CairnResult<CloudDiscoveryReport> {
    let effective_policy = resolve_effective_security_policy_async(state).await?;
    let air_gapped = effective_policy.air_gapped;
    let cancel = CancellationToken::new();

    let mut report = match request.provider {
        CloudProvider::Aws => {
            validate_aws_explorer_overrides(request.aws_endpoints.as_ref())?;
            let region = request
                .aws_region
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("us-east-1")
                .to_string();

            if air_gapped && request.aws_endpoints.is_none() {
                return Err(CairnError::policy_denied(
                    "Air-Gapped offline mode blocks outbound AWS Cloud Explorer discovery",
                ));
            }

            let profile_id = request.profile_id.unwrap_or_else(Uuid::new_v4);
            let fallback = if request.profile_id.is_some() && request.aws_endpoints.is_none() {
                Some(Arc::clone(&state.credentials))
            } else {
                None
            };
            let cred_provider = InlineOverlayCredentialProvider::new(fallback)
                .with_secret_opt(CredentialKind::AwsAccessKeyId, request.aws_access_key_id)
                .with_secret_opt(
                    CredentialKind::AwsSecretAccessKey,
                    request.aws_secret_access_key,
                )
                .with_secret_opt(CredentialKind::AwsSessionToken, request.aws_session_token);

            let cfg = ConnectionConfig {
                profile_id,
                name: "aws-explorer".to_string(),
                engine: EngineId::Athena,
                environment: EnvironmentTag::Development,
                read_only: true,
                host: None,
                port: Some(443),
                database: None,
                username: None,
                file_path: None,
                tls_enabled: true,
                ssh_enabled: false,
                extra_options_json: None,
                cloud_auth: Some(CloudAuthConfig {
                    provider: Some(CloudProvider::Aws),
                    auth_mode: CloudAuthMode::AwsProfile,
                    aws_profile: request.aws_profile,
                    aws_region: Some(region.clone()),
                    aws_role_arn: request.aws_role_arn,
                    ..CloudAuthConfig::default()
                }),
            };
            let runtime = CloudIamRuntimeOptions {
                air_gapped,
                token_cache: Some(Arc::clone(&state.cloud_tokens)),
                ..CloudIamRuntimeOptions::default()
            };

            let aws_creds = resolve_aws_credentials(&cfg, &cred_provider, &runtime, &cancel)
                .await
                .map_err(redact_cairn_error)?;

            discover_aws_resources(
                &aws_creds,
                &region,
                request.aws_endpoints.as_ref(),
                air_gapped,
                &cancel,
            )
            .await
            .map_err(redact_cairn_error)?
        }
        CloudProvider::Gcp => {
            validate_gcp_explorer_overrides(request.gcp_endpoints.as_ref())?;
            let token_uri_override = validate_loopback_override(
                "GCP OAuth2 token URI",
                request.gcp_token_uri_override.as_deref(),
            )?;

            if air_gapped && request.gcp_endpoints.is_none() {
                return Err(CairnError::policy_denied(
                    "Air-Gapped offline mode blocks outbound GCP Cloud Explorer discovery",
                ));
            }
            enforce_air_gap_policy(
                air_gapped,
                token_uri_override.unwrap_or(DEFAULT_GCP_TOKEN_URI),
            )
            .map_err(redact_cairn_error)?;

            let adc_creds = if let Some(raw_sa) = request
                .gcp_service_account_json
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parse_gcp_adc_json(raw_sa).map_err(redact_cairn_error)?
            } else if let Some(pid) = request
                .profile_id
                .filter(|_| request.gcp_endpoints.is_none() && token_uri_override.is_none())
            {
                if let Some(sa_secret) = state
                    .credentials
                    .resolve_secret(pid, CredentialKind::GcpServiceAccountJson)
                    .await
                    .map_err(redact_cairn_error)?
                    .filter(|s| !s.expose().trim().is_empty())
                {
                    parse_gcp_adc_json(sa_secret.expose()).map_err(redact_cairn_error)?
                } else {
                    tokio::task::spawn_blocking(|| load_gcp_adc(None))
                        .await
                        .map_err(|e| CairnError::internal(format!("GCP ADC worker failed: {e}")))?
                        .map_err(redact_cairn_error)?
                }
            } else {
                tokio::task::spawn_blocking(|| load_gcp_adc(None))
                    .await
                    .map_err(|e| CairnError::internal(format!("GCP ADC worker failed: {e}")))?
                    .map_err(redact_cairn_error)?
            };

            let project_id = request
                .gcp_project_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| match &adc_creds {
                    GcpAdcCredentials::ServiceAccount { project_id, .. } => project_id.clone(),
                    GcpAdcCredentials::AuthorizedUser {
                        quota_project_id, ..
                    } => quota_project_id.clone(),
                })
                .ok_or_else(|| {
                    CairnError::invalid_input(
                        "GCP Cloud Explorer requires a GCP project ID (specify projectId or configure quota_project_id in ADC)",
                    )
                })?;

            let cache_identity = match &adc_creds {
                GcpAdcCredentials::ServiceAccount { client_email, .. } => {
                    format!("gcp_explorer:sa:{client_email}:{project_id}")
                }
                GcpAdcCredentials::AuthorizedUser { client_id, .. } => {
                    format!("gcp_explorer:user:{client_id}:{project_id}")
                }
            };
            let access_token = if token_uri_override.is_none() {
                if let Some(cached) = state.cloud_tokens.get_valid(&cache_identity) {
                    cached
                } else {
                    let exchanged = exchange_gcp_oauth_token(
                        &adc_creds,
                        &[GCP_CLOUD_PLATFORM_SCOPE],
                        None,
                        air_gapped,
                        &cancel,
                    )
                    .await
                    .map_err(redact_cairn_error)?;
                    state.cloud_tokens.insert(
                        cache_identity,
                        exchanged.token.clone(),
                        exchanged.expires_at_epoch_secs,
                    );
                    exchanged.token
                }
            } else {
                exchange_gcp_oauth_token(
                    &adc_creds,
                    &[GCP_CLOUD_PLATFORM_SCOPE],
                    token_uri_override,
                    air_gapped,
                    &cancel,
                )
                .await
                .map_err(redact_cairn_error)?
                .token
            };

            discover_gcp_resources(
                &access_token,
                &project_id,
                request.gcp_endpoints.as_ref(),
                air_gapped,
                &cancel,
            )
            .await
            .map_err(redact_cairn_error)?
        }
        CloudProvider::Azure => {
            validate_azure_explorer_overrides(request.azure_endpoints.as_ref())?;
            let authority_override = validate_loopback_override(
                "Azure authority URL",
                request.azure_authority_url_override.as_deref(),
            )?;

            if air_gapped && request.azure_endpoints.is_none() {
                return Err(CairnError::policy_denied(
                    "Air-Gapped offline mode blocks outbound Azure Cloud Explorer discovery",
                ));
            }

            let subscription_id = request
                .azure_subscription_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CairnError::invalid_input(
                        "Azure Cloud Explorer requires a non-empty `azureSubscriptionId`",
                    )
                })?
                .to_string();

            let auth_mode_str = request
                .azure_auth_mode
                .as_deref()
                .map(str::trim)
                .unwrap_or("device_code");

            let access_token = if let Some(handle) = request
                .azure_session_token_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                state.resolve_azure_session_token(handle).ok_or_else(|| {
                    CairnError::auth_failed(
                        "Microsoft Entra ID session token has expired or is invalid; sign in again",
                    )
                })?
            } else if auth_mode_str.eq_ignore_ascii_case("azure_cli") {
                enforce_air_gap_policy(
                    air_gapped,
                    request
                        .azure_endpoints
                        .as_ref()
                        .and_then(|e| e.arm_endpoint.as_deref())
                        .unwrap_or("https://management.azure.com"),
                )
                .map_err(redact_cairn_error)?;
                let cfg = ConnectionConfig {
                    profile_id: request.profile_id.unwrap_or_else(Uuid::nil),
                    name: "azure-explorer-cli".to_string(),
                    engine: EngineId::SqlServer,
                    environment: EnvironmentTag::Development,
                    read_only: true,
                    host: Some("management.azure.com".to_string()),
                    port: Some(443),
                    database: None,
                    username: None,
                    file_path: None,
                    tls_enabled: true,
                    ssh_enabled: false,
                    extra_options_json: None,
                    cloud_auth: Some(CloudAuthConfig {
                        provider: Some(CloudProvider::Azure),
                        auth_mode: CloudAuthMode::AzureCli,
                        azure_scope: Some(AzureScope::Management.as_str().to_string()),
                        ..CloudAuthConfig::default()
                    }),
                };
                let runtime = CloudIamRuntimeOptions {
                    air_gapped,
                    token_cache: Some(Arc::clone(&state.cloud_tokens)),
                    ..CloudIamRuntimeOptions::default()
                };
                let resolved = resolve_sql_cloud_iam_secret(
                    &cfg,
                    state.credentials.as_ref(),
                    &runtime,
                    &cancel,
                )
                .await
                .map_err(redact_cairn_error)?
                .ok_or_else(|| {
                    CairnError::auth_failed("Azure CLI did not return an access token")
                })?;
                resolved.secret
            } else {
                let tenant_id = request
                    .azure_tenant_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input(
                            "Azure Cloud Explorer requires `azureTenantId` for Microsoft Entra ID authentication",
                        )
                    })?;
                let client_id = request
                    .azure_client_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input(
                            "Azure Cloud Explorer requires `azureClientId` for Microsoft Entra ID authentication",
                        )
                    })?;

                let inline_secret = request
                    .azure_client_secret
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(SecretString::new);

                let allow_keychain = request.profile_id.is_some()
                    && request.azure_endpoints.is_none()
                    && authority_override.is_none();

                let client_secret = if let Some(s) = inline_secret {
                    Some(s)
                } else if let Some(pid) = request.profile_id.filter(|_| allow_keychain) {
                    state
                        .credentials
                        .resolve_secret(pid, CredentialKind::AzureClientSecret)
                        .await
                        .map_err(redact_cairn_error)?
                        .filter(|s| !s.expose().trim().is_empty())
                } else {
                    None
                };

                if auth_mode_str.eq_ignore_ascii_case("client_secret") || client_secret.is_some() {
                    let secret = client_secret.ok_or_else(|| {
                        CairnError::auth_failed(
                            "Azure Service Principal discovery requires `azureClientSecret` (provide inline or save in OS Keychain)",
                        )
                    })?;
                    let cache_key = format!(
                        "azure_explorer:cc:{tenant_id}:{client_id}:{}",
                        AzureScope::Management.as_str()
                    );
                    if authority_override.is_none() {
                        if let Some(cached) = state.cloud_tokens.get_valid(&cache_key) {
                            cached
                        } else {
                            let resp = request_azure_client_credentials_token(
                                tenant_id,
                                client_id,
                                &secret,
                                AzureScope::Management.as_str(),
                                None,
                                air_gapped,
                                &cancel,
                            )
                            .await
                            .map_err(redact_cairn_error)?;
                            state.cloud_tokens.insert_with_ttl(
                                cache_key,
                                resp.access_token.clone(),
                                resp.expires_in,
                            );
                            resp.access_token
                        }
                    } else {
                        request_azure_client_credentials_token(
                            tenant_id,
                            client_id,
                            &secret,
                            AzureScope::Management.as_str(),
                            authority_override,
                            air_gapped,
                            &cancel,
                        )
                        .await
                        .map_err(redact_cairn_error)?
                        .access_token
                    }
                } else if let Some(pid) = request.profile_id.filter(|_| allow_keychain) {
                    let cache_key = format!(
                        "azure_explorer:refresh:{pid}:{tenant_id}:{client_id}:{}",
                        AzureScope::Management.as_str()
                    );
                    if let Some(cached) = state.cloud_tokens.get_valid(&cache_key) {
                        cached
                    } else {
                        let refresh_token = state
                            .credentials
                            .resolve_secret(pid, CredentialKind::AzureRefreshToken)
                            .await
                            .map_err(redact_cairn_error)?
                            .filter(|s| !s.expose().trim().is_empty())
                            .ok_or_else(|| {
                                CairnError::auth_failed(
                                    "Sign in with Microsoft Entra ID Device Code or provide a Service Principal secret before discovering Azure resources",
                                )
                            })?;
                        let resp = refresh_azure_token(
                            tenant_id,
                            client_id,
                            &refresh_token,
                            AzureScope::Management.as_str(),
                            authority_override,
                            air_gapped,
                            &cancel,
                        )
                        .await
                        .map_err(redact_cairn_error)?;
                        if let Some(rotated) =
                            resp.refresh_token.filter(|s| !s.expose().trim().is_empty())
                        {
                            let _ = state
                                .credentials
                                .store_secret(pid, CredentialKind::AzureRefreshToken, rotated)
                                .await;
                        }
                        state.cloud_tokens.insert_with_ttl(
                            cache_key,
                            resp.access_token.clone(),
                            resp.expires_in,
                        );
                        resp.access_token
                    }
                } else {
                    return Err(CairnError::auth_failed(
                        "Sign in with Microsoft Entra ID Device Code, Azure CLI, or provide a Service Principal secret before discovering Azure resources",
                    ));
                }
            };

            discover_azure_resources(
                &access_token,
                &subscription_id,
                request.azure_endpoints.as_ref(),
                air_gapped,
                &cancel,
            )
            .await
            .map_err(redact_cairn_error)?
        }
    };

    for warning in &mut report.warnings {
        *warning = Redactor::redact(warning);
    }

    Ok(report)
}

// ---------------------------------------------------------------------------
// Tauri v2 Command Entrypoints
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn list_aws_profiles() -> Result<Vec<AwsProfileSummary>, IpcError> {
    list_aws_profiles_impl().await.map_err(Into::into)
}

#[tauri::command]
pub async fn detect_gcp_adc() -> Result<GcpAdcDetection, IpcError> {
    detect_gcp_adc_impl().await.map_err(Into::into)
}

#[tauri::command]
pub async fn start_azure_device_login(
    state: State<'_, AppState>,
    request: StartAzureDeviceLoginRequest,
) -> Result<AzureDeviceLoginChallengeResponse, IpcError> {
    start_azure_device_login_impl(&state, request)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn poll_azure_device_login(
    state: State<'_, AppState>,
    request: PollAzureDeviceLoginRequest,
) -> Result<PollAzureDeviceLoginResponse, IpcError> {
    poll_azure_device_login_impl(&state, request)
        .await
        .map_err(Into::into)
}

#[tauri::command]
pub async fn discover_cloud_resources(
    state: State<'_, AppState>,
    request: DiscoverCloudResourcesRequest,
) -> Result<CloudDiscoveryReport, IpcError> {
    discover_cloud_resources_impl(&state, request)
        .await
        .map_err(Into::into)
}
