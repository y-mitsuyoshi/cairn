import type { Messages } from "./types";

export const en: Messages = {
  "meta.title": "cairn — Fast, Native Desktop Database Client",
  "meta.description":
    "Open-source (Apache-2.0) Rust desktop client for PostgreSQL, MySQL, SQLite, MongoDB, Redis, Cloud Spanner, and more SQL and NoSQL databases. Windows, macOS, and Linux.",
  "a11y.skipToContent": "Skip to main content",
  "a11y.primaryNav": "Primary navigation",
  "a11y.languageSelect": "Select language",
  "a11y.toggleTheme": "Toggle color theme",
  "a11y.switchToDark": "Switch to dark theme",
  "a11y.switchToLight": "Switch to light theme",

  "nav.features": "Features",
  "nav.databases": "Databases",
  "nav.security": "Security",
  "nav.downloads": "Download",
  "nav.github": "GitHub",

  "hero.eyebrow": "v{version} · Apache-2.0 · Open Source",
  "hero.headline": "One fast desktop client for all your databases.",
  "hero.subtitle":
    "PostgreSQL, MySQL, SQLite, MongoDB, Redis, Cloud Spanner, and more. Built in Rust, zero telemetry, safe for production.",
  "hero.downloadFor": "Download for {os} (.{format})",
  "hero.getFromMicrosoftStore": "Get from Microsoft Store",
  "hero.directDownloadExe": "Direct .exe",
  "hero.directDownloadDmg": "Download .dmg directly",
  "hero.viewAllPlatforms": "All platforms",
  "hero.homebrew.label": "Install via Homebrew",
  "hero.homebrew.copy": "Copy",
  "hero.homebrew.copied": "Copied",
  "hero.homebrew.macUnsignedTip":
    "Homebrew automatically removes macOS quarantine so cairn opens right away. If downloading the .dmg directly, drag cairn.app to Applications and run: xattr -dr com.apple.quarantine /Applications/cairn.app (or System Settings → Privacy & Security → Open Anyway).",
  "hero.macosInstall.tabHomebrew": "Homebrew",
  "hero.macosInstall.tabCurl": "curl (No Homebrew)",
  "hero.macosInstall.recommendedBadge": "Recommended",
  "hero.macosInstall.homebrewNote":
    "Clears macOS quarantine automatically — cairn launches right away with zero warnings.",
  "hero.macosInstall.curlNote":
    "Downloads, verifies SHA-256, installs to Applications, and clears quarantine (no sudo).",
  "hero.macosInstall.inspectScript": "Inspect install.sh",
  "hero.macosInstall.firstLaunchLink": "DMG first-launch guide",
  "dmgGuide.title": "Opening cairn from .dmg on macOS",
  "dmgGuide.subtitle":
    "Because cairn is a free open-source build without paid Apple notarization, macOS pauses browser-downloaded .dmg apps on first launch only.",
  "dmgGuide.step1Title": "1. Move cairn.app to Applications",
  "dmgGuide.step1Body":
    "Open cairn-macos-arm64.dmg and drag cairn.app into your Applications folder.",
  "dmgGuide.step2Title": "2. Allow launch once (pick either option)",
  "dmgGuide.optionGuiLabel": "Without Terminal (System Settings)",
  "dmgGuide.optionGuiBody":
    "Try opening cairn once, then open System Settings → Privacy & Security, scroll down, and click Open Anyway.",
  "dmgGuide.optionCliLabel": "Or via Terminal (1 command)",
  "dmgGuide.footerNote":
    "This step is one-time only; cairn opens normally afterward. Want zero prompts? Use Homebrew or the curl installer.",
  "dmgGuide.close": "Done",
  "hero.recommended": "For your OS",
  "hero.versionLabel": "Version {version}",
  "hero.sizePending": "Installer ready at release",
  "hero.copySha256": "Copy SHA-256",
  "hero.copied": "Copied",
  "hero.checksumsLink": "SHA256SUMS.txt",
  "hero.checksumsPending": "Verified via SHA256SUMS.txt",
  "hero.allPlatformsTitle": "Downloads",
  "hero.downloadsSubtitle": "Direct installers for Windows, macOS, and Linux with SHA-256 checksums.",
  "hero.platform.winStore": "Windows (Microsoft Store)",
  "hero.platform.winStoreSub": "Windows 10 / 11 · Signed by Microsoft, automatic updates",
  "hero.platform.winStoreAction": "Open Store",
  "hero.platform.winExe": "Windows Installer (.exe)",
  "hero.platform.winMsi": "Windows Enterprise (.msi)",
  "hero.platform.macDmg": "macOS Apple Silicon (.dmg)",
  "hero.platform.linuxDeb": "Debian / Ubuntu (.deb)",
  "hero.platform.linuxAppImage": "Linux Portable (.AppImage)",
  "hero.platform.checksums": "SHA256SUMS.txt",
  "hero.platform.winExeSub": "x64 NSIS · Per-user, no admin prompt",
  "hero.platform.winMsiSub": "x64 MSI · Per-machine deployment",
  "hero.platform.macDmgSub": "arm64 · macOS 12+",
  "hero.platform.linuxDebSub": "x64 · Ubuntu 22.04+ / Debian 12+",
  "hero.platform.linuxAppImageSub": "x64 · Single portable binary",
  "hero.platform.checksumsSub": "Full SHA-256 digest list",

  "preview.tabSql": "SQL & Grid",
  "preview.tabEr": "ER Diagram",
  "preview.tabNosql": "Document & KV",
  "preview.badgeProd": "PROD",
  "preview.badgeReadOnly": "READ-ONLY",
  "preview.schemaTitle": "public",
  "preview.explainTitle": "EXPLAIN Plan",
  "preview.explainNode": "Index Scan · orders_created_at_idx",
  "preview.explainMeta": "cost 0.42..18.60 · 500 rows",
  "preview.erSummary": "4 tables · 3 foreign keys · Drag, zoom & export SVG / Mermaid",
  "preview.nosqlScanNote": "Cursor SCAN (COUNT 100) · automatic KEYS * blocked",
  "preview.statusRows": "500 rows · 4.2 ms · Arrow IPC",
  "preview.statusEngine": "PostgreSQL 16 · rustls",

  "features.title": "Everything you actually use, none of the bloat.",
  "features.subtitle":
    "Inspect schemas, edit rows safely, read query plans, and switch between SQL and NoSQL in one lightweight window.",
  "features.stageEdit.title": "Stage edits, review the SQL diff first",
  "features.stageEdit.body":
    "Edit cells inline or in a vertical Row Form. Nothing hits the database until you review the exact SQL or JSON diff and commit in a single transaction.",
  "features.stageEdit.badge": "Transactional Diff",
  "features.queryExplain.title": "Interactive ER diagrams and Visual EXPLAIN",
  "features.queryExplain.body":
    "Explore foreign-key relationships on a draggable crow's-foot canvas, export SVG or Mermaid, and spot full table scans directly inside Visual EXPLAIN.",
  "features.queryExplain.badge": "Schema & Plan",
  "features.cloudIam.title": "Cloud Native IAM & Cloud Explorer",
  "features.cloudIam.body":
    "Discover and connect to cloud databases in one click without static passwords. Reads AWS ~/.aws/config, AWS SSO, and RDS/Aurora IAM tokens, auto-refreshes GCP ADC and Cloud SQL IAM, and signs in with Microsoft Entra ID (OAuth2 / Device Code). Strictly blocked in Air-Gapped mode.",
  "features.cloudIam.badge": "Cloud IAM & Explorer",
  "features.gridInsights.title": "Data Grid & Insights",
  "features.gridInsights.body":
    "Jump across foreign keys, transpose wide rows, inspect records in Single-Record Inspector, and view live Sum/Avg/Min/Max or Result Set Diff. Build joins with Visual Query Builder, load or seed tables via Import Wizard & Mock Data Generator, plot charts, and export .xlsx or Markdown.",
  "features.schemaSql.title": "Schema Diff & SQL Intelligence",
  "features.schemaSql.body":
    "Compare schemas to generate migration DDL and inspect Views, Routines, and Triggers. Write faster with real-time SQL diagnostics (Expand *, :param binding, Ctrl+Click), Live Templates, DB-wide search, and native .xlsx, Markdown, CSV, or SQL export.",
  "features.multiTab.title": "Console workflow, Notebook & Local History",
  "features.multiTab.body":
    "Run exact scopes with Smart Run, switch Auto/Manual Tx, mix SQL and notes in Notebook mode, and recover edits from Local History. Track live queries in Session Activity Monitor across color-tagged multi-DB tabs, built-in SSH tunnels, and Cmd/Ctrl+K.",
  "features.nosql.title": "Real NoSQL tooling",
  "features.nosql.body":
    "Toggle MongoDB between JSON Tree and flat table views, browse Redis/Valkey via safe cursor SCAN trees, and query DynamoDB, Elasticsearch, or CouchDB.",
  "features.updates.title": "Quiet in-app updates & offline mode",
  "features.updates.body":
    "Get notified right inside the app when a new version ships with Ed25519 signature checks, or cut all external traffic in one click with Air-Gapped mode.",
  "features.aiByok.title": "Built-in MCP Server & optional BYOK AI",
  "features.aiByok.body":
    "Connect Antigravity, Gemini, Claude, ChatGPT, or any standard MCP client via stdio or 127.0.0.1 Streamable HTTP (Read-Only enforced by default, zero telemetry). Also includes optional BYOK inline diff editing (Cmd/Ctrl+I), Index Advisor, and Migration Review under permission guardrails (0 rows sent; keys stay in OS keychain).",

  "databases.title": "SQL, NoSQL, and cloud — native Rust drivers.",
  "databases.subtitle":
    "No Java runtime, no JDBC driver hunts. Cloud Spanner runs in an isolated sidecar.",
  "databases.filterAll": "All",
  "databases.group.relational": "Relational SQL",
  "databases.group.analytical": "Analytical",
  "databases.group.document": "Document & Search",
  "databases.group.keyValue": "Key-Value",
  "databases.note.spanner": "Cloud Spanner runs via an isolated JSON-RPC + Arrow IPC sidecar.",
  "databases.note.redis": "Redis and Valkey always use cursor SCAN; automatic KEYS * is disabled.",

  "security.title": "Safe enough for production.",
  "security.subtitle": "Built from day one to prevent accidental writes and credential leaks.",
  "security.item.rustls.title": "Pure Rust TLS (rustls)",
  "security.item.rustls.body":
    "Every driver, HTTP client, and SSH tunnel uses rustls with zero OpenSSL dependency.",
  "security.item.keychain.title": "OS Keychain only",
  "security.item.keychain.body":
    "Passwords, API tokens, and SSH keys live in your OS secret store — never in SQLite or config files.",
  "security.item.guardrails.title": "Real Read-Only & confirmation guards",
  "security.item.guardrails.body":
    "Production connections enforce database-level read-only sessions and confirm destructive queries before execution.",
  "security.item.offline.title": "Zero telemetry & Air-Gapped MDM",
  "security.item.offline.body":
    "No analytics, no crash beacons, one-click Air-Gapped mode, and read-only enterprise policy files.",
  "security.verify.title": "Verify checksum",
  "security.verify.subtitle": "Compare your downloaded installer against SHA256SUMS.txt.",
  "security.verify.tabWindows": "Windows (PowerShell)",
  "security.verify.tabMacos": "macOS",
  "security.verify.tabLinux": "Linux",
  "security.verify.copyCommand": "Copy",
  "security.verify.unsignedNote":
    "Unsigned OSS builds: on Windows SmartScreen pick More info -> Run anyway; on macOS run xattr -dr com.apple.quarantine /Applications/cairn.app after moving to Applications.",

  "footer.license": "Apache-2.0",
  "footer.github": "GitHub",
  "footer.releaseNotes": "Releases",
  "footer.checksums": "SHA256SUMS.txt",
  "footer.codeSigningPolicy": "Code Signing Policy",
  "footer.privacyPolicy": "Privacy Policy",
  "footer.trademarks": "Trademarks",
  "footer.trademarkNotice":
    "All third-party database, cloud, and AI provider names are trademarks of their respective owners. cairn is an independent Apache-2.0 open-source project and is not affiliated with or endorsed by them.",
};
