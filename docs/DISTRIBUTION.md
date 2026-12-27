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
   xattr -dr com.apple.quarantine /Applications/cairn.app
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

1. Ensure `version` matches identically across all 5 manifests (`Cargo.toml`, `package.json`, `apps/desktop/package.json`, `apps/web/package.json`, `apps/desktop/src-tauri/tauri.conf.json`).
2. Push a semver tag (`git tag v0.1.0 && git push origin v0.1.0`) **or** run **Actions -> Release — cairn -> Run workflow** with `tag = v0.1.0` against the commit pointed to by `refs/tags/v0.1.0` (the workflow verifies `refs/tags/<tag>` exists and points to `HEAD`, failing closed otherwise).
3. Wait for all 3 stages (`verify`, 3-OS `build-windows` / `build-macos` / `build-linux`, `publish-release`) to succeed.

### Optional Future Signing Secrets (Zero-Fail When Unset)
Configure these repository secrets in GitHub Settings to enable signed auto-updates and OS code signing automatically in `.github/workflows/release.yml` (`downloads.json` only sets `windowsAuthenticode: true` or `macosNotarized: true` after real signing + cryptographic verification succeeds; default is strictly `false`):
- **Tauri Signed Updater**: `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, `CAIRN_UPDATER_PUBKEY` (emits `.sig` files and `latest.json` automatically; checked-in `tauri.conf.json` intentionally stays at placeholder).
- **macOS Developer ID & Notarization**: `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY` (for Developer ID signing — pre-signs `cairn-plugin-spanner` with `--options runtime --timestamp` before compiling `cairn-desktop` and signs `cairn.app` inside-out without `--deep` so `CAIRN_BUNDLED_SPANNER_SHA256` never drifts), plus `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` (for Apple Notary Service notarization + stapling + `spctl` verification).
- **Windows Authenticode (SignPath Foundation)**: `SIGNPATH_API_TOKEN` and `SIGNPATH_ORGANIZATION_ID` (both required; verifies `Get-AuthenticodeSignature` status `Valid` on signed binaries and installers before setting `windowsAuthenticode: true`).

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

---

## 6. Deploying the Cloudflare Landing Page & Instant Download Worker (`apps/web`)

`apps/web` is a standalone 4-language (`en`, `ja`, `zh-CN`, `es`) landing page and release-distribution Worker built with React, Vite, Tailwind CSS v4, and Cloudflare Workers Static Assets (`apps/web/wrangler.jsonc` + `apps/web/worker/index.ts`).

### Deploy in 3 Commands

```bash
# 1. Build the static landing page bundle (apps/web/dist)
pnpm --filter @cairn/web build

# 2. (Optional, recommended for zero GitHub rate limits & private repos)
#    Create an R2 bucket once, then uncomment `r2_buckets` in apps/web/wrangler.jsonc:
npx wrangler r2 bucket create cairn-releases

