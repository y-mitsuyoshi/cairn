import { type ChangeEvent, type FormEvent, useEffect, useMemo, useRef, useState } from "react";
import type { StoreApi, UseBoundStore } from "zustand";
import { useShallow } from "zustand/react/shallow";

import { useI18n } from "../../i18n";
import type { ConnectionConfig, EngineId, EnvironmentTag, HealthStatus } from "../../ipc/tauriClient";
import {
  type RedisTopologyMode,
  type SessionState,
  type SpannerDialect,
  isReadOnlyForcedByPolicy,
  useSessionStore,
} from "../../store/sessionStore";
import {
  CONNECTION_COLOR_TAGS,
  ENGINE_CATALOG,
  type EngineGroupId,
  getColorTagCssVar,
  getEngineMeta,
  parseProfileExtra,
} from "../../utils/engineCatalog";
import {
  IconClose,
  IconCopy,
  IconDownload,
  IconFolder,
  IconPlus,
  IconSearch,
  IconStar,
  IconTrash,
  IconUpload,
} from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface ConnectionModalProps {
  open: boolean;
  onClose: () => void;
  store?: UseBoundStore<StoreApi<SessionState>> | undefined;
}

const GROUP_ORDER: readonly EngineGroupId[] = [
  "relational",
  "analytical",
  "document",
  "key_value",
] as const;

