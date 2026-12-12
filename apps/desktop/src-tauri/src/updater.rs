//! Air-Gapped offline policy, read-only enterprise policy file override (fail-closed),
//! and signed updater gating (`tauri-plugin-updater >= 2.14.1` with `require_signed_version`).

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use cairn_core::{CairnError, CairnResult};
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
    #[serde(default)]
    pub forbid_invalid_tls_certs: bool,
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
            forbid_invalid_tls_certs: false,
            require_signed_version: true,
        }
    }
}

impl EnterprisePolicy {
    /// Locked-down fail-closed posture applied whenever an enterprise policy file exists
    /// on disk but cannot be safely read, is a symlink/reparse point, or fails JSON parsing.
    pub fn fail_closed() -> Self {
        Self {
            force_air_gapped: true,
            disable_updater: true,
            enforce_read_only_production: true,
            forbid_invalid_tls_certs: true,
            require_signed_version: true,
        }
    }

    /// Combine two enterprise policies using the strictest (most restrictive) value per field.
    pub fn merge_strictest(&self, other: &Self) -> Self {
        Self {
            force_air_gapped: self.force_air_gapped || other.force_air_gapped,
            disable_updater: self.disable_updater || other.disable_updater,
            enforce_read_only_production: self.enforce_read_only_production
                || other.enforce_read_only_production,
            forbid_invalid_tls_certs: self.forbid_invalid_tls_certs
                || other.forbid_invalid_tls_certs,
            require_signed_version: self.require_signed_version || other.require_signed_version,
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
    #[serde(default)]
    pub forbid_invalid_tls_certs: bool,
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
            forbid_invalid_tls_certs: ent.forbid_invalid_tls_certs,
            managed_by_enterprise_policy: managed,
            telemetry_enabled: false,
        }
    }
}

/// Structured status returned by `check_for_updates` after dynamic Air-Gapped / policy evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckStatus {
    pub allowed: bool,
    pub update_available: bool,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub reason: String,
    pub air_gapped: bool,
    pub managed_by_enterprise_policy: bool,
    pub require_signed_version: bool,
}

/// Validate a Windows drive designator (`C:`, `D:`, etc. — strictly `^[A-Za-z]:$`).
fn is_valid_windows_drive(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Build the ordered list of Windows enterprise policy candidate paths.
///
/// Security invariant (C2):
/// - Always probes fixed canonical `C:\ProgramData\cairn\policy.json` first so an unprivileged
///   user overriding `ProgramData` in their process environment can NEVER bypass IT-deployed policy.
/// - Also probes validated `%SystemDrive%\ProgramData\cairn\policy.json` (when distinct) and
///   any non-empty `%ProgramData%\cairn\policy.json`, merging the strictest policy across all hits.
pub fn windows_enterprise_policy_paths_from(
    system_drive: Option<&str>,
    program_data: Option<&str>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut push_unique = |candidate: PathBuf| {
        let lower = candidate.to_string_lossy().to_ascii_lowercase();
        if !paths
            .iter()
            .any(|p: &PathBuf| p.to_string_lossy().to_ascii_lowercase() == lower)
        {
            paths.push(candidate);
        }
    };

    push_unique(PathBuf::from(r"C:\ProgramData\cairn\policy.json"));

    if let Some(drive) = system_drive
        .map(str::trim)
        .filter(|d| is_valid_windows_drive(d))
    {
        push_unique(PathBuf::from(format!(
            r"{drive}\ProgramData\cairn\policy.json"
        )));
    }

    if let Some(pd) = program_data
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('\0'))
    {
        push_unique(PathBuf::from(pd).join("cairn").join("policy.json"));
    }

    paths
}

/// Canonical OS-managed system paths for IT/MDM enterprise policy files.
pub fn system_enterprise_policy_paths() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![
            PathBuf::from("/Library/Application Support/cairn/policy.json"),
            PathBuf::from("/Library/Application Support/dev.cairn.desktop/policy.json"),
        ]
    }
    #[cfg(target_os = "windows")]
    {
        let system_drive = std::env::var("SystemDrive").ok();
        let program_data = std::env::var("ProgramData").ok();
        windows_enterprise_policy_paths_from(system_drive.as_deref(), program_data.as_deref())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        vec![PathBuf::from("/etc/cairn/policy.json")]
    }
}