# 3. Deploy Static Assets + Distribution Worker to Cloudflare
cd apps/web && npx wrangler deploy
```

> **Serving from a private GitHub repo without R2**: if you skip creating an R2 bucket while `y-mitsuyoshi/cairn` is private, store a read-only release token as a Wrangler secret (`cd apps/web && npx wrangler secret put GITHUB_TOKEN`). Never put tokens in `wrangler.jsonc` `vars`.

### Worker Distribution Routes

All routes enforce strict security headers (`X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`, plus strict CSP on HTML) and a strict release-filename allowlist that blocks path traversal and arbitrary upstream fetches:

| Route | Purpose | Resolution Order |
| :--- | :--- | :--- |
| `GET /download/:filename` | Streams allowlisted installers (`.exe`, `.msi`, `.dmg`, `.deb`, `.AppImage`) and `.sig`/`.tar.gz` bundles with `Content-Disposition: attachment` | Cloudflare R2 (`latest/` or `beta/`) -> GitHub Releases stream |
| `GET /api/downloads.json` & `/downloads.json` | LP & desktop unsigned manifest feed (`schemaVersion: 1`); rewrites download URLs to same-origin `${origin}/download/<filename>` with `Access-Control-Allow-Origin: *` | Cloudflare R2 -> GitHub Releases -> bundled `apps/web/public/downloads.json` |
| `GET /latest.json` | Static Tauri v2 signed updater manifest | Cloudflare R2 -> GitHub Releases |
| `GET /api/updater/:target/:arch/:current_version` | Dynamic Tauri v2 & VS Code-style updater feed (optional `?channel=stable\|beta`). Returns `204 No Content` when `current_version >= latest.version`, or `200 OK` JSON when newer | Cloudflare R2 -> GitHub Releases |
| `GET /SHA256SUMS.txt` | Plain-text SHA-256 verification sums | Cloudflare R2 -> GitHub Releases -> bundled `apps/web/public/SHA256SUMS.txt` |

---

## 7. Effortless VS Code-Style Version Releases & In-App Auto-Updates

`cairn` desktop checks for updates quietly in the background (when Air-Gapped mode and enterprise `disable_updater` policy are inactive) and surfaces a non-intrusive bottom-right toast and status bar indicator:

- **Signed builds (`signed_in_app`)**: when built with `CAIRN_UPDATER_PUBKEY` and `TAURI_SIGNING_PRIVATE_KEY`, `cairn` verifies the Ed25519 signature cryptographically (`require_signed_version = true`, `allowDowngrades = false`), downloads with a live progress bar, and offers one-click **Restart to Update**.
- **Unsigned OSS builds (`manifest_notify`)**: never bypasses cryptographic signature verification (`canAutoInstall: false`). Instead, it reads `/api/downloads.json` over strict `rustls` HTTPS and displays a notification with a direct download link, release notes, and one-click SHA-256 copy.
- **Air-Gapped & Enterprise MDM**: zero outbound network calls are ever made when Air-Gapped mode or a read-only enterprise policy disables updates.

### One-Time Updater Signing Keypair Setup

Generate an Ed25519 minisign keypair **outside** the git repository and follow the printed GitHub Secrets steps:

```bash
./scripts/setup-updater-keys.sh
# Or inspect commands without creating files:
./scripts/setup-updater-keys.sh --print-only
```

### Publishing a New Release to Cloudflare R2 + Workers

Once your release artifacts (`cairn-windows-x64-setup.exe`, `cairn-windows-x64.msi`, `cairn-macos-arm64.dmg`, `cairn-linux-x64.deb`, `cairn-linux-x64.AppImage`, plus optional `.sig` / `.tar.gz` updater bundles) are collected in `./release-stage`:

```bash
# 1. Generate SHA256SUMS.txt, downloads.json, and signed latest.json pointing at your Cloudflare Worker
python3 scripts/generate-release-manifest.py \
  --assets-dir ./release-stage \
  --out-dir ./release-stage \
  --tag v0.2.0 \
  --base-url https://cairn.example.com/download \
  --channel stable \
  --notes "Release notes summary for v0.2.0"

# 2. Verify checksums, upload allowlisted assets to R2 (latest/), and deploy apps/web
./scripts/publish-cloudflare-release.sh \
  --release-dir ./release-stage \
  --bucket cairn-releases \
  --channel stable \
  --sync-public-fallback
```

As soon as step 2 finishes, visitors on the landing page get the new installers immediately from Cloudflare's edge, and existing desktop installations pointing at `https://cairn.example.com` detect the new version automatically on their next startup or **Check for Updates** command.

---

## 8. Free Windows Authenticode Code Signing via SignPath Foundation (Smart App Control)

To distribute direct `.exe` / `.msi` installers from the Cloudflare Landing Page without Windows 11 Smart App Control blocks at zero cost, `.github/workflows/release.yml` includes built-in optional integration with **SignPath Foundation** (`signpath/github-action-submit-signing-request@v3`).

