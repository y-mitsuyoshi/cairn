import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../../i18n";
import {
  type ConnectionConfig,
  type EnvironmentTag,
  type McpClientConfigs,
  type McpIpcClient,
  type McpStatusResponse,
  getMcpClientConfigs,
  getMcpStatus,
  regenerateMcpToken,
  startMcpHttpServer,
  stopMcpHttpServer,
  updateMcpConfig,
} from "../../ipc/tauriClient";
import { useToastStore } from "../../store/toastStore";
import { getEngineMeta } from "../../utils/engineCatalog";
import {
  IconCheck,
  IconChevronDown,
  IconChevronRight,
  IconCopy,
  IconLock,
  IconPlay,
  IconRefresh,
  IconShield,
  IconStop,
  IconTerminal,
} from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export type McpConfigTab = "standard_json" | "cli" | "streamable_http";

export interface McpServerModalProps {
  open: boolean;
  profiles: ConnectionConfig[];
  onClose: () => void;
  client?: McpIpcClient | undefined;
}

const DEFAULT_MCP_CLIENT: McpIpcClient = {
  getMcpStatus,
  startMcpHttpServer,
  stopMcpHttpServer,
  regenerateMcpToken,
  updateMcpConfig,
  getMcpClientConfigs,
};

function extractErrorMessage(err: unknown): string {
  if (err instanceof Error && err.message) return err.message;
  if (typeof err === "object" && err !== null && "message" in err) {
    const msg = (err as { message?: unknown }).message;
    if (typeof msg === "string" && msg.trim()) return msg;
  }
  return String(err ?? "Unexpected MCP error");
}

function formatAuditTime(timestampUtc: string): string {
  const idx = timestampUtc.indexOf("T");
  if (idx !== -1) {
    return timestampUtc.slice(idx + 1, idx + 9);
  }
  return timestampUtc;
}

