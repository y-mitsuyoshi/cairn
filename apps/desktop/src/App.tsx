import { Suspense, lazy, memo, useCallback, useEffect, useMemo, useRef, useState } from "react";

import { ConnectionBar } from "./components/ConnectionBar";
import { SchemaExplorer } from "./components/SchemaExplorer";
import type {
  SqlEditorHandle,
  SqlGoToDefinitionTarget,
  SqlInlineAiSelection,
} from "./components/SqlEditor";
import type { AiAdvisorMode } from "./components/ai/AiAdvisorPanel";
import type {
  GridFkJumpPayload,
  GridForeignKeyRef,
  GridReverseForeignKeyRef,
} from "./components/VirtualResultGrid";
import { UpdateBanner } from "./components/UpdateBanner";
import { WelcomeWorkspace } from "./components/WelcomeWorkspace";
import { ScriptStructurePopover } from "./components/editor/ScriptStructurePopover";
import { PendingChangesBar } from "./components/grid/PendingChangesBar";
import type { PaletteCommand } from "./components/palette/CommandPalette";
import { ErrorBanner } from "./components/ui/ErrorBanner";
import {
  IconChevronDown,
  IconClose,
  IconColumns,
  IconCopy,
  IconGitCompare,
  IconHistory,
  IconMessageSquare,
  IconPin,
  IconPlay,
  IconPlus,
  IconSearch,
  IconSparkles,
} from "./components/ui/Icons";
import { Kbd } from "./components/ui/Kbd";
import { PopoverMenu } from "./components/ui/PopoverMenu";
import { StatusBar } from "./components/ui/StatusBar";
import { ToastContainer } from "./components/ui/ToastContainer";
import { SUPPORTED_LOCALES, useI18n } from "./i18n";
import {
  type CloudDiscoveredResource,
  type DbObjectSummary,
  type EngineId,
  type EnvironmentTag,
  type ParamBindValue,
  type QueryParamSpec,
  type QueryResultMeta,
  type TableMeta,
  isAiProviderConfigured,
  isTauriRuntime,
} from "./ipc/tauriClient";
import {
  type ActiveParadigm,
  type WorkspaceMode,
  useSessionStore,
} from "./store/sessionStore";
import { resolveTableColumnTypes, useStagingStore } from "./store/stagingStore";
import { useToastStore } from "./store/toastStore";
import {
  type ConnectionColorTag,
  engineToParadigm,
  getColorTagCssVar,
  getEngineMeta,
} from "./utils/engineCatalog";
import type { ErrorRecoveryAction } from "./utils/errorDiagnosis";
import { quoteQualifiedTableName, quoteSqlIdentifier } from "./utils/exportData";
import { recordLocalHistorySnapshot } from "./utils/localHistory";
import {
  type SqlExecutionMode,
  extractExecutionTarget,
} from "./utils/sqlExecutionScope";
import type { SqlDiagnostic } from "./utils/sqlAnalysis";
import {
  type NamedSqlParam,
  type SqlParamBinding,
  bindNamedSqlParams,
  extractNamedSqlParams,
} from "./utils/sqlParams";
import { buildSelectLimitSql, engineToSqlDialect, findTableMeta } from "./utils/sqlUtils";

const LazySqlEditor = lazy(() =>
  import("./components/SqlEditor").then((m) => ({ default: m.SqlEditor })),
);
const LazyVirtualResultGrid = lazy(() =>
  import("./components/VirtualResultGrid").then((m) => ({ default: m.VirtualResultGrid })),
);
const LazyTableStructureView = lazy(() =>
  import("./components/table/TableStructureView").then((m) => ({
    default: m.TableStructureView,
  })),
);
const LazyTableRelationsView = lazy(() =>
  import("./components/table/TableRelationsView").then((m) => ({
    default: m.TableRelationsView,
  })),
);
const LazyTableInfoView = lazy(() =>
  import("./components/table/TableInfoView").then((m) => ({ default: m.TableInfoView })),
);
const LazyErDiagramView = lazy(() =>
  import("./components/er/ErDiagramView").then((m) => ({ default: m.ErDiagramView })),
);
const LazyActivityConsoleDrawer = lazy(() =>
  import("./components/console/ActivityConsoleDrawer").then((m) => ({
    default: m.ActivityConsoleDrawer,
  })),
);
const LazyDocumentViewer = lazy(() =>
  import("./components/document/DocumentViewer").then((m) => ({ default: m.DocumentViewer })),
);
const LazyKeyValueBrowser = lazy(() =>
  import("./components/kv/KeyValueBrowser").then((m) => ({ default: m.KeyValueBrowser })),
);
const LazyCommandPalette = lazy(() =>
  import("./components/palette/CommandPalette").then((m) => ({ default: m.CommandPalette })),
);
const LazyStagingDiffModal = lazy(() =>
  import("./components/diff/StagingDiffModal").then((m) => ({ default: m.StagingDiffModal })),
);
const LazyQueryHistoryDrawer = lazy(() =>
  import("./components/modals/QueryHistoryDrawer").then((m) => ({
    default: m.QueryHistoryDrawer,
  })),
);
const LazyKnownHostsModal = lazy(() =>
  import("./components/modals/KnownHostsModal").then((m) => ({ default: m.KnownHostsModal })),
);
const LazyTableDdlModal = lazy(() =>
  import("./components/modals/TableDdlModal").then((m) => ({ default: m.TableDdlModal })),
);
const LazyErDiagramModal = lazy(() =>
  import("./components/modals/ErDiagramModal").then((m) => ({ default: m.ErDiagramModal })),
);
const LazyExplainPlanModal = lazy(() =>
  import("./components/modals/ExplainPlanModal").then((m) => ({ default: m.ExplainPlanModal })),
);
const LazySavedQueriesDrawer = lazy(() =>
  import("./components/modals/SavedQueriesDrawer").then((m) => ({
    default: m.SavedQueriesDrawer,
  })),
);
const LazyQueryParamsModal = lazy(() =>
  import("./components/modals/QueryParamsModal").then((m) => ({ default: m.QueryParamsModal })),
);
const LazySqlParamsModal = lazy(() =>
  import("./components/modals/SqlParamsModal").then((m) => ({ default: m.SqlParamsModal })),
);
const LazyDatabaseSearchModal = lazy(() =>
  import("./components/modals/DatabaseSearchModal").then((m) => ({
    default: m.DatabaseSearchModal,
  })),
);
const LazyDataImportModal = lazy(() =>
  import("./components/modals/DataImportModal").then((m) => ({ default: m.DataImportModal })),
);
const LazyServerMonitorModal = lazy(() =>
  import("./components/modals/ServerMonitorModal").then((m) => ({
    default: m.ServerMonitorModal,
  })),
);
const LazySecurityUpdatesModal = lazy(() =>
  import("./components/modals/SecurityUpdatesModal").then((m) => ({
    default: m.SecurityUpdatesModal,
  })),
);
const LazyCreateTableModal = lazy(() =>
  import("./components/modals/CreateTableModal").then((m) => ({ default: m.CreateTableModal })),
);
const LazySchemaDiffModal = lazy(() =>
  import("./components/modals/SchemaDiffModal").then((m) => ({ default: m.SchemaDiffModal })),
);
const LazyResultCompareModal = lazy(() =>
  import("./components/results/ResultCompareModal").then((m) => ({
    default: m.ResultCompareModal,
  })),
);
const LazyLocalHistoryModal = lazy(() =>
  import("./components/editor/LocalHistoryModal").then((m) => ({
    default: m.LocalHistoryModal,
  })),
);
const LazyNotebookConsoleView = lazy(() =>
  import("./components/editor/NotebookConsoleView").then((m) => ({
    default: m.NotebookConsoleView,
  })),
);
const LazyShortcutsModal = lazy(() =>
  import("./components/modals/ShortcutsModal").then((m) => ({ default: m.ShortcutsModal })),
);
const LazyAiAssistantDrawer = lazy(() =>
  import("./components/ai/AiAssistantDrawer").then((m) => ({ default: m.AiAssistantDrawer })),
);
const LazyCloudExplorerModal = lazy(() =>
  import("./components/cloud/CloudExplorerModal").then((m) => ({
    default: m.CloudExplorerModal,
  })),
);
const LazyInlineAiBar = lazy(() =>
  import("./components/editor/InlineAiBar").then((m) => ({ default: m.InlineAiBar })),
);
const LazyAiAdvisorPanel = lazy(() =>
  import("./components/ai/AiAdvisorPanel").then((m) => ({ default: m.AiAdvisorPanel })),
);
const LazyVisualQueryBuilderModal = lazy(() =>
  import("./components/modals/VisualQueryBuilderModal").then((m) => ({
    default: m.VisualQueryBuilderModal,
  })),
);
const LazyMockDataModal = lazy(() =>
  import("./components/modals/MockDataModal").then((m) => ({ default: m.MockDataModal })),
);
const LazyImportWizardModal = lazy(() =>
  import("./components/modals/ImportWizardModal").then((m) => ({
    default: m.ImportWizardModal,
  })),
);
const LazyActivityMonitorModal = lazy(() =>
  import("./components/modals/ActivityMonitorModal").then((m) => ({
    default: m.ActivityMonitorModal,
  })),
);
const LazyMcpServerModal = lazy(() =>
  import("./components/modals/McpServerModal").then((m) => ({
    default: m.McpServerModal,
  })),
);

export interface AppProps {
  store?: typeof useSessionStore | undefined;
}

/** Row 1 of the Warm Cairn Studio 2-row shell: slim Workspace Tab Strip + Cmd/Ctrl+K trigger. */
const WorkspaceTabBar = memo(function WorkspaceTabBar({
  store,
  onOpenDiff,
  onOpenPalette,
  onToggleAi,
}: {
  store: typeof useSessionStore;
  onOpenDiff: () => void;
  onOpenPalette: () => void;
  onToggleAi: () => void;
}) {
  const { t } = useI18n();
  // Subscribe only to tab header metadata so SQL typing never re-renders the tab strip.
  const tabsMetaKey = store((s) =>
    s.tabs
      .map(
        (tab) =>
          `${tab.id}\u0000${tab.title}\u0000${tab.connection?.engine ?? ""}\u0000${tab.connection?.environment ?? ""}\u0000${tab.connectedMeta?.colorTag ?? ""}`,
      )
      .join("\u0001"),
  );
  const tabSummaries = useMemo(() => {
    if (!tabsMetaKey) return [];
    return tabsMetaKey.split("\u0001").map((entry) => {
      const [id = "", title = "", eng = "", env = "", colorTag = ""] = entry.split("\u0000");
      return {
        id,
        title,
        engine: (eng || null) as EngineId | null,
        environment: (env || null) as EnvironmentTag | null,
        colorTag: (colorTag || undefined) as ConnectionColorTag | undefined,
      };
    });
  }, [tabsMetaKey]);
  const activeTabId = store((s) => s.activeTabId);
  const connectionEnv = store((s) => s.connection?.environment ?? null);
  const environment = store((s) => s.environment);
  const aiConfig = store((s) => s.aiConfig);
  const aiDrawerOpen = store((s) => s.aiDrawerOpen);
  const addTab = store((s) => s.addTab);
  const closeTab = store((s) => s.closeTab);
  const duplicateTab = store((s) => s.duplicateTab);
  const switchTab = store((s) => s.switchTab);
  const renameTab = store((s) => s.renameTab);

  const [renamingTabId, setRenamingTabId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");

  const updatesCount = useStagingStore(
    (s) => Object.keys(s.updates).length + s.inserts.length + Object.keys(s.deletes).length,
  );

  const isProd = (connectionEnv ?? environment) === "production";
  const aiConfigured = isAiProviderConfigured(aiConfig);

  const commitRename = () => {
    if (renamingTabId) {
      if (renameDraft.trim()) {
        renameTab(renamingTabId, renameDraft.trim());
      }
      setRenamingTabId(null);
    }
  };

  return (
    <div
      className={`flex h-9 shrink-0 items-center gap-1 overflow-x-auto border-b px-2.5 text-xs select-none ${
        isProd
          ? "border-[var(--env-prod)]/35 bg-[var(--env-prod-soft)]"
          : "border-[var(--border-subtle)] bg-[var(--bg-canvas)]"
      }`}
    >
      <div role="tablist" aria-label="Workspace tabs" className="flex items-center gap-1">
        {tabSummaries.map((tab) => {
          const isActive = tab.id === activeTabId;
          const tabEnv = tab.environment;
          const tabConnected = Boolean(tab.engine);
          const dotColor = tab.colorTag
            ? getColorTagCssVar(tab.colorTag)
            : tabEnv === "production"
              ? "var(--env-prod)"
              : tabEnv === "staging"
                ? "var(--env-staging)"
                : "var(--env-dev)";

          return (
            <div
              key={tab.id}
              role="tab"
              aria-selected={isActive}
              title={
                tab.engine && tab.environment
                  ? `${tab.title} — ${getEngineMeta(tab.engine).label} (${tab.environment})`
                  : `${tab.title} (double-click to rename)`
              }
              className={`group flex h-7 items-center gap-1 rounded-lg border px-2 text-[11px] transition ${
                isActive
                  ? tabEnv === "production"
                    ? "border-[var(--env-prod)]/50 bg-[var(--bg-surface)] font-semibold text-[var(--text-primary)] shadow-2xs"
                    : "border-[var(--border-strong)] bg-[var(--bg-surface)] font-semibold text-[var(--text-primary)] shadow-2xs"
                  : "border-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              }`}
            >
              {renamingTabId === tab.id ? (
                <input
                  type="text"
                  aria-label="Rename tab"
                  autoFocus
                  value={renameDraft}
                  onChange={(e) => setRenameDraft(e.target.value)}
                  onBlur={commitRename}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      commitRename();
                    } else if (e.key === "Escape") {
                      e.preventDefault();
                      setRenamingTabId(null);
                    }
                  }}
                  className="w-28 rounded border border-[var(--accent)] bg-[var(--bg-canvas)] px-1 py-0 text-[11px] text-[var(--text-primary)] focus:outline-none"
                />
              ) : (
                <button
                  type="button"
                  onClick={() => switchTab(tab.id)}
                  onDoubleClick={() => {
                    setRenamingTabId(tab.id);
                    setRenameDraft(tab.title);
                  }}
                  className="flex max-w-40 items-center gap-1.5 truncate text-left"
                >
                  {tabConnected ? (
                    <span
                      className="inline-block h-2 w-2 shrink-0 rounded-full"
                      style={{ backgroundColor: dotColor }}
                    />
                  ) : null}
                  <span className="truncate">{tab.title}</span>
                </button>
              )}

              <button
                type="button"
                aria-label={`Duplicate tab ${tab.title}`}
                title={t("app.duplicateTab")}
                onClick={() => duplicateTab(tab.id)}
                className="hidden rounded p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] group-hover:inline-flex"
              >
                <IconCopy size={10} />
              </button>
              {tabSummaries.length > 1 ? (
                <button
                  type="button"
                  aria-label={`Close tab ${tab.title}`}
                  title={t("app.closeTab")}
                  onClick={() => void closeTab(tab.id)}
                  className="rounded p-0.5 text-[var(--text-muted)] hover:bg-[var(--env-prod-soft)] hover:text-[var(--env-prod)]"
                >
                  <IconClose size={10} />
                </button>
              ) : null}
            </div>
          );
        })}
      </div>

      <button
        type="button"
        aria-label="New workspace tab"
        title={`${t("app.newTab")} (Cmd/Ctrl+T)`}
        onClick={() => addTab()}
        className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
      >
        <IconPlus size={12} />
      </button>

      <div className="ml-auto flex shrink-0 items-center gap-1.5">
        {updatesCount > 0 ? (
          <button
            type="button"
            onClick={onOpenDiff}
            className="rounded-lg border border-[var(--env-staging)]/50 bg-[var(--env-staging-soft)] px-2 py-0.5 text-[11px] font-semibold text-[var(--env-staging)] hover:opacity-90"
          >
            SQL Diff ({updatesCount})
          </button>
        ) : null}
        <button
          type="button"
          onClick={onToggleAi}
          aria-label={t("ai.title")}
          aria-pressed={aiDrawerOpen}
          title={`${t("ai.title")} (Cmd/Ctrl+Shift+A)`}
          className={`inline-flex items-center gap-1.5 rounded-lg border px-2 py-0.5 text-[11px] font-medium transition ${
            aiDrawerOpen
              ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)]"
              : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          }`}
        >
          <IconMessageSquare size={11} />
          <span>{t("ai.buttonLabel")}</span>
          {aiConfigured ? (
            <span
              data-testid="ai-configured-dot"
              className="inline-block h-1.5 w-1.5 rounded-full bg-[var(--env-dev)]"
            />
          ) : null}
        </button>
        <button
          type="button"
          onClick={onOpenPalette}
          className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        >
          <IconSearch size={11} />
          <Kbd shortcut="Mod+K" />
        </button>
      </div>
    </div>
  );
});

function getTabConnectionId(
  state: ReturnType<typeof useSessionStore.getState>,
  tabId: string,
): string | null {
  if (state.activeTabId === tabId) {
    return state.connection?.connectionId ?? null;
  }
  return state.tabs.find((tab) => tab.id === tabId)?.connection?.connectionId ?? null;
}

