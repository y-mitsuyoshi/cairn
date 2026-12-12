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

type ActiveParadigm = "relational" | "document" | "key_value";

export function App() {
  const connection = useSessionStore((s) => s.connection);
  const schema = useSessionStore((s) => s.schema);
  const sql = useSessionStore((s) => s.sql);
  const readOnly = useSessionStore((s) => s.readOnly);
  const isExecuting = useSessionStore((s) => s.isExecuting);
  const resultMeta = useSessionStore((s) => s.resultMeta);
  const pageData = useSessionStore((s) => s.pageData);
  const pageOffset = useSessionStore((s) => s.pageOffset);
  const pageSize = useSessionStore((s) => s.pageSize);
  const pendingConfirmation = useSessionStore((s) => s.pendingConfirmation);
  const errorMessage = useSessionStore((s) => s.errorMessage);
  const setSql = useSessionStore((s) => s.setSql);
  const setReadOnly = useSessionStore((s) => s.setReadOnly);
  const connect = useSessionStore((s) => s.connect);
  const disconnect = useSessionStore((s) => s.disconnect);
  const executeQuery = useSessionStore((s) => s.executeQuery);
  const loadPage = useSessionStore((s) => s.loadPage);
  const cancelActiveQuery = useSessionStore((s) => s.cancelActiveQuery);
  const dismissConfirmation = useSessionStore((s) => s.dismissConfirmation);

  const updatesCount = useStagingStore(
    (s) => Object.keys(s.updates).length + s.inserts.length + Object.keys(s.deletes).length,
  );

  const [paradigm, setParadigm] = useState<ActiveParadigm>("relational");
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [diffOpen, setDiffOpen] = useState(false);
  const [kvDelimiter, setKvDelimiter] = useState(":");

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
        action: () => setParadigm("relational"),
      },
      {
        id: "mode-document",
        category: "Paradigm",
        label: "Switch to Document (MongoDB) Workspace",
        action: () => setParadigm("document"),
      },
      {
        id: "mode-kv",
        category: "Paradigm",
        label: "Switch to Key-Value (Redis / Valkey) Workspace",
        action: () => setParadigm("key_value"),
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
            label: "Connect to SQLite Data Source",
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
              setParadigm("relational");
              setSql(`SELECT * FROM "${table.name}" LIMIT 100;`);
            },
          });
        }
      }
    }
    return base;
  }, [connection, connect, disconnect, executeQuery, readOnly, schema, setReadOnly, setSql, updatesCount]);

  return (
    <div className="flex h-screen flex-col bg-slate-950 text-slate-100">
      <ConnectionBar />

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
              onClick={() => setParadigm(id)}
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
        <DocumentViewer documents={[]} totalItems={0} />
      ) : paradigm === "key_value" ? (
        <KeyValueBrowser
          tree={[]}
          nextCursor={0}
          delimiter={kvDelimiter}
          selectedValue={null}
          cliOutput={[]}
          onDelimiterChange={setKvDelimiter}
          onScanNext={() => undefined}
          onSelectKey={() => undefined}
          onRunCommand={() => undefined}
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
