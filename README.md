# cairn

Cross-platform (Windows / macOS / Linux), high-performance, high-security **Apache-2.0 open-core** multi-paradigm database client built with **Tauri v2**, **Rust**, **Apache Arrow IPC**, and **React 19 / TypeScript**.

## Supported Databases

`cairn` treats three database paradigms as first-class citizens without forcing NoSQL stores into flat relational grids:

1. **Relational & Analytical SQL (`RelationalDriver`)**:
   - **PostgreSQL**, **CockroachDB**, **Amazon Redshift** (`tokio-postgres` + Pure Rust `rustls`)
   - **MySQL**, **MariaDB**, **TiDB** (`mysql_async` + Pure Rust `rustls`, with TiDB dialect awareness)
   - **SQLite** (`rusqlite` `bundled`, `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only` + `SQLITE_LIMIT_ATTACHED = 0`) & **DuckDB**
   - **LibSQL / Turso**, **SQL Server (TDS 7.4/8.0)**, **ClickHouse**, **Google BigQuery**, **Snowflake**, **Amazon Athena**, **Oracle (ORDS / REST)**, **Apache Cassandra / ScyllaDB (CQL v4)**
   - **Google Cloud Spanner** (out-of-process Sidecar plugin `plugins/cairn-plugin-spanner` over `CRNP` JSON-RPC 2.0 + Arrow IPC stdio framing, GoogleSQL & PostgreSQL dialects, Stale Read, Interleaved Tables)
2. **Document & Search (`DocumentDriver`)**:
   - **MongoDB** (`mongodb >= 3.10.2`, `rustls-tls`, Extended JSON -> `0600` NDJSON spill pager, `maxTimeMS` + `killOp` cancellation, JSON Tree / Flatten Table view)
   - **Elasticsearch / OpenSearch**, **Amazon DynamoDB** (AWS SigV4), **Azure Cosmos DB**, **Google Cloud Firestore**, **Apache CouchDB**
3. **Key-Value & Cache (`KeyValueDriver`)**:
   - **Redis / Valkey** (`redis >= 1.7`, `rustls`, Standalone / Cluster / Sentinel, cursor-based `SCAN` enforced with clamped `COUNT`, `KEYS *` auto-execution structurally forbidden, virtual prefix tree browser & CLI)
   - **Memcached**

## Key Features

- **Multi-Connection Tabs & Workspace Modes**: Switch cleanly across `Content`, `Structure`, `Relations`, `Table Info`, **`ER Diagram`**, and `Query` views with color tags, favorites, folders, and 4 languages (`en`, `ja`, `zh-CN`, `es`) in Warm Cairn Light & Dark themes.
- **Graphical Interactive ER Diagram**: Draggable table nodes, FK topological auto-layout, crow's-foot cardinality (`1:1`, `1:N`, `0..N`), zoom/pan + interactive minimap, 1-hop relationship focus inspector, and standalone **SVG / PNG / Mermaid (`erDiagram`)** export.
- **High-Speed Virtual Grid & Safe Staged Editing**: 60fps Arrow-backed virtual scroll, vertical Row Form, Quick Look, inline diff staging with transactional SQL/JSON preview, Visual EXPLAIN plan tree, Schema & Data Diff, and streaming CSV/JSON/SQL export & import.
- **Built-in Open-Standard MCP Server**: Expose read-only schema introspection, object DDL, `EXPLAIN`, schema diff, and strictly read-only SQL queries to **Antigravity**, **Gemini CLI**, **Claude Desktop / Claude Code**, **ChatGPT**, or any standard MCP client over `stdio` or `127.0.0.1` Streamable HTTP.
- **Non-Intrusive In-App Updates & Cloudflare Landing Page**: Background update checks (strictly disabled in Air-Gapped mode), status bar badges, non-intrusive toast notifications, Ed25519 signature verification (`requireSignedVersion = true`), and a 4-language Cloudflare Workers LP & release proxy in `apps/web/`.

## Built-in MCP Server (`stdio` & Streamable HTTP)

`cairn` ships with a built-in, vendor-agnostic **Model Context Protocol (MCP)** server (`crates/cairn-mcp`) that works with **Antigravity, Gemini CLI, Claude Desktop, Claude Code, ChatGPT, and any standard MCP client**:

- **Read-Only Enforced & Local-Only**: Every MCP tool validates read-only safety via `SqlLexer` + `PreExecutionPolicy` and opens database sessions in true Read-Only mode. Production profiles are excluded by default unless explicitly opted in. Streamable HTTP is **OFF by default**, binds strictly to `127.0.0.1`, validates `Origin`, and requires an ephemeral in-memory Bearer token.
- **Standard `mcpServers` JSON (`stdio` — Antigravity / Gemini CLI / Claude Desktop)**:

```json
{
  "mcpServers": {
    "cairn": {
      "command": "cairn",
      "args": ["--mcp-stdio"]
    }
  }
}
```

- **CLI (`--mcp-stdio` — Claude Code / Gemini CLI / terminal clients)**:

```bash
cairn --mcp-stdio
```

- **Streamable HTTP (ChatGPT / HTTP MCP clients)**: Open **Tools -> MCP Server** (or `Cmd/Ctrl + K` -> `MCP Server`), allowlist profiles, click **Start Server**, and connect to `http://127.0.0.1:47321/mcp` with `Authorization: Bearer <token>`.

## Security, Privacy & Code Signing