/** Isolated SQL Editor + Toolbar section so typing keystrokes never re-renders SchemaExplorer or Grid. */
const SqlEditorSection = memo(function SqlEditorSection({
  store,
  heightPx,
  onOpenSavedQueries,
  onOpenLocalHistory,
  onPromptParams,
  onPromptNamedParams,
  onGoToDefinition,
  onCursorOffsetChange,
  inlineAiOpen,
  inlineAiTabId,
  inlineAiSelection,
  onOpenInlineAi,
  onCloseInlineAi,
}: {
  store: typeof useSessionStore;
  heightPx: number;
  onOpenSavedQueries: () => void;
  onOpenLocalHistory: () => void;
  onPromptParams: (
    sql: string,
    specs: QueryParamSpec[],
    mode: "execute" | "explain" | "explain_analyze",
    originTabId: string,
  ) => void;
  onPromptNamedParams: (
    sql: string,
    params: NamedSqlParam[],
    mode: "execute" | "explain" | "explain_analyze",
    originTabId: string,
  ) => void;
  onGoToDefinition: (target: SqlGoToDefinitionTarget) => void;
  onCursorOffsetChange: (byteOffset: number) => void;
  inlineAiOpen: boolean;
  inlineAiTabId: string | null;
  inlineAiSelection: SqlInlineAiSelection | null;
  onOpenInlineAi: (selection?: SqlInlineAiSelection | null) => void;
  onCloseInlineAi: () => void;
}) {
  const { t } = useI18n();
  const editorRef = useRef<SqlEditorHandle | null>(null);
  const lastRecordedEditSqlRef = useRef<string>("");
  const [schemaDiagnostics, setSchemaDiagnostics] = useState<SqlDiagnostic[]>([]);
  const activeTabId = store((s) => s.activeTabId);
  const activeTabTitle = store(
    (s) => s.tabs.find((tab) => tab.id === s.activeTabId)?.title ?? "Query",
  );
  const activeTabIdsKey = store((s) => s.tabs.map((tab) => tab.id).join("\u0000"));
  const activeTabIds = useMemo(
    () => activeTabIdsKey.split("\u0000").filter(Boolean),
    [activeTabIdsKey],
  );
  const connection = store((s) => s.connection);
  const engine = store((s) => s.engine);
  const spannerDialect = store((s) => s.spannerDialect);
  const schema = store((s) => s.schema);
  const sql = store((s) => s.sql);
  const sqlViewMode = store((s) => s.sqlViewMode);
  const sqlExecutionMode = store((s) => s.sqlExecutionMode);
  const txMode = store((s) => s.txMode);
  const inManualTx = store((s) => s.inManualTx);
  const theme = store((s) => s.appSettings.theme);
  const airGappedSetting = store((s) => s.appSettings.air_gapped);
  const policyAirGapped = store((s) => Boolean(s.securityPolicy?.airGapped));
  const aiConfig = store((s) => s.aiConfig);
  const aiRequireSchemaApproval = store((s) => s.aiRequireSchemaApproval);
  const aiSchemaApprovedForSession = store((s) => s.aiSchemaApprovedForSession);
  const liveTemplates = store((s) => s.liveTemplates);
  const environment = store((s) => s.environment);
  const isExecuting = store((s) => s.isExecuting);

  const setSql = store((s) => s.setSql);
  const setSqlViewMode = store((s) => s.setSqlViewMode);
  const setSqlExecutionMode = store((s) => s.setSqlExecutionMode);
  const setTxMode = store((s) => s.setTxMode);
  const commitManualTx = store((s) => s.commitManualTx);
  const rollbackManualTx = store((s) => s.rollbackManualTx);
  const extractSqlParams = store((s) => s.extractSqlParams);
  const executeQuery = store((s) => s.executeQuery);
  const executeSqlText = store((s) => s.executeSqlText);
  const runStatementAtCursor = store((s) => s.runStatementAtCursor);
  const formatActiveSql = store((s) => s.formatActiveSql);
  const explainActiveSql = store((s) => s.explainActiveSql);
  const cancelActiveQuery = store((s) => s.cancelActiveQuery);
  const openAiDrawer = store((s) => s.openAiDrawer);
  const sendAiAssist = store((s) => s.sendAiAssist);
  const setAiRequireSchemaApproval = store((s) => s.setAiRequireSchemaApproval);
  const approveAiSchemaForSession = store((s) => s.approveAiSchemaForSession);
  const runInlineAiEdit = store((s) => s.runInlineAiEdit);

  const isProd = (connection?.environment ?? environment) === "production";
  const effectiveAirGapped = Boolean(
    policyAirGapped || airGappedSetting || aiConfig?.blockedByAirGap,
  );
  const aiConfigured = isAiProviderConfigured(aiConfig);
  const schemaTableCount = useMemo(
    () => schema?.namespaces.reduce((acc, ns) => acc + ns.tables.length, 0) ?? 0,
    [schema],
  );

  // Automatically capture significant edits in Local History (debounced, deduplicated, redacted)
  useEffect(() => {
    const trimmed = sql.trim();
    if (!trimmed) return;
    const prev = lastRecordedEditSqlRef.current;
    if (Math.abs(trimmed.length - prev.length) < 20) return;
    const timer = setTimeout(() => {
      recordLocalHistorySnapshot(activeTabId, sql, "edit", { tabTitle: activeTabTitle });
      lastRecordedEditSqlRef.current = trimmed;
    }, 2500);
    return () => clearTimeout(timer);
  }, [activeTabId, activeTabTitle, sql]);

  const executeWithMode = useCallback(
    (mode: SqlExecutionMode, selectedSqlOverride?: string) => {
      const cur = store.getState();
      if (!cur.connection || cur.isExecuting) {
        return;
      }
      const originTabId = cur.activeTabId;
      const originConnectionId = cur.connection.connectionId;
      const offsets = editorRef.current?.getSelectionOffsets() ?? { cursor: 0, start: 0, end: 0 };
      const selText = selectedSqlOverride ?? editorRef.current?.getSelectedSql() ?? "";
      const hasSel = selText.trim().length > 0;

      let sqlToRun: string;
      let isFullActiveEditor = false;
      if (selectedSqlOverride !== undefined && hasSel) {
        sqlToRun = selectedSqlOverride;
      } else if (mode === "full_script" && hasSel) {
        sqlToRun = selText;
      } else if (mode === "full_script") {
        sqlToRun = cur.sql;
        isFullActiveEditor = true;
      } else {
        const target = extractExecutionTarget(
          cur.sql,
          offsets.cursor,
          offsets.start,
          offsets.end,
          mode,
        );
        sqlToRun = target.sql;
        isFullActiveEditor = false;
      }

      if (!sqlToRun.trim()) {
        return;
      }

      const namedParams = extractNamedSqlParams(sqlToRun);
      if (namedParams.length > 0) {
        onPromptNamedParams(sqlToRun, namedParams, "execute", originTabId);
        return;
      }

      void extractSqlParams(sqlToRun).then((specs) => {
        // Cross-tab async race guard: ensure originTabId still holds the exact connection captured at click time
        if (getTabConnectionId(store.getState(), originTabId) !== originConnectionId) {
          return;
        }
        if (specs.length > 0) {
          onPromptParams(sqlToRun, specs, "execute", originTabId);
        } else if (isFullActiveEditor) {
          void executeQuery(false, originTabId);
        } else {
          void executeSqlText(sqlToRun, { tabIdOverride: originTabId });
        }
      });
    },
    [executeQuery, executeSqlText, extractSqlParams, onPromptNamedParams, onPromptParams, store],
  );

  const handleRun = useCallback(
    (selectedSql?: string) => {
      executeWithMode(store.getState().sqlExecutionMode, selectedSql);
    },
    [executeWithMode, store],
  );

  const handleRunCurrent = useCallback(
    (byteOffset?: number) => {
      const cur = store.getState();
      if (!cur.connection || cur.isExecuting || !cur.sql.trim()) {
        return;
      }
      const offset = byteOffset ?? editorRef.current?.getCursorByteOffset() ?? 0;
      void runStatementAtCursor(offset);
    },
    [runStatementAtCursor, store],
  );

  const handleExplain = useCallback(
    (analyze: boolean) => {
      const cur = store.getState();
      if (!cur.connection || cur.isExecuting || !cur.sql.trim()) {
        return;
      }
      const originTabId = cur.activeTabId;
      const originConnectionId = cur.connection.connectionId;
      const capturedSql = cur.sql;
      const namedParams = extractNamedSqlParams(capturedSql);
      if (namedParams.length > 0) {
        onPromptNamedParams(
          capturedSql,
          namedParams,
          analyze ? "explain_analyze" : "explain",
          originTabId,
        );
        return;
      }
      void extractSqlParams(capturedSql).then((specs) => {
        if (getTabConnectionId(store.getState(), originTabId) !== originConnectionId) {
          return;
        }
        if (specs.length > 0) {
          onPromptParams(
            capturedSql,
            specs,
            analyze ? "explain_analyze" : "explain",
            originTabId,
          );
        } else {
          void explainActiveSql(analyze, false, undefined, {
            tabIdOverride: originTabId,
            sqlOverride: capturedSql,
          });
        }
      });
    },
    [explainActiveSql, extractSqlParams, onPromptNamedParams, onPromptParams, store],
  );

  const handleExplainWithAi = useCallback(() => {
    const cur = store.getState();
    const sel = editorRef.current?.getSelectedSql() ?? "";
    const targetSql = sel.trim() ? sel : cur.sql;
    if (!targetSql.trim()) return;
    openAiDrawer("assistant");
    void sendAiAssist({
      taskKind: "explain_query",
      prompt: t("ai.explainPrompt"),
      currentSql: targetSql,
    });
  }, [openAiDrawer, sendAiAssist, store, t]);

  const runScopeOptions: ReadonlyArray<{ mode: SqlExecutionMode; label: string }> = [
    { mode: "cursor_statement", label: t("editor.runScopeCursor") },
    { mode: "smallest_statement", label: t("editor.runScopeSmallest") },
    { mode: "largest_statement", label: t("editor.runScopeLargest") },
    { mode: "selection", label: t("editor.runScopeSelection") },
    { mode: "full_script", label: t("editor.runScopeScript") },
  ];

  return (
    <>
      <div className="flex flex-wrap items-center gap-1.5 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5">
        {/* Smart Run Split-Button */}
        <div className="inline-flex items-stretch">
          <button
            type="button"
            disabled={!connection || isExecuting}
            onClick={() => handleRun()}
            className="inline-flex items-center gap-1.5 rounded-l-lg bg-[var(--accent-solid)] px-3 py-1 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
          >
            <IconPlay size={11} />
            <span>{isExecuting ? t("editor.running") : t("editor.run")}</span>
            <Kbd shortcut="Mod+Enter" className="hidden border-white/25 bg-white/15 text-white sm:inline-flex" />
          </button>
          <PopoverMenu
            align="left"
            widthClass="w-52"
            trigger={({ toggle }) => (
              <button
                type="button"
                disabled={!connection || isExecuting}
                onClick={toggle}
                aria-label="Execution scope options"
                data-testid="smart-run-dropdown"
                className="inline-flex items-center justify-center rounded-r-lg border-l border-white/20 bg-[var(--accent-solid)] px-1.5 text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
              >
                <IconChevronDown size={11} />
              </button>
            )}
          >
            {({ close }) => (
              <div data-testid="smart-run-menu" className="px-1 text-xs">
                {runScopeOptions.map((opt) => (
                  <button
                    key={opt.mode}
                    type="button"
                    onClick={() => {
                      setSqlExecutionMode(opt.mode);
                      close();
                      executeWithMode(opt.mode);
                    }}
                    className={`flex w-full items-center justify-between rounded-lg px-2.5 py-1.5 text-left ${
                      sqlExecutionMode === opt.mode
                        ? "bg-[var(--accent-soft)] font-semibold text-[var(--accent)]"
                        : "text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                    }`}
                  >
                    <span>{opt.label}</span>
                  </button>
                ))}
              </div>
            )}
          </PopoverMenu>
        </div>

        <button
          type="button"
          disabled={!sql.trim() || isExecuting}
          onClick={() => void formatActiveSql()}
          title="Format SQL according to active engine dialect"
          className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
        >
          {t("editor.format")}
        </button>
        <button
          type="button"
          disabled={!connection || !sql.trim() || isExecuting}
          onClick={() => handleExplain(false)}
          title="Run visual EXPLAIN query plan"
          className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1 text-xs text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
        >
          {t("editor.explain")}
        </button>
        <button
          type="button"
          disabled={!connection || !sql.trim() || isExecuting}
          onClick={() => handleExplain(true)}
          title="Run EXPLAIN ANALYZE with actual runtime timings"
          className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-xs text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
        >
          {t("editor.explainAnalyze")}
        </button>
        {sqlViewMode === "editor" ? (
          <button
            type="button"
            onClick={() => editorRef.current?.openFind()}
            title="Find & Replace in SQL (Cmd/Ctrl+F)"
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {t("editor.find")}
          </button>
        ) : null}
        <button
          type="button"
          disabled={!sql.trim()}
          onClick={handleExplainWithAi}
          title={t("ai.explainTooltip")}
          className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
        >
          {t("ai.explainAction")}
        </button>
        {sqlViewMode === "editor" ? (
          <button
            type="button"
            data-testid="editor-inline-ai-btn"
            onClick={() => {
              const offsets = editorRef.current?.getSelectionOffsets() ?? {
                cursor: 0,
                start: 0,
                end: 0,
              };
              const selectedText = editorRef.current?.getSelectedSql() ?? "";
              onOpenInlineAi(
                selectedText.length > 0 && offsets.end > offsets.start
                  ? {
                      sql,
                      selectedText,
                      from: offsets.start,
                      to: offsets.end,
                    }
                  : null,
              );
            }}
            title={`${t("tools.inlineAi")} (Cmd/Ctrl+I)`}
            className={`inline-flex items-center gap-1 rounded-lg border px-2 py-1 text-xs transition ${
              inlineAiOpen
                ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                : "border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            }`}
          >
            <IconSparkles size={11} />
            <span>{t("tools.inlineAi")}</span>
          </button>
        ) : null}

        {/* Compact Transaction Control (Auto / Manual + progressive Commit/Rollback) */}
        <div className="inline-flex items-center gap-1">
          <button
            type="button"
            data-testid="tx-mode-toggle"
            disabled={!connection || isExecuting}
            onClick={() => void setTxMode(txMode === "auto" ? "manual" : "auto")}
            className={`inline-flex items-center gap-1 rounded-lg border px-2 py-1 text-[11px] font-medium transition disabled:opacity-40 ${
              txMode === "manual"
                ? "border-[var(--env-staging)]/50 bg-[var(--env-staging-soft)] text-[var(--env-staging)]"
                : "border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            }`}
          >
            {inManualTx ? (
              <span
                data-testid="tx-active-dot"
                className="inline-block h-1.5 w-1.5 rounded-full bg-[var(--env-staging)]"
              />
            ) : null}
            <span>{txMode === "manual" ? t("editor.txManual") : t("editor.txAuto")}</span>
          </button>
          {txMode === "manual" ? (
            <>
              <button
                type="button"
                disabled={!connection || isExecuting}
                onClick={() => void commitManualTx()}
                className="rounded-lg border border-[var(--env-dev)]/45 bg-[var(--env-dev-soft)] px-2 py-1 text-[11px] font-semibold text-[var(--env-dev)] hover:opacity-90 disabled:opacity-40"
              >
                {t("editor.txCommit")}
              </button>
              <button
                type="button"
                disabled={!connection || isExecuting}
                onClick={() => void rollbackManualTx()}
                className="rounded-lg border border-[var(--env-prod)]/45 bg-[var(--env-prod-soft)] px-2 py-1 text-[11px] font-semibold text-[var(--env-prod)] hover:opacity-90 disabled:opacity-40"
              >
                {t("editor.txRollback")}
              </button>
            </>
          ) : null}
        </div>

        {isExecuting ? (
          <button
            type="button"
            onClick={() => void cancelActiveQuery()}
            className="rounded-lg border border-[var(--env-prod)]/50 bg-[var(--env-prod-soft)] px-2.5 py-1 text-xs font-medium text-[var(--env-prod)] hover:opacity-90"
          >
            {t("editor.cancel")}
          </button>
        ) : null}

        {/* Right-aligned progressive power tools: Diagnostics count, Editor|Notebook, Outline, Local History */}
        <div className="ml-auto flex items-center gap-1.5">
          {sqlViewMode === "editor" && schemaDiagnostics.length > 0 ? (
            <span
              data-testid="sql-diagnostics-badge"
              title={schemaDiagnostics.map((d) => d.message).join("\n")}
              className="inline-flex items-center rounded-md border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-1.5 py-0.5 text-[10px] font-medium tabular-nums text-[var(--env-staging)]"
            >
              {t("editor.schemaDiagnosticsCount", { count: schemaDiagnostics.length })}
            </span>
          ) : null}
          <div
            role="tablist"
            aria-label="SQL view mode"
            className="flex items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
          >
            <button
              type="button"
              role="tab"
              aria-selected={sqlViewMode === "editor"}
              onClick={() => setSqlViewMode("editor")}
              className={`rounded-md px-2 py-0.5 font-medium transition ${
                sqlViewMode === "editor"
                  ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                  : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              }`}
            >
              {t("editor.modeEditor")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={sqlViewMode === "notebook"}
              onClick={() => setSqlViewMode("notebook")}
              className={`rounded-md px-2 py-0.5 font-medium transition ${
                sqlViewMode === "notebook"
                  ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                  : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              }`}
            >
              {t("editor.modeNotebook")}
            </button>
          </div>

          {sqlViewMode === "editor" ? (
            <ScriptStructurePopover
              sql={sql}
              disabled={!connection || isExecuting}
              onJumpTo={(item) => {
                editorRef.current?.selectRange(item.startOffset, item.endOffset);
              }}
              onRunItem={(item) => {
                const slice = sql.slice(item.startOffset, item.endOffset).trim();
                if (slice) {
                  void executeSqlText(slice);
                }
              }}
            />
          ) : null}

          <button
            type="button"
            onClick={onOpenLocalHistory}
            title={t("editor.localHistory")}
            aria-label={t("editor.localHistory")}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            <IconHistory size={12} />
            <span className="hidden xl:inline">{t("editor.localHistory")}</span>
          </button>
        </div>
      </div>

      {sqlViewMode === "notebook" ? (
        <Suspense
          fallback={
            <div className="flex flex-1 items-center justify-center bg-[var(--bg-canvas)] text-xs text-[var(--text-muted)]">
              {t("common.loading")}
            </div>
          }
        >
          <LazyNotebookConsoleView
            sql={sql}
            connected={Boolean(connection)}
            isExecuting={isExecuting}
            onChangeSql={setSql}
            onExecuteCell={(cellSql) => executeSqlText(cellSql)}
          />
        </Suspense>
      ) : (
        <>
          {inlineAiOpen && (!inlineAiTabId || inlineAiTabId === activeTabId) ? (
            <Suspense fallback={null}>
              <LazyInlineAiBar
                key={activeTabId}
                open={inlineAiOpen}
                currentSql={sql}
                selection={inlineAiSelection}
                aiConfigured={aiConfigured}
                airGapped={effectiveAirGapped}
                requireSchemaApproval={aiRequireSchemaApproval}
                schemaApproved={aiSchemaApprovedForSession}
                tableCount={schemaTableCount}
                onApproveSchema={(rememberAlways) => {
                  if (rememberAlways) {
                    setAiRequireSchemaApproval(false);
                  } else {
                    approveAiSchemaForSession();
                  }
                }}
                onOpenAiSettings={() => {
                  onCloseInlineAi();
                  openAiDrawer("settings");
                }}
                onGenerate={(req) => runInlineAiEdit(req)}
                onAccept={(proposedSql, range) => {
                  // Never overwrite a different tab's SQL if activeTabId shifted
                  const curState = store.getState();
                  if (
                    curState.activeTabId !== activeTabId ||
                    (inlineAiTabId && inlineAiTabId !== curState.activeTabId)
                  ) {
                    return;
                  }
                  const liveSql = curState.sql;
                  if (range.isSelection && range.to > range.from) {
                    const next = `${liveSql.slice(0, range.from)}${proposedSql}${liveSql.slice(range.to)}`;
                    setSql(next);
                  } else {
                    setSql(proposedSql);
                  }
                }}
                onClose={onCloseInlineAi}
              />
            </Suspense>
          ) : null}
          <Suspense
            fallback={
              <div
                style={{ height: `${heightPx}px` }}
                className="flex shrink-0 items-center justify-center border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] text-xs text-[var(--text-muted)]"
              >
                {t("common.loading")}
              </div>
            }
          >
            <LazySqlEditor
              editorRef={editorRef}
              tabId={activeTabId}
              activeTabIds={activeTabIds}
              value={sql}
              engine={connection?.engine ?? engine}
              spannerDialect={spannerDialect}
              schema={schema}
              theme={theme}
              isProduction={isProd}
              heightPx={heightPx}
              liveTemplates={liveTemplates}
              onChange={setSql}
              onExecute={handleRun}
              onRunCurrent={handleRunCurrent}
              onCursorOffsetChange={onCursorOffsetChange}
              onSaveSnippet={onOpenSavedQueries}
              onGoToDefinition={onGoToDefinition}
              onDiagnosticsChange={setSchemaDiagnostics}
              onOpenInlineAi={onOpenInlineAi}
            />
          </Suspense>
        </>
      )}
    </>
  );
});

const RelationalWorkspace = memo(function RelationalWorkspace({
  store,
  onInspectDdl,
  onOpenErDiagram,
  onOpenCreateTable,
  onOpenDataDiff,
  onImportTable,
  onOpenSavedQueries,
  onOpenLocalHistory,
  onPromptParams,
  onPromptNamedParams,
  onCursorOffsetChange,
  onLaunchDemo,
  onErrorRecoveryAction,
  inlineAiOpen,
  inlineAiTabId,
  inlineAiSelection,
  onOpenInlineAi,
  onCloseInlineAi,
}: {
  store: typeof useSessionStore;
  onInspectDdl: (namespace: string, table: string) => void;
  onOpenErDiagram: () => void;
  onOpenCreateTable: () => void;
  onOpenDataDiff: () => void;
  onImportTable: (namespace: string, table: string) => void;
  onOpenSavedQueries: () => void;
  onOpenLocalHistory: () => void;
  onPromptParams: (
    sql: string,
    specs: QueryParamSpec[],
    mode: "execute" | "explain" | "explain_analyze",
    originTabId: string,
  ) => void;
  onPromptNamedParams: (
    sql: string,
    params: NamedSqlParam[],
    mode: "execute" | "explain" | "explain_analyze",
    originTabId: string,
  ) => void;
  onCursorOffsetChange: (byteOffset: number) => void;
  onLaunchDemo: () => void;
  onErrorRecoveryAction: (action: ErrorRecoveryAction) => void;
  inlineAiOpen: boolean;
  inlineAiTabId: string | null;
  inlineAiSelection: SqlInlineAiSelection | null;
  onOpenInlineAi: (selection?: SqlInlineAiSelection | null) => void;
  onCloseInlineAi: () => void;
}) {
  const { t } = useI18n();
  const connection = store((s) => s.connection);
  const connectedMeta = store((s) => s.connectedMeta);
  const profiles = store((s) => s.profiles);
  const engine = store((s) => s.engine);
  const spannerDialect = store((s) => s.spannerDialect);
  const schema = store((s) => s.schema);
  const readOnly = store((s) => s.readOnly);
  const isRefreshingSchema = store((s) => s.isRefreshingSchema);
  const isLoadingPage = store((s) => s.isLoadingPage);
  const resultSets = store((s) => s.resultSets);
  const activeResultIndex = store((s) => s.activeResultIndex);
  const resultMeta = store((s) => s.resultMeta);
  const pageData = store((s) => s.pageData);
  const pageCache = store((s) => s.pageCache);
  const pageOffset = store((s) => s.pageOffset);
  const pageSize = store((s) => s.pageSize);
  const pendingConfirmation = store((s) => s.pendingConfirmation);
  const errorMessage = store((s) => s.errorMessage);
  const workspaceMode = store((s) => s.workspaceMode);
  const sqlViewMode = store((s) => s.sqlViewMode);
  const activeTable = store((s) => s.activeTable);
  const tableInfo = store((s) => s.tableInfo);
  const isLoadingTableInfo = store((s) => s.isLoadingTableInfo);
  const fkNavHistory = store((s) => s.fkNavHistory);
  const pinnedResults = store((s) => s.pinnedResults);
  const resultSnapshots = store((s) => s.resultSnapshots);
  const activeSchema = store((s) => s.activeSchema);
  const dbObjectsByConnection = store((s) => s.dbObjectsByConnection);
  const dbObjectsLoadingByConnection = store((s) => s.dbObjectsLoadingByConnection);
  const aiConfig = store((s) => s.aiConfig);
  const airGappedSetting = store((s) => s.appSettings.air_gapped);
  const policyAirGapped = store((s) => Boolean(s.securityPolicy?.airGapped));

  const refreshSchema = store((s) => s.refreshSchema);
  const refreshDbObjects = store((s) => s.refreshDbObjects);
  const setSql = store((s) => s.setSql);
  const setWorkspaceMode = store((s) => s.setWorkspaceMode);
  const setActiveTable = store((s) => s.setActiveTable);
  const openTable = store((s) => s.openTable);
  const loadTableInfo = store((s) => s.loadTableInfo);
  const pushFkHistory = store((s) => s.pushFkHistory);
  const popFkHistory = store((s) => s.popFkHistory);
  const pinCurrentResult = store((s) => s.pinCurrentResult);
  const unpinResult = store((s) => s.unpinResult);
  const renameResultSnapshot = store((s) => s.renameResultSnapshot);
  const removeResultSnapshot = store((s) => s.removeResultSnapshot);
  const buildDdlSql = store((s) => s.buildDdlSql);
  const exportSqlDumpToFile = store((s) => s.exportSqlDumpToFile);
  const executeQuery = store((s) => s.executeQuery);
  const executeSqlText = store((s) => s.executeSqlText);
  const selectResultSet = store((s) => s.selectResultSet);
  const loadPage = store((s) => s.loadPage);
  const fetchPageIntoCache = store((s) => s.fetchPageIntoCache);
  const computeColumnStats = store((s) => s.computeColumnStats);
  const exportCurrentResult = store((s) => s.exportCurrentResult);
  const exportCurrentResultToFile = store((s) => s.exportCurrentResultToFile);
  const dismissConfirmation = store((s) => s.dismissConfirmation);
  const clearError = store((s) => s.clearError);
  const addTab = store((s) => s.addTab);
  const connectInNewTab = store((s) => s.connectInNewTab);
  const openAiDrawer = store((s) => s.openAiDrawer);
  const sendAiAssist = store((s) => s.sendAiAssist);

  const [editorHeightPx, setEditorHeightPx] = useState(176);
  const [sidebarWidthPx, setSidebarWidthPx] = useState(252);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [activePinId, setActivePinId] = useState<string | null>(null);
  const [activeSnapshotId, setActiveSnapshotId] = useState<string | null>(null);
  const [renamingSnapId, setRenamingSnapId] = useState<string | null>(null);
  const [renameSnapDraft, setRenameSnapDraft] = useState("");
  const dragCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
      dragCleanupRef.current = null;
    };
  }, []);

  // Reset active pinned/snapshot view if removed or tab changes
  useEffect(() => {
    if (activePinId && !pinnedResults.some((p) => p.id === activePinId)) {
      setActivePinId(null);
    }
  }, [activePinId, pinnedResults]);

  useEffect(() => {
    if (activeSnapshotId && !resultSnapshots.some((s) => s.id === activeSnapshotId)) {
      setActiveSnapshotId(null);
    }
  }, [activeSnapshotId, resultSnapshots]);

  // Reset snapshot/pinned selection whenever a new live execution (SELECT or DML) completes
  useEffect(() => {
    setActivePinId(null);
    setActiveSnapshotId(null);
  }, [resultMeta]);

  const activeEngine = connection?.engine ?? engine;
  const effectiveRo = connection?.readOnly ?? readOnly;
  const effectiveAirGapped = Boolean(
    policyAirGapped || airGappedSetting || aiConfig?.blockedByAirGap,
  );
  const aiConfigured = isAiProviderConfigured(aiConfig);
  const activeDbObjects = connection ? (dbObjectsByConnection[connection.connectionId] ?? null) : null;
  const isLoadingDbObjects = connection
    ? Boolean(dbObjectsLoadingByConnection[connection.connectionId])
    : false;
  const stagingTableName = useStagingStore((s) => s.tableName);

  // Resolve active TableMeta from schema for Structure / Relations / Table Info modes
  const resolvedActiveTable = useMemo<{ namespace: string | null; meta: TableMeta } | null>(() => {
    if (!schema) return null;
    if (activeTable) {
      const qual = activeTable.namespace
        ? `${activeTable.namespace}.${activeTable.name}`
        : activeTable.name;
      const found = findTableMeta(schema, qual);
      if (found) return { namespace: found.namespace || null, meta: found.table };
    }
    if (stagingTableName) {
      const found = findTableMeta(schema, stagingTableName);
      if (found) return { namespace: found.namespace || null, meta: found.table };
    }
    for (const ns of schema.namespaces) {
      const first = ns.tables[0];
      if (first) return { namespace: ns.name || null, meta: first };
    }
    return null;
  }, [activeTable, schema, stagingTableName]);

  const activeTableLabel = resolvedActiveTable
    ? resolvedActiveTable.namespace &&
      resolvedActiveTable.namespace !== "main" &&
      resolvedActiveTable.namespace !== "public"
      ? `${resolvedActiveTable.namespace}.${resolvedActiveTable.meta.name}`
      : resolvedActiveTable.meta.name
    : null;

  const { activeGridForeignKeys, activeGridReverseForeignKeys } = useMemo(() => {
    const outgoing: GridForeignKeyRef[] = [];
    const incoming: GridReverseForeignKeyRef[] = [];
    if (!schema || !resolvedActiveTable) {
      return { activeGridForeignKeys: outgoing, activeGridReverseForeignKeys: incoming };
    }
    const curName = resolvedActiveTable.meta.name.toLowerCase();
    const curNs = (resolvedActiveTable.namespace ?? "").toLowerCase();

    for (const fk of resolvedActiveTable.meta.foreign_keys ?? []) {
      fk.columns.forEach((colName, idx) => {
        const refCol = fk.referenced_columns[idx] ?? fk.referenced_columns[0] ?? "id";
        outgoing.push({
          columnName: colName,
          referencedTable: fk.referenced_table,
          referencedColumn: refCol,
        });
      });
    }

    for (const ns of schema.namespaces) {
      for (const tbl of ns.tables) {
        for (const fk of tbl.foreign_keys ?? []) {
          const refRaw = fk.referenced_table.toLowerCase();
          const refBare = refRaw.includes(".") ? refRaw.split(".").pop() ?? refRaw : refRaw;
          const matchesTable =
            refBare === curName || (curNs && refRaw === `${curNs}.${curName}`);
          if (!matchesTable) continue;
          fk.columns.forEach((fromCol, idx) => {
            const localCol = fk.referenced_columns[idx] ?? fk.referenced_columns[0] ?? "id";
            incoming.push({
              fromTable: tbl.name,
              fromColumn: fromCol,
              fromSchema: ns.name || undefined,
              localColumn: localCol,
            });
          });
        }
      }
    }

    return { activeGridForeignKeys: outgoing, activeGridReverseForeignKeys: incoming };
  }, [resolvedActiveTable, schema]);

  const activeSqlDialect = useMemo(
    () => engineToSqlDialect(activeEngine, spannerDialect),
    [activeEngine, spannerDialect],
  );

  const handleStartSplitDrag = (startY: number) => {
    dragCleanupRef.current?.();
    const initial = editorHeightPx;
    const onMove = (e: MouseEvent) => {
      const maxH = Math.max(180, Math.min(480, window.innerHeight - 260));
      setEditorHeightPx(Math.max(100, Math.min(maxH, initial + (e.clientY - startY))));
    };
    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", cleanup);
      dragCleanupRef.current = null;
    };
    dragCleanupRef.current = cleanup;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", cleanup);
  };

  const handleStartSidebarDrag = (startX: number) => {
    dragCleanupRef.current?.();
    const initial = sidebarWidthPx;
    const onMove = (e: MouseEvent) => {
      setSidebarWidthPx(Math.max(180, Math.min(480, initial + (e.clientX - startX))));
    };
    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", cleanup);
      dragCleanupRef.current = null;
    };
    dragCleanupRef.current = cleanup;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", cleanup);
  };

  const handlePreviewTable = useCallback(
    (qualifiedName: string, previewSql: string) => {
      setActivePinId(null);
      useStagingStore.getState().setTableName(qualifiedName);
      const found = findTableMeta(schema, qualifiedName);
      if (found) {
        void openTable(found.namespace || null, found.table.name, "content");
      } else {
        setSql(previewSql);
        void executeQuery(false);
      }
    },
    [executeQuery, openTable, schema, setSql],
  );

  const handleInspectStructure = useCallback(
    (namespace: string, table: string) => {
      void openTable(namespace || null, table, "structure");
    },
    [openTable],
  );

  const handleSelectMode = useCallback(
    (nextMode: WorkspaceMode) => {
      setActivePinId(null);
      setWorkspaceMode(nextMode);
      if (nextMode === "info" && resolvedActiveTable) {
        void loadTableInfo(resolvedActiveTable.namespace, resolvedActiveTable.meta.name);
      }
    },
    [loadTableInfo, resolvedActiveTable, setWorkspaceMode],
  );

  const handleExecuteDdl = useCallback(
    async (
      ddlSql: string,
    ): Promise<{ ok: boolean; needsConfirmation?: boolean; error?: string }> => {
      const res = await executeSqlText(ddlSql);
      if (res.ok) {
        await refreshSchema(true);
        if (workspaceMode === "info" && resolvedActiveTable) {
          void loadTableInfo(resolvedActiveTable.namespace, resolvedActiveTable.meta.name);
        }
        return { ok: true };
      }
      if (res.needsConfirmation) {
        return {
          ok: false,
          needsConfirmation: true,
          error: "Confirmation required — review the confirmation banner above.",
        };
      }
      return { ok: false, error: res.error ?? "Failed to execute DDL statement." };
    },
    [executeSqlText, loadTableInfo, refreshSchema, resolvedActiveTable, workspaceMode],
  );

  const handleRefreshSchema = useCallback(
    (forceInvalidate: boolean) => {
      void refreshSchema(forceInvalidate);
    },
    [refreshSchema],
  );

  const handleLoadDbObjects = useCallback(() => {
    const connId = store.getState().connection?.connectionId;
    if (!connId) return;
    void refreshDbObjects(connId, activeSchema);
  }, [activeSchema, refreshDbObjects, store]);

  const handleOpenObjectDdl = useCallback(
    (obj: DbObjectSummary) => {
      const qual =
        obj.schema && obj.schema !== "main" && obj.schema !== "public"
          ? `${obj.schema}.${obj.name}`
          : obj.name;
      const ddl =
        obj.definition?.trim() ||
        `-- ${obj.kind.toUpperCase()} ${qual}\n-- Definition not returned by server metadata.`;
      addTab("relational", obj.name);
      setWorkspaceMode("query");
      setSql(ddl);
    },
    [addTab, setSql, setWorkspaceMode],
  );

  const handleGridAiFilterPrompt = useCallback(
    (filterPrompt: string) => {
      const trimmed = filterPrompt.trim();
      if (!trimmed) return;
      const tableRef = activeTableLabel || useStagingStore.getState().tableName || "";
      const curSql = store.getState().sql;
      const fullPrompt = tableRef
        ? `Draft a safe read-only SELECT query on ${tableRef} with this filter: ${trimmed}`
        : `Draft a safe read-only SELECT query applying this filter: ${trimmed}`;
      void sendAiAssist({
        taskKind: "generate_query",
        prompt: fullPrompt,
        currentSql: curSql,
        noAutoRun: true,
      }).then((resp) => {
        if (!resp) return;
        let draftedSql = resp.suggestedQueries[0]?.query?.trim() ?? "";
        if (!draftedSql && resp.reply) {
          const fence = /```(?:sql|postgresql|postgres|mysql|sqlite)?\s*\n([\s\S]*?)```/i.exec(
            resp.reply,
          );
          if (fence?.[1]?.trim()) {
            draftedSql = fence[1].trim();
          }
        }
        if (draftedSql) {
          setWorkspaceMode("query");
          setSql(draftedSql);
          useToastStore
            .getState()
            .pushToast(t("ai.filterDraftedNotice"), "info", 3000);
        } else {
          openAiDrawer("assistant");
        }
      });
    },
    [activeTableLabel, openAiDrawer, sendAiAssist, setSql, setWorkspaceMode, store, t],
  );

  const handleRunVisualSql = useCallback(
    (visualSql: string) => {
      setActivePinId(null);
      setSql(visualSql);
      void executeSqlText(visualSql, { updateEditor: true });
    },
    [setSql, executeSqlText],
  );

  const handleNavigateFk = useCallback(
    (targetTable: string, fkSql: string, inNewTab: boolean) => {
      setActivePinId(null);
      const cur = store.getState();
      const prevTable = activeTableLabel || useStagingStore.getState().tableName || "Previous";
      const targetMeta = findTableMeta(schema, targetTable);
      const nextActiveTable = targetMeta
        ? { namespace: targetMeta.namespace || null, name: targetMeta.table.name }
        : { namespace: null, name: targetTable };
      if (inNewTab) {
        const matchedProfile = connectedMeta?.profileId
          ? profiles.find((p) => p.profile_id === connectedMeta.profileId)
          : undefined;
        if (matchedProfile) {
          void connectInNewTab(matchedProfile).then(() => {
            const post = store.getState();
            if (post.errorMessage || !post.connection) {
              return;
            }
            setActiveTable(nextActiveTable);
            useStagingStore.getState().setTableName(targetTable);
            void executeSqlText(fkSql, { updateEditor: true });
          });
        } else {
          addTab("relational", targetTable);
          setSql(fkSql);
          useToastStore
            .getState()
            .pushToast(`Opened query for ${targetTable} in a new tab`, "info", 2500);
        }
        return;
      }
      pushFkHistory({ tableName: prevTable, label: prevTable, sql: cur.sql });
      setActiveTable(nextActiveTable);
      useStagingStore.getState().setTableName(targetTable);
      void executeSqlText(fkSql, { updateEditor: true });
    },
    [
      activeTableLabel,
      addTab,
      connectInNewTab,
      connectedMeta?.profileId,
      executeSqlText,
      profiles,
      pushFkHistory,
      schema,
      setActiveTable,
      setSql,
      store,
    ],
  );

  const handleFkJump = useCallback(
    (payload: GridFkJumpPayload) => {
      const targetTable =
        payload.targetSchema &&
        payload.targetSchema !== "main" &&
        payload.targetSchema !== "public"
          ? `${payload.targetSchema}.${payload.targetTable}`
          : payload.targetTable;
      handleNavigateFk(targetTable, payload.sql, Boolean(payload.inNewTab));
    },
    [handleNavigateFk],
  );

  const handleGoToDefinition = useCallback(
    (target: SqlGoToDefinitionTarget) => {
      const qualified = target.schemaName
        ? `${target.schemaName}.${target.tableName}`
        : target.tableName;
      const found = findTableMeta(schema, qualified);
      const ns = found?.namespace ?? target.schemaName ?? null;
      const tbl = found?.table.name ?? target.tableName;
      void openTable(ns, tbl, "structure");
      if (target.columnName) {
        useToastStore
          .getState()
          .pushToast(`Structure: ${tbl}.${target.columnName}`, "info", 2000);
      }
    },
    [openTable, schema],
  );

  const handleExportActiveSqlDump = useCallback(() => {
    const tbl = resolvedActiveTable?.meta.name || useStagingStore.getState().tableName;
    if (!tbl) {
      useToastStore.getState().pushToast("Select a table to export a SQL dump.", "warning");
      return;
    }
    void exportSqlDumpToFile(resolvedActiveTable?.namespace ?? null, tbl);
  }, [exportSqlDumpToFile, resolvedActiveTable]);

  const activePinned = activePinId
    ? pinnedResults.find((p) => p.id === activePinId) ?? null
    : null;
  const activeSnapshot = !activePinned && activeSnapshotId
    ? resultSnapshots.find((s) => s.id === activeSnapshotId) ?? null
    : null;
  const viewingSnapshot = activePinned ?? activeSnapshot;

  const pinnedMeta = useMemo<QueryResultMeta | null>(() => {
    if (!viewingSnapshot) return null;
    return {
      session_id: null,
      columns: viewingSnapshot.pageData.columns.map((c) => ({
        name: c.name,
        data_type: c.typeLabel,
        nullable: true,
      })),
      total_rows: viewingSnapshot.pageData.rowCount,
      rows_affected: null,
      elapsed_ms:
        "elapsedMs" in viewingSnapshot && typeof viewingSnapshot.elapsedMs === "number"
          ? viewingSnapshot.elapsedMs
          : 0,
      is_result_set: true,
    };
  }, [viewingSnapshot]);

  const showModeBar = Boolean(connection);
  const showSqlEditor = !showModeBar || workspaceMode === "query";
  const isNotebookActive = showSqlEditor && sqlViewMode === "notebook";
  const canCompareResults = resultSnapshots.length >= 2 || pinnedResults.length > 0;
  const hasLiveTabularResult = Boolean(resultMeta?.is_result_set && pageData);
  const hasLiveDmlResult = Boolean(resultMeta && !resultMeta.is_result_set);

  const commitSnapRename = () => {
    if (renamingSnapId) {
      if (renameSnapDraft.trim()) {
        renameResultSnapshot(renamingSnapId, renameSnapDraft.trim());
      }
      setRenamingSnapId(null);
    }
  };

  return (
    <div className="flex min-h-0 flex-1">
      <SchemaExplorer
        connected={Boolean(connection)}
        engine={activeEngine}
        spannerDialect={spannerDialect}
        schema={schema}
        activeTableName={activeTableLabel}
        readOnly={effectiveRo}
        isRefreshing={isRefreshingSchema}
        widthPx={sidebarWidthPx}
        collapsed={sidebarCollapsed}
        onToggleCollapse={() => setSidebarCollapsed((prev) => !prev)}
        onRefresh={handleRefreshSchema}
        onPreviewTable={handlePreviewTable}
        onInspectStructure={handleInspectStructure}
        onInspectDdl={onInspectDdl}
        onOpenErDiagram={onOpenErDiagram}
        onCreateTable={onOpenCreateTable}
        onOpenImport={onImportTable}
        onLaunchDemo={onLaunchDemo}
        dbObjects={activeDbObjects}
        isLoadingDbObjects={isLoadingDbObjects}
        onLoadDbObjects={handleLoadDbObjects}
        onOpenObjectDdl={handleOpenObjectDdl}
      />

      {!sidebarCollapsed ? (
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="Resize Schema Explorer"
          onMouseDown={(e) => {
            e.preventDefault();
            handleStartSidebarDrag(e.clientX);
          }}
          className="w-1 cursor-col-resize bg-[var(--border-subtle)] transition-colors hover:bg-[var(--accent)]/60"
        />
      ) : null}

      <main className="flex min-w-0 flex-1 flex-col bg-[var(--bg-canvas)]">
        {/* Workspace Mode Bar (Content | Structure | Relations | Table Info | Query) */}
        {showModeBar ? (
          <div
            role="tablist"
            aria-label="Table workspace modes"
            className="flex shrink-0 items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1 text-xs"
          >
            <div className="flex items-center gap-1">
              {(
                [
                  ["content", t("mode.content")],
                  ["structure", t("mode.structure")],
                  ["relations", t("mode.relations")],
                  ["info", t("mode.info")],
                  ["er", t("mode.erDiagram")],
                  ["query", t("mode.query")],
                ] as const
              ).map(([modeId, label]) => {
                const active = workspaceMode === modeId;
                return (
                  <button
                    key={modeId}
                    type="button"
                    role="tab"
                    aria-selected={active}
                    onClick={() => handleSelectMode(modeId)}
                    className={`rounded-lg px-2.5 py-1 text-[11px] font-medium transition ${
                      active
                        ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                        : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    {label}
                  </button>
                );
              })}
            </div>

            <div className="flex min-w-0 items-center gap-2">
              {activeTableLabel ? (
                <span className="inline-flex max-w-48 items-center gap-1 truncate rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-[11px] text-[var(--text-secondary)]">
                  <IconColumns size={11} className="shrink-0 text-[var(--accent)]" />
                  <span className="truncate">{activeTableLabel}</span>
                </span>
              ) : null}
              {workspaceMode === "content" ? (
                <button
                  type="button"
                  onClick={() => handleSelectMode("query")}
                  className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                >
                  {t("editor.editSql")}
                </button>
              ) : null}
            </div>
          </div>
        ) : null}

        {pendingConfirmation ? (
          <div className="flex items-center justify-between gap-3 border-b border-[var(--env-staging)]/50 bg-[var(--env-staging-soft)] px-4 py-2 text-xs text-[var(--text-primary)]">
            <div className="min-w-0">
              <div className="font-semibold text-[var(--env-staging)]">
                {pendingConfirmation.reason}
              </div>
              <div className="mt-0.5 truncate font-mono text-[11px] text-[var(--text-secondary)]">
                {pendingConfirmation.sql}
              </div>
            </div>
            <div className="flex shrink-0 items-center gap-2">
              <button
                type="button"
                onClick={dismissConfirmation}
                className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
              >
                {t("conn.cancel")}
              </button>
              <button
                type="button"
                onClick={() => void executeQuery(true)}
                className="rounded-lg bg-[var(--env-prod)] px-2.5 py-1 font-semibold text-white hover:opacity-90"
              >
                {t("common.confirmExecute")}
              </button>
            </div>
          </div>
        ) : null}

        {errorMessage ? (
          <ErrorBanner
            message={errorMessage}
            onDismiss={clearError}
            onRecoveryAction={onErrorRecoveryAction}
            onFixWithAi={() => {
              const cur = store.getState();
              openAiDrawer("assistant");
              void sendAiAssist({
                taskKind: "fix_error",
                prompt: t("ai.fixPrompt"),
                currentSql: cur.sql,
                errorMessage,
              });
            }}
          />
        ) : null}

        {workspaceMode === "structure" && showModeBar ? (
          <Suspense
            fallback={
              <div className="flex flex-1 items-center justify-center text-xs text-[var(--text-muted)]">
                {t("common.loading")}
              </div>
            }
          >
            <LazyTableStructureView
              namespace={resolvedActiveTable?.namespace ?? null}
              table={resolvedActiveTable?.meta ?? null}
              readOnly={effectiveRo}
              onBuildDdl={buildDdlSql}
              onExecuteDdl={handleExecuteDdl}
            />
          </Suspense>
        ) : workspaceMode === "relations" && showModeBar ? (
          <Suspense
            fallback={
              <div className="flex flex-1 items-center justify-center text-xs text-[var(--text-muted)]">
                {t("common.loading")}
              </div>
            }
          >
            <LazyTableRelationsView
              namespace={resolvedActiveTable?.namespace ?? null}
              table={resolvedActiveTable?.meta ?? null}
              schema={schema}
              onJumpToTable={(ns, tbl) => void openTable(ns, tbl, "content")}
              onOpenErDiagram={onOpenErDiagram}
            />
          </Suspense>
        ) : workspaceMode === "info" && showModeBar ? (
          <Suspense
            fallback={
              <div className="flex flex-1 items-center justify-center text-xs text-[var(--text-muted)]">
                {t("common.loading")}
              </div>
            }
          >
            <LazyTableInfoView
              namespace={resolvedActiveTable?.namespace ?? null}
              table={resolvedActiveTable?.meta ?? null}
              tableInfo={tableInfo}
              loading={isLoadingTableInfo}
              readOnly={effectiveRo}
              onRefresh={() => {
                if (resolvedActiveTable) {
                  void loadTableInfo(resolvedActiveTable.namespace, resolvedActiveTable.meta.name);
                }
              }}
              onExportSqlDump={handleExportActiveSqlDump}
              onBuildDdl={buildDdlSql}
              onExecuteDdl={handleExecuteDdl}
            />
          </Suspense>
        ) : workspaceMode === "er" && showModeBar ? (
          <Suspense
            fallback={
              <div className="flex flex-1 items-center justify-center text-xs text-[var(--text-muted)]">
                {t("common.loading")}
              </div>
            }
          >
            <LazyErDiagramView
              schema={schema}
              engine={activeEngine}
              spannerDialect={spannerDialect}
              showTitle={false}
              onOpenTable={(ns, tbl) => void openTable(ns, tbl, "content")}
              onPreviewTable={handlePreviewTable}
              onInspectDdl={onInspectDdl}
            />
          </Suspense>
        ) : (
          <>
            {showSqlEditor ? (
              <>
                <SqlEditorSection
                  store={store}
                  heightPx={editorHeightPx}
                  onOpenSavedQueries={onOpenSavedQueries}
                  onOpenLocalHistory={onOpenLocalHistory}
                  onPromptParams={onPromptParams}
                  onPromptNamedParams={onPromptNamedParams}
                  onGoToDefinition={handleGoToDefinition}
                  onCursorOffsetChange={onCursorOffsetChange}
                  inlineAiOpen={inlineAiOpen}
                  inlineAiTabId={inlineAiTabId}
                  inlineAiSelection={inlineAiSelection}
                  onOpenInlineAi={onOpenInlineAi}
                  onCloseInlineAi={onCloseInlineAi}
                />

                {!isNotebookActive ? (
                  <div
                    role="separator"
                    aria-orientation="horizontal"
                    aria-label="Resize SQL editor"
                    onMouseDown={(e) => {
                      e.preventDefault();
                      handleStartSplitDrag(e.clientY);
                    }}
                    className="h-1.5 shrink-0 cursor-row-resize bg-[var(--border-subtle)] transition-colors hover:bg-[var(--accent)]/60"
                  />
                ) : null}
              </>
            ) : null}

            {/* Multi-Statement / Named Result Tabs + Pinned Results Strip */}
            {!isNotebookActive &&
            (resultSets.length > 1 ||
              resultSnapshots.length > 0 ||
              pinnedResults.length > 0 ||
              pageData) ? (
              <div
                role="tablist"
                aria-label="Statement results"
                className="flex shrink-0 items-center justify-between gap-2 overflow-x-auto border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-3 py-1 text-[11px]"
              >
                <div className="flex items-center gap-1">
                  {resultSets.length > 1 ? (
                    resultSets.map((rs, idx) => (
                      <button
                        key={rs.statementIndex}
                        type="button"
                        role="tab"
                        aria-selected={!viewingSnapshot && idx === activeResultIndex}
                        onClick={() => {
                          setActivePinId(null);
                          setActiveSnapshotId(null);
                          void selectResultSet(idx);
                        }}
                        title={rs.sqlPreview}
                        className={`rounded-md px-2 py-0.5 font-mono transition ${
                          !viewingSnapshot && idx === activeResultIndex
                            ? "bg-[var(--accent-solid)] text-[var(--accent-fg)]"
                            : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                        }`}
                      >
                        Result {idx + 1}{" "}
                        {rs.isResultSet ? `(${rs.totalRows})` : `(${rs.rowsAffected ?? 0} aff)`}
                      </button>
                    ))
                  ) : resultSnapshots.length > 0 ? (
                    <>
                      {resultSnapshots.map((snap, idx) => {
                        const isLatest = idx === resultSnapshots.length - 1;
                        const latestIsLive = hasLiveTabularResult && isLatest;
                        const selected =
                          !activePinId &&
                          (activeSnapshotId === snap.id || (!activeSnapshotId && latestIsLive));
                        return (
                          <div
                            key={snap.id}
                            data-testid="named-result-tab"
                            className={`inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 font-mono transition ${
                              selected
                                ? "border-[var(--accent)]/50 bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                                : "border-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                            }`}
                          >
                            {renamingSnapId === snap.id ? (
                              <input
                                type="text"
                                aria-label="Rename result tab"
                                autoFocus
                                value={renameSnapDraft}
                                onChange={(e) => setRenameSnapDraft(e.target.value)}
                                onBlur={commitSnapRename}
                                onKeyDown={(e) => {
                                  if (e.key === "Enter") {
                                    e.preventDefault();
                                    commitSnapRename();
                                  } else if (e.key === "Escape") {
                                    e.preventDefault();
                                    setRenamingSnapId(null);
                                  }
                                }}
                                className="w-24 rounded border border-[var(--accent)] bg-[var(--bg-canvas)] px-1 py-0 text-[11px] text-[var(--text-primary)] focus:outline-none"
                              />
                            ) : (
                              <button
                                type="button"
                                role="tab"
                                aria-selected={selected}
                                title={`${snap.label} — ${snap.sqlPreview} (double-click to rename)`}
                                onClick={() => {
                                  setActivePinId(null);
                                  setActiveSnapshotId(latestIsLive ? null : snap.id);
                                }}
                                onDoubleClick={() => {
                                  setRenamingSnapId(snap.id);
                                  setRenameSnapDraft(snap.label);
                                }}
                                className="max-w-36 truncate"
                              >
                                {snap.label} ({snap.totalRows.toLocaleString()})
                              </button>
                            )}
                            {resultSnapshots.length > 1 ? (
                              <button
                                type="button"
                                aria-label={`Close result ${snap.label}`}
                                onClick={() => {
                                  if (activeSnapshotId === snap.id) setActiveSnapshotId(null);
                                  removeResultSnapshot(snap.id);
                                }}
                                className="rounded p-0.5 text-[var(--text-muted)] hover:text-[var(--env-prod)]"
                              >
                                <IconClose size={9} />
                              </button>
                            ) : null}
                          </div>
                        );
                      })}
                      {hasLiveDmlResult ? (
                        <button
                          type="button"
                          role="tab"
                          data-testid="live-dml-result-tab"
                          aria-selected={!viewingSnapshot}
                          onClick={() => {
                            setActivePinId(null);
                            setActiveSnapshotId(null);
                          }}
                          className={`rounded-md px-2 py-0.5 font-mono transition ${
                            !viewingSnapshot
                              ? "bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                              : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                          }`}
                        >
                          {t("grid.liveDmlTab", { count: resultMeta?.rows_affected ?? 0 })}
                        </button>
                      ) : null}
                    </>
                  ) : pageData ? (
                    <button
                      type="button"
                      role="tab"
                      aria-selected={!viewingSnapshot}
                      onClick={() => {
                        setActivePinId(null);
                        setActiveSnapshotId(null);
                      }}
                      className={`rounded-md px-2 py-0.5 font-mono transition ${
                        !viewingSnapshot
                          ? "bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                          : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                      }`}
                    >
                      {t("editor.liveResult")} (
                      {resultMeta?.total_rows.toLocaleString() ?? pageData.rowCount})
                    </button>
                  ) : null}

                  {pinnedResults.map((pin) => {
                    const selected = activePinId === pin.id;
                    return (
                      <div
                        key={pin.id}
                        className={`inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 font-mono ${
                          selected
                            ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                            : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)]"
                        }`}
                      >
                        <button
                          type="button"
                          onClick={() => {
                            setActiveSnapshotId(null);
                            setActivePinId(pin.id);
                          }}
                          title={pin.sqlPreview}
                          className="inline-flex items-center gap-1"
                        >
                          <IconPin size={10} />
                          <span>
                            {pin.label} ({pin.pageData.rowCount})
                          </span>
                        </button>
                        <button
                          type="button"
                          aria-label={`Unpin ${pin.label}`}
                          onClick={() => {
                            if (activePinId === pin.id) setActivePinId(null);
                            unpinResult(pin.id);
                          }}
                          className="rounded p-0.5 text-[var(--text-muted)] hover:text-[var(--env-prod)]"
                        >
                          <IconClose size={9} />
                        </button>
                      </div>
                    );
                  })}
                </div>

                <div className="flex shrink-0 items-center gap-1.5">
                  {pageData && !viewingSnapshot ? (
                    <button
                      type="button"
                      onClick={() => pinCurrentResult()}
                      title="Pin a snapshot of the current result page for side-by-side comparison"
                      className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    >
                      <IconPin size={10} />
                      <span>{t("editor.pinResult")}</span>
                    </button>
                  ) : null}
                  {canCompareResults ? (
                    <button
                      type="button"
                      data-testid="compare-results-btn"
                      onClick={onOpenDataDiff}
                      className="inline-flex items-center gap-1 rounded-md border border-[var(--accent)]/40 bg-[var(--accent-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--accent)] hover:opacity-90"
                    >
                      <IconGitCompare size={10} />
                      <span>{t("editor.compareResults")}</span>
                    </button>
                  ) : null}
                </div>
              </div>
            ) : null}

            {!isNotebookActive ? (
              <Suspense
                fallback={
                  <div className="flex flex-1 items-center justify-center text-xs text-[var(--text-muted)]">
                    {t("common.loading")}
                  </div>
                }
              >
                <LazyVirtualResultGrid
                  meta={viewingSnapshot ? pinnedMeta : resultMeta}
                  resultId={
                    viewingSnapshot ? viewingSnapshot.id : (resultMeta?.session_id ?? null)
                  }
                  pageData={viewingSnapshot ? viewingSnapshot.pageData : pageData}
                  pageCache={viewingSnapshot ? undefined : pageCache}
                  pageOffset={viewingSnapshot ? 0 : pageOffset}
                  pageSize={
                    viewingSnapshot ? Math.max(viewingSnapshot.pageData.rowCount, 1) : pageSize
                  }
                  engine={activeEngine}
                  dialect={activeSqlDialect}
                  spannerDialect={spannerDialect}
                  schema={schema}
                  foreignKeys={activeGridForeignKeys}
                  reverseForeignKeys={activeGridReverseForeignKeys}
                  readOnly={viewingSnapshot ? true : effectiveRo}
                  isLoading={viewingSnapshot ? false : isLoadingPage}
                  fkNavHistory={viewingSnapshot ? undefined : fkNavHistory}
                  onPageChange={(offset) => {
                    if (!viewingSnapshot) void loadPage(offset);
                  }}
                  onFetchCachePage={
                    viewingSnapshot ? undefined : (pIdx) => fetchPageIntoCache(pIdx)
                  }
                  onComputeColumnStats={
                    viewingSnapshot ? undefined : (colIdx) => computeColumnStats(colIdx)
                  }
                  onRunVisualSql={viewingSnapshot ? undefined : handleRunVisualSql}
                  onCancelStreaming={
                    viewingSnapshot ? undefined : () => void store.getState().cancelActiveQuery()
                  }
                  onFkJump={viewingSnapshot ? undefined : handleFkJump}
                  onNavigateFk={viewingSnapshot ? undefined : handleNavigateFk}
                  onFkBack={viewingSnapshot ? undefined : () => void popFkHistory()}
                  onExportRequest={(fmt, scope, guard) => {
                    if (viewingSnapshot) {
                      void import("./utils/exportData").then(
                        ({
                          downloadBinaryFile,
                          downloadTextFile,
                          exportArrowPage,
                          exportArrowPageXlsx,
                        }) => {
                          const safeName =
                            viewingSnapshot.label.replace(/[^a-zA-Z0-9._-]+/g, "_") ||
                            "cairn-snapshot";
                          if (fmt === "xlsx") {
                            const bytes = exportArrowPageXlsx(
                              viewingSnapshot.pageData,
                              viewingSnapshot.label || "Sheet1",
                            );
                            downloadBinaryFile(bytes, `${safeName}.xlsx`);
                            useToastStore
                              .getState()
                              .pushToast("Exported snapshot as XLSX", "success");
                            return;
                          }
                          const content = exportArrowPage(viewingSnapshot.pageData, fmt, {
                            engine: activeEngine,
                            ...(spannerDialect ? { spannerDialect } : {}),
                            tableName: viewingSnapshot.label,
                            csvFormulaGuard: guard,
                          });
                          downloadTextFile(
                            content,
                            `${safeName}.${fmt}`,
                            fmt === "md"
                              ? "text/markdown;charset=utf-8"
                              : "text/plain;charset=utf-8",
                          );
                          useToastStore
                            .getState()
                            .pushToast(`Exported snapshot as ${fmt.toUpperCase()}`, "success");
                        },
                      );
                      return;
                    }
                    void exportCurrentResult(fmt, scope, { csvFormulaGuard: guard });
                  }}
                  onExportToFile={
                    viewingSnapshot
                      ? undefined
                      : (fmt, fileName, guard) =>
                          void exportCurrentResultToFile(fmt, fileName, { csvFormulaGuard: guard })
                  }
                  onExportSqlDump={viewingSnapshot ? undefined : handleExportActiveSqlDump}
                  aiEnabled={aiConfigured && !effectiveAirGapped}
                  onAiFilterPrompt={
                    viewingSnapshot ? undefined : handleGridAiFilterPrompt
                  }
                />
              </Suspense>
            ) : null}
          </>
        )}
      </main>
    </div>
  );
});

