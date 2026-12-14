import { useMemo, useState } from "react";
import type { StoreApi, UseBoundStore } from "zustand";

import { SUPPORTED_LOCALES, useI18n } from "../i18n";
import type { EngineId } from "../ipc/tauriClient";
import {
  type ActiveParadigm,
  type SessionState,
  isReadOnlyForcedByPolicy,
  useSessionStore,
} from "../store/sessionStore";
import { type ConnectionColorTag, getColorTagCssVar, getEngineMeta } from "../utils/engineCatalog";
import { sanitizeUriList, sanitizeUriPassword } from "../utils/uriUtils";
import { ConnectionModal } from "./modals/ConnectionModal";
import {
  CairnLogoMark,
  IconActivity,
  IconBookmark,
  IconChevronDown,
  IconCloud,
  IconColumns,
  IconDatabase,
  IconDownload,
  IconFolder,
  IconGitCompare,
  IconGlobe,
  IconHistory,
  IconKeyboard,
  IconLock,
  IconMoon,
  IconPlus,
  IconSearch,
  IconShield,
  IconSliders,
  IconSparkles,
  IconSun,
  IconTerminal,
  IconTrash,
  IconUnlock,
  IconUpload,
  IconWrench,
} from "./ui/Icons";
import { PopoverMenu } from "./ui/PopoverMenu";

export interface ConnectionBarProps {
  store?: UseBoundStore<StoreApi<SessionState>> | undefined;
  connectionsOpen?: boolean | undefined;
  onConnectionsOpenChange?: ((open: boolean) => void) | undefined;
  onOpenCloudExplorer?: (() => void) | undefined;
  onOpenPalette?: (() => void) | undefined;
  onOpenHistory?: (() => void) | undefined;
  onOpenSavedQueries?: (() => void) | undefined;
  onOpenKnownHosts?: (() => void) | undefined;
  onOpenErDiagram?: (() => void) | undefined;
  onOpenSchemaDiff?: (() => void) | undefined;
  onOpenDatabaseSearch?: (() => void) | undefined;
  onOpenDataDiff?: (() => void) | undefined;
  onOpenCreateTable?: (() => void) | undefined;
  onOpenQueryBuilder?: (() => void) | undefined;
  onOpenImportWizard?: (() => void) | undefined;
  onOpenMockData?: (() => void) | undefined;
  onOpenActivityMonitor?: (() => void) | undefined;
  onOpenIndexAdvisor?: (() => void) | undefined;
  onOpenInlineAi?: (() => void) | undefined;
  onOpenMcpServer?: (() => void) | undefined;
  onSaveWorkspace?: ((name: string) => void) | undefined;
  onRestoreWorkspace?: ((id: string) => void) | undefined;
  onDeleteWorkspace?: ((id: string) => void) | undefined;
  onOpenImport?: (() => void) | undefined;
  onExportSqlDump?: (() => void) | undefined;
  onExportExcel?: (() => void) | undefined;
  onExportMarkdown?: (() => void) | undefined;
  onOpenServerMonitor?: (() => void) | undefined;
  onToggleConsole?: (() => void) | undefined;
  onOpenSecurity?: (() => void) | undefined;
  onOpenShortcuts?: (() => void) | undefined;
}

