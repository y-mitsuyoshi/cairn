import { useI18n } from "../i18n";
import type { UpdateCheckStatus, UpdateProgressEvent } from "../ipc/tauriClient";
import { useToastStore } from "../store/toastStore";
import { IconClose, IconCopy, IconDownload, IconRefresh } from "./ui/Icons";

export type UpdateInstallState = "idle" | "downloading" | "verifying" | "ready" | "error";

export interface UpdateBannerProps {
  airGapped: boolean;
  updateStatus: UpdateCheckStatus | null;
  dismissed: boolean;
  skippedVersion?: string | null | undefined;
  installState: UpdateInstallState;
  progress: UpdateProgressEvent | null;
  installError?: string | null | undefined;
  onInstall: () => void;
  onRelaunch: () => void;
  onDismiss: () => void;
  onSkipVersion: (version: string) => void;
}

function isSafeHttpsUrl(raw: string | null | undefined): raw is string {
  if (!raw) return false;
  const trimmed = raw.trim();
  return trimmed.startsWith("https://") && !/\s/.test(trimmed);
}

export function UpdateBanner({
  airGapped,
  updateStatus,
  dismissed,
  skippedVersion = null,
  installState,
  progress,
  installError = null,
  onInstall,
  onRelaunch,
  onDismiss,
  onSkipVersion,
}: UpdateBannerProps) {
  const { t } = useI18n();

  if (airGapped || !updateStatus || !updateStatus.allowed || !updateStatus.updateAvailable) {
    return null;
  }

  const version = updateStatus.latestVersion?.trim() ?? "";
  if (!version) {
    return null;
  }

  const isBusyOrReady =
    installState === "downloading" || installState === "verifying" || installState === "ready";
  if (dismissed && !isBusyOrReady) {
    return null;
  }
  if (!isBusyOrReady && skippedVersion && skippedVersion === version) {
    return null;
  }

  const canAutoInstall = Boolean(updateStatus.canAutoInstall);
  const safeDownloadUrl = isSafeHttpsUrl(updateStatus.downloadUrl)
    ? updateStatus.downloadUrl
    : null;
  const safeNotesUrl = isSafeHttpsUrl(updateStatus.releaseNotesUrl)
    ? updateStatus.releaseNotesUrl
    : null;
  const sha256 = updateStatus.checksumSha256?.trim() || null;

  const copyText = (text: string, label: string) => {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(text).catch(() => undefined);
    }
    useToastStore.getState().pushToast(`${t("common.copied")}: ${label}`, "info", 2200);
  };

  const pct =
    typeof progress?.percent === "number"
      ? Math.max(0, Math.min(100, Math.round(progress.percent)))
      : null;

  return (
    <aside
      role="status"
      aria-live="polite"
      aria-label="Application update notification"
      className="fixed right-3 bottom-9 z-40 w-[348px] max-w-[calc(100vw-24px)] rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] p-3.5 text-xs text-[var(--text-primary)]"
      style={{ boxShadow: "var(--shadow-modal)" }}
    >
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <div className="flex items-center gap-1.5 font-semibold text-[var(--text-primary)]">
            {installState === "ready" ? (
              <IconRefresh size={13} className="shrink-0 text-[var(--accent)]" />
            ) : (
              <IconDownload size={13} className="shrink-0 text-[var(--accent)]" />
            )}
            <span className="truncate">
              {installState === "ready"
                ? t("update.readyTitle", { version })
                : t("update.availableTitle", { version })}
            </span>
          </div>
          {updateStatus.releaseNotes && installState !== "downloading" && (
            <p className="mt-1 line-clamp-3 text-[11px] leading-relaxed text-[var(--text-secondary)]">
              {updateStatus.releaseNotes}
            </p>
          )}
        </div>

        <button
          type="button"
          aria-label={t("common.close")}
          onClick={onDismiss}
          className="shrink-0 rounded-md p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        >
          <IconClose size={12} />
        </button>
      </div>

      {/* Download / Verification Progress */}
      {(installState === "downloading" || installState === "verifying") && (
        <div className="mt-2.5 space-y-1">
          <div className="flex items-center justify-between text-[11px] text-[var(--text-secondary)]">
            <span>
              {installState === "verifying"
                ? t("update.verifying")
                : pct !== null
                  ? t("update.downloading", { percent: pct })
                  : t("update.downloadingIndeterminate")}
            </span>
            {pct !== null && <span className="font-mono tabular-nums">{pct}%</span>}
          </div>
          <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-elevated)]">
            <div
              className="h-full rounded-full bg-[var(--accent)] transition-all"
              style={{ width: `${pct !== null ? pct : 45}%` }}
            />
          </div>
        </div>
      )}

      {/* Install Error */}
      {installError && (
        <div
          role="alert"
          className="mt-2 rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-2.5 py-1.5 font-mono text-[11px] text-[var(--env-prod)]"
        >
          {installError}
        </div>
      )}

      {/* Action Buttons */}
      <div className="mt-3 flex flex-wrap items-center gap-1.5">
        {canAutoInstall ? (
          installState === "ready" ? (
            <button
              type="button"
              onClick={onRelaunch}
              className="inline-flex items-center gap-1 rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
            >
              <IconRefresh size={11} />
              {t("update.restartNow")}
            </button>
          ) : (
            <button
              type="button"
              disabled={installState === "downloading" || installState === "verifying"}
              onClick={onInstall}
              className="inline-flex items-center gap-1 rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-50"
            >
              <IconDownload size={11} />
              {t("update.updateAndRestart")}
            </button>
          )
        ) : (
          <>
            {safeDownloadUrl && (
              <a
                href={safeDownloadUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="inline-flex items-center gap-1 rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
              >
                <IconDownload size={11} />
                {t("update.downloadVersion", { version })}
              </a>
            )}
            {safeDownloadUrl && (
              <button
                type="button"
                onClick={() => copyText(safeDownloadUrl, "URL")}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <IconCopy size={11} />
                {t("update.copyUrl")}
              </button>
            )}
            {sha256 && (
              <button
                type="button"
                onClick={() => copyText(sha256, "SHA-256")}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <IconCopy size={11} />
                {t("update.copySha256")}
              </button>
            )}
            {safeNotesUrl && (
              <a
                href={safeNotesUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                {t("update.releaseNotes")}
              </a>
            )}
          </>
        )}

        <div className="ml-auto flex items-center gap-1">
          <button
            type="button"
            onClick={onDismiss}
            className="rounded-lg px-2 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {t("update.later")}
          </button>
          {installState !== "ready" && (
            <button
              type="button"
              onClick={() => onSkipVersion(version)}
              className="rounded-lg px-2 py-1 text-[11px] text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {t("update.skipVersion")}
            </button>
          )}
        </div>
      </div>
    </aside>
  );
}