const DocumentWorkspace = memo(function DocumentWorkspace({
  store,
  onOpenImport,
}: {
  store: typeof useSessionStore;
  onOpenImport: () => void;
}) {
  const connection = store((s) => s.connection);
  const engine = store((s) => s.engine);
  const environment = store((s) => s.environment);
  const readOnly = store((s) => s.readOnly);
  const collections = store((s) => s.collections);
  const docDatabases = store((s) => s.docDatabases);
  const docMode = store((s) => s.docMode);
  const docDatabase = store((s) => s.docDatabase);
  const docCollection = store((s) => s.docCollection);
  const docFilterJson = store((s) => s.docFilterJson);
  const docProjectionJson = store((s) => s.docProjectionJson);
  const docSortJson = store((s) => s.docSortJson);
  const docPipelineJson = store((s) => s.docPipelineJson);
  const docLimit = store((s) => s.docLimit);
  const documents = store((s) => s.documents);
  const docTotalItems = store((s) => s.docTotalItems);
  const docPageOffset = store((s) => s.docPageOffset);
  const docPageSize = store((s) => s.docPageSize);
  const docElapsedMs = store((s) => s.docElapsedMs);
  const isDocLoading = store((s) => s.isDocLoading);
  const errorMessage = store((s) => s.errorMessage);
  const pendingDocConfirmation = store((s) => s.pendingDocConfirmation);

  const setDocMode = store((s) => s.setDocMode);
  const setDocDatabase = store((s) => s.setDocDatabase);
  const setDocCollection = store((s) => s.setDocCollection);
  const setDocFilterJson = store((s) => s.setDocFilterJson);
  const setDocProjectionJson = store((s) => s.setDocProjectionJson);
  const setDocSortJson = store((s) => s.setDocSortJson);
  const setDocPipelineJson = store((s) => s.setDocPipelineJson);
  const setDocLimit = store((s) => s.setDocLimit);
  const refreshCollections = store((s) => s.refreshCollections);
  const executeDocumentFind = store((s) => s.executeDocumentFind);
  const executeDocumentAggregate = store((s) => s.executeDocumentAggregate);
  const cancelDocumentQuery = store((s) => s.cancelDocumentQuery);
  const insertDocument = store((s) => s.insertDocument);
  const replaceDocument = store((s) => s.replaceDocument);
  const deleteDocument = store((s) => s.deleteDocument);
  const confirmPendingDocAction = store((s) => s.confirmPendingDocAction);
  const dismissDocConfirmation = store((s) => s.dismissDocConfirmation);
  const loadDocumentPage = store((s) => s.loadDocumentPage);
  const exportCurrentDocuments = store((s) => s.exportCurrentDocuments);
  const exportCurrentDocumentsToFile = store((s) => s.exportCurrentDocumentsToFile);
  const clearError = store((s) => s.clearError);
  const openAiDrawer = store((s) => s.openAiDrawer);
  const sendAiAssist = store((s) => s.sendAiAssist);
  const { t } = useI18n();

  return (
    <Suspense
      fallback={
        <div className="flex flex-1 items-center justify-center text-xs text-[var(--text-muted)]">
          Loading Document workspace…
        </div>
      }
    >
      <LazyDocumentViewer
        engine={connection?.engine ?? engine}
        collections={collections}
        databases={docDatabases}
        mode={docMode}
        database={docDatabase}
        collection={docCollection}
        filterJson={docFilterJson}
        projectionJson={docProjectionJson}
        sortJson={docSortJson}
        pipelineJson={docPipelineJson}
        limit={docLimit}
        documents={documents}
        totalItems={docTotalItems}
        pageOffset={docPageOffset}
        pageSize={docPageSize}
        elapsedMs={docElapsedMs}
        connected={Boolean(connection && engineToParadigm(connection.engine) === "document")}
        readOnly={connection?.readOnly ?? readOnly}
        environment={connection?.environment ?? environment}
        isLoading={isDocLoading}
        errorMessage={errorMessage}
        pendingConfirmation={pendingDocConfirmation}
        onModeChange={setDocMode}
        onDatabaseChange={setDocDatabase}
        onCollectionChange={setDocCollection}
        onSelectCollection={(db, col) => {
          setDocDatabase(db);
          setDocCollection(col);
        }}
        onFilterChange={setDocFilterJson}
        onProjectionChange={setDocProjectionJson}
        onSortChange={setDocSortJson}
        onPipelineChange={setDocPipelineJson}
        onLimitChange={setDocLimit}
        onRefreshCollections={(db) => void refreshCollections(db)}
        onRunFind={() => void executeDocumentFind()}
        onRunAggregate={(confirmed) => void executeDocumentAggregate(confirmed)}
        onCancel={() => void cancelDocumentQuery()}
        onInsertDocument={insertDocument}
        onReplaceDocument={replaceDocument}
        onDeleteDocument={deleteDocument}
        onConfirmPendingAction={() => void confirmPendingDocAction()}
        onDismissConfirmation={dismissDocConfirmation}
        onPageChange={(offset) => void loadDocumentPage(offset)}
        onExport={(fmt, scope, guard) => void exportCurrentDocuments(fmt, scope, guard)}
        onExportToFile={(fmt, fn, guard) => void exportCurrentDocumentsToFile(fmt, fn, guard)}
        onOpenImport={onOpenImport}
        onClearError={clearError}
        onFixWithAi={() => {
          const cur = store.getState();
          openAiDrawer("assistant");
          void sendAiAssist({
            taskKind: "fix_error",
            prompt: t("ai.fixPrompt"),
            currentSql: cur.docMode === "aggregate" ? cur.docPipelineJson : cur.docFilterJson,
            errorMessage,
          });
        }}
      />
    </Suspense>
  );
});

