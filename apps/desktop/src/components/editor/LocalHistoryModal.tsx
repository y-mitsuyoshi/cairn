import { useEffect, useMemo, useState } from "react";

import { useI18n } from "../../i18n";
import {
  type LocalHistoryReason,
  type LocalHistorySnapshot,
  computeLineDiff,
  deleteLocalHistorySnapshot,
  loadLocalHistory,
  recordLocalHistorySnapshot,
} from "../../utils/localHistory";
import { IconTrash } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface LocalHistoryModalProps {
  open: boolean;
  tabId: string;
  tabTitle: string;
  currentSql: string;
  onClose: () => void;
  onRestore: (sql: string) => void;
  onRestoreNewTab: (sql: string, title: string) => void;
}

function formatSnapshotTime(ts: number): string {
  try {
    return new Date(ts).toLocaleTimeString([], {
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });
  } catch {
    return String(ts);
  }
}

export function LocalHistoryModal({
  open,
  tabId,
  tabTitle,
  currentSql,
  onClose,
  onRestore,
  onRestoreNewTab,
}: LocalHistoryModalProps) {
  const { t } = useI18n();
  const [snapshots, setSnapshots] = useState<LocalHistorySnapshot[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [viewMode, setViewMode] = useState<"diff" | "raw">("diff");

  useEffect(() => {
    if (!open) return;
    const loaded = loadLocalHistory(tabId);
    setSnapshots(loaded);
    setSelectedId(loaded[0]?.id ?? null);
    setViewMode("diff");
  }, [open, tabId]);

  const selected = useMemo(
    () => snapshots.find((s) => s.id === selectedId) ?? snapshots[0] ?? null,
    [snapshots, selectedId],
  );

  const diffLines = useMemo(() => {
    if (!selected) return [];
    return computeLineDiff(selected.sql, currentSql);
  }, [selected, currentSql]);

  const hasDiffChanges = useMemo(
    () => diffLines.some((d) => d.kind !== "same"),
    [diffLines],
  );

  const reasonLabel = (reason: LocalHistoryReason): string => {
    switch (reason) {
      case "execute":
        return t("localHistory.reasonExecute");
      case "manual":
        return t("localHistory.reasonManual");
      case "edit":
        return t("localHistory.reasonEdit");
      case "restore":
        return t("localHistory.reasonRestore");
    }
  };

  const handleManualSnapshot = () => {
    const snap = recordLocalHistorySnapshot(tabId, currentSql, "manual", {
      tabTitle,
      label: `Snapshot ${formatSnapshotTime(Date.now())}`,
    });
    const reloaded = loadLocalHistory(tabId);
    setSnapshots(reloaded);
    if (snap) setSelectedId(snap.id);
  };

  const handleDelete = (snapshotId: string) => {
    const remaining = deleteLocalHistorySnapshot(tabId, snapshotId);
    setSnapshots(remaining);
    if (selectedId === snapshotId) {
      setSelectedId(remaining[0]?.id ?? null);
    }
  };

  const handleRestoreSelected = () => {
    if (!selected) return;
    // Save current editor SQL first so restoring is always reversible
    if (currentSql.trim() && currentSql.trim() !== selected.sql.trim()) {
      recordLocalHistorySnapshot(tabId, currentSql, "restore", { tabTitle });
    }
    onRestore(selected.sql);
    onClose();
  };

  const handleRestoreInNewTab = () => {
    if (!selected) return;
    onRestoreNewTab(selected.sql, `${tabTitle} (${formatSnapshotTime(selected.timestampMs)})`);
    onClose();
  };

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("localHistory.title")}
      maxWidthClass="max-w-4xl"
      heightClass="max-h-[82vh]"
      ariaLabel={t("localHistory.title")}
      headerRight={
        <button
          type="button"
          disabled={!currentSql.trim()}
          onClick={handleManualSnapshot}
          className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
        >
          {t("localHistory.snapshot")}
        </button>
      }
    >
      <div className="flex min-h-[360px] flex-1 overflow-hidden text-xs">
        {snapshots.length === 0 ? (
          <div className="flex flex-1 items-center justify-center p-8 text-[var(--text-muted)]">
            {t("localHistory.empty")}
          </div>
        ) : (
          <>
            {/* Timeline List */}
            <aside className="w-64 shrink-0 overflow-y-auto border-r border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2">
              <div className="space-y-1">
                {snapshots.map((snap) => {
                  const isActive = selected?.id === snap.id;
                  return (
                    <div
                      key={snap.id}
                      data-testid="local-history-item"
                      className={`group flex items-start justify-between gap-1.5 rounded-lg border px-2.5 py-2 transition ${
                        isActive
                          ? "border-[var(--accent)] bg-[var(--accent-soft)]/60 text-[var(--text-primary)]"
                          : "border-transparent hover:bg-[var(--bg-hover)]"
                      }`}
                    >
                      <button
                        type="button"
                        onClick={() => setSelectedId(snap.id)}
                        className="min-w-0 flex-1 text-left"
                      >
                        <div className="flex items-center gap-1.5">
                          <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--text-secondary)]">
                            {reasonLabel(snap.reason)}
                          </span>
                          <span className="font-mono text-[10px] tabular-nums text-[var(--text-muted)]">
                            {formatSnapshotTime(snap.timestampMs)}
                          </span>
                        </div>
                        <div className="mt-1 truncate font-mono text-[11px] text-[var(--text-secondary)]">
                          {snap.label || snap.sql.replace(/\s+/g, " ").trim().slice(0, 60)}
                        </div>
                      </button>
                      <button
                        type="button"
                        aria-label="Delete snapshot"
                        onClick={() => handleDelete(snap.id)}
                        className="rounded p-1 text-[var(--text-muted)] opacity-0 hover:bg-[var(--env-prod-soft)] hover:text-[var(--env-prod)] group-hover:opacity-100"
                      >
                        <IconTrash size={11} />
                      </button>
                    </div>
                  );
                })}
              </div>
            </aside>

            {/* Diff & Restore Pane */}
            <section className="flex min-w-0 flex-1 flex-col bg-[var(--bg-surface)]">
              <div className="flex items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-3.5 py-2">
                <div className="flex items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5 text-[11px]">
                  <button
                    type="button"
                    onClick={() => setViewMode("diff")}
                    className={`rounded-md px-2 py-0.5 font-medium transition ${
                      viewMode === "diff"
                        ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                        : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    {t("localHistory.diffView")}
                  </button>
                  <button
                    type="button"
                    onClick={() => setViewMode("raw")}
                    className={`rounded-md px-2 py-0.5 font-medium transition ${
                      viewMode === "raw"
                        ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                        : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    {t("localHistory.rawView")}
                  </button>
                </div>

                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    onClick={handleRestoreInNewTab}
                    className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                  >
                    {t("localHistory.restoreNewTab")}
                  </button>
                  <button
                    type="button"
                    onClick={handleRestoreSelected}
                    className="rounded-lg bg-[var(--accent-solid)] px-3 py-1 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
                  >
                    {t("localHistory.restore")}
                  </button>
                </div>
              </div>

              <div className="min-h-0 flex-1 overflow-auto p-3.5 font-mono text-xs">
                {selected ? (
                  viewMode === "raw" ? (
                    <pre className="whitespace-pre-wrap rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3 text-[var(--text-primary)]">
                      {selected.sql}
                    </pre>
                  ) : !hasDiffChanges ? (
                    <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-4 font-sans text-[var(--text-muted)]">
                      {t("localHistory.noChanges")}
                    </div>
                  ) : (
                    <div
                      data-testid="local-history-diff"
                      className="overflow-hidden rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)]"
                    >
                      {diffLines.map((line, idx) => (
                        <div
                          key={idx}
                          className={`flex gap-2 px-2.5 py-0.5 whitespace-pre-wrap ${
                            line.kind === "added"
                              ? "bg-[var(--env-dev-soft)]/55 text-[var(--env-dev)]"
                              : line.kind === "removed"
                                ? "bg-[var(--env-prod-soft)]/55 text-[var(--env-prod)]"
                                : "text-[var(--text-secondary)]"
                          }`}
                        >
                          <span className="w-4 shrink-0 select-none text-center opacity-70">
                            {line.kind === "added" ? "+" : line.kind === "removed" ? "-" : " "}
                          </span>
                          <span className="min-w-0 flex-1 break-all">{line.text || " "}</span>
                        </div>
                      ))}
                    </div>
                  )
                ) : null}
              </div>
            </section>
          </>
        )}
      </div>
    </ModalShell>
  );
}
