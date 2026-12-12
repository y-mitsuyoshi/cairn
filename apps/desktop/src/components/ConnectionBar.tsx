import { useState } from "react";

import type { EngineId, EnvironmentTag } from "../ipc/client";
import {
  type RedisTopologyMode,
  type SpannerDialect,
  useSessionStore,
} from "../store/sessionStore";

const ENV_BADGE_STYLES: Record<EnvironmentTag, string> = {
  development: "bg-emerald-500/15 text-emerald-300 border-emerald-500/40",
  staging: "bg-amber-500/15 text-amber-300 border-amber-500/40",
  production: "bg-red-500/20 text-red-200 border-red-500/60",
};

const ENGINE_OPTIONS: ReadonlyArray<{ id: EngineId; label: string }> = [
  { id: "sqlite", label: "SQLite" },
  { id: "postgres", label: "PostgreSQL" },
  { id: "mysql", label: "MySQL" },
  { id: "maria_db", label: "MariaDB" },
  { id: "ti_db", label: "TiDB" },
  { id: "cloud_spanner", label: "Cloud Spanner" },
  { id: "mongo_db", label: "MongoDB" },
  { id: "redis", label: "Redis" },
  { id: "valkey", label: "Valkey" },
];

export interface ConnectionBarProps {
  store?: typeof useSessionStore | undefined;
}

