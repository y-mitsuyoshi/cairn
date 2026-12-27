//! Air-Gapped offline policy, read-only enterprise policy file override (fail-closed),
//! and signed updater gating (`tauri-plugin-updater >= 2.14.1` with `require_signed_version`).

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use cairn_core::http_client::{HttpClient, HttpClientConfig, HttpRequest, HttpScheme};
use cairn_core::{CairnError, CairnResult};
use cairn_store::{normalize_update_channel, validate_update_feed_url, AppSettings};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

const PLACEHOLDER_MARKERS: &[&str] = &["placeholder", "changeme", "replace_me", "todo", "dummy"];
/// Maximum permitted enterprise policy file size (64 KiB) to prevent OOM DoS (P2 #15).
pub const MAX_ENTERPRISE_POLICY_BYTES: u64 = 64 * 1024;
/// Default HTTPS release manifest URL for unsigned OSS `manifest_notify` checks.
pub const DEFAULT_RELEASE_DOWNLOADS_MANIFEST_URL: &str =
    "https://github.com/y-mitsuyoshi/cairn/releases/latest/download/downloads.json";
/// Hard cap on downloaded `downloads.json` manifest response size (128 KiB).
pub const MAX_MANIFEST_RESPONSE_BYTES: usize = 128 * 1024;
/// Hard connect/I/O timeout for release manifest checks (8 seconds).
pub const MANIFEST_FETCH_TIMEOUT: Duration = Duration::from_secs(8);
/// Maximum strict-HTTPS redirects followed when fetching `downloads.json` (e.g. GitHub Releases).
const MAX_MANIFEST_REDIRECTS: usize = 3;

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

/// Execution mode reported by `check_for_updates`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateCheckMode {
    SignedInApp,
    ManifestNotify,
    #[default]
    Disabled,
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
    #[serde(default)]
    pub mode: UpdateCheckMode,
    #[serde(default)]
    pub can_auto_install: bool,
    #[serde(default)]
    pub release_notes: Option<String>,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub release_notes_url: Option<String>,
    #[serde(default)]
    pub checksum_sha256: Option<String>,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub feed_url: String,
}

/// Event payload emitted on `"cairn://update-progress"` during signed update download/install.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgressEvent {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: Option<u8>,
    pub stage: String,
}

/// Result returned by `install_available_update` after a signed package is installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInstallResult {
    pub installed: bool,
    pub version: String,
    pub restart_required: bool,
}

/// Platform entry inside `downloads.json` (generated by `scripts/generate-release-manifest.py`
/// or served by the Cloudflare LP Worker `/api/downloads.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadsPlatformEntry {
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub arch: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub recommended: bool,
}

/// Release metadata schema parsed from `downloads.json` for unsigned OSS `manifest_notify` mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadsManifest {
    pub version: String,
    #[serde(default)]
    pub release_date: Option<String>,
    #[serde(default, alias = "notes")]
    pub release_notes: Option<String>,
    #[serde(default)]
    pub release_notes_url: Option<String>,
    #[serde(default)]
    pub platforms: HashMap<String, DownloadsPlatformEntry>,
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

