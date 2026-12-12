import { useEffect, useMemo, useState } from "react";

import { ConnectionBar } from "./components/ConnectionBar";
import { SqlEditor } from "./components/SqlEditor";
import { VirtualResultGrid } from "./components/VirtualResultGrid";
import { StagingDiffModal } from "./components/diff/StagingDiffModal";
import { DocumentViewer } from "./components/document/DocumentViewer";
import { KeyValueBrowser } from "./components/kv/KeyValueBrowser";
import { CommandPalette, type PaletteCommand } from "./components/palette/CommandPalette";
import { useSessionStore } from "./store/sessionStore";
import { useStagingStore } from "./store/stagingStore";

export interface AppProps {
  store?: typeof useSessionStore | undefined;
}

export function App({ store = useSessionStore }: AppProps) {
  const engine = store((s) => s.engine);
  const paradigm = store((s) => s.activeParadigm);
  const connection = store((s) => s.connection);
  const schema = store((s) => s.schema);
  const sql = store((s) => s.sql);
  const readOnly = store((s) => s.readOnly);
  const isExecuting = store((s) => s.isExecuting);
  const resultMeta = store((s) => s.resultMeta);
  const pageData = store((s) => s.pageData);
  const pageOffset = store((s) => s.pageOffset);
  const pageSize = store((s) => s.pageSize);
  const pendingConfirmation = store((s) => s.pendingConfirmation);
  const errorMessage = store((s) => s.errorMessage);

  const collections = store((s) => s.collections);
  const docDatabase = store((s) => s.docDatabase);
  const docCollection = store((s) => s.docCollection);
  const docFilterJson = store((s) => s.docFilterJson);
  const docProjectionJson = store((s) => s.docProjectionJson);
  const docSortJson = store((s) => s.docSortJson);
  const docLimit = store((s) => s.docLimit);
  const documents = store((s) => s.documents);
  const docTotalItems = store((s) => s.docTotalItems);
  const docPageOffset = store((s) => s.docPageOffset);
  const docPageSize = store((s) => s.docPageSize);
  const docElapsedMs = store((s) => s.docElapsedMs);
  const isDocLoading = store((s) => s.isDocLoading);

  const kvTree = store((s) => s.kvTree);
  const kvNextCursor = store((s) => s.kvNextCursor);
  const kvPattern = store((s) => s.kvPattern);
  const kvDelimiter = store((s) => s.kvDelimiter);
  const kvSelectedValue = store((s) => s.kvSelectedValue);
  const kvCliOutput = store((s) => s.kvCliOutput);
  const isKvLoading = store((s) => s.isKvLoading);
  const pendingKvConfirmation = store((s) => s.pendingKvConfirmation);

  const setActiveParadigm = store((s) => s.setActiveParadigm);
  const setSql = store((s) => s.setSql);
  const setReadOnly = store((s) => s.setReadOnly);
  const connect = store((s) => s.connect);
  const disconnect = store((s) => s.disconnect);
  const executeQuery = store((s) => s.executeQuery);
  const loadPage = store((s) => s.loadPage);
  const cancelActiveQuery = store((s) => s.cancelActiveQuery);
  const dismissConfirmation = store((s) => s.dismissConfirmation);
  const loadAppSettings = store((s) => s.loadAppSettings);
  const loadProfiles = store((s) => s.loadProfiles);

  const setDocDatabase = store((s) => s.setDocDatabase);
  const setDocCollection = store((s) => s.setDocCollection);
  const setDocFilterJson = store((s) => s.setDocFilterJson);
  const setDocProjectionJson = store((s) => s.setDocProjectionJson);
  const setDocSortJson = store((s) => s.setDocSortJson);
  const setDocLimit = store((s) => s.setDocLimit);
  const refreshCollections = store((s) => s.refreshCollections);
  const executeDocumentFind = store((s) => s.executeDocumentFind);
  const loadDocumentPage = store((s) => s.loadDocumentPage);

  const setKvPattern = store((s) => s.setKvPattern);
  const setKvDelimiter = store((s) => s.setKvDelimiter);
  const scanKvKeys = store((s) => s.scanKvKeys);
  const selectKvKey = store((s) => s.selectKvKey);
  const runKvCommand = store((s) => s.runKvCommand);
  const dismissKvConfirmation = store((s) => s.dismissKvConfirmation);

  const updatesCount = useStagingStore(
    (s) => Object.keys(s.updates).length + s.inserts.length + Object.keys(s.deletes).length,
  );

  const [paletteOpen, setPaletteOpen] = useState(false);
  const [diffOpen, setDiffOpen] = useState(false);

  useEffect(() => {
    void loadAppSettings();
    void loadProfiles();
  }, [loadAppSettings, loadProfiles]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setPaletteOpen((prev) => !prev);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const paletteCommands = useMemo<PaletteCommand[]>(() => {
    const base: PaletteCommand[] = [
      {
        id: "run-sql",
        category: "Query",
        label: "Execute Active SQL Statement",
        shortcut: "Cmd/Ctrl+Enter",
        action: () => void executeQuery(false),
      },
      {
        id: "toggle-ro",
        category: "Safety",
        label: readOnly ? "Disable Read-Only Mode" : "Enable True Read-Only Mode",
        action: () => setReadOnly(!readOnly),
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
    ];

    if (schema) {
      for (const ns of schema.namespaces) {
        for (const table of ns.tables) {
          base.push({
            id: `tbl-${ns.name}-${table.name}`,
            category: "Schema",
            label: `SELECT * FROM ${table.name} LIMIT 100`,
            action: () => {
              setActiveParadigm("relational");
              setSql(`SELECT * FROM "${table.name}" LIMIT 100;`);
            },
          });
        }
      }
    }
    return base;
  }, [
    connection,
    connect,
    disconnect,
    engine,
    executeQuery,
    readOnly,
    schema,
    setActiveParadigm,
    setReadOnly,
    setSql,
    updatesCount,
  ]);

  return (
    <div className="flex h-screen flex-col bg-slate-950 text-slate-100">
      <ConnectionBar store={store} />

      <div className="flex items-center justify-between border-b border-slate-800 bg-slate-900/70 px-3 py-1 text-xs">
        <div className="flex items-center gap-1">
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
              onClick={() => setActiveParadigm(id)}
              className={`rounded px-2.5 py-1 font-medium ${
                paradigm === id
                  ? "bg-emerald-600/25 text-emerald-200"
                  : "text-slate-400 hover:bg-slate-800"
              }`}
            >
              {label}
            </button>
          ))}
        </div>

        <div className="flex items-center gap-2">
          {updatesCount > 0 ? (
            <button
              type="button"
              onClick={() => setDiffOpen(true)}
              className="rounded border border-amber-500/60 bg-amber-950/60 px-2.5 py-0.5 font-semibold text-amber-200 hover:bg-amber-900/60"
            >
              SQL Diff ({updatesCount})
            </button>
          ) : null}
          <button
            type="button"
            onClick={() => setPaletteOpen(true)}
            className="rounded border border-slate-700 bg-slate-950 px-2 py-0.5 font-mono text-[11px] text-slate-300 hover:bg-slate-800"
          >
            Cmd/Ctrl + K
          </button>
        </div>
      </div>

      {paradigm === "document" ? (
        <DocumentViewer
          collections={collections}
          database={docDatabase}
          collection={docCollection}
          filterJson={docFilterJson}
          projectionJson={docProjectionJson}
          sortJson={docSortJson}
          limit={docLimit}
          documents={documents}
          totalItems={docTotalItems}
          pageOffset={docPageOffset}
          pageSize={docPageSize}
          elapsedMs={docElapsedMs}
          connected={Boolean(connection && connection.engine === "mongo_db")}
          isLoading={isDocLoading}
          errorMessage={errorMessage}
          onDatabaseChange={setDocDatabase}
          onCollectionChange={setDocCollection}
          onSelectCollection={(db, col) => {
            setDocDatabase(db);
            setDocCollection(col);
          }}
          onFilterChange={setDocFilterJson}
          onProjectionChange={setDocProjectionJson}
          onSortChange={setDocSortJson}
          onLimitChange={setDocLimit}
          onRefreshCollections={() => void refreshCollections()}
          onRunFind={() => void executeDocumentFind()}
          onPageChange={(offset) => void loadDocumentPage(offset)}
        />
      ) : paradigm === "key_value" ? (
        <KeyValueBrowser
          tree={kvTree}
          nextCursor={kvNextCursor}
          pattern={kvPattern}
          delimiter={kvDelimiter}
          selectedValue={kvSelectedValue}
          cliOutput={kvCliOutput}
          connected={Boolean(
            connection && (connection.engine === "redis" || connection.engine === "valkey"),
          )}
          isLoading={isKvLoading}
          errorMessage={errorMessage}
          pendingConfirmation={pendingKvConfirmation}
          onPatternChange={setKvPattern}
          onDelimiterChange={setKvDelimiter}
          onScanNext={(cursor) => void scanKvKeys(cursor)}
          onSelectKey={(key) => void selectKvKey(key)}
          onRunCommand={(parts) => void runKvCommand(parts, false)}
          onConfirmCommand={() => {
            if (pendingKvConfirmation) {
              void runKvCommand(pendingKvConfirmation.command, true);
            }
          }}
          onDismissConfirmation={dismissKvConfirmation}
        />
      ) : (
        <div className="flex min-h-0 flex-1">
          <aside className="w-60 shrink-0 overflow-auto border-r border-slate-800 bg-slate-900/50 p-3 text-xs">
            <h2 className="mb-2 font-semibold uppercase tracking-wider text-slate-400">
              Schema Explorer
            </h2>
            {!connection ? (
              <p className="text-slate-500">Not connected.</p>
            ) : !schema || schema.namespaces.every((ns) => ns.tables.length === 0) ? (
              <p className="text-slate-500">No tables in schema.</p>
            ) : (
              schema.namespaces.map((ns) => (
                <div key={ns.name} className="mb-3">
                  <div className="mb-1 font-mono font-semibold text-emerald-400">{ns.name}</div>
                  <ul className="space-y-1 pl-2">
                    {ns.tables.map((t) => (
                      <li key={t.name}>
                        <div className="font-mono text-slate-200">{t.name}</div>
                        <ul className="pl-3 text-[11px] text-slate-500">
                          {t.columns.map((c) => (
                            <li key={c.name} className="truncate">
                              {c.name}: {c.data_type}
                            </li>
                          ))}
                        </ul>
                      </li>
                    ))}
                  </ul>
                </div>
              ))
            )}
          </aside>

          <main className="flex min-w-0 flex-1 flex-col">
            <div className="flex items-center gap-2 border-b border-slate-800 bg-slate-900/40 px-3 py-1.5">
              <button
                type="button"
                disabled={!connection || isExecuting}
                onClick={() => void executeQuery(false)}
                className="rounded bg-emerald-600 px-3 py-1 text-xs font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
              >
                {isExecuting ? "Running..." : "Run SQL (Cmd/Ctrl+Enter)"}
              </button>
              {isExecuting ? (
                <button
                  type="button"
                  onClick={() => void cancelActiveQuery()}
                  className="rounded border border-red-500/60 bg-red-950/60 px-2.5 py-1 text-xs font-medium text-red-200 hover:bg-red-900/60"
                >
                  Cancel
                </button>
              ) : null}
            </div>

            <SqlEditor
              value={sql}
              engine={connection?.engine}
              schema={schema}
              onChange={setSql}
              onExecute={() => void executeQuery(false)}
            />

            {pendingConfirmation ? (
              <div className="flex items-center justify-between gap-3 border-b border-amber-500/50 bg-amber-950/40 px-4 py-2 text-xs text-amber-200">
                <span>{pendingConfirmation.reason}</span>
                <div className="flex shrink-0 items-center gap-2">
                  <button
                    type="button"
                    onClick={dismissConfirmation}
                    className="rounded border border-slate-600 px-2.5 py-1 text-slate-200 hover:bg-slate-800"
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
              <div className="border-b border-red-500/40 bg-red-950/40 px-4 py-2 font-mono text-xs text-red-200">
                {errorMessage}
              </div>
            ) : null}

            <VirtualResultGrid
              meta={resultMeta}
              pageData={pageData}
              pageOffset={pageOffset}
              pageSize={pageSize}
              engine={connection?.engine}
              readOnly={connection?.readOnly ?? readOnly}
              onPageChange={(offset) => void loadPage(offset)}
            />
          </main>
        </div>
      )}

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        commands={paletteCommands}
      />

      <StagingDiffModal
        open={diffOpen}
        engine={connection?.engine ?? "sqlite"}
        readOnly={connection?.readOnly ?? readOnly}
        onClose={() => setDiffOpen(false)}
        onCommitSql={(txSql) => {
          setSql(txSql);
          void executeQuery(false);
        }}
      />
    </div>
  );
}
