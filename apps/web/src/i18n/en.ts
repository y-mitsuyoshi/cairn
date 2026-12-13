import type { Messages } from "./types";

export const en: Messages = {
  "meta.title": "cairn — Native desktop client for 20 databases",
  "meta.description":
    "Open-source native Rust desktop client for 20 relational, analytical, document, and key-value databases. Apache-2.0, Windows, macOS, and Linux.",
  "a11y.skipToContent": "Skip to main content",
  "a11y.primaryNav": "Primary navigation",
  "a11y.languageSelect": "Select language",
  "a11y.toggleTheme": "Toggle color theme",
  "a11y.switchToDark": "Switch to dark theme",
  "a11y.switchToLight": "Switch to light theme",

  "nav.features": "Features",
  "nav.databases": "Databases",
  "nav.security": "Security",
  "nav.downloads": "Downloads",
  "nav.github": "GitHub",

  "hero.eyebrow": "v{version} · Apache-2.0 · Windows · macOS · Linux",
  "hero.headline": "One calm desktop client for twenty databases.",
  "hero.subtitle":
    "A native Rust desktop client for relational, analytical, document, and key-value stores — built with Apache Arrow, zero telemetry, and explicit production guardrails.",
  "hero.downloadFor": "Download for {os} (.{format})",
  "hero.viewAllPlatforms": "All platforms",
  "hero.recommended": "Recommended",
  "hero.versionLabel": "Version {version}",
  "hero.sizePending": "Installer ready on release",
  "hero.copySha256": "Copy SHA-256",
  "hero.copied": "Copied",
  "hero.checksumsLink": "SHA256SUMS.txt",
  "hero.checksumsPending": "Published with release checksums",
  "hero.allPlatformsTitle": "All platforms",
  "hero.platform.winExe": "Windows .exe",
  "hero.platform.winMsi": "Windows .msi",
  "hero.platform.macDmg": "macOS .dmg",
  "hero.platform.linuxDeb": "Linux .deb",
  "hero.platform.linuxAppImage": "Linux .AppImage",
  "hero.platform.checksums": "SHA256SUMS.txt",
  "hero.platform.winExeSub": "x64 NSIS · Per-user",
  "hero.platform.winMsiSub": "x64 MSI · Enterprise",
  "hero.platform.macDmgSub": "Apple Silicon (arm64)",
  "hero.platform.linuxDebSub": "Debian / Ubuntu x64",
  "hero.platform.linuxAppImageSub": "Portable x64",
  "hero.platform.checksumsSub": "SHA-256 manifest",

  "preview.badgeProd": "PRODUCTION",
  "preview.badgeReadOnly": "READ-ONLY",
  "preview.schemaTitle": "public",
  "preview.explainTitle": "Visual EXPLAIN",
  "preview.explainNode": "Index Scan on orders_created_at_idx",
  "preview.explainMeta": "cost 0.42..18.60 · est. 500 rows",
  "preview.statusRows": "500 rows · 4.2 ms · Arrow IPC",
  "preview.statusEngine": "PostgreSQL 16 · TLS (rustls)",

  "features.eyebrow": "Capabilities",
  "features.title": "Built for daily database work.",
  "features.subtitle":
    "Focused tools for inspecting schemas, editing records safely, and querying across SQL and NoSQL without switching apps.",
  "features.multiTab.title": "Multi-Database Tabs & Quick Switch",
  "features.multiTab.body":
    "Keep up to 20 engines open side by side with environment color tags, favorites, folders, and integrated russh SSH tunnels.",
  "features.stageEdit.title": "Browse, Edit & Stage Safely",
  "features.stageEdit.body":
    "Scroll smoothly through large Apache Arrow result grids or vertical Row Forms, stage inline edits, and review transactional SQL or JSON diffs before committing.",
  "features.queryExplain.title": "Query, Explain & Visualize",
  "features.queryExplain.body":
    "Write SQL with CodeMirror 6 autocomplete, live diagnostics, and :param bindings. Inspect Visual EXPLAIN trees, interactive ER diagrams, and schema or data diffs.",
  "features.nosql.title": "NoSQL as First-Class Citizens",
  "features.nosql.body":
    "Work with MongoDB via JSON Tree, Flatten Table, and Aggregation pipelines; browse Redis and Valkey with safe SCAN prefix trees and CLI, plus DynamoDB, Elasticsearch, CouchDB, and Memcached.",
  "features.updates.title": "Built-In Updates & Offline Ready",
  "features.updates.body":
    "Receive quiet in-app update notifications with Ed25519 signature verification when signed, or lock the client into Air-Gapped offline mode in one click.",
  "features.native.title": "Fast & Lightweight Native Core",
  "features.native.body":
    "Pure Rust backend with Apache Arrow binary IPC paging and zero background telemetry. Licensed under Apache-2.0 for personal and commercial use.",

  "databases.eyebrow": "Supported engines",
  "databases.title": "20 databases, one consistent workflow.",
  "databases.subtitle":
    "Direct native drivers compiled into Rust, plus an isolated stdio sidecar for Cloud Spanner.",
  "databases.group.relational": "Relational SQL",
  "databases.group.analytical": "Analytical & Distributed",
  "databases.group.document": "Document & Search",
  "databases.group.keyValue": "Key-Value & Cache",
  "databases.note.spanner": "Cloud Spanner runs via an isolated JSON-RPC + Arrow IPC sidecar.",
  "databases.note.redis":
    "Redis and Valkey browsing enforces cursor-based SCAN; automatic KEYS * is structurally disabled.",

  "security.eyebrow": "Security & verification",
  "security.title": "Verifiable by construction.",
  "security.subtitle":
    "Designed for engineers who connect to sensitive production systems and regulated environments.",
  "security.item.rustls.title": "Pure Rust rustls TLS",
  "security.item.rustls.body":
    "All database drivers, HTTP clients, and SSH tunnels standardize on rustls with zero OpenSSL dependency.",
  "security.item.keychain.title": "OS Keychain Secret Separation",
  "security.item.keychain.body":
    "Passwords, API tokens, and SSH keys live in Windows Credential Manager, macOS Keychain, or Linux Secret Service — never in local SQLite.",
  "security.item.guardrails.title": "Production Read-Only & Guardrails",
  "security.item.guardrails.body":
    "Production tags enforce real Read-Only connections and PreExecutionPolicy confirmation before writes or destructive DDL.",
  "security.item.offline.title": "Zero Telemetry & Air-Gapped MDM",
  "security.item.offline.body":
    "No analytics, no crash beacons, one-click Air-Gapped offline mode, and fail-closed read-only enterprise policy overrides.",
  "security.verify.title": "Verify your download",
  "security.verify.subtitle":
    "Compare the installer SHA-256 digest against SHA256SUMS.txt before running.",
  "security.verify.tabWindows": "Windows (PowerShell)",
  "security.verify.tabMacos": "macOS",
  "security.verify.tabLinux": "Linux",
  "security.verify.copyCommand": "Copy command",
  "security.verify.unsignedNote":
    "Unsigned open-source builds: on Windows SmartScreen choose More info -> Run anyway; on macOS run xattr -cr /Applications/cairn.app after dragging to Applications.",

  "footer.license": "Apache-2.0",
  "footer.github": "GitHub",
  "footer.releaseNotes": "Release Notes",
  "footer.checksums": "SHA256SUMS.txt",
  "footer.codeSigningPolicy": "Code Signing Policy",
  "footer.privacyPolicy": "Privacy Policy",
};