export function ConnectionModal({ open, onClose, store = useSessionStore }: ConnectionModalProps) {
  const { t } = useI18n();
  const s = store(
    useShallow((st) => ({
      connection: st.connection,
      isConnecting: st.isConnecting,
      errorMessage: st.errorMessage,
      engine: st.engine,
      environment: st.environment,
      readOnly: st.readOnly,
      securityPolicy: st.securityPolicy,
      profiles: st.profiles,
      selectedProfileId: st.selectedProfileId,
      profileName: st.profileName,
      profileFolder: st.profileFolder,
      profileColorTag: st.profileColorTag,
      profileFavorite: st.profileFavorite,
      filePath: st.filePath,
      host: st.host,
      port: st.port,
      database: st.database,
      username: st.username,
      password: st.password,
      endpointUrl: st.endpointUrl,
      cloudApiToken: st.cloudApiToken,
      awsRegion: st.awsRegion,
      awsAccessKeyId: st.awsAccessKeyId,
      awsSecretAccessKey: st.awsSecretAccessKey,
      awsSessionToken: st.awsSessionToken,
      bigqueryProjectId: st.bigqueryProjectId,
      bigqueryDataset: st.bigqueryDataset,
      bigqueryLocation: st.bigqueryLocation,
      bigqueryEndpointUrl: st.bigqueryEndpointUrl,
      cassandraKeyspace: st.cassandraKeyspace,
      tlsEnabled: st.tlsEnabled,
      tlsAcceptInvalidCerts: st.tlsAcceptInvalidCerts,
      tlsCaCertPem: st.tlsCaCertPem,
      sshEnabled: st.sshEnabled,
      sshHost: st.sshHost,
      sshPort: st.sshPort,
      sshUsername: st.sshUsername,
      sshPassword: st.sshPassword,
      sshPrivateKeyPem: st.sshPrivateKeyPem,
      sshPassphrase: st.sshPassphrase,
      sshTrustOnFirstUse: st.sshTrustOnFirstUse,
      spannerProjectId: st.spannerProjectId,
      spannerInstanceId: st.spannerInstanceId,
      spannerDatabaseId: st.spannerDatabaseId,
      spannerDialect: st.spannerDialect,
      spannerEmulatorHost: st.spannerEmulatorHost,
      spannerAccessToken: st.spannerAccessToken,
      mongoUri: st.mongoUri,
      mongoDefaultDatabase: st.mongoDefaultDatabase,
      mongoPreferSecondaryRead: st.mongoPreferSecondaryRead,
      mongoTlsEnabled: st.mongoTlsEnabled,
      redisTopologyMode: st.redisTopologyMode,
      redisUrl: st.redisUrl,
      redisNodes: st.redisNodes,
      redisSentinelServiceName: st.redisSentinelServiceName,
      redisUsername: st.redisUsername,
      redisPassword: st.redisPassword,
      redisTlsEnabled: st.redisTlsEnabled,
      setEngine: st.setEngine,
      setEnvironment: st.setEnvironment,
      setReadOnly: st.setReadOnly,
      setProfileName: st.setProfileName,
      setFilePath: st.setFilePath,
      updateConnectionForm: st.updateConnectionForm,
      selectProfile: st.selectProfile,
      clearSelectedProfile: st.clearSelectedProfile,
      duplicateProfile: st.duplicateProfile,
      deleteProfile: st.deleteProfile,
      saveCurrentProfile: st.saveCurrentProfile,
      exportProfilesJson: st.exportProfilesJson,
      importProfilesJson: st.importProfilesJson,
      connect: st.connect,
      connectInNewTab: st.connectInNewTab,
      testConnection: st.testConnection,
      clearError: st.clearError,
    })),
  );

  const [profileSearch, setProfileSearch] = useState("");
  const [onlyFavorites, setOnlyFavorites] = useState(false);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<{ ok: boolean; text: string } | null>(null);
  const importInputRef = useRef<HTMLInputElement | null>(null);
  const prevOpenRef = useRef(open);

  useEffect(() => {
    if (open && !prevOpenRef.current) {
      s.clearError();
      setTestResult(null);
      setConfirmDeleteId(null);
    }
    prevOpenRef.current = open;
  }, [open, s.clearError]);

  const isConnected = Boolean(s.connection);
  const forcedRo = isReadOnlyForcedByPolicy(s.environment, s.securityPolicy);
  const engineMeta = getEngineMeta(s.engine);

  const groupLabel = (group: EngineGroupId): string => {
    switch (group) {
      case "relational":
        return t("engineGroup.relational");
      case "analytical":
        return t("engineGroup.analytical");
      case "document":
        return t("engineGroup.document");
      case "key_value":
        return t("engineGroup.keyValue");
    }
  };

  const filteredProfiles = useMemo(() => {
    const q = profileSearch.trim().toLowerCase();
    return s.profiles.filter((p) => {
      const extra = parseProfileExtra(p.extra_options_json);
      if (onlyFavorites && !extra.favorite) return false;
      if (!q) return true;
      return (
        p.name.toLowerCase().includes(q) ||
        p.engine.toLowerCase().includes(q) ||
        (p.host ?? "").toLowerCase().includes(q) ||
        (extra.folder ?? "").toLowerCase().includes(q)
      );
    });
  }, [s.profiles, profileSearch, onlyFavorites]);

  const groupedProfiles = useMemo(() => {
    const map = new Map<string, ConnectionConfig[]>();
    for (const p of filteredProfiles) {
      const extra = parseProfileExtra(p.extra_options_json);
      const folder = (extra.folder ?? "").trim() || "";
      const list = map.get(folder) ?? [];
      list.push(p);
      map.set(folder, list);
    }
    return Array.from(map.entries()).sort(([a], [b]) => {
      if (a === "") return 1;
      if (b === "") return -1;
      return a.localeCompare(b);
    });
  }, [filteredProfiles]);

  const handleConnect = async (e: FormEvent) => {
    e.preventDefault();
    await s.connect();
    if (!store.getState().errorMessage) {
      onClose();
    }
  };

  const handleConnectNewTab = async () => {
    await s.connectInNewTab();
    if (!store.getState().errorMessage) {
      onClose();
    }
  };

  const handleTest = async () => {
    setTesting(true);
    setTestResult(null);
    const health: HealthStatus | null = await s.testConnection();
    setTesting(false);
    if (health) {
      setTestResult({
        ok: health.ok,
        text: health.ok
          ? `${health.latency_ms}ms${health.server_version ? ` · ${health.server_version}` : ""}`
          : health.detail || t("conn.testFailed"),
      });
    } else {
      setTestResult({ ok: false, text: t("conn.testFailed") });
    }
  };

  const handleImportFile = async (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const text = await file.text();
    await s.importProfilesJson(text);
    e.target.value = "";
  };

  const showHostPort =
    s.engine === "postgres" ||
    s.engine === "cockroach_db" ||
    s.engine === "redshift" ||
    s.engine === "mysql" ||
    s.engine === "maria_db" ||
    s.engine === "ti_db" ||
    s.engine === "sql_server" ||
    s.engine === "click_house" ||
    s.engine === "cassandra" ||
    s.engine === "memcached";

  const showEndpointUrl =
    s.engine === "libsql" || s.engine === "elasticsearch" || s.engine === "couch_db";

  const inputClass =
    "w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none";

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("conn.title")}
      maxWidthClass="max-w-5xl"
      heightClass="max-h-[86vh]"
      ariaLabel="Connections"
    >
      <div className="grid min-h-[520px] grid-cols-1 md:grid-cols-[290px_1fr]">
        {/* Left Sidebar: Saved Connections */}
        <aside className="flex flex-col border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70 p-3 md:border-r md:border-b-0">
          <div className="flex items-center gap-1.5">
            <div className="flex flex-1 items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 focus-within:border-[var(--accent)]">
              <IconSearch size={13} className="shrink-0 text-[var(--text-muted)]" />
              <input
                type="text"
                value={profileSearch}
                onChange={(e) => setProfileSearch(e.target.value)}
                placeholder={t("conn.searchProfiles")}
                aria-label="Search saved connections"
                className="min-w-0 flex-1 bg-transparent text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:outline-none"
              />
            </div>
            <button
              type="button"
              onClick={() => s.clearSelectedProfile()}
              className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1.5 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
            >
              <IconPlus size={12} />
              {t("conn.newProfile").replace(/^\+\s*/, "")}
            </button>
          </div>

          <div className="mt-2 flex items-center justify-between gap-1 text-[11px]">
            <div className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5">
              <button
                type="button"
                onClick={() => setOnlyFavorites(false)}
                className={`rounded-md px-2 py-0.5 transition ${
                  !onlyFavorites
                    ? "bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                    : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                }`}
              >
                {t("conn.filterAll")} ({s.profiles.length})
              </button>
              <button
                type="button"
                onClick={() => setOnlyFavorites(true)}
                className={`rounded-md px-2 py-0.5 transition ${
                  onlyFavorites
                    ? "bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                    : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                }`}
              >
                {t("conn.filterFavorites")}
              </button>
            </div>

            <div className="flex items-center gap-1">
              <button
                type="button"
                title={t("conn.exportJson")}
                onClick={() => void s.exportProfilesJson()}
                className="rounded-md p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <IconDownload size={13} />
              </button>
              <button
                type="button"
                title={t("conn.importJson")}
                onClick={() => importInputRef.current?.click()}
                className="rounded-md p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <IconUpload size={13} />
              </button>
              <input
                ref={importInputRef}
                type="file"
                accept="application/json,.json"
                className="hidden"
                aria-label="Import profiles JSON file"
                onChange={(e) => void handleImportFile(e)}
              />
            </div>
          </div>

          <div className="mt-3 flex-1 space-y-3 overflow-y-auto pr-0.5">
            {filteredProfiles.length === 0 ? (
              <div className="rounded-lg border border-dashed border-[var(--border-subtle)] px-3 py-6 text-center text-[11px] text-[var(--text-muted)]">
                {t("conn.noProfiles")}
              </div>
            ) : (
              groupedProfiles.map(([folder, items]) => (
                <div key={folder || "__root__"} className="space-y-1">
                  {folder && (
                    <div className="flex items-center gap-1.5 px-1 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                      <IconFolder size={11} />
                      <span className="truncate">{folder}</span>
                    </div>
                  )}
                  {items.map((p) => {
                    const extra = parseProfileExtra(p.extra_options_json);
                    const tagColor = getColorTagCssVar(extra.colorTag);
                    const meta = getEngineMeta(p.engine);
                    const selected = s.selectedProfileId === p.profile_id;
                    const confirmingDelete = confirmDeleteId === p.profile_id;
                    return (
                      <div
                        key={p.profile_id}
                        className={`group relative overflow-hidden rounded-lg border transition ${
                          selected
                            ? "border-[var(--accent)] bg-[var(--accent-soft)]/50"
                            : "border-[var(--border-subtle)] bg-[var(--bg-surface)] hover:border-[var(--border-strong)]"
                        }`}
                      >
                        <span
                          className="absolute inset-y-0 left-0 w-1"
                          style={{ backgroundColor: tagColor }}
                        />
                        <div className="flex items-start justify-between gap-1.5 py-2 pr-2 pl-3">
                          <button
                            type="button"
                            disabled={isConnected}
                            onClick={() => s.selectProfile(p)}
                            className="min-w-0 flex-1 text-left disabled:cursor-not-allowed disabled:opacity-60"
                            title={
                              isConnected
                                ? "Disconnect current tab or use New Tab to switch profile"
                                : p.name
                            }
                          >
                            <div className="flex items-center gap-1.5">
                              <span className="truncate text-xs font-medium text-[var(--text-primary)]">
                                {p.name}
                              </span>
                              {extra.favorite && (
                                <IconStar
                                  size={11}
                                  filled={true}
                                  className="shrink-0 text-[var(--env-staging)]"
                                />
                              )}
                            </div>
                            <div className="mt-0.5 flex flex-wrap items-center gap-1 text-[10px] text-[var(--text-muted)]">
                              <span>{meta.shortLabel}</span>
                              <span>·</span>
                              <span
                                style={{
                                  color:
                                    p.environment === "production"
                                      ? "var(--env-prod)"
                                      : p.environment === "staging"
                                        ? "var(--env-staging)"
                                        : "var(--env-dev)",
                                }}
                              >
                                {p.environment}
                              </span>
                              {p.read_only && <span>· RO</span>}
                            </div>
                          </button>

                          <div className="flex shrink-0 items-center gap-0.5">
                            <button
                              type="button"
                              title={t("conn.connectNewTab")}
                              onClick={() => {
                                void s.connectInNewTab(p).then(() => {
                                  if (!store.getState().errorMessage) onClose();
                                });
                              }}
                              className="rounded px-1.5 py-0.5 text-[10px] font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)]"
                            >
                              +Tab
                            </button>
                            <button
                              type="button"
                              title={t("conn.duplicate")}
                              onClick={() => void s.duplicateProfile(p)}
                              className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                            >
                              <IconCopy size={12} />
                            </button>
                            {confirmingDelete ? (
                              <button
                                type="button"
                                aria-label={`Confirm delete profile ${p.name}`}
                                onClick={() => {
                                  setConfirmDeleteId(null);
                                  void s.deleteProfile(p.profile_id);
                                }}
                                className="rounded bg-[var(--env-prod)] px-1.5 py-0.5 text-[10px] font-semibold text-white"
                              >
                                {t("conn.confirmDelete")}
                              </button>
                            ) : (
                              <button
                                type="button"
                                aria-label={`Delete profile ${p.name}`}
                                onClick={() => setConfirmDeleteId(p.profile_id)}
                                className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--env-prod-soft)] hover:text-[var(--env-prod)]"
                              >
                                <IconTrash size={12} />
                              </button>
                            )}
                          </div>
                        </div>
                      </div>
                    );
                  })}
                </div>
              ))
            )}
          </div>
        </aside>

        {/* Right Panel: 20-Engine Connection Form */}
        <form onSubmit={(e) => void handleConnect(e)} className="flex flex-col p-4">
          <div className="space-y-4">
            {s.errorMessage && (
              <div
                role="alert"
                className="flex items-start justify-between gap-2 rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 text-xs text-[var(--env-prod)]"
              >
                <span className="min-w-0 break-words">{s.errorMessage}</span>
                <button
                  type="button"
                  aria-label={t("error.dismiss")}
                  onClick={() => s.clearError()}
                  className="shrink-0 rounded p-0.5 text-[var(--env-prod)] hover:bg-[var(--env-prod)]/15"
                >
                  <IconClose size={13} />
                </button>
              </div>
            )}

            {/* Engine + Environment + Name Row */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("conn.engine")}
                </label>
                <select
                  aria-label="Database engine"
                  value={s.engine}
                  onChange={(e) => {
                    s.setEngine(e.target.value as EngineId);
                    s.clearError();
                    setTestResult(null);
                  }}
                  className={inputClass}
                >
                  {GROUP_ORDER.map((grp) => (
                    <optgroup key={grp} label={groupLabel(grp)}>
                      {ENGINE_CATALOG.filter((e) => e.group === grp).map((eng) => (
                        <option key={eng.id} value={eng.id}>
                          {eng.label}
                        </option>
                      ))}
                    </optgroup>
                  ))}
                </select>
                <p className="mt-1 text-[10px] text-[var(--text-muted)]">
                  {t(`engineDesc.${engineMeta.id}`)}
                </p>
              </div>

              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("conn.environment")}
                </label>
                <div className="flex items-center gap-2">
                  <select
                    aria-label="Environment tag"
                    value={s.environment}
                    onChange={(e) => s.setEnvironment(e.target.value as EnvironmentTag)}
                    className={inputClass}
                  >
                    <option value="development">{t("conn.envDev")}</option>
                    <option value="staging">{t("conn.envStaging")}</option>
                    <option value="production">{t("conn.envProd")}</option>
                  </select>
                  <label className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--text-primary)]">
                    <input
                      type="checkbox"
                      checked={s.readOnly || forcedRo}
                      disabled={forcedRo}
                      onChange={(e) => s.setReadOnly(e.target.checked)}
                    />
                    {t("header.readOnly")}
                  </label>
                </div>
              </div>
            </div>

            {/* Profile Identity, Folder, Favorite, Color Tag */}
            <div className="grid grid-cols-1 gap-3 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/40 p-3 sm:grid-cols-3">
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("conn.profileName")}
                </label>
                <input
                  type="text"
                  value={s.profileName}
                  onChange={(e) => s.setProfileName(e.target.value)}
                  placeholder={`${engineMeta.label} Local`}
                  className={inputClass}
                />
              </div>
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("conn.folder")}
                </label>
                <input
                  type="text"
                  value={s.profileFolder}
                  onChange={(e) => s.updateConnectionForm({ profileFolder: e.target.value })}
                  placeholder="Work / Analytics"
                  className={inputClass}
                />
              </div>
              <div>
                <div className="mb-1 flex items-center justify-between text-[11px] font-medium text-[var(--text-secondary)]">
                  <span>{t("conn.colorTag")}</span>
                  <button
                    type="button"
                    onClick={() =>
                      s.updateConnectionForm({ profileFavorite: !s.profileFavorite })
                    }
                    className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[10px] ${
                      s.profileFavorite
                        ? "bg-[var(--env-staging-soft)] text-[var(--env-staging)]"
                        : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    <IconStar size={11} filled={s.profileFavorite} />
                    {t("conn.favorite")}
                  </button>
                </div>
                <div className="flex items-center gap-1.5 pt-1">
                  {CONNECTION_COLOR_TAGS.map((tag) => (
                    <button
                      key={tag.id}
                      type="button"
                      title={tag.label}
                      aria-label={`Color tag ${tag.label}`}
                      onClick={() => s.updateConnectionForm({ profileColorTag: tag.id })}
                      className={`h-5 w-5 rounded-full transition ${
                        s.profileColorTag === tag.id
                          ? "ring-2 ring-[var(--text-primary)] ring-offset-2 ring-offset-[var(--bg-surface)]"
                          : "opacity-75 hover:opacity-100"
                      }`}
                      style={{ backgroundColor: tag.cssVar }}
                    />
                  ))}
                </div>
              </div>
            </div>

            {/* Engine-Specific Fields */}
            {s.engine === "sqlite" && (
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("conn.filePath")}
                </label>
                <input
                  type="text"
                  value={s.filePath}
                  onChange={(e) => s.setFilePath(e.target.value)}
                  placeholder=":memory: or /path/to/database.sqlite"
                  className={`${inputClass} font-mono`}
                />
              </div>
            )}

            {showHostPort && (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-4">
                <div className="sm:col-span-3">
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.host")}
                  </label>
                  <input
                    type="text"
                    value={s.host}
                    onChange={(e) => s.updateConnectionForm({ host: e.target.value })}
                    placeholder="127.0.0.1"
                    className={`${inputClass} font-mono`}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.port")}
                  </label>
                  <input
                    type="text"
                    value={s.port}
                    onChange={(e) => s.updateConnectionForm({ port: e.target.value })}
                    className={`${inputClass} font-mono tabular-nums`}
                  />
                </div>
                {s.engine !== "memcached" && (
                  <>
                    <div className="sm:col-span-2">
                      <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                        {s.engine === "cassandra" ? t("conn.keyspace") : t("conn.database")}
                      </label>
                      <input
                        type="text"
                        value={s.engine === "cassandra" ? s.cassandraKeyspace : s.database}
                        onChange={(e) =>
                          s.engine === "cassandra"
                            ? s.updateConnectionForm({ cassandraKeyspace: e.target.value })
                            : s.updateConnectionForm({ database: e.target.value })
                        }
                        placeholder={s.engine === "cassandra" ? "system" : "postgres"}
                        className={inputClass}
                      />
                    </div>
                    <div>
                      <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                        {t("conn.username")}
                      </label>
                      <input
                        type="text"
                        value={s.username}
                        onChange={(e) => s.updateConnectionForm({ username: e.target.value })}
                        className={inputClass}
                      />
                    </div>
                    <div>
                      <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                        {t("conn.password")}
                      </label>
                      <input
                        type="password"
                        value={s.password}
                        onChange={(e) => s.updateConnectionForm({ password: e.target.value })}
                        placeholder="OS keychain"
                        className={inputClass}
                      />
                    </div>
                  </>
                )}
              </div>
            )}

            {s.engine === "cloud_spanner" && (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.projectId")}
                  </label>
                  <input
                    type="text"
                    aria-label="Spanner Project ID"
                    value={s.spannerProjectId}
                    onChange={(e) => s.updateConnectionForm({ spannerProjectId: e.target.value })}
                    className={inputClass}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.instanceId")}
                  </label>
                  <input
                    type="text"
                    value={s.spannerInstanceId}
                    onChange={(e) => s.updateConnectionForm({ spannerInstanceId: e.target.value })}
                    className={inputClass}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.databaseId")}
                  </label>
                  <input
                    type="text"
                    value={s.spannerDatabaseId}
                    onChange={(e) => s.updateConnectionForm({ spannerDatabaseId: e.target.value })}
                    className={inputClass}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.spannerDialect")}
                  </label>
                  <select
                    aria-label="Spanner Dialect"
                    value={s.spannerDialect}
                    onChange={(e) =>
                      s.updateConnectionForm({ spannerDialect: e.target.value as SpannerDialect })
                    }
                    className={inputClass}
                  >
                    <option value="google_sql">GoogleSQL</option>
                    <option value="postgres">PostgreSQL</option>
                  </select>
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.emulatorHost")}
                  </label>
                  <input
                    type="text"
                    aria-label="Emulator Host"
                    value={s.spannerEmulatorHost}
                    onChange={(e) => s.updateConnectionForm({ spannerEmulatorHost: e.target.value })}
                    placeholder="127.0.0.1:9010"
                    className={`${inputClass} font-mono`}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.accessToken")}
                  </label>
                  <input
                    type="password"
                    value={s.spannerAccessToken}
                    onChange={(e) => s.updateConnectionForm({ spannerAccessToken: e.target.value })}
                    className={inputClass}
                  />
                </div>
              </div>
            )}

            {s.engine === "big_query" && (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.projectId")}
                  </label>
                  <input
                    type="text"
                    aria-label="BigQuery Project ID"
                    value={s.bigqueryProjectId}
                    onChange={(e) => s.updateConnectionForm({ bigqueryProjectId: e.target.value })}
                    placeholder="my-gcp-project"
                    className={inputClass}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.dataset")}
                  </label>
                  <input
                    type="text"
                    value={s.bigqueryDataset}
                    onChange={(e) => s.updateConnectionForm({ bigqueryDataset: e.target.value })}
                    placeholder="analytics"
                    className={inputClass}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.apiToken")}
                  </label>
                  <input
                    type="password"
                    value={s.cloudApiToken}
                    onChange={(e) => s.updateConnectionForm({ cloudApiToken: e.target.value })}
                    placeholder="OAuth2 bearer token"
                    className={inputClass}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.location")}
                  </label>
                  <input
                    type="text"
                    value={s.bigqueryLocation}
                    onChange={(e) => s.updateConnectionForm({ bigqueryLocation: e.target.value })}
                    placeholder="US / EU"
                    className={inputClass}
                  />
                </div>
                <div className="sm:col-span-2">
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.endpointUrl")}
                  </label>
                  <input
                    type="text"
                    aria-label="BigQuery Endpoint URL"
                    value={s.bigqueryEndpointUrl}
                    onChange={(e) =>
                      s.updateConnectionForm({ bigqueryEndpointUrl: e.target.value })
                    }
                    placeholder="Optional (e.g. https://bigquery.googleapis.com)"
                    className={`${inputClass} font-mono`}
                  />
                </div>
              </div>
            )}

            {showEndpointUrl && (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div className="sm:col-span-2">
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.endpointUrl")}
                  </label>
                  <input
                    type="text"
                    value={s.endpointUrl}
                    onChange={(e) => s.updateConnectionForm({ endpointUrl: e.target.value })}
                    placeholder={
                      s.engine === "libsql"
                        ? "https://my-db.turso.io"
                        : s.engine === "elasticsearch"
                          ? "https://127.0.0.1:9200"
                          : "http://127.0.0.1:5984"
                    }
                    className={`${inputClass} font-mono`}
                  />
                </div>
                {s.engine === "couch_db" && (
                  <div className="sm:col-span-2">
                    <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                      {t("conn.defaultDatabase")}
                    </label>
                    <input
                      type="text"
                      aria-label="CouchDB Default Database"
                      value={s.database}
                      onChange={(e) => s.updateConnectionForm({ database: e.target.value })}
                      placeholder="Optional default database"
                      className={inputClass}
                    />
                  </div>
                )}
                {s.engine !== "libsql" && (
                  <>
                    <div>
                      <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                        {t("conn.username")}
                      </label>
                      <input
                        type="text"
                        value={s.username}
                        onChange={(e) => s.updateConnectionForm({ username: e.target.value })}
                        className={inputClass}
                      />
                    </div>
                    <div>
                      <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                        {t("conn.password")}
                      </label>
                      <input
                        type="password"
                        value={s.password}
                        onChange={(e) => s.updateConnectionForm({ password: e.target.value })}
                        className={inputClass}
                      />
                    </div>
                  </>
                )}
                {s.engine !== "couch_db" && (
                  <div className="sm:col-span-2">
                    <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                      {t("conn.apiToken")}
                    </label>
                    <input
                      type="password"
                      value={s.cloudApiToken}
                      onChange={(e) => s.updateConnectionForm({ cloudApiToken: e.target.value })}
                      className={inputClass}
                    />
                  </div>
                )}
              </div>
            )}

            {s.engine === "dynamo_db" && (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.region")}
                  </label>
                  <input
                    type="text"
                    value={s.awsRegion}
                    onChange={(e) => s.updateConnectionForm({ awsRegion: e.target.value })}
                    placeholder="us-east-1"
                    className={inputClass}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.endpointUrl")}
                  </label>
                  <input
                    type="text"
                    value={s.endpointUrl}
                    onChange={(e) => s.updateConnectionForm({ endpointUrl: e.target.value })}
                    placeholder="Optional (e.g. http://localhost:8000)"
                    className={`${inputClass} font-mono`}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.awsAccessKey")}
                  </label>
                  <input
                    type="text"
                    aria-label="AWS Access Key ID"
                    value={s.awsAccessKeyId}
                    onChange={(e) => s.updateConnectionForm({ awsAccessKeyId: e.target.value })}
                    className={`${inputClass} font-mono`}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.awsSecretKey")}
                  </label>
                  <input
                    type="password"
                    aria-label="AWS Secret Access Key"
                    value={s.awsSecretAccessKey}
                    onChange={(e) => s.updateConnectionForm({ awsSecretAccessKey: e.target.value })}
                    className={inputClass}
                  />
                </div>
                <div className="sm:col-span-2">
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.awsSessionToken")}
                  </label>
                  <input
                    type="password"
                    aria-label="AWS Session Token"
                    value={s.awsSessionToken}
                    onChange={(e) => s.updateConnectionForm({ awsSessionToken: e.target.value })}
                    placeholder="STS temporary session token"
                    className={inputClass}
                  />
                </div>
              </div>
            )}

            {s.engine === "mongo_db" && (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div className="sm:col-span-2">
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.connectionUri")}
                  </label>
                  <input
                    type="text"
                    value={s.mongoUri}
                    onChange={(e) => s.updateConnectionForm({ mongoUri: e.target.value })}
                    placeholder="mongodb://127.0.0.1:27017"
                    className={`${inputClass} font-mono`}
                  />
                </div>
                <div className="sm:col-span-2">
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.defaultDatabase")}
                  </label>
                  <input
                    type="text"
                    value={s.mongoDefaultDatabase}
                    onChange={(e) => s.updateConnectionForm({ mongoDefaultDatabase: e.target.value })}
                    placeholder="app"
                    className={inputClass}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.username")}
                  </label>
                  <input
                    type="text"
                    aria-label="MongoDB username"
                    value={s.username}
                    onChange={(e) => s.updateConnectionForm({ username: e.target.value })}
                    className={inputClass}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.password")}
                  </label>
                  <input
                    type="password"
                    value={s.password}
                    onChange={(e) => s.updateConnectionForm({ password: e.target.value })}
                    className={inputClass}
                  />
                </div>
                <label className="inline-flex items-center gap-2 text-xs text-[var(--text-secondary)]">
                  <input
                    type="checkbox"
                    checked={s.mongoTlsEnabled}
                    onChange={(e) => s.updateConnectionForm({ mongoTlsEnabled: e.target.checked })}
                  />
                  {t("conn.enableTls")}
                </label>
                <label className="inline-flex items-center gap-2 text-xs text-[var(--text-secondary)]">
                  <input
                    type="checkbox"
                    checked={s.mongoPreferSecondaryRead}
                    onChange={(e) =>
                      s.updateConnectionForm({ mongoPreferSecondaryRead: e.target.checked })
                    }
                  />
                  {t("conn.preferSecondary")}
                </label>
              </div>
            )}

            {(s.engine === "redis" || s.engine === "valkey") && (
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.topology")}
                  </label>
                  <select
                    value={s.redisTopologyMode}
                    onChange={(e) =>
                      s.updateConnectionForm({
                        redisTopologyMode: e.target.value as RedisTopologyMode,
                      })
                    }
                    className={inputClass}
                  >
                    <option value="standalone">Standalone</option>
                    <option value="cluster">Cluster</option>
                    <option value="sentinel">Sentinel</option>
                  </select>
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {s.redisTopologyMode === "standalone" ? "Redis URL" : "Nodes (comma-separated)"}
                  </label>
                  <input
                    type="text"
                    value={s.redisTopologyMode === "standalone" ? s.redisUrl : s.redisNodes}
                    onChange={(e) =>
                      s.redisTopologyMode === "standalone"
                        ? s.updateConnectionForm({ redisUrl: e.target.value })
                        : s.updateConnectionForm({ redisNodes: e.target.value })
                    }
                    className={`${inputClass} font-mono`}
                  />
                </div>
                {s.redisTopologyMode === "sentinel" && (
                  <div className="sm:col-span-2">
                    <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                      {t("conn.sentinelService")}
                    </label>
                    <input
                      type="text"
                      aria-label="Redis Sentinel Service Name"
                      value={s.redisSentinelServiceName}
                      onChange={(e) =>
                        s.updateConnectionForm({ redisSentinelServiceName: e.target.value })
                      }
                      placeholder="mymaster"
                      className={`${inputClass} font-mono`}
                    />
                  </div>
                )}
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.username")}
                  </label>
                  <input
                    type="text"
                    value={s.redisUsername}
                    onChange={(e) => s.updateConnectionForm({ redisUsername: e.target.value })}
                    className={inputClass}
                  />
                </div>
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("conn.password")}
                  </label>
                  <input
                    type="password"
                    value={s.redisPassword}
                    onChange={(e) => s.updateConnectionForm({ redisPassword: e.target.value })}
                    className={inputClass}
                  />
                </div>
                <label className="inline-flex items-center gap-2 text-xs text-[var(--text-secondary)]">
                  <input
                    type="checkbox"
                    checked={s.redisTlsEnabled}
                    onChange={(e) => s.updateConnectionForm({ redisTlsEnabled: e.target.checked })}
                  />
                  {t("conn.enableTls")}
                </label>
              </div>
            )}

            {/* Progressive Disclosure: TLS & SSH */}
            {engineMeta.supportsTls &&
              s.engine !== "mongo_db" &&
              s.engine !== "redis" &&
              s.engine !== "valkey" && (
                <details className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/30 px-3 py-2 text-xs">
                  <summary className="cursor-pointer font-medium text-[var(--text-primary)] select-none">
                    {t("conn.tlsSection")} {s.tlsEnabled ? "· Active" : ""}
                  </summary>
                  <div className="mt-2.5 space-y-2">
                    <div className="flex flex-wrap gap-4">
                      <label className="inline-flex items-center gap-1.5">
                        <input
                          type="checkbox"
                          checked={s.tlsEnabled}
                          onChange={(e) => s.updateConnectionForm({ tlsEnabled: e.target.checked })}
                        />
                        {t("conn.enableTls")}
                      </label>
                      <label className="inline-flex items-center gap-1.5 text-[var(--env-staging)]">
                        <input
                          type="checkbox"
                          checked={s.tlsAcceptInvalidCerts}
                          onChange={(e) =>
                            s.updateConnectionForm({ tlsAcceptInvalidCerts: e.target.checked })
                          }
                        />
                        {t("conn.allowInvalidCerts")}
                      </label>
                    </div>
                    {s.tlsEnabled && (
                      <textarea
                        rows={2}
                        value={s.tlsCaCertPem}
                        onChange={(e) => s.updateConnectionForm({ tlsCaCertPem: e.target.value })}
                        placeholder="Optional CA Certificate PEM"
                        className={`${inputClass} font-mono text-[11px]`}
                      />
                    )}
                  </div>
                </details>
              )}

            {engineMeta.supportsSsh && (
              <details className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/30 px-3 py-2 text-xs">
                <summary className="cursor-pointer font-medium text-[var(--text-primary)] select-none">
                  {t("conn.sshSection")} {s.sshEnabled ? "· Active" : ""}
                </summary>
                <div className="mt-2.5 space-y-2.5">
                  <label className="inline-flex items-center gap-1.5">
                    <input
                      type="checkbox"
                      checked={s.sshEnabled}
                      onChange={(e) => s.updateConnectionForm({ sshEnabled: e.target.checked })}
                    />
                    {t("conn.enableSsh")}
                  </label>
                  {s.sshEnabled && (
                    <div className="space-y-2">
                      <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                        <input
                          type="text"
                          placeholder="Bastion Host"
                          value={s.sshHost}
                          onChange={(e) => s.updateConnectionForm({ sshHost: e.target.value })}
                          className={`${inputClass} font-mono`}
                        />
                        <input
                          type="text"
                          placeholder="22"
                          value={s.sshPort}
                          onChange={(e) => s.updateConnectionForm({ sshPort: e.target.value })}
                          className={`${inputClass} font-mono`}
                        />
                        <input
                          type="text"
                          placeholder="SSH Username"
                          value={s.sshUsername}
                          onChange={(e) => s.updateConnectionForm({ sshUsername: e.target.value })}
                          className={inputClass}
                        />
                        <input
                          type="password"
                          placeholder="SSH Password"
                          value={s.sshPassword}
                          onChange={(e) => s.updateConnectionForm({ sshPassword: e.target.value })}
                          className={inputClass}
                        />
                        <input
                          type="password"
                          placeholder={t("conn.sshPassphrase")}
                          value={s.sshPassphrase}
                          onChange={(e) => s.updateConnectionForm({ sshPassphrase: e.target.value })}
                          className={inputClass}
                        />
                        <label className="inline-flex items-center gap-1.5 text-[11px] text-[var(--text-secondary)]">
                          <input
                            type="checkbox"
                            checked={s.sshTrustOnFirstUse}
                            onChange={(e) =>
                              s.updateConnectionForm({ sshTrustOnFirstUse: e.target.checked })
                            }
                          />
                          {t("conn.trustOnFirstUse")}
                        </label>
                      </div>
                      <textarea
                        rows={2}
                        aria-label="SSH Private Key PEM"
                        value={s.sshPrivateKeyPem}
                        onChange={(e) =>
                          s.updateConnectionForm({ sshPrivateKeyPem: e.target.value })
                        }
                        placeholder={`${t("conn.sshPrivateKey")} (-----BEGIN OPENSSH PRIVATE KEY-----)`}
                        className={`${inputClass} font-mono text-[11px]`}
                      />
                    </div>
                  )}
                </div>
              </details>
            )}
          </div>

          {/* Action Footer */}
          <div className="mt-auto flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] pt-4">
            <div className="flex items-center gap-2">
              <button
                type="button"
                disabled={testing}
                onClick={() => void handleTest()}
                className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-50"
              >
                {testing ? t("conn.testing") : t("conn.testConnection")}
              </button>
              <button
                type="button"
                onClick={() => void s.saveCurrentProfile()}
                className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              >
                {t("conn.saveProfile")}
              </button>
              {testResult && (
                <span
                  className={`text-[11px] font-medium ${
                    testResult.ok ? "text-[var(--env-dev)]" : "text-[var(--env-prod)]"
                  }`}
                >
                  {testResult.text}
                </span>
              )}
            </div>

            <div className="flex items-center gap-2">
              <button
                type="button"
                disabled={s.isConnecting}
                onClick={() => void handleConnectNewTab()}
                className="rounded-lg border border-[var(--accent)]/40 bg-[var(--accent-soft)] px-3 py-1.5 text-xs font-medium text-[var(--accent)] hover:opacity-90 disabled:opacity-50"
              >
                {t("conn.connectNewTab")}
              </button>
              <button
                type="submit"
                disabled={s.isConnecting}
                className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:opacity-50"
              >
                {s.isConnecting ? t("header.connecting") : `${t("conn.connect")} ${engineMeta.shortLabel}`}
              </button>
            </div>
          </div>
        </form>
      </div>
    </ModalShell>
  );
}
