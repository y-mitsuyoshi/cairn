import { useEffect, useMemo, useState } from "react";

import type { EnvironmentTag } from "../../ipc/tauriClient";
import { IconActivity, IconRefresh, IconSearch, IconStop } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface ActiveDbSession {
  pid: string;
  user?: string | null | undefined;
  database?: string | null | undefined;
  state: string;
  durationMs?: number | null | undefined;
  queryPreview: string;
  isCairnTracked: boolean;
}

export interface ActivityMonitorLabels {
  title?: string | undefined;
  subtitle?: string | undefined;
  refresh?: string | undefined;
  searchPlaceholder?: string | undefined;
  cairnOnly?: string | undefined;
  emptyState?: string | undefined;
  cancel?: string | undefined;
  confirmCancel?: string | undefined;
  keep?: string | undefined;
  readOnlyNotice?: string | undefined;
  close?: string | undefined;
}

export interface ActivityMonitorModalProps {
  open: boolean;
  sessions: ActiveDbSession[];
  warnings?: string[] | undefined;
  loading?: boolean | undefined;
  readOnly?: boolean | undefined;
  environment?: EnvironmentTag | undefined;
  errorMessage?: string | null | undefined;
  labels?: ActivityMonitorLabels | undefined;
  onClose: () => void;
  onRefresh: () => Promise<void> | void;
  onCancelSession?: ((session: ActiveDbSession) => Promise<void> | void) | undefined;
}

