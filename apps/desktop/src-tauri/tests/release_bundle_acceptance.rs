#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn repo_root() -> PathBuf {
    manifest_dir()
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .expect("apps/desktop/src-tauri must reside 3 levels under repo root")
        .to_path_buf()
}

fn read_png_dimensions(path: &Path) -> (u32, u32) {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    assert!(
        bytes.len() >= 24,
        "PNG file {} is too short ({} bytes)",
        path.display(),
        bytes.len()
    );
    assert_eq!(
        &bytes[..4],
        b"\x89PNG",
        "PNG file {} missing \\x89PNG magic bytes",
        path.display()
    );
    assert_eq!(
        &bytes[..8],
        b"\x89PNG\r\n\x1a\n",
        "PNG file {} has invalid 8-byte PNG signature",
        path.display()
    );
    assert_eq!(
        &bytes[12..16],
        b"IHDR",
        "PNG file {} missing IHDR chunk at offset 12",
        path.display()
    );

    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width, height)
}

#[test]
fn release_icons_exist_with_valid_headers_and_dimensions() {
    let icons_dir = manifest_dir().join("icons");
    assert!(
        icons_dir.is_dir(),
        "icons directory does not exist: {}",
        icons_dir.display()
    );

    assert_eq!(read_png_dimensions(&icons_dir.join("32x32.png")), (32, 32));
    assert_eq!(
        read_png_dimensions(&icons_dir.join("128x128.png")),
        (128, 128)
    );
    assert_eq!(
        read_png_dimensions(&icons_dir.join("128x128@2x.png")),
        (256, 256)
    );

    let (icon_w, icon_h) = read_png_dimensions(&icons_dir.join("icon.png"));
    assert!(
        icon_w >= 512 && icon_h >= 512,
        "icon.png dimensions must be >= 512x512, got {icon_w}x{icon_h}"
    );

    let ico_path = icons_dir.join("icon.ico");
    let ico_bytes = fs::read(&ico_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", ico_path.display()));
    assert!(
        ico_bytes.len() >= 6,
        "icon.ico is too short ({} bytes)",
        ico_bytes.len()
    );
    assert_eq!(
        &ico_bytes[..4],
        &[0x00, 0x00, 0x01, 0x00],
        "icon.ico missing ICO magic header \\x00\\x00\\x01\\x00"
    );
    let ico_count = u16::from_le_bytes([ico_bytes[4], ico_bytes[5]]);
    assert!(ico_count >= 1, "icon.ico must contain at least one image");

    let icns_path = icons_dir.join("icon.icns");
    let icns_bytes = fs::read(&icns_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", icns_path.display()));
    assert!(
        icns_bytes.len() >= 8,
        "icon.icns is too short ({} bytes)",
        icns_bytes.len()
    );
    assert_eq!(
        &icns_bytes[..4],
        b"icns",
        "icon.icns missing 'icns' magic bytes"
    );
}

#[test]
fn tauri_conf_enforces_bundle_sidecar_icons_and_signed_updater() {
    let conf_path = manifest_dir().join("tauri.conf.json");
    let raw = fs::read_to_string(&conf_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", conf_path.display()));
    let conf: Value = serde_json::from_str(&raw).expect("tauri.conf.json must be valid JSON");

    assert_eq!(conf["productName"].as_str(), Some("cairn"));
    assert_eq!(conf["app"]["windows"][0]["center"].as_bool(), Some(true));
    assert_eq!(conf["bundle"]["active"].as_bool(), Some(true));
    assert_eq!(conf["bundle"]["publisher"].as_str(), Some("cairn"));
    assert_eq!(conf["bundle"]["license"].as_str(), Some("Apache-2.0"));
    assert_eq!(
        conf["bundle"]["licenseFile"].as_str(),
        Some("../../../LICENSE")
    );
    assert!(
        manifest_dir().join("../../../LICENSE").is_file(),
        "bundle.licenseFile target LICENSE must exist at repo root"
    );
    assert_eq!(conf["bundle"]["category"].as_str(), Some("DeveloperTool"));
    assert_eq!(
        conf["bundle"]["windows"]["nsis"]["installMode"].as_str(),
        Some("currentUser")
    );
    assert_eq!(
        conf["bundle"]["macOS"]["minimumSystemVersion"].as_str(),
        Some("12.0")
    );
    assert_eq!(
        conf["bundle"]["linux"]["appimage"]["bundleMediaFramework"].as_bool(),
        Some(false)
    );

    let external_bin = conf["bundle"]["externalBin"]
        .as_array()
        .expect("bundle.externalBin must be an array");
    assert!(
        external_bin
            .iter()
            .any(|v| v.as_str() == Some("binaries/cairn-plugin-spanner")),
        "bundle.externalBin must include binaries/cairn-plugin-spanner"
    );

    let bundle_icons = conf["bundle"]["icon"]
        .as_array()
        .expect("bundle.icon must be an array");
    let required_icons = [
        "icons/32x32.png",
        "icons/128x128.png",
        "icons/128x128@2x.png",
        "icons/icon.png",
        "icons/icon.ico",
        "icons/icon.icns",
    ];
    for required in required_icons {
        assert!(
            bundle_icons.iter().any(|v| v.as_str() == Some(required)),
            "bundle.icon must reference {required}"
        );
    }

    assert_eq!(
        conf["plugins"]["updater"]["requireSignedVersion"].as_bool(),
        Some(true)
    );
}

#[test]
fn desktop_package_json_includes_tauri_cli_dev_dependency() {
    let pkg_path = manifest_dir()
        .parent()
        .expect("src-tauri must have apps/desktop parent")
        .join("package.json");
    let raw = fs::read_to_string(&pkg_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", pkg_path.display()));
    let pkg: Value = serde_json::from_str(&raw).expect("package.json must be valid JSON");

    let cli_version = pkg["devDependencies"]["@tauri-apps/cli"]
        .as_str()
        .expect("apps/desktop/package.json devDependencies must include @tauri-apps/cli");
    assert!(
        !cli_version.trim().is_empty(),
        "@tauri-apps/cli version spec must be non-empty"
    );
}

#[test]
fn ci_workflow_defines_3os_sidecar_staging_tauri_build_and_artifacts() {
    let ci_path = repo_root().join(".github/workflows/ci.yml");
    let ci = fs::read_to_string(&ci_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", ci_path.display()));

    for os in ["ubuntu-latest", "macos-latest", "windows-latest"] {
        assert!(ci.contains(os), "ci.yml must define OS matrix target {os}");
    }

    assert!(
        ci.contains("cairn-plugin-spanner") && ci.contains("cairn-plugin-spanner-${TARGET_TRIPLE}"),
        "ci.yml must stage cairn-plugin-spanner with target triple"
    );
    assert!(ci.contains("tauri build"), "ci.yml must run tauri build");
    assert!(
        ci.contains("permissions:") && ci.contains("concurrency:"),
        "ci.yml must declare least-privilege permissions and concurrency group"
    );
    assert!(
        ci.contains("live-db-integration") && ci.contains("postgres:17-alpine"),
        "ci.yml must define live-db-integration job with postgres:17-alpine"
    );
    assert!(
        ci.contains("cargo audit --deny warnings"),
        "ci.yml must enforce cargo audit --deny warnings"
    );
    for ext in [".exe", ".dmg", ".AppImage"] {
        assert!(
            ci.contains(ext),
            "ci.yml must upload {ext} bundle artifacts"
        );
    }
}

#[test]
fn workspace_cargo_toml_enforces_release_optimization_and_strict_safety_lints() {
    let root = repo_root();
    let cargo_toml = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(cargo_toml.contains("[profile.release]"));
    assert!(cargo_toml.contains(r#"lto = "thin""#));
    assert!(cargo_toml.contains(r#"strip = "symbols""#));
    assert!(cargo_toml.contains("codegen-units = 1"));
    assert!(cargo_toml.contains(r#"unsafe_code = "deny""#));
    assert!(cargo_toml.contains(r#"unwrap_used = "deny""#));
    assert!(cargo_toml.contains(r#"expect_used = "deny""#));

    let clippy_toml = fs::read_to_string(root.join("clippy.toml")).unwrap();
    assert!(clippy_toml.contains("allow-unwrap-in-tests = true"));
    assert!(clippy_toml.contains("allow-expect-in-tests = true"));
}

#[test]
fn release_workflow_and_scripts_meet_lp_distribution_invariants() {
    let root = repo_root();
    let release_yml = fs::read_to_string(root.join(".github/workflows/release.yml"))
        .expect(".github/workflows/release.yml must exist");

    assert!(release_yml.contains("workflow_dispatch:"));
    assert!(release_yml.contains("\"v*\""));
    assert!(release_yml.contains("contents: read"));
    assert!(release_yml.contains("contents: write"));
    for os in ["windows-latest", "macos-latest", "ubuntu-latest"] {
        assert!(release_yml.contains(os), "release.yml must build on {os}");
    }
    for asset in [
        "cairn-windows-x64-setup.exe",
        "cairn-windows-x64.msi",
        "cairn-macos-arm64.dmg",
        "cairn-linux-x64.deb",
        "cairn-linux-x64.AppImage",
        "SHA256SUMS.txt",
        "downloads.json",
    ] {
        assert!(
            release_yml.contains(asset),
            "release.yml must reference LP release artifact `{asset}`"
        );
    }
    assert!(release_yml.contains("scripts/generate-release-manifest.py"));
    let has_sha_pinned_gh_release = release_yml.lines().any(|line| {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("uses: softprops/action-gh-release@") else {
            return false;
        };
        let sha = rest.split_whitespace().next().unwrap_or("");
        sha.len() == 40 && sha.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    });
    assert!(
        has_sha_pinned_gh_release,
        "release.yml must pin softprops/action-gh-release to a 40-char commit SHA"
    );
    assert!(
        release_yml.contains("needs.build-windows.outputs.windows_signed")
            && release_yml.contains("needs.build-macos.outputs.macos_signed"),
        "release.yml must derive signing flags from verified build job outputs (H13)"
    );
    assert!(
        !release_yml.contains("|| test -f \"target/release/cairn-plugin-spanner.exe\""),
        "release.yml must not use no-op target/release fallback for sidecar installer verification (H14)"
    );

    assert!(
        root.join("scripts/generate-release-manifest.py").is_file(),
        "scripts/generate-release-manifest.py must exist"
    );
    assert!(
        root.join("scripts/build-windows.ps1").is_file(),
        "scripts/build-windows.ps1 must exist"
    );
    assert!(
        root.join("docs/DISTRIBUTION.md").is_file(),
        "docs/DISTRIBUTION.md must exist"
    );
}
