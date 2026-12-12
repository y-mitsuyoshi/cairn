//! Air-Gapped offline policy, read-only enterprise policy file override,
//! and signed updater gating (`tauri-plugin-updater >= 2.14.1` with `require_signed_version`).

use std::fs;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use cairn_core::CairnResult;
use cairn_store::AppSettings;
use serde::{Deserialize, Serialize};

const PLACEHOLDER_MARKERS: &[&str] = &["placeholder", "changeme", "replace_me", "todo", "dummy"];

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

/// Validate that `plugins.updater.pubkey` is a syntactically valid, non-zero,
/// non-placeholder minisign Ed25519 public key.
pub fn is_valid_updater_pubkey(pubkey: Option<&str>) -> bool {
    let Some(trimmed) = pubkey.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };

    let lower_raw = trimmed.to_ascii_lowercase();
    if PLACEHOLDER_MARKERS
        .iter()
        .any(|marker| lower_raw.contains(marker))
    {
        return false;
    }

    let Ok(decoded_bytes) = STANDARD.decode(trimmed) else {
        return false;
    };
    let Ok(decoded_str) = String::from_utf8(decoded_bytes) else {
        return false;
    };

    if decoded_str.to_ascii_lowercase().contains("placeholder") {
        return false;
    }

    let lines: Vec<&str> = decoded_str
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() < 2 {
        return false;
    }
    if !lines[0].starts_with("untrusted comment:") {
        return false;
    }
    if !lines[1].starts_with("RW") {
        return false;
    }

    let Ok(key_bytes) = STANDARD.decode(lines[1]) else {
        return false;
    };
    if key_bytes.len() != 42 || &key_bytes[0..2] != b"Ed" {
        return false;
    }

    key_bytes[10..42].iter().any(|&b| b != 0)
}

/// Return `true` only when runtime policy permits updates AND a valid non-placeholder
/// signing public key is configured.
pub fn should_initialize_updater(
    effective: &EffectiveSecurityPolicy,
    pubkey: Option<&str>,
) -> bool {
    effective.updater_enabled && is_valid_updater_pubkey(pubkey)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_valid_pubkey() -> String {
        let mut raw_key = [0u8; 42];
        raw_key[0..2].copy_from_slice(b"Ed");
        raw_key[2..10].copy_from_slice(&[0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]);
        for (idx, byte) in raw_key[10..42].iter_mut().enumerate() {
            *byte = (idx as u8).wrapping_add(1);
        }
        let key_b64 = STANDARD.encode(raw_key);
        let full = format!("untrusted comment: cairn test release key\n{key_b64}");
        STANDARD.encode(full.as_bytes())
    }

    #[test]
    fn rejects_unset_placeholder_and_malformed_pubkeys() {
        assert!(!is_valid_updater_pubkey(None));
        assert!(!is_valid_updater_pubkey(Some("")));
        assert!(!is_valid_updater_pubkey(Some("   \t\n  ")));
        assert!(!is_valid_updater_pubkey(Some("placeholder")));
        assert!(!is_valid_updater_pubkey(Some("CHANGEME")));
        assert!(!is_valid_updater_pubkey(Some("replace_me")));
        assert!(!is_valid_updater_pubkey(Some("TODO")));
        assert!(!is_valid_updater_pubkey(Some("dummy")));

        // Exact base64 placeholder from tauri.conf.json
        let conf_placeholder = "dW50cnVzdGVkIGNvbW1lbnQ6IGNhaXJuIHJlbGVhc2Ugc2lnbmluZyBwdWJsaWMga2V5IHBsYWNlaG9sZGVyClJXVzAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMA==";
        assert!(!is_valid_updater_pubkey(Some(conf_placeholder)));

        // Malformed base64
        assert!(!is_valid_updater_pubkey(Some("not-valid-base64!!!")));

        // Missing untrusted comment line
        let no_comment = STANDARD.encode(
            b"comment: wrong\nRWAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==",
        );
        assert!(!is_valid_updater_pubkey(Some(&no_comment)));

        // All-zero Ed25519 key payload
        let mut zero_key = [0u8; 42];
        zero_key[0..2].copy_from_slice(b"Ed");
        zero_key[2..10].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let zero_full = format!("untrusted comment: zero key\n{}", STANDARD.encode(zero_key));
        assert!(!is_valid_updater_pubkey(Some(&STANDARD.encode(zero_full))));
    }

    #[test]
    fn accepts_valid_minisign_pubkey_and_gates_with_effective_policy() {
        let valid = sample_valid_pubkey();
        assert!(is_valid_updater_pubkey(Some(&valid)));

        let online_policy = EffectiveSecurityPolicy::resolve(
            &AppSettings {
                air_gapped: false,
                ..AppSettings::default()
            },
            None,
        );
        assert!(should_initialize_updater(&online_policy, Some(&valid)));
        assert!(!should_initialize_updater(&online_policy, None));
        assert!(!should_initialize_updater(
            &online_policy,
            Some("placeholder")
        ));

        let air_gapped_policy = EffectiveSecurityPolicy::resolve(
            &AppSettings {
                air_gapped: true,
                ..AppSettings::default()
            },
            None,
        );
        assert!(!should_initialize_updater(&air_gapped_policy, Some(&valid)));
    }
}