/// Standard OS path for an optional IT-managed read-only enterprise policy file.
///
/// Security invariant:
/// - OS-managed system paths are ALWAYS checked first so a non-admin user can NEVER
///   bypass an IT-deployed policy by setting `CAIRN_POLICY_FILE`.
/// - `CAIRN_POLICY_FILE` is only honored in debug/test builds when no system policy exists.
pub fn default_enterprise_policy_path() -> PathBuf {
    let system_paths = system_enterprise_policy_paths();
    for candidate in &system_paths {
        if fs::symlink_metadata(candidate).is_ok() {
            return candidate.clone();
        }
    }

    #[cfg(any(debug_assertions, test))]
    {
        if let Ok(explicit) = std::env::var("CAIRN_POLICY_FILE") {
            if !explicit.trim().is_empty() {
                return PathBuf::from(explicit);
            }
        }
    }

    system_paths
        .into_iter()
        .next()
        .unwrap_or_else(|| PathBuf::from("/etc/cairn/policy.json"))
}

pub(crate) fn is_symlink_or_reparse_point(meta: &fs::Metadata) -> bool {
    cairn_core::is_symlink_or_reparse_point(meta)
}

/// Load an optional enterprise policy JSON file from disk.
/// Returns `Ok(None)` strictly when the path does not exist (`NotFound`).
/// Rejects symlinks, Windows NTFS reparse points/junctions, non-regular files, and
/// unreadable/malformed JSON so callers fail closed on any tamper attempt.
pub fn load_enterprise_policy(path: &Path) -> CairnResult<Option<EnterprisePolicy>> {
    if let Some(parent) = path.parent() {
        let is_cairn_dir = parent
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("cairn") || name.eq_ignore_ascii_case("dev.cairn.desktop")
            });
        if is_cairn_dir {
            match fs::symlink_metadata(parent) {
                Ok(parent_meta) if is_symlink_or_reparse_point(&parent_meta) => {
                    return Err(CairnError::policy_denied(
                        "enterprise policy directory must not be a symlink or reparse point",
                    ));
                }
                Ok(_) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(CairnError::io(err)),
            }
        }
    }

    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(CairnError::io(err)),
    };

    if is_symlink_or_reparse_point(&meta) {
        return Err(CairnError::policy_denied(
            "enterprise policy file must not be a symlink or reparse point",
        ));
    }
    if !meta.file_type().is_file() {
        return Err(CairnError::policy_denied(
            "enterprise policy path must be a regular file",
        ));
    }

    let raw = fs::read_to_string(path)?;
    let parsed: EnterprisePolicy = serde_json::from_str(&raw)?;
    Ok(Some(parsed))
}

/// Load enterprise policy fail-closed from a single path:
/// - Absent path -> `None` (unmanaged)
/// - Valid policy -> `Some(policy)`
/// - Existing/tampered path that fails validation, read, or JSON parse -> `Some(EnterprisePolicy::fail_closed())`
pub fn load_enterprise_policy_fail_closed(path: &Path) -> Option<EnterprisePolicy> {
    match load_enterprise_policy(path) {
        Ok(opt) => opt,
        Err(_) => Some(EnterprisePolicy::fail_closed()),
    }
}

/// Probe and merge the strictest fail-closed enterprise policy across multiple candidate paths.
pub fn load_merged_enterprise_policy_fail_closed(paths: &[PathBuf]) -> Option<EnterprisePolicy> {
    let mut merged: Option<EnterprisePolicy> = None;
    for path in paths {
        if let Some(policy) = load_enterprise_policy_fail_closed(path) {
            merged = Some(match merged {
                Some(existing) => existing.merge_strictest(&policy),
                None => policy,
            });
        }
    }
    merged
}

