import { useEffect, useMemo, useRef, useState } from "react";

import type { EngineId, QueryHistoryEntry } from "../../ipc/tauriClient";
import { engineToParadigm, getEngineMeta } from "../../utils/engineCatalog";

export interface QueryHistoryDrawerProps {
  open: boolean;
  entries: QueryHistoryEntry[];
  onClose: () => void;
  onRefresh: (search?: string, allProfiles?: boolean) => void;
  onClear: (allProfiles?: boolean) => void;
  onSelectSql: (sql: string) => void;
}

type ParadigmFilter = "all" | "relational" | "document" | "key_value";

function engineParadigm(engine: EngineId): Exclude<ParadigmFilter, "all"> {
  return engineToParadigm(engine);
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
  const [allProfiles, setAllProfiles] = useState(false);
  const [paradigmFilter, setParadigmFilter] = useState<ParadigmFilter>("all");
  const [confirmClear, setConfirmClear] = useState(false);
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (!open) {
      setConfirmClear(false);
      if (previouslyFocusedRef.current) {
        previouslyFocusedRef.current.focus();
        previouslyFocusedRef.current = null;
      }
      return;
    }
    previouslyFocusedRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    onRefresh(search, allProfiles);
    requestAnimationFrame(() => searchRef.current?.focus());
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, allProfiles]);

  const filteredEntries = useMemo(() => {
    if (paradigmFilter === "all") return entries;
    return entries.filter((e) => engineParadigm(e.engine) === paradigmFilter);
  }, [entries, paradigmFilter]);

  if (!open) {
    return null;
  }

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Query History"
      className="fixed inset-0 z-50 flex justify-end bg-slate-900/40 backdrop-blur-xs dark:bg-slate-950/60"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'input, button:not([disabled]), [tabindex]:not([tabindex="-1"])',
          );
          if (focusables.length > 0) {
            const first = focusables[0];
            const last = focusables[focusables.length - 1];
            if (e.shiftKey && document.activeElement === first) {
              e.preventDefault();
              last?.focus();
            } else if (!e.shiftKey && document.activeElement === last) {
              e.preventDefault();
              first?.focus();
            }
          }
        }
      }}
    >
      <div
        ref={dialogRef}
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
            className="rounded border border-slate-300 bg-white px-2 py-0.5 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            Close
          </button>
        </div>

        <div className="space-y-2 border-b border-slate-200 px-3 py-2 text-xs dark:border-slate-800">
          <div className="flex items-center gap-2">
            <input
              ref={searchRef}
              type="text"
              aria-label="Search query history"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  onRefresh(search, allProfiles);
                }
              }}
              placeholder="Search history..."
              className="min-w-0 flex-1 rounded border border-slate-300 bg-white px-2 py-1 font-mono text-xs text-slate-900 placeholder:text-slate-400 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
            />
            <button
              type="button"
              onClick={() => onRefresh(search, allProfiles)}
              className="rounded border border-slate-300 bg-white px-2 py-1 text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              Search
            </button>
            {confirmClear ? (
              <button
                type="button"
                onClick={() => {
                  setConfirmClear(false);
                  onClear(allProfiles);
                }}
                className="rounded bg-red-600 px-2 py-1 font-semibold text-white hover:bg-red-500"
              >
                Confirm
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

          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-1">
              {(
                [
                  ["all", "All"],
                  ["relational", "SQL"],
                  ["document", "Doc"],
                  ["key_value", "KV"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setParadigmFilter(id)}
                  className={`rounded px-2 py-0.5 text-[11px] ${
                    paradigmFilter === id
                      ? "bg-emerald-600 text-white"
                      : "text-slate-600 hover:bg-slate-200 dark:text-slate-400 dark:hover:bg-slate-800"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
            <label className="flex cursor-pointer items-center gap-1 text-[11px] text-slate-600 dark:text-slate-300">
              <input
                type="checkbox"
                aria-label="Show history across all profiles"
                checked={allProfiles}
                onChange={(e) => setAllProfiles(e.target.checked)}
                className="h-3 w-3 accent-emerald-500"
              />
              <span>All Profiles</span>
            </label>
          </div>
        </div>

        <div className="min-h-0 flex-1 overflow-auto p-3 text-xs">
          {filteredEntries.length === 0 ? (
            <p className="py-8 text-center text-slate-500">No query history entries found.</p>
          ) : (
            <ul className="space-y-2">
              {filteredEntries.map((entry) => {
                const isSql = engineParadigm(entry.engine) === "relational";
                return (
                  <li
                    key={entry.id}
                    className="rounded border border-slate-200 bg-slate-50 p-2.5 dark:border-slate-800 dark:bg-slate-950/80"
                  >
                    <div className="mb-1 flex items-center justify-between text-[10px] text-slate-500">
                      <div className="flex items-center gap-1.5">
                        <span className="rounded bg-slate-200 px-1.5 py-0.5 text-[10px] font-medium text-slate-700 dark:bg-slate-800 dark:text-slate-300">
                          {getEngineMeta(entry.engine).shortLabel}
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
                    {isSql ? (
                      <div className="mt-1.5 flex justify-end">
                        <button
                          type="button"
                          onClick={() => {
                            onSelectSql(entry.redacted_sql);
                            onClose();
                          }}
                          className="rounded border border-emerald-600/50 px-2 py-0.5 text-[10px] font-medium text-emerald-700 hover:bg-emerald-500/15 dark:text-emerald-300"
                        >
                          Load into SQL Editor
                        </button>
                      </div>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </div>
    </div>
  );
}