const KeyValueWorkspace = memo(function KeyValueWorkspace({
  store,
}: {
  store: typeof useSessionStore;
}) {
  const connection = store((s) => s.connection);
  const engine = store((s) => s.engine);
  const environment = store((s) => s.environment);
  const readOnly = store((s) => s.readOnly);
  const kvTree = store((s) => s.kvTree);
  const kvKeyMetadata = store((s) => s.kvKeyMetadata);
  const kvNextCursor = store((s) => s.kvNextCursor);
  const kvNextCursorToken = store((s) => s.kvNextCursorToken);
  const kvScanComplete = store((s) => s.kvScanComplete);
  const kvScanAppend = store((s) => s.kvScanAppend);
  const kvPattern = store((s) => s.kvPattern);
  const kvDelimiter = store((s) => s.kvDelimiter);
  const kvSelectedValue = store((s) => s.kvSelectedValue);
  const kvCliOutput = store((s) => s.kvCliOutput);
  const isKvLoading = store((s) => s.isKvLoading);
  const errorMessage = store((s) => s.errorMessage);
  const pendingKvConfirmation = store((s) => s.pendingKvConfirmation);

  const setKvPattern = store((s) => s.setKvPattern);
  const setKvDelimiter = store((s) => s.setKvDelimiter);
  const setKvScanAppend = store((s) => s.setKvScanAppend);
  const clearKvCliOutput = store((s) => s.clearKvCliOutput);
  const scanKvKeys = store((s) => s.scanKvKeys);
  const selectKvKey = store((s) => s.selectKvKey);
  const runKvCommand = store((s) => s.runKvCommand);
  const confirmPendingKvAction = store((s) => s.confirmPendingKvAction);
  const dismissKvConfirmation = store((s) => s.dismissKvConfirmation);
  const setKvValue = store((s) => s.setKvValue);
  const updateKvTtl = store((s) => s.updateKvTtl);
  const deleteKvKeys = store((s) => s.deleteKvKeys);
  const clearError = store((s) => s.clearError);
  const openAiDrawer = store((s) => s.openAiDrawer);
  const sendAiAssist = store((s) => s.sendAiAssist);
  const { t } = useI18n();

  return (
    <Suspense
      fallback={
        <div className="flex flex-1 items-center justify-center text-xs text-[var(--text-muted)]">
          Loading Key-Value workspace…
        </div>
      }
    >
      <LazyKeyValueBrowser
        engine={connection?.engine ?? engine}
        tree={kvTree}
        keyMetadata={kvKeyMetadata}
        nextCursor={kvNextCursor}
        nextCursorToken={kvNextCursorToken}
        scanComplete={kvScanComplete}
        scanAppend={kvScanAppend}
        pattern={kvPattern}
        delimiter={kvDelimiter}
        selectedValue={kvSelectedValue}
        cliOutput={kvCliOutput}
        connected={Boolean(connection && engineToParadigm(connection.engine) === "key_value")}
        readOnly={connection?.readOnly ?? readOnly}
        environment={connection?.environment ?? environment}
        isLoading={isKvLoading}
        errorMessage={errorMessage}
        pendingConfirmation={pendingKvConfirmation}
        onPatternChange={setKvPattern}
        onDelimiterChange={setKvDelimiter}
        onScanAppendChange={setKvScanAppend}
        onScanNext={(cursor, token) => void scanKvKeys(cursor, token)}
        onSelectKey={(key) => void selectKvKey(key)}
        onRunCommand={(parts) => void runKvCommand(parts, false)}
        onClearCliOutput={clearKvCliOutput}
        onConfirmCommand={() => void confirmPendingKvAction()}
        onDismissConfirmation={dismissKvConfirmation}
        onSetValue={setKvValue}
        onUpdateTtl={updateKvTtl}
        onDeleteKeys={deleteKvKeys}
        onClearError={clearError}
        onFixWithAi={() => {
          openAiDrawer("assistant");
          void sendAiAssist({
            taskKind: "fix_error",
            prompt: t("ai.fixPrompt"),
            errorMessage,
          });
        }}
      />
    </Suspense>
  );
});

