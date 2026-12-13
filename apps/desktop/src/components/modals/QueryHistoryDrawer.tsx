import { useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../../i18n";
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
  const { t } = useI18n();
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
      className="fixed inset-0 z-50 flex justify-end bg-black/45 backdrop-blur-[2px]"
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
        style={{ boxShadow: "var(--shadow-modal)" }}
        className="flex h-full w-full max-w-md flex-col border-l border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-4 py-3">
          <h3 className="text-sm font-semibold text-[var(--text-primary)]">
            {t("modal.queryHistory")} (Redacted)
          </h3>
          <button
            type="button"
            onClick={onClose}
            className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {t("common.close")}
          </button>
        </div>

        <div className="space-y-2 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70 px-3 py-2 text-xs">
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
              className="min-w-0 flex-1 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
            />
            <button
              type="button"
              onClick={() => onRefresh(search, allProfiles)}
              className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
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
                className="rounded-md bg-[var(--env-prod)] px-2 py-1 font-semibold text-white hover:opacity-90"
              >
                {t("conn.confirmDelete")}
              </button>
            ) : (
              <button
                type="button"
                disabled={entries.length === 0}
                onClick={() => setConfirmClear(true)}
                className="rounded-md border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-2 py-1 text-[var(--env-prod)] hover:opacity-90 disabled:opacity-40"
              >
                {t("console.clear")}
              </button>
            )}
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex items-center gap-1">
              {(
                [
                  ["all", t("conn.filterAll")],
                  ["relational", "SQL"],
                  ["document", "Doc"],
                  ["key_value", "KV"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  onClick={() => setParadigmFilter(id)}
                  className={`rounded-md px-2 py-0.5 text-[11px] transition ${
                    paradigmFilter === id
                      ? "bg-[var(--accent-solid)] text-[var(--accent-fg)]"
                      : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
            <label className="flex cursor-pointer items-center gap-1 text-[11px] text-[var(--text-secondary)]">
              <input
                type="checkbox"
                aria-label="Show history across all profiles"
                checked={allProfiles}
                onChange={(e) => setAllProfiles(e.target.checked)}
                className="h-3 w-3 accent-[var(--accent-solid)]"
              />
              <span>All Profiles</span>
            </label>
          </div>
        </div>

        <div className="min-h-0 flex-1 overflow-auto p-3 text-xs">
          {filteredEntries.length === 0 ? (
            <p className="py-8 text-center text-[var(--text-muted)]">
              No query history entries found.
            </p>
          ) : (
            <ul className="space-y-2">
              {filteredEntries.map((entry) => {
                const isSql = engineParadigm(entry.engine) === "relational";
                return (
                  <li
                    key={entry.id}
                    className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2.5"
                  >
                    <div className="mb-1 flex items-center justify-between text-[10px] text-[var(--text-muted)]">
                      <div className="flex items-center gap-1.5">
                        <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--text-secondary)]">
                          {getEngineMeta(entry.engine).shortLabel}
                        </span>
                        <span
                          className={
                            entry.status.toLowerCase().includes("succeed") ||
                            entry.status.toLowerCase() === "ok"
                              ? "text-[var(--env-dev)]"
                              : "text-[var(--env-prod)]"
                          }
                        >
                          {entry.status}
                        </span>
                        <span className="tabular-nums">{entry.elapsed_ms} ms</span>
                        {entry.row_count !== null ? (
                          <span className="tabular-nums">{entry.row_count} rows</span>
                        ) : null}
                      </div>
                      <span className="tabular-nums">
                        {entry.executed_at_ms > 0
                          ? new Date(entry.executed_at_ms).toLocaleString()
                          : ""}
                      </span>
                    </div>
                    <pre className="max-h-24 overflow-auto whitespace-pre-wrap break-all font-mono text-[11px] text-[var(--text-primary)]">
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
                          className="rounded-md border border-[var(--accent)]/50 bg-[var(--accent-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--accent)] hover:opacity-90"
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
