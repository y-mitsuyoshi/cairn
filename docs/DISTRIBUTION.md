# cairn — Distribution, Release Pipeline & Landing Page Integration

This document defines the release artifact contract, checksum verification workflow, Landing Page (LP) download integration, optional code-signing hooks, and local Windows installation steps for **`cairn`**.

---

## 1. Stable Landing Page (LP) Download URLs

Every GitHub Release published by `.github/workflows/release.yml` normalizes platform installers into stable filenames so landing pages and documentation can link directly to `/releases/latest/download/<filename>` without hardcoding version numbers:

| Platform | Architecture | Format | Stable Download URL | Recommended |
| :--- | :--- | :--- | :--- | :---: |
| **Windows** | x64 | NSIS (`.exe`) | `https://github.com/y-mitsuyoshi/cairn/releases/latest/download/cairn-windows-x64-setup.exe` | Yes |
| **Windows** | x64 | MSI (`.msi`) | `https://github.com/y-mitsuyoshi/cairn/releases/latest/download/cairn-windows-x64.msi` | Enterprise |
| **macOS** | Apple Silicon (`arm64`) | DMG (`.dmg`) | `https://github.com/y-mitsuyoshi/cairn/releases/latest/download/cairn-macos-arm64.dmg` | Yes |
| **Linux** | x64 | Debian/Ubuntu (`.deb`) | `https://github.com/y-mitsuyoshi/cairn/releases/latest/download/cairn-linux-x64.deb` | Yes |
| **Linux** | x64 | Portable (`.AppImage`) | `https://github.com/y-mitsuyoshi/cairn/releases/latest/download/cairn-linux-x64.AppImage` | Portable |
| **Checksums** | All | SHA-256 | `https://github.com/y-mitsuyoshi/cairn/releases/latest/download/SHA256SUMS.txt` | — |
| **LP Manifest** | All | JSON (`v1`) | `https://github.com/y-mitsuyoshi/cairn/releases/latest/download/downloads.json` | — |

---

## 2. `downloads.json` Manifest Schema (`schemaVersion: 1`)

Generated deterministically by `scripts/generate-release-manifest.py` on every release:

```json
{
  "schemaVersion": 1,
  "product": "cairn",
  "version": "0.1.0",
  "tag": "v0.1.0",
  "releaseDate": "2026-12-13T00:00:00Z",
  "repository": "y-mitsuyoshi/cairn",
  "releaseNotesUrl": "https://github.com/y-mitsuyoshi/cairn/releases/tag/v0.1.0",
  "checksumsUrl": "https://github.com/y-mitsuyoshi/cairn/releases/latest/download/SHA256SUMS.txt",
  "signed": {
    "windowsAuthenticode": false,
    "macosNotarized": false,
    "tauriUpdater": false
  },
  "platforms": {
    "windows-x64-nsis": {
      "os": "windows",
      "arch": "x64",
      "format": "exe",
      "installerType": "nsis",
      "label": "Windows (x64 Installer — Recommended)",
      "filename": "cairn-windows-x64-setup.exe",
      "url": "https://github.com/y-mitsuyoshi/cairn/releases/latest/download/cairn-windows-x64-setup.exe",
      "versionedUrl": "https://github.com/y-mitsuyoshi/cairn/releases/download/v0.1.0/cairn-windows-x64-setup.exe",
      "sizeBytes": 28000000,
      "sha256": "...",
      "osRequirement": "Windows 10 / 11 (64-bit)",
      "recommended": true
    }
  }
}
```

### LP CORS & SSG Guidance
- **Direct `<a href>` download links** to `/releases/latest/download/<filename>` work directly in all browsers with zero CORS restrictions.
- **Fetching `downloads.json`**: GitHub's release asset redirects (`objects.githubusercontent.com`) do not send permissive browser CORS headers. Consume `downloads.json` at **SSG / build time** (Next.js / Astro / Cloudflare Pages build step) or via a lightweight LP server/edge route with short TTL caching rather than raw client-side `fetch()`.

### Repository Visibility Notice
- While `y-mitsuyoshi/cairn` is **private**, unauthenticated requests to `https://github.com/y-mitsuyoshi/cairn/releases/latest/download/...` return `404`.
- Before pointing a public Landing Page at those URLs, either:
  1. Switch the repository visibility to **Public** (recommended for Apache-2.0 OSS releases), **or**
  2. Mirror release assets to a public releases-only repository or public CDN bucket (Cloudflare R2 / S3) from the `publish-release` job.