/// Check whether `meta` (obtained via `fs::symlink_metadata`) represents a symlink or
/// Windows NTFS directory junction without falsely rejecting benign Windows reparse points
/// (MSIX WOF/AppExecLink, CompactOS `System32` binaries, or OneDrive cloud placeholders).
///
/// Delegates to `cairn_core::is_symlink_or_reparse_point` so all crates share a single guard.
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
    if meta.len() > MAX_ENTERPRISE_POLICY_BYTES {
        return Err(CairnError::policy_denied(format!(
            "enterprise policy file exceeds maximum allowed size of {} bytes",
            MAX_ENTERPRISE_POLICY_BYTES
        )));
    }

    let file = File::open(path)?;
    let fd_meta = file.metadata()?;
    if is_symlink_or_reparse_point(&fd_meta) || !fd_meta.file_type().is_file() {
        return Err(CairnError::policy_denied(
            "enterprise policy handle is not a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fd_meta.dev() != meta.dev() || fd_meta.ino() != meta.ino() {
            return Err(CairnError::policy_denied(
                "enterprise policy file changed between verification and open (symlink TOCTOU rejected)",
            ));
        }
    }

    let cap = usize::try_from(meta.len().min(MAX_ENTERPRISE_POLICY_BYTES)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    file.take(MAX_ENTERPRISE_POLICY_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_ENTERPRISE_POLICY_BYTES {
        return Err(CairnError::policy_denied(format!(
            "enterprise policy file exceeds maximum allowed size of {} bytes",
            MAX_ENTERPRISE_POLICY_BYTES
        )));
    }
    let raw = String::from_utf8(bytes).map_err(|e| {
        CairnError::policy_denied(format!("enterprise policy file is not valid UTF-8: {e}"))
    })?;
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

/// Evaluate dynamic pre-flight policy before any outbound signed update request is allowed.
/// Returns `Err(Box<UpdateCheckStatus>)` with `allowed = false` whenever Air-Gapped mode,
/// enterprise policy, or missing/placeholder signing key blocks signed updates.
pub fn evaluate_update_check_preflight(
    effective: &EffectiveSecurityPolicy,
    pubkey: Option<&str>,
    current_version: &str,
) -> Result<(), Box<UpdateCheckStatus>> {
    if effective.air_gapped {
        return Err(Box::new(UpdateCheckStatus {
            allowed: false,
            update_available: false,
            current_version: current_version.to_string(),
            latest_version: None,
            reason: "Updates blocked: Air-Gapped offline mode is active".to_string(),
            air_gapped: true,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
            mode: UpdateCheckMode::Disabled,
            can_auto_install: false,
            release_notes: None,
            published_at: None,
            download_url: None,
            release_notes_url: None,
            checksum_sha256: None,
            channel: "stable".to_string(),
            feed_url: String::new(),
        }));
    }

    if !effective.updater_enabled {
        return Err(Box::new(UpdateCheckStatus {
            allowed: false,
            update_available: false,
            current_version: current_version.to_string(),
            latest_version: None,
            reason: "Updates disabled by enterprise security policy".to_string(),
            air_gapped: false,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
            mode: UpdateCheckMode::Disabled,
            can_auto_install: false,
            release_notes: None,
            published_at: None,
            download_url: None,
            release_notes_url: None,
            checksum_sha256: None,
            channel: "stable".to_string(),
            feed_url: String::new(),
        }));
    }

    if !is_valid_updater_pubkey(pubkey) {
        return Err(Box::new(UpdateCheckStatus {
            allowed: false,
            update_available: false,
            current_version: current_version.to_string(),
            latest_version: None,
            reason: "Updates unavailable: release signing public key is not configured".to_string(),
            air_gapped: false,
            managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
            require_signed_version: effective.require_signed_version,
            mode: UpdateCheckMode::Disabled,
            can_auto_install: false,
            release_notes: None,
            published_at: None,
            download_url: None,
            release_notes_url: None,
            checksum_sha256: None,
            channel: "stable".to_string(),
            feed_url: String::new(),
        }));
    }

    Ok(())
}

/// Fail-closed pre-flight guard for `install_available_update`.
///
/// Cryptographic signature verification is NEVER bypassed: Air-Gapped mode, enterprise policy,
/// placeholder/missing pubkeys, and unregistered signed updaters are all unconditionally refused.
pub fn evaluate_install_update_preflight(
    effective: &EffectiveSecurityPolicy,
    pubkey: Option<&str>,
    updater_registered: bool,
) -> CairnResult<()> {
    if effective.air_gapped {
        return Err(CairnError::policy_denied(
            "In-app update installation blocked: Air-Gapped offline mode is active",
        ));
    }
    if !effective.updater_enabled {
        return Err(CairnError::policy_denied(
            "In-app update installation disabled by enterprise security policy",
        ));
    }
    if !is_valid_updater_pubkey(pubkey) {
        return Err(CairnError::policy_denied(
            "In-app update installation refused: release signing public key is not configured (unsigned build)",
        ));
    }
    if !updater_registered {
        return Err(CairnError::policy_denied(
            "Restart cairn to initialize the signed updater before installing updates",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<String>,
}

fn parse_semver(raw: &str) -> Option<ParsedSemVer> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let no_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    // Strip optional SemVer `+build` metadata (does not participate in precedence).
    let without_build = no_v.split('+').next()?;
    let (core, pre_opt) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };

    let mut parts = core.split('.');
    let major_s = parts.next()?;
    let minor_s = parts.next()?;
    let patch_s = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if [major_s, minor_s, patch_s]
        .iter()
        .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let major = major_s.parse::<u64>().ok()?;
    let minor = minor_s.parse::<u64>().ok()?;
    let patch = patch_s.parse::<u64>().ok()?;

    let mut pre = Vec::new();
    if let Some(pre_str) = pre_opt {
        if pre_str.is_empty() {
            return None;
        }
        for seg in pre_str.split('.') {
            if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                return None;
            }
            pre.push(seg.to_string());
        }
    }

    Some(ParsedSemVer {
        major,
        minor,
        patch,
        pre,
    })
}

fn compare_prerelease(a: &[String], b: &[String]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a.is_empty(), b.is_empty()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        (false, false) => {}
    }

    for (sa, sb) in a.iter().zip(b.iter()) {
        let a_num = sa
            .bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| sa.parse::<u64>().ok())
            .flatten();
        let b_num = sb
            .bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| sb.parse::<u64>().ok())
            .flatten();
        let ord = match (a_num, b_num) {
            (Some(na), Some(nb)) => na.cmp(&nb),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => sa.cmp(sb),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

/// Pure-Rust SemVer 2.0.0 comparator: returns `true` strictly when both versions parse cleanly
/// and `latest > current`. Invalid version strings always fail closed (`false`).
pub fn is_semver_newer(latest: &str, current: &str) -> bool {
    let (Some(l), Some(c)) = (parse_semver(latest), parse_semver(current)) else {
        return false;
    };
    match (l.major, l.minor, l.patch).cmp(&(c.major, c.minor, c.patch)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            compare_prerelease(&l.pre, &c.pre) == std::cmp::Ordering::Greater
        }
    }
}

/// Validate that a remote manifest download / release notes URL is safe (`https://`, no control
/// chars, whitespace, or embedded userinfo).
fn sanitize_https_link(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return None;
    }
    let rest = trimmed.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    Some(trimmed.to_string())
}

/// Resolve signed `tauri-plugin-updater` endpoint templates for an optional validated custom feed.
/// Returns an empty `Vec` when no custom feed is configured (caller uses `tauri.conf.json` defaults).
pub fn resolve_signed_updater_endpoints(
    custom_feed_url: Option<&str>,
    channel: &str,
) -> CairnResult<Vec<String>> {
    let ch = normalize_update_channel(channel).unwrap_or_else(|_| "stable".to_string());
    let Some(raw) = custom_feed_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };
    let origin = validate_update_feed_url(raw)?;
    if origin.ends_with("/latest.json") {
        return Ok(vec![if ch == "stable" {
            origin
        } else {
            format!("{origin}?channel={ch}")
        }]);
    }
    let fallback = if ch == "stable" {
        format!("{origin}/latest.json")
    } else {
        format!("{origin}/latest.json?channel={ch}")
    };
    Ok(vec![
        format!(
            "{origin}/api/updater/{{{{target}}}}/{{{{arch}}}}/{{{{current_version}}}}?channel={ch}"
        ),
        fallback,
    ])
}

