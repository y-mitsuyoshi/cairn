//! Sidecar plugin manifest verification (SHA-256 integrity + Air-Gapped enforcement).

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use cairn_core::{CairnError, CairnResult, EngineId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[cfg_attr(not(windows), allow(dead_code))]
const WINDOWS_FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

#[cfg_attr(not(windows), allow(dead_code))]
fn is_windows_reparse_point(file_attributes: u32) -> bool {
    (file_attributes & WINDOWS_FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

fn verify_regular_non_symlink_file(path: &Path, label: &str) -> CairnResult<()> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            CairnError::not_found(format!("{label} not found at `{}`", path.display()))
        } else {
            CairnError::Io(e.to_string())
        }
    })?;

    if meta.file_type().is_symlink() {
        return Err(CairnError::policy_denied(format!(
            "{label} `{}` must not be a symbolic link",
            path.display()
        )));
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if is_windows_reparse_point(meta.file_attributes()) {
            return Err(CairnError::policy_denied(format!(
                "{label} `{}` must not be a Windows reparse point or junction",
                path.display()
            )));
        }
    }

    if !meta.file_type().is_file() {
        return Err(CairnError::not_found(format!(
            "{label} at `{}` is not a regular file",
            path.display()
        )));
    }

    Ok(())
}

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

/// Compute lowercase hex SHA-256 digest of a regular (non-symlink) file on disk.
pub fn compute_file_sha256(path: &Path) -> CairnResult<String> {
    verify_regular_non_symlink_file(path, "sidecar plugin binary")?;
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

/// Verify plugin existence, non-symlink/non-reparse integrity, Air-Gapped policy compliance,
/// and optional SHA-256 integrity digest before spawning the external Sidecar process.
pub fn verify_plugin_manifest(manifest: &PluginManifest, air_gapped: bool) -> CairnResult<()> {
    if air_gapped && manifest.requires_external_network {
        return Err(CairnError::policy_denied(format!(
            "Air-Gapped mode blocks launching external-network sidecar plugin `{}`",
            manifest.plugin_id
        )));
    }

    verify_regular_non_symlink_file(
        &manifest.binary_path,
        &format!("sidecar plugin `{}` binary", manifest.plugin_id),
    )?;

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn verify_manifest_accepts_regular_file_and_rejects_directory_and_reparse_flag() {
        let dir = tempdir().unwrap();
        let file_path = dir.path().join("plugin.bin");
        let mut f = File::create(&file_path).unwrap();
        f.write_all(b"cairn-sidecar-bytes").unwrap();
        let digest = compute_file_sha256(&file_path).unwrap();

        let ok_manifest = PluginManifest {
            plugin_id: "cairn-plugin-spanner".to_string(),
            binary_path: file_path.clone(),
            expected_sha256: Some(digest),
            engine: EngineId::CloudSpanner,
            requires_external_network: false,
        };
        assert!(verify_plugin_manifest(&ok_manifest, true).is_ok());

        // Directory is rejected (not a regular file)
        let dir_manifest = PluginManifest {
            plugin_id: "cairn-plugin-spanner".to_string(),
            binary_path: dir.path().to_path_buf(),
            expected_sha256: None,
            engine: EngineId::CloudSpanner,
            requires_external_network: false,
        };
        assert!(matches!(
            verify_plugin_manifest(&dir_manifest, false),
            Err(CairnError::NotFound(_))
        ));

        // Windows reparse point bit check
        assert!(is_windows_reparse_point(
            WINDOWS_FILE_ATTRIBUTE_REPARSE_POINT
        ));
        assert!(is_windows_reparse_point(0x0410));
        assert!(!is_windows_reparse_point(0x0020));
    }

    #[cfg(unix)]
    #[test]
    fn verify_manifest_rejects_symlink_binary() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("real-plugin");
        std::fs::write(&target, b"real-bytes").unwrap();
        let link = dir.path().join("linked-plugin");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let manifest = PluginManifest {
            plugin_id: "cairn-plugin-spanner".to_string(),
            binary_path: link.clone(),
            expected_sha256: None,
            engine: EngineId::CloudSpanner,
            requires_external_network: false,
        };
        assert!(matches!(
            verify_plugin_manifest(&manifest, false),
            Err(CairnError::PolicyDenied(_))
        ));
        assert!(matches!(
            compute_file_sha256(&link),
            Err(CairnError::PolicyDenied(_))
        ));
    }
}
