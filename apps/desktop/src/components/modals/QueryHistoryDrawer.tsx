import { useEffect, useState } from "react";

import type { QueryHistoryEntry } from "../../ipc/tauriClient";

export interface QueryHistoryDrawerProps {
  open: boolean;
  entries: QueryHistoryEntry[];
  onClose: () => void;
  onRefresh: (search?: string) => void;
  onClear: () => void;
  onSelectSql: (sql: string) => void;
}

export function QueryHistoryDrawer({
  open,
  entries,
  onClose,
  onRefresh,
  onClear,
  onSelectSql,
}: QueryHistoryDrawerProps) {
  const [search, setSearch] = useState("");
  const [confirmClear, setConfirmClear] = useState(false);

  useEffect(() => {
    if (!open) {
      setConfirmClear(false);
      return;
    }
    onRefresh(search);
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  if (!open) {
    return null;
  }

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Query History"
      className="fixed inset-0 z-50 flex justify-end bg-slate-950/60 backdrop-blur-xs"
      onClick={onClose}
    >
      <div
        className="flex h-full w-full max-w-md flex-col border-l border-slate-300 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-slate-200 px-4 py-3 dark:border-slate-800">
          <h3 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
            Query History (Redacted)
          </h3>
          <button
            type="button"
            onClick={onClose}
            className="rounded border border-slate-300 px-2 py-0.5 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            Close
          </button>
        </div>

        <div className="flex items-center gap-2 border-b border-slate-200 px-3 py-2 text-xs dark:border-slate-800">
          <input
            type="text"
            aria-label="Search query history"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                onRefresh(search);
              }
            }}
            placeholder="Search history..."
            className="min-w-0 flex-1 rounded border border-slate-300 bg-white px-2 py-1 font-mono text-xs text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
          />
          <button
            type="button"
            onClick={() => onRefresh(search)}
            className="rounded border border-slate-300 px-2 py-1 text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            Search
          </button>
          {confirmClear ? (
            <button
              type="button"
              onClick={() => {
                setConfirmClear(false);
                onClear();
              }}
              className="rounded bg-red-600 px-2 py-1 font-semibold text-white hover:bg-red-500"
            >
              Confirm Clear
            </button>
          ) : (
            <button
              type="button"
              disabled={entries.length === 0}
              onClick={() => setConfirmClear(true)}
              className="rounded border border-red-500/40 px-2 py-1 text-red-600 hover:bg-red-50 disabled:opacity-40 dark:text-red-300 dark:hover:bg-red-950/40"
            >
              Clear
            </button>
          )}
        </div>

        <div className="min-h-0 flex-1 overflow-auto p-3 text-xs">
          {entries.length === 0 ? (
            <p className="py-8 text-center text-slate-500">No query history entries found.</p>
          ) : (
            <ul className="space-y-2">
              {entries.map((entry) => (
                <li
                  key={entry.id}
                  className="rounded border border-slate-200 bg-slate-50 p-2.5 dark:border-slate-800 dark:bg-slate-950/80"
                >
                  <div className="mb-1 flex items-center justify-between text-[10px] text-slate-500">
                    <div className="flex items-center gap-1.5">
                      <span className="rounded bg-slate-200 px-1 py-0.5 font-mono uppercase dark:bg-slate-800">
                        {entry.engine}
                      </span>
                      <span
                        className={
                          entry.status.toLowerCase().includes("succeed") ||
                          entry.status.toLowerCase() === "ok"
                            ? "text-emerald-600 dark:text-emerald-400"
                            : "text-red-600 dark:text-red-400"
                        }
                      >
                        {entry.status}
                      </span>
                      <span>{entry.elapsed_ms} ms</span>
                      {entry.row_count !== null ? <span>{entry.row_count} rows</span> : null}
                    </div>
                    <span>
                      {entry.executed_at_ms > 0
                        ? new Date(entry.executed_at_ms).toLocaleString()
                        : ""}
                    </span>
                  </div>
                  <pre className="max-h-24 overflow-auto whitespace-pre-wrap break-all font-mono text-[11px] text-slate-800 dark:text-slate-200">
                    {entry.redacted_sql}
                  </pre>
                  <div className="mt-1.5 flex justify-end">
                    <button
                      type="button"
                      onClick={() => {
                        onSelectSql(entry.redacted_sql);
                        onClose();
                      }}
                      className="rounded border border-emerald-600/50 px-2 py-0.5 text-[10px] font-medium text-emerald-700 hover:bg-emerald-500/15 dark:text-emerald-300"
                    >
                      Load into Editor
                    </button>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </div>
      </div>
    </div>
  );
}