/// Resolve the HTTPS URL for `downloads.json` used in unsigned OSS `manifest_notify` mode.
pub fn resolve_manifest_feed_url(
    custom_feed_url: Option<&str>,
    channel: &str,
) -> CairnResult<String> {
    let ch = normalize_update_channel(channel).unwrap_or_else(|_| "stable".to_string());
    let Some(raw) = custom_feed_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(DEFAULT_RELEASE_DOWNLOADS_MANIFEST_URL.to_string());
    };
    let origin = validate_update_feed_url(raw)?;
    if origin.ends_with("/downloads.json") {
        return Ok(origin);
    }
    if ch == "stable" {
        Ok(format!("{origin}/api/downloads.json"))
    } else {
        Ok(format!("{origin}/api/downloads.json?channel={ch}"))
    }
}

/// Return ordered candidate `downloads.json` platform keys for the given Rust `OS` and `ARCH`.
pub fn select_platform_download_keys(os: &str, arch: &str) -> &'static [&'static str] {
    match (os, arch) {
        ("windows", "x86_64") => &["windows-x64-nsis", "windows-x64-msi"],
        ("windows", "aarch64") => &["windows-arm64-nsis", "windows-x64-nsis", "windows-x64-msi"],
        ("macos", "aarch64") => &["macos-arm64-dmg", "macos-universal-dmg"],
        ("macos", "x86_64") => &["macos-x64-dmg", "macos-universal-dmg", "macos-arm64-dmg"],
        ("linux", "x86_64") => &["linux-x64-deb", "linux-x64-appimage"],
        ("linux", "aarch64") => &[
            "linux-arm64-deb",
            "linux-arm64-appimage",
            "linux-x64-appimage",
        ],
        _ => &[],
    }
}