export function ConnectionBar({ store = useSessionStore }: ConnectionBarProps) {
  const engine = store((s) => s.engine);
  const filePath = store((s) => s.filePath);
  const environment = store((s) => s.environment);
  const readOnly = store((s) => s.readOnly);
  const host = store((s) => s.host);
  const port = store((s) => s.port);
  const database = store((s) => s.database);
  const username = store((s) => s.username);
  const password = store((s) => s.password);
  const tlsEnabled = store((s) => s.tlsEnabled);
  const tlsAcceptInvalidCerts = store((s) => s.tlsAcceptInvalidCerts);
  const tlsCaCertPem = store((s) => s.tlsCaCertPem);
  const tlsClientCertPem = store((s) => s.tlsClientCertPem);
  const tlsClientKeyPem = store((s) => s.tlsClientKeyPem);
  const sshEnabled = store((s) => s.sshEnabled);
  const sshHost = store((s) => s.sshHost);
  const sshPort = store((s) => s.sshPort);
  const sshUsername = store((s) => s.sshUsername);
  const sshPassword = store((s) => s.sshPassword);
  const sshPrivateKeyPem = store((s) => s.sshPrivateKeyPem);
  const sshPassphrase = store((s) => s.sshPassphrase);
  const sshTrustOnFirstUse = store((s) => s.sshTrustOnFirstUse);
  const spannerProjectId = store((s) => s.spannerProjectId);
  const spannerInstanceId = store((s) => s.spannerInstanceId);
  const spannerDatabaseId = store((s) => s.spannerDatabaseId);
  const spannerDialect = store((s) => s.spannerDialect);
  const spannerStaleReadSecs = store((s) => s.spannerStaleReadSecs);
  const spannerEmulatorHost = store((s) => s.spannerEmulatorHost);
  const spannerBinaryPath = store((s) => s.spannerBinaryPath);
  const mongoUri = store((s) => s.mongoUri);
  const mongoDefaultDatabase = store((s) => s.mongoDefaultDatabase);
  const mongoPreferSecondaryRead = store((s) => s.mongoPreferSecondaryRead);
  const mongoMaxTimeMs = store((s) => s.mongoMaxTimeMs);
  const redisTopologyMode = store((s) => s.redisTopologyMode);
  const redisUrl = store((s) => s.redisUrl);
  const redisNodes = store((s) => s.redisNodes);
  const redisSentinelServiceName = store((s) => s.redisSentinelServiceName);
  const redisUsername = store((s) => s.redisUsername);
  const redisPassword = store((s) => s.redisPassword);
  const redisTlsEnabled = store((s) => s.redisTlsEnabled);

  const profiles = store((s) => s.profiles);
  const selectedProfileId = store((s) => s.selectedProfileId);
  const profileName = store((s) => s.profileName);
  const appSettings = store((s) => s.appSettings);
  const securityPolicy = store((s) => s.securityPolicy);

  const connection = store((s) => s.connection);
  const isConnecting = store((s) => s.isConnecting);

  const setEngine = store((s) => s.setEngine);
  const setFilePath = store((s) => s.setFilePath);
  const setEnvironment = store((s) => s.setEnvironment);
  const setReadOnly = store((s) => s.setReadOnly);
  const setProfileName = store((s) => s.setProfileName);
  const updateConnectionForm = store((s) => s.updateConnectionForm);
  const connect = store((s) => s.connect);
  const disconnect = store((s) => s.disconnect);
  const saveCurrentProfile = store((s) => s.saveCurrentProfile);
  const selectProfile = store((s) => s.selectProfile);
  const clearSelectedProfile = store((s) => s.clearSelectedProfile);
  const deleteProfile = store((s) => s.deleteProfile);
  const toggleAirGapped = store((s) => s.toggleAirGapped);

  const [panelOpen, setPanelOpen] = useState(false);

  const activeEnv = connection?.environment ?? environment;
  const isProd = activeEnv === "production";
  const isEnterpriseAirGapLocked = Boolean(securityPolicy?.managedByEnterprisePolicy);
  const effectiveAirGapped = securityPolicy?.airGapped ?? appSettings.air_gapped;

  const isSqlNetwork =
    engine === "postgres" || engine === "mysql" || engine === "maria_db" || engine === "ti_db";
  const isKvEngine = engine === "redis" || engine === "valkey";

  const targetSummary = (() => {
    switch (engine) {
      case "sqlite":
        return filePath || ":memory:";
      case "cloud_spanner":
        return spannerProjectId
          ? `${spannerProjectId}/${spannerInstanceId || "?"}/${spannerDatabaseId || "?"}`
          : "Configure Spanner project/instance/database";
      case "mongo_db":
        return `${mongoDefaultDatabase || "admin"} @ ${mongoUri}`;
      case "redis":
      case "valkey":
        return redisTopologyMode === "standalone"
          ? redisUrl
          : `${redisTopologyMode}: ${redisNodes || "configure nodes"}`;
      default:
        return `${host || "127.0.0.1"}:${port || ""}/${database || ""}`;
    }
  })();

  const engineLabel = ENGINE_OPTIONS.find((opt) => opt.id === engine)?.label ?? engine;

  return (
    <div className="border-b border-slate-800">
      <header
        className={`flex flex-wrap items-center gap-2.5 px-4 py-2 text-sm ${
          isProd ? "border-b border-red-500/60 bg-red-950/30" : "bg-slate-900/90"
        }`}
      >
        <div className="flex items-center gap-2 font-semibold tracking-tight text-slate-100">
          <span className="inline-block h-2.5 w-2.5 rounded-full bg-emerald-400" />
          <span>cairn</span>
        </div>

        <span
          className={`rounded border px-2 py-0.5 text-xs font-semibold uppercase tracking-wide ${ENV_BADGE_STYLES[activeEnv]}`}
        >
          {activeEnv}
        </span>

        <select
          aria-label="Database engine"
          value={engine}
          onChange={(e) => {
            const next = e.target.value as EngineId;
            setEngine(next);
            if (next !== "sqlite") {
              setPanelOpen(true);
            }
          }}
          className="rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs font-medium text-slate-100 focus:border-emerald-500 focus:outline-none"
        >
          {ENGINE_OPTIONS.map((opt) => (
            <option key={opt.id} value={opt.id}>
              {opt.label}
            </option>
          ))}
        </select>

        {engine === "sqlite" ? (
          <input
            type="text"
            aria-label="SQLite path"
            value={filePath}
            onChange={(e) => setFilePath(e.target.value)}
            placeholder=":memory: or /path/to/database.db"
            className="min-w-48 flex-1 rounded border border-slate-700 bg-slate-950 px-2.5 py-1 font-mono text-xs text-slate-100 placeholder:text-slate-500 focus:border-emerald-500 focus:outline-none"
          />
        ) : (
          <button
            type="button"
            onClick={() => setPanelOpen((prev) => !prev)}
            className="min-w-48 flex-1 truncate rounded border border-slate-700 bg-slate-950 px-2.5 py-1 text-left font-mono text-xs text-slate-300 hover:border-emerald-500/70"
            title="Click to configure connection parameters"
          >
            {targetSummary}
          </button>
        )}

        <select
          aria-label="Environment tag"
          value={environment}
          onChange={(e) => setEnvironment(e.target.value as EnvironmentTag)}
          className="rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-200 focus:border-emerald-500 focus:outline-none"
        >
          <option value="development">Development</option>
          <option value="staging">Staging</option>
          <option value="production">Production</option>
        </select>

        <label className="flex cursor-pointer items-center gap-1.5 text-xs text-slate-300">
          <input
            type="checkbox"
            aria-label="Read-Only"
            checked={readOnly}
            onChange={(e) => setReadOnly(e.target.checked)}
            className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 accent-emerald-500"
          />
          <span>Read-Only</span>
        </label>

        <label
          className={`flex items-center gap-1.5 text-xs ${
            isEnterpriseAirGapLocked ? "cursor-not-allowed text-amber-300" : "cursor-pointer text-slate-300"
          }`}
          title={
            isEnterpriseAirGapLocked
              ? "Air-Gapped posture is enforced by enterprise policy"
              : "Block non-target external traffic and auto-updater"
          }
        >
          <input
            type="checkbox"
            aria-label="Air-Gapped"
            checked={effectiveAirGapped}
            disabled={isEnterpriseAirGapLocked}
            onChange={(e) => void toggleAirGapped(e.target.checked)}
            className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 accent-amber-500 disabled:opacity-60"
          />
          <span>Air-Gapped</span>
          {isEnterpriseAirGapLocked ? (
            <span className="rounded bg-amber-500/20 px-1 py-0.5 text-[10px] font-semibold text-amber-200">
              Policy
            </span>
          ) : null}
        </label>

        <button
          type="button"
          aria-expanded={panelOpen}
          onClick={() => setPanelOpen((prev) => !prev)}
          className="rounded border border-slate-700 bg-slate-800/80 px-2.5 py-1 text-xs font-medium text-slate-200 hover:bg-slate-700"
        >
          {panelOpen ? "Hide Config" : `Profiles & Config (${profiles.length})`}
        </button>

        {connection ? (
          <button
            type="button"
            onClick={() => void disconnect()}
            className="rounded border border-slate-600 bg-slate-800 px-3 py-1 text-xs font-medium text-slate-100 hover:bg-slate-700"
          >
            Disconnect
          </button>
        ) : (
          <button
            type="button"
            disabled={isConnecting}
            onClick={() => void connect()}
            className="rounded bg-emerald-600 px-3 py-1 text-xs font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
          >
            {isConnecting ? "Connecting..." : `Connect ${engineLabel}`}
          </button>
        )}

        {connection?.health.server_version ? (
          <span className="ml-auto font-mono text-xs text-slate-400">
            {connection.health.server_version} ({connection.readOnly ? "RO" : "RW"})
          </span>
        ) : null}
      </header>

      {panelOpen ? (
        <section
          aria-label="Connection and profile configuration"
          className="grid gap-4 border-t border-slate-800 bg-slate-950/95 px-4 py-3 text-xs lg:grid-cols-[280px_1fr]"
        >
          {/* Saved Profiles CRUD Panel */}
          <div className="space-y-2 border-b border-slate-800 pb-3 lg:border-r lg:border-b-0 lg:pr-4 lg:pb-0">
            <div className="flex items-center justify-between">
              <h3 className="font-semibold uppercase tracking-wider text-slate-400">
                Saved Profiles
              </h3>
              {selectedProfileId ? (
                <button
                  type="button"
                  onClick={clearSelectedProfile}
                  className="text-[11px] text-emerald-400 hover:underline"
                >
                  New Profile
                </button>
              ) : null}
            </div>

            <div className="flex gap-1.5">
              <input
                type="text"
                aria-label="Profile name"
                value={profileName}
                onChange={(e) => setProfileName(e.target.value)}
                placeholder="Profile display name"
                className="min-w-0 flex-1 rounded border border-slate-700 bg-slate-900 px-2 py-1 text-xs text-slate-100 placeholder:text-slate-500 focus:border-emerald-500 focus:outline-none"
              />
              <button
                type="button"
                onClick={() => void saveCurrentProfile()}
                className="shrink-0 rounded bg-emerald-700 px-2.5 py-1 font-medium text-white hover:bg-emerald-600"
              >
                {selectedProfileId ? "Update" : "Save"}
              </button>
            </div>

            <div className="max-h-40 space-y-1 overflow-auto">
              {profiles.length === 0 ? (
                <p className="text-[11px] text-slate-500">
                  No saved profiles yet. Passwords are stored in OS Keychain only.
                </p>
              ) : (
                profiles.map((p) => (
                  <div
                    key={p.profile_id}
                    className={`flex items-center justify-between gap-1 rounded border px-2 py-1 ${
                      selectedProfileId === p.profile_id
                        ? "border-emerald-500/60 bg-emerald-950/30"
                        : "border-slate-800 bg-slate-900/60"
                    }`}
                  >
                    <button
                      type="button"
                      onClick={() => selectProfile(p)}
                      className="min-w-0 flex-1 text-left"
                    >
                      <div className="truncate font-medium text-slate-200">{p.name}</div>
                      <div className="truncate font-mono text-[10px] text-slate-400">
                        {p.engine} · {p.environment}
                      </div>
                    </button>
                    <button
                      type="button"
                      aria-label={`Delete profile ${p.name}`}
                      onClick={() => void deleteProfile(p.profile_id)}
                      className="rounded px-1.5 py-0.5 text-[10px] text-red-300 hover:bg-red-950/60"
                    >
                      Delete
                    </button>
                  </div>
                ))
              )}
            </div>
          </div>

          {/* Engine-specific Connection Form */}
          <div className="space-y-3">
            {engine === "sqlite" ? (
              <div className="grid gap-2 sm:grid-cols-2">
                <label className="block space-y-1 sm:col-span-2">
                  <span className="text-slate-400">Database File Path</span>
                  <input
                    type="text"
                    aria-label="SQLite config path"
                    value={filePath}
                    onChange={(e) => setFilePath(e.target.value)}
                    placeholder=":memory: or /path/to/db.sqlite"
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2.5 py-1 font-mono text-slate-100"
                  />
                </label>
              </div>
            ) : null}

            {isSqlNetwork ? (
              <div className="space-y-3">
                <div className="grid gap-2 sm:grid-cols-5">
                  <label className="space-y-1 sm:col-span-2">
                    <span className="text-slate-400">Host</span>
                    <input
                      type="text"
                      aria-label="Host"
                      value={host}
                      onChange={(e) => updateConnectionForm({ host: e.target.value })}
                      className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-400">Port</span>
                    <input
                      type="text"
                      aria-label="Port"
                      value={port}
                      onChange={(e) => updateConnectionForm({ port: e.target.value })}
                      className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                    />
                  </label>
                  <label className="space-y-1 sm:col-span-2">
                    <span className="text-slate-400">Database</span>
                    <input
                      type="text"
                      aria-label="Database"
                      value={database}
                      onChange={(e) => updateConnectionForm({ database: e.target.value })}
                      placeholder={engine === "postgres" ? "postgres" : "default"}
                      className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                    />
                  </label>
                </div>

                <div className="grid gap-2 sm:grid-cols-2">
                  <label className="space-y-1">
                    <span className="text-slate-400">Username</span>
                    <input
                      type="text"
                      aria-label="Username"
                      value={username}
                      onChange={(e) => updateConnectionForm({ username: e.target.value })}
                      className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-slate-400">
                      Password {selectedProfileId ? "(leave blank to use OS Keychain)" : ""}
                    </span>
                    <input
                      type="password"
                      aria-label="Password"
                      value={password}
                      onChange={(e) => updateConnectionForm({ password: e.target.value })}
                      className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                    />
                  </label>
                </div>

                <div className="grid gap-3 md:grid-cols-2">
                  {/* Pure Rust TLS Section */}
                  <div className="space-y-2 rounded border border-slate-800 bg-slate-900/50 p-2.5">
                    <div className="flex items-center justify-between">
                      <label className="flex cursor-pointer items-center gap-1.5 font-medium text-slate-200">
                        <input
                          type="checkbox"
                          aria-label="Enable TLS"
                          checked={tlsEnabled}
                          onChange={(e) => updateConnectionForm({ tlsEnabled: e.target.checked })}
                          className="accent-emerald-500"
                        />
                        <span>TLS (Pure Rust rustls)</span>
                      </label>
                      {tlsEnabled ? (
                        <label className="flex cursor-pointer items-center gap-1 text-[11px] text-amber-300">
                          <input
                            type="checkbox"
                            aria-label="Accept Invalid Certs"
                            checked={tlsAcceptInvalidCerts}
                            onChange={(e) =>
                              updateConnectionForm({ tlsAcceptInvalidCerts: e.target.checked })
                            }
                            className="accent-amber-500"
                          />
                          <span>Accept Invalid Certs</span>
                        </label>
                      ) : null}
                    </div>
                    {tlsEnabled ? (
                      <div className="space-y-1.5">
                        <textarea
                          aria-label="CA Cert PEM"
                          rows={2}
                          value={tlsCaCertPem}
                          onChange={(e) => updateConnectionForm({ tlsCaCertPem: e.target.value })}
                          placeholder="Optional CA Certificate PEM"
                          className="w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-[11px] text-slate-200"
                        />
                        <div className="grid gap-1.5 sm:grid-cols-2">
                          <textarea
                            aria-label="Client Cert PEM"
                            rows={2}
                            value={tlsClientCertPem}
                            onChange={(e) =>
                              updateConnectionForm({ tlsClientCertPem: e.target.value })
                            }
                            placeholder="Optional mTLS Client Cert PEM"
                            className="w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-[11px] text-slate-200"
                          />
                          <textarea
                            aria-label="Client Key PEM"
                            rows={2}
                            value={tlsClientKeyPem}
                            onChange={(e) =>
                              updateConnectionForm({ tlsClientKeyPem: e.target.value })
                            }
                            placeholder="Optional mTLS Client Key PEM"
                            className="w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-[11px] text-slate-200"
                          />
                        </div>
                      </div>
                    ) : null}
                  </div>

                  {/* SSH Tunnel Section */}
                  <div className="space-y-2 rounded border border-slate-800 bg-slate-900/50 p-2.5">
                    <div className="flex items-center justify-between">
                      <label className="flex cursor-pointer items-center gap-1.5 font-medium text-slate-200">
                        <input
                          type="checkbox"
                          aria-label="Enable SSH Tunnel"
                          checked={sshEnabled}
                          onChange={(e) => updateConnectionForm({ sshEnabled: e.target.checked })}
                          className="accent-emerald-500"
                        />
                        <span>SSH Tunnel (russh)</span>
                      </label>
                      {sshEnabled ? (
                        <label className="flex cursor-pointer items-center gap-1 text-[11px] text-slate-300">
                          <input
                            type="checkbox"
                            aria-label="Trust on First Use"
                            checked={sshTrustOnFirstUse}
                            onChange={(e) =>
                              updateConnectionForm({ sshTrustOnFirstUse: e.target.checked })
                            }
                            className="accent-emerald-500"
                          />
                          <span>TOFU Host Key</span>
                        </label>
                      ) : null}
                    </div>
                    {sshEnabled ? (
                      <div className="space-y-1.5">
                        <div className="grid gap-1.5 sm:grid-cols-3">
                          <input
                            type="text"
                            aria-label="SSH Host"
                            value={sshHost}
                            onChange={(e) => updateConnectionForm({ sshHost: e.target.value })}
                            placeholder="bastion.example.com"
                            className="rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-[11px] text-slate-100 sm:col-span-2"
                          />
                          <input
                            type="text"
                            aria-label="SSH Port"
                            value={sshPort}
                            onChange={(e) => updateConnectionForm({ sshPort: e.target.value })}
                            placeholder="22"
                            className="rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-[11px] text-slate-100"
                          />
                        </div>
                        <div className="grid gap-1.5 sm:grid-cols-2">
                          <input
                            type="text"
                            aria-label="SSH Username"
                            value={sshUsername}
                            onChange={(e) => updateConnectionForm({ sshUsername: e.target.value })}
                            placeholder="SSH username"
                            className="rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-[11px] text-slate-100"
                          />
                          <input
                            type="password"
                            aria-label="SSH Password"
                            value={sshPassword}
                            onChange={(e) => updateConnectionForm({ sshPassword: e.target.value })}
                            placeholder="SSH password"
                            className="rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-[11px] text-slate-100"
                          />
                        </div>
                        <div className="grid gap-1.5 sm:grid-cols-2">
                          <textarea
                            aria-label="SSH Private Key PEM"
                            rows={2}
                            value={sshPrivateKeyPem}
                            onChange={(e) =>
                              updateConnectionForm({ sshPrivateKeyPem: e.target.value })
                            }
                            placeholder="Optional SSH Private Key PEM"
                            className="rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-[11px] text-slate-200"
                          />
                          <input
                            type="password"
                            aria-label="SSH Passphrase"
                            value={sshPassphrase}
                            onChange={(e) =>
                              updateConnectionForm({ sshPassphrase: e.target.value })
                            }
                            placeholder="Optional key passphrase"
                            className="self-start rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-[11px] text-slate-100"
                          />
                        </div>
                      </div>
                    ) : null}
                  </div>
                </div>
              </div>
            ) : null}

            {engine === "cloud_spanner" ? (
              <div className="grid gap-2 sm:grid-cols-3">
                <label className="space-y-1">
                  <span className="text-slate-400">Project ID</span>
                  <input
                    type="text"
                    aria-label="Spanner Project ID"
                    value={spannerProjectId}
                    onChange={(e) => updateConnectionForm({ spannerProjectId: e.target.value })}
                    placeholder="my-gcp-project"
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Instance ID</span>
                  <input
                    type="text"
                    aria-label="Spanner Instance ID"
                    value={spannerInstanceId}
                    onChange={(e) => updateConnectionForm({ spannerInstanceId: e.target.value })}
                    placeholder="my-instance"
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Database ID</span>
                  <input
                    type="text"
                    aria-label="Spanner Database ID"
                    value={spannerDatabaseId}
                    onChange={(e) => updateConnectionForm({ spannerDatabaseId: e.target.value })}
                    placeholder="my-database"
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Dialect</span>
                  <select
                    aria-label="Spanner Dialect"
                    value={spannerDialect}
                    onChange={(e) =>
                      updateConnectionForm({ spannerDialect: e.target.value as SpannerDialect })
                    }
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 text-slate-100"
                  >
                    <option value="google_sql">GoogleSQL</option>
                    <option value="postgres">PostgreSQL</option>
                  </select>
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Stale Read (secs)</span>
                  <input
                    type="text"
                    aria-label="Stale Read Secs"
                    value={spannerStaleReadSecs}
                    onChange={(e) =>
                      updateConnectionForm({ spannerStaleReadSecs: e.target.value })
                    }
                    placeholder="e.g. 15"
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Emulator Host (optional)</span>
                  <input
                    type="text"
                    aria-label="Emulator Host"
                    value={spannerEmulatorHost}
                    onChange={(e) =>
                      updateConnectionForm({ spannerEmulatorHost: e.target.value })
                    }
                    placeholder="127.0.0.1:9010"
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="space-y-1 sm:col-span-3">
                  <span className="text-slate-400">
                    Sidecar Binary Path Override (leave blank to use bundled cairn-plugin-spanner)
                  </span>
                  <input
                    type="text"
                    aria-label="Sidecar Binary Path"
                    value={spannerBinaryPath}
                    onChange={(e) => updateConnectionForm({ spannerBinaryPath: e.target.value })}
                    placeholder="(Bundled sidecar)"
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
              </div>
            ) : null}

            {engine === "mongo_db" ? (
              <div className="grid gap-2 sm:grid-cols-4">
                <label className="space-y-1 sm:col-span-3">
                  <span className="text-slate-400">Connection URI</span>
                  <input
                    type="text"
                    aria-label="MongoDB Connection URI"
                    value={mongoUri}
                    onChange={(e) => updateConnectionForm({ mongoUri: e.target.value })}
                    placeholder="mongodb://127.0.0.1:27017"
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Default Database</span>
                  <input
                    type="text"
                    aria-label="Default Database"
                    value={mongoDefaultDatabase}
                    onChange={(e) =>
                      updateConnectionForm({ mongoDefaultDatabase: e.target.value })
                    }
                    placeholder="admin"
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Username (optional)</span>
                  <input
                    type="text"
                    aria-label="MongoDB Username"
                    value={username}
                    onChange={(e) => updateConnectionForm({ username: e.target.value })}
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Password (Keychain isolated)</span>
                  <input
                    type="password"
                    aria-label="MongoDB Password"
                    value={password}
                    onChange={(e) => updateConnectionForm({ password: e.target.value })}
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Default maxTimeMS</span>
                  <input
                    type="text"
                    aria-label="Max Time (ms)"
                    value={mongoMaxTimeMs}
                    onChange={(e) => updateConnectionForm({ mongoMaxTimeMs: e.target.value })}
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="flex cursor-pointer items-center gap-1.5 self-end pb-1 text-slate-300">
                  <input
                    type="checkbox"
                    aria-label="Prefer Secondary Read"
                    checked={mongoPreferSecondaryRead}
                    onChange={(e) =>
                      updateConnectionForm({ mongoPreferSecondaryRead: e.target.checked })
                    }
                    className="accent-emerald-500"
                  />
                  <span>Prefer Secondary Read</span>
                </label>
              </div>
            ) : null}

            {isKvEngine ? (
              <div className="grid gap-2 sm:grid-cols-4">
                <label className="space-y-1">
                  <span className="text-slate-400">Topology Mode</span>
                  <select
                    aria-label="Redis Topology Mode"
                    value={redisTopologyMode}
                    onChange={(e) =>
                      updateConnectionForm({
                        redisTopologyMode: e.target.value as RedisTopologyMode,
                      })
                    }
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 text-slate-100"
                  >
                    <option value="standalone">Standalone</option>
                    <option value="cluster">Cluster</option>
                    <option value="sentinel">Sentinel</option>
                  </select>
                </label>

                {redisTopologyMode === "standalone" ? (
                  <label className="space-y-1 sm:col-span-3">
                    <span className="text-slate-400">Redis / Valkey URL</span>
                    <input
                      type="text"
                      aria-label="Redis URL"
                      value={redisUrl}
                      onChange={(e) => updateConnectionForm({ redisUrl: e.target.value })}
                      placeholder="redis://127.0.0.1:6379"
                      className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                    />
                  </label>
                ) : redisTopologyMode === "cluster" ? (
                  <label className="space-y-1 sm:col-span-3">
                    <span className="text-slate-400">Cluster Nodes (comma-separated URLs)</span>
                    <input
                      type="text"
                      aria-label="Cluster Nodes"
                      value={redisNodes}
                      onChange={(e) => updateConnectionForm({ redisNodes: e.target.value })}
                      placeholder="redis://127.0.0.1:7000, redis://127.0.0.1:7001"
                      className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                    />
                  </label>
                ) : (
                  <>
                    <label className="space-y-1 sm:col-span-2">
                      <span className="text-slate-400">Sentinel Nodes (comma-separated)</span>
                      <input
                        type="text"
                        aria-label="Sentinel Nodes"
                        value={redisNodes}
                        onChange={(e) => updateConnectionForm({ redisNodes: e.target.value })}
                        placeholder="redis://127.0.0.1:26379"
                        className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                      />
                    </label>
                    <label className="space-y-1">
                      <span className="text-slate-400">Service Name</span>
                      <input
                        type="text"
                        aria-label="Sentinel Service Name"
                        value={redisSentinelServiceName}
                        onChange={(e) =>
                          updateConnectionForm({ redisSentinelServiceName: e.target.value })
                        }
                        placeholder="mymaster"
                        className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                      />
                    </label>
                  </>
                )}

                <label className="space-y-1">
                  <span className="text-slate-400">Username (ACL)</span>
                  <input
                    type="text"
                    aria-label="Redis Username"
                    value={redisUsername}
                    onChange={(e) => updateConnectionForm({ redisUsername: e.target.value })}
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-400">Password (Keychain isolated)</span>
                  <input
                    type="password"
                    aria-label="Redis Password"
                    value={redisPassword}
                    onChange={(e) => updateConnectionForm({ redisPassword: e.target.value })}
                    className="w-full rounded border border-slate-700 bg-slate-900 px-2 py-1 font-mono text-slate-100"
                  />
                </label>
                <label className="flex cursor-pointer items-center gap-1.5 self-end pb-1 text-slate-300">
                  <input
                    type="checkbox"
                    aria-label="Redis TLS"
                    checked={redisTlsEnabled}
                    onChange={(e) => updateConnectionForm({ redisTlsEnabled: e.target.checked })}
                    className="accent-emerald-500"
                  />
                  <span>Enable TLS (rediss://)</span>
                </label>
              </div>
            ) : null}
          </div>
        </section>
      ) : null}
    </div>
  );
}
