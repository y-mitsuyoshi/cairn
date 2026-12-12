import { ConnectionBar } from "./components/ConnectionBar";
import { SqlEditor } from "./components/SqlEditor";
import { VirtualResultGrid } from "./components/VirtualResultGrid";
import { useSessionStore } from "./store/sessionStore";

export function App() {
  const connection = useSessionStore((s) => s.connection);
  const schema = useSessionStore((s) => s.schema);
  const sql = useSessionStore((s) => s.sql);
  const isExecuting = useSessionStore((s) => s.isExecuting);
  const resultMeta = useSessionStore((s) => s.resultMeta);
  const pageData = useSessionStore((s) => s.pageData);
  const pageOffset = useSessionStore((s) => s.pageOffset);
  const pageSize = useSessionStore((s) => s.pageSize);
  const pendingConfirmation = useSessionStore((s) => s.pendingConfirmation);
  const errorMessage = useSessionStore((s) => s.errorMessage);
  const setSql = useSessionStore((s) => s.setSql);
  const executeQuery = useSessionStore((s) => s.executeQuery);
  const loadPage = useSessionStore((s) => s.loadPage);
  const cancelActiveQuery = useSessionStore((s) => s.cancelActiveQuery);
  const dismissConfirmation = useSessionStore((s) => s.dismissConfirmation);

  return (
    <div className="flex h-screen flex-col bg-slate-950 text-slate-100">
      <ConnectionBar />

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
                  Confirm & Execute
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
            onPageChange={(offset) => void loadPage(offset)}
          />
        </main>
      </div>
    </div>
  );
}