/// Select the best matching platform entry from a parsed `DownloadsManifest` for `(os, arch)`.
pub fn pick_platform_download<'a>(
    manifest: &'a DownloadsManifest,
    os: &str,
    arch: &str,
) -> Option<&'a DownloadsPlatformEntry> {
    for &key in select_platform_download_keys(os, arch) {
        if let Some(entry) = manifest.platforms.get(key) {
            return Some(entry);
        }
    }
    manifest
        .platforms
        .values()
        .filter(|e| e.os.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(os)))
        .max_by_key(|e| e.recommended)
}

/// Convert a parsed `DownloadsManifest` into a structured `manifest_notify` `UpdateCheckStatus`.
///
/// Guarantees `can_auto_install == false` and `require_signed_version == true` so unsigned builds
/// never bypass cryptographic signature verification.
pub fn parse_downloads_manifest_to_status(
    manifest: &DownloadsManifest,
    current_version: &str,
    channel: &str,
    feed_url: &str,
    effective: &EffectiveSecurityPolicy,
    os: &str,
    arch: &str,
) -> UpdateCheckStatus {
    let ch = normalize_update_channel(channel).unwrap_or_else(|_| "stable".to_string());
    let latest_parsed = parse_semver(&manifest.version);
    let is_prerelease = latest_parsed.as_ref().is_some_and(|sv| !sv.pre.is_empty());
    let update_available = if ch == "stable" && is_prerelease {
        false
    } else {
        is_semver_newer(&manifest.version, current_version)
    };

    let selected = pick_platform_download(manifest, os, arch);
    let download_url = selected.and_then(|e| sanitize_https_link(e.url.as_deref()));
    let checksum_sha256 = selected.and_then(|e| {
        e.sha256
            .as_deref()
            .map(str::trim)
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_ascii_lowercase)
    });
    let release_notes_url = sanitize_https_link(manifest.release_notes_url.as_deref());
    let latest_clean = manifest.version.trim().trim_start_matches(['v', 'V']);

    let reason = if update_available {
        format!("cairn v{latest_clean} is available for download")
    } else {
        "cairn is up to date".to_string()
    };

    UpdateCheckStatus {
        allowed: true,
        update_available,
        current_version: current_version.to_string(),
        latest_version: if latest_clean.is_empty() {
            None
        } else {
            Some(latest_clean.to_string())
        },
        reason,
        air_gapped: false,
        managed_by_enterprise_policy: effective.managed_by_enterprise_policy,
        require_signed_version: effective.require_signed_version,
        mode: UpdateCheckMode::ManifestNotify,
        can_auto_install: false,
        release_notes: manifest
            .release_notes
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        published_at: manifest
            .release_date
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        download_url,
        release_notes_url,
        checksum_sha256,
        channel: ch,
        feed_url: feed_url.to_string(),
    }
}