export function McpServerModal({
  open,
  profiles,
  onClose,
  client = DEFAULT_MCP_CLIENT,
}: McpServerModalProps) {
  const { t } = useI18n();
  const [status, setStatus] = useState<McpStatusResponse | null>(null);
  const [configs, setConfigs] = useState<McpClientConfigs | null>(null);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [portInput, setPortInput] = useState("47321");
  const [freshBearerToken, setFreshBearerToken] = useState<string | null>(null);
  const [configTab, setConfigTab] = useState<McpConfigTab>("standard_json");
  const [auditExpanded, setAuditExpanded] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  const markCopied = useCallback((key: string) => {
    setCopiedKey(key);
    if (copyTimerRef.current !== null) {
      clearTimeout(copyTimerRef.current);
    }
    copyTimerRef.current = setTimeout(() => {
      setCopiedKey((prev) => (prev === key ? null : prev));
      copyTimerRef.current = null;
    }, 1800);
  }, []);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const refreshState = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [nextStatus, nextConfigs] = await Promise.all([
        client.getMcpStatus(),
        client.getMcpClientConfigs(),
      ]);
      setStatus(nextStatus);
      setConfigs(nextConfigs);
      setPortInput(String(nextStatus.port));
      if (!nextStatus.running) {
        setFreshBearerToken(null);
      }
    } catch (err) {
      setError(extractErrorMessage(err));
    } finally {
      setLoading(false);
    }
  }, [client]);

  useEffect(() => {
    if (!open) return;
    let active = true;
    setLoading(true);
    setError(null);
    void Promise.all([client.getMcpStatus(), client.getMcpClientConfigs()])
      .then(([nextStatus, nextConfigs]) => {
        if (!active) return;
        setStatus(nextStatus);
        setConfigs(nextConfigs);
        setPortInput(String(nextStatus.port));
        if (!nextStatus.running) {
          setFreshBearerToken(null);
        }
      })
      .catch((err: unknown) => {
        if (!active) return;
        setError(extractErrorMessage(err));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [open, client]);

  const copyToClipboard = useCallback(
    async (text: string, key: string, toastMessage?: string) => {
      if (!text) return;
      try {
        if (typeof navigator === "undefined" || !navigator.clipboard?.writeText) {
          throw new Error(t("common.copyFailed"));
        }
        await navigator.clipboard.writeText(text);
        markCopied(key);
        if (toastMessage) {
          useToastStore.getState().pushToast(toastMessage, "success", 2200);
        }
      } catch (err) {
        const msg = extractErrorMessage(err);
        setError(msg);
        useToastStore.getState().pushToast(t("common.copyFailed"), "error", 3000);
      }
    },
    [markCopied, t],
  );

  const parseValidPort = (raw: string, fallback: number): number => {
    const parsed = Number.parseInt(raw.trim(), 10);
    if (!Number.isFinite(parsed) || parsed < 1024 || parsed > 65535) {
      return fallback;
    }
    return parsed;
  };

  const handleToggleServer = async () => {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      if (status?.running) {
        const nextStatus = await client.stopMcpHttpServer();
        setStatus(nextStatus);
        setFreshBearerToken(null);
      } else {
        const desiredPort = parseValidPort(portInput, status?.port ?? 47321);
        const started = await client.startMcpHttpServer({
          port: desiredPort,
          allowedProfileIds: status?.allowedProfileIds,
          includeProductionProfiles: status?.includeProductionProfiles,
          maxRows: status?.maxRows,
        });
        setStatus(started.status);
        setPortInput(String(started.status.port));
        setFreshBearerToken(started.bearerToken);
      }
      const nextConfigs = await client.getMcpClientConfigs();
      setConfigs(nextConfigs);
    } catch (err) {
      setError(extractErrorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const handleRotateToken = async () => {
    if (busy || !status?.running) return;
    setBusy(true);
    setError(null);
    try {
      const rotated = await client.regenerateMcpToken();
      setStatus(rotated.status);
      setFreshBearerToken(rotated.bearerToken);
      useToastStore.getState().pushToast(t("mcp.tokenRotated"), "success", 2200);
    } catch (err) {
      setError(extractErrorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const handleCommitPort = async () => {
    if (!status || status.running || busy) return;
    const nextPort = parseValidPort(portInput, status.port);
    setPortInput(String(nextPort));
    if (nextPort === status.port) return;
    setBusy(true);
    setError(null);
    try {
      const nextStatus = await client.updateMcpConfig({ port: nextPort });
      setStatus(nextStatus);
      const nextConfigs = await client.getMcpClientConfigs();
      setConfigs(nextConfigs);
    } catch (err) {
      setError(extractErrorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const handleToggleAllowProduction = async (allow: boolean) => {
    if (!status || busy) return;
    setBusy(true);
    setError(null);
    try {
      const prodIds = new Set(
        profiles.filter((p) => p.environment === "production").map((p) => p.profile_id),
      );
      const nextAllowed = allow
        ? status.allowedProfileIds
        : status.allowedProfileIds.filter((id) => !prodIds.has(id));
      const nextStatus = await client.updateMcpConfig({
        includeProductionProfiles: allow,
        allowedProfileIds: nextAllowed,
      });
      setStatus(nextStatus);
    } catch (err) {
      setError(extractErrorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const handleToggleProfile = async (profile: ConnectionConfig, checked: boolean) => {
    if (!status || busy) return;
    if (profile.environment === "production" && !status.includeProductionProfiles) {
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const set = new Set(status.allowedProfileIds);
      if (checked) {
        set.add(profile.profile_id);
      } else {
        set.delete(profile.profile_id);
      }
      const nextStatus = await client.updateMcpConfig({
        allowedProfileIds: Array.from(set),
      });
      setStatus(nextStatus);
    } catch (err) {
      setError(extractErrorMessage(err));
    } finally {
      setBusy(false);
    }
  };

  const includeProduction = Boolean(status?.includeProductionProfiles);
  const allowedSet = useMemo(
    () => new Set(status?.allowedProfileIds ?? []),
    [status?.allowedProfileIds],
  );
  const hasProductionProfiles = useMemo(
    () => profiles.some((p) => p.environment === "production"),
    [profiles],
  );

  const activeSnippet = useMemo(() => {
    if (!configs) return "";
    if (configTab === "standard_json") return configs.standardJsonConfig;
    if (configTab === "cli") return configs.cliCommand;
    return configs.streamableHttpConfig;
  }, [configTab, configs]);

  const activeTabHint = useMemo(() => {
    if (configTab === "standard_json") return t("mcp.tabStandardJsonHint");
    if (configTab === "cli") return t("mcp.tabCliHint");
    return t("mcp.tabStreamableHttpHint");
  }, [configTab, t]);

  const envLabel = (env: EnvironmentTag): string => {
    if (env === "production") return t("mcp.envProduction");
    if (env === "staging") return t("mcp.envStaging");
    return t("mcp.envDevelopment");
  };

  const envPillClass = (env: EnvironmentTag): string => {
    if (env === "production") {
      return "bg-[var(--env-prod-soft)] text-[var(--env-prod)]";
    }
    if (env === "staging") {
      return "bg-[var(--env-staging-soft)] text-[var(--env-staging)]";
    }
    return "bg-[var(--env-dev-soft)] text-[var(--env-dev)]";
  };

  const auditEntries = status?.auditLog ?? [];
  const running = Boolean(status?.running);
  const endpointUrl = status?.endpointUrl ?? `http://127.0.0.1:${portInput || "47321"}/mcp`;
  const tokenDisplay = freshBearerToken
    ? `${freshBearerToken.slice(0, 6)}••••••••${freshBearerToken.slice(-4)}`
    : status?.tokenMasked ?? null;

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("mcp.title")}
      subtitle={t("mcp.subtitle")}
      maxWidthClass="max-w-2xl"
      ariaLabel={t("mcp.title")}
      footer={
        <div className="flex w-full items-center justify-between gap-2 text-[11px] text-[var(--text-muted)]">
          <span className="truncate font-mono">
            {status?.binaryPath ?? configs?.binaryPath ?? "cairn"} --mcp-stdio
          </span>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
          >
            {t("common.close")}
          </button>
        </div>
      }
    >
      <div className="space-y-4 p-4 text-xs">
        {error ? (
          <div
            role="alert"
            className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 font-mono text-xs text-[var(--env-prod)]"
          >
            {error}
          </div>
        ) : null}

        {/* 1. Status & Transport Card */}
        <section
          data-testid="mcp-transport-card"
          className="space-y-3 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3.5"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-1.5">
              <span
                data-testid="mcp-pill-readonly"
                className="inline-flex items-center gap-1 rounded-md border border-[var(--env-dev)]/35 bg-[var(--env-dev-soft)] px-2 py-0.5 text-[11px] font-semibold text-[var(--env-dev)]"
              >
                <IconLock size={11} />
                {t("mcp.readOnlyPill")}
              </span>
              <span
                data-testid="mcp-pill-local-only"
                className="inline-flex items-center gap-1 rounded-md border border-[var(--status-info)]/35 bg-[var(--status-info-soft)] px-2 py-0.5 text-[11px] font-semibold text-[var(--status-info)]"
              >
                <IconShield size={11} />
                {t("mcp.localOnlyPill")}
              </span>
              <span
                data-testid="mcp-server-status-pill"
                className={`inline-flex items-center gap-1.5 rounded-md px-2 py-0.5 text-[11px] font-medium ${
                  running
                    ? "bg-[var(--env-dev-soft)] text-[var(--env-dev)]"
                    : "bg-[var(--bg-elevated)] text-[var(--text-muted)]"
                }`}
              >
                <span
                  className={`h-1.5 w-1.5 rounded-full ${
                    running ? "bg-[var(--env-dev)]" : "bg-[var(--text-muted)]"
                  }`}
                />
                {running ? t("mcp.statusRunning") : t("mcp.statusStopped")}
              </span>
            </div>

            <button
              type="button"
              data-testid="mcp-toggle-server-btn"
              disabled={busy || loading}
              onClick={() => void handleToggleServer()}
              className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold transition disabled:opacity-45 ${
                running
                  ? "border border-[var(--env-prod)]/45 bg-[var(--env-prod-soft)] text-[var(--env-prod)] hover:opacity-90"
                  : "bg-[var(--accent-solid)] text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
              }`}
            >
              {running ? <IconStop size={12} /> : <IconPlay size={12} />}
              <span>{running ? t("mcp.stopServer") : t("mcp.startServer")}</span>
            </button>
          </div>

          <div className="space-y-0.5">
            <div className="font-semibold text-[var(--text-primary)]">
              {t("mcp.transportTitle")}
            </div>
            <p className="text-[11px] text-[var(--text-secondary)]">{t("mcp.transportHint")}</p>
          </div>

          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-12">
            <div className="sm:col-span-3">
              <label
                htmlFor="mcp-port-input"
                className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]"
              >
                {t("mcp.portLabel")}
              </label>
              <input
                id="mcp-port-input"
                data-testid="mcp-port-input"
                type="number"
                min={1024}
                max={65535}
                disabled={running || busy}
                value={portInput}
                onChange={(e) => setPortInput(e.target.value)}
                onBlur={() => void handleCommitPort()}
                className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] disabled:opacity-60"
              />
            </div>

            <div className="sm:col-span-9">
              <div className="mb-1 text-[11px] font-medium text-[var(--text-secondary)]">
                {t("mcp.endpointLabel")}
              </div>
              <div className="flex items-center gap-1.5">
                <code
                  data-testid="mcp-endpoint-url"
                  className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-[11px] text-[var(--text-primary)]"
                >
                  {endpointUrl}
                </code>
                <button
                  type="button"
                  data-testid="mcp-copy-endpoint-btn"
                  onClick={() => void copyToClipboard(endpointUrl, "endpoint")}
                  className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                >
                  {copiedKey === "endpoint" ? <IconCheck size={12} /> : <IconCopy size={12} />}
                  <span>{copiedKey === "endpoint" ? t("common.copied") : t("common.copy")}</span>
                </button>
              </div>
            </div>
          </div>

          <div className="space-y-1.5 border-t border-[var(--border-subtle)] pt-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-[11px] font-medium text-[var(--text-secondary)]">
                {t("mcp.bearerTokenLabel")}
              </span>
              <span className="text-[10px] text-[var(--text-muted)]">
                {t("mcp.tokenFreshHint")}
              </span>
            </div>

            <div className="flex flex-wrap items-center gap-1.5">
              <code
                data-testid="mcp-token-display"
                className="min-w-[180px] flex-1 truncate rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-[11px] text-[var(--text-primary)]"
              >
                {tokenDisplay ?? t("mcp.tokenNotActive")}
              </code>
              <button
                type="button"
                data-testid="mcp-copy-token-btn"
                disabled={!freshBearerToken}
                onClick={() => {
                  if (freshBearerToken) {
                    void copyToClipboard(freshBearerToken, "token", t("mcp.tokenCopied"));
                  }
                }}
                className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-45"
              >
                {copiedKey === "token" ? <IconCheck size={12} /> : <IconCopy size={12} />}
                <span>{copiedKey === "token" ? t("common.copied") : t("mcp.copyToken")}</span>
              </button>
              <button
                type="button"
                data-testid="mcp-rotate-token-btn"
                disabled={!running || busy}
                onClick={() => void handleRotateToken()}
                className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-45"
              >
                <IconRefresh size={12} />
                <span>{t("mcp.rotateToken")}</span>
              </button>
            </div>
          </div>
        </section>

        {/* 2. Profile Allowlist */}
        <section
          data-testid="mcp-profiles-card"
          className="space-y-2.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3.5"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="font-semibold text-[var(--text-primary)]">
              {t("mcp.profilesTitle")}
            </span>
            <label className="inline-flex cursor-pointer items-center gap-2 text-[11px] font-medium text-[var(--text-primary)]">
              <input
                type="checkbox"
                data-testid="mcp-allow-production-checkbox"
                disabled={busy || loading || !status}
                checked={includeProduction}
                onChange={(e) => void handleToggleAllowProduction(e.target.checked)}
              />
              <span>{t("mcp.allowProductionLabel")}</span>
            </label>
          </div>

          {hasProductionProfiles && !includeProduction ? (
            <p className="text-[11px] text-[var(--text-muted)]">
              {t("mcp.productionExcludedHint")}
            </p>
          ) : null}

          {profiles.length === 0 ? (
            <div className="rounded-lg border border-dashed border-[var(--border-subtle)] px-3 py-3 text-center text-[11px] text-[var(--text-muted)]">
              {t("mcp.noProfiles")}
            </div>
          ) : (
            <div className="max-h-40 space-y-1 overflow-y-auto pr-0.5">
              {profiles.map((prof) => {
                const isProd = prof.environment === "production";
                const blockedByDefault = isProd && !includeProduction;
                const isChecked = !blockedByDefault && allowedSet.has(prof.profile_id);
                const meta = getEngineMeta(prof.engine);

                return (
                  <label
                    key={prof.profile_id}
                    data-testid={`mcp-profile-row-${prof.profile_id}`}
                    className={`flex items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5 transition ${
                      blockedByDefault
                        ? "cursor-not-allowed border-[var(--border-subtle)] bg-[var(--bg-surface)]/45 opacity-60"
                        : "cursor-pointer border-[var(--border-subtle)] bg-[var(--bg-surface)] hover:border-[var(--border-strong)]"
                    }`}
                  >
                    <span className="flex min-w-0 items-center gap-2">
                      <input
                        type="checkbox"
                        data-testid={`mcp-profile-checkbox-${prof.profile_id}`}
                        disabled={busy || loading || blockedByDefault}
                        checked={isChecked}
                        onChange={(e) => void handleToggleProfile(prof, e.target.checked)}
                      />
                      <span className="truncate font-medium text-[var(--text-primary)]">
                        {prof.name}
                      </span>
                      <span className="shrink-0 font-mono text-[10px] text-[var(--text-muted)]">
                        {meta.shortLabel}
                      </span>
                    </span>
                    <span
                      className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] font-semibold ${envPillClass(
                        prof.environment,
                      )}`}
                    >
                      {envLabel(prof.environment)}
                    </span>
                  </label>
                );
              })}
            </div>
          )}
        </section>

        {/* 3. Open-Standard Client Config Snippets */}
        <section
          data-testid="mcp-configs-card"
          className="space-y-2.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3.5"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="inline-flex items-center gap-1.5 font-semibold text-[var(--text-primary)]">
              <IconTerminal size={13} className="text-[var(--accent)]" />
              {t("mcp.configsTitle")}
            </span>

            <div
              role="tablist"
              aria-label={t("mcp.configsTitle")}
              className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[11px]"
            >
              {(
                [
                  ["standard_json", "mcp.tabStandardJson", "mcp-tab-standard-json"],
                  ["cli", "mcp.tabCli", "mcp-tab-cli"],
                  ["streamable_http", "mcp.tabStreamableHttp", "mcp-tab-streamable-http"],
                ] as const
              ).map(([tabId, labelKey, testId]) => (
                <button
                  key={tabId}
                  type="button"
                  role="tab"
                  data-testid={testId}
                  aria-selected={configTab === tabId}
                  onClick={() => setConfigTab(tabId)}
                  className={`rounded-md px-2 py-1 font-medium transition ${
                    configTab === tabId
                      ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                      : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  {t(labelKey)}
                </button>
              ))}
            </div>
          </div>

          <p className="text-[11px] text-[var(--text-secondary)]">{activeTabHint}</p>

          <div className="relative overflow-hidden rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
            <button
              type="button"
              data-testid="mcp-copy-snippet-btn"
              disabled={!activeSnippet}
              onClick={() => void copyToClipboard(activeSnippet, "snippet")}
              className="absolute top-2 right-2 inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 py-1 text-[10px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-45"
            >
              {copiedKey === "snippet" ? <IconCheck size={11} /> : <IconCopy size={11} />}
              <span>{copiedKey === "snippet" ? t("common.copied") : t("common.copy")}</span>
            </button>
            <pre
              data-testid="mcp-config-snippet"
              className="max-h-44 overflow-auto p-3 pr-20 font-mono text-[11px] leading-relaxed text-[var(--text-primary)]"
            >
              {activeSnippet || t("common.loading")}
            </pre>
          </div>
        </section>

        {/* 4. Collapsible Audit Log */}
        <section
          data-testid="mcp-audit-card"
          className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)]"
        >
          <div className="flex items-center justify-between gap-2 px-3.5 py-2.5">
            <button
              type="button"
              data-testid="mcp-audit-toggle"
              aria-expanded={auditExpanded}
              onClick={() => setAuditExpanded((prev) => !prev)}
              className="inline-flex items-center gap-1.5 text-left font-semibold text-[var(--text-primary)] hover:text-[var(--accent)]"
            >
              {auditExpanded ? <IconChevronDown size={13} /> : <IconChevronRight size={13} />}
              <span>{t("mcp.auditTitle", { count: auditEntries.length })}</span>
            </button>
            <button
              type="button"
              data-testid="mcp-refresh-btn"
              disabled={loading}
              onClick={() => void refreshState()}
              className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-45"
            >
              <IconRefresh size={11} />
              <span>{t("mcp.refresh")}</span>
            </button>
          </div>

          {auditExpanded ? (
            <div className="border-t border-[var(--border-subtle)] px-3.5 py-2.5">
              {auditEntries.length === 0 ? (
                <div className="py-2 text-center text-[11px] text-[var(--text-muted)]">
                  {t("mcp.auditEmpty")}
                </div>
              ) : (
                <div className="max-h-48 overflow-auto">
                  <table className="w-full border-collapse text-left text-[11px]">
                    <thead>
                      <tr className="border-b border-[var(--border-subtle)] text-[10px] text-[var(--text-muted)] uppercase">
                        <th className="py-1 pr-2 font-medium">{t("mcp.auditColTime")}</th>
                        <th className="py-1 pr-2 font-medium">{t("mcp.auditColTool")}</th>
                        <th className="py-1 pr-2 font-medium">{t("mcp.auditColProfile")}</th>
                        <th className="py-1 pr-2 font-medium">{t("mcp.auditColStatus")}</th>
                        <th className="py-1 text-right font-medium">{t("mcp.auditColDuration")}</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-[var(--border-subtle)]/60 font-mono">
                      {auditEntries.map((entry) => {
                        const statusClass =
                          entry.status === "ok"
                            ? "bg-[var(--env-dev-soft)] text-[var(--env-dev)]"
                            : entry.status === "denied"
                              ? "bg-[var(--env-staging-soft)] text-[var(--env-staging)]"
                              : "bg-[var(--env-prod-soft)] text-[var(--env-prod)]";
                        return (
                          <tr key={entry.id} title={entry.summary}>
                            <td className="py-1.5 pr-2 whitespace-nowrap text-[var(--text-muted)]">
                              {formatAuditTime(entry.timestampUtc)}
                            </td>
                            <td className="py-1.5 pr-2 text-[var(--text-primary)]">
                              {entry.toolName ?? entry.method}
                            </td>
                            <td className="py-1.5 pr-2 text-[var(--text-secondary)]">
                              {entry.profileId ?? "—"}
                            </td>
                            <td className="py-1.5 pr-2">
                              <span
                                className={`inline-block rounded px-1.5 py-0.5 text-[10px] font-semibold uppercase ${statusClass}`}
                              >
                                {entry.status}
                              </span>
                            </td>
                            <td className="py-1.5 text-right whitespace-nowrap tabular-nums text-[var(--text-secondary)]">
                              {entry.durationMs} ms
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          ) : null}
        </section>
      </div>
    </ModalShell>
  );
}
