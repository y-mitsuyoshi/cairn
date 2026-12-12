import { Suspense, lazy, memo, useCallback, useEffect, useMemo, useRef, useState } from "react";

import { ConnectionBar } from "./components/ConnectionBar";
import { SchemaExplorer } from "./components/SchemaExplorer";
import { SqlEditor, type SqlEditorHandle } from "./components/SqlEditor";
import { ToastContainer } from "./components/ToastContainer";
import { VirtualResultGrid } from "./components/VirtualResultGrid";
import type { PaletteCommand } from "./components/palette/CommandPalette";
import { useSessionStore } from "./store/sessionStore";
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

export interface AppProps {
  store?: typeof useSessionStore | undefined;
}

const WorkspaceHeaderBar = memo(function WorkspaceHeaderBar({
  store,
  onOpenDiff,
  onOpenPalette,
  onOpenHistory,
}: {
  store: typeof useSessionStore;
  onOpenDiff: () => void;
  onOpenPalette: () => void;
  onOpenHistory: () => void;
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

  const updatesCount = useStagingStore(
    (s) => Object.keys(s.updates).length + s.inserts.length + Object.keys(s.deletes).length,
  );

  const isProd = (connection?.environment ?? environment) === "production";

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
            return (
              <div
                key={tab.id}
                role="tab"
                aria-selected={isActive}
                className={`group flex items-center gap-1 rounded border px-2 py-0.5 text-[11px] ${
                  isActive
                    ? isProd
                      ? "border-red-500/70 bg-white font-semibold text-red-800 dark:bg-slate-950 dark:text-red-200"
                      : "border-emerald-500/60 bg-white font-semibold text-emerald-800 dark:bg-slate-950 dark:text-emerald-200"
                    : "border-transparent text-slate-600 hover:bg-slate-200/70 dark:text-slate-400 dark:hover:bg-slate-800"
                }`}
              >
                <button
                  type="button"
                  onClick={() => switchTab(tab.id)}
                  className="max-w-32 truncate text-left"
                >
                  {isProd && isActive ? "● " : ""}
                  {tab.title}
                </button>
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
}: {
  store: typeof useSessionStore;
  heightPx: number;
}) {
  const editorRef = useRef<SqlEditorHandle | null>(null);
  const connection = store((s) => s.connection);
  const engine = store((s) => s.engine);
  const spannerDialect = store((s) => s.spannerDialect);
  const schema = store((s) => s.schema);
  const sql = store((s) => s.sql);
  const theme = store((s) => s.appSettings.theme);
  const environment = store((s) => s.environment);
  const isExecuting = store((s) => s.isExecuting);

  const setSql = store((s) => s.setSql);
  const executeQuery = store((s) => s.executeQuery);
  const executeSqlText = store((s) => s.executeSqlText);
  const formatActiveSql = store((s) => s.formatActiveSql);
  const explainActiveSql = store((s) => s.explainActiveSql);
  const cancelActiveQuery = store((s) => s.cancelActiveQuery);

  const isProd = (connection?.environment ?? environment) === "production";

  const handleRun = useCallback(
    (selectedSql?: string) => {
      const sel = selectedSql ?? editorRef.current?.getSelectedSql() ?? "";
      if (sel.trim()) {
        void executeSqlText(sel);
      } else {
        void executeQuery(false);
      }
    },
    [executeQuery, executeSqlText],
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
          onClick={() => void explainActiveSql(false)}
          title="Run EXPLAIN query plan"
          className="rounded border border-slate-300 bg-white px-2.5 py-1 text-xs text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
        >
          EXPLAIN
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
        value={sql}
        engine={connection?.engine ?? engine}
        spannerDialect={spannerDialect}
        schema={schema}
        theme={theme}
        isProduction={isProd}
        heightPx={heightPx}
        onChange={setSql}
        onExecute={handleRun}
      />
    </>
  );
});

const RelationalWorkspace = memo(function RelationalWorkspace({
  store,
  onInspectDdl,
}: {
  store: typeof useSessionStore;
  onInspectDdl: (namespace: string, table: string) => void;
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
  const pageOffset = store((s) => s.pageOffset);
  const pageSize = store((s) => s.pageSize);
  const pendingConfirmation = store((s) => s.pendingConfirmation);
  const errorMessage = store((s) => s.errorMessage);

  const refreshSchema = store((s) => s.refreshSchema);
  const setSql = store((s) => s.setSql);
  const executeQuery = store((s) => s.executeQuery);
  const selectResultSet = store((s) => s.selectResultSet);
  const loadPage = store((s) => s.loadPage);
  const exportCurrentResult = store((s) => s.exportCurrentResult);
  const dismissConfirmation = store((s) => s.dismissConfirmation);
  const clearError = store((s) => s.clearError);

  const [editorHeightPx, setEditorHeightPx] = useState(176);

  const handleStartSplitDrag = (startY: number) => {
    const initial = editorHeightPx;
    const onMove = (e: MouseEvent) => {
      setEditorHeightPx(Math.max(100, Math.min(480, initial + (e.clientY - startY))));
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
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

  return (
    <div className="flex min-h-0 flex-1">
      <SchemaExplorer
        connected={Boolean(connection)}
        engine={connection?.engine ?? engine}
        spannerDialect={spannerDialect}
        schema={schema}
        isRefreshing={isRefreshingSchema}
        onRefresh={handleRefreshSchema}
        onPreviewTable={handlePreviewTable}
        onInspectDdl={onInspectDdl}
      />

      <main className="flex min-w-0 flex-1 flex-col">
        <SqlEditorSection store={store} heightPx={editorHeightPx} />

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
                {rs.isResultSet
                  ? `(${rs.totalRows})`
                  : `(${rs.rowsAffected ?? 0} aff)`}
              </button>
            ))}
          </div>
        ) : null}

        <VirtualResultGrid
          meta={resultMeta}
          pageData={pageData}
          pageOffset={pageOffset}
          pageSize={pageSize}
          engine={connection?.engine ?? engine}
          spannerDialect={spannerDialect}
          schema={schema}
          readOnly={connection?.readOnly ?? readOnly}
          isLoading={isLoadingPage}
          onPageChange={(offset) => void loadPage(offset)}
          onExportRequest={(fmt, scope, guard) =>
            void exportCurrentResult(fmt, scope, { csvFormulaGuard: guard })
          }
        />
      </main>
    </div>
  );
});