/// Split an HTTPS URL into `(HttpClientConfig, path_and_query)` for strict-TLS `HttpClient`.
fn parse_https_url_with_query(raw_url: &str) -> CairnResult<(HttpClientConfig, String)> {
    let trimmed = raw_url.trim();
    if !trimmed.starts_with("https://") {
        return Err(CairnError::policy_denied(
            "release manifest fetch requires strictly https:// transport",
        ));
    }
    let (base_part, query_opt) = match trimmed.split_once('#') {
        Some((before_hash, _)) => match before_hash.split_once('?') {
            Some((b, q)) => (b, Some(q)),
            None => (before_hash, None),
        },
        None => match trimmed.split_once('?') {
            Some((b, q)) => (b, Some(q)),
            None => (trimmed, None),
        },
    };
    let (mut cfg, base_path) = HttpClientConfig::from_url(base_part)?;
    if !matches!(cfg.scheme, HttpScheme::Https) {
        return Err(CairnError::policy_denied(
            "release manifest fetch requires strictly https:// transport",
        ));
    }
    cfg.connect_timeout = MANIFEST_FETCH_TIMEOUT;
    cfg.io_timeout = MANIFEST_FETCH_TIMEOUT;
    cfg.max_response_bytes = MAX_MANIFEST_RESPONSE_BYTES;
    cfg.tls.accept_invalid_certs = false;

    let path = if base_path.is_empty() {
        "/".to_string()
    } else {
        base_path
    };
    let path_and_query = match query_opt.filter(|q| !q.is_empty()) {
        Some(q) => {
            if q.bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
            {
                return Err(CairnError::invalid_input(
                    "release manifest query string contains invalid characters",
                ));
            }
            format!("{path}?{q}")
        }
        None => path,
    };
    Ok((cfg, path_and_query))
}

