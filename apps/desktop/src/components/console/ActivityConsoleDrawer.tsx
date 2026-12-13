import { useMemo, useState } from "react";

import { useI18n } from "../../i18n";
import type { ActivityLogEntry } from "../../store/sessionStore";
import { useToastStore } from "../../store/toastStore";
import { IconClose, IconCopy, IconTerminal, IconTrash } from "../ui/Icons";

export interface ActivityConsoleDrawerProps {
  open: boolean;
  entries: ActivityLogEntry[];
  onClose: () => void;
  onClear: () => void;
  onLoadIntoEditor?: ((sql: string) => void) | undefined;
}

export function ActivityConsoleDrawer({
  open,
  entries,
  onClose,
  onClear,
  onLoadIntoEditor,
}: ActivityConsoleDrawerProps) {
  const { t } = useI18n();
  const [filter, setFilter] = useState("");
  const [statusFilter, setStatusFilter] = useState<"all" | "ok" | "error">("all");

  const filtered = useMemo(() => {
    const q = filter.trim().toLowerCase();
    return [...entries]
      .reverse()
      .filter((e) => {
        if (statusFilter !== "all" && e.status !== statusFilter) return false;
        if (!q) return true;
        return (
          e.summary.toLowerCase().includes(q) ||
          (e.detail ?? "").toLowerCase().includes(q) ||
          e.engine.toLowerCase().includes(q)
        );
      });
  }, [entries, filter, statusFilter]);

  if (!open) return null;

  const copyEntry = (text: string) => {
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(text).catch(() => undefined);
    }
    useToastStore.getState().pushToast("Copied log entry", "info", 1800);
  };

  return (
    <section
      aria-label="Activity Console"
      className="flex h-52 shrink-0 flex-col border-t border-[var(--border-strong)] bg-[var(--bg-surface)] text-xs"
    >
      <div className="flex items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/70 px-3 py-1.5">
        <div className="flex items-center gap-2">
          <IconTerminal size={13} className="text-[var(--accent)]" />
          <span className="font-semibold text-[var(--text-primary)]">{t("console.title")}</span>
          <span className="tabular-nums text-[10px] text-[var(--text-muted)]">
            ({entries.length})
          </span>
        </div>

        <div className="flex items-center gap-1.5">
          <input
            type="text"
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
            placeholder="Filter console…"
            aria-label="Filter activity console"
            className="w-40 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px]"
          />
          <select
            aria-label="Console status filter"
            value={statusFilter}
            onChange={(e) => setStatusFilter(e.target.value as "all" | "ok" | "error")}
            className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[11px]"
          >
            <option value="all">All</option>
            <option value="ok">OK</option>
            <option value="error">Errors</option>
          </select>
          <button
            type="button"
            onClick={onClear}
            className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
          >
            <IconTrash size={11} />
            {t("console.clear")}
          </button>
          <button
            type="button"
            aria-label="Close activity console"
            onClick={onClose}
            className="rounded-md p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            <IconClose size={12} />
          </button>
        </div>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto divide-y divide-[var(--border-subtle)]/60 font-mono text-[11px]">
        {filtered.length === 0 ? (
          <div className="p-4 text-center font-sans text-[var(--text-muted)]">
            {t("console.empty")}
          </div>
        ) : (
          filtered.map((entry) => (
            <div
              key={entry.id}
              className="flex items-start justify-between gap-3 px-3 py-1.5 hover:bg-[var(--bg-hover)]/50"
            >
              <div className="flex min-w-0 items-start gap-2">
                <span className="shrink-0 tabular-nums text-[10px] text-[var(--text-muted)]">
                  {new Date(entry.timestampMs).toLocaleTimeString()}
                </span>
                <span
                  className={`shrink-0 rounded px-1 text-[9px] font-semibold uppercase ${
                    entry.status === "error"
                      ? "bg-[var(--env-prod-soft)] text-[var(--env-prod)]"
                      : "bg-[var(--env-dev-soft)] text-[var(--env-dev)]"
                  }`}
                >
                  {entry.category}
                </span>
                <div className="min-w-0">
                  <div className="truncate text-[var(--text-primary)]" title={entry.summary}>
                    {entry.summary}
                  </div>
                  {entry.detail && (
                    <div
                      className={`truncate text-[10px] ${
                        entry.status === "error"
                          ? "text-[var(--env-prod)]"
                          : "text-[var(--text-muted)]"
                      }`}
                    >
                      {entry.detail}
                    </div>
                  )}
                </div>
              </div>

              <div className="flex shrink-0 items-center gap-1.5 font-sans">
                {typeof entry.elapsedMs === "number" && (
                  <span className="font-mono tabular-nums text-[10px] text-[var(--text-muted)]">
                    {entry.elapsedMs}ms
                  </span>
                )}
                {typeof entry.rowCount === "number" && (
                  <span className="font-mono tabular-nums text-[10px] text-[var(--text-muted)]">
                    · {entry.rowCount}r
                  </span>
                )}
                {onLoadIntoEditor && (entry.category === "query" || entry.category === "ddl") && (
                  <button
                    type="button"
                    onClick={() => onLoadIntoEditor(entry.rawSql ?? entry.summary)}
                    className="rounded border border-[var(--border-subtle)] px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                  >
                    {t("console.load")}
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => copyEntry(entry.rawSql ?? entry.summary)}
                  className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  title={t("console.copy")}
                >
                  <IconCopy size={11} />
                </button>
              </div>
            </div>
          ))
        )}
      </div>
    </section>
  );
}
