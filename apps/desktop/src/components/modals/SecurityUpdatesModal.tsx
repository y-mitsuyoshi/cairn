import { useEffect, useRef, useState } from "react";

import type {
  EffectiveSecurityPolicy,
  UpdateCheckStatus,
} from "../../ipc/tauriClient";

export interface SecurityUpdatesModalProps {
  open: boolean;
  policy: EffectiveSecurityPolicy | null;
  updateStatus: UpdateCheckStatus | null;
  errorMessage?: string | null | undefined;
  onClose: () => void;
  onCheckUpdates: () => Promise<UpdateCheckStatus | null>;
}

export function SecurityUpdatesModal({
  open,
  policy,
  updateStatus,
  errorMessage = null,
  onClose,
  onCheckUpdates,
}: SecurityUpdatesModalProps) {
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const [checking, setChecking] = useState(false);

  useEffect(() => {
    if (open) {
      previouslyFocusedRef.current =
        document.activeElement instanceof HTMLElement ? document.activeElement : null;
    } else if (previouslyFocusedRef.current) {
      previouslyFocusedRef.current.focus();
      previouslyFocusedRef.current = null;
    }
  }, [open]);

  if (!open) {
    return null;
  }

  const handleCheck = async () => {
    setChecking(true);
    try {
      await onCheckUpdates();
    } finally {
      setChecking(false);
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Security Posture and Signed Updates"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/40 p-6 backdrop-blur-xs dark:bg-slate-950/75"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onClose();
        } else if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'button:not([disabled])',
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
        className="flex w-full max-w-xl flex-col overflow-hidden rounded-lg border border-slate-300 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-slate-200 px-4 py-3 dark:border-slate-800">
          <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
            Security Posture &amp; Signed Updates
          </h2>
          <button
            type="button"
            onClick={onClose}
            className="rounded border border-slate-300 px-2 py-0.5 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            Close
          </button>
        </div>

        <div className="space-y-4 p-4 text-xs">
          {errorMessage ? (
            <div
              role="alert"
              className="rounded border border-red-500/40 bg-red-50 px-3 py-2 font-mono text-xs text-red-800 dark:bg-red-950/40 dark:text-red-200"
            >
              {errorMessage}
            </div>
          ) : null}

          {/* Security Policy Invariants */}
          {policy === null ? (
            <div className="rounded border border-slate-200 bg-slate-50 p-3 text-center font-mono text-slate-500 dark:border-slate-800 dark:bg-slate-950/60">
              Loading effective security policy...
            </div>
          ) : (
            <div className="grid grid-cols-2 gap-2 font-mono">
              <div className="rounded border border-slate-200 bg-slate-50 p-2.5 dark:border-slate-800 dark:bg-slate-950/60">
                <div className="text-[10px] text-slate-500">Air-Gapped Offline Mode</div>
                <div className="mt-0.5 font-semibold text-slate-900 dark:text-slate-100">
                  {policy.airGapped ? "ENABLED (Zero Outbound)" : "Disabled"}
                </div>
              </div>
              <div className="rounded border border-slate-200 bg-slate-50 p-2.5 dark:border-slate-800 dark:bg-slate-950/60">
                <div className="text-[10px] text-slate-500">Enterprise Policy Lock</div>
                <div className="mt-0.5 font-semibold text-slate-900 dark:text-slate-100">
                  {policy.managedByEnterprisePolicy ? "Managed (Locked)" : "Local User Control"}
                </div>
              </div>
              <div className="rounded border border-slate-200 bg-slate-50 p-2.5 dark:border-slate-800 dark:bg-slate-950/60">
                <div className="text-[10px] text-slate-500">Signed Release Verification</div>
                <div className="mt-0.5 font-semibold text-emerald-700 dark:text-emerald-300">
                  {policy.requireSignedVersion
                    ? "Enforced (requireSignedVersion)"
                    : "Relaxed"}
                </div>
              </div>
              <div className="rounded border border-slate-200 bg-slate-50 p-2.5 dark:border-slate-800 dark:bg-slate-950/60">
                <div className="text-[10px] text-slate-500">Telemetry / Analytics</div>
                <div className="mt-0.5 font-semibold text-emerald-700 dark:text-emerald-300">
                  {policy.telemetryEnabled ? "Enabled" : "Zero Telemetry (Hard Disabled)"}
                </div>
              </div>
            </div>
          )}

          {/* Signed Updater Section */}
          <div className="space-y-2 rounded border border-slate-200 bg-slate-50 p-3 dark:border-slate-800 dark:bg-slate-950/60">
            <div className="flex items-center justify-between">
              <span className="font-semibold text-slate-900 dark:text-slate-100">
                Signed Update Verification
              </span>
              <button
                type="button"
                disabled={checking}
                onClick={() => void handleCheck()}
                className="rounded bg-emerald-600 px-3 py-1 font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
              >
                {checking ? "Checking..." : "Check for Updates"}
              </button>
            </div>
            {updateStatus ? (
              <div className="space-y-1 font-mono text-[11px] text-slate-700 dark:text-slate-300">
                <div>
                  Current Version: <strong>{updateStatus.currentVersion}</strong>
                  {updateStatus.latestVersion ? (
                    <> · Latest: <strong>{updateStatus.latestVersion}</strong></>
                  ) : null}
                </div>
                <div
                  className={
                    updateStatus.allowed
                      ? "text-emerald-700 dark:text-emerald-300"
                      : "text-amber-700 dark:text-amber-300"
                  }
                >
                  Status: {updateStatus.reason}
                </div>
              </div>
            ) : (
              <p className="text-slate-500">
                Click &quot;Check for Updates&quot; to verify signed release status via the offline-safe
                updater policy.
              </p>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