export function App({ store = useSessionStore }: AppProps) {
  const paradigm = store((s) => s.activeParadigm);
  const engine = store((s) => s.engine);
  const spannerDialect = store((s) => s.spannerDialect);
  const connection = store((s) => s.connection);
  const environment = store((s) => s.environment);
  const schema = store((s) => s.schema);
  const databases = store((s) => s.databases);
  const tabIdsKey = store((s) => s.tabs.map((t) => t.id).join("\u0000"));
  const activeTabId = store((s) => s.activeTabId);
  const docDatabase = store((s) => s.docDatabase);
  const docCollection = store((s) => s.docCollection);
  const resultMeta = store((s) => s.resultMeta);
  const pageData = store((s) => s.pageData);
  const pinnedResults = store((s) => s.pinnedResults);
  const resultSnapshots = store((s) => s.resultSnapshots);
  const sqlViewMode = store((s) => s.sqlViewMode);
  const txMode = store((s) => s.txMode);
  const inManualTx = store((s) => s.inManualTx);
  const activeTable = store((s) => s.activeTable);
  const errorMessage = store((s) => s.errorMessage);
  const profiles = store((s) => s.profiles);
  const sqlitePathHints = store((s) => s.sqlitePathHints);
  const readOnly = store((s) => s.readOnly);
  const isConnecting = store((s) => s.isConnecting);
  const isExecuting = store((s) => s.isExecuting);
  const appSettings = store((s) => s.appSettings);
  const appSettingsLoaded = store((s) => s.appSettingsLoaded);
  const securityPolicy = store((s) => s.securityPolicy);
  const updateCheckStatus = store((s) => s.updateCheckStatus);
  const updateBannerDismissed = store((s) => s.updateBannerDismissed);
  const updateInstallState = store((s) => s.updateInstallState);
  const updateProgress = store((s) => s.updateProgress);
  const updateInstallError = store((s) => s.updateInstallError);
  const queryHistory = store((s) => s.queryHistory);
  const savedQueries = store((s) => s.savedQueries);
  const savedQueryFolders = store((s) => s.savedQueryFolders);
  const knownHosts = store((s) => s.knownHosts);
  const explainPlan = store((s) => s.explainPlan);
  const serverProcesses = store((s) => s.serverProcesses);
  const serverMetrics = store((s) => s.serverMetrics);
  const diagnosticsError = store((s) => s.diagnosticsError);
  const securityCheckError = store((s) => s.securityCheckError);
  const knownHostsError = store((s) => s.knownHostsError);
  const activityConsole = store((s) => s.activityConsole);
  const aiDrawerOpen = store((s) => s.aiDrawerOpen);
  const aiConfig = store((s) => s.aiConfig);
  const activeSessions = store((s) => s.activeSessions);
  const activeSessionsWarnings = store((s) => s.activeSessionsWarnings);
  const isLoadingActiveSessions = store((s) => s.isLoadingActiveSessions);
  const activeSessionsError = store((s) => s.activeSessionsError);
  const savedWorkspaces = store((s) => s.savedWorkspaces);

  const loadAppSettings = store((s) => s.loadAppSettings);
  const loadAiConfig = store((s) => s.loadAiConfig);
  const openAiDrawer = store((s) => s.openAiDrawer);
  const closeAiDrawer = store((s) => s.closeAiDrawer);
  const sendAiAssist = store((s) => s.sendAiAssist);
  const runAiAdvisor = store((s) => s.runAiAdvisor);
  const refreshActiveSessions = store((s) => s.refreshActiveSessions);
  const saveCurrentWorkspace = store((s) => s.saveCurrentWorkspace);
  const restoreSavedWorkspace = store((s) => s.restoreSavedWorkspace);
  const deleteSavedWorkspace = store((s) => s.deleteSavedWorkspace);
  const { t } = useI18n();
  const loadProfiles = store((s) => s.loadProfiles);
  const loadSqlitePathHints = store((s) => s.loadSqlitePathHints);
  const restoreWorkspaceTabs = store((s) => s.restoreWorkspaceTabs);
  const flushWorkspaceTabs = store((s) => s.flushWorkspaceTabs);
  const setEngine = store((s) => s.setEngine);
  const setFilePath = store((s) => s.setFilePath);
  const setActiveParadigm = store((s) => s.setActiveParadigm);
  const setWorkspaceMode = store((s) => s.setWorkspaceMode);
  const setSqlViewMode = store((s) => s.setSqlViewMode);
  const setSqlExecutionMode = store((s) => s.setSqlExecutionMode);
  const setTxMode = store((s) => s.setTxMode);
  const commitManualTx = store((s) => s.commitManualTx);
  const rollbackManualTx = store((s) => s.rollbackManualTx);
  const switchSchema = store((s) => s.switchSchema);
  const setSql = store((s) => s.setSql);
  const setDocMode = store((s) => s.setDocMode);
  const setDocFilterJson = store((s) => s.setDocFilterJson);
  const setDocPipelineJson = store((s) => s.setDocPipelineJson);
  const setReadOnly = store((s) => s.setReadOnly);
  const connect = store((s) => s.connect);
  const connectInNewTab = store((s) => s.connectInNewTab);
  const diffSchemas = store((s) => s.diffSchemas);
  const searchDatabase = store((s) => s.searchDatabase);
  const launchDemoDatabase = store((s) => s.launchDemoDatabase);
  const disconnect = store((s) => s.disconnect);
  const pingActiveConnection = store((s) => s.pingActiveConnection);
  const switchDatabase = store((s) => s.switchDatabase);
  const openTable = store((s) => s.openTable);
  const extractSqlParams = store((s) => s.extractSqlParams);
  const executeQuery = store((s) => s.executeQuery);
  const executeSqlText = store((s) => s.executeSqlText);
  const runStatementAtCursor = store((s) => s.runStatementAtCursor);
  const cancelActiveQuery = store((s) => s.cancelActiveQuery);
  const formatActiveSql = store((s) => s.formatActiveSql);
  const explainActiveSql = store((s) => s.explainActiveSql);
  const clearExplainPlan = store((s) => s.clearExplainPlan);
  const refreshSchema = store((s) => s.refreshSchema);
  const refreshCollections = store((s) => s.refreshCollections);
  const scanKvKeys = store((s) => s.scanKvKeys);
  const exportCurrentResult = store((s) => s.exportCurrentResult);
  const exportCurrentResultToFile = store((s) => s.exportCurrentResultToFile);
  const exportSqlDumpToFile = store((s) => s.exportSqlDumpToFile);
  const previewImportContent = store((s) => s.previewImportContent);
  const importDataToTable = store((s) => s.importDataToTable);
  const importDocuments = store((s) => s.importDocuments);
  const selectProfile = store((s) => s.selectProfile);
  const toggleAirGapped = store((s) => s.toggleAirGapped);
  const setTheme = store((s) => s.setTheme);
  const setLocale = store((s) => s.setLocale);
  const zoomIn = store((s) => s.zoomIn);
  const zoomOut = store((s) => s.zoomOut);
  const resetZoom = store((s) => s.resetZoom);
  const checkForUpdates = store((s) => s.checkForUpdates);
  const installAvailableUpdate = store((s) => s.installAvailableUpdate);
  const relaunchApp = store((s) => s.relaunchApp);
  const dismissUpdateBanner = store((s) => s.dismissUpdateBanner);
  const openUpdateBanner = store((s) => s.openUpdateBanner);
  const skipUpdateVersion = store((s) => s.skipUpdateVersion);
  const saveUpdatePreferences = store((s) => s.saveUpdatePreferences);
  const addTab = store((s) => s.addTab);
  const closeTab = store((s) => s.closeTab);
  const switchTab = store((s) => s.switchTab);
  const loadQueryHistory = store((s) => s.loadQueryHistory);
  const clearQueryHistory = store((s) => s.clearQueryHistory);
  const loadSavedQueries = store((s) => s.loadSavedQueries);
  const saveQuerySnippet = store((s) => s.saveQuerySnippet);
  const deleteQuerySnippet = store((s) => s.deleteQuerySnippet);
  const loadKnownHosts = store((s) => s.loadKnownHosts);
  const trustKnownHost = store((s) => s.trustKnownHost);
  const removeKnownHost = store((s) => s.removeKnownHost);
  const loadServerDiagnostics = store((s) => s.loadServerDiagnostics);
  const killServerProcess = store((s) => s.killServerProcess);
  const getTableDdl = store((s) => s.getTableDdl);
  const clearActivityConsole = store((s) => s.clearActivityConsole);

  const updatesCount = useStagingStore(
    (s) => Object.keys(s.updates).length + s.inserts.length + Object.keys(s.deletes).length,
  );

  const [dismissedWelcome, setDismissedWelcome] = useState(false);
  const [connectionsOpen, setConnectionsOpen] = useState(false);
  const [cloudExplorerOpen, setCloudExplorerOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [diffOpen, setDiffOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [savedQueriesOpen, setSavedQueriesOpen] = useState(false);
  const [knownHostsOpen, setKnownHostsOpen] = useState(false);
  const [erDiagramOpen, setErDiagramOpen] = useState(false);
  const [schemaDiffOpen, setSchemaDiffOpen] = useState(false);
  const [databaseSearchOpen, setDatabaseSearchOpen] = useState(false);
  const [dataDiffOpen, setDataDiffOpen] = useState(false);
  const [localHistoryOpen, setLocalHistoryOpen] = useState(false);
  const [createTableOpen, setCreateTableOpen] = useState(false);
  const [serverMonitorOpen, setServerMonitorOpen] = useState(false);
  const [securityModalOpen, setSecurityModalOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [consoleOpen, setConsoleOpen] = useState(false);
  const [queryBuilderOpen, setQueryBuilderOpen] = useState(false);
  const [importWizardOpen, setImportWizardOpen] = useState(false);
  const [mockDataOpen, setMockDataOpen] = useState(false);
  const [activityMonitorOpen, setActivityMonitorOpen] = useState(false);
  const [mcpServerOpen, setMcpServerOpen] = useState(false);
  const [inlineAiOpen, setInlineAiOpen] = useState(false);
  const [inlineAiTabId, setInlineAiTabId] = useState<string | null>(null);
  const [inlineAiSelection, setInlineAiSelection] = useState<SqlInlineAiSelection | null>(null);
  const [aiAdvisor, setAiAdvisor] = useState<{
    open: boolean;
    mode: AiAdvisorMode;
    initialExplainPlan: string;
    initialMigrationDdl: string;
  }>({
    open: false,
    mode: "index_advisor",
    initialExplainPlan: "",
    initialMigrationDdl: "",
  });
  const [importModal, setImportModal] = useState<{
    open: boolean;
    mode: "relational" | "document";
    namespace: string;
    table: string;
  }>({ open: false, mode: "relational", namespace: "", table: "" });
  const [paramPrompt, setParamPrompt] = useState<{
    open: boolean;
    sql: string;
    specs: QueryParamSpec[];
    mode: "execute" | "explain" | "explain_analyze";
    originTabId: string;
  }>({ open: false, sql: "", specs: [], mode: "execute", originTabId: "" });
  const [namedParamPrompt, setNamedParamPrompt] = useState<{
    open: boolean;
    sql: string;
    params: NamedSqlParam[];
    mode: "execute" | "explain" | "explain_analyze";
    originTabId: string;
  }>({ open: false, sql: "", params: [], mode: "execute", originTabId: "" });
  const [recentParamsByTab, setRecentParamsByTab] = useState<
    Record<string, Record<string, ParamBindValue>>
  >({});
  const [recentNamedParamsByTab, setRecentNamedParamsByTab] = useState<
    Record<string, Record<string, SqlParamBinding>>
  >({});
  const cursorByteOffsetRef = useRef(0);
  const startupUpdateCheckedRef = useRef(false);
  const ddlReqSeqRef = useRef(0);
  const handleCursorOffsetChange = useCallback((byteOffset: number) => {
    cursorByteOffsetRef.current = byteOffset;
  }, []);
  const [ddlModal, setDdlModal] = useState<{
    open: boolean;
    title: string;
    ddl: string | null;
    error: string | null;
    isLoading: boolean;
  }>({ open: false, title: "", ddl: null, error: null, isLoading: false });

  // Reset Inline AI bar and selection whenever activeTabId changes so Tab A's selection never leaks into Tab B
  useEffect(() => {
    if (inlineAiTabId && inlineAiTabId !== activeTabId) {
      setInlineAiOpen(false);
      setInlineAiSelection(null);
      setInlineAiTabId(null);
    }
  }, [activeTabId, inlineAiTabId]);

  // Prune per-tab recent parameter cache when tabs are closed.
  useEffect(() => {
    const liveIds = new Set(tabIdsKey.split("\u0000").filter(Boolean));
    setRecentParamsByTab((prev) => {
      const keys = Object.keys(prev);
      if (keys.every((k) => liveIds.has(k))) return prev;
      const next: Record<string, Record<string, ParamBindValue>> = {};
      for (const k of keys) {
        if (liveIds.has(k) && prev[k]) next[k] = prev[k];
      }
      return next;
    });
    setRecentNamedParamsByTab((prev) => {
      const keys = Object.keys(prev);
      if (keys.every((k) => liveIds.has(k))) return prev;
      const next: Record<string, Record<string, SqlParamBinding>> = {};
      for (const k of keys) {
        if (liveIds.has(k) && prev[k]) next[k] = prev[k];
      }
      return next;
    });
  }, [tabIdsKey]);

  useEffect(() => {
    if (store === useSessionStore) {
      restoreWorkspaceTabs();
      window.addEventListener("beforeunload", flushWorkspaceTabs);
    }
    void loadAppSettings();
    void loadProfiles();
    void loadSqlitePathHints();
    void loadAiConfig();
    return () => {
      if (store === useSessionStore) {
        window.removeEventListener("beforeunload", flushWorkspaceTabs);
      }
    };
  }, [
    store,
    restoreWorkspaceTabs,
    flushWorkspaceTabs,
    loadAppSettings,
    loadProfiles,
    loadSqlitePathHints,
    loadAiConfig,
  ]);

  // Silent startup background update check (Tauri desktop only, never when Air-Gapped or disabled)
  useEffect(() => {
    if (startupUpdateCheckedRef.current || !appSettingsLoaded || !isTauriRuntime()) {
      return;
    }
    const effectiveAirGapped = Boolean(securityPolicy?.airGapped || appSettings.air_gapped);
    const updaterAllowed = securityPolicy ? securityPolicy.updaterEnabled : true;
    if (effectiveAirGapped || !updaterAllowed || appSettings.auto_check_updates === false) {
      startupUpdateCheckedRef.current = true;
      return;
    }
    const timer = setTimeout(() => {
      startupUpdateCheckedRef.current = true;
      void checkForUpdates({ silent: true });
    }, 3000);
    return () => clearTimeout(timer);
  }, [
    appSettingsLoaded,
    appSettings.air_gapped,
    appSettings.auto_check_updates,
    securityPolicy,
    checkForUpdates,
  ]);

  // Preload paradigm chunks proactively when user picks Document / KV engine for instant switch.
  useEffect(() => {
    const p = engineToParadigm(engine);
    if (p === "document") {
      void import("./components/document/DocumentViewer");
    } else if (p === "key_value") {
      void import("./components/kv/KeyValueBrowser");
    }
  }, [engine]);

  const anyModalOpen =
    connectionsOpen ||
    paletteOpen ||
    diffOpen ||
    historyOpen ||
    savedQueriesOpen ||
    knownHostsOpen ||
    erDiagramOpen ||
    schemaDiffOpen ||
    databaseSearchOpen ||
    dataDiffOpen ||
    localHistoryOpen ||
    createTableOpen ||
    serverMonitorOpen ||
    securityModalOpen ||
    shortcutsOpen ||
    queryBuilderOpen ||
    importWizardOpen ||
    mockDataOpen ||
    activityMonitorOpen ||
    mcpServerOpen ||
    aiAdvisor.open ||
    importModal.open ||
    paramPrompt.open ||
    namedParamPrompt.open ||
    ddlModal.open ||
    aiDrawerOpen ||
    Boolean(explainPlan);

  // Global keyboard shortcuts (block tab shortcuts while any modal/drawer is open)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target;
      const inEditable = Boolean(
        target instanceof HTMLElement &&
          (target.tagName === "INPUT" ||
            target.tagName === "TEXTAREA" ||
            target.tagName === "SELECT" ||
            target.isContentEditable ||
            target.closest(".cm-editor")),
      );

      if (!e.metaKey && !e.ctrlKey && !e.altKey) {
        if (e.key === "?" && !inEditable && !anyModalOpen) {
          e.preventDefault();
          setShortcutsOpen(true);
        }
        return;
      }

      if (!(e.metaKey || e.ctrlKey)) {
        return;
      }

      const key = e.key.toLowerCase();
      if (key === "+" || key === "=" || e.code === "Equal" || e.code === "NumpadAdd") {
        e.preventDefault();
        void zoomIn();
        return;
      }
      if (key === "-" || key === "_" || e.code === "Minus" || e.code === "NumpadSubtract") {
        e.preventDefault();
        void zoomOut();
        return;
      }
      if (key === "0" || e.code === "Digit0" || e.code === "Numpad0") {
        e.preventDefault();
        void resetZoom();
        return;
      }
      if (key === "k") {
        e.preventDefault();
        setPaletteOpen((prev) => !prev);
        return;
      }
      if (key === "a" && e.shiftKey) {
        e.preventDefault();
        if (store.getState().aiDrawerOpen) {
          closeAiDrawer();
        } else {
          openAiDrawer("assistant");
        }
        return;
      }
      if (anyModalOpen) {
        return;
      }
      if (key === "i" && !e.shiftKey) {
        e.preventDefault();
        setDismissedWelcome(true);
        setActiveParadigm("relational");
        setWorkspaceMode("query");
        setSqlViewMode("editor");
        setInlineAiSelection(null);
        setInlineAiTabId(store.getState().activeTabId);
        setInlineAiOpen(true);
        return;
      }
      if (key === "o" && !e.shiftKey) {
        e.preventDefault();
        setConnectionsOpen(true);
      } else if (key === "f" && e.shiftKey) {
        e.preventDefault();
        void formatActiveSql();
      } else if (key === "`" && !e.shiftKey) {
        e.preventDefault();
        setConsoleOpen((prev) => !prev);
      } else if (key === "s" && !e.shiftKey) {
        e.preventDefault();
        setSavedQueriesOpen(true);
      } else if (key === "t" && !e.shiftKey) {
        e.preventDefault();
        addTab();
      } else if (key === "w" && !e.shiftKey) {
        const cur = store.getState();
        if (cur.tabs.length > 1) {
          e.preventDefault();
          void closeTab(cur.activeTabId);
        }
      } else if (key >= "1" && key <= "9") {
        const idx = Number.parseInt(key, 10) - 1;
        const targetTab = store.getState().tabs[idx];
        if (targetTab) {
          e.preventDefault();
          switchTab(targetTab.id);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    addTab,
    anyModalOpen,
    closeAiDrawer,
    closeTab,
    formatActiveSql,
    openAiDrawer,
    resetZoom,
    zoomIn,
    zoomOut,
    setActiveParadigm,
    setSqlViewMode,
    setWorkspaceMode,
    store,
    switchTab,
  ]);

  useEffect(() => {
    let lastWheelZoomAt = 0;
    const onWheel = (e: WheelEvent) => {
      if (!(e.ctrlKey || e.metaKey) || e.deltaY === 0) {
        return;
      }
      if (e.target instanceof Element && e.target.closest(".cairn-dot-grid")) {
        return;
      }
      e.preventDefault();
      const now = Date.now();
      if (now - lastWheelZoomAt < 80) {
        return;
      }
      lastWheelZoomAt = now;
      if (e.deltaY < 0) {
        void zoomIn();
      } else {
        void zoomOut();
      }
    };
    window.addEventListener("wheel", onWheel, { passive: false });
    return () => window.removeEventListener("wheel", onWheel);
  }, [zoomIn, zoomOut]);

  const handleInspectDdl = useCallback(
    (namespace: string, table: string) => {
      const seq = ++ddlReqSeqRef.current;
      const originTabId = store.getState().activeTabId;
      const title = namespace ? `${namespace}.${table}` : table;
      setDdlModal({ open: true, title, ddl: null, error: null, isLoading: true });
      void getTableDdl(namespace, table, { throwOnError: true, tabIdOverride: originTabId })
        .then((ddl) => {
          if (ddlReqSeqRef.current !== seq) return;
          setDdlModal({ open: true, title, ddl, error: null, isLoading: false });
        })
        .catch((err: unknown) => {
          if (ddlReqSeqRef.current !== seq) return;
          const message = err instanceof Error ? err.message : String(err);
          setDdlModal({ open: true, title, ddl: null, error: message, isLoading: false });
        });
    },
    [getTableDdl, store],
  );

  const handleImportTable = useCallback((namespace: string, table: string) => {
    setImportModal({ open: true, mode: "relational", namespace, table });
  }, []);

  const handleOpenActiveImport = useCallback(() => {
    if (paradigm === "document") {
      setImportModal({ open: true, mode: "document", namespace: "", table: "" });
    } else {
      setImportModal({
        open: true,
        mode: "relational",
        namespace: activeTable?.namespace ?? "",
        table: activeTable?.name ?? useStagingStore.getState().tableName,
      });
    }
  }, [activeTable, paradigm]);

  const handleExportSqlDumpFromTools = useCallback(() => {
    const tbl = activeTable?.name || useStagingStore.getState().tableName;
    if (!tbl) {
      useToastStore.getState().pushToast("Select a table to export a SQL dump.", "warning");
      return;
    }
    void exportSqlDumpToFile(activeTable?.namespace ?? null, tbl);
  }, [activeTable, exportSqlDumpToFile]);

  const handlePromptParams = useCallback(
    (
      targetSql: string,
      specs: QueryParamSpec[],
      mode: "execute" | "explain" | "explain_analyze",
      originTabId?: string,
    ) => {
      const tabId = originTabId ?? store.getState().activeTabId;
      setParamPrompt({ open: true, sql: targetSql, specs, mode, originTabId: tabId });
    },
    [store],
  );

  const handlePromptNamedParams = useCallback(
    (
      targetSql: string,
      params: NamedSqlParam[],
      mode: "execute" | "explain" | "explain_analyze",
      originTabId?: string,
    ) => {
      const tabId = originTabId ?? store.getState().activeTabId;
      setNamedParamPrompt({ open: true, sql: targetSql, params, mode, originTabId: tabId });
    },
    [store],
  );

  const runActiveSqlWithParams = useCallback(() => {
    const cur = store.getState();
    if (!cur.connection || cur.isExecuting || !cur.sql.trim()) {
      return;
    }
    const originTabId = cur.activeTabId;
    const originConnectionId = cur.connection.connectionId;
    const capturedSql = cur.sql;
    const namedParams = extractNamedSqlParams(capturedSql);
    if (namedParams.length > 0) {
      handlePromptNamedParams(capturedSql, namedParams, "execute", originTabId);
      return;
    }
    void extractSqlParams(capturedSql).then((specs) => {
      if (getTabConnectionId(store.getState(), originTabId) !== originConnectionId) {
        return;
      }
      if (specs.length > 0) {
        handlePromptParams(capturedSql, specs, "execute", originTabId);
      } else {
        void executeQuery(false, originTabId);
      }
    });
  }, [executeQuery, extractSqlParams, handlePromptNamedParams, handlePromptParams, store]);

  const explainActiveSqlWithParams = useCallback(
    (analyze: boolean) => {
      const cur = store.getState();
      if (!cur.connection || cur.isExecuting || !cur.sql.trim()) {
        return;
      }
      const originTabId = cur.activeTabId;
      const originConnectionId = cur.connection.connectionId;
      const capturedSql = cur.sql;
      const namedParams = extractNamedSqlParams(capturedSql);
      if (namedParams.length > 0) {
        handlePromptNamedParams(
          capturedSql,
          namedParams,
          analyze ? "explain_analyze" : "explain",
          originTabId,
        );
        return;
      }
      void extractSqlParams(capturedSql).then((specs) => {
        if (getTabConnectionId(store.getState(), originTabId) !== originConnectionId) {
          return;
        }
        if (specs.length > 0) {
          handlePromptParams(
            capturedSql,
            specs,
            analyze ? "explain_analyze" : "explain",
            originTabId,
          );
        } else {
          void explainActiveSql(analyze, false, undefined, {
            tabIdOverride: originTabId,
            sqlOverride: capturedSql,
          });
        }
      });
    },
    [explainActiveSql, extractSqlParams, handlePromptNamedParams, handlePromptParams, store],
  );

  const handleLoadSnippetText = useCallback(
    (snippetText: string, targetParadigm: ActiveParadigm = "relational") => {
      setDismissedWelcome(true);
      setActiveParadigm(targetParadigm);
      if (targetParadigm === "document") {
        const trimmed = snippetText.trim();
        if (trimmed.startsWith("[")) {
          setDocMode("aggregate");
          setDocPipelineJson(snippetText);
        } else {
          setDocMode("find");
          setDocFilterJson(snippetText);
        }
      } else if (targetParadigm === "relational") {
        setWorkspaceMode("query");
        setSql(snippetText);
      }
    },
    [setActiveParadigm, setDocFilterJson, setDocMode, setDocPipelineJson, setSql, setWorkspaceMode],
  );

  const handleOpenSnippetInNewTab = useCallback(
    (snippetText: string, title: string, targetParadigm: ActiveParadigm = "relational") => {
      setDismissedWelcome(true);
      addTab(targetParadigm, title);
      handleLoadSnippetText(snippetText, targetParadigm);
    },
    [addTab, handleLoadSnippetText],
  );

  const handleSelectWelcomeEngine = useCallback(
    (eng: EngineId) => {
      setEngine(eng);
      setDismissedWelcome(true);
      setActiveParadigm(engineToParadigm(eng));
      setConnectionsOpen(true);
    },
    [setActiveParadigm, setEngine],
  );

  const handleConnectSqlitePath = useCallback(
    (path: string) => {
      setEngine("sqlite");
      setFilePath(path);
      setActiveParadigm("relational");
      setDismissedWelcome(true);
      void connect();
    },
    [connect, setActiveParadigm, setEngine, setFilePath],
  );

  const handleLaunchDemo = useCallback(
    (reset = false) => {
      setDismissedWelcome(true);
      void launchDemoDatabase(reset ? { reset: true } : undefined);
    },
    [launchDemoDatabase],
  );

  const handleErrorRecoveryAction = useCallback((action: ErrorRecoveryAction) => {
    if (action === "open_connections") {
      setConnectionsOpen(true);
    } else if (action === "open_known_hosts") {
      setKnownHostsOpen(true);
    } else if (action === "open_security") {
      setSecurityModalOpen(true);
    }
  }, []);

  const isRelationalConnected = Boolean(
    connection && engineToParadigm(connection.engine) === "relational",
  );
  const isDocumentConnected = Boolean(
    connection && engineToParadigm(connection.engine) === "document",
  );
  const effectiveRo = connection?.readOnly ?? readOnly;
  const effectiveEnv = connection?.environment ?? environment;
  const activeEngine = connection?.engine ?? engine;
  const effectiveAirGapped = Boolean(
    securityPolicy?.airGapped || appSettings.air_gapped || aiConfig?.blockedByAirGap,
  );
  const aiConfigured = isAiProviderConfigured(aiConfig);
  const activeSqlDialect = useMemo(
    () => engineToSqlDialect(activeEngine, spannerDialect),
    [activeEngine, spannerDialect],
  );

  const handleOpenInlineAi = useCallback(
    (selection?: SqlInlineAiSelection | null) => {
      setDismissedWelcome(true);
      setActiveParadigm("relational");
      setWorkspaceMode("query");
      setSqlViewMode("editor");
      setInlineAiSelection(selection ?? null);
      setInlineAiTabId(store.getState().activeTabId);
      setInlineAiOpen(true);
    },
    [setActiveParadigm, setSqlViewMode, setWorkspaceMode, store],
  );

  const handleCloseInlineAi = useCallback(() => {
    setInlineAiOpen(false);
    setInlineAiSelection(null);
    setInlineAiTabId(null);
  }, []);

  const handleOpenActivityMonitor = useCallback(() => {
    setActivityMonitorOpen(true);
    void refreshActiveSessions();
  }, [refreshActiveSessions]);

  const handleOpenIndexAdvisor = useCallback((initialPlan = "") => {
    setAiAdvisor({
      open: true,
      mode: "index_advisor",
      initialExplainPlan: initialPlan,
      initialMigrationDdl: "",
    });
  }, []);

  const handleOpenMigrationReview = useCallback((initialDdl = "") => {
    setAiAdvisor({
      open: true,
      mode: "migration_review",
      initialExplainPlan: "",
      initialMigrationDdl: initialDdl,
    });
  }, []);

  const handleSaveWorkspace = useCallback(
    (name: string) => {
      const saved = saveCurrentWorkspace(name);
      if (saved) {
        useToastStore
          .getState()
          .pushToast(t("tools.workspaceSavedNotice", { name: saved.name }), "success", 2500);
      }
    },
    [saveCurrentWorkspace, t],
  );

  const handleRestoreWorkspace = useCallback(
    (id: string) => {
      const ok = restoreSavedWorkspace(id);
      if (ok) {
        setDismissedWelcome(true);
        useToastStore
          .getState()
          .pushToast(t("tools.workspaceRestoredNotice"), "info", 2500);
        return;
      }
      if (store.getState().hasUnsavedWorkspaceChanges()) {
        useToastStore.getState().pushToast(t("tools.workspaceConfirmRestore"), "warning", 6000, {
          label: t("tools.workspaceConfirmAction"),
          onClick: () => {
            if (restoreSavedWorkspace(id, { confirmed: true })) {
              setDismissedWelcome(true);
              useToastStore
                .getState()
                .pushToast(t("tools.workspaceRestoredNotice"), "info", 2500);
            }
          },
        });
      }
    },
    [restoreSavedWorkspace, store, t],
  );

  const handleDeleteWorkspace = useCallback(
    (id: string) => {
      deleteSavedWorkspace(id);
    },
    [deleteSavedWorkspace],
  );

  const handleDirectCommitStaging = useCallback(() => {
    const stagingState = useStagingStore.getState();
    const columnTypes = resolveTableColumnTypes(
      stagingState.tableName,
      schema,
      pageData?.columns,
    );
    const txSql = stagingState.buildTransactionSql(activeEngine, spannerDialect, {
      inManualTx: inManualTx || txMode === "manual",
      columnTypes,
    });
    if (!txSql) return;
    void executeSqlText(txSql, { fromStaging: true }).then((res) => {
      if (res.ok) {
        useStagingStore.getState().clearAll();
      }
    });
  }, [activeEngine, executeSqlText, inManualTx, pageData?.columns, schema, spannerDialect, txMode]);

  const handleCreateTableDdl = useCallback(
    async (
      ddlSql: string,
    ): Promise<{ ok: boolean; needsConfirmation?: boolean; error?: string }> => {
      const res = await executeSqlText(ddlSql);
      if (res.ok) {
        await refreshSchema(true);
        return { ok: true };
      }
      if (res.needsConfirmation) {
        return {
          ok: false,
          needsConfirmation: true,
          error: "Confirmation required — review the confirmation banner.",
        };
      }
      return { ok: false, error: res.error ?? "Failed to create table." };
    },
    [executeSqlText, refreshSchema],
  );

  const insertIdentifierIntoSql = useCallback(
    (text: string) => {
      setActiveParadigm("relational");
      setWorkspaceMode("query");
      const cur = store.getState().sql;
      const sep = cur && !cur.endsWith(" ") && !cur.endsWith("\n") ? " " : "";
      setSql(`${cur}${sep}${text}`);
    },
    [setActiveParadigm, setSql, setWorkspaceMode, store],
  );

  // Search Everywhere command palette items (All / Tables / Columns / Queries / Connections / Actions)
  const paletteCommands = useMemo<PaletteCommand[]>(() => {
    const base: PaletteCommand[] = [];

    if (isRelationalConnected || !connection) {
      base.push(
        {
          id: "run-sql",
          category: "Query",
          scope: "actions",
          label: "Execute Active SQL Statement",
          shortcut: "Mod+Enter",
          action: runActiveSqlWithParams,
        },
        {
          id: "run-current-sql",
          category: "Query",
          scope: "actions",
          label: "Run Statement at Cursor",
          shortcut: "Mod+R",
          action: () => void runStatementAtCursor(cursorByteOffsetRef.current),
        },
        {
          id: "run-smallest-sql",
          category: "Query",
          scope: "actions",
          label: "Run Smallest Statement (Subquery)",
          action: () => {
            setSqlExecutionMode("smallest_statement");
            const cur = store.getState();
            const target = extractExecutionTarget(
              cur.sql,
              cursorByteOffsetRef.current,
              0,
              0,
              "smallest_statement",
            );
            if (target.sql.trim()) {
              void executeSqlText(target.sql);
            }
          },
        },
        {
          id: "run-largest-sql",
          category: "Query",
          scope: "actions",
          label: "Run Largest Statement",
          action: () => {
            setSqlExecutionMode("largest_statement");
            const cur = store.getState();
            const target = extractExecutionTarget(
              cur.sql,
              cursorByteOffsetRef.current,
              0,
              0,
              "largest_statement",
            );
            if (target.sql.trim()) {
              void executeSqlText(target.sql);
            }
          },
        },
        {
          id: "run-full-script",
          category: "Query",
          scope: "actions",
          label: "Run Full Script",
          action: () => {
            setSqlExecutionMode("full_script");
            runActiveSqlWithParams();
          },
        },
        {
          id: "toggle-notebook-mode",
          category: "Query",
          scope: "actions",
          label:
            sqlViewMode === "notebook"
              ? "Switch to Classic SQL Editor"
              : "Switch to Interactive Notebook Console",
          action: () => {
            setActiveParadigm("relational");
            setWorkspaceMode("query");
            setSqlViewMode(sqlViewMode === "notebook" ? "editor" : "notebook");
          },
        },
        {
          id: "open-local-history",
          category: "Query",
          scope: "actions",
          label: "Open Local History (Tab SQL Snapshots)",
          action: () => setLocalHistoryOpen(true),
        },
        {
          id: "toggle-tx-mode",
          category: "Transaction",
          scope: "actions",
          label:
            txMode === "manual"
              ? "Switch Transaction Mode to Auto"
              : "Switch Transaction Mode to Manual (BEGIN)",
          action: () => void setTxMode(txMode === "manual" ? "auto" : "manual"),
        },
        ...(txMode === "manual"
          ? [
              {
                id: "tx-commit",
                category: "Transaction",
                scope: "actions" as const,
                label: "Commit Manual Transaction (COMMIT)",
                action: () => void commitManualTx(),
              },
              {
                id: "tx-rollback",
                category: "Transaction",
                scope: "actions" as const,
                label: "Rollback Manual Transaction (ROLLBACK)",
                action: () => void rollbackManualTx(),
              },
            ]
          : []),
        {
          id: "format-sql",
          category: "Query",
          scope: "actions",
          label: "Format Active SQL",
          shortcut: "Mod+Shift+F",
          action: () => void formatActiveSql(),
        },
        {
          id: "explain-sql",
          category: "Query",
          scope: "actions",
          label: "Explain Active SQL Query Plan (Visual)",
          action: () => explainActiveSqlWithParams(false),
        },
        {
          id: "explain-analyze-sql",
          category: "Query",
          scope: "actions",
          label: "Explain Analyze Active SQL (Actual Timings)",
          action: () => explainActiveSqlWithParams(true),
        },
      );
    }

    if (isExecuting) {
      base.push({
        id: "cancel-query",
        category: "Query",
        scope: "actions",
        label: "Cancel Active Running Query",
        action: () => void cancelActiveQuery(),
      });
    }

    base.push(
      {
        id: "open-mcp-server",
        category: "AI",
        scope: "actions",
        label: t("tools.mcpServer"),
        detail: "Built-in Read-Only MCP server (Antigravity / Gemini / Claude / ChatGPT)",
        action: () => setMcpServerOpen(true),
      },
      {
        id: "open-ai-assistant",
        category: "AI",
        scope: "actions",
        label: "Open AI Assistant",
        shortcut: "Mod+Shift+A",
        action: () => openAiDrawer("assistant"),
      },
      {
        id: "open-inline-ai",
        category: "AI",
        scope: "actions",
        label: t("tools.inlineAi"),
        detail: "Inline SQL edit bar with Before/After diff",
        shortcut: "Mod+I",
        action: () => handleOpenInlineAi(null),
      },
      {
        id: "open-ai-index-advisor",
        category: "AI",
        scope: "actions",
        label: t("tools.indexAdvisor"),
        detail: "Analyze SQL & EXPLAIN plan for index recommendations",
        action: () => handleOpenIndexAdvisor(""),
      },
      {
        id: "open-ai-migration-review",
        category: "AI",
        scope: "actions",
        label: t("ai.migrationReview"),
        detail: "Review DDL for locking & data-loss hazards",
        action: () => handleOpenMigrationReview(""),
      },
      {
        id: "open-query-builder",
        category: "Query",
        scope: "actions",
        label: t("tools.queryBuilder"),
        detail: "Visual SELECT / JOIN / Filter builder",
        action: () => setQueryBuilderOpen(true),
      },
      {
        id: "open-import-wizard",
        category: "Import",
        scope: "actions",
        label: t("tools.importWizard"),
        detail: "CSV / TSV / JSON / NDJSON 3-step import wizard",
        action: () => setImportWizardOpen(true),
      },
      {
        id: "open-mock-data",
        category: "Data",
        scope: "actions",
        label: t("tools.mockData"),
        detail: "Deterministic synthetic test rows",
        action: () => setMockDataOpen(true),
      },
      {
        id: "open-activity-monitor",
        category: "Diagnostics",
        scope: "actions",
        label: t("tools.activityMonitor"),
        detail: "Live database sessions & running queries",
        action: handleOpenActivityMonitor,
      },
      {
        id: "save-workspace-snapshot",
        category: "Workspace",
        scope: "actions",
        label: t("tools.saveWorkspace"),
        detail: "Save current tabs & SQL (zero secrets)",
        action: () => {
          const stamp = new Date().toISOString().slice(0, 16).replace("T", " ");
          handleSaveWorkspace(`Workspace ${stamp}`);
        },
      },
      ...savedWorkspaces.map((ws) => ({
        id: `restore-workspace-${ws.id}`,
        category: "Workspace",
        scope: "actions" as const,
        label: `${t("tools.restoreWorkspace")}: ${ws.name}`,
        detail: `${ws.tabs.length} tab(s)`,
        action: () => handleRestoreWorkspace(ws.id),
      })),
      {
        id: "configure-ai-keys",
        category: "AI",
        scope: "actions",
        label: "Configure AI Keys (BYOK)",
        action: () => openAiDrawer("settings"),
      },
      {
        id: "ai-explain-query",
        category: "AI",
        scope: "actions",
        label: "Ask AI to Explain Query",
        action: () => {
          const cur = store.getState();
          openAiDrawer("assistant");
          if (cur.sql.trim()) {
            void sendAiAssist({
              taskKind: "explain_query",
              prompt: t("ai.explainPrompt"),
              currentSql: cur.sql,
            });
          }
        },
      },
      {
        id: "ai-inspect-schema",
        category: "AI",
        scope: "actions",
        label: "Ask AI to Inspect DB Schema",
        action: () => {
          openAiDrawer("assistant");
          void sendAiAssist({
            taskKind: "inspect_schema",
            prompt: t("ai.inspectSchemaPrompt"),
          });
        },
      },
      {
        id: "open-connections",
        category: "Connection",
        scope: "actions",
        label: "Open Connections Manager",
        shortcut: "Mod+O",
        action: () => setConnectionsOpen(true),
      },
      {
        id: "open-cloud-explorer",
        category: "Cloud",
        scope: "actions",
        label: "Open Cloud Explorer (AWS / GCP / Azure)",
        action: () => setCloudExplorerOpen(true),
      },
      {
        id: "launch-demo",
        category: "Demo",
        scope: "actions",
        label: "Launch Interactive Demo Database (SQLite)",
        action: () => handleLaunchDemo(false),
      },
      {
        id: "reset-demo",
        category: "Demo",
        scope: "actions",
        label: "Reset Demo Database (SQLite)",
        action: () => handleLaunchDemo(true),
      },
      {
        id: "new-tab",
        category: "Tabs",
        scope: "actions",
        label: "Open New Workspace Tab",
        shortcut: "Mod+T",
        action: () => addTab(),
      },
      {
        id: "open-saved-queries",
        category: "Query",
        scope: "actions",
        label: "Open Saved Queries & Snippets",
        shortcut: "Mod+S",
        action: () => setSavedQueriesOpen(true),
      },
      {
        id: "open-history",
        category: "Query",
        scope: "actions",
        label: "Open Query History Drawer",
        action: () => setHistoryOpen(true),
      },
      {
        id: "toggle-console",
        category: "Diagnostics",
        scope: "actions",
        label: "Toggle Activity Console Drawer",
        shortcut: "Mod+`",
        action: () => setConsoleOpen((v) => !v),
      },
      {
        id: "open-shortcuts",
        category: "Help",
        scope: "actions",
        label: "Open Keyboard Shortcuts Cheat Sheet",
        shortcut: "?",
        action: () => setShortcutsOpen(true),
      },
      {
        id: "toggle-ro",
        category: "Safety",
        scope: "actions",
        label: effectiveRo ? "Disable Read-Only Mode" : "Enable True Read-Only Mode",
        action: () => setReadOnly(!effectiveRo),
      },
      {
        id: "toggle-airgap",
        category: "Safety",
        scope: "actions",
        label: appSettings.air_gapped
          ? "Disable Air-Gapped Mode"
          : "Enable Air-Gapped (Offline) Mode",
        action: () => {
          if (!securityPolicy?.managedByEnterprisePolicy) {
            void toggleAirGapped(!appSettings.air_gapped);
          }
        },
      },
      {
        id: "check-for-updates",
        category: "Updates",
        scope: "actions",
        label: "Check for Updates",
        action: () => {
          setSecurityModalOpen(true);
          void checkForUpdates();
        },
      },
      {
        id: "open-security-updates",
        category: "Security",
        scope: "actions",
        label: "Open Security Posture & Signed Updates",
        action: () => setSecurityModalOpen(true),
      },
      {
        id: "toggle-theme",
        category: "Appearance",
        scope: "actions",
        label:
          appSettings.theme === "light" ? "Switch to Dark Theme" : "Switch to Light Theme",
        action: () => void setTheme(appSettings.theme === "light" ? "dark" : "light"),
      },
      {
        id: "zoom-in",
        category: "Appearance",
        scope: "actions",
        label: `Zoom In (${Math.min(175, (appSettings.ui_zoom_percent ?? 100) + 10)}%)`,
        shortcut: "Mod++",
        action: () => void zoomIn(),
      },
      {
        id: "zoom-out",
        category: "Appearance",
        scope: "actions",
        label: `Zoom Out (${Math.max(75, (appSettings.ui_zoom_percent ?? 100) - 10)}%)`,
        shortcut: "Mod+-",
        action: () => void zoomOut(),
      },
      {
        id: "zoom-reset",
        category: "Appearance",
        scope: "actions",
        label: "Reset Text Size (100%)",
        shortcut: "Mod+0",
        action: () => void resetZoom(),
      },
      ...SUPPORTED_LOCALES.map((loc) => ({
        id: `set-locale-${loc.id}`,
        category: "Language",
        scope: "actions" as const,
        label: `Language: ${loc.nativeLabel}`,
        detail:
          loc.id === "en"
            ? "Switch UI language (en)"
            : loc.id === "ja"
              ? "Japanese · 言語切替 (ja)"
              : loc.id === "zh-CN"
                ? "Chinese · 语言切换 (zh-CN)"
                : "Spanish · Cambiar idioma (es)",
        action: () => void setLocale(loc.id),
      })),
      {
        id: "open-known-hosts",
        category: "Security",
        scope: "actions",
        label: "Manage SSH Known Hosts",
        action: () => setKnownHostsOpen(true),
      },
      {
        id: "open-diff",
        category: "Staging",
        scope: "actions",
        label: `Review Staged SQL Diff (${updatesCount})`,
        action: () => setDiffOpen(true),
      },
      {
        id: "open-schema-diff",
        category: "Schema",
        scope: "actions",
        label: "Compare Schemas (Schema Diff)",
        action: () => setSchemaDiffOpen(true),
      },
      {
        id: "open-database-search",
        category: "Search",
        scope: "actions",
        label: "Search Database (Objects & Data)",
        action: () => setDatabaseSearchOpen(true),
      },
      {
        id: "open-data-diff",
        category: "Data",
        scope: "actions",
        label: "Compare Result Sets (Data Diff)",
        action: () => setDataDiffOpen(true),
      },
      {
        id: "mode-relational",
        category: "Paradigm",
        scope: "actions",
        label: "Switch to Relational SQL Workspace",
        action: () => setActiveParadigm("relational"),
      },
      {
        id: "mode-document",
        category: "Paradigm",
        scope: "actions",
        label: "Switch to Document Workspace",
        action: () => setActiveParadigm("document"),
      },
      {
        id: "mode-kv",
        category: "Paradigm",
        scope: "actions",
        label: "Switch to Key-Value Workspace",
        action: () => setActiveParadigm("key_value"),
      },
      connection
        ? {
            id: "disconnect",
            category: "Connection",
            scope: "actions",
            label: "Disconnect Current Data Source",
            action: () => void disconnect(),
          }
        : {
            id: "connect",
            category: "Connection",
            scope: "actions",
            label: `Connect to ${getEngineMeta(engine).label}`,
            action: () => void connect(),
          },
    );

    if (connection) {
      base.push({
        id: "open-server-monitor",
        category: "Diagnostics",
        scope: "actions",
        label: "Open Server Monitor & Active Processes",
        action: () => setServerMonitorOpen(true),
      });

      if (isRelationalConnected) {
        base.push(
          {
            id: "open-create-table",
            category: "Schema",
            scope: "actions",
            label: "Create New Table (Visual DDL Designer)",
            action: () => setCreateTableOpen(true),
          },
          {
            id: "open-er-diagram",
            category: "Schema",
            scope: "actions",
            label: "Open ER Diagram (Interactive Schema Graph)",
            action: () => setErDiagramOpen(true),
          },
          {
            id: "switch-er-mode",
            category: "Schema",
            scope: "actions",
            label: "Switch to Inline ER Diagram View",
            action: () => {
              setActiveParadigm("relational");
              setWorkspaceMode("er");
            },
          },
          {
            id: "open-relational-import",
            category: "Import",
            scope: "actions",
            label: "Import CSV / JSON / NDJSON into Table",
            action: handleOpenActiveImport,
          },
          {
            id: "export-sql-dump",
            category: "Export",
            scope: "actions",
            label: "Export Table SQL Dump (.sql)",
            action: handleExportSqlDumpFromTools,
          },
          {
            id: "refresh-schema",
            category: "Schema",
            scope: "actions",
            label: "Refresh Relational Schema Cache",
            action: () => void refreshSchema(true),
          },
          {
            id: "export-csv-all",
            category: "Export",
            scope: "actions",
            label: "Export Full Result Set as CSV",
            action: () => void exportCurrentResult("csv", "all"),
          },
          {
            id: "export-xlsx-all",
            category: "Export",
            scope: "actions",
            label: "Export Result Set as Excel (.xlsx)",
            action: () => void exportCurrentResult("xlsx", "all"),
          },
          {
            id: "export-md-all",
            category: "Export",
            scope: "actions",
            label: "Export Result Set as Markdown (.md)",
            action: () => void exportCurrentResult("md", "all"),
          },
          {
            id: "export-csv-file",
            category: "Export",
            scope: "actions",
            label: "Stream Full Result Set to CSV File",
            action: () =>
              void exportCurrentResultToFile(
                "csv",
                `${useStagingStore.getState().tableName || "cairn-export"}.csv`,
              ),
          },
          {
            id: "export-json-all",
            category: "Export",
            scope: "actions",
            label: "Export Full Result Set as JSON",
            action: () => void exportCurrentResult("json", "all"),
          },
          {
            id: "export-sql-all",
            category: "Export",
            scope: "actions",
            label: "Export Full Result Set as SQL INSERT",
            action: () => void exportCurrentResult("sql", "all"),
          },
        );
      } else if (isDocumentConnected) {
        base.push(
          {
            id: "refresh-collections",
            category: "Document",
            scope: "actions",
            label: "Refresh Collections / Indexes",
            action: () => void refreshCollections(),
          },
          {
            id: "open-doc-import",
            category: "Import",
            scope: "actions",
            label: "Import JSON / NDJSON / CSV into Collection",
            action: () =>
              setImportModal({ open: true, mode: "document", namespace: "", table: "" }),
          },
        );
      } else {
        base.push({
          id: "scan-kv",
          category: "Key-Value",
          scope: "actions",
          label: "Run Key-Value SCAN from Cursor 0",
          action: () => void scanKvKeys(0),
        });
      }

      if (
        connection.engine !== "sqlite" &&
        connection.engine !== "cloud_spanner" &&
        databases.length > 1
      ) {
        for (const db of databases) {
          base.push({
            id: `switch-db-${db}`,
            category: "Database",
            scope: "connections",
            label: `Switch Database: ${db}`,
            action: () => void switchDatabase(db),
          });
        }
      }

      if (schema && schema.namespaces.length > 1) {
        for (const ns of schema.namespaces) {
          base.push({
            id: `switch-schema-${ns.name}`,
            category: "Schema",
            scope: "connections",
            label: `Switch Active Schema: ${ns.name}`,
            action: () => void switchSchema(ns.name),
          });
        }
      }
    }

    // Saved Connections
    for (const prof of profiles) {
      base.push({
        id: `prof-${prof.profile_id}`,
        category: "Profile",
        scope: "connections",
        label: prof.name,
        detail: `${getEngineMeta(prof.engine).shortLabel} · ${prof.environment}`,
        action: () => {
          if (!connection) {
            selectProfile(prof);
            setConnectionsOpen(true);
          } else {
            void connectInNewTab(prof);
          }
        },
        secondaryAction: () => void connectInNewTab(prof),
      });
    }

    // Saved Queries
    for (const q of savedQueries) {
      base.push({
        id: `sq-${q.id}`,
        category: "Saved Query",
        scope: "queries",
        label: q.title,
        detail: q.folder ? `${q.folder} · ${q.queryText.slice(0, 48)}` : q.queryText.slice(0, 56),
        action: () => handleLoadSnippetText(q.queryText, q.paradigm as ActiveParadigm),
        secondaryAction: () =>
          handleOpenSnippetInNewTab(q.queryText, q.title, q.paradigm as ActiveParadigm),
      });
    }

    // Tables & Columns from live schema
    if (schema) {
      for (const ns of schema.namespaces) {
        const qualify = ns.name !== "main" && ns.name !== "public" && ns.name !== "";
        for (const table of ns.tables) {
          const qualified = qualify ? `${ns.name}.${table.name}` : table.name;
          const quoted = quoteQualifiedTableName(qualified, activeEngine, spannerDialect);
          base.push({
            id: `tbl-${ns.name}-${table.name}`,
            category: "Table",
            scope: "tables",
            label: qualified,
            detail: `${table.columns.length} columns · SELECT * LIMIT 100`,
            action: () => {
              setActiveParadigm("relational");
              useStagingStore.getState().setTableName(qualified);
              if (connection) {
                void openTable(ns.name || null, table.name, "content");
              } else {
                setSql(
                  buildSelectLimitSql({
                    engine: activeEngine,
                    tableName: qualified,
                    spannerDialect,
                    limit: 100,
                  }),
                );
              }
            },
            secondaryAction: () => insertIdentifierIntoSql(quoted),
          });

          for (const col of table.columns) {
            const qCol = quoteSqlIdentifier(col.name, activeEngine, spannerDialect);
            base.push({
              id: `col-${ns.name}-${table.name}-${col.name}`,
              category: "Column",
              scope: "columns",
              label: `${qualified}.${col.name}`,
              detail: `${col.data_type}${col.is_primary_key ? " · PK" : ""}${col.nullable ? "" : " · NOT NULL"}`,
              action: () => {
                setActiveParadigm("relational");
                setWorkspaceMode("query");
                setSql(
                  buildSelectLimitSql({
                    engine: activeEngine,
                    tableName: qualified,
                    spannerDialect,
                    selectExpr: qCol,
                    limit: 100,
                  }),
                );
              },
              secondaryAction: () => insertIdentifierIntoSql(qCol),
            });
          }
        }
      }
    }
    return base;
  }, [
    activeEngine,
    addTab,
    appSettings.air_gapped,
    appSettings.theme,
    cancelActiveQuery,
    checkForUpdates,
    commitManualTx,
    connect,
    connectInNewTab,
    connection,
    databases,
    disconnect,
    effectiveRo,
    engine,
    executeSqlText,
    explainActiveSqlWithParams,
    exportCurrentResult,
    exportCurrentResultToFile,
    formatActiveSql,
    handleExportSqlDumpFromTools,
    handleLaunchDemo,
    handleLoadSnippetText,
    handleOpenActiveImport,
    handleOpenActivityMonitor,
    handleOpenIndexAdvisor,
    handleOpenInlineAi,
    handleOpenMigrationReview,
    handleOpenSnippetInNewTab,
    handleRestoreWorkspace,
    handleSaveWorkspace,
    inManualTx,
    insertIdentifierIntoSql,
    isDocumentConnected,
    isExecuting,
    isRelationalConnected,
    openAiDrawer,
    openTable,
    profiles,
    refreshCollections,
    refreshSchema,
    rollbackManualTx,
    runActiveSqlWithParams,
    runStatementAtCursor,
    savedQueries,
    savedWorkspaces,
    scanKvKeys,
    schema,
    securityPolicy?.managedByEnterprisePolicy,
    selectProfile,
    sendAiAssist,
    setActiveParadigm,
    setReadOnly,
    setLocale,
    setSql,
    setSqlExecutionMode,
    setSqlViewMode,
    setTheme,
    setTxMode,
    setWorkspaceMode,
    resetZoom,
    zoomIn,
    zoomOut,
    appSettings.ui_zoom_percent,
    spannerDialect,
    sqlViewMode,
    store,
    switchDatabase,
    switchSchema,
    t,
    toggleAirGapped,
    txMode,
    updatesCount,
  ]);

  const toggleAiDrawer = useCallback(() => {
    if (store.getState().aiDrawerOpen) {
      closeAiDrawer();
    } else {
      openAiDrawer("assistant");
    }
  }, [closeAiDrawer, openAiDrawer, store]);

  const openDiffModal = useCallback(() => setDiffOpen(true), []);
  const openCloudExplorerModal = useCallback(() => {
    setConnectionsOpen(false);
    setCloudExplorerOpen(true);
  }, []);
  const handleConnectCloudResource = useCallback(
    (resource: CloudDiscoveredResource) => {
      store.getState().applyCloudPreset(resource.oneClickPreset, resource);
      setActiveParadigm(engineToParadigm(resource.oneClickPreset.engine));
      setDismissedWelcome(true);
      setCloudExplorerOpen(false);
      setConnectionsOpen(true);
    },
    [setActiveParadigm, store],
  );
  const openPaletteModal = useCallback(() => setPaletteOpen(true), []);
  const openHistoryDrawer = useCallback(() => setHistoryOpen(true), []);
  const openSavedQueriesDrawer = useCallback(() => setSavedQueriesOpen(true), []);
  const openKnownHostsModal = useCallback(() => setKnownHostsOpen(true), []);
  const openErDiagramModal = useCallback(() => setErDiagramOpen(true), []);
  const openSchemaDiffModal = useCallback(() => setSchemaDiffOpen(true), []);
  const openDatabaseSearchModal = useCallback(() => setDatabaseSearchOpen(true), []);
  const handleExportExcelFromTools = useCallback(
    () => void exportCurrentResult("xlsx", "all"),
    [exportCurrentResult],
  );
  const handleExportMarkdownFromTools = useCallback(
    () => void exportCurrentResult("md", "all"),
    [exportCurrentResult],
  );
  const openDataDiffModal = useCallback(() => setDataDiffOpen(true), []);
  const openLocalHistoryModal = useCallback(() => setLocalHistoryOpen(true), []);
  const openCreateTableModal = useCallback(() => setCreateTableOpen(true), []);
  const openQueryBuilderModal = useCallback(() => setQueryBuilderOpen(true), []);
  const openImportWizardModal = useCallback(() => setImportWizardOpen(true), []);
  const openMockDataModal = useCallback(() => setMockDataOpen(true), []);
  const openIndexAdvisorFromTools = useCallback(
    () => handleOpenIndexAdvisor(""),
    [handleOpenIndexAdvisor],
  );
  const openInlineAiFromTools = useCallback(
    () => handleOpenInlineAi(null),
    [handleOpenInlineAi],
  );
  const openMcpServerModal = useCallback(() => setMcpServerOpen(true), []);
  const openServerMonitorModal = useCallback(() => setServerMonitorOpen(true), []);
  const toggleConsoleDrawer = useCallback(() => setConsoleOpen((v) => !v), []);
  const openSecurityModal = useCallback(() => setSecurityModalOpen(true), []);
  const openShortcutsModal = useCallback(() => setShortcutsOpen(true), []);
  const openDocumentImportModal = useCallback(
    () => setImportModal({ open: true, mode: "document", namespace: "", table: "" }),
    [],
  );
  const launchDefaultDemo = useCallback(() => handleLaunchDemo(false), [handleLaunchDemo]);

  const showWelcome =
    paradigm === "relational" &&
    !connection &&
    !resultMeta &&
    !errorMessage &&
    !dismissedWelcome;

  // Defer editor/grid chunk warming until a real database connection is active so the idle
  // Welcome screen never parses or retains unused modal/editor chunks in WebView2 heap.
  useEffect(() => {
    if (paradigm === "relational" && !showWelcome && Boolean(connection)) {
      void import("./components/SqlEditor");
      void import("./components/VirtualResultGrid");
    }
  }, [paradigm, showWelcome, connection]);

  const getActiveSnippetDraft = (): string => {
    const snap = store.getState();
    if (snap.activeParadigm === "document") {
      return snap.docMode === "aggregate" ? snap.docPipelineJson : snap.docFilterJson;
    }
    return snap.sql;
  };

  return (
    <div className="flex h-screen flex-col bg-[var(--bg-canvas)] text-[var(--text-primary)]">
      {/* Row 1: Calm Workspace Tab Strip */}
      <WorkspaceTabBar
        store={store}
        onOpenDiff={openDiffModal}
        onOpenPalette={openPaletteModal}
        onToggleAi={toggleAiDrawer}
      />

      {/* Row 2: Calm 48px Connection & Tools Bar */}
      <ConnectionBar
        store={store}
        connectionsOpen={connectionsOpen}
        onConnectionsOpenChange={setConnectionsOpen}
        onOpenCloudExplorer={openCloudExplorerModal}
        onOpenPalette={openPaletteModal}
        onOpenHistory={openHistoryDrawer}
        onOpenSavedQueries={openSavedQueriesDrawer}
        onOpenKnownHosts={openKnownHostsModal}
        onOpenErDiagram={openErDiagramModal}
        onOpenSchemaDiff={openSchemaDiffModal}
        onOpenDatabaseSearch={openDatabaseSearchModal}
        onOpenDataDiff={openDataDiffModal}
        onOpenCreateTable={openCreateTableModal}
        onOpenQueryBuilder={openQueryBuilderModal}
        onOpenImportWizard={openImportWizardModal}
        onOpenMockData={openMockDataModal}
        onOpenActivityMonitor={handleOpenActivityMonitor}
        onOpenIndexAdvisor={openIndexAdvisorFromTools}
        onOpenInlineAi={openInlineAiFromTools}
        onOpenMcpServer={openMcpServerModal}
        onSaveWorkspace={handleSaveWorkspace}
        onRestoreWorkspace={handleRestoreWorkspace}
        onDeleteWorkspace={handleDeleteWorkspace}
        onOpenImport={handleOpenActiveImport}
        onExportSqlDump={handleExportSqlDumpFromTools}
        onExportExcel={handleExportExcelFromTools}
        onExportMarkdown={handleExportMarkdownFromTools}
        onOpenServerMonitor={openServerMonitorModal}
        onToggleConsole={toggleConsoleDrawer}
        onOpenSecurity={openSecurityModal}
        onOpenShortcuts={openShortcutsModal}
      />

      {/* Active Paradigm Workspace */}
      {paradigm === "document" ? (
        <DocumentWorkspace store={store} onOpenImport={openDocumentImportModal} />
      ) : paradigm === "key_value" ? (
        <KeyValueWorkspace store={store} />
      ) : showWelcome ? (
        <WelcomeWorkspace
          profiles={profiles}
          sqlitePathHints={sqlitePathHints}
          isConnecting={isConnecting}
          onLaunchDemo={handleLaunchDemo}
          onConnectSqlitePath={handleConnectSqlitePath}
          onSelectEngine={handleSelectWelcomeEngine}
          onSelectProfile={(prof, inNewTab) => {
            setDismissedWelcome(true);
            if (inNewTab) {
              void connectInNewTab(prof);
            } else {
              selectProfile(prof);
              setConnectionsOpen(true);
            }
          }}
          onDismiss={() => setDismissedWelcome(true)}
          onOpenPalette={openPaletteModal}
          onOpenCloudExplorer={openCloudExplorerModal}
        />
      ) : (
        <RelationalWorkspace
          store={store}
          onInspectDdl={handleInspectDdl}
          onOpenErDiagram={openErDiagramModal}
          onOpenCreateTable={openCreateTableModal}
          onOpenDataDiff={openDataDiffModal}
          onImportTable={handleImportTable}
          onOpenSavedQueries={openSavedQueriesDrawer}
          onOpenLocalHistory={openLocalHistoryModal}
          onPromptParams={handlePromptParams}
          onPromptNamedParams={handlePromptNamedParams}
          onCursorOffsetChange={handleCursorOffsetChange}
          onLaunchDemo={launchDefaultDemo}
          onErrorRecoveryAction={handleErrorRecoveryAction}
          inlineAiOpen={inlineAiOpen}
          inlineAiTabId={inlineAiTabId}
          inlineAiSelection={inlineAiSelection}
          onOpenInlineAi={handleOpenInlineAi}
          onCloseInlineAi={handleCloseInlineAi}
        />
      )}

      {/* Pending Staged Changes Bar */}
      {paradigm === "relational" ? (
        <PendingChangesBar
          readOnly={effectiveRo}
          isProduction={effectiveEnv === "production"}
          onPreviewSql={openDiffModal}
          onCommitDirect={handleDirectCommitStaging}
        />
      ) : null}

      {/* Collapsible Activity Console Drawer (lazy-mounted on demand) */}
      {consoleOpen ? (
        <Suspense fallback={null}>
          <LazyActivityConsoleDrawer
            open={consoleOpen}
            entries={activityConsole}
            onClose={() => setConsoleOpen(false)}
            onClear={clearActivityConsole}
            onLoadIntoEditor={(entrySql) => {
              setActiveParadigm("relational");
              setWorkspaceMode("query");
              setSql(entrySql);
            }}
          />
        </Suspense>
      ) : null}

      {/* Calm 28px Status Bar */}
      <StatusBar
        connected={Boolean(connection)}
        engine={activeEngine}
        environment={effectiveEnv}
        readOnly={effectiveRo}
        serverVersion={connection?.health.server_version}
        latencyMs={connection?.health.latency_ms}
        airGapped={Boolean(securityPolicy?.airGapped || appSettings.air_gapped)}
        managedByEnterprisePolicy={Boolean(securityPolicy?.managedByEnterprisePolicy)}
        rowCount={resultMeta?.total_rows ?? null}
        elapsedMs={resultMeta?.elapsed_ms ?? null}
        consoleCount={activityConsole.length}
        consoleOpen={consoleOpen}
        updateStatus={updateCheckStatus}
        updateInstallState={updateInstallState}
        updateProgress={updateProgress}
        skippedUpdateVersion={appSettings.skipped_update_version}
        onOpenUpdateBanner={openUpdateBanner}
        onRelaunchApp={() => void relaunchApp()}
        onPing={() => void pingActiveConnection()}
        onToggleConsole={toggleConsoleDrawer}
        onOpenShortcuts={openShortcutsModal}
        onOpenPalette={openPaletteModal}
        uiZoomPercent={appSettings.ui_zoom_percent ?? 100}
        onZoomIn={() => void zoomIn()}
        onZoomOut={() => void zoomOut()}
        onResetZoom={() => void resetZoom()}
      />

      {/* Non-intrusive Update Banner */}
      <UpdateBanner
        airGapped={Boolean(securityPolicy?.airGapped || appSettings.air_gapped)}
        updateStatus={updateCheckStatus}
        dismissed={updateBannerDismissed}
        skippedVersion={appSettings.skipped_update_version}
        installState={updateInstallState}
        progress={updateProgress}
        installError={updateInstallError}
        onInstall={() => void installAvailableUpdate()}
        onRelaunch={() => void relaunchApp()}
        onDismiss={dismissUpdateBanner}
        onSkipVersion={(ver) => void skipUpdateVersion(ver)}
      />

      {/* Lazy Modals & Drawers */}
      {paletteOpen ? (
        <Suspense fallback={null}>
          <LazyCommandPalette
            open={paletteOpen}
            onClose={() => setPaletteOpen(false)}
            commands={paletteCommands}
          />
        </Suspense>
      ) : null}

      {diffOpen ? (
        <Suspense fallback={null}>
          <LazyStagingDiffModal
            open={diffOpen}
            engine={activeEngine}
            spannerDialect={spannerDialect}
            schema={schema}
            pageColumns={pageData?.columns}
            inManualTx={inManualTx || txMode === "manual"}
            readOnly={effectiveRo}
            onClose={() => setDiffOpen(false)}
            onCommitSql={(txSql) => executeSqlText(txSql, { fromStaging: true })}
          />
        </Suspense>
      ) : null}

      {historyOpen ? (
        <Suspense fallback={null}>
          <LazyQueryHistoryDrawer
            open={historyOpen}
            entries={queryHistory}
            onClose={() => setHistoryOpen(false)}
            onRefresh={(search, allProfiles) => void loadQueryHistory(search, 100, allProfiles)}
            onClear={(allProfiles) => void clearQueryHistory(allProfiles)}
            onSelectSql={(histSql) => {
              setActiveParadigm("relational");
              setWorkspaceMode("query");
              setSql(histSql);
            }}
          />
        </Suspense>
      ) : null}

      {savedQueriesOpen ? (
        <Suspense fallback={null}>
          <LazySavedQueriesDrawer
            open={savedQueriesOpen}
            queries={savedQueries}
            folders={savedQueryFolders}
            currentSql={getActiveSnippetDraft()}
            activeEngine={activeEngine}
            activeParadigm={paradigm}
            onClose={() => setSavedQueriesOpen(false)}
            onRefresh={loadSavedQueries}
            onSaveSnippet={saveQuerySnippet}
            onDeleteSnippet={deleteQuerySnippet}
            onLoadIntoCurrentTab={handleLoadSnippetText}
            onOpenInNewTab={handleOpenSnippetInNewTab}
          />
        </Suspense>
      ) : null}

      {knownHostsOpen ? (
        <Suspense fallback={null}>
          <LazyKnownHostsModal
            open={knownHostsOpen}
            hosts={knownHosts}
            errorMessage={knownHostsError}
            onClose={() => setKnownHostsOpen(false)}
            onRefresh={loadKnownHosts}
            onTrustHost={(host, fingerprint, opts) => trustKnownHost(host, fingerprint, opts)}
            onRemoveHost={(hostPort) => void removeKnownHost(hostPort)}
          />
        </Suspense>
      ) : null}

      {erDiagramOpen ? (
        <Suspense fallback={null}>
          <LazyErDiagramModal
            open={erDiagramOpen}
            schema={schema}
            engine={activeEngine}
            spannerDialect={spannerDialect}
            onClose={() => setErDiagramOpen(false)}
            onOpenTable={(ns, tbl) => {
              setActiveParadigm("relational");
              void openTable(ns, tbl, "content");
            }}
            onPreviewTable={(qualifiedName, previewSql) => {
              setActiveParadigm("relational");
              useStagingStore.getState().setTableName(qualifiedName);
              setSql(previewSql);
              void executeQuery(false);
            }}
            onInspectDdl={handleInspectDdl}
          />
        </Suspense>
      ) : null}

      {schemaDiffOpen ? (
        <Suspense fallback={null}>
          <LazySchemaDiffModal
            open={schemaDiffOpen}
            tabs={store.getState().tabs}
            engine={activeEngine}
            spannerDialect={spannerDialect}
            onClose={() => setSchemaDiffOpen(false)}
            onDiffSchemas={diffSchemas}
            onOpenSqlInEditor={(migrationSql) => {
              setActiveParadigm("relational");
              setWorkspaceMode("query");
              setSql(migrationSql);
            }}
            onOpenSqlInNewTab={(migrationSql) => {
              setActiveParadigm("relational");
              addTab("relational", "Schema Migration");
              setWorkspaceMode("query");
              setSql(migrationSql);
            }}
            onReviewWithAi={(migrationSql) => {
              setSchemaDiffOpen(false);
              handleOpenMigrationReview(migrationSql);
            }}
          />
        </Suspense>
      ) : null}

      {databaseSearchOpen ? (
        <Suspense fallback={null}>
          <LazyDatabaseSearchModal
            open={databaseSearchOpen}
            connectionId={connection?.connectionId ?? null}
            engine={activeEngine}
            spannerDialect={spannerDialect}
            schema={schema}
            onClose={() => setDatabaseSearchOpen(false)}
            onSearchDatabase={searchDatabase}
            onJumpToObject={(match) => {
              setDismissedWelcome(true);
              setActiveParadigm("relational");
              void openTable(match.schema || null, match.table, "structure");
            }}
            onJumpToData={(payload) => {
              setDismissedWelcome(true);
              setActiveParadigm("relational");
              setWorkspaceMode("query");
              useStagingStore.getState().setTableName(payload.table);
              setSql(payload.sql);
              if (store.getState().connection) {
                void executeSqlText(payload.sql, { updateEditor: true });
              }
            }}
          />
        </Suspense>
      ) : null}

      {dataDiffOpen ? (
        <Suspense fallback={null}>
          <LazyResultCompareModal
            open={dataDiffOpen}
            currentPage={pageData}
            resultSnapshots={resultSnapshots}
            pinnedResults={pinnedResults}
            onClose={() => setDataDiffOpen(false)}
          />
        </Suspense>
      ) : null}

      {localHistoryOpen ? (
        <Suspense fallback={null}>
          <LazyLocalHistoryModal
            open={localHistoryOpen}
            tabId={activeTabId}
            tabTitle={store.getState().tabs.find((tab) => tab.id === activeTabId)?.title ?? "Query"}
            currentSql={store.getState().sql}
            onClose={() => setLocalHistoryOpen(false)}
            onRestore={(restoredSql) => {
              setActiveParadigm("relational");
              setWorkspaceMode("query");
              setSql(restoredSql);
            }}
            onRestoreNewTab={(restoredSql, title) => {
              addTab("relational", title);
              setWorkspaceMode("query");
              setSql(restoredSql);
            }}
          />
        </Suspense>
      ) : null}

      {createTableOpen ? (
        <Suspense fallback={null}>
          <LazyCreateTableModal
            open={createTableOpen}
            engine={activeEngine}
            spannerDialect={spannerDialect}
            readOnly={effectiveRo}
            onClose={() => setCreateTableOpen(false)}
            onExecuteDdl={handleCreateTableDdl}
          />
        </Suspense>
      ) : null}

      {ddlModal.open ? (
        <Suspense fallback={null}>
          <LazyTableDdlModal
            open={ddlModal.open}
            title={ddlModal.title}
            ddl={ddlModal.ddl}
            error={ddlModal.error}
            isLoading={ddlModal.isLoading}
            onClose={() => {
              ddlReqSeqRef.current += 1;
              setDdlModal((prev) => ({ ...prev, open: false, isLoading: false }));
            }}
          />
        </Suspense>
      ) : null}

      {explainPlan ? (
        <Suspense fallback={null}>
          <LazyExplainPlanModal
            open={Boolean(explainPlan)}
            plan={explainPlan}
            onClose={clearExplainPlan}
            onAnalyzeWithAi={(planSummary) => {
              const curSql = store.getState().sql;
              clearExplainPlan();
              openAiDrawer("assistant");
              void sendAiAssist({
                taskKind: "optimize_plan",
                prompt: t("ai.optimizePrompt"),
                currentSql: curSql,
                explainPlanSummary: planSummary,
              });
            }}
            onOpenIndexAdvisor={(planSummary) => {
              clearExplainPlan();
              handleOpenIndexAdvisor(planSummary);
            }}
          />
        </Suspense>
      ) : null}

      {namedParamPrompt.open ? (
        <Suspense fallback={null}>
          <LazySqlParamsModal
            isOpen={namedParamPrompt.open}
            params={namedParamPrompt.params}
            sql={namedParamPrompt.sql}
            dialect={engineToSqlDialect(
              (namedParamPrompt.originTabId
                ? store
                    .getState()
                    .tabs.find((tab) => tab.id === namedParamPrompt.originTabId)?.connection
                    ?.engine
                : undefined) ?? activeEngine,
              spannerDialect,
            )}
            initialValues={recentNamedParamsByTab[namedParamPrompt.originTabId || activeTabId]}
            labels={{
              title: t("params.title"),
              subtitle: t("params.subtitle", { count: namedParamPrompt.params.length }),
              cancel: t("conn.cancel"),
              execute: t("params.execute"),
              previewLabel: t("params.preview"),
              showPreview: t("params.showPreview"),
              hidePreview: t("params.hidePreview"),
              typeText: t("params.typeText"),
              typeNumber: t("params.typeNumber"),
              typeBoolean: t("params.typeBoolean"),
              typeNull: t("params.typeNull"),
            }}
            onClose={() => setNamedParamPrompt((prev) => ({ ...prev, open: false }))}
            onExecute={(boundValues) => {
              const targetTabId = namedParamPrompt.originTabId || activeTabId;
              setRecentNamedParamsByTab((prev) => ({ ...prev, [targetTabId]: boundValues }));
              const targetSql = namedParamPrompt.sql;
              const mode = namedParamPrompt.mode;
              const targetTab = store.getState().tabs.find((tab) => tab.id === targetTabId);
              const targetEngine =
                (targetTabId === store.getState().activeTabId
                  ? store.getState().connection?.engine
                  : targetTab?.connection?.engine) ?? activeEngine;
              const dialect = engineToSqlDialect(targetEngine, spannerDialect);
              const boundSql = bindNamedSqlParams(targetSql, boundValues, dialect);
              setNamedParamPrompt((prev) => ({ ...prev, open: false }));
              if (mode === "explain") {
                void explainActiveSql(false, false, undefined, {
                  tabIdOverride: targetTabId,
                  sqlOverride: boundSql,
                });
              } else if (mode === "explain_analyze") {
                void explainActiveSql(true, false, undefined, {
                  tabIdOverride: targetTabId,
                  sqlOverride: boundSql,
                });
              } else {
                void executeSqlText(boundSql, { tabIdOverride: targetTabId });
              }
            }}
          />
        </Suspense>
      ) : null}

      {paramPrompt.open ? (
        <Suspense fallback={null}>
          <LazyQueryParamsModal
            open={paramPrompt.open}
            sql={paramPrompt.sql}
            specs={paramPrompt.specs}
            engine={
              (paramPrompt.originTabId
                ? store
                    .getState()
                    .tabs.find((tab) => tab.id === paramPrompt.originTabId)?.connection?.engine
                : undefined) ?? activeEngine
            }
            spannerDialect={spannerDialect}
            initialValues={recentParamsByTab[paramPrompt.originTabId || activeTabId]}
            onClose={() => setParamPrompt((prev) => ({ ...prev, open: false }))}
            onExecute={(params) => {
              const targetTabId = paramPrompt.originTabId || activeTabId;
              setRecentParamsByTab((prev) => ({ ...prev, [targetTabId]: params }));
              const targetSql = paramPrompt.sql;
              const mode = paramPrompt.mode;
              setParamPrompt((prev) => ({ ...prev, open: false }));
              if (mode === "explain") {
                void explainActiveSql(false, false, params, {
                  tabIdOverride: targetTabId,
                  sqlOverride: targetSql,
                });
              } else if (mode === "explain_analyze") {
                void explainActiveSql(true, false, params, {
                  tabIdOverride: targetTabId,
                  sqlOverride: targetSql,
                });
              } else {
                void executeSqlText(targetSql, { params, tabIdOverride: targetTabId });
              }
            }}
          />
        </Suspense>
      ) : null}

      {importModal.open ? (
        <Suspense fallback={null}>
          <LazyDataImportModal
            open={importModal.open}
            mode={importModal.mode}
            schema={schema}
            initialNamespace={importModal.namespace}
            initialTable={importModal.table}
            initialDatabase={docDatabase}
            initialCollection={docCollection}
            readOnly={effectiveRo}
            environment={effectiveEnv}
            onClose={() => setImportModal((prev) => ({ ...prev, open: false }))}
            onPreviewContent={previewImportContent}
            onImportRelational={importDataToTable}
            onImportDocuments={importDocuments}
          />
        </Suspense>
      ) : null}

      {serverMonitorOpen ? (
        <Suspense fallback={null}>
          <LazyServerMonitorModal
            open={serverMonitorOpen}
            connected={Boolean(connection)}
            connectionId={connection?.connectionId ?? null}
            readOnly={effectiveRo}
            environment={effectiveEnv}
            processes={serverProcesses}
            metrics={serverMetrics}
            errorMessage={diagnosticsError}
            onClose={() => setServerMonitorOpen(false)}
            onRefresh={loadServerDiagnostics}
            onKillProcess={killServerProcess}
          />
        </Suspense>
      ) : null}

      {securityModalOpen ? (
        <Suspense fallback={null}>
          <LazySecurityUpdatesModal
            open={securityModalOpen}
            policy={securityPolicy}
            updateStatus={updateCheckStatus}
            appSettings={appSettings}
            errorMessage={securityCheckError}
            onClose={() => setSecurityModalOpen(false)}
            onCheckUpdates={() => checkForUpdates()}
            onSaveUpdatePreferences={saveUpdatePreferences}
          />
        </Suspense>
      ) : null}

      {shortcutsOpen ? (
        <Suspense fallback={null}>
          <LazyShortcutsModal open={shortcutsOpen} onClose={() => setShortcutsOpen(false)} />
        </Suspense>
      ) : null}

      {aiDrawerOpen ? (
        <Suspense fallback={null}>
          <LazyAiAssistantDrawer open={aiDrawerOpen} store={store} onClose={closeAiDrawer} />
        </Suspense>
      ) : null}

      {cloudExplorerOpen ? (
        <Suspense fallback={null}>
          <LazyCloudExplorerModal
            open={cloudExplorerOpen}
            store={store}
            onClose={() => setCloudExplorerOpen(false)}
            onConnectResource={handleConnectCloudResource}
          />
        </Suspense>
      ) : null}

      {queryBuilderOpen ? (
        <Suspense fallback={null}>
          <LazyVisualQueryBuilderModal
            open={queryBuilderOpen}
            schema={schema}
            dialect={activeSqlDialect}
            initialTable={activeTable?.name ?? ""}
            initialSchema={activeTable?.namespace ?? ""}
            labels={{
              title: t("tools.queryBuilder"),
              subtitle: t("queryBuilder.subtitle"),
              baseTable: t("queryBuilder.baseTable"),
              joins: t("queryBuilder.joins"),
              suggestedFkJoins: t("queryBuilder.suggestedFkJoins"),
              addJoin: t("queryBuilder.addJoin"),
              columns: t("queryBuilder.columns"),
              selectAll: t("queryBuilder.selectAll"),
              clearAll: t("queryBuilder.clearAll"),
              filters: t("queryBuilder.filters"),
              addFilter: t("queryBuilder.addFilter"),
              groupBy: t("queryBuilder.groupBy"),
              orderBy: t("queryBuilder.orderBy"),
              addSort: t("queryBuilder.addSort"),
              limit: t("queryBuilder.limit"),
              distinct: t("queryBuilder.distinct"),
              sqlPreview: t("queryBuilder.sqlPreview"),
              insertIntoEditor: t("queryBuilder.insertIntoEditor"),
              runQuery: t("queryBuilder.runQuery"),
              copySql: t("diff.copyMigration"),
              copied: t("common.copied"),
              close: t("common.close"),
              noSchema: t("queryBuilder.noSchema"),
            }}
            onClose={() => setQueryBuilderOpen(false)}
            onInsertSql={(builtSql) => {
              setDismissedWelcome(true);
              setActiveParadigm("relational");
              setWorkspaceMode("query");
              setSql(builtSql);
              setQueryBuilderOpen(false);
            }}
            onRunSql={(builtSql) => {
              setDismissedWelcome(true);
              setActiveParadigm("relational");
              setWorkspaceMode("query");
              setSql(builtSql);
              setQueryBuilderOpen(false);
              if (store.getState().connection) {
                void executeSqlText(builtSql, { updateEditor: true });
              }
            }}
          />
        </Suspense>
      ) : null}

      {importWizardOpen ? (
        <Suspense fallback={null}>
          <LazyImportWizardModal
            open={importWizardOpen}
            schema={schema}
            dialect={activeSqlDialect}
            environment={effectiveEnv}
            readOnly={effectiveRo}
            initialTable={activeTable?.name ?? ""}
            initialSchema={activeTable?.namespace ?? ""}
            labels={{
              title: t("tools.importWizard"),
              subtitle: t("importWizard.subtitle"),
              stepSource: t("importWizard.stepSource"),
              stepMapping: t("importWizard.stepMapping"),
              stepReview: t("importWizard.stepReview"),
              chooseFile: t("importWizard.chooseFile"),
              pasteContent: t("importWizard.pasteContent"),
              format: t("importWizard.format"),
              targetTable: t("mockData.targetTable"),
              targetSchema: t("importWizard.targetSchema"),
              writeMode: t("importWizard.writeMode"),
              conflictColumns: t("importWizard.conflictColumns"),
              batchSize: t("mockData.batchSize"),
              previewRows: t("importWizard.previewRows"),
              sqlPreview: t("queryBuilder.sqlPreview"),
              copySql: t("diff.copyMigration"),
              copied: t("common.copied"),
              openInEditor: t("diff.openInEditor"),
              runInTransaction: t("mockData.runInTransaction"),
              productionGuardTitle: t("importWizard.productionGuardTitle"),
              productionGuardDetail: t("importWizard.productionGuardDetail"),
              readOnlyNotice: t("importWizard.readOnlyNotice"),
              back: t("importWizard.back"),
              next: t("importWizard.next"),
              close: t("common.close"),
            }}
            onClose={() => setImportWizardOpen(false)}
            onOpenInEditor={(importSql) => {
              setDismissedWelcome(true);
              setActiveParadigm("relational");
              setWorkspaceMode("query");
              setSql(importSql);
              setImportWizardOpen(false);
            }}
            onExecuteSql={async (importSql) => {
              const res = await executeSqlText(importSql, { updateEditor: true });
              if (res.ok) {
                setImportWizardOpen(false);
              }
            }}
          />
        </Suspense>
      ) : null}

      {mockDataOpen ? (
        <Suspense fallback={null}>
          <LazyMockDataModal
            open={mockDataOpen}
            schema={schema}
            dialect={activeSqlDialect}
            environment={effectiveEnv}
            readOnly={effectiveRo}
            initialTable={activeTable?.name ?? ""}
            initialSchema={activeTable?.namespace ?? ""}
            labels={{
              title: t("tools.mockData"),
              subtitle: t("mockData.subtitle"),
              targetTable: t("mockData.targetTable"),
              rowCount: t("mockData.rowCount"),
              seed: t("mockData.seed"),
              batchSize: t("mockData.batchSize"),
              columnGenerators: t("mockData.columnGenerators"),
              sqlPreview: t("queryBuilder.sqlPreview"),
              copySql: t("diff.copyMigration"),
              copied: t("common.copied"),
              openInEditor: t("diff.openInEditor"),
              runInTransaction: t("mockData.runInTransaction"),
              running: t("editor.running"),
              productionGuardTitle: t("mockData.productionGuardTitle"),
              productionGuardDetail: t("mockData.productionGuardDetail"),
              readOnlyNotice: t("mockData.readOnlyNotice"),
              noSchema: t("mockData.noSchema"),
              close: t("common.close"),
            }}
            onClose={() => setMockDataOpen(false)}
            onOpenInEditor={(mockSql) => {
              setDismissedWelcome(true);
              setActiveParadigm("relational");
              setWorkspaceMode("query");
              setSql(mockSql);
              setMockDataOpen(false);
            }}
            onExecuteSql={async (mockSql) => {
              const res = await executeSqlText(mockSql, { updateEditor: true });
              if (res.ok) {
                setMockDataOpen(false);
              }
            }}
          />
        </Suspense>
      ) : null}

      {activityMonitorOpen ? (
        <Suspense fallback={null}>
          <LazyActivityMonitorModal
            open={activityMonitorOpen}
            sessions={activeSessions}
            warnings={activeSessionsWarnings}
            loading={isLoadingActiveSessions}
            readOnly={effectiveRo}
            environment={effectiveEnv}
            errorMessage={activeSessionsError}
            labels={{
              title: t("tools.activityMonitor"),
              subtitle: t("activityMonitor.subtitle", { count: activeSessions.length }),
              refresh: t("schema.refresh"),
              searchPlaceholder: t("activityMonitor.searchPlaceholder"),
              cairnOnly: t("activityMonitor.cairnOnly"),
              emptyState: t("activityMonitor.emptyState"),
              cancel: t("activityMonitor.cancel"),
              confirmCancel: t("activityMonitor.confirmCancel"),
              keep: t("activityMonitor.keep"),
              readOnlyNotice: t("activityMonitor.readOnlyNotice"),
              close: t("common.close"),
            }}
            onClose={() => setActivityMonitorOpen(false)}
            onRefresh={async () => {
              await refreshActiveSessions();
            }}
            onCancelSession={async (session) => {
              await killServerProcess(session.pid, false);
              await refreshActiveSessions();
            }}
          />
        </Suspense>
      ) : null}

      {aiAdvisor.open ? (
        <Suspense fallback={null}>
          <LazyAiAdvisorPanel
            open={aiAdvisor.open}
            mode={aiAdvisor.mode}
            onModeChange={(nextMode) =>
              setAiAdvisor((prev) => ({ ...prev, mode: nextMode }))
            }
            onClose={() => setAiAdvisor((prev) => ({ ...prev, open: false }))}
            aiConfigured={aiConfigured}
            airGapped={effectiveAirGapped}
            engine={activeEngine}
            schema={schema}
            tableName={activeTable?.name}
            currentSql={store.getState().sql}
            initialExplainPlan={aiAdvisor.initialExplainPlan}
            initialMigrationDdl={aiAdvisor.initialMigrationDdl}
            onOpenAiSettings={() => {
              setAiAdvisor((prev) => ({ ...prev, open: false }));
              openAiDrawer("settings");
            }}
            onAnalyze={(req) =>
              runAiAdvisor(req.mode, {
                prompt: req.prompt,
                currentSql: req.currentSql,
                explainPlanSummary: req.explainPlanSummary,
                migrationDdl: req.migrationDdl,
                tableName: req.tableName,
                includeSchemaContext: req.includeSchemaContext,
              })
            }
            onOpenInEditor={(recommendedSql, title) => {
              setDismissedWelcome(true);
              setActiveParadigm("relational");
              if (title) {
                addTab("relational", title);
              }
              setWorkspaceMode("query");
              setSql(recommendedSql);
              setAiAdvisor((prev) => ({ ...prev, open: false }));
            }}
          />
        </Suspense>
      ) : null}

      {mcpServerOpen ? (
        <Suspense fallback={null}>
          <LazyMcpServerModal
            open={mcpServerOpen}
            profiles={profiles}
            onClose={() => setMcpServerOpen(false)}
          />
        </Suspense>
      ) : null}

      <ToastContainer />
    </div>
  );
}