### Signing Order (Preserving Sidecar SHA-256 Pinning)
When `SIGNPATH_API_TOKEN` and `SIGNPATH_ORGANIZATION_ID` are configured in GitHub Secrets, the `windows-latest` release job automatically signs all three layers in integrity-preserving order:
1. Signs `cairn-plugin-spanner-x86_64-pc-windows-msvc.exe` **first** so `build.rs` pins the SHA-256 of the signed sidecar binary.
2. Compiles `cairn-desktop.exe` (`--no-bundle`) and signs `cairn-desktop.exe`.
3. Bundles NSIS (`.exe`) and MSI (`.msi`) with `tauri bundle`, signs both installers via SignPath, and marks `"windowsAuthenticode": true` in `downloads.json`.

### Required GitHub Repository Secrets & Variables
After your project is approved by [SignPath Foundation](https://signpath.org/) (see [`CODE_SIGNING_POLICY.md`](../CODE_SIGNING_POLICY.md) and [`PRIVACY.md`](../PRIVACY.md)):

| Kind | Name | Value |
| :--- | :--- | :--- |
| Secret | `SIGNPATH_API_TOKEN` | SignPath CI user API token |
| Secret | `SIGNPATH_ORGANIZATION_ID` | Your SignPath Organization UUID |
| Variable (optional) | `SIGNPATH_PROJECT_SLUG` | Defaults to `cairn` |
| Variable (optional) | `SIGNPATH_SIGNING_POLICY_SLUG` | Defaults to `release-signing` |

When those secrets are unset, `.github/workflows/release.yml` continues to succeed with unsigned OSS builds.

---

## 9. Free Microsoft Store Publishing (MSIX — Zero Cost, Smart App Control Verified)

Individual developers can register for the Microsoft Store for **\$0** (no credit card required, government ID verification only) at https://storedeveloper.microsoft.com/. Microsoft automatically re-signs uploaded MSIX packages with its trusted Store certificate so Windows 11 Smart App Control allows installation with zero warnings and automatic updates.

### 1. Reserve Your App in Partner Center
1. Create a new app (e.g. `cairn`) in Partner Center.
2. Open **Product management -> Product Identity** and copy:
   - **Store ID** (used to form `https://apps.microsoft.com/detail/<STORE_ID>`)
   - **Package/Identity/Name** (`MSIX_IDENTITY_NAME`)
   - **Package/Identity/Publisher** (`MSIX_PUBLISHER`, e.g. `CN=XXXXXXXX-...`)
   - **Package/Properties/PublisherDisplayName** (`MSIX_PUBLISHER_DISPLAY_NAME`)

### 2. Build the MSIX Package (CI or Local Windows)
Configure these repository **Variables** (Settings -> Secrets and variables -> Actions -> Variables) so `.github/workflows/release.yml` automatically emits the Store-ready `cairn-msix-store-<tag>` artifact (`cairn-windows-x64.msix`) on every release:
- `MSIX_IDENTITY_NAME`
- `MSIX_PUBLISHER`
- `MSIX_PUBLISHER_DISPLAY_NAME`
- `MICROSOFT_STORE_URL` (e.g. `https://apps.microsoft.com/detail/9NXXXXXXXXXX`)

Or build locally on Windows after `.\scripts\build-windows.ps1`:
```powershell
.\scripts\build-msix.ps1 `
  -IdentityName "YOUR_IDENTITY_NAME" `
  -Publisher "CN=YOUR_PUBLISHER_GUID" `
  -PublisherDisplayName "Your Name" `
  -Version "0.2.0"
```

### 3. Activate the Microsoft Store Button on the Cloudflare LP (`apps/web`)
Set `MICROSOFT_STORE_URL` in `apps/web/wrangler.jsonc` (`vars.MICROSOFT_STORE_URL`) or pass `--microsoft-store-url` to `scripts/generate-release-manifest.py`. Once set, Windows visitors automatically see **Get from Microsoft Store (Recommended)** alongside direct `.exe` / `.msi` links.

### 4. Partner Center `runFullTrust` Review Note (Copy-Paste Ready)
> `cairn` is an open-source (Apache-2.0) multi-paradigm database client for developers (https://github.com/y-mitsuyoshi/cairn). It requires `runFullTrust` to connect directly to user-configured local and remote database servers over TCP/TLS/SSH, open local SQLite files selected by the user, store database credentials in Windows Credential Manager, and launch its bundled first-party Cloud Spanner sidecar executable (`cairn-plugin-spanner.exe`).

---

## 10. Free macOS Distribution via Homebrew Tap (`y-mitsuyoshi/homebrew-cairn`)

macOS Apple Silicon (`arm64`, macOS 12.0 Monterey+) users can install and upgrade **`cairn`** at zero cost via the official public Homebrew Cask tap **`y-mitsuyoshi/homebrew-cairn`**, which downloads the verified `cairn-macos-arm64.dmg` artifact directly from GitHub Releases.

### 1. Install, Upgrade & Uninstall (Homebrew Cask)

Until Apple Developer ID signing and notarization secrets are configured, `cairn` ships as an inside-out ad-hoc signed unsigned Apache-2.0 build (signing `cairn-plugin-spanner` first and `cairn.app` without `--deep` so the build-pinned sidecar SHA-256 stays intact). The Homebrew Cask automatically clears quarantine in its `postflight` hook (`xattr -dr com.apple.quarantine /Applications/cairn.app`, no `sudo`) so `cairn` opens right away on Apple Silicon:

```bash
# Install (one-liner — automatically taps y-mitsuyoshi/homebrew-cairn)
brew install --cask y-mitsuyoshi/cairn/cairn

# Upgrade to a newer release
brew upgrade --cask y-mitsuyoshi/cairn/cairn

# Uninstall (add --zap to also remove ~/Library/Application Support and Caches)
brew uninstall --cask cairn
```

If you install manually from `cairn-macos-arm64.dmg` instead of Homebrew, verify its SHA-256 against `SHA256SUMS.txt` (`shasum -a 256 cairn-macos-arm64.dmg`), drag `cairn.app` into `/Applications`, and clear the quarantine attribute once before first launch:

```bash
xattr -dr com.apple.quarantine /Applications/cairn.app
```

### 2. Dedicated macOS DMG CI Workflow (`.github/workflows/build-macos-dmg.yml`)

In addition to the 3-OS release pipeline (`.github/workflows/release.yml`), `.github/workflows/build-macos-dmg.yml` provides a standalone `workflow_dispatch` build on `macos-latest` (`arm64`) that:
1. Builds and stages the bundled Cloud Spanner sidecar (`cairn-plugin-spanner-aarch64-apple-darwin`) before compiling `cairn-desktop` so `build.rs` pins its exact SHA-256.
2. Packages `cairn.app` via Tauri v2 (`--bundles "app"`).
3. Verifies `cairn.app/Contents/MacOS/cairn-plugin-spanner` is present and executable, and checks `otool -L` on both the main Mach-O executable and `cairn-plugin-spanner` to guarantee **zero `libssl` / `libcrypto` (OpenSSL)** dynamic links (Pure-Rust `rustls` enforcement).
4. Signs `cairn.app` inside-out without `--deep` (`codesign --force --sign -`, leaving the pre-signed `cairn-plugin-spanner` sidecar untouched so its build-pinned SHA-256 never mutates) and strictly verifies the entire bundle with `codesign --verify --deep --strict --verbose=2`, then packages a clean UDZO `.dmg` with an `/Applications` symlink via `hdiutil create`.
5. Publishes the normalized `cairn-macos-arm64-dmg` artifact with size and SHA-256 output.

### 3. Updating the Homebrew Tap on New Releases

When publishing a new version tag `vX.Y.Z`:
1. Ensure `cairn-macos-arm64.dmg`, `downloads.json`, and `SHA256SUMS.txt` are uploaded to GitHub Release `vX.Y.Z`.
2. In [`y-mitsuyoshi/homebrew-cairn`](https://github.com/y-mitsuyoshi/homebrew-cairn), update `version` and `sha256` in `Casks/cairn.rb` to match `SHA256SUMS.txt` and push to `main`.
3. Once Apple Developer ID notarization secrets (`APPLE_CERTIFICATE`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`) are configured in the future, remove the unsigned-build `postflight` quarantine-clearing hook and caveat from `Casks/cairn.rb`.