- **Apache-2.0 Open Core**: Extensible via in-process DI traits (`CredentialProvider`, `PreExecutionPolicy`, `AuditSink`) and crash-isolated out-of-process Sidecar plugins (`cairn-plugin-host`).
- **Pure Rust TLS**: Standardized on `rustls` (`brotli` disabled); C `openssl` and `sqlx` are strictly prohibited via `deny.toml`.
- **Secret Isolation & Zero Telemetry**: Secrets live exclusively in OS Keychain (`keyring` v3) via `SecretString` (zeroized on drop); logs, errors, and local query history pass through `Redactor`. See [`PRIVACY.md`](PRIVACY.md).
- **Production Guardrails**: Environment tags (`Production` / `Staging` / `Development`), True Read-Only DB sessions, `PreExecutionPolicy` confirmation gates, SSH `known_hosts` MITM fingerprint verification (`russh >= 0.65`), strict CSP, minimal Tauri Capabilities (`["core:default"]`), and fail-closed Air-Gapped enterprise policy support.
- **Code Signing Policy**: Release signing governance and verification rules are documented in [`CODE_SIGNING_POLICY.md`](CODE_SIGNING_POLICY.md).

## Repository Layout

- `crates/cairn-core` — Core traits, DI hooks, SQL Lexer, DDL/Explain/Diff engine, Arrow IPC & NDJSON spill pagers, `http-tls` (`rustls`), `SecretString` / `Redactor`
- `crates/cairn-mcp` — Built-in open-standard MCP server (`stdio` + `127.0.0.1` Streamable HTTP, Read-Only enforced tools/resources/prompts, Bearer auth, redacted audit log)
- `crates/cairn-drivers-sql` — Relational & analytical drivers (PostgreSQL, CockroachDB, Redshift, MySQL/MariaDB/TiDB, SQLite, LibSQL, ClickHouse, BigQuery, Cassandra, SQL Server) + `russh` SSH tunnel
- `crates/cairn-drivers-nosql` — MongoDB, Elasticsearch/OpenSearch, DynamoDB, CouchDB, Redis/Valkey, Memcached
- `crates/cairn-plugin-host` — Sidecar host (`CRNP` JSON-RPC 2.0 + Arrow IPC over stdio, SHA-256 verification, crash isolation)
- `crates/cairn-store` — Local SQLite metadata store (`0600`), TTL schema cache, saved queries, SSH `known_hosts`, `keyring` v3 provider, redacted audit sink
- `plugins/cairn-plugin-spanner` — Independent Cloud Spanner Sidecar binary
- `apps/desktop` — Tauri v2 shell + React 19 / TypeScript strict / Tailwind CSS / Zustand / CodeMirror 6 / `@tanstack/react-virtual` / `apache-arrow`
- `apps/web` — 4-language Cloudflare Workers landing page, instant release download proxy (`/download/:filename`), and Tauri v2 updater feed (`/api/updater/...`, `/latest.json`)
- `scripts` — Release manifest generator (`generate-release-manifest.py`), Cloudflare R2 publisher (`publish-cloudflare-release.sh`), updater key setup (`setup-updater-keys.sh`), and Windows build helper (`build-windows.ps1`)

## Downloads & First-Run Demo

Stable release installers (with `SHA256SUMS.txt` and Landing Page `downloads.json` metadata) are published for Windows, macOS (Apple Silicon), and Linux via [`.github/workflows/release.yml`](.github/workflows/release.yml):

- **Windows (x64 Installer — Recommended)**: `cairn-windows-x64-setup.exe` (current-user NSIS installer, no UAC prompt) or `cairn-windows-x64.msi`
- **macOS (Apple Silicon)**: `brew install --cask y-mitsuyoshi/cairn/cairn` (automatically removes `com.apple.quarantine`), or direct `cairn-macos-arm64.dmg` (drag `cairn.app` to Applications and run `xattr -dr com.apple.quarantine /Applications/cairn.app` once)
- **Linux (x64)**: `cairn-linux-x64.deb` or portable `cairn-linux-x64.AppImage`

See [`docs/DISTRIBUTION.md`](docs/DISTRIBUTION.md) for checksum verification, SignPath Foundation Windows signing setup, Cloudflare LP/Worker deployment, and local build steps.

On first launch, click **"Launch Interactive Demo Database (SQLite)"** to load an offline 825-row e-commerce analytics database (`customers`, `products`, `orders`, `order_items`, `v_customer_revenue`) and explore the Graphical ER Diagram, Visual EXPLAIN, Parameterized Queries, Column Stats, Virtual Scroll, and Staged Diff Editing immediately.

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

## License & Trademarks

- **License**: `cairn` is licensed under the **Apache License, Version 2.0**. See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE).
- **Clean-Room & Open Standards**: Built-in drivers, protocol codecs, and exporters are independent clean-room implementations against publicly documented wire protocols, REST APIs, and open standards with zero proprietary vendor SDKs. See [`NOTICE`](NOTICE).
- **Trademarks & Non-Affiliation**: All third-party database, cloud, and AI provider names are trademarks of their respective owners. `cairn` is an independent open-source project and is not affiliated with, endorsed by, or sponsored by any third-party vendor. See [`TRADEMARKS.md`](TRADEMARKS.md).
- **Privacy**: Zero telemetry, OS keychain secret isolation, and fail-closed Air-Gapped offline mode. See [`PRIVACY.md`](PRIVACY.md).