const DocumentWorkspace = memo(function DocumentWorkspace({
  store,
}: {
  store: typeof useSessionStore;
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
  const loadDocumentPage = store((s) => s.loadDocumentPage);
  const exportCurrentDocuments = store((s) => s.exportCurrentDocuments);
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
        onRefreshCollections={() => void refreshCollections()}
        onRunFind={() => void executeDocumentFind()}
        onRunAggregate={(confirmed) => void executeDocumentAggregate(confirmed)}
        onCancel={() => void cancelDocumentQuery()}
        onInsertDocument={insertDocument}
        onReplaceDocument={replaceDocument}
        onDeleteDocument={deleteDocument}
        onPageChange={(offset) => void loadDocumentPage(offset)}
        onExport={(fmt, scope) => void exportCurrentDocuments(fmt, scope)}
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
        onScanNext={(cursor) => void scanKvKeys(cursor)}
        onSelectKey={(key) => void selectKvKey(key)}
        onRunCommand={(parts) => void runKvCommand(parts, false)}
        onClearCliOutput={clearKvCliOutput}
        onConfirmCommand={() => {
          if (pendingKvConfirmation) {
            void runKvCommand(pendingKvConfirmation.command, true);
          }
        }}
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
  const schema = store((s) => s.schema);
  const profiles = store((s) => s.profiles);
  const readOnly = store((s) => s.readOnly);
  const isExecuting = store((s) => s.isExecuting);
  const appSettings = store((s) => s.appSettings);
  const securityPolicy = store((s) => s.securityPolicy);
  const queryHistory = store((s) => s.queryHistory);
  const knownHosts = store((s) => s.knownHosts);

  const loadAppSettings = store((s) => s.loadAppSettings);
  const loadProfiles = store((s) => s.loadProfiles);
  const setActiveParadigm = store((s) => s.setActiveParadigm);
  const setSql = store((s) => s.setSql);
  const setReadOnly = store((s) => s.setReadOnly);
  const connect = store((s) => s.connect);
  const disconnect = store((s) => s.disconnect);
  const executeQuery = store((s) => s.executeQuery);
  const executeSqlText = store((s) => s.executeSqlText);
  const cancelActiveQuery = store((s) => s.cancelActiveQuery);
  const formatActiveSql = store((s) => s.formatActiveSql);
  const explainActiveSql = store((s) => s.explainActiveSql);
  const refreshSchema = store((s) => s.refreshSchema);
  const refreshCollections = store((s) => s.refreshCollections);
  const scanKvKeys = store((s) => s.scanKvKeys);
  const exportCurrentResult = store((s) => s.exportCurrentResult);
  const selectProfile = store((s) => s.selectProfile);
  const toggleAirGapped = store((s) => s.toggleAirGapped);
  const setTheme = store((s) => s.setTheme);
  const addTab = store((s) => s.addTab);
  const closeTab = store((s) => s.closeTab);
  const switchTab = store((s) => s.switchTab);
  const loadQueryHistory = store((s) => s.loadQueryHistory);
  const clearQueryHistory = store((s) => s.clearQueryHistory);
  const loadKnownHosts = store((s) => s.loadKnownHosts);
  const removeKnownHost = store((s) => s.removeKnownHost);
  const getTableDdl = store((s) => s.getTableDdl);

  const updatesCount = useStagingStore(
    (s) => Object.keys(s.updates).length + s.inserts.length + Object.keys(s.deletes).length,
  );

  const [paletteOpen, setPaletteOpen] = useState(false);
  const [diffOpen, setDiffOpen] = useState(false);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [knownHostsOpen, setKnownHostsOpen] = useState(false);
  const [ddlModal, setDdlModal] = useState<{
    open: boolean;
    title: string;
    ddl: string | null;
    isLoading: boolean;
  }>({ open: false, title: "", ddl: null, isLoading: false });

  useEffect(() => {
    void loadAppSettings();
    void loadProfiles();
  }, [loadAppSettings, loadProfiles]);

  // Preload paradigm chunks proactively when user picks MongoDB / Redis / Valkey for instant switch.
  useEffect(() => {
    if (engine === "mongo_db") {
      void import("./components/document/DocumentViewer");
    } else if (engine === "redis" || engine === "valkey") {
      void import("./components/kv/KeyValueBrowser");
    }
  }, [engine]);

  // Global keyboard shortcuts: Cmd/Ctrl+K (palette), Cmd/Ctrl+T (new tab), Cmd/Ctrl+W (close tab), Cmd/Ctrl+1..9
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey)) {
        return;
      }
      const key = e.key.toLowerCase();
      if (key === "k") {
        e.preventDefault();
        setPaletteOpen((prev) => !prev);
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
  }, [addTab, closeTab, store, switchTab]);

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

  const isRelationalConnected = Boolean(
    connection &&
      connection.engine !== "mongo_db" &&
      connection.engine !== "redis" &&
      connection.engine !== "valkey",
  );
  const effectiveRo = connection?.readOnly ?? readOnly;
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
          action: () => void executeQuery(false),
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
          label: "Explain Active SQL Query Plan",
          action: () => void explainActiveSql(false),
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
        id: "new-tab",
        category: "Tabs",
        label: "Open New Workspace Tab",
        shortcut: "Cmd/Ctrl+T",
        action: () => addTab(),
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
      if (isRelationalConnected) {
        base.push(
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
        base.push({
          id: "refresh-collections",
          category: "Document",
          label: "Refresh MongoDB Collections",
          action: () => void refreshCollections(),
        });
      } else {
        base.push({
          id: "scan-kv",
          category: "Key-Value",
          label: "Run Redis/Valkey SCAN from Cursor 0",
          action: () => void scanKvKeys(0),
        });
      }
    }

    for (const prof of profiles) {
      base.push({
        id: `prof-${prof.profile_id}`,
        category: "Profile",
        label: `Load Profile: ${prof.name} (${prof.engine} · ${prof.environment})`,
        action: () => {
          selectProfile(prof);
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
    disconnect,
    effectiveRo,
    engine,
    executeQuery,
    explainActiveSql,
    exportCurrentResult,
    formatActiveSql,
    isExecuting,
    isRelationalConnected,
    profiles,
    refreshCollections,
    refreshSchema,
    scanKvKeys,
    schema,
    securityPolicy?.managedByEnterprisePolicy,
    selectProfile,
    setActiveParadigm,
    setReadOnly,
    setSql,
    setTheme,
    spannerDialect,
    toggleAirGapped,
    updatesCount,
  ]);

  return (
    <div className="flex h-screen flex-col bg-white text-slate-900 dark:bg-slate-950 dark:text-slate-100">
      <ConnectionBar
        store={store}
        onOpenKnownHosts={() => setKnownHostsOpen(true)}
      />

      <WorkspaceHeaderBar
        store={store}
        onOpenDiff={() => setDiffOpen(true)}
        onOpenPalette={() => setPaletteOpen(true)}
        onOpenHistory={() => setHistoryOpen(true)}
      />

      {paradigm === "document" ? (
        <DocumentWorkspace store={store} />
      ) : paradigm === "key_value" ? (
        <KeyValueWorkspace store={store} />
      ) : (
        <RelationalWorkspace store={store} onInspectDdl={handleInspectDdl} />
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
            onRefresh={(search) => void loadQueryHistory(search)}
            onClear={() => void clearQueryHistory()}
            onSelectSql={(histSql) => {
              setActiveParadigm("relational");
              setSql(histSql);
            }}
          />
        </Suspense>
      ) : null}

      {knownHostsOpen ? (
        <Suspense fallback={null}>
          <LazyKnownHostsModal
            open={knownHostsOpen}
            hosts={knownHosts}
            onClose={() => setKnownHostsOpen(false)}
            onRefresh={() => void loadKnownHosts()}
            onRemoveHost={(hostPort) => void removeKnownHost(hostPort)}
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

      <ToastContainer />
    </div>
  );
}
