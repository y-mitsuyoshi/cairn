import { Suspense, lazy, memo, useCallback, useEffect, useMemo, useRef, useState } from "react";

import { ConnectionBar } from "./components/ConnectionBar";
import { SchemaExplorer } from "./components/SchemaExplorer";
import { SqlEditor, type SqlEditorHandle } from "./components/SqlEditor";
import { ToastContainer } from "./components/ToastContainer";
import { VirtualResultGrid } from "./components/VirtualResultGrid";
import { WelcomeWorkspace } from "./components/WelcomeWorkspace";
import type { PaletteCommand } from "./components/palette/CommandPalette";
import type { EngineId, ParamBindValue, QueryParamSpec } from "./ipc/tauriClient";
import { type ActiveParadigm, useSessionStore } from "./store/sessionStore";
import { useStagingStore } from "./store/stagingStore";
import { quoteQualifiedTableName } from "./utils/exportData";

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

export interface AppProps {
  store?: typeof useSessionStore | undefined;
}

const WorkspaceHeaderBar = memo(function WorkspaceHeaderBar({
  store,
  onOpenDiff,
  onOpenPalette,
  onOpenHistory,
  onOpenSavedQueries,
}: {
  store: typeof useSessionStore;
  onOpenDiff: () => void;
  onOpenPalette: () => void;
  onOpenHistory: () => void;
  onOpenSavedQueries: () => void;
}) {
  const paradigm = store((s) => s.activeParadigm);
  const tabs = store((s) => s.tabs);
  const activeTabId = store((s) => s.activeTabId);
  const connection = store((s) => s.connection);
  const environment = store((s) => s.environment);
  const setActiveParadigm = store((s) => s.setActiveParadigm);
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

  const isProd = (connection?.environment ?? environment) === "production";

  const commitRename = () => {
    if (renamingTabId) {
      if (renameDraft.trim()) {
        renameTab(renamingTabId, renameDraft.trim());
      }
      setRenamingTabId(null);
    }
  };

  return (
    <div className="border-b border-slate-200 bg-slate-100/80 text-xs dark:border-slate-800 dark:bg-slate-900/70">
      {/* Multi-Tab Workspace Strip */}
      <div
        className={`flex items-center gap-1 overflow-x-auto border-b px-2 py-1 ${
          isProd
            ? "border-red-500/50 bg-red-100/50 dark:bg-red-950/20"
            : "border-slate-200 dark:border-slate-800/80"
        }`}
      >
        <div role="tablist" aria-label="Workspace tabs" className="flex items-center gap-1">
          {tabs.map((tab) => {
            const isActive = tab.id === activeTabId;
            const tabIsProd = tab.connection?.environment === "production";
            const tabConnected = Boolean(tab.connection);
            return (
              <div
                key={tab.id}
                role="tab"
                aria-selected={isActive}
                title={
                  tab.connection
                    ? `${tab.title} — ${tab.connection.engine} (${tab.connection.environment})`
                    : `${tab.title} (double-click to rename)`
                }
                className={`group flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] ${
                  isActive
                    ? isProd
                      ? "border-red-500/70 bg-white font-semibold text-red-800 dark:bg-slate-950 dark:text-red-200"
                      : "border-emerald-500/60 bg-white font-semibold text-emerald-800 dark:bg-slate-950 dark:text-emerald-200"
                    : "border-transparent text-slate-600 hover:bg-slate-200/70 dark:text-slate-400 dark:hover:bg-slate-800"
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
                    className="w-28 rounded border border-emerald-500 bg-white px-1 py-0 text-[11px] text-slate-900 focus:outline-none dark:bg-slate-950 dark:text-slate-100"
                  />
                ) : (
                  <button
                    type="button"
                    onClick={() => switchTab(tab.id)}
                    onDoubleClick={() => {
                      setRenamingTabId(tab.id);
                      setRenameDraft(tab.title);
                    }}
                    className="flex max-w-36 items-center gap-1 truncate text-left"
                  >
                    {tabConnected ? (
                      <span
                        className={`inline-block h-1.5 w-1.5 shrink-0 rounded-full ${
                          tabIsProd ? "bg-red-500" : "bg-emerald-500"
                        }`}
                      />
                    ) : isProd && isActive ? (
                      <span className="text-red-500">●</span>
                    ) : null}
                    <span className="truncate">{tab.title}</span>
                  </button>
                )}
                <button
                  type="button"
                  aria-label={`Duplicate tab ${tab.title}`}
                  title="Duplicate tab"
                  onClick={() => duplicateTab(tab.id)}
                  className="hidden rounded px-0.5 text-[10px] opacity-60 hover:opacity-100 group-hover:inline"
                >
                  ⧉
                </button>
                {tabs.length > 1 ? (
                  <button
                    type="button"
                    aria-label={`Close tab ${tab.title}`}
                    title="Close tab (Cmd/Ctrl+W)"
                    onClick={() => void closeTab(tab.id)}
                    className="rounded px-0.5 text-[10px] opacity-60 hover:bg-red-500/20 hover:text-red-500 hover:opacity-100"
                  >
                    ✕
                  </button>
                ) : null}
              </div>
            );
          })}
        </div>
        <button
          type="button"
          aria-label="New workspace tab"
          title="New tab (Cmd/Ctrl+T)"
          onClick={() => addTab()}
          className="rounded border border-slate-300 bg-white px-2 py-0.5 text-[11px] font-medium text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
        >
          + Tab
        </button>

        <div className="ml-auto flex items-center gap-1.5">
          {updatesCount > 0 ? (
            <button
              type="button"
              onClick={onOpenDiff}
              className="rounded border border-amber-500/60 bg-amber-100 px-2.5 py-0.5 font-semibold text-amber-900 hover:bg-amber-200 dark:bg-amber-950/60 dark:text-amber-200 dark:hover:bg-amber-900/60"
            >
              SQL Diff ({updatesCount})
            </button>
          ) : null}
          <button
            type="button"
            onClick={onOpenSavedQueries}
            title="Saved Queries & Snippets (Cmd/Ctrl+S)"
            className="rounded border border-slate-300 bg-white px-2 py-0.5 text-[11px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            Saved
          </button>
          <button
            type="button"
            onClick={onOpenHistory}
            className="rounded border border-slate-300 bg-white px-2 py-0.5 text-[11px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            History
          </button>
          <button
            type="button"
            onClick={onOpenPalette}
            className="rounded border border-slate-300 bg-white px-2 py-0.5 font-mono text-[11px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            Cmd/Ctrl + K
          </button>
        </div>
      </div>

      {/* Paradigm Switcher */}
      <div className="flex items-center gap-1 px-3 py-1">
        {(
          [
            ["relational", "Relational SQL"],
            ["document", "Document (MongoDB)"],
            ["key_value", "Key-Value (Redis/Valkey)"],
          ] as const
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            onMouseEnter={() => {
              if (id === "document") void import("./components/document/DocumentViewer");
              if (id === "key_value") void import("./components/kv/KeyValueBrowser");
            }}
            onClick={() => setActiveParadigm(id)}
            className={`rounded px-2.5 py-1 font-medium ${
              paradigm === id
                ? "bg-emerald-600/20 text-emerald-900 dark:bg-emerald-600/25 dark:text-emerald-200"
                : "text-slate-600 hover:bg-slate-200 dark:text-slate-400 dark:hover:bg-slate-800"
            }`}
          >
            {label}
          </button>
        ))}
      </div>
    </div>
  );
});

/** Isolated SQL Editor + Toolbar section so typing keystrokes never re-renders SchemaExplorer or Grid. */
const SqlEditorSection = memo(function SqlEditorSection({
  store,
  heightPx,
  onOpenSavedQueries,
  onPromptParams,
}: {
  store: typeof useSessionStore;
  heightPx: number;
  onOpenSavedQueries: () => void;
  onPromptParams: (
    sql: string,
    specs: QueryParamSpec[],
    mode: "execute" | "explain" | "explain_analyze",
  ) => void;
}) {
  const editorRef = useRef<SqlEditorHandle | null>(null);
  const activeTabId = store((s) => s.activeTabId);
  const connection = store((s) => s.connection);
  const engine = store((s) => s.engine);
  const spannerDialect = store((s) => s.spannerDialect);
  const schema = store((s) => s.schema);
  const sql = store((s) => s.sql);
  const theme = store((s) => s.appSettings.theme);
  const environment = store((s) => s.environment);
  const isExecuting = store((s) => s.isExecuting);

  const setSql = store((s) => s.setSql);
  const extractSqlParams = store((s) => s.extractSqlParams);
  const executeQuery = store((s) => s.executeQuery);
  const executeSqlText = store((s) => s.executeSqlText);
  const formatActiveSql = store((s) => s.formatActiveSql);
  const explainActiveSql = store((s) => s.explainActiveSql);
  const cancelActiveQuery = store((s) => s.cancelActiveQuery);

  const isProd = (connection?.environment ?? environment) === "production";

  const handleRun = useCallback(
    (selectedSql?: string) => {
      const cur = store.getState();
      if (!cur.connection || cur.isExecuting) {
        return;
      }
      const sel = selectedSql ?? editorRef.current?.getSelectedSql() ?? "";
      const isSelection = sel.trim().length > 0;
      const sqlToRun = isSelection ? sel : cur.sql;
      if (!sqlToRun.trim()) {
        return;
      }

      void extractSqlParams(sqlToRun).then((specs) => {
        if (specs.length > 0) {
          onPromptParams(sqlToRun, specs, "execute");
        } else if (isSelection) {
          void executeSqlText(sel);
        } else {
          void executeQuery(false);
        }
      });
    },
    [executeQuery, executeSqlText, extractSqlParams, onPromptParams, store],
  );

  const handleExplain = useCallback(
    (analyze: boolean) => {
      const cur = store.getState();
      if (!cur.connection || cur.isExecuting || !cur.sql.trim()) {
        return;
      }
      void extractSqlParams(cur.sql).then((specs) => {
        if (specs.length > 0) {
          onPromptParams(cur.sql, specs, analyze ? "explain_analyze" : "explain");
        } else {
          void explainActiveSql(analyze);
        }
      });
    },
    [explainActiveSql, extractSqlParams, onPromptParams, store],
  );

  return (
    <>
      <div className="flex flex-wrap items-center gap-1.5 border-b border-slate-200 bg-slate-100/60 px-3 py-1.5 dark:border-slate-800 dark:bg-slate-900/40">
        <button
          type="button"
          disabled={!connection || isExecuting}
          onClick={() => handleRun()}
          className="rounded bg-emerald-600 px-3 py-1 text-xs font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
        >
          {isExecuting ? "Running..." : "Run SQL (Cmd/Ctrl+Enter)"}
        </button>
        <button
          type="button"
          disabled={!sql.trim() || isExecuting}
          onClick={() => void formatActiveSql()}
          title="Format SQL according to active engine dialect"
          className="rounded border border-slate-300 bg-white px-2.5 py-1 text-xs text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
        >
          Format
        </button>
        <button
          type="button"
          disabled={!connection || !sql.trim() || isExecuting}
          onClick={() => handleExplain(false)}
          title="Run visual EXPLAIN query plan"
          className="rounded border border-slate-300 bg-white px-2.5 py-1 text-xs text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
        >
          EXPLAIN
        </button>
        <button
          type="button"
          disabled={!connection || !sql.trim() || isExecuting}
          onClick={() => handleExplain(true)}
          title="Run EXPLAIN ANALYZE with actual runtime timings"
          className="rounded border border-slate-300 bg-white px-2 py-1 text-xs text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
        >
          ANALYZE
        </button>
        <button
          type="button"
          onClick={() => editorRef.current?.openFind()}
          title="Find & Replace in SQL (Cmd/Ctrl+F)"
          className="rounded border border-slate-300 bg-white px-2 py-1 text-xs text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
        >
          Find
        </button>
        {isExecuting ? (
          <button
            type="button"
            onClick={() => void cancelActiveQuery()}
            className="rounded border border-red-500/60 bg-red-100 px-2.5 py-1 text-xs font-medium text-red-800 hover:bg-red-200 dark:bg-red-950/60 dark:text-red-200 dark:hover:bg-red-900/60"
          >
            Cancel
          </button>
        ) : null}
      </div>

      <SqlEditor
        editorRef={editorRef}
        tabId={activeTabId}
        value={sql}
        engine={connection?.engine ?? engine}
        spannerDialect={spannerDialect}
        schema={schema}
        theme={theme}
        isProduction={isProd}
        heightPx={heightPx}
        onChange={setSql}
        onExecute={handleRun}
        onSaveSnippet={onOpenSavedQueries}
      />
    </>
  );
});

const RelationalWorkspace = memo(function RelationalWorkspace({
  store,
  onInspectDdl,
  onOpenErDiagram,
  onImportTable,
  onOpenSavedQueries,
  onPromptParams,
  onLaunchDemo,
}: {
  store: typeof useSessionStore;
  onInspectDdl: (namespace: string, table: string) => void;
  onOpenErDiagram: () => void;
  onImportTable: (namespace: string, table: string) => void;
  onOpenSavedQueries: () => void;
  onPromptParams: (
    sql: string,
    specs: QueryParamSpec[],
    mode: "execute" | "explain" | "explain_analyze",
  ) => void;
  onLaunchDemo: () => void;
}) {
  const connection = store((s) => s.connection);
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

  const refreshSchema = store((s) => s.refreshSchema);
  const setSql = store((s) => s.setSql);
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

  const [editorHeightPx, setEditorHeightPx] = useState(176);
  const [sidebarWidthPx, setSidebarWidthPx] = useState(256);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const dragCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
      dragCleanupRef.current = null;
    };
  }, []);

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
      useStagingStore.getState().setTableName(qualifiedName);
      setSql(previewSql);
      void executeQuery(false);
    },
    [setSql, executeQuery],
  );

  const handleRefreshSchema = useCallback(
    (forceInvalidate: boolean) => {
      void refreshSchema(forceInvalidate);
    },
    [refreshSchema],
  );

  const handleRunVisualSql = useCallback(
    (visualSql: string) => {
      setSql(visualSql);
      void executeSqlText(visualSql, { updateEditor: true });
    },
    [setSql, executeSqlText],
  );

  return (
    <div className="flex min-h-0 flex-1">
      <SchemaExplorer
        connected={Boolean(connection)}
        engine={connection?.engine ?? engine}
        spannerDialect={spannerDialect}
        schema={schema}
        isRefreshing={isRefreshingSchema}
        widthPx={sidebarWidthPx}
        collapsed={sidebarCollapsed}
        onToggleCollapse={() => setSidebarCollapsed((prev) => !prev)}
        onRefresh={handleRefreshSchema}
        onPreviewTable={handlePreviewTable}
        onInspectDdl={onInspectDdl}
        onOpenErDiagram={onOpenErDiagram}
        onOpenImport={onImportTable}
        onLaunchDemo={onLaunchDemo}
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
          className="w-1 cursor-col-resize bg-slate-200/70 transition-colors hover:bg-emerald-500/60 dark:bg-slate-800/80"
        />
      ) : null}

      <main className="flex min-w-0 flex-1 flex-col">
        <SqlEditorSection
          store={store}
          heightPx={editorHeightPx}
          onOpenSavedQueries={onOpenSavedQueries}
          onPromptParams={onPromptParams}
        />

        {/* Draggable vertical split handle */}
        <div
          role="separator"
          aria-orientation="horizontal"
          aria-label="Resize SQL editor"
          onMouseDown={(e) => {
            e.preventDefault();
            handleStartSplitDrag(e.clientY);
          }}
          className="h-1.5 cursor-row-resize bg-slate-200/80 transition-colors hover:bg-emerald-500/60 dark:bg-slate-800/80"
        />

        {pendingConfirmation ? (
          <div className="flex items-center justify-between gap-3 border-b border-amber-500/50 bg-amber-50 px-4 py-2 text-xs text-amber-900 dark:bg-amber-950/40 dark:text-amber-200">
            <div className="min-w-0">
              <div className="font-medium">{pendingConfirmation.reason}</div>
              <div className="mt-0.5 truncate font-mono text-[11px] opacity-80">
                {pendingConfirmation.sql}
              </div>
            </div>
            <div className="flex shrink-0 items-center gap-2">
              <button
                type="button"
                onClick={dismissConfirmation}
                className="rounded border border-slate-400 px-2.5 py-1 text-slate-700 hover:bg-slate-200 dark:border-slate-600 dark:text-slate-200 dark:hover:bg-slate-800"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => void executeQuery(true)}
                className="rounded bg-amber-600 px-2.5 py-1 font-semibold text-white hover:bg-amber-500"
              >
                Confirm &amp; Execute
              </button>
            </div>
          </div>
        ) : null}

        {errorMessage ? (
          <div className="flex items-center justify-between gap-2 border-b border-red-500/40 bg-red-50 px-4 py-2 font-mono text-xs text-red-800 dark:bg-red-950/40 dark:text-red-200">
            <span className="break-all">{errorMessage}</span>
            <button
              type="button"
              aria-label="Dismiss error"
              onClick={clearError}
              className="shrink-0 rounded px-1.5 py-0.5 hover:bg-red-500/20"
            >
              ✕
            </button>
          </div>
        ) : null}

        {/* Multi-Statement Result Switcher */}
        {resultSets.length > 1 ? (
          <div
            role="tablist"
            aria-label="Statement results"
            className="flex items-center gap-1 overflow-x-auto border-b border-slate-200 bg-slate-100 px-3 py-1 text-[11px] dark:border-slate-800 dark:bg-slate-900/80"
          >
            {resultSets.map((rs, idx) => (
              <button
                key={rs.statementIndex}
                type="button"
                role="tab"
                aria-selected={idx === activeResultIndex}
                onClick={() => void selectResultSet(idx)}
                title={rs.sqlPreview}
                className={`rounded px-2 py-0.5 font-mono ${
                  idx === activeResultIndex
                    ? "bg-emerald-600 text-white"
                    : "text-slate-600 hover:bg-slate-200 dark:text-slate-400 dark:hover:bg-slate-800"
                }`}
              >
                Result {idx + 1}{" "}
                {rs.isResultSet ? `(${rs.totalRows})` : `(${rs.rowsAffected ?? 0} aff)`}
              </button>
            ))}
          </div>
        ) : null}

        <VirtualResultGrid
          meta={resultMeta}
          pageData={pageData}
          pageCache={pageCache}
          pageOffset={pageOffset}
          pageSize={pageSize}
          engine={connection?.engine ?? engine}
          spannerDialect={spannerDialect}
          schema={schema}
          readOnly={connection?.readOnly ?? readOnly}
          isLoading={isLoadingPage}
          onPageChange={(offset) => void loadPage(offset)}
          onFetchCachePage={(pIdx) => fetchPageIntoCache(pIdx)}
          onComputeColumnStats={(colIdx) => computeColumnStats(colIdx)}
          onRunVisualSql={handleRunVisualSql}
          onExportRequest={(fmt, scope, guard) =>
            void exportCurrentResult(fmt, scope, { csvFormulaGuard: guard })
          }
          onExportToFile={(fmt, fileName, guard) =>
            void exportCurrentResultToFile(fmt, fileName, { csvFormulaGuard: guard })
          }
        />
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

  return (
    <Suspense
      fallback={
        <div className="flex flex-1 items-center justify-center text-xs text-slate-500">
          Loading Document workspace...
        </div>
      }
    >
      <LazyDocumentViewer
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
        connected={Boolean(connection && connection.engine === "mongo_db")}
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

  return (
    <Suspense
      fallback={
        <div className="flex flex-1 items-center justify-center text-xs text-slate-500">
          Loading Key-Value workspace...
        </div>
      }
    >
      <LazyKeyValueBrowser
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
        connected={Boolean(
          connection && (connection.engine === "redis" || connection.engine === "valkey"),
        )}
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
  const docMode = store((s) => s.docMode);
  const docDatabase = store((s) => s.docDatabase);
  const docCollection = store((s) => s.docCollection);
  const docFilterJson = store((s) => s.docFilterJson);
  const docPipelineJson = store((s) => s.docPipelineJson);
  const sql = store((s) => s.sql);
  const resultMeta = store((s) => s.resultMeta);
  const errorMessage = store((s) => s.errorMessage);
  const activeTabId = store((s) => s.activeTabId);
  const profiles = store((s) => s.profiles);
  const sqlitePathHints = store((s) => s.sqlitePathHints);
  const readOnly = store((s) => s.readOnly);
  const isConnecting = store((s) => s.isConnecting);
  const isExecuting = store((s) => s.isExecuting);
  const appSettings = store((s) => s.appSettings);
  const securityPolicy = store((s) => s.securityPolicy);
  const updateCheckStatus = store((s) => s.updateCheckStatus);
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

  const loadAppSettings = store((s) => s.loadAppSettings);
  const loadProfiles = store((s) => s.loadProfiles);
  const loadSqlitePathHints = store((s) => s.loadSqlitePathHints);
  const restoreWorkspaceTabs = store((s) => s.restoreWorkspaceTabs);
  const flushWorkspaceTabs = store((s) => s.flushWorkspaceTabs);
  const setEngine = store((s) => s.setEngine);
  const setFilePath = store((s) => s.setFilePath);
  const setActiveParadigm = store((s) => s.setActiveParadigm);
  const setSql = store((s) => s.setSql);
  const setDocMode = store((s) => s.setDocMode);
  const setDocFilterJson = store((s) => s.setDocFilterJson);
  const setDocPipelineJson = store((s) => s.setDocPipelineJson);
  const setReadOnly = store((s) => s.setReadOnly);
  const connect = store((s) => s.connect);
  const launchDemoDatabase = store((s) => s.launchDemoDatabase);
  const disconnect = store((s) => s.disconnect);
  const switchDatabase = store((s) => s.switchDatabase);
  const extractSqlParams = store((s) => s.extractSqlParams);
  const executeQuery = store((s) => s.executeQuery);
  const executeSqlText = store((s) => s.executeSqlText);
  const cancelActiveQuery = store((s) => s.cancelActiveQuery);
  const formatActiveSql = store((s) => s.formatActiveSql);
  const explainActiveSql = store((s) => s.explainActiveSql);
  const clearExplainPlan = store((s) => s.clearExplainPlan);
  const refreshSchema = store((s) => s.refreshSchema);
  const refreshCollections = store((s) => s.refreshCollections);
  const scanKvKeys = store((s) => s.scanKvKeys);
  const exportCurrentResult = store((s) => s.exportCurrentResult);
  const exportCurrentResultToFile = store((s) => s.exportCurrentResultToFile);
  const previewImportContent = store((s) => s.previewImportContent);
  const importDataToTable = store((s) => s.importDataToTable);
  const importDocuments = store((s) => s.importDocuments);
  const selectProfile = store((s) => s.selectProfile);
  const toggleAirGapped = store((s) => s.toggleAirGapped);
  const setTheme = store((s) => s.setTheme);
  const checkForUpdates = store((s) => s.checkForUpdates);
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

  const updatesCount = useStagingStore(
    (s) => Object.keys(s.updates).length + s.inserts.length + Object.keys(s.deletes).length,
  );

  const [dismissedWelcome, setDismissedWelcome] = useState(false);
  const [configOpenTrigger, setConfigOpenTrigger] = useState(0);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [diffOpen, setDiffOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [savedQueriesOpen, setSavedQueriesOpen] = useState(false);
  const [knownHostsOpen, setKnownHostsOpen] = useState(false);
  const [erDiagramOpen, setErDiagramOpen] = useState(false);
  const [serverMonitorOpen, setServerMonitorOpen] = useState(false);
  const [securityModalOpen, setSecurityModalOpen] = useState(false);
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
  }>({ open: false, sql: "", specs: [], mode: "execute" });
  const [recentParamsByTab, setRecentParamsByTab] = useState<
    Record<string, Record<string, ParamBindValue>>
  >({});
  const [ddlModal, setDdlModal] = useState<{
    open: boolean;
    title: string;
    ddl: string | null;
    isLoading: boolean;
  }>({ open: false, title: "", ddl: null, isLoading: false });

  useEffect(() => {
    if (store === useSessionStore) {
      restoreWorkspaceTabs();
      window.addEventListener("beforeunload", flushWorkspaceTabs);
    }
    void loadAppSettings();
    void loadProfiles();
    void loadSqlitePathHints();
    return () => {
      if (store === useSessionStore) {
        window.removeEventListener("beforeunload", flushWorkspaceTabs);
      }
    };
  }, [store, restoreWorkspaceTabs, flushWorkspaceTabs, loadAppSettings, loadProfiles, loadSqlitePathHints]);

  // Preload paradigm chunks proactively when user picks MongoDB / Redis / Valkey for instant switch.
  useEffect(() => {
    if (engine === "mongo_db") {
      void import("./components/document/DocumentViewer");
    } else if (engine === "redis" || engine === "valkey") {
      void import("./components/kv/KeyValueBrowser");
    }
  }, [engine]);

  const anyModalOpen =
    paletteOpen ||
    diffOpen ||
    historyOpen ||
    savedQueriesOpen ||
    knownHostsOpen ||
    erDiagramOpen ||
    serverMonitorOpen ||
    securityModalOpen ||
    importModal.open ||
    paramPrompt.open ||
    ddlModal.open ||
    Boolean(explainPlan);

  // Global keyboard shortcuts: block tab shortcuts when any modal/drawer is open!
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey)) {
        return;
      }
      const key = e.key.toLowerCase();
      if (key === "k") {
        e.preventDefault();
        setPaletteOpen((prev) => !prev);
        return;
      }
      if (anyModalOpen) {
        return;
      }
      if (key === "s" && !e.shiftKey) {
        // P1 fix: intercept Ctrl/Cmd+S globally to open Saved Queries instead of WebView2 Save Webpage dialog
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
        const target = store.getState().tabs[idx];
        if (target) {
          e.preventDefault();
          switchTab(target.id);
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [addTab, anyModalOpen, closeTab, store, switchTab]);

  const handleInspectDdl = useCallback(
    (namespace: string, table: string) => {
      const title = namespace ? `${namespace}.${table}` : table;
      setDdlModal({ open: true, title, ddl: null, isLoading: true });
      void getTableDdl(namespace, table).then((ddl) => {
        setDdlModal({ open: true, title, ddl, isLoading: false });
      });
    },
    [getTableDdl],
  );

  const handleImportTable = useCallback((namespace: string, table: string) => {
    setImportModal({ open: true, mode: "relational", namespace, table });
  }, []);

  const handlePromptParams = useCallback(
    (
      targetSql: string,
      specs: QueryParamSpec[],
      mode: "execute" | "explain" | "explain_analyze",
    ) => {
      setParamPrompt({ open: true, sql: targetSql, specs, mode });
    },
    [],
  );

  const runActiveSqlWithParams = useCallback(() => {
    const cur = store.getState();
    if (!cur.connection || cur.isExecuting || !cur.sql.trim()) {
      return;
    }
    void extractSqlParams(cur.sql).then((specs) => {
      if (specs.length > 0) {
        handlePromptParams(cur.sql, specs, "execute");
      } else {
        void executeQuery(false);
      }
    });
  }, [executeQuery, extractSqlParams, handlePromptParams, store]);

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
        setSql(snippetText);
      }
    },
    [setActiveParadigm, setDocFilterJson, setDocMode, setDocPipelineJson, setSql],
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
      if (eng === "mongo_db") {
        setActiveParadigm("document");
      } else if (eng === "redis" || eng === "valkey") {
        setActiveParadigm("key_value");
      } else {
        setActiveParadigm("relational");
      }
      if (eng !== "sqlite") {
        setConfigOpenTrigger((n) => n + 1);
      }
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

  const handleLaunchDemo = useCallback(() => {
    setDismissedWelcome(true);
    void launchDemoDatabase();
  }, [launchDemoDatabase]);

  const isRelationalConnected = Boolean(
    connection &&
      connection.engine !== "mongo_db" &&
      connection.engine !== "redis" &&
      connection.engine !== "valkey",
  );
  const effectiveRo = connection?.readOnly ?? readOnly;
  const effectiveEnv = connection?.environment ?? environment;
  const activeEngine = connection?.engine ?? engine;

  const paletteCommands = useMemo<PaletteCommand[]>(() => {
    const base: PaletteCommand[] = [];

    if (isRelationalConnected || !connection) {
      base.push(
        {
          id: "run-sql",
          category: "Query",
          label: "Execute Active SQL Statement",
          shortcut: "Cmd/Ctrl+Enter",
          action: runActiveSqlWithParams,
        },
        {
          id: "format-sql",
          category: "Query",
          label: "Format Active SQL",
          action: () => void formatActiveSql(),
        },
        {
          id: "explain-sql",
          category: "Query",
          label: "Explain Active SQL Query Plan (Visual)",
          action: () => void explainActiveSql(false),
        },
        {
          id: "explain-analyze-sql",
          category: "Query",
          label: "Explain Analyze Active SQL (Actual Timings)",
          action: () => void explainActiveSql(true),
        },
      );
    }

    if (isExecuting) {
      base.push({
        id: "cancel-query",
        category: "Query",
        label: "Cancel Active Running Query",
        action: () => void cancelActiveQuery(),
      });
    }

    base.push(
      {
        id: "launch-demo",
        category: "Demo",
        label: "Launch Interactive Demo Database (SQLite)",
        action: handleLaunchDemo,
      },
      {
        id: "reset-demo",
        category: "Demo",
        label: "Reset Demo Database (SQLite)",
        action: () => {
          setDismissedWelcome(true);
          void launchDemoDatabase({ reset: true });
        },
      },
      {
        id: "new-tab",
        category: "Tabs",
        label: "Open New Workspace Tab",
        shortcut: "Cmd/Ctrl+T",
        action: () => addTab(),
      },
      {
        id: "open-saved-queries",
        category: "Query",
        label: "Open Saved Queries & Snippets",
        shortcut: "Cmd/Ctrl+S",
        action: () => setSavedQueriesOpen(true),
      },
      {
        id: "open-history",
        category: "Query",
        label: "Open Query History Drawer",
        action: () => setHistoryOpen(true),
      },
      {
        id: "toggle-ro",
        category: "Safety",
        label: effectiveRo ? "Disable Read-Only Mode" : "Enable True Read-Only Mode",
        action: () => setReadOnly(!effectiveRo),
      },
      {
        id: "toggle-airgap",
        category: "Safety",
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
        id: "open-security-updates",
        category: "Security",
        label: "Open Security Posture & Signed Updates",
        action: () => setSecurityModalOpen(true),
      },
      {
        id: "toggle-theme",
        category: "Appearance",
        label:
          appSettings.theme === "light" ? "Switch to Dark Theme" : "Switch to Light Theme",
        action: () => void setTheme(appSettings.theme === "light" ? "dark" : "light"),
      },
      {
        id: "open-known-hosts",
        category: "Security",
        label: "Manage SSH Known Hosts",
        action: () => setKnownHostsOpen(true),
      },
      {
        id: "open-diff",
        category: "Staging",
        label: `Review Staged SQL Diff (${updatesCount})`,
        action: () => setDiffOpen(true),
      },
      {
        id: "mode-relational",
        category: "Paradigm",
        label: "Switch to Relational SQL Workspace",
        action: () => setActiveParadigm("relational"),
      },
      {
        id: "mode-document",
        category: "Paradigm",
        label: "Switch to Document (MongoDB) Workspace",
        action: () => setActiveParadigm("document"),
      },
      {
        id: "mode-kv",
        category: "Paradigm",
        label: "Switch to Key-Value (Redis / Valkey) Workspace",
        action: () => setActiveParadigm("key_value"),
      },
      connection
        ? {
            id: "disconnect",
            category: "Connection",
            label: "Disconnect Current Data Source",
            action: () => void disconnect(),
          }
        : {
            id: "connect",
            category: "Connection",
            label: `Connect to ${engine} Data Source`,
            action: () => void connect(),
          },
    );

    if (connection) {
      base.push({
        id: "open-server-monitor",
        category: "Diagnostics",
        label: "Open Server Monitor & Active Processes",
        action: () => setServerMonitorOpen(true),
      });

      if (isRelationalConnected) {
        base.push(
          {
            id: "open-er-diagram",
            category: "Schema",
            label: "Open Interactive Schema ER Diagram",
            action: () => setErDiagramOpen(true),
          },
          {
            id: "open-relational-import",
            category: "Import",
            label: "Import CSV / JSON / NDJSON into Table",
            action: () =>
              setImportModal({
                open: true,
                mode: "relational",
                namespace: "",
                table: useStagingStore.getState().tableName,
              }),
          },
          {
            id: "refresh-schema",
            category: "Schema",
            label: "Refresh Relational Schema Cache",
            action: () => void refreshSchema(true),
          },
          {
            id: "export-csv-all",
            category: "Export",
            label: "Export Full Result Set as CSV",
            action: () => void exportCurrentResult("csv", "all"),
          },
          {
            id: "export-csv-file",
            category: "Export",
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
            label: "Export Full Result Set as JSON",
            action: () => void exportCurrentResult("json", "all"),
          },
          {
            id: "export-sql-all",
            category: "Export",
            label: "Export Full Result Set as SQL INSERT",
            action: () => void exportCurrentResult("sql", "all"),
          },
        );
      } else if (connection.engine === "mongo_db") {
        base.push(
          {
            id: "refresh-collections",
            category: "Document",
            label: "Refresh MongoDB Collections",
            action: () => void refreshCollections(),
          },
          {
            id: "open-doc-import",
            category: "Import",
            label: "Import JSON / NDJSON / CSV into MongoDB Collection",
            action: () =>
              setImportModal({ open: true, mode: "document", namespace: "", table: "" }),
          },
        );
      } else {
        base.push({
          id: "scan-kv",
          category: "Key-Value",
          label: "Run Redis/Valkey SCAN from Cursor 0",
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
            label: `Switch Database: ${db}`,
            action: () => void switchDatabase(db),
          });
        }
      }
    }

    for (const prof of profiles) {
      base.push({
        id: `prof-${prof.profile_id}`,
        category: "Profile",
        label: `Load Profile: ${prof.name} (${prof.engine} · ${prof.environment})`,
        action: () => {
          if (!connection) {
            selectProfile(prof);
          }
        },
      });
    }

    if (schema) {
      for (const ns of schema.namespaces) {
        const qualify = ns.name !== "main" && ns.name !== "public" && ns.name !== "";
        for (const table of ns.tables) {
          const qualified = qualify ? `${ns.name}.${table.name}` : table.name;
          const quoted = quoteQualifiedTableName(qualified, activeEngine, spannerDialect);
          base.push({
            id: `tbl-${ns.name}-${table.name}`,
            category: "Schema",
            label: `SELECT * FROM ${qualified} LIMIT 100`,
            action: () => {
              setActiveParadigm("relational");
              useStagingStore.getState().setTableName(qualified);
              setSql(`SELECT * FROM ${quoted} LIMIT 100;`);
            },
          });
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
    connect,
    connection,
    databases,
    disconnect,
    effectiveRo,
    engine,
    explainActiveSql,
    exportCurrentResult,
    exportCurrentResultToFile,
    formatActiveSql,
    handleLaunchDemo,
    isExecuting,
    isRelationalConnected,
    launchDemoDatabase,
    profiles,
    refreshCollections,
    refreshSchema,
    runActiveSqlWithParams,
    scanKvKeys,
    schema,
    securityPolicy?.managedByEnterprisePolicy,
    selectProfile,
    setActiveParadigm,
    setReadOnly,
    setSql,
    setTheme,
    spannerDialect,
    switchDatabase,
    toggleAirGapped,
    updatesCount,
  ]);

  const showWelcome =
    paradigm === "relational" &&
    !connection &&
    !resultMeta &&
    !errorMessage &&
    !dismissedWelcome;

  const activeSnippetDraft =
    paradigm === "document"
      ? docMode === "aggregate"
        ? docPipelineJson
        : docFilterJson
      : sql;

  return (
    <div className="flex h-screen flex-col bg-white text-slate-900 dark:bg-slate-950 dark:text-slate-100">
      <ConnectionBar
        store={store}
        openConfigTrigger={configOpenTrigger}
        onOpenKnownHosts={() => setKnownHostsOpen(true)}
        onOpenServerMonitor={() => setServerMonitorOpen(true)}
        onOpenSecurityUpdates={() => setSecurityModalOpen(true)}
      />

      <WorkspaceHeaderBar
        store={store}
        onOpenDiff={() => setDiffOpen(true)}
        onOpenPalette={() => setPaletteOpen(true)}
        onOpenHistory={() => setHistoryOpen(true)}
        onOpenSavedQueries={() => setSavedQueriesOpen(true)}
      />

      {paradigm === "document" ? (
        <DocumentWorkspace
          store={store}
          onOpenImport={() =>
            setImportModal({ open: true, mode: "document", namespace: "", table: "" })
          }
        />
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
          onSelectProfile={(prof) => {
            selectProfile(prof);
            setDismissedWelcome(true);
            setConfigOpenTrigger((n) => n + 1);
          }}
          onDismiss={() => setDismissedWelcome(true)}
          onOpenPalette={() => setPaletteOpen(true)}
        />
      ) : (
        <RelationalWorkspace
          store={store}
          onInspectDdl={handleInspectDdl}
          onOpenErDiagram={() => setErDiagramOpen(true)}
          onImportTable={handleImportTable}
          onOpenSavedQueries={() => setSavedQueriesOpen(true)}
          onPromptParams={handlePromptParams}
          onLaunchDemo={handleLaunchDemo}
        />
      )}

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
            readOnly={effectiveRo}
            onClose={() => setDiffOpen(false)}
            onCommitSql={(txSql) => executeSqlText(txSql)}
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
            currentSql={activeSnippetDraft}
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
            onPreviewTable={(qualifiedName, previewSql) => {
              useStagingStore.getState().setTableName(qualifiedName);
              setSql(previewSql);
              void executeQuery(false);
            }}
            onInspectDdl={handleInspectDdl}
          />
        </Suspense>
      ) : null}

      {ddlModal.open ? (
        <Suspense fallback={null}>
          <LazyTableDdlModal
            open={ddlModal.open}
            title={ddlModal.title}
            ddl={ddlModal.ddl}
            isLoading={ddlModal.isLoading}
            onClose={() => setDdlModal((prev) => ({ ...prev, open: false }))}
          />
        </Suspense>
      ) : null}

      {explainPlan ? (
        <Suspense fallback={null}>
          <LazyExplainPlanModal
            open={Boolean(explainPlan)}
            plan={explainPlan}
            onClose={clearExplainPlan}
          />
        </Suspense>
      ) : null}

      {paramPrompt.open ? (
        <Suspense fallback={null}>
          <LazyQueryParamsModal
            open={paramPrompt.open}
            sql={paramPrompt.sql}
            specs={paramPrompt.specs}
            engine={activeEngine}
            spannerDialect={spannerDialect}
            initialValues={recentParamsByTab[activeTabId]}
            onClose={() => setParamPrompt((prev) => ({ ...prev, open: false }))}
            onExecute={(params) => {
              setRecentParamsByTab((prev) => ({ ...prev, [activeTabId]: params }));
              const targetSql = paramPrompt.sql;
              const mode = paramPrompt.mode;
              setParamPrompt((prev) => ({ ...prev, open: false }));
              if (mode === "explain") {
                void explainActiveSql(false, false, params);
              } else if (mode === "explain_analyze") {
                void explainActiveSql(true, false, params);
              } else {
                void executeSqlText(targetSql, { params });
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
            errorMessage={securityCheckError}
            onClose={() => setSecurityModalOpen(false)}
            onCheckUpdates={checkForUpdates}
          />
        </Suspense>
      ) : null}

      <ToastContainer />
    </div>
  );
}