/// Fetch and parse `downloads.json` over strict Pure-Rust `rustls` HTTPS (8s timeout, 128 KiB cap,
/// zero telemetry headers, max 3 strict-HTTPS redirects).
///
/// Returns `Ok(None)` cleanly on HTTP 404/403/204 so un-published or private repos never produce
/// alarming startup errors.
pub async fn fetch_downloads_manifest_https(url: &str) -> CairnResult<Option<DownloadsManifest>> {
    let cancel = CancellationToken::new();
    let mut current_url = url.to_string();

    for _redirect_hop in 0..=MAX_MANIFEST_REDIRECTS {
        let (cfg, path_and_query) = parse_https_url_with_query(&current_url)?;
        let client = HttpClient::new(cfg)?;
        let req = HttpRequest::get(path_and_query)
            .header("Accept", "application/json")
            .header("User-Agent", "cairn");
        let resp = client.send(&req, &cancel).await?;

        if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            let Some(loc) = resp.header("location").map(str::trim) else {
                return Err(CairnError::protocol(
                    "release feed redirect response missing Location header",
                ));
            };
            if loc.starts_with("https://") {
                current_url = loc.to_string();
                continue;
            }
            if loc.starts_with('/') && !loc.starts_with("//") {
                let Some(rest) = current_url.strip_prefix("https://") else {
                    return Err(CairnError::policy_denied(
                        "release manifest redirect requires https:// origin",
                    ));
                };
                let origin_auth = rest.split(['/', '?', '#']).next().unwrap_or("");
                if origin_auth.is_empty() || origin_auth.contains('@') {
                    return Err(CairnError::invalid_input(
                        "invalid origin during release feed redirect",
                    ));
                }
                current_url = format!("https://{origin_auth}{loc}");
                continue;
            }
            return Err(CairnError::policy_denied(
                "refusing non-HTTPS redirect from release manifest feed",
            ));
        }

        if matches!(resp.status, 204 | 403 | 404) {
            return Ok(None);
        }
        if !resp.is_success() {
            return Err(CairnError::network(format!(
                "release manifest feed returned HTTP {}",
                resp.status
            )));
        }
        let manifest: DownloadsManifest = serde_json::from_slice(&resp.body)
            .map_err(|e| CairnError::protocol(format!("invalid release manifest JSON: {e}")))?;
        return Ok(Some(manifest));
    }

    Err(CairnError::protocol(
        "release manifest feed exceeded maximum HTTPS redirect hops",
    ))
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

    #[test]
    fn semver_comparator_handles_releases_prereleases_and_invalid_inputs() {
        assert!(is_semver_newer("0.2.0", "0.1.0"));
        assert!(is_semver_newer("v0.2.0", "0.1.9"));
        assert!(is_semver_newer("1.0.0", "0.9.9"));
        assert!(!is_semver_newer("0.1.0", "0.1.0"));
        assert!(!is_semver_newer("0.1.0", "0.2.0"));

        // Prerelease ordering per SemVer 2.0.0
        assert!(is_semver_newer("0.2.0", "0.2.0-beta.1"));
        assert!(!is_semver_newer("0.2.0-beta.1", "0.2.0"));
        assert!(is_semver_newer("0.2.0-beta.2", "0.2.0-beta.1"));
        assert!(is_semver_newer("0.2.0-beta.10", "0.2.0-beta.2"));
        assert!(is_semver_newer("0.2.0-rc.1", "0.2.0-beta.9"));
        assert!(is_semver_newer("0.2.0-beta.1", "0.1.0"));
        assert!(!is_semver_newer("0.2.0+build.1", "0.2.0+build.2"));

        // Invalid inputs always fail closed
        assert!(!is_semver_newer("", "0.1.0"));
        assert!(!is_semver_newer("0.2", "0.1.0"));
        assert!(!is_semver_newer("0.2.0.1", "0.1.0"));
        assert!(!is_semver_newer("latest", "0.1.0"));
        assert!(!is_semver_newer("0.2.0", "not-a-semver"));
        assert!(!is_semver_newer("0.2.0-", "0.1.0"));
    }

    #[test]
    fn platform_selection_and_manifest_parsing_enforce_https_and_unsigned_guard() {
        assert_eq!(
            select_platform_download_keys("windows", "x86_64")[0],
            "windows-x64-nsis"
        );
        assert_eq!(
            select_platform_download_keys("macos", "aarch64")[0],
            "macos-arm64-dmg"
        );
        assert_eq!(
            select_platform_download_keys("linux", "x86_64")[0],
            "linux-x64-deb"
        );

        let raw_json = r#"{
            "schemaVersion": 1,
            "product": "cairn",
            "version": "0.2.0",
            "releaseDate": "2026-12-13T10:00:00Z",
            "releaseNotes": "Performance and security updates",
            "releaseNotesUrl": "https://github.com/y-mitsuyoshi/cairn/releases/tag/v0.2.0",
            "platforms": {
                "windows-x64-nsis": {
                    "os": "windows",
                    "arch": "x64",
                    "url": "https://cairn.example.workers.dev/download/cairn-windows-x64-setup.exe",
                    "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    "recommended": true
                },
                "macos-arm64-dmg": {
                    "os": "macos",
                    "arch": "arm64",
                    "url": "javascript:alert(1)",
                    "sha256": "not-a-sha256",
                    "recommended": true
                }
            }
        }"#;
        let manifest: DownloadsManifest = serde_json::from_str(raw_json).unwrap();
        let online = EffectiveSecurityPolicy::resolve(&AppSettings::default(), None);

        let win_status = parse_downloads_manifest_to_status(
            &manifest,
            "0.1.0",
            "stable",
            "https://cairn.example.workers.dev/api/downloads.json",
            &online,
            "windows",
            "x86_64",
        );
        assert!(win_status.allowed);
        assert!(win_status.update_available);
        assert_eq!(win_status.mode, UpdateCheckMode::ManifestNotify);
        assert!(!win_status.can_auto_install);
        assert!(win_status.require_signed_version);
        assert_eq!(win_status.latest_version.as_deref(), Some("0.2.0"));
        assert_eq!(
            win_status.download_url.as_deref(),
            Some("https://cairn.example.workers.dev/download/cairn-windows-x64-setup.exe")
        );
        assert_eq!(
            win_status.checksum_sha256.as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert_eq!(
            win_status.release_notes.as_deref(),
            Some("Performance and security updates")
        );

        // Malicious non-HTTPS URL and invalid SHA-256 must be sanitized to None
        let mac_status = parse_downloads_manifest_to_status(
            &manifest,
            "0.1.0",
            "stable",
            "https://cairn.example.workers.dev/api/downloads.json",
            &online,
            "macos",
            "aarch64",
        );
        assert!(mac_status.download_url.is_none());
        assert!(mac_status.checksum_sha256.is_none());

        // Stable channel suppresses prerelease notifications; beta channel accepts them
        let beta_manifest = DownloadsManifest {
            version: "0.2.0-beta.1".to_string(),
            ..manifest
        };
        let stable_check = parse_downloads_manifest_to_status(
            &beta_manifest,
            "0.1.0",
            "stable",
            DEFAULT_RELEASE_DOWNLOADS_MANIFEST_URL,
            &online,
            "windows",
            "x86_64",
        );
        assert!(!stable_check.update_available);
        let beta_check = parse_downloads_manifest_to_status(
            &beta_manifest,
            "0.1.0",
            "beta",
            DEFAULT_RELEASE_DOWNLOADS_MANIFEST_URL,
            &online,
            "windows",
            "x86_64",
        );
        assert!(beta_check.update_available);
    }

    #[test]
    fn custom_https_feed_resolution_and_install_preflight_fail_closed() {
        let eps =
            resolve_signed_updater_endpoints(Some("https://cairn.example.workers.dev/"), "beta")
                .unwrap();
        assert_eq!(eps.len(), 2);
        assert_eq!(
            eps[0],
            "https://cairn.example.workers.dev/api/updater/{{target}}/{{arch}}/{{current_version}}?channel=beta"
        );
        assert_eq!(
            eps[1],
            "https://cairn.example.workers.dev/latest.json?channel=beta"
        );

        let stable_eps =
            resolve_signed_updater_endpoints(Some("https://cairn.example.workers.dev/"), "stable")
                .unwrap();
        assert_eq!(stable_eps.len(), 2);
        assert_eq!(
            stable_eps[0],
            "https://cairn.example.workers.dev/api/updater/{{target}}/{{arch}}/{{current_version}}?channel=stable"
        );
        assert_eq!(
            stable_eps[1],
            "https://cairn.example.workers.dev/latest.json"
        );

        let direct_beta = resolve_signed_updater_endpoints(
            Some("https://cairn.example.workers.dev/latest.json"),
            "beta",
        )
        .unwrap();
        assert_eq!(
            direct_beta,
            vec!["https://cairn.example.workers.dev/latest.json?channel=beta"]
        );

        assert!(resolve_signed_updater_endpoints(None, "stable")
            .unwrap()
            .is_empty());
        assert!(
            resolve_signed_updater_endpoints(Some("http://insecure.example"), "stable").is_err()
        );

        assert_eq!(
            resolve_manifest_feed_url(None, "stable").unwrap(),
            DEFAULT_RELEASE_DOWNLOADS_MANIFEST_URL
        );
        assert_eq!(
            resolve_manifest_feed_url(Some("https://cairn.example.workers.dev/"), "stable")
                .unwrap(),
            "https://cairn.example.workers.dev/api/downloads.json"
        );
        assert_eq!(
            resolve_manifest_feed_url(Some("https://cairn.example.workers.dev"), "beta").unwrap(),
            "https://cairn.example.workers.dev/api/downloads.json?channel=beta"
        );
        assert!(resolve_manifest_feed_url(Some("http://evil.example"), "stable").is_err());

        let valid = sample_valid_pubkey();
        let online = EffectiveSecurityPolicy::resolve(&AppSettings::default(), None);
        let air_gapped = EffectiveSecurityPolicy::resolve(
            &AppSettings {
                air_gapped: true,
                ..AppSettings::default()
            },
            None,
        );
        let disabled_ent = EffectiveSecurityPolicy::resolve(
            &AppSettings::default(),
            Some(&EnterprisePolicy {
                disable_updater: true,
                ..EnterprisePolicy::default()
            }),
        );

        assert!(evaluate_install_update_preflight(&online, Some(&valid), true).is_ok());
        assert!(matches!(
            evaluate_install_update_preflight(&air_gapped, Some(&valid), true).unwrap_err(),
            CairnError::PolicyDenied(_)
        ));
        assert!(matches!(
            evaluate_install_update_preflight(&disabled_ent, Some(&valid), true).unwrap_err(),
            CairnError::PolicyDenied(_)
        ));
        assert!(matches!(
            evaluate_install_update_preflight(&online, None, true).unwrap_err(),
            CairnError::PolicyDenied(_)
        ));
        assert!(matches!(
            evaluate_install_update_preflight(&online, Some("placeholder"), true).unwrap_err(),
            CairnError::PolicyDenied(_)
        ));
        assert!(matches!(
            evaluate_install_update_preflight(&online, Some(&valid), false).unwrap_err(),
            CairnError::PolicyDenied(_)
        ));
    }
}
