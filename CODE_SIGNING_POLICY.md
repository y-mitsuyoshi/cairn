# Code Signing Policy — cairn

This document describes the code signing policy, governance roles, scope, and verification guarantees for official **`cairn`** open-source binary releases. Windows Authenticode release signing is currently pending enrollment; until enabled, official releases are distributed as unsigned open-source builds accompanied by `SHA256SUMS.txt`.

---

## 1. Purpose & Eligibility

`cairn` is an Apache-2.0 licensed, free and open-source cross-platform database client developed publicly at https://github.com/y-mitsuyoshi/cairn. All official release binaries are built reproducibly on GitHub-hosted CI runners from public source commits in this repository.

---

## 2. Project Team Roles & Access Controls

All individuals holding commit, review, or signing approval privileges are required to maintain **Multi-Factor Authentication (MFA)** on both GitHub and SignPath:

| Role | Members | Responsibilities |
| :--- | :--- | :--- |
| **Authors / Committers** | `@y-mitsuyoshi` | Author and commit source changes to `main` after passing all deterministic security, license, lint, and test gates. |
| **Reviewers** | `@y-mitsuyoshi` | Review external pull requests, dependency updates, and security-sensitive changes prior to merge. |
| **Approvers** | `@y-mitsuyoshi` | Independently review each release tag, GitHub Actions build log, and SHA-256 manifest before approving signing requests in SignPath. |

---

## 3. Signing Scope & Build Integrity

- **Trusted Build System**: Only binaries compiled from tagged commits on GitHub-hosted runners (`windows-latest`) in [`.github/workflows/release.yml`](.github/workflows/release.yml) are submitted for signing. Locally compiled artifacts are never submitted for release signing.
- **Eligible Artifacts Only**: Signing is strictly limited to first-party executables and installers built from this repository:
  - `cairn-desktop.exe`
  - `cairn-plugin-spanner.exe`
  - `cairn-windows-x64-setup.exe` (NSIS installer)
  - `cairn-windows-x64.msi` (MSI installer)
- **No Third-Party Binaries**: Upstream third-party installers, runtimes, or unowned binaries are never submitted under the `cairn` signing identity.
- **Deterministic Gates**: Every release build must pass `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo deny check`, `cargo audit`, `pnpm typecheck`, `pnpm test`, and zero-OpenSSL (`rustls`-only) verification before signing and publication.
- **Verification**: All published releases include `SHA256SUMS.txt` and `downloads.json` so users can independently verify every downloaded artifact.

---

## 4. Privacy Policy

`cairn` operates under a strict **Zero Telemetry** architecture and does **not** transmit usage analytics, database contents, credentials, or personal information to any external server. Full details are documented in [`PRIVACY.md`](PRIVACY.md).

---

## 5. Security & Revocation Contact

If you suspect a compromised release artifact or security vulnerability, please open a private security advisory on GitHub at https://github.com/y-mitsuyoshi/cairn/security/advisories/new.