---

## 3. Verifying & Installing Unsigned Open-Source Builds

Until Authenticode / Apple Developer ID signing secrets are configured, `cairn` releases are published as unsigned Apache-2.0 builds with full SHA-256 verification.

### Windows (`cairn-windows-x64-setup.exe` or `.msi`)
1. Verify the SHA-256 hash against `SHA256SUMS.txt`:
   ```powershell
   (Get-FileHash -Algorithm SHA256 .\cairn-windows-x64-setup.exe).Hash.ToLowerInvariant()
   ```
2. Run `cairn-windows-x64-setup.exe` (installs cleanly into `%LOCALAPPDATA%\cairn` for the current user — no UAC administrator prompt required; use `.msi` for per-machine enterprise deployment).
3. If Windows Defender SmartScreen shows *"Windows protected your PC"* for an unsigned OSS build, click **More info** -> **Run anyway**.

### macOS (`cairn-macos-arm64.dmg`)
1. Verify checksum:
   ```bash
   shasum -a 256 cairn-macos-arm64.dmg
   ```
2. Open the `.dmg` and drag **`cairn.app`** into `/Applications`.
3. For unsigned OSS builds, clear the quarantine attribute before first launch:
   ```bash
   xattr -cr /Applications/cairn.app
   ```

### Linux (`.deb` / `.AppImage`)
```bash
sha256sum -c SHA256SUMS.txt --ignore-missing
# Debian / Ubuntu:
sudo apt install ./cairn-linux-x64.deb
# Portable AppImage:
chmod +x ./cairn-linux-x64.AppImage && ./cairn-linux-x64.AppImage
```

---

## 4. Triggering a Release

1. Ensure `version` matches identically across all 4 manifests (`Cargo.toml`, `package.json`, `apps/desktop/package.json`, `apps/desktop/src-tauri/tauri.conf.json`).
2. Push a semver tag (`git tag v0.1.0 && git push origin v0.1.0`) **or** run **Actions -> Release — cairn -> Run workflow** with `tag = v0.1.0`.
3. Wait for all 3 stages (`verify`, 3-OS `build` matrix, `publish-release`) to succeed.

### Optional Future Signing Secrets (Zero-Fail When Unset)
Configure these repository secrets in GitHub Settings to enable signed auto-updates and OS code signing automatically in `.github/workflows/release.yml`:
- **Tauri Signed Updater**: `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, `CAIRN_UPDATER_PUBKEY` (emits `.sig` files and `latest.json` automatically; checked-in `tauri.conf.json` intentionally stays at placeholder).
- **macOS Developer ID & Notarization**: `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`.
- **Windows Authenticode**: `WINDOWS_AUTHENTICODE_ENABLED` (plus your Authenticode / Azure Trusted Signing certificate hook).

---

## 5. Installing & Testing on Your Windows PC Today

### Option A — Download the CI/Release Installer via `gh` CLI (Fastest)
```powershell
# Download from a published GitHub Release (e.g. v0.1.0):
gh release download v0.1.0 -R y-mitsuyoshi/cairn -p "cairn-windows-x64-setup.exe" -p "SHA256SUMS.txt" -D "$env:USERPROFILE\Downloads\cairn-install"
# Or download from the latest passing CI workflow run:
# gh run download <RUN_ID> -R y-mitsuyoshi/cairn -n cairn-windows-windows-latest -D "$env:USERPROFILE\Downloads\cairn-install"
Start-Process "$env:USERPROFILE\Downloads\cairn-install\cairn-windows-x64-setup.exe"
```

### Option B — Build Directly on Native Windows NTFS
Clone onto a native Windows drive (avoid building directly over `\\wsl.localhost\` 9P shares):
```powershell
git clone https://github.com/y-mitsuyoshi/cairn.git C:\src\cairn
cd C:\src\cairn
.\scripts\build-windows.ps1
Start-Process .\dist-windows\cairn-windows-x64-setup.exe
```
Once launched, click **"Launch Interactive Demo Database (SQLite)"** on the welcome screen to immediately test ER Diagrams, Visual EXPLAIN, Parameterized Queries, `Σ` Column Stats, Continuous Virtual Scroll, Staged Diff Editing, and Streaming Exports with zero external database setup.