function formatDuration(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return "—";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} s`;
  const mins = Math.floor(ms / 60_000);
  const secs = Math.round((ms % 60_000) / 1000);
  return `${mins}m ${secs}s`;
}

function stateBadgeClass(state: string): string {
  const low = state.toLowerCase();
  if (low.includes("active") || low.includes("running") || low.includes("query")) {
    return "bg-[var(--env-dev-soft)] text-[var(--env-dev)]";
  }
  if (low.includes("wait") || low.includes("lock") || low.includes("blocked")) {
    return "bg-[var(--env-staging-soft)] text-[var(--env-staging)]";
  }
  return "bg-[var(--bg-elevated)] text-[var(--text-secondary)]";
}

export function ActivityMonitorModal({
  open,
  sessions,
  warnings = [],
  loading = false,
  readOnly = false,
  environment = "development",
  errorMessage = null,
  labels,
  onClose,
  onRefresh,
  onCancelSession,
}: ActivityMonitorModalProps) {
  const [searchQuery, setSearchQuery] = useState("");
  const [cairnOnly, setCairnOnly] = useState(false);
  const [confirmPid, setConfirmPid] = useState<string | null>(null);
  const [cancellingPid, setCancellingPid] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setConfirmPid(null);
    setCancellingPid(null);
  }, [open]);

  const filteredSessions = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return sessions.filter((s) => {
      if (cairnOnly && !s.isCairnTracked) return false;
      if (!q) return true;
      return (
        s.pid.toLowerCase().includes(q) ||
        (s.user ?? "").toLowerCase().includes(q) ||
        (s.database ?? "").toLowerCase().includes(q) ||
        s.state.toLowerCase().includes(q) ||
        s.queryPreview.toLowerCase().includes(q)
      );
    });
  }, [sessions, searchQuery, cairnOnly]);

  const handleConfirmCancel = async (session: ActiveDbSession) => {
    if (!onCancelSession || readOnly) return;
    setCancellingPid(session.pid);
    try {
      await onCancelSession(session);
      setConfirmPid(null);
    } finally {
      setCancellingPid(null);
    }
  };

  const isProd = environment === "production";

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={labels?.title ?? "Activity & Session Monitor"}
      subtitle={
        labels?.subtitle ??
        `${sessions.length} active ${sessions.length === 1 ? "session" : "sessions"}`
      }
      maxWidthClass="max-w-4xl"
      heightClass="max-h-[86vh]"
      headerRight={
        <button
          type="button"
          data-testid="activity-refresh-btn"
          disabled={loading}
          onClick={() => void onRefresh()}
          className="inline-flex items-center gap-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
        >
          <IconRefresh size={12} className={loading ? "animate-spin" : ""} />
          <span>{labels?.refresh ?? "Refresh"}</span>
        </button>
      }
      footer={
        <div className="flex w-full items-center justify-between gap-2 text-xs">
          <span className="inline-flex items-center gap-1.5 text-[var(--text-muted)]">
            <IconActivity size={13} />
            <span>
              Showing {filteredSessions.length} of {sessions.length}
            </span>
          </span>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {labels?.close ?? "Close"}
          </button>
        </div>
      }
    >
      <div className="space-y-3 p-4 text-xs">
        {/* Filter bar */}
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative min-w-48 flex-1">
            <IconSearch
              size={13}
              className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--text-muted)]"
            />
            <input
              type="text"
              aria-label="Filter sessions"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder={labels?.searchPlaceholder ?? "Filter by PID, user, database, or query..."}
              className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] py-1.5 pl-8 pr-2.5 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
            />
          </div>

          <label className="inline-flex cursor-pointer items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-[var(--text-secondary)]">
            <input
              type="checkbox"
              checked={cairnOnly}
              onChange={(e) => setCairnOnly(e.target.checked)}
              className="h-3.5 w-3.5 accent-[var(--accent-solid)]"
            />
            <span>{labels?.cairnOnly ?? "cairn tracked only"}</span>
          </label>
        </div>

        {readOnly ? (
          <div className="rounded-lg border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-3 py-1.5 text-[var(--env-staging)]">
            {labels?.readOnlyNotice ?? "Read-Only mode active — query cancellation is disabled."}
          </div>
        ) : null}

        {errorMessage ? (
          <div
            role="alert"
            className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 font-mono text-[var(--env-prod)]"
          >
            {errorMessage}
          </div>
        ) : null}

        {warnings.length > 0 ? (
          <div className="space-y-0.5 rounded-lg border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-3 py-2 text-[var(--env-staging)]">
            {warnings.map((w, idx) => (
              <div key={idx} className="font-mono text-[11px]">
                • {w}
              </div>
            ))}
          </div>
        ) : null}

        {/* Sessions Table */}
        {filteredSessions.length === 0 ? (
          <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-8 text-center text-[var(--text-muted)]">
            {labels?.emptyState ?? "No matching active sessions."}
          </div>
        ) : (
          <div className="overflow-auto rounded-xl border border-[var(--border-subtle)]">
            <table className="w-full border-collapse font-mono text-[11px]">
              <thead className="bg-[var(--bg-elevated)] text-[var(--text-secondary)]">
                <tr>
                  <th className="border-b border-[var(--border-subtle)] px-2.5 py-2 text-left">
                    PID
                  </th>
                  <th className="border-b border-[var(--border-subtle)] px-2.5 py-2 text-left">
                    User
                  </th>
                  <th className="border-b border-[var(--border-subtle)] px-2.5 py-2 text-left">
                    Database
                  </th>
                  <th className="border-b border-[var(--border-subtle)] px-2.5 py-2 text-left">
                    State
                  </th>
                  <th className="border-b border-[var(--border-subtle)] px-2.5 py-2 text-right">
                    Duration
                  </th>
                  <th className="border-b border-[var(--border-subtle)] px-2.5 py-2 text-left">
                    Query Preview
                  </th>
                  <th className="border-b border-[var(--border-subtle)] px-2.5 py-2 text-right">
                    Action
                  </th>
                </tr>
              </thead>
              <tbody>
                {filteredSessions.map((session) => {
                  const canCancel = Boolean(onCancelSession) && !readOnly && session.isCairnTracked;
                  const isConfirming = confirmPid === session.pid;
                  const isBusy = cancellingPid === session.pid;
                  return (
                    <tr
                      key={session.pid}
                      className="border-b border-[var(--border-subtle)] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]/50"
                    >
                      <td className="whitespace-nowrap px-2.5 py-2 font-semibold">
                        <div className="flex items-center gap-1.5">
                          <span>{session.pid}</span>
                          {session.isCairnTracked ? (
                            <span
                              data-testid={`activity-cairn-badge-${session.pid}`}
                              className="rounded bg-[var(--accent-soft)] px-1.5 py-0.5 text-[9px] font-semibold text-[var(--accent)]"
                            >
                              cairn
                            </span>
                          ) : null}
                        </div>
                      </td>
                      <td className="px-2.5 py-2">{session.user ?? "—"}</td>
                      <td className="px-2.5 py-2">{session.database ?? "—"}</td>
                      <td className="px-2.5 py-2">
                        <span
                          className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${stateBadgeClass(session.state)}`}
                        >
                          {session.state}
                        </span>
                      </td>
                      <td className="whitespace-nowrap px-2.5 py-2 text-right tabular-nums">
                        {formatDuration(session.durationMs)}
                      </td>
                      <td
                        className="max-w-xs truncate px-2.5 py-2 text-[var(--text-secondary)]"
                        title={session.queryPreview}
                      >
                        {session.queryPreview || "—"}
                      </td>
                      <td className="whitespace-nowrap px-2.5 py-2 text-right">
                        {canCancel ? (
                          isConfirming ? (
                            <div className="inline-flex items-center gap-1">
                              <button
                                type="button"
                                data-testid={`activity-confirm-cancel-${session.pid}`}
                                disabled={isBusy}
                                onClick={() => void handleConfirmCancel(session)}
                                className="rounded-md bg-[var(--env-prod)] px-2 py-0.5 text-[10px] font-semibold text-white hover:opacity-90 disabled:opacity-40"
                              >
                                {isProd
                                  ? "Confirm Prod Cancel"
                                  : (labels?.confirmCancel ?? "Confirm Cancel")}
                              </button>
                              <button
                                type="button"
                                onClick={() => setConfirmPid(null)}
                                className="rounded px-1.5 py-0.5 text-[10px] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                              >
                                {labels?.keep ?? "Keep"}
                              </button>
                            </div>
                          ) : (
                            <button
                              type="button"
                              data-testid={`activity-cancel-${session.pid}`}
                              onClick={() => setConfirmPid(session.pid)}
                              className="inline-flex items-center gap-1 rounded-md border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--env-prod)] hover:opacity-90"
                            >
                              <IconStop size={10} />
                              <span>{labels?.cancel ?? "Cancel"}</span>
                            </button>
                          )
                        ) : (
                          <span className="text-[var(--text-muted)]">—</span>
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </ModalShell>
  );
}