export function ConnectionBar({
  store = useSessionStore,
  connectionsOpen,
  onConnectionsOpenChange,
  onOpenCloudExplorer,
  onOpenHistory,
  onOpenSavedQueries,
  onOpenKnownHosts,
  onOpenErDiagram,
  onOpenSchemaDiff,
  onOpenDatabaseSearch,
  onOpenDataDiff,
  onOpenCreateTable,
  onOpenQueryBuilder,
  onOpenImportWizard,
  onOpenMockData,
  onOpenActivityMonitor,
  onOpenIndexAdvisor,
  onOpenInlineAi,
  onOpenMcpServer,
  onSaveWorkspace,
  onRestoreWorkspace,
  onDeleteWorkspace,
  onOpenImport,
  onExportSqlDump,
  onExportExcel,
  onExportMarkdown,
  onOpenServerMonitor,
  onToggleConsole,
  onOpenSecurity,
  onOpenShortcuts,
}: ConnectionBarProps) {
  const { locale, t } = useI18n();
  const [internalModalOpen, setInternalModalOpen] = useState(false);
  const [workspaceNameDraft, setWorkspaceNameDraft] = useState("");

  const modalOpen = connectionsOpen ?? internalModalOpen;
  const setModalOpen = (next: boolean) => {
    if (next) {
      store.getState().clearError();
    }
    setInternalModalOpen(next);
    onConnectionsOpenChange?.(next);
  };

  // Subscribe only to connected-tab header metadata so typing SQL in the editor never re-renders ConnectionBar.
  const openConnectionsKey = store((s) =>
    s.tabs
      .filter((t) => Boolean(t.connection))
      .map(
        (t) =>
          `${t.id}\u0000${t.title}\u0000${t.connection!.engine}\u0000${t.connectedMeta?.colorTag ?? ""}`,
      )
      .join("\u0001"),
  );
  const openConnections = useMemo(() => {
    if (!openConnectionsKey) return [];
    return openConnectionsKey.split("\u0001").map((entry) => {
      const [id = "", title = "", eng = "sqlite", colorTag = ""] = entry.split("\u0000");
      return {
        id,
        title,
        engine: eng as EngineId,
        colorTag: (colorTag || undefined) as ConnectionColorTag | undefined,
      };
    });
  }, [openConnectionsKey]);
  const activeTabId = store((s) => s.activeTabId);
  const switchTab = store((s) => s.switchTab);
  const engine = store((s) => s.engine);
  const activeParadigm = store((s) => s.activeParadigm);
  const filePath = store((s) => s.filePath);
  const host = store((s) => s.host);
  const port = store((s) => s.port);
  const database = store((s) => s.database);
  const mongoUri = store((s) => s.mongoUri);
  const redisTopologyMode = store((s) => s.redisTopologyMode);
  const redisUrl = store((s) => s.redisUrl);
  const redisNodes = store((s) => s.redisNodes);
  const endpointUrl = store((s) => s.endpointUrl);
  const snowflakeAccount = store((s) => s.snowflakeAccount);
  const awsRegion = store((s) => s.awsRegion);
  const athenaWorkgroup = store((s) => s.athenaWorkgroup);
  const firestoreProjectId = store((s) => s.firestoreProjectId);
  const firestoreDatabase = store((s) => s.firestoreDatabase);
  const spannerProjectId = store((s) => s.spannerProjectId);
  const spannerDatabaseId = store((s) => s.spannerDatabaseId);
  const environment = store((s) => s.environment);
  const readOnly = store((s) => s.readOnly);
  const appSettings = store((s) => s.appSettings);
  const securityPolicy = store((s) => s.securityPolicy);
  const connection = store((s) => s.connection);
  const connectedMeta = store((s) => s.connectedMeta);
  const databases = store((s) => s.databases);
  const activeDatabase = store((s) => s.activeDatabase);
  const schema = store((s) => s.schema);
  const activeSchema = store((s) => s.activeSchema);
  const isConnecting = store((s) => s.isConnecting);
  const connect = store((s) => s.connect);
  const disconnect = store((s) => s.disconnect);
  const setReadOnly = store((s) => s.setReadOnly);
  const setActiveParadigm = store((s) => s.setActiveParadigm);
  const switchDatabase = store((s) => s.switchDatabase);
  const switchSchema = store((s) => s.switchSchema);
  const toggleAirGapped = store((s) => s.toggleAirGapped);
  const setTheme = store((s) => s.setTheme);
  const setLocale = store((s) => s.setLocale);
  const savedWorkspaces = store((s) => s.savedWorkspaces);

  const isConnected = Boolean(connection);
  const activeEngine = connection?.engine ?? engine;
  const activeEnv = connection?.environment ?? environment;
  const activeRo = connection?.readOnly ?? readOnly;
  const forcedRo = isReadOnlyForcedByPolicy(activeEnv, securityPolicy);
  const airGapped = securityPolicy?.airGapped ?? appSettings.air_gapped;
  const enterpriseLocked = Boolean(securityPolicy?.managedByEnterprisePolicy);
  const isLight = appSettings.theme === "light";
  const engineMeta = getEngineMeta(activeEngine);

  // Always redact any embedded URI passwords before rendering in header text or tooltip title (P0 + H5)
  const targetSummary = (() => {
    if (isConnected && connectedMeta?.targetSummaryRedacted) {
      return sanitizeUriPassword(connectedMeta.targetSummaryRedacted);
    }
    switch (activeEngine) {
      case "sqlite":
        return filePath || ":memory:";
      case "duck_db":
        return endpointUrl ? sanitizeUriPassword(endpointUrl) : filePath || ":memory:";
      case "snowflake":
        return snowflakeAccount
          ? `${snowflakeAccount}${database ? `/${database}` : ""}`
          : "Snowflake";
      case "athena":
        return `athena:${awsRegion || "us-east-1"}${athenaWorkgroup ? `/${athenaWorkgroup}` : ""}`;
      case "oracle":
        return sanitizeUriPassword(endpointUrl || "https://localhost/ords");
      case "cosmos_db":
        return `${sanitizeUriPassword(endpointUrl || "Cosmos DB")}${database ? `/${database}` : ""}`;
      case "firestore":
        return `${firestoreProjectId || "project"}/${firestoreDatabase || "(default)"}`;
      case "cloud_spanner":
        return spannerProjectId
          ? `${spannerProjectId}/${spannerDatabaseId || "db"}`
          : "Cloud Spanner";
      case "mongo_db":
        return sanitizeUriPassword(mongoUri || "mongodb://127.0.0.1:27017");
      case "redis":
      case "valkey":
        return redisTopologyMode === "standalone"
          ? sanitizeUriPassword(redisUrl || "redis://127.0.0.1:6379")
          : sanitizeUriList(redisNodes) || `${engineMeta.shortLabel} (${redisTopologyMode})`;
      case "libsql":
      case "elasticsearch":
      case "couch_db":
        return sanitizeUriPassword(endpointUrl || `${host}:${port}`);
      default:
        return `${host}:${port}${database ? `/${database}` : ""}`;
    }
  })();

  const envAccentBorder =
    activeEnv === "production"
      ? "border-t-2 border-t-[var(--env-prod)] bg-[var(--env-prod-soft)]/45"
      : activeEnv === "staging"
        ? "border-t-2 border-t-[var(--env-staging)] bg-[var(--bg-surface)]"
        : "border-t-2 border-t-transparent bg-[var(--bg-surface)]";

  const activeLocaleMeta = SUPPORTED_LOCALES.find((l) => l.id === locale) ?? SUPPORTED_LOCALES[0]!;

  return (
    <>
      <header
        data-env={activeEnv}
        className={`flex h-12 shrink-0 items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-3 ${envAccentBorder}`}
      >
        {/* Left: Brand + Active Connection / Switcher + Multi-DB */}
        <div className="flex min-w-0 items-center gap-2">
          <div className="flex shrink-0 items-center gap-1.5 pr-1">
            <CairnLogoMark size={20} />
            <span className="text-sm font-semibold tracking-tight text-[var(--text-primary)]">
              {t("app.name")}
            </span>
          </div>

          <button
            type="button"
            onClick={() => setModalOpen(true)}
            title={targetSummary}
            className="inline-flex max-w-[260px] min-w-0 items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs text-[var(--text-primary)] transition hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)]"
          >
            <span
              className="h-2 w-2 shrink-0 rounded-full"
              style={{
                backgroundColor: isConnected
                  ? getColorTagCssVar(connectedMeta?.colorTag)
                  : "var(--text-muted)",
              }}
            />
            <span className="shrink-0 font-medium">{t("header.connections")}</span>
            <span className="truncate font-mono text-[11px] text-[var(--text-secondary)]">
              · {connectedMeta?.connectionName && isConnected ? connectedMeta.connectionName : targetSummary}
            </span>
          </button>

          {/* Open Connections quick-switcher when >1 connection is active */}
          {openConnections.length > 1 && (
            <PopoverMenu
              align="left"
              widthClass="w-64"
              trigger={({ toggle }) => (
                <button
                  type="button"
                  onClick={toggle}
                  title={t("header.openConnections")}
                  className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 py-1 text-[11px] font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                >
                  <span className="tabular-nums">{openConnections.length}</span>
                  <IconChevronDown size={11} />
                </button>
              )}
            >
              {({ close }) => (
                <div className="px-1">
                  <div className="px-2 py-1 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                    {t("header.openConnections")}
                  </div>
                  {openConnections.map((tab) => (
                    <button
                      key={tab.id}
                      type="button"
                      onClick={() => {
                        switchTab(tab.id);
                        close();
                      }}
                      className={`flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-left text-xs ${
                        tab.id === activeTabId
                          ? "bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                          : "hover:bg-[var(--bg-hover)]"
                      }`}
                    >
                      <span className="flex min-w-0 items-center gap-1.5">
                        <span
                          className="h-2 w-2 shrink-0 rounded-full"
                          style={{
                            backgroundColor: getColorTagCssVar(tab.colorTag),
                          }}
                        />
                        <span className="truncate">{tab.title}</span>
                      </span>
                      <span className="shrink-0 text-[10px] text-[var(--text-muted)]">
                        {getEngineMeta(tab.engine).shortLabel}
                      </span>
                    </button>
                  ))}
                  <div className="my-1 border-t border-[var(--border-subtle)]" />
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      setModalOpen(true);
                    }}
                    className="flex w-full items-center gap-1.5 rounded-lg px-2 py-1.5 text-xs text-[var(--accent)] hover:bg-[var(--accent-soft)]"
                  >
                    <IconPlus size={12} />
                    {t("header.newConnection")}
                  </button>
                </div>
              )}
            </PopoverMenu>
          )}

          {/* Connected Context Pills: TLS/SSH derived strictly from connectedMeta, Multi-DB, Env, RO */}
          {isConnected ? (
            <div className="flex shrink-0 items-center gap-1.5">
              {connectedMeta?.tls && (
                <span className="rounded-md bg-[var(--env-dev-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--env-dev)]">
                  TLS
                </span>
              )}
              {connectedMeta?.ssh && (
                <span className="rounded-md bg-[var(--status-info-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--status-info)]">
                  SSH
                </span>
              )}

              {databases.length > 1 && (
                <select
                  aria-label={t("header.switchDatabase")}
                  value={activeDatabase ?? ""}
                  onChange={(e) => void switchDatabase(e.target.value)}
                  className="max-w-[140px] rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-[11px] font-medium text-[var(--text-primary)]"
                >
                  {databases.map((db) => (
                    <option key={db} value={db}>
                      {db}
                    </option>
                  ))}
                </select>
              )}

              {schema && schema.namespaces.length > 1 && (
                <select
                  data-testid="in-place-schema-switcher"
                  aria-label={t("header.switchSchema")}
                  value={activeSchema ?? schema.namespaces[0]?.name ?? ""}
                  onChange={(e) => void switchSchema(e.target.value)}
                  className="max-w-[130px] rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 font-mono text-[11px] text-[var(--text-primary)]"
                >
                  {schema.namespaces.map((ns) => (
                    <option key={ns.name} value={ns.name}>
                      {ns.name}
                    </option>
                  ))}
                </select>
              )}

              {activeEnv !== "development" && (
                <span
                  className={`rounded-md px-1.5 py-0.5 text-[10px] font-semibold tracking-wide ${
                    activeEnv === "production"
                      ? "bg-[var(--env-prod-soft)] text-[var(--env-prod)]"
                      : "bg-[var(--env-staging-soft)] text-[var(--env-staging)]"
                  }`}
                >
                  {activeEnv === "production"
                    ? t("header.productionBadge")
                    : t("header.stagingBadge")}
                </span>
              )}

              <button
                type="button"
                disabled={forcedRo}
                onClick={() => setReadOnly(!activeRo)}
                title={
                  forcedRo
                    ? "Read-Only enforced by enterprise policy on Production"
                    : "Toggle Read-Only / Read-Write"
                }
                className={`inline-flex items-center gap-1 rounded-lg border px-2 py-1 text-[11px] font-medium transition disabled:opacity-60 ${
                  activeRo
                    ? "border-[var(--border-strong)] bg-[var(--bg-elevated)] text-[var(--text-secondary)]"
                    : "border-[var(--env-dev)]/40 bg-[var(--env-dev-soft)] text-[var(--env-dev)]"
                }`}
              >
                {activeRo ? <IconLock size={11} /> : <IconUnlock size={11} />}
                <span className="hidden sm:inline">
                  {activeRo ? t("header.readOnly") : t("header.readWrite")}
                </span>
              </button>

              <button
                type="button"
                onClick={() => void disconnect()}
                className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                {t("header.disconnect")}
              </button>
            </div>
          ) : (
            <div className="flex shrink-0 items-center gap-1.5">
              {/* Quiet paradigm preview switcher only while disconnected */}
              <div className="hidden rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5 lg:inline-flex">
                {(
                  [
                    ["relational", "SQL"],
                    ["document", "Doc"],
                    ["key_value", "KV"],
                  ] as const satisfies readonly [ActiveParadigm, string][]
                ).map(([p, lbl]) => (
                  <button
                    key={p}
                    type="button"
                    onClick={() => setActiveParadigm(p)}
                    className={`rounded-md px-2 py-0.5 text-[11px] transition ${
                      activeParadigm === p
                        ? "bg-[var(--bg-surface)] font-medium text-[var(--text-primary)] shadow-xs"
                        : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    {lbl}
                  </button>
                ))}
              </div>

              <button
                type="button"
                disabled={isConnecting}
                onClick={() => void connect()}
                className="rounded-lg bg-[var(--accent-solid)] px-3 py-1 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:opacity-50"
              >
                {isConnecting ? t("header.connecting") : t("header.connect")}
              </button>
            </div>
          )}
        </div>

          {/* Right: Cloud, Saved, History, Tools ▾, Language, Theme */}
        <div className="flex min-w-0 shrink-0 items-center gap-1">
          {onOpenCloudExplorer && (
            <button
              type="button"
              onClick={onOpenCloudExplorer}
              title={t("cloud.explorerTitle")}
              aria-label={t("header.cloud")}
              className="inline-flex items-center gap-1 rounded-lg border border-transparent px-2 py-1 text-xs text-[var(--text-secondary)] hover:border-[var(--border-subtle)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              <IconCloud size={13} />
              <span className="hidden lg:inline">{t("header.cloud")}</span>
            </button>
          )}

          {onOpenSavedQueries && (
            <button
              type="button"
              onClick={onOpenSavedQueries}
              title={t("header.saved")}
              aria-label={t("header.saved")}
              className="inline-flex items-center gap-1 rounded-lg border border-transparent px-2 py-1 text-xs text-[var(--text-secondary)] hover:border-[var(--border-subtle)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              <IconBookmark size={13} />
              <span className="hidden xl:inline">{t("header.saved")}</span>
            </button>
          )}

          {onOpenHistory && (
            <button
              type="button"
              onClick={onOpenHistory}
              title={t("header.history")}
              aria-label={t("header.history")}
              className="inline-flex items-center gap-1 rounded-lg border border-transparent px-2 py-1 text-xs text-[var(--text-secondary)] hover:border-[var(--border-subtle)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              <IconHistory size={13} />
              <span className="hidden xl:inline">{t("header.history")}</span>
            </button>
          )}

          {/* Consolidated Tools ▾ PopoverMenu */}
          <PopoverMenu
            align="right"
            widthClass="w-60"
            trigger={({ toggle }) => (
              <button
                type="button"
                onClick={toggle}
                aria-label={t("header.tools")}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              >
                <IconWrench size={13} />
                <span>{t("header.tools")}</span>
                <IconChevronDown size={11} />
              </button>
            )}
          >
            {({ close }) => (
              <div className="max-h-[75vh] space-y-1 overflow-y-auto px-1.5 text-xs">
                <div className="px-2 pt-1 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                  {t("tools.schema")}
                </div>
                {onOpenQueryBuilder && (
                  <button
                    type="button"
                    data-testid="tools-query-builder-btn"
                    onClick={() => {
                      close();
                      onOpenQueryBuilder();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconSliders size={13} />
                    {t("tools.queryBuilder")}
                  </button>
                )}
                {onOpenErDiagram && (
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onOpenErDiagram();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconColumns size={13} />
                    {t("tools.erDiagram")}
                  </button>
                )}
                {onOpenSchemaDiff && (
                  <button
                    type="button"
                    data-testid="tools-schema-diff-btn"
                    onClick={() => {
                      close();
                      onOpenSchemaDiff();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconGitCompare size={13} />
                    {t("tools.schemaDiff")}
                  </button>
                )}
                {onOpenDatabaseSearch && (
                  <button
                    type="button"
                    data-testid="tools-database-search-btn"
                    onClick={() => {
                      close();
                      onOpenDatabaseSearch();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconSearch size={13} />
                    {t("tools.databaseSearch")}
                  </button>
                )}
                {onOpenDataDiff && (
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onOpenDataDiff();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconGitCompare size={13} />
                    {t("tools.dataDiff")}
                  </button>
                )}
                {onOpenCreateTable && (
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onOpenCreateTable();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconDatabase size={13} />
                    {t("tools.createTable")}
                  </button>
                )}

                <div className="my-1 border-t border-[var(--border-subtle)]" />
                <div className="px-2 pt-0.5 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                  {t("tools.dataTransfer")}
                </div>
                {onOpenImportWizard && (
                  <button
                    type="button"
                    data-testid="tools-import-wizard-btn"
                    onClick={() => {
                      close();
                      onOpenImportWizard();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconUpload size={13} />
                    {t("tools.importWizard")}
                  </button>
                )}
                {onOpenMockData && (
                  <button
                    type="button"
                    data-testid="tools-mock-data-btn"
                    onClick={() => {
                      close();
                      onOpenMockData();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconDatabase size={13} />
                    {t("tools.mockData")}
                  </button>
                )}
                {onOpenImport && (
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onOpenImport();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconUpload size={13} />
                    {t("tools.importData")}
                  </button>
                )}
                {onExportSqlDump && (
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onExportSqlDump();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconDownload size={13} />
                    {t("tools.exportDump")}
                  </button>
                )}
                {onExportExcel && (
                  <button
                    type="button"
                    data-testid="tools-export-xlsx-btn"
                    onClick={() => {
                      close();
                      onExportExcel();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconDownload size={13} />
                    {t("grid.exportXlsx")}
                  </button>
                )}
                {onExportMarkdown && (
                  <button
                    type="button"
                    data-testid="tools-export-md-btn"
                    onClick={() => {
                      close();
                      onExportMarkdown();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconDownload size={13} />
                    {t("grid.exportMarkdown")}
                  </button>
                )}

                {(onOpenInlineAi || onOpenIndexAdvisor || onOpenMcpServer) && (
                  <>
                    <div className="my-1 border-t border-[var(--border-subtle)]" />
                    <div className="px-2 pt-0.5 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                      {t("tools.aiSection")}
                    </div>
                    {onOpenMcpServer && (
                      <button
                        type="button"
                        data-testid="tools-mcp-server-btn"
                        onClick={() => {
                          close();
                          onOpenMcpServer();
                        }}
                        className="flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                      >
                        <span className="inline-flex items-center gap-2">
                          <IconTerminal size={13} />
                          {t("tools.mcpServer")}
                        </span>
                        <span className="font-mono text-[10px] text-[var(--text-muted)]">
                          MCP
                        </span>
                      </button>
                    )}
                    {onOpenInlineAi && (
                      <button
                        type="button"
                        data-testid="tools-inline-ai-btn"
                        onClick={() => {
                          close();
                          onOpenInlineAi();
                        }}
                        className="flex w-full items-center justify-between gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                      >
                        <span className="inline-flex items-center gap-2">
                          <IconSparkles size={13} />
                          {t("tools.inlineAi")}
                        </span>
                        <span className="font-mono text-[10px] text-[var(--text-muted)]">
                          Ctrl+I
                        </span>
                      </button>
                    )}
                    {onOpenIndexAdvisor && (
                      <button
                        type="button"
                        data-testid="tools-index-advisor-btn"
                        onClick={() => {
                          close();
                          onOpenIndexAdvisor();
                        }}
                        className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                      >
                        <IconSparkles size={13} />
                        {t("tools.indexAdvisor")}
                      </button>
                    )}
                  </>
                )}

                <div className="my-1 border-t border-[var(--border-subtle)]" />
                <div className="px-2 pt-0.5 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                  {t("tools.diagnostics")}
                </div>
                {onOpenActivityMonitor && (
                  <button
                    type="button"
                    data-testid="tools-activity-monitor-btn"
                    onClick={() => {
                      close();
                      onOpenActivityMonitor();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconActivity size={13} />
                    {t("tools.activityMonitor")}
                  </button>
                )}
                {onOpenServerMonitor && (
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onOpenServerMonitor();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconActivity size={13} />
                    {t("tools.serverMonitor")}
                  </button>
                )}
                {onToggleConsole && (
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onToggleConsole();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconTerminal size={13} />
                    {t("tools.activityConsole")}
                  </button>
                )}
                {onOpenKnownHosts && (
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onOpenKnownHosts();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconShield size={13} />
                    {t("tools.knownHosts")}
                  </button>
                )}
                {onOpenSecurity && (
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onOpenSecurity();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconShield size={13} />
                    {t("tools.securityUpdates")}
                  </button>
                )}

                <label className="flex w-full cursor-pointer items-center justify-between gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]">
                  <span className="inline-flex items-center gap-2">
                    <IconLock size={13} />
                    {t("header.airGapped")}
                  </span>
                  <input
                    type="checkbox"
                    aria-label="Air-Gapped"
                    checked={airGapped}
                    disabled={enterpriseLocked}
                    onChange={(e) => void toggleAirGapped(e.target.checked)}
                  />
                </label>

                {onSaveWorkspace && (
                  <>
                    <div className="my-1 border-t border-[var(--border-subtle)]" />
                    <div className="px-2 pt-0.5 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                      {t("tools.workspaces")}
                    </div>
                    <form
                      onSubmit={(e) => {
                        e.preventDefault();
                        const trimmed = workspaceNameDraft.trim();
                        if (!trimmed) return;
                        onSaveWorkspace(trimmed);
                        setWorkspaceNameDraft("");
                      }}
                      className="flex items-center gap-1 px-1.5 py-1"
                    >
                      <input
                        type="text"
                        data-testid="tools-workspace-name-input"
                        aria-label={t("tools.saveWorkspace")}
                        value={workspaceNameDraft}
                        onChange={(e) => setWorkspaceNameDraft(e.target.value)}
                        placeholder={t("tools.workspaceNamePlaceholder")}
                        className="min-w-0 flex-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-[11px] text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
                      />
                      <button
                        type="submit"
                        data-testid="tools-save-workspace-btn"
                        disabled={!workspaceNameDraft.trim()}
                        className="shrink-0 rounded-md bg-[var(--accent-solid)] px-2 py-1 text-[10px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
                      >
                        {t("common.save")}
                      </button>
                    </form>
                    {savedWorkspaces.length > 0 ? (
                      <div className="max-h-28 space-y-0.5 overflow-y-auto px-0.5">
                        {savedWorkspaces.map((ws) => (
                          <div
                            key={ws.id}
                            className="flex items-center justify-between gap-1 rounded-lg px-1.5 py-1 hover:bg-[var(--bg-hover)]"
                          >
                            <button
                              type="button"
                              data-testid={`tools-restore-workspace-${ws.id}`}
                              onClick={() => {
                                onRestoreWorkspace?.(ws.id);
                                close();
                              }}
                              className="flex min-w-0 flex-1 items-center gap-1.5 text-left text-[11px] text-[var(--text-primary)]"
                            >
                              <IconFolder size={11} className="shrink-0 text-[var(--text-muted)]" />
                              <span className="truncate">{ws.name}</span>
                              <span className="shrink-0 text-[10px] text-[var(--text-muted)]">
                                ({ws.tabs.length})
                              </span>
                            </button>
                            {onDeleteWorkspace && (
                              <button
                                type="button"
                                aria-label={`Delete workspace ${ws.name}`}
                                onClick={() => onDeleteWorkspace(ws.id)}
                                className="shrink-0 rounded p-0.5 text-[var(--text-muted)] hover:text-[var(--env-prod)]"
                              >
                                <IconTrash size={11} />
                              </button>
                            )}
                          </div>
                        ))}
                      </div>
                    ) : null}
                  </>
                )}

                {onOpenShortcuts && (
                  <button
                    type="button"
                    onClick={() => {
                      close();
                      onOpenShortcuts();
                    }}
                    className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                  >
                    <IconKeyboard size={13} />
                    {t("tools.shortcuts")}
                  </button>
                )}
              </div>
            )}
          </PopoverMenu>

          {/* 4-Language Switcher (EN / 日本語 / 中文 / ES) */}
          <PopoverMenu
            align="right"
            widthClass="w-36"
            trigger={({ toggle }) => (
              <button
                type="button"
                onClick={toggle}
                aria-label={t("header.language")}
                title={t("header.language")}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-[11px] font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <IconGlobe size={13} />
                <span>{activeLocaleMeta.shortLabel}</span>
              </button>
            )}
          >
            {({ close }) => (
              <div className="px-1 text-xs">
                {SUPPORTED_LOCALES.map((loc) => (
                  <button
                    key={loc.id}
                    type="button"
                    onClick={() => {
                      void setLocale(loc.id);
                      close();
                    }}
                    className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 ${
                      locale === loc.id
                        ? "bg-[var(--accent-soft)] font-semibold text-[var(--accent)]"
                        : "hover:bg-[var(--bg-hover)]"
                    }`}
                  >
                    <span>{loc.nativeLabel}</span>
                    <span className="text-[10px] text-[var(--text-muted)]">{loc.shortLabel}</span>
                  </button>
                ))}
              </div>
            )}
          </PopoverMenu>

          {/* Light / Dark Theme Toggle (Clean SVG — zero emoji/tofu!) */}
          <button
            type="button"
            onClick={() => void setTheme(isLight ? "dark" : "light")}
            aria-label={isLight ? t("header.themeDark") : t("header.themeLight")}
            title={isLight ? t("header.themeDark") : t("header.themeLight")}
            className="flex h-7 w-7 items-center justify-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {isLight ? <IconMoon size={14} /> : <IconSun size={14} />}
          </button>
        </div>
      </header>

      {modalOpen ? (
        <ConnectionModal open={modalOpen} onClose={() => setModalOpen(false)} store={store} />
      ) : null}
    </>
  );
}
