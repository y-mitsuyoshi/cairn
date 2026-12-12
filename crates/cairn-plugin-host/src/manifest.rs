//! Sidecar plugin manifest verification (SHA-256 integrity + Air-Gapped enforcement).

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use cairn_core::{CairnError, CairnResult, EngineId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub plugin_id: String,
    pub binary_path: PathBuf,
    /// Optional lowercase hex SHA-256 digest of the plugin binary for integrity verification.
    pub expected_sha256: Option<String>,
    pub engine: EngineId,
    /// True if connecting through this plugin requires external cloud/internet traffic.
    pub requires_external_network: bool,
}

/// Compute lowercase hex SHA-256 digest of a file on disk.
pub fn compute_file_sha256(path: &Path) -> CairnResult<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16_384];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

/// Verify plugin existence, Air-Gapped policy compliance, and optional SHA-256 integrity digest
/// before spawning the external Sidecar process.
pub fn verify_plugin_manifest(manifest: &PluginManifest, air_gapped: bool) -> CairnResult<()> {
    if air_gapped && manifest.requires_external_network {
        return Err(CairnError::policy_denied(format!(
            "Air-Gapped mode blocks launching external-network sidecar plugin `{}`",
            manifest.plugin_id
        )));
    }

    if !manifest.binary_path.is_file() {
        return Err(CairnError::not_found(format!(
            "sidecar plugin binary not found at `{}`",
            manifest.binary_path.display()
        )));
    }

    if let Some(expected) = manifest.expected_sha256.as_deref() {
        let actual = compute_file_sha256(&manifest.binary_path)?;
        if !actual.eq_ignore_ascii_case(expected.trim()) {
            return Err(CairnError::policy_denied(format!(
                "sidecar plugin `{}` SHA-256 mismatch (expected {expected}, got {actual})",
                manifest.plugin_id
            )));
        }
    }

    Ok(())
}