/// Resolve the active enterprise policy fail-closed, probing all canonical OS paths (and merging
/// the strictest settings when multiple paths exist). An explicit `override_path` is respected
/// solely for deterministic test isolation.
pub fn load_effective_enterprise_policy_fail_closed(
    override_path: Option<&Path>,
) -> Option<EnterprisePolicy> {
    if let Some(explicit) = override_path {
        return load_enterprise_policy_fail_closed(explicit);
    }

    let system_paths = system_enterprise_policy_paths();
    if let Some(merged) = load_merged_enterprise_policy_fail_closed(&system_paths) {
        return Some(merged);
    }

    #[cfg(any(debug_assertions, test))]
    {
        if let Ok(explicit) = std::env::var("CAIRN_POLICY_FILE") {
            let trimmed = explicit.trim();
            if !trimmed.is_empty() {
                return load_enterprise_policy_fail_closed(Path::new(trimmed));
            }
        }
    }

    None
}

/// Validate that `plugins.updater.pubkey` is a syntactically valid, non-zero,
/// non-placeholder minisign Ed25519 public key.
///
/// Placeholder markers are checked strictly against the decoded `untrusted comment:` header
/// line (never raw base64 key material) to avoid false-positive rejection of valid random keys.
pub fn is_valid_updater_pubkey(pubkey: Option<&str>) -> bool {
    let Some(trimmed) = pubkey.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };

    let Ok(decoded_bytes) = STANDARD.decode(trimmed) else {
        return false;
    };
    let Ok(decoded_str) = String::from_utf8(decoded_bytes) else {
        return false;
    };

    let lines: Vec<&str> = decoded_str
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() < 2 {
        return false;
    }

    let comment_line = lines[0];
    if !comment_line.starts_with("untrusted comment:") {
        return false;
    }

    let comment_lower = comment_line.to_ascii_lowercase();
    if PLACEHOLDER_MARKERS
        .iter()
        .any(|marker| comment_lower.contains(marker))
    {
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

/// Evaluate dynamic pre-flight policy before any outbound update request is allowed.
/// Returns `Err(UpdateCheckStatus)` with `allowed = false` whenever Air-Gapped mode,
/// enterprise policy, or missing/placeholder signing key blocks updates.
pub fn evaluate_update_check_preflight(
    effective: &EffectiveSecurityPolicy,
    pubkey: Option<&str>,
    current_version: &str,
) -> Result<(), UpdateCheckStatus> {
    if effective.air_gapped {
        return Err(UpdateCheckStatus {
            allowed: false,
            update_available: false,
            current_version: current_version.to_string(),
            latest_version: None,
            reason: "Updates blocked: Air-Gapped offline mode is active".to_string(),
            air_gapped: true,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
        });
    }

    if !effective.updater_enabled {
        return Err(UpdateCheckStatus {
            allowed: false,
            update_available: false,
            current_version: current_version.to_string(),
            latest_version: None,
            reason: "Updates disabled by enterprise security policy".to_string(),
            air_gapped: false,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
        });
    }

    if !is_valid_updater_pubkey(pubkey) {
        return Err(UpdateCheckStatus {
            allowed: false,
            update_available: false,
            current_version: current_version.to_string(),
            latest_version: None,
            reason: "Updates unavailable: release signing public key is not configured".to_string(),
            air_gapped: false,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
        });
    }

    Ok(())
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
    fn accepts_valid_minisign_pubkey_even_when_key_bytes_encode_marker_substring() {
        let valid = sample_valid_pubkey();
        assert!(is_valid_updater_pubkey(Some(&valid)));

        // Construct a real 42-byte key whose inner base64 contains "ToDo" (valid random bytes)
        let mut raw_key = [0x42u8; 42];
        raw_key[0..2].copy_from_slice(b"Ed");
        // Bytes [0x4E, 0x80, 0xE8] encode to "ToDo" in standard base64
        raw_key[12..15].copy_from_slice(&[0x4E, 0x80, 0xE8]);
        let key_b64 = STANDARD.encode(raw_key);
        assert!(key_b64.to_ascii_lowercase().contains("todo"));
        let full = format!("untrusted comment: cairn production release key\n{key_b64}");
        let encoded = STANDARD.encode(full.as_bytes());
        assert!(is_valid_updater_pubkey(Some(&encoded)));

        // Conversely, a marker inside the decoded comment line is still rejected
        let dummy_comment = format!("untrusted comment: dummy key\n{key_b64}");
        assert!(!is_valid_updater_pubkey(Some(
            &STANDARD.encode(dummy_comment.as_bytes())
        )));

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
