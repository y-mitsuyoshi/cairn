# cairn

Cross-platform (Windows / macOS / Linux), high-performance, high-security **Apache-2.0 open-core** multi-paradigm database client built with **Tauri v2**, **Rust**, **Apache Arrow IPC**, and **React 19 / TypeScript**.

## Multi-Paradigm Architecture

`cairn` treats three database paradigms as first-class citizens without forcing NoSQL stores into flat relational grids:

1. **Relational (`RelationalDriver`)**:
   - **PostgreSQL** (`tokio-postgres` + `tokio-postgres-rustls` + Pure Rust `rustls`)
   - **MySQL / MariaDB / TiDB** (`mysql_async` `default-rustls-ring`, with TiDB dialect awareness)
   - **SQLite** (`rusqlite` `bundled`, `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only`)
   - **Google Cloud Spanner** (out-of-process Sidecar plugin `plugins/cairn-plugin-spanner` over `CRNP` JSON-RPC 2.0 + Arrow IPC stdio framing, GoogleSQL & PostgreSQL dialects, Stale Read, Interleaved Tables)
2. **Document (`DocumentDriver`)**:
   - **MongoDB** (`mongodb >= 3.10.2`, `rustls-tls`, Extended JSON -> `0600` NDJSON spill pager, `maxTimeMS` + `killOp` cancellation, JSON Tree / Flatten Table view)
3. **Key-Value (`KeyValueDriver`)**:
   - **Redis / Valkey** (`redis >= 1.7`, `rustls`, Standalone / Cluster / Sentinel, cursor-based `SCAN` enforced with clamped `COUNT`, `KEYS *` auto-execution structurally forbidden, virtual prefix tree browser & CLI)

## Security & Open-Core Guarantees

- **Apache-2.0 Open Core**: Extensible via in-process DI traits (`CredentialProvider`, `PreExecutionPolicy`, `AuditSink`) and crash-isolated out-of-process Sidecar plugins (`cairn-plugin-host`).
- **Pure Rust TLS**: Standardized on `rustls` (`brotli` disabled); C `openssl` and `sqlx` are strictly prohibited via `deny.toml`.
- **Secret Isolation & Redaction**: Secrets live exclusively in OS Keychain (`keyring` v3) via `SecretString` (zeroized on drop); logs, errors, and local query history pass through `Redactor`.
- **Bounded-Memory Spill Paging**: Relational results spill to `0600` Apache Arrow IPC files and Document results to `0600` indexed NDJSON files with RAII `Drop` cleanup and startup orphan sweeping. Only viewport slices cross Tauri Binary IPC (`tauri::ipc::Response`).
- **Production Guardrails**: Environment tags (`Production` / `Staging` / `Development`), True Read-Only DB sessions, `PreExecutionPolicy` confirmation gates, SSH `known_hosts` MITM fingerprint verification (`russh >= 0.65`), Zero Telemetry, strict CSP, minimal Tauri Capabilities, Air-Gapped offline cutoff (with read-only enterprise policy override), and `tauri-plugin-updater >= 2.14.1` with `requireSignedVersion = true`.

## Repository Layout

- `crates/cairn-core` — Core traits, DI hooks, SQL Lexer, Arrow IPC & NDJSON spill pagers, `SecretString` / `Redactor`
- `crates/cairn-drivers-sql` — SQLite, PostgreSQL, MySQL/MariaDB/TiDB drivers, Pure Rust `rustls` builder, `russh` SSH tunnel
- `crates/cairn-drivers-nosql` — MongoDB (`DocumentDriver`) & Redis/Valkey (`KeyValueDriver`)
- `crates/cairn-plugin-host` — Sidecar host (`CRNP` JSON-RPC 2.0 + Arrow IPC over stdio, SHA-256 verification, crash isolation)
- `crates/cairn-store` — Local SQLite metadata store (`0600`), TTL schema cache, SSH `known_hosts`, `keyring` v3 provider, redacted audit sink
- `plugins/cairn-plugin-spanner` — Independent Cloud Spanner Sidecar binary
- `apps/desktop` — Tauri v2 shell + React 19 / TypeScript strict / Tailwind CSS / Zustand / CodeMirror 6 / `@tanstack/react-virtual` / `apache-arrow`
- `scripts` — Release manifest generator (`generate-release-manifest.py`) & native Windows installer build helper (`build-windows.ps1`)

## Downloads & First-Run Demo

Stable release installers (with `SHA256SUMS.txt` and Landing Page `downloads.json` metadata) are built for Windows, macOS (Apple Silicon), and Linux via [`.github/workflows/release.yml`](.github/workflows/release.yml):

- **Windows (x64 Installer — Recommended)**: `cairn-windows-x64-setup.exe` (current-user NSIS installer, no UAC prompt) or `cairn-windows-x64.msi`
- **macOS (Apple Silicon)**: `cairn-macos-arm64.dmg`
- **Linux (x64)**: `cairn-linux-x64.deb` or portable `cairn-linux-x64.AppImage`

See [`docs/DISTRIBUTION.md`](docs/DISTRIBUTION.md) for checksum verification, unsigned OSS build instructions (SmartScreen / Gatekeeper), Landing Page `downloads.json` schema, and local Windows build steps (`.\scripts\build-windows.ps1`).

On first launch, click **"Launch Interactive Demo Database (SQLite)"** to load an offline 825-row e-commerce analytics database (`customers`, `products`, `orders`, `order_items`, `v_customer_revenue`) and 5 showcase snippets ready to explore ER Diagrams, Visual EXPLAIN, Parameterized Queries, Column Stats, Virtual Scroll, and Staged Diff Editing immediately.

## Verification Gates

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
pnpm typecheck
pnpm test
pnpm build
```
