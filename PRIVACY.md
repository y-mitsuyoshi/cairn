# Privacy Policy — cairn

**Effective Date**: 2026-12-13

`cairn` is an open-source (Apache-2.0) local desktop database client designed around a strict **Zero Telemetry** architecture.

---

## 1. No Data Collection or Telemetry

- `cairn` **does not** collect, store, or transmit analytics, usage telemetry, crash dumps, query text, database schemas, table data, or personal information to the project maintainers or any third party.
- There is no user account, cloud sync service, or advertising SDK in the desktop application or landing page.

---

## 2. Local Storage & Secret Isolation

- Non-secret connection profiles, cached schema metadata, saved queries, redacted query history, and preferences are stored strictly locally on your device inside a restricted SQLite database (`0600` on Unix / owner-only ACL on Windows).
- Passwords, API tokens, cloud credentials, and SSH private keys are **never** written to SQLite or configuration files; they are stored exclusively in your operating system's native secret store (Windows Credential Manager, macOS Keychain, or Linux Secret Service).
- Large query results temporarily spill to local `0600` Apache Arrow IPC / NDJSON files and are deleted automatically when tabs close or the application exits.

---

## 3. Network Connections

`cairn` initiates network connections **only** in the following user-controlled situations:

1. **Database & SSH Connections**: Direct connections to the database servers, cloud database endpoints, or SSH bastions explicitly configured by you.
2. **Optional AI Assistant Requests (BYOK)**: If you configure an AI provider API key (stored exclusively in your OS secret store) and explicitly invoke an AI action, `cairn` sends only the user-approved prompt and schema context directly to your configured provider endpoint. In Air-Gapped mode, remote AI endpoints are blocked and only local loopback endpoints (`localhost` / `127.0.0.1` / `[::1]`) are permitted.
3. **Optional Update Checks**: When Air-Gapped mode is disabled and automatic update checks are enabled, `cairn` fetches release metadata (`downloads.json` / `latest.json`) over HTTPS from the official release endpoint (or your configured self-hosted HTTPS update feed). No device identifiers, cookies, or telemetry headers are sent.
4. **Air-Gapped Offline Mode**: Enabling **Air-Gapped** mode in settings (or via a read-only enterprise MDM `policy.json`) blocks all non-target external network traffic, including update checks and remote AI endpoints.

---

## 4. Landing Page (`apps/web`)

The `cairn` download landing page uses no third-party tracking scripts, cookies, or analytics beacons. Language and light/dark theme preferences are stored solely in your browser's `localStorage`.

---

## 5. Contact

Questions or privacy reports can be filed via GitHub Issues or Security Advisories at https://github.com/y-mitsuyoshi/cairn.
