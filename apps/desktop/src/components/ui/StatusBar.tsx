import { useI18n } from "../../i18n";
import type {
  EngineId,
  EnvironmentTag,
  UpdateCheckStatus,
  UpdateProgressEvent,
} from "../../ipc/tauriClient";
import { getEngineMeta } from "../../utils/engineCatalog";
import type { UpdateInstallState } from "../UpdateBanner";
import { IconKeyboard, IconLock, IconShield, IconTerminal } from "./Icons";
import { Kbd } from "./Kbd";

export interface StatusBarProps {
  connected: boolean;
  engine: EngineId;
  environment: EnvironmentTag;
  readOnly: boolean;
  serverVersion?: string | null | undefined;
  latencyMs?: number | null | undefined;
  airGapped: boolean;
  managedByEnterprisePolicy: boolean;
  rowCount?: number | null | undefined;
  elapsedMs?: number | null | undefined;
  consoleCount: number;
  consoleOpen: boolean;
  updateStatus?: UpdateCheckStatus | null | undefined;
  updateInstallState?: UpdateInstallState | undefined;
  updateProgress?: UpdateProgressEvent | null | undefined;
  skippedUpdateVersion?: string | null | undefined;
  onOpenUpdateBanner?: (() => void) | undefined;
  onRelaunchApp?: (() => void) | undefined;
  onPing?: (() => void) | undefined;
  onToggleConsole: () => void;
  onOpenShortcuts: () => void;
  onOpenPalette: () => void;
  uiZoomPercent?: number | undefined;
  onZoomIn?: (() => void) | undefined;
  onZoomOut?: (() => void) | undefined;
  onResetZoom?: (() => void) | undefined;
}

