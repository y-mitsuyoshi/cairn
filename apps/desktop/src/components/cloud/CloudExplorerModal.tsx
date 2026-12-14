import { useEffect, useState } from "react";
import type { StoreApi, UseBoundStore } from "zustand";
import { useShallow } from "zustand/react/shallow";

import { useI18n } from "../../i18n";
import type {
  AwsProfileSummary,
  AzureDeviceLoginChallenge,
  CloudDiscoveredResource,
  CloudDiscoveryReport,
  CloudProvider,
  GcpAdcDetection,
} from "../../ipc/tauriClient";
import { type SessionState, useSessionStore } from "../../store/sessionStore";
import { getEngineMeta } from "../../utils/engineCatalog";
import {
  IconAlertTriangle,
  IconCheck,
  IconCloud,
  IconCopy,
  IconLock,
  IconRefresh,
  IconSearch,
} from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface CloudExplorerModalProps {
  open: boolean;
  onClose: () => void;
  onConnectResource: (resource: CloudDiscoveredResource) => void;
  store?: UseBoundStore<StoreApi<SessionState>> | undefined;
}

const PROVIDERS: readonly { id: CloudProvider; label: string }[] = [
  { id: "aws", label: "AWS" },
  { id: "gcp", label: "GCP" },
  { id: "azure", label: "Azure" },
] as const;

