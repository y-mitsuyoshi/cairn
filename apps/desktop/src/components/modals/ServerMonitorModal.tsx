import { useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../../i18n";
import type {
  EnvironmentTag,
  ServerMetricsSnapshot,
  ServerProcessEntry,
} from "../../ipc/tauriClient";

export interface ServerMonitorModalProps {
  open: boolean;
  connected: boolean;
  connectionId?: string | null | undefined;
  readOnly: boolean;
  environment: EnvironmentTag;
  processes: ServerProcessEntry[];
  metrics: ServerMetricsSnapshot | null;
  errorMessage?: string | null | undefined;
  onClose: () => void;
  onRefresh: () => Promise<void> | void;
  onKillProcess: (processId: string, confirmedDangerous?: boolean) => Promise<boolean>;
}

function MetricSparkline({ samples }: { samples: number[] }) {
  if (samples.length < 2) {
    return (
      <div className="flex h-10 items-center text-[10px] text-[var(--text-muted)]">
        Collecting trend...
      </div>
    );
  }
  const min = Math.min(...samples);
  const max = Math.max(...samples);
  const span = Math.max(max - min, 1);
  const width = 180;
  const height = 36;
  const points = samples
    .map((val, idx) => {
      const x = (idx / Math.max(samples.length - 1, 1)) * width;
      const y = height - ((val - min) / span) * (height - 6) - 3;
      return `${x.toFixed(1)},${y.toFixed(1)}`;
    })
    .join(" ");

  return (
    <svg width={width} height={height} className="overflow-visible">
      <polyline
        fill="none"
        stroke="var(--accent)"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
        points={points}
      />
    </svg>
  );
}

export function ServerMonitorModal({
  open,
  connected,
  connectionId = null,
  readOnly,
  environment,
  processes,
  metrics,
  errorMessage = null,
  onClose,
  onRefresh,
  onKillProcess,
}: ServerMonitorModalProps) {
  const { t } = useI18n();
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const onRefreshRef = useRef(onRefresh);
  onRefreshRef.current = onRefresh;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const [autoRefresh, setAutoRefresh] = useState(false);
  const [confirmKillId, setConfirmKillId] = useState<string | null>(null);
  const [metricHistory, setMetricHistory] = useState<number[]>([]);

  // Reset sparkline history whenever connection changes
  useEffect(() => {
    setMetricHistory([]);
    setConfirmKillId(null);
  }, [connectionId]);

  useEffect(() => {
    if (!open) {
      if (previouslyFocusedRef.current) {
        previouslyFocusedRef.current.focus();
        previouslyFocusedRef.current = null;
      }
      return;
    }
    previouslyFocusedRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setConfirmKillId(null);
    if (connected) {
      void onRefreshRef.current();
    }
    const onWinKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onWinKey);
    return () => window.removeEventListener("keydown", onWinKey);
  }, [open, connected]);

  useEffect(() => {
    if (!open || !connected || !autoRefresh) {
      return;
    }
    const timer = window.setInterval(() => {
      void onRefreshRef.current();
    }, 5000);
    return () => window.clearInterval(timer);
  }, [open, connected, autoRefresh]);

  useEffect(() => {
    if (!metrics) return;
    const firstNumeric = metrics.metrics.find(
      (m) => m.value.trim() !== "" && Number.isFinite(Number(m.value)),
    );
    if (firstNumeric) {
      const val = Number(firstNumeric.value);
      setMetricHistory((prev) => [...prev.slice(-19), val]);
    }
  }, [metrics]);

  const primaryMetricLabel = useMemo(() => {
    const firstNumeric = metrics?.metrics.find(
      (m) => m.value.trim() !== "" && Number.isFinite(Number(m.value)),
    );
    return firstNumeric ? `${firstNumeric.label} trend` : "Activity trend";
  }, [metrics]);

  if (!open) {
    return null;
  }

  const isProd = environment === "production";

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Server Monitor & Diagnostics"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-6 backdrop-blur-[2px]"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onClose();
        } else if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'input:not([disabled]), button:not([disabled])',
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
        className="flex max-h-[86vh] w-full max-w-4xl flex-col overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-4 py-3">
          <div className="flex items-center gap-2">
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              {t("modal.serverMonitor")} &amp; Active Processes
            </h2>
            {metrics ? (
              <span className="rounded bg-[var(--env-dev-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--env-dev)]">
                {metrics.summary}
              </span>
            ) : null}
          </div>
          <div className="flex items-center gap-2 text-xs">
            <label className="flex cursor-pointer items-center gap-1.5 text-[var(--text-secondary)]">
              <input
                type="checkbox"
                checked={autoRefresh}
                disabled={!connected}
                onChange={(e) => setAutoRefresh(e.target.checked)}
                className="h-3.5 w-3.5 accent-[var(--accent-solid)]"
              />
              <span>Auto-refresh (5s)</span>
            </label>
            <button
              type="button"
              disabled={!connected}
              onClick={() => void onRefresh()}
              className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
            >
              {t("schema.refresh")}
            </button>
            <button
              type="button"
              onClick={onClose}
              className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {t("common.close")}
            </button>
          </div>
        </div>

        <div className="min-h-0 flex-1 space-y-4 overflow-auto p-4 text-xs">
          {errorMessage ? (
            <div
              role="alert"
              className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 font-mono text-xs text-[var(--env-prod)]"
            >
              {errorMessage}
            </div>
          ) : null}
          {!connected ? (
            <p className="py-8 text-center text-[var(--text-muted)]">
              Connect to a database server to view live metrics and active sessions.
            </p>
          ) : (
            <>
              {/* Metrics Cards + Sparkline */}
              <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
                {(metrics?.metrics ?? []).map((m) => (
                  <div
                    key={m.key}
                    className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2.5"
                  >
                    <div className="text-[10px] uppercase text-[var(--text-muted)]">{m.label}</div>
                    <div className="mt-0.5 font-mono tabular-nums text-sm font-semibold text-[var(--text-primary)]">
                      {m.value}
                      {m.unit ? (
                        <span className="ml-1 text-[10px] font-normal text-[var(--text-muted)]">
                          {m.unit}
                        </span>
                      ) : null}
                    </div>
                  </div>
                ))}
                <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2.5">
                  <div className="text-[10px] uppercase text-[var(--text-muted)]">
                    {primaryMetricLabel}
                  </div>
                  <MetricSparkline samples={metricHistory} />
                </div>
              </div>

              {/* Active Server Processes / Sessions Table */}
              <div>
                <div className="mb-1.5 flex items-center justify-between">
                  <h3 className="font-semibold text-[var(--text-primary)]">
                    Active Processes / Queries ({processes.length})
                  </h3>
                  {readOnly ? (
                    <span className="text-[11px] text-[var(--env-staging)]">
                      Read-Only active (process termination disabled)
                    </span>
                  ) : null}
                </div>
                {processes.length === 0 ? (
                  <p className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-4 text-center text-[var(--text-muted)]">
                    No active server processes reported for this engine.
                  </p>
                ) : (
                  <div className="overflow-auto rounded-xl border border-[var(--border-subtle)]">
                    <table className="w-full border-collapse font-mono text-[11px]">
                      <thead className="bg-[var(--bg-elevated)] text-[var(--text-secondary)]">
                        <tr>
                          <th className="border-b border-[var(--border-subtle)] px-2 py-1.5 text-left">
                            ID
                          </th>
                          <th className="border-b border-[var(--border-subtle)] px-2 py-1.5 text-left">
                            User / Host
                          </th>
                          <th className="border-b border-[var(--border-subtle)] px-2 py-1.5 text-left">
                            DB / State
                          </th>
                          <th className="border-b border-[var(--border-subtle)] px-2 py-1.5 text-right">
                            Duration
                          </th>
                          <th className="border-b border-[var(--border-subtle)] px-2 py-1.5 text-left">
                            Query / Command
                          </th>
                          <th className="border-b border-[var(--border-subtle)] px-2 py-1.5 text-right">
                            Action
                          </th>
                        </tr>
                      </thead>
                      <tbody>
                        {processes.map((proc) => (
                          <tr
                            key={proc.id}
                            className="border-b border-[var(--border-subtle)] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]/60"
                          >
                            <td className="px-2 py-1.5 font-semibold">{proc.id}</td>
                            <td className="px-2 py-1.5">
                              {proc.user ?? "-"}
                              {proc.host ? `@${proc.host}` : ""}
                            </td>
                            <td className="px-2 py-1.5">
                              {proc.database ?? "-"}
                              {proc.state ? ` · ${proc.state}` : ""}
                            </td>
                            <td className="px-2 py-1.5 text-right tabular-nums">
                              {proc.durationMs !== null && proc.durationMs !== undefined
                                ? `${proc.durationMs} ms`
                                : "-"}
                            </td>
                            <td className="max-w-xs truncate px-2 py-1.5" title={proc.info ?? ""}>
                              {proc.info ?? proc.command ?? "-"}
                            </td>
                            <td className="px-2 py-1.5 text-right">
                              {!readOnly ? (
                                confirmKillId === proc.id ? (
                                  <div className="inline-flex items-center gap-1">
                                    <button
                                      type="button"
                                      onClick={() => {
                                        setConfirmKillId(null);
                                        // Pass confirmedDangerous = true ONLY after explicit user 2-step confirmation click
                                        void onKillProcess(proc.id, true);
                                      }}
                                      className="rounded-md bg-[var(--env-prod)] px-2 py-0.5 text-[10px] font-semibold text-white hover:opacity-90"
                                    >
                                      {isProd ? "Confirm Prod Kill" : "Confirm Kill"}
                                    </button>
                                    <button
                                      type="button"
                                      onClick={() => setConfirmKillId(null)}
                                      className="rounded px-1 text-[10px] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                                    >
                                      {t("conn.cancel")}
                                    </button>
                                  </div>
                                ) : (
                                  <button
                                    type="button"
                                    aria-label={`Kill process ${proc.id}`}
                                    onClick={() => setConfirmKillId(proc.id)}
                                    className="rounded-md border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-2 py-0.5 text-[10px] text-[var(--env-prod)] hover:opacity-90"
                                  >
                                    Kill
                                  </button>
                                )
                              ) : (
                                <span className="text-[var(--text-muted)]">—</span>
                              )}
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
}