export function StatusBar({
  connected,
  engine,
  environment,
  readOnly,
  serverVersion,
  latencyMs,
  airGapped,
  managedByEnterprisePolicy,
  rowCount,
  elapsedMs,
  consoleCount,
  consoleOpen,
  updateStatus,
  updateInstallState = "idle",
  updateProgress,
  skippedUpdateVersion,
  onOpenUpdateBanner,
  onRelaunchApp,
  onPing,
  onToggleConsole,
  onOpenShortcuts,
  onOpenPalette,
  uiZoomPercent = 100,
  onZoomIn,
  onZoomOut,
  onResetZoom,
}: StatusBarProps) {
  const { t } = useI18n();
  const engineMeta = getEngineMeta(engine);
  const dotColor = !connected
    ? "var(--text-muted)"
    : environment === "production"
      ? "var(--env-prod)"
      : environment === "staging"
        ? "var(--env-staging)"
        : "var(--env-dev)";

  return (
    <footer className="flex h-7 shrink-0 items-center justify-between gap-3 border-t border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 text-[11px] text-[var(--text-secondary)] select-none">
      {/* Left: Connection Health & Security Posture */}
      <div className="flex min-w-0 items-center gap-2.5">
        <button
          type="button"
          onClick={connected ? onPing : undefined}
          disabled={!connected || !onPing}
          title={connected ? t("header.pingNow") : t("status.disconnected")}
          className="inline-flex min-w-0 items-center gap-1.5 rounded px-1 py-0.5 hover:bg-[var(--bg-hover)] disabled:hover:bg-transparent"
        >
          <span
            className="h-2 w-2 shrink-0 rounded-full"
            style={{ backgroundColor: dotColor }}
          />
          <span className="truncate font-medium text-[var(--text-primary)]">
            {connected ? engineMeta.label : t("status.disconnected")}
          </span>
          {connected && serverVersion && (
            <span className="hidden truncate text-[var(--text-muted)] md:inline">
              · {serverVersion}
            </span>
          )}
          {connected && typeof latencyMs === "number" && (
            <span className="tabular-nums text-[var(--text-muted)]">· {latencyMs}ms</span>
          )}
        </button>

        {connected && readOnly && (
          <span className="inline-flex items-center gap-1 rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--text-secondary)]">
            <IconLock size={10} />
            {t("header.readOnly")}
          </span>
        )}

        {airGapped && (
          <span className="inline-flex items-center gap-1 rounded bg-[var(--env-staging-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--env-staging)]">
            <IconShield size={10} />
            {managedByEnterprisePolicy ? t("header.enterprisePolicy") : t("header.airGapped")}
          </span>
        )}
      </div>

      {/* Right: Query Telemetry, Update Pill, Activity Console & Shortcuts */}
      <div className="flex shrink-0 items-center gap-2">
        {!airGapped && updateInstallState === "ready" ? (
          <button
            type="button"
            onClick={onRelaunchApp}
            className="inline-flex items-center gap-1 rounded bg-[var(--accent-solid)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
          >
            ↻ {t("update.readyRestart")}
          </button>
        ) : !airGapped &&
          (updateInstallState === "downloading" || updateInstallState === "verifying") ? (
          <button
            type="button"
            onClick={onOpenUpdateBanner}
            className="inline-flex items-center gap-1 rounded bg-[var(--accent-soft)] px-1.5 py-0.5 font-mono text-[10px] font-medium tabular-nums text-[var(--accent)] hover:opacity-90"
          >
            ↓{" "}
            {updateInstallState === "verifying"
              ? t("update.verifying")
              : typeof updateProgress?.percent === "number"
                ? t("update.downloading", { percent: Math.round(updateProgress.percent) })
                : t("update.downloadingIndeterminate")}
          </button>
        ) : !airGapped &&
          updateStatus?.allowed &&
          updateStatus.updateAvailable &&
          updateStatus.latestVersion &&
          updateStatus.latestVersion !== skippedUpdateVersion ? (
          <button
            type="button"
            onClick={onOpenUpdateBanner}
            title={t("update.availableTitle", { version: updateStatus.latestVersion })}
            className="inline-flex items-center gap-1 rounded border border-[var(--accent)]/40 bg-[var(--accent-soft)] px-1.5 py-0.5 font-mono text-[10px] font-medium text-[var(--accent)] hover:opacity-90"
          >
            ↑ {t("update.statusBadge", { version: updateStatus.latestVersion })}
          </button>
        ) : null}

        {typeof rowCount === "number" && (
          <span className="hidden tabular-nums text-[var(--text-muted)] sm:inline">
            {t("status.rows", { count: rowCount.toLocaleString() })}
            {typeof elapsedMs === "number" ? ` · ${elapsedMs}ms` : ""}
          </span>
        )}

        <button
          type="button"
          onClick={onToggleConsole}
          className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 transition ${
            consoleOpen
              ? "bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
              : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          }`}
        >
          <IconTerminal size={12} />
          <span>{t("status.console")}</span>
          {consoleCount > 0 && (
            <span className="tabular-nums rounded-full bg-[var(--bg-elevated)] px-1 text-[10px]">
              {consoleCount}
            </span>
          )}
        </button>

        {onZoomOut && onZoomIn && onResetZoom && (
          <div
            className="inline-flex items-center rounded border border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70"
            role="group"
            aria-label={t("status.zoomGroup")}
          >
            <button
              type="button"
              onClick={onZoomOut}
              disabled={uiZoomPercent <= 75}
              aria-label={t("status.zoomOut")}
              title={t("status.zoomOut")}
              className="px-1.5 py-0.5 text-[10px] font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
            >
              A−
            </button>
            <button
              type="button"
              onClick={onResetZoom}
              aria-label={t("status.zoomReset")}
              title={t("status.zoomReset")}
              className={`border-x border-[var(--border-subtle)] px-1.5 py-0.5 font-mono text-[10px] tabular-nums hover:bg-[var(--bg-hover)] ${
                uiZoomPercent !== 100
                  ? "font-semibold text-[var(--accent)]"
                  : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              }`}
            >
              {uiZoomPercent}%
            </button>
            <button
              type="button"
              onClick={onZoomIn}
              disabled={uiZoomPercent >= 175}
              aria-label={t("status.zoomIn")}
              title={t("status.zoomIn")}
              className="px-1.5 py-0.5 text-[10px] font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
            >
              A+
            </button>
          </div>
        )}

        <button
          type="button"
          onClick={onOpenPalette}
          className="hidden items-center gap-1 rounded px-1.5 py-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] md:inline-flex"
        >
          <Kbd shortcut="Mod+K" />
        </button>

        <button
          type="button"
          onClick={onOpenShortcuts}
          aria-label={t("status.shortcuts")}
          title={t("shortcuts.title")}
          className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        >
          <IconKeyboard size={12} />
          <span className="hidden sm:inline">?</span>
        </button>
      </div>
    </footer>
  );
}
