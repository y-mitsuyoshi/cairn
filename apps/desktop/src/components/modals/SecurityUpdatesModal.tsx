import { useEffect, useState } from "react";

import { useI18n } from "../../i18n";
import {
  type AppSettings,
  type EffectiveSecurityPolicy,
  type UpdateChannel,
  type UpdateCheckStatus,
  isTauriRuntime,
} from "../../ipc/tauriClient";
import { buildLocalPreviewSecurityPolicy } from "../../store/sessionStore";
import { useToastStore } from "../../store/toastStore";
import { IconShield } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface SecurityUpdatesModalProps {
  open: boolean;
  policy: EffectiveSecurityPolicy | null;
  updateStatus: UpdateCheckStatus | null;
  appSettings?: AppSettings | undefined;
  errorMessage?: string | null | undefined;
  onClose: () => void;
  onCheckUpdates: () => Promise<UpdateCheckStatus | null>;
  onSaveUpdatePreferences?:
    | ((patch: {
        auto_check_updates?: boolean;
        update_channel?: UpdateChannel;
        update_feed_url?: string | null;
        skipped_update_version?: string | null;
      }) => Promise<{ ok: boolean; error?: string }>)
    | undefined;
}

export function SecurityUpdatesModal({
  open,
  policy,
  updateStatus,
  appSettings,
  errorMessage = null,
  onClose,
  onCheckUpdates,
  onSaveUpdatePreferences,
}: SecurityUpdatesModalProps) {
  const { t } = useI18n();
  const [checking, setChecking] = useState(false);
  const [autoCheck, setAutoCheck] = useState(appSettings?.auto_check_updates !== false);
  const [channel, setChannel] = useState<UpdateChannel>(
    appSettings?.update_channel === "beta" ? "beta" : "stable",
  );
  const [feedUrl, setFeedUrl] = useState(appSettings?.update_feed_url ?? "");
  const [prefError, setPrefError] = useState<string | null>(null);
  const [savingPrefs, setSavingPrefs] = useState(false);

  useEffect(() => {
    setAutoCheck(appSettings?.auto_check_updates !== false);
    setChannel(appSettings?.update_channel === "beta" ? "beta" : "stable");
    setFeedUrl(appSettings?.update_feed_url ?? "");
    setPrefError(null);
  }, [
    open,
    appSettings?.auto_check_updates,
    appSettings?.update_channel,
    appSettings?.update_feed_url,
  ]);

  const effectivePolicy: EffectiveSecurityPolicy | null =
    policy ?? (!isTauriRuntime() && appSettings ? buildLocalPreviewSecurityPolicy(appSettings) : null);

  const updaterLockedByAirGap = Boolean(effectivePolicy?.airGapped || appSettings?.air_gapped);
  const updaterLockedByEnterprise = Boolean(
    effectivePolicy?.managedByEnterprisePolicy && !effectivePolicy?.updaterEnabled,
  );
  const updaterLocked = updaterLockedByAirGap || updaterLockedByEnterprise;

  const handleCheck = async () => {
    setChecking(true);
    try {
      await onCheckUpdates();
    } finally {
      setChecking(false);
    }
  };

  const handleSavePreferences = async () => {
    if (!onSaveUpdatePreferences) return;
    setSavingPrefs(true);
    setPrefError(null);
    const res = await onSaveUpdatePreferences({
      auto_check_updates: autoCheck,
      update_channel: channel,
      update_feed_url: feedUrl.trim() || null,
    });
    setSavingPrefs(false);
    if (res.ok) {
      useToastStore.getState().pushToast(t("update.feedUrlSaved"), "success", 2200);
    } else if (res.error) {
      setPrefError(res.error);
    }
  };

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("modal.securityUpdates")}
      maxWidthClass="max-w-xl"
      ariaLabel="Security and Updates"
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

        {effectivePolicy === null ? (
          <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-4 text-center font-mono text-[var(--text-muted)]">
            {t("security.loadingPolicy")}
          </div>
        ) : (
          <div className="grid grid-cols-2 gap-2.5">
            <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] text-[var(--text-muted)]">
                {t("security.airGappedMode")}
              </div>
              <div className="mt-1 font-semibold text-[var(--text-primary)]">
                {effectivePolicy.airGapped ? t("security.enabledOffline") : t("security.disabled")}
              </div>
            </div>
            <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] text-[var(--text-muted)]">
                {t("security.policyLabel")}
              </div>
              <div className="mt-1 font-semibold text-[var(--text-primary)]">
                {effectivePolicy.managedByEnterprisePolicy
                  ? t("security.orgManaged")
                  : t("security.local")}
              </div>
            </div>
            <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] text-[var(--text-muted)]">
                {t("security.releaseSignatures")}
              </div>
              <div className="mt-1 font-semibold text-[var(--env-dev)]">
                {effectivePolicy.requireSignedVersion
                  ? t("security.required")
                  : t("security.optional")}
              </div>
            </div>
            <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[10px] text-[var(--text-muted)]">
                {t("security.telemetry")}
              </div>
              <div className="mt-1 font-semibold text-[var(--env-dev)]">
                {effectivePolicy.telemetryEnabled
                  ? t("security.enabled")
                  : t("security.zeroTelemetry")}
              </div>
            </div>
          </div>
        )}

        <div className="space-y-2.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3.5">
          <div className="flex items-center justify-between gap-2">
            <span className="inline-flex items-center gap-1.5 font-semibold text-[var(--text-primary)]">
              <IconShield size={14} className="text-[var(--accent)]" />
              {t("security.signedVerification")}
            </span>
            <button
              type="button"
              disabled={checking}
              onClick={() => void handleCheck()}
              className="rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
            >
              {checking ? t("update.checking") : t("update.checkForUpdates")}
            </button>
          </div>
          {updateStatus ? (
            <div className="space-y-1 font-mono text-[11px] text-[var(--text-secondary)]">
              <div>
                {t("security.currentVersion")} <strong>{updateStatus.currentVersion}</strong>
                {updateStatus.latestVersion ? (
                  <>
                    {" "}
                    · {t("security.latestVersion")} <strong>{updateStatus.latestVersion}</strong>
                  </>
                ) : null}
              </div>
              <div
                className={
                  updateStatus.allowed ? "text-[var(--env-dev)]" : "text-[var(--env-staging)]"
                }
              >
                {t("security.statusLabel")} {updateStatus.reason}
              </div>
            </div>
          ) : (
            <p className="text-[var(--text-muted)]">{t("security.checkOnlineHint")}</p>
          )}

          {appSettings && onSaveUpdatePreferences ? (
            <div className="mt-3 space-y-2.5 border-t border-[var(--border-subtle)] pt-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-[var(--text-primary)]">
                  <input
                    type="checkbox"
                    aria-label={t("update.autoCheckLabel")}
                    disabled={updaterLocked}
                    checked={!updaterLocked && autoCheck}
                    onChange={(e) => setAutoCheck(e.target.checked)}
                  />
                  <span>{t("update.autoCheckLabel")}</span>
                </label>
                {updaterLocked ? (
                  <span className="rounded bg-[var(--env-staging-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--env-staging)]">
                    {updaterLockedByEnterprise
                      ? t("update.enterpriseLocked")
                      : t("update.airGappedLocked")}
                  </span>
                ) : null}
              </div>

              <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
                <div>
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("update.channelLabel")}
                  </label>
                  <select
                    aria-label="Update channel"
                    disabled={updaterLocked}
                    value={channel}
                    onChange={(e) => setChannel(e.target.value as UpdateChannel)}
                    className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1.5 text-xs text-[var(--text-primary)] disabled:opacity-50"
                  >
                    <option value="stable">{t("update.channelStable")}</option>
                    <option value="beta">{t("update.channelBeta")}</option>
                  </select>
                </div>
                <div className="sm:col-span-2">
                  <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("update.feedUrlLabel")}
                  </label>
                  <div className="flex items-center gap-1.5">
                    <input
                      type="text"
                      aria-label="Update feed URL"
                      disabled={updaterLocked}
                      value={feedUrl}
                      onChange={(e) => setFeedUrl(e.target.value)}
                      placeholder="https://your-cairn-lp.workers.dev"
                      className="min-w-0 flex-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] disabled:opacity-50"
                    />
                    <button
                      type="button"
                      disabled={updaterLocked || savingPrefs}
                      onClick={() => void handleSavePreferences()}
                      className="shrink-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
                    >
                      {t("common.save")}
                    </button>
                  </div>
                </div>
              </div>

              {prefError ? (
                <div
                  role="alert"
                  className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-2.5 py-1.5 font-mono text-[11px] text-[var(--env-prod)]"
                >
                  {prefError}
                </div>
              ) : null}
            </div>
          ) : null}
        </div>
      </div>
    </ModalShell>
  );
}
