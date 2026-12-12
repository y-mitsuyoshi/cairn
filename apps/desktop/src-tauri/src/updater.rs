//! Air-Gapped offline policy, read-only enterprise policy file override,
//! and signed updater gating (`tauri-plugin-updater >= 2.14.1` with `require_signed_version`).

use std::fs;
use std::path::{Path, PathBuf};

use cairn_core::CairnResult;
use cairn_store::AppSettings;
use serde::{Deserialize, Serialize};

/// Optional read-only enterprise policy file (MDM / IT-managed) that overrides local user settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnterprisePolicy {
    #[serde(default)]
    pub force_air_gapped: bool,
    #[serde(default)]
    pub disable_updater: bool,
    #[serde(default)]
    pub enforce_read_only_production: bool,
    #[serde(default = "default_true")]
    pub require_signed_version: bool,
}

fn default_true() -> bool {
    true
}

impl Default for EnterprisePolicy {
    fn default() -> Self {
        Self {
            force_air_gapped: false,
            disable_updater: false,
            enforce_read_only_production: false,
            require_signed_version: true,
        }
    }
}

/// Resolved runtime security posture combining user settings and optional read-only enterprise policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveSecurityPolicy {
    pub air_gapped: bool,
    pub updater_enabled: bool,
    pub require_signed_version: bool,
    pub enforce_read_only_production: bool,
    pub managed_by_enterprise_policy: bool,
    /// Structurally locked to `false` (Zero Telemetry invariant).
    pub telemetry_enabled: bool,
}

impl EffectiveSecurityPolicy {
    pub fn resolve(user: &AppSettings, enterprise: Option<&EnterprisePolicy>) -> Self {
        let managed = enterprise.is_some();
        let ent = enterprise.cloned().unwrap_or_default();
        let air_gapped = user.air_gapped || ent.force_air_gapped;
        let updater_enabled = !air_gapped && !ent.disable_updater;

        Self {
            air_gapped,
            updater_enabled,
            require_signed_version: true,
            enforce_read_only_production: ent.enforce_read_only_production,
            managed_by_enterprise_policy: managed,
            telemetry_enabled: false,
        }
    }
}

/// Standard OS path for an optional IT-managed read-only enterprise policy file.
pub fn default_enterprise_policy_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("CAIRN_POLICY_FILE") {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit);
        }
    }
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/Library/Application Support/dev.cairn.desktop/policy.json")
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".to_string());
        PathBuf::from(base).join("cairn").join("policy.json")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        PathBuf::from("/etc/cairn/policy.json")
    }
}

/// Load an optional enterprise policy JSON file from disk. Returns `Ok(None)` if absent.
pub fn load_enterprise_policy(path: &Path) -> CairnResult<Option<EnterprisePolicy>> {
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path)?;
    let parsed: EnterprisePolicy = serde_json::from_str(&raw)?;
    Ok(Some(parsed))
}
