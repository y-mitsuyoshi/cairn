import { useState } from "react";

import type {
  EffectiveSecurityPolicy,
  UpdateCheckStatus,
} from "../../ipc/tauriClient";
import { IconShield } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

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
  const [checking, setChecking] = useState(false);

  const handleCheck = async () => {
    setChecking(true);
    try {
      await onCheckUpdates();
    } finally {
      setChecking(false);
    }
  };

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title="Security Posture & Signed Updates"
      subtitle="Zero Telemetry, offline Air-Gapped controls, and cryptographic signature verification"
      maxWidthClass="max-w-xl"
      ariaLabel="Security Posture and Signed Updates"
    >
      <div className="space-y-4 p-4 text-xs">
        {errorMessage ? (
          <div
            role="alert"
            className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 font-mono text-xs text-[var(--env-prod)]"
          >
            {errorMessage}
          </div>
        ) : null}

        {policy === null ? (
          <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-4 text-center font-mono text-[var(--text-muted)]">
            Loading effective security policy...
          </div>
        ) : (
          <div className="grid grid-cols-2 gap-2.5">
            <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] text-[var(--text-muted)]">Air-Gapped Offline Mode</div>
              <div className="mt-1 font-semibold text-[var(--text-primary)]">
                {policy.airGapped ? "Enabled (Zero Outbound)" : "Disabled"}
              </div>
            </div>
            <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] text-[var(--text-muted)]">Enterprise Policy Lock</div>
              <div className="mt-1 font-semibold text-[var(--text-primary)]">
                {policy.managedByEnterprisePolicy ? "Managed (Locked)" : "Local User Control"}
              </div>
            </div>
            <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] text-[var(--text-muted)]">Signed Release Verification</div>
              <div className="mt-1 font-semibold text-[var(--env-dev)]">
                {policy.requireSignedVersion ? "Cryptographically Enforced" : "Relaxed"}
              </div>
            </div>
            <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] text-[var(--text-muted)]">Telemetry &amp; Analytics</div>
              <div className="mt-1 font-semibold text-[var(--env-dev)]">
                {policy.telemetryEnabled ? "Enabled" : "Zero Telemetry (Hard Disabled)"}
              </div>
            </div>
          </div>
        )}

        <div className="space-y-2.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3.5">
          <div className="flex items-center justify-between gap-2">
            <span className="inline-flex items-center gap-1.5 font-semibold text-[var(--text-primary)]">
              <IconShield size={14} className="text-[var(--accent)]" />
              Signed Update Verification
            </span>
            <button
              type="button"
              disabled={checking}
              onClick={() => void handleCheck()}
              className="rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
            >
              {checking ? "Checking..." : "Check for Updates"}
            </button>
          </div>
          {updateStatus ? (
            <div className="space-y-1 font-mono text-[11px] text-[var(--text-secondary)]">
              <div>
                Current Version: <strong>{updateStatus.currentVersion}</strong>
                {updateStatus.latestVersion ? (
                  <>
                    {" "}
                    · Latest: <strong>{updateStatus.latestVersion}</strong>
                  </>
                ) : null}
              </div>
              <div
                className={
                  updateStatus.allowed ? "text-[var(--env-dev)]" : "text-[var(--env-staging)]"
                }
              >
                Status: {updateStatus.reason}
              </div>
            </div>
          ) : (
            <p className="text-[var(--text-muted)]">
              Click &quot;Check for Updates&quot; to verify signed release status via the offline-safe
              updater policy.
            </p>
          )}
        </div>
      </div>
    </ModalShell>
  );
}