export function CloudExplorerModal({
  open,
  onClose,
  onConnectResource,
  store = useSessionStore,
}: CloudExplorerModalProps) {
  const { t } = useI18n();
  const s = store(
    useShallow((st) => ({
      appSettings: st.appSettings,
      securityPolicy: st.securityPolicy,
      awsRegion: st.awsRegion,
      awsProfile: st.awsProfile,
      gcpProjectId: st.gcpProjectId,
      azureTenantId: st.azureTenantId,
      azureClientId: st.azureClientId,
      azureSubscriptionId: st.azureSubscriptionId,
      listAwsProfiles: st.listAwsProfiles,
      detectGcpAdc: st.detectGcpAdc,
      startAzureDeviceLogin: st.startAzureDeviceLogin,
      pollAzureDeviceLogin: st.pollAzureDeviceLogin,
      discoverCloudResources: st.discoverCloudResources,
    })),
  );

  const airGapped = Boolean(s.securityPolicy?.airGapped || s.appSettings.air_gapped);

  const [activeTab, setActiveTab] = useState<CloudProvider>("aws");
  const [awsProfiles, setAwsProfiles] = useState<AwsProfileSummary[]>([]);
  const [awsProfile, setAwsProfile] = useState(s.awsProfile || "");
  const [awsRegion, setAwsRegion] = useState(s.awsRegion || "us-east-1");
  const [awsRoleArn, setAwsRoleArn] = useState("");

  const [gcpAdc, setGcpAdc] = useState<GcpAdcDetection | null>(null);
  const [gcpProjectId, setGcpProjectId] = useState(s.gcpProjectId || "");

  const [azureTenantId, setAzureTenantId] = useState(s.azureTenantId || "");
  const [azureClientId, setAzureClientId] = useState(s.azureClientId || "");
  const [azureSubscriptionId, setAzureSubscriptionId] = useState(s.azureSubscriptionId || "");
  const [azureAuthMode, setAzureAuthMode] = useState<"device_code" | "client_secret" | "azure_cli">(
    "device_code",
  );
  const [azureClientSecret, setAzureClientSecret] = useState("");
  const [azureChallenge, setAzureChallenge] = useState<AzureDeviceLoginChallenge | null>(null);
  const [azureSessionTokenId, setAzureSessionTokenId] = useState<string | null>(null);
  const [azureStatus, setAzureStatus] = useState<string | null>(null);
  const [azureBusy, setAzureBusy] = useState(false);
  const [copiedCode, setCopiedCode] = useState(false);

  const [discovering, setDiscovering] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reports, setReports] = useState<Partial<Record<CloudProvider, CloudDiscoveryReport>>>({});

  const loadAwsProfiles = async () => {
    const list = await s.listAwsProfiles();
    setAwsProfiles(list);
    if (!awsProfile && list.length > 0 && list[0]) {
      setAwsProfile(list[0].name);
      if (list[0].region) {
        setAwsRegion(list[0].region);
      }
    }
  };

  const loadGcpAdc = async () => {
    const info = await s.detectGcpAdc();
    setGcpAdc(info);
    if (!gcpProjectId && info?.projectId) {
      setGcpProjectId(info.projectId);
    }
  };

  useEffect(() => {
    if (!open) return;
    setError(null);
    if (activeTab === "aws") {
      void loadAwsProfiles();
    } else if (activeTab === "gcp") {
      void loadGcpAdc();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, activeTab]);

  const handleStartAzureLogin = async () => {
    if (airGapped) return;
    if (!azureTenantId.trim() || !azureClientId.trim()) {
      setAzureStatus(t("cloud.azureMissingIds"));
      return;
    }
    setAzureBusy(true);
    setAzureStatus(null);
    try {
      const challenge = await s.startAzureDeviceLogin({
        tenantId: azureTenantId.trim(),
        clientId: azureClientId.trim(),
        scope: "https://management.azure.com/.default",
      });
      setAzureChallenge(challenge);
      setAzureStatus(t("cloud.azurePending"));
    } catch (err) {
      setAzureStatus(err instanceof Error ? err.message : String(err));
    } finally {
      setAzureBusy(false);
    }
  };

  const handlePollAzureLogin = async () => {
    if (!azureChallenge) return;
    setAzureBusy(true);
    try {
      const res = await s.pollAzureDeviceLogin({
        deviceCodeHandle: azureChallenge.deviceCodeHandle,
        tenantId: azureTenantId.trim(),
        clientId: azureClientId.trim(),
        scope: "https://management.azure.com/.default",
      });
      if (res.status === "issued") {
        setAzureSessionTokenId(res.sessionTokenId ?? azureChallenge.deviceCodeHandle);
        setAzureStatus(t("cloud.azureSignedIn"));
      } else if (res.status === "slow_down") {
        setAzureStatus(t("cloud.azureSlowDown"));
      } else {
        setAzureStatus(t("cloud.azurePending"));
      }
    } catch (err) {
      setAzureStatus(err instanceof Error ? err.message : String(err));
    } finally {
      setAzureBusy(false);
    }
  };

  const handleDiscover = async () => {
    if (airGapped) return;
    setDiscovering(true);
    setError(null);
    try {
      let report: CloudDiscoveryReport;
      if (activeTab === "aws") {
        report = await s.discoverCloudResources({
          provider: "aws",
          ...(awsProfile.trim() ? { awsProfile: awsProfile.trim() } : {}),
          awsRegion: awsRegion.trim() || "us-east-1",
          ...(awsRoleArn.trim() ? { awsRoleArn: awsRoleArn.trim() } : {}),
        });
      } else if (activeTab === "gcp") {
        report = await s.discoverCloudResources({
          provider: "gcp",
          gcpProjectId: gcpProjectId.trim(),
        });
      } else {
        report = await s.discoverCloudResources({
          provider: "azure",
          azureTenantId: azureTenantId.trim(),
          azureClientId: azureClientId.trim(),
          azureSubscriptionId: azureSubscriptionId.trim(),
          azureAuthMode,
          ...(azureAuthMode === "client_secret" && azureClientSecret
            ? { azureClientSecret }
            : {}),
          ...(azureAuthMode === "device_code" && azureSessionTokenId
            ? { azureSessionTokenId }
            : {}),
        });
        // Clear transient client secret after request
        if (azureClientSecret) {
          setAzureClientSecret("");
        }
      }
      setReports((prev) => ({ ...prev, [activeTab]: report }));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setDiscovering(false);
    }
  };

  const activeReport = reports[activeTab];
  const inputClass =
    "w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none";

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("cloud.explorerTitle")}
      maxWidthClass="max-w-4xl"
      heightClass="max-h-[84vh]"
      ariaLabel="Cloud Explorer"
    >
      <div className="flex flex-col gap-4 p-4">
        {/* Air-Gapped Calm Offline Banner */}
        {airGapped && (
          <div
            role="status"
            data-testid="cloud-explorer-airgap-banner"
            className="flex items-center gap-2 rounded-xl border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3.5 py-2.5 text-xs text-[var(--text-secondary)]"
          >
            <IconLock size={14} className="shrink-0 text-[var(--text-muted)]" />
            <span>{t("cloud.airGapBanner")}</span>
          </div>
        )}

        {/* 3-Tab Provider Switcher */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] pb-2.5">
          <div
            role="tablist"
            aria-label="Cloud provider"
            className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5 text-xs"
          >
            {PROVIDERS.map((p) => (
              <button
                key={p.id}
                type="button"
                role="tab"
                aria-selected={activeTab === p.id}
                onClick={() => {
                  setActiveTab(p.id);
                  setError(null);
                }}
                className={`rounded-md px-3.5 py-1 font-medium transition ${
                  activeTab === p.id
                    ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                    : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                }`}
              >
                {p.label}
              </button>
            ))}
          </div>

          <button
            type="button"
            disabled={discovering || airGapped}
            onClick={() => void handleDiscover()}
            data-testid="cloud-discover-btn"
            className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent-solid)] px-3.5 py-1.5 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:opacity-45"
          >
            <IconSearch size={12} />
            {discovering ? t("cloud.discovering") : t("cloud.discover")}
          </button>
        </div>

        {/* Provider Controls */}
        {activeTab === "aws" && (
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <div>
              <div className="mb-1 flex items-center justify-between">
                <label className="text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("cloud.awsProfile")}
                </label>
                <button
                  type="button"
                  onClick={() => void loadAwsProfiles()}
                  className="inline-flex items-center gap-1 text-[10px] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                >
                  <IconRefresh size={10} />
                  {t("schema.refresh")}
                </button>
              </div>
              <select
                aria-label="Explorer AWS Profile"
                value={awsProfile}
                onChange={(e) => {
                  const found = awsProfiles.find((p) => p.name === e.target.value);
                  setAwsProfile(e.target.value);
                  if (found?.region) setAwsRegion(found.region);
                }}
                className={inputClass}
              >
                <option value="">{t("cloud.awsDefaultProfile")}</option>
                {awsProfiles.map((p) => (
                  <option key={p.name} value={p.name}>
                    {p.name}
                    {p.region ? ` (${p.region})` : ""}
                    {p.ssoStartUrl ? " · SSO" : ""}
                  </option>
                ))}
              </select>
            </div>
            <div>
              <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                {t("conn.region")}
              </label>
              <input
                type="text"
                aria-label="Explorer AWS Region"
                value={awsRegion}
                onChange={(e) => setAwsRegion(e.target.value)}
                placeholder="us-east-1"
                className={`${inputClass} font-mono`}
              />
            </div>
            <div>
              <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                {t("cloud.awsRoleArn")}
              </label>
              <input
                type="text"
                aria-label="Explorer AWS Role ARN"
                value={awsRoleArn}
                onChange={(e) => setAwsRoleArn(e.target.value)}
                placeholder="Optional"
                className={`${inputClass} font-mono`}
              />
            </div>
          </div>
        )}

        {activeTab === "gcp" && (
          <div className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2 text-xs">
              <div className="flex min-w-0 items-center gap-2">
                <span
                  className={`h-2 w-2 shrink-0 rounded-full ${
                    gcpAdc?.found ? "bg-[var(--env-dev)]" : "bg-[var(--text-muted)]"
                  }`}
                />
                <span className="truncate text-[var(--text-primary)]">
                  {gcpAdc?.found
                    ? `${t("cloud.gcpAdcFound")} · ${gcpAdc.clientEmail || gcpAdc.source}`
                    : t("cloud.gcpAdcMissing")}
                </span>
              </div>
              <button
                type="button"
                onClick={() => void loadGcpAdc()}
                className="inline-flex items-center gap-1 text-[11px] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              >
                <IconRefresh size={11} />
                {t("schema.refresh")}
              </button>
            </div>
            <div>
              <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                {t("conn.projectId")}
              </label>
              <input
                type="text"
                aria-label="Explorer GCP Project ID"
                value={gcpProjectId}
                onChange={(e) => setGcpProjectId(e.target.value)}
                placeholder={gcpAdc?.projectId || "my-gcp-project"}
                className={`${inputClass} font-mono`}
              />
            </div>
          </div>
        )}

        {activeTab === "azure" && (
          <div className="space-y-3">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("cloud.azureTenantId")}
                </label>
                <input
                  type="text"
                  aria-label="Explorer Azure Tenant ID"
                  value={azureTenantId}
                  onChange={(e) => setAzureTenantId(e.target.value)}
                  placeholder="organizations"
                  className={`${inputClass} font-mono`}
                />
              </div>
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("cloud.azureClientId")}
                </label>
                <input
                  type="text"
                  aria-label="Explorer Azure Client ID"
                  value={azureClientId}
                  onChange={(e) => setAzureClientId(e.target.value)}
                  placeholder="Application ID"
                  className={`${inputClass} font-mono`}
                />
              </div>
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("cloud.azureSubscriptionId")}
                </label>
                <input
                  type="text"
                  aria-label="Explorer Azure Subscription ID"
                  value={azureSubscriptionId}
                  onChange={(e) => setAzureSubscriptionId(e.target.value)}
                  placeholder="Subscription GUID"
                  className={`${inputClass} font-mono`}
                />
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <select
                aria-label="Explorer Azure Auth Mode"
                value={azureAuthMode}
                onChange={(e) => {
                  setAzureAuthMode(
                    e.target.value as "device_code" | "client_secret" | "azure_cli",
                  );
                  setAzureChallenge(null);
                  setAzureStatus(null);
                }}
                className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)]"
              >
                <option value="device_code">{t("cloud.azureDeviceCode")}</option>
                <option value="client_secret">{t("cloud.azureClientSecretMode")}</option>
                <option value="azure_cli">{t("cloud.azureCliMode")}</option>
              </select>

              {azureAuthMode === "device_code" && (
                <button
                  type="button"
                  disabled={azureBusy || airGapped}
                  onClick={() => void handleStartAzureLogin()}
                  className="rounded-lg border border-[var(--accent)]/45 bg-[var(--accent-soft)] px-2.5 py-1.5 text-xs font-medium text-[var(--accent)] hover:opacity-90 disabled:opacity-45"
                >
                  {t("cloud.azureStartDeviceLogin")}
                </button>
              )}

              {azureAuthMode === "client_secret" && (
                <input
                  type="password"
                  aria-label="Explorer Azure Client Secret"
                  value={azureClientSecret}
                  onChange={(e) => setAzureClientSecret(e.target.value)}
                  placeholder={t("cloud.azureClientSecret")}
                  className="min-w-[220px] flex-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)]"
                />
              )}

              {azureSessionTokenId && (
                <span className="inline-flex items-center gap-1 rounded-full bg-[var(--env-dev-soft)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--env-dev)]">
                  <IconCheck size={11} />
                  {t("cloud.azureSignedIn")}
                </span>
              )}
            </div>

            {azureChallenge && (
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2 text-xs">
                <div className="flex items-center gap-2">
                  <span className="font-mono text-sm font-semibold tracking-wider text-[var(--text-primary)]">
                    {azureChallenge.userCode}
                  </span>
                  <button
                    type="button"
                    onClick={() => {
                      if (typeof navigator !== "undefined" && navigator.clipboard) {
                        void navigator.clipboard
                          .writeText(azureChallenge.userCode)
                          .catch(() => undefined);
                      }
                      setCopiedCode(true);
                      setTimeout(() => setCopiedCode(false), 1500);
                    }}
                    className="inline-flex items-center gap-1 rounded border border-[var(--border-subtle)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                  >
                    {copiedCode ? <IconCheck size={11} /> : <IconCopy size={11} />}
                    {copiedCode ? t("common.copied") : t("common.copy")}
                  </button>
                </div>
                <div className="flex items-center gap-2">
                  <a
                    href={azureChallenge.verificationUri}
                    target="_blank"
                    rel="noopener noreferrer"
                    className="text-[11px] font-medium text-[var(--accent)] hover:underline"
                  >
                    {t("cloud.azureOpenVerification")}
                  </a>
                  <button
                    type="button"
                    disabled={azureBusy}
                    onClick={() => void handlePollAzureLogin()}
                    className="rounded-lg bg-[var(--accent-solid)] px-2.5 py-1 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-50"
                  >
                    {t("cloud.azureCheckSignIn")}
                  </button>
                </div>
              </div>
            )}

            {azureStatus && !azureSessionTokenId && (
              <p className="text-[11px] text-[var(--text-secondary)]">{azureStatus}</p>
            )}
          </div>
        )}

        {/* Error & Warnings */}
        {error && (
          <div
            role="alert"
            className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 text-xs text-[var(--env-prod)]"
          >
            {error}
          </div>
        )}

        {activeReport && activeReport.warnings.length > 0 && (
          <div className="space-y-1 rounded-lg border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)]/50 px-3 py-2 text-[11px] text-[var(--env-staging)]">
            {activeReport.warnings.map((w, idx) => (
              <div key={idx} className="flex items-start gap-1.5">
                <IconAlertTriangle size={12} className="mt-0.5 shrink-0" />
                <span>{w}</span>
              </div>
            ))}
          </div>
        )}

        {/* Discovered Resources List */}
        <div className="min-h-[220px] flex-1 space-y-2 overflow-y-auto">
          {!activeReport ? (
            <div className="flex flex-col items-center justify-center rounded-xl border border-dashed border-[var(--border-subtle)] px-4 py-10 text-center text-xs text-[var(--text-muted)]">
              <IconCloud size={22} className="mb-2 opacity-60" />
              <span>{t("cloud.explorerHint")}</span>
            </div>
          ) : activeReport.resources.length === 0 ? (
            <div className="rounded-xl border border-dashed border-[var(--border-subtle)] px-4 py-10 text-center text-xs text-[var(--text-muted)]">
              {t("cloud.noResources")}
            </div>
          ) : (
            activeReport.resources.map((res, idx) => {
              const meta = getEngineMeta(res.engine);
              const location = res.host || res.endpointUrl || res.database || "";
              return (
                <div
                  key={`${res.provider}-${res.resourceKind}-${res.name}-${idx}`}
                  data-testid="cloud-resource-row"
                  className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3.5 py-2.5 transition hover:border-[var(--border-strong)]"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="truncate text-xs font-semibold text-[var(--text-primary)]">
                        {res.name}
                      </span>
                      <span className="rounded-md bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--text-secondary)]">
                        {meta.shortLabel}
                      </span>
                      <span className="rounded-md border border-[var(--border-subtle)] px-1.5 py-0.5 text-[10px] text-[var(--text-muted)]">
                        {res.resourceKind}
                      </span>
                      {res.iamAuthSupported && (
                        <span className="rounded-md bg-[var(--env-dev-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--env-dev)]">
                          IAM
                        </span>
                      )}
                      {res.status && (
                        <span className="text-[10px] text-[var(--text-muted)]">{res.status}</span>
                      )}
                    </div>
                    <div className="mt-0.5 flex flex-wrap items-center gap-2 font-mono text-[11px] text-[var(--text-muted)]">
                      {location && <span className="truncate">{location}</span>}
                      {res.region && <span>· {res.region}</span>}
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => onConnectResource(res)}
                    className="shrink-0 rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)]"
                  >
                    {t("conn.connect")}
                  </button>
                </div>
              );
            })
          )}
        </div>
      </div>
    </ModalShell>
  );
}
