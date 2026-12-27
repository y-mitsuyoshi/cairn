import { useEffect, useMemo, useRef, useState } from "react";
import type { StoreApi, UseBoundStore } from "zustand";

import { useI18n } from "../../i18n";
import {
  type AiConfigView,
  type AiProviderId,
  type AiQuerySafety,
  type AiSuggestedQuery,
  type AiTaskKind,
  DEFAULT_AI_PROVIDER_PRESETS,
  isAiProviderConfigured,
} from "../../ipc/tauriClient";
import { type SessionState, useSessionStore } from "../../store/sessionStore";
import { useToastStore } from "../../store/toastStore";
import { writeTextToClipboard } from "../../utils/clipboard";
import {
  IconAlertTriangle,
  IconCheck,
  IconClose,
  IconCopy,
  IconKey,
  IconLock,
  IconPlay,
  IconShield,
  IconTrash,
} from "../ui/Icons";
import { isTopEscapeLayer, popEscapeLayer, pushEscapeLayer } from "../ui/ModalShell";

export interface AiAssistantDrawerProps {
  open: boolean;
  store?: UseBoundStore<StoreApi<SessionState>> | undefined;
  onClose: () => void;
}

const COMMON_AWS_REGIONS = [
  "us-east-1",
  "us-west-2",
  "ap-northeast-1",
  "ap-southeast-1",
  "eu-west-1",
  "eu-central-1",
] as const;

function shortProviderLabel(provider: AiProviderId): string {
  switch (provider) {
    case "anthropic":
      return "Claude";
    case "openai":
      return "OpenAI";
    case "gemini":
      return "Gemini";
    case "bedrock":
      return "Bedrock";
    case "openai_compatible":
      return "Local/Custom";
  }
}

function compactModelName(model: string): string {
  const trimmed = model.trim();
  if (!trimmed) return "";
  // Keep bedrock or versioned slugs compact in header pill
  const parts = trimmed.split(".");
  const tail = parts[parts.length - 1] ?? trimmed;
  return tail.length > 24 ? `${tail.slice(0, 22)}…` : tail;
}

function providerHasSavedCredentials(
  config: AiConfigView | null,
  provider: AiProviderId,
): { hasKey: boolean; hasSessionToken: boolean } {
  if (!config) return { hasKey: false, hasSessionToken: false };
  const perProvider = config.providerCredentials?.[provider];
  if (perProvider) {
    return {
      hasKey: provider === "bedrock" ? perProvider.hasAwsSecretKey : perProvider.hasApiKey,
      hasSessionToken: perProvider.hasAwsSessionToken,
    };
  }
  if (config.provider === provider) {
    return {
      hasKey: provider === "bedrock" ? config.hasAwsSecretKey : config.hasApiKey,
      hasSessionToken: config.hasAwsSessionToken,
    };
  }
  return { hasKey: false, hasSessionToken: false };
}

function safetyBadgeClass(safety: AiQuerySafety): string {
  switch (safety) {
    case "read":
      return "border-[var(--env-dev)]/35 bg-[var(--env-dev-soft)] text-[var(--env-dev)]";
    case "write":
      return "border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] text-[var(--env-staging)]";
    case "ddl":
    case "destructive":
      return "border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] text-[var(--env-prod)]";
    default:
      return "border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[var(--text-secondary)]";
  }
}

const MUTATING_SQL_RE =
  /\b(INSERT|UPDATE|DELETE|DROP|ALTER|TRUNCATE|CREATE|REPLACE|MERGE|GRANT|REVOKE|VACUUM|ATTACH|DETACH|EXEC|EXECUTE|CALL)\b/i;

function isStrictlySafeReadOnly(sq: AiSuggestedQuery): boolean {
  if (sq.safety !== "read") return false;
  const cleaned = sq.query
    .replace(/--[^\n]*/g, " ")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .replace(/'(?:''|[^'])*'/g, "''");
  return !MUTATING_SQL_RE.test(cleaned);
}

type PendingAiPermission =
  | {
      kind: "schema";
      prompt: string;
      taskKind: AiTaskKind;
      fromComposer: boolean;
    }
  | {
      kind: "exec";
      query: AiSuggestedQuery;
      strictlyReadOnly: boolean;
    };

export function AiAssistantDrawer({
  open,
  store = useSessionStore,
  onClose,
}: AiAssistantDrawerProps) {
  const { t } = useI18n();
  const mode = store((s) => s.aiDrawerMode);
  const draftPrompt = store((s) => s.aiDraftPrompt);
  const aiConfig = store((s) => s.aiConfig);
  const activeTabId = store((s) => s.activeTabId);
  const messagesByTab = store((s) => s.aiMessagesByTab);
  const aiLoading = store((s) => s.aiLoading);
  const aiError = store((s) => s.aiError);
  const aiAutoRunReadOnly = store((s) => s.aiAutoRunReadOnly);
  const aiIncludeSchema = store((s) => s.aiIncludeSchema);
  const aiRequireSchemaApproval = store((s) => s.aiRequireSchemaApproval);
  const aiSchemaApprovedForSession = store((s) => s.aiSchemaApprovedForSession);
  const aiAlwaysAllowReadOnlyExec = store((s) => s.aiAlwaysAllowReadOnlyExec);
  const aiTestResult = store((s) => s.aiTestResult);
  const aiTestingConnection = store((s) => s.aiTestingConnection);
  const activeParadigm = store((s) => s.activeParadigm);
  const schema = store((s) => s.schema);
  const collections = store((s) => s.collections);
  const appSettings = store((s) => s.appSettings);
  const securityPolicy = store((s) => s.securityPolicy);

  const setAiDrawerMode = store((s) => s.setAiDrawerMode);
  const setAiDraftPrompt = store((s) => s.setAiDraftPrompt);
  const setAiAutoRunReadOnly = store((s) => s.setAiAutoRunReadOnly);
  const setAiIncludeSchema = store((s) => s.setAiIncludeSchema);
  const setAiRequireSchemaApproval = store((s) => s.setAiRequireSchemaApproval);
  const approveAiSchemaForSession = store((s) => s.approveAiSchemaForSession);
  const setAiAlwaysAllowReadOnlyExec = store((s) => s.setAiAlwaysAllowReadOnlyExec);
  const loadAiConfig = store((s) => s.loadAiConfig);
  const saveAiConfig = store((s) => s.saveAiConfig);
  const clearAiCredentials = store((s) => s.clearAiCredentials);
  const testAiConnection = store((s) => s.testAiConnection);
  const sendAiAssist = store((s) => s.sendAiAssist);
  const clearAiHistory = store((s) => s.clearAiHistory);
  const applyAiQueryToEditor = store((s) => s.applyAiQueryToEditor);

  const messages = messagesByTab[activeTabId] ?? [];
  const presets = aiConfig?.providerPresets?.length
    ? aiConfig.providerPresets
    : DEFAULT_AI_PROVIDER_PRESETS;

  // Settings form state (secret inputs are transient and cleared immediately after save/remove)
  const [formProvider, setFormProvider] = useState<AiProviderId>(aiConfig?.provider ?? "anthropic");
  const [formModel, setFormModel] = useState<string>(aiConfig?.model ?? "");
  const [formBaseUrl, setFormBaseUrl] = useState<string>(aiConfig?.baseUrl ?? "");
  const [formAwsRegion, setFormAwsRegion] = useState<string>(aiConfig?.awsRegion ?? "us-east-1");
  const [formAwsAccessKeyId, setFormAwsAccessKeyId] = useState<string>(
    aiConfig?.awsAccessKeyId ?? "",
  );
  const [formApiKey, setFormApiKey] = useState<string>("");
  const [formAwsSecretKey, setFormAwsSecretKey] = useState<string>("");
  const [formAwsSessionToken, setFormAwsSessionToken] = useState<string>("");
  const [savingConfig, setSavingConfig] = useState(false);
  const [settingsNotice, setSettingsNotice] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [pendingPermission, setPendingPermission] = useState<PendingAiPermission | null>(null);

  const drawerRef = useRef<HTMLDivElement | null>(null);
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const threadEndRef = useRef<HTMLDivElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  // Hydrate settings form when config loads or updates
  useEffect(() => {
    if (!aiConfig) return;
    setFormProvider(aiConfig.provider);
    setFormModel(aiConfig.model || aiConfig.effectiveModel);
    setFormBaseUrl(aiConfig.baseUrl ?? "");
    setFormAwsRegion(aiConfig.awsRegion || "us-east-1");
    setFormAwsAccessKeyId(aiConfig.awsAccessKeyId ?? "");
  }, [aiConfig]);

  // Load config on drawer open + LIFO Escape stack registration
  useEffect(() => {
    if (!open) return;
    void loadAiConfig();

    const layerToken = Symbol("ai-assistant-drawer");
    pushEscapeLayer(layerToken);
    const prevFocused =
      typeof document !== "undefined" && document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;

    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && isTopEscapeLayer(layerToken)) {
        e.preventDefault();
        e.stopPropagation();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      popEscapeLayer(layerToken);
      window.removeEventListener("keydown", handleKeyDown);
      if (prevFocused && prevFocused.isConnected) {
        prevFocused.focus();
      }
    };
  }, [open, loadAiConfig]);

  // Auto-scroll conversation thread when new messages arrive
  useEffect(() => {
    if (open && mode === "assistant" && typeof threadEndRef.current?.scrollIntoView === "function") {
      threadEndRef.current.scrollIntoView({ behavior: "smooth", block: "end" });
    }
  }, [open, mode, messages.length, aiLoading]);

  const selectedPreset = useMemo(
    () => presets.find((p) => p.id === formProvider) ?? presets[0]!,
    [presets, formProvider],
  );

  const tableCount = useMemo(() => {
    if (activeParadigm === "document") {
      return collections.length;
    }
    if (!schema) return 0;
    return schema.namespaces.reduce((acc, ns) => acc + ns.tables.length, 0);
  }, [activeParadigm, collections.length, schema]);

  const effectiveAirGapped = Boolean(
    securityPolicy?.airGapped || appSettings.air_gapped || aiConfig?.airGapped,
  );
  const blockedByAirGap = effectiveAirGapped && (aiConfig ? aiConfig.blockedByAirGap : true);
  const configured = isAiProviderConfigured(aiConfig);
  const selectedCredStatus = providerHasSavedCredentials(aiConfig, formProvider);

  const starterChips = useMemo<
    Array<{ label: string; taskKind: AiTaskKind; fillOnly?: boolean }>
  >(() => {
    if (activeParadigm === "document") {
      return [
        { label: t("ai.starterDoc1"), taskKind: "inspect_schema" },
        { label: t("ai.starterDoc2"), taskKind: "generate_query" },
        { label: t("ai.starterDoc3"), taskKind: "generate_query" },
        { label: t("ai.starterDoc4"), taskKind: "chat" },
      ];
    }
    if (activeParadigm === "key_value") {
      return [
        { label: t("ai.starterKv1"), taskKind: "generate_query" },
        { label: t("ai.starterKv2"), taskKind: "generate_query" },
        { label: t("ai.starterKv3"), taskKind: "generate_query" },
        { label: t("ai.starterKv4"), taskKind: "chat" },
      ];
    }
    return [
      { label: t("ai.starterSql1"), taskKind: "inspect_schema" },
      { label: t("ai.starterSql2"), taskKind: "generate_query" },
      { label: t("ai.starterSql3"), taskKind: "inspect_schema" },
      { label: t("ai.starterSql4"), taskKind: "generate_query", fillOnly: true },
    ];
  }, [activeParadigm, t]);

  if (!open) {
    return null;
  }

  const safetyLabel = (safety: AiQuerySafety): string => {
    switch (safety) {
      case "read":
        return t("ai.safetyRead");
      case "write":
        return t("ai.safetyWrite");
      case "ddl":
        return t("ai.safetyDdl");
      case "destructive":
        return t("ai.safetyDestructive");
      default:
        return t("ai.safetyUnknown");
    }
  };

  const handleSelectProvider = (nextProvider: AiProviderId) => {
    setFormProvider(nextProvider);
    setSettingsNotice(null);
    // Clear transient secret inputs when switching providers
    setFormApiKey("");
    setFormAwsSecretKey("");
    setFormAwsSessionToken("");
    const preset = presets.find((p) => p.id === nextProvider);
    if (preset) {
      if (aiConfig?.provider === nextProvider && aiConfig.model) {
        setFormModel(aiConfig.model);
      } else {
        setFormModel(preset.defaultModel);
      }
    }
  };

  const handleSaveSettings = async () => {
    setSavingConfig(true);
    setSettingsNotice(null);
    const updated = await saveAiConfig({
      provider: formProvider,
      model: formModel.trim(),
      baseUrl: formProvider === "openai_compatible" ? formBaseUrl.trim() || null : null,
      ...(formProvider === "bedrock"
        ? {
            awsRegion: formAwsRegion.trim() || "us-east-1",
            awsAccessKeyId: formAwsAccessKeyId.trim() || null,
          }
        : {}),
      includeSchemaContext: aiIncludeSchema,
      ...(formProvider !== "bedrock" && formApiKey.trim() ? { apiKey: formApiKey.trim() } : {}),
      ...(formProvider === "bedrock" && formAwsSecretKey.trim()
        ? { awsSecretAccessKey: formAwsSecretKey.trim() }
        : {}),
      ...(formProvider === "bedrock" && formAwsSessionToken.trim()
        ? { awsSessionToken: formAwsSessionToken.trim() }
        : {}),
    });
    setSavingConfig(false);
    if (updated) {
      // Clear transient plaintext secrets immediately after OS Keychain persistence
      setFormApiKey("");
      setFormAwsSecretKey("");
      setFormAwsSessionToken("");
      setSettingsNotice(t("ai.savedNotice"));
    }
  };

  const handleTestConnection = async () => {
    setSettingsNotice(null);
    await testAiConnection({
      provider: formProvider,
      model: formModel.trim() || selectedPreset.defaultModel,
      ...(formProvider === "openai_compatible" ? { baseUrl: formBaseUrl.trim() || null } : {}),
      ...(formProvider === "bedrock"
        ? {
            awsRegion: formAwsRegion.trim() || "us-east-1",
            awsAccessKeyId: formAwsAccessKeyId.trim() || null,
            ...(formAwsSecretKey.trim() ? { awsSecretAccessKey: formAwsSecretKey.trim() } : {}),
            ...(formAwsSessionToken.trim()
              ? { awsSessionToken: formAwsSessionToken.trim() }
              : {}),
          }
        : formApiKey.trim()
          ? { apiKey: formApiKey.trim() }
          : {}),
    });
  };

  const handleRemoveKeys = async () => {
    setSettingsNotice(null);
    const updated = await clearAiCredentials(formProvider);
    setFormApiKey("");
    setFormAwsSecretKey("");
    setFormAwsSessionToken("");
    if (updated) {
      setSettingsNotice(t("ai.removedKeysNotice"));
    }
  };

  const dispatchAiSend = async (
    text: string,
    inferredTask: AiTaskKind,
    fromComposer: boolean,
  ) => {
    if (fromComposer) {
      setAiDraftPrompt("");
    }
    await sendAiAssist({
      taskKind: inferredTask,
      prompt: text,
      includeSchemaContext: aiIncludeSchema,
    });
  };

  const handleSend = async (promptOverride?: string, taskKindOverride?: AiTaskKind) => {
    const text = (promptOverride ?? draftPrompt).trim();
    if (!text || aiLoading || blockedByAirGap) return;
    const inferredTask: AiTaskKind =
      taskKindOverride ??
      (/\b(select|query|sql|join|find|aggregate|scan|top\s+\d+|list|count|group\s+by)\b/i.test(
        text,
      )
        ? "generate_query"
        : "chat");

    if (aiIncludeSchema && aiRequireSchemaApproval && !aiSchemaApprovedForSession) {
      setPendingPermission({
        kind: "schema",
        prompt: text,
        taskKind: inferredTask,
        fromComposer: promptOverride === undefined,
      });
      return;
    }

    await dispatchAiSend(text, inferredTask, promptOverride === undefined);
  };

  const handleCopyQuery = async (key: string, query: string) => {
    const ok = await writeTextToClipboard(query);
    if (!ok) {
      useToastStore.getState().pushToast(t("common.copyFailed"), "error", 3000);
      return;
    }
    setCopiedKey(key);
    setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 1500);
  };

  const handleInsertOrRun = async (sq: AiSuggestedQuery, run: boolean) => {
    if (!run) {
      await applyAiQueryToEditor(sq, false);
      return;
    }
    const safeReadOnly = isStrictlySafeReadOnly(sq);
    // WRITE / DDL / DROP / DELETE ALWAYS require explicit click approval and can never be auto-approved.
    if (safeReadOnly && aiAlwaysAllowReadOnlyExec) {
      await applyAiQueryToEditor(sq, true);
      return;
    }
    setPendingPermission({
      kind: "exec",
      query: sq,
      strictlyReadOnly: safeReadOnly,
    });
  };

  const handleApprovePermission = async (rememberAlways: boolean) => {
    const pending = pendingPermission;
    if (!pending) return;
    setPendingPermission(null);
    if (pending.kind === "schema") {
      if (rememberAlways) {
        setAiRequireSchemaApproval(false);
      } else {
        approveAiSchemaForSession();
      }
      await dispatchAiSend(pending.prompt, pending.taskKind, pending.fromComposer);
    } else {
      if (rememberAlways && pending.strictlyReadOnly) {
        setAiAlwaysAllowReadOnlyExec(true);
      }
      await applyAiQueryToEditor(pending.query, true);
    }
  };

  const modelBadgeText = configured && aiConfig
    ? `${shortProviderLabel(aiConfig.provider)} · ${compactModelName(aiConfig.effectiveModel)}`
    : t("ai.notConfigured");

  return (
    <div
      className="fixed inset-0 z-50 flex justify-end bg-black/35 backdrop-blur-[1px]"
      onClick={() => onCloseRef.current()}
    >
      <div
        ref={drawerRef}
        role="dialog"
        aria-modal="true"
        aria-label={t("ai.title")}
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
        className="flex h-full w-full flex-col border-l border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)] outline-none sm:w-[440px]"
        style={{ boxShadow: "var(--shadow-modal)" }}
      >
        {/* Compact Drawer Header */}
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/65 px-3.5 py-2.5">
          <div className="flex min-w-0 items-center gap-2">
            <h2 className="shrink-0 text-sm font-semibold text-[var(--text-primary)]">
              {t("ai.title")}
            </h2>
            <button
              type="button"
              onClick={() => setAiDrawerMode("settings")}
              title={aiConfig?.effectiveModel ?? t("ai.notConfigured")}
              className="inline-flex max-w-[165px] items-center gap-1.5 truncate rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] transition hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
            >
              <span
                className="h-1.5 w-1.5 shrink-0 rounded-full"
                style={{
                  backgroundColor: configured ? "var(--env-dev)" : "var(--text-muted)",
                }}
              />
              <span className="truncate font-mono text-[10px]">{modelBadgeText}</span>
            </button>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            <div
              role="tablist"
              aria-label="AI Assistant sections"
              className="flex items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
            >
              <button
                type="button"
                role="tab"
                aria-selected={mode === "assistant"}
                onClick={() => setAiDrawerMode("assistant")}
                className={`rounded-md px-2 py-0.5 font-medium transition ${
                  mode === "assistant"
                    ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                    : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                }`}
              >
                {t("ai.tabChat")}
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={mode === "settings"}
                onClick={() => setAiDrawerMode("settings")}
                className={`rounded-md px-2 py-0.5 font-medium transition ${
                  mode === "settings"
                    ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                    : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                }`}
              >
                {t("ai.tabKeys")}
              </button>
            </div>

            {mode === "assistant" && messages.length > 0 ? (
              <button
                type="button"
                onClick={() => clearAiHistory()}
                title={t("ai.clear")}
                aria-label={t("ai.clear")}
                className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                {t("ai.clear")}
              </button>
            ) : null}

            <button
              type="button"
              aria-label={t("common.close")}
              onClick={() => onCloseRef.current()}
              className="flex h-7 w-7 items-center justify-center rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              <IconClose size={13} />
            </button>
          </div>
        </div>

        {/* Transparent Privacy / Air-Gap Bar */}
        {blockedByAirGap ? (
          <div
            role="status"
            data-testid="ai-airgap-notice"
            className="flex shrink-0 items-start gap-2 border-b border-[var(--env-prod)]/35 bg-[var(--env-prod-soft)] px-3.5 py-2 text-[11px] text-[var(--env-prod)]"
          >
            <IconLock size={13} className="mt-0.5 shrink-0" />
            <span>{t("ai.airGapBlocked")}</span>
          </div>
        ) : (
          <div
            data-testid="ai-privacy-bar"
            className="flex shrink-0 items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3.5 py-1.5 text-[11px] text-[var(--text-secondary)]"
          >
            <span className="inline-flex min-w-0 items-center gap-1.5 truncate">
              <IconShield size={12} className="shrink-0 text-[var(--env-dev)]" />
              <span className="truncate">
                {effectiveAirGapped
                  ? t("ai.airGapLocalReady")
                  : aiIncludeSchema
                    ? t("ai.privacySchemaOnly", { tables: tableCount })
                    : t("ai.privacyNoSchema")}
              </span>
            </span>
            <label className="inline-flex shrink-0 cursor-pointer items-center gap-1.5 text-[11px] text-[var(--text-secondary)]">
              <input
                type="checkbox"
                aria-label={t("ai.includeSchema")}
                checked={aiIncludeSchema}
                onChange={(e) => setAiIncludeSchema(e.target.checked)}
                className="accent-[var(--accent-solid)]"
              />
              <span>{t("ai.includeSchema")}</span>
            </label>
          </div>
        )}

        {/* Main Content: Chat vs BYOK Keys */}
        {mode === "settings" ? (
          <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-4 text-xs">
            {/* Provider Selector */}
            <div>
              <div className="mb-1.5 text-[11px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                {t("ai.providerLabel")}
              </div>
              <div className="grid grid-cols-2 gap-1.5">
                {presets.map((preset) => {
                  const selected = formProvider === preset.id;
                  const creds = providerHasSavedCredentials(aiConfig, preset.id);
                  return (
                    <button
                      key={preset.id}
                      type="button"
                      data-provider={preset.id}
                      aria-pressed={selected}
                      onClick={() => handleSelectProvider(preset.id)}
                      className={`flex items-center justify-between gap-1.5 rounded-lg border px-2.5 py-2 text-left text-xs transition ${
                        selected
                          ? "border-[var(--accent)] bg-[var(--accent-soft)] font-semibold text-[var(--text-primary)]"
                          : "border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                      }`}
                    >
                      <span className="truncate">{preset.label}</span>
                      {creds.hasKey ? (
                        <span
                          title={t("ai.keychainSaved")}
                          className="h-2 w-2 shrink-0 rounded-full bg-[var(--env-dev)]"
                        />
                      ) : null}
                    </button>
                  );
                })}
              </div>
            </div>

            {/* Model ID (Free-text input — supports any provider model or Bedrock ARN/inference profile) */}
            <div className="space-y-1.5">
              <label
                htmlFor="ai-model-input"
                className="block text-[11px] font-semibold tracking-wide text-[var(--text-muted)] uppercase"
              >
                {t("ai.modelLabel")}
              </label>
              <input
                id="ai-model-input"
                type="text"
                autoComplete="off"
                spellCheck={false}
                aria-label={t("ai.modelLabel")}
                value={formModel}
                onChange={(e) => setFormModel(e.target.value)}
                placeholder={selectedPreset.defaultModel || t("ai.customModelPlaceholder")}
                className="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
              />
              <p className="text-[10px] text-[var(--text-muted)]">
                {t("ai.customModelPlaceholder")}{" "}
                <span className="font-mono text-[var(--text-secondary)]">
                  ({selectedPreset.defaultModel})
                </span>
              </p>
            </div>

            {/* Keychain Status Pill */}
            <div className="flex items-center justify-between rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2">
              <span className="inline-flex items-center gap-1.5 text-[11px] text-[var(--text-secondary)]">
                <IconKey size={12} />
                <span>OS Keychain</span>
              </span>
              {selectedCredStatus.hasKey ? (
                <span
                  data-testid="ai-keychain-status"
                  className="inline-flex items-center gap-1 rounded-md bg-[var(--env-dev-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--env-dev)]"
                >
                  <IconCheck size={11} />
                  {t("ai.keychainSaved")}
                </span>
              ) : (
                <span
                  data-testid="ai-keychain-status"
                  className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 text-[11px] text-[var(--text-muted)]"
                >
                  {t("ai.keychainMissing")}
                </span>
              )}
            </div>

            {/* Provider-Specific Credentials */}
            {selectedPreset.requiresAwsCredentials ? (
              <div className="space-y-2.5">
                <div>
                  <label
                    htmlFor="ai-aws-region"
                    className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]"
                  >
                    {t("ai.awsRegionLabel")}
                  </label>
                  <input
                    id="ai-aws-region"
                    list="cairn-aws-regions"
                    type="text"
                    value={formAwsRegion}
                    onChange={(e) => setFormAwsRegion(e.target.value)}
                    placeholder="us-east-1"
                    className="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] focus:border-[var(--accent)] focus:outline-none"
                  />
                  <datalist id="cairn-aws-regions">
                    {COMMON_AWS_REGIONS.map((reg) => (
                      <option key={reg} value={reg} />
                    ))}
                  </datalist>
                </div>

                <div>
                  <label
                    htmlFor="ai-aws-access-key"
                    className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]"
                  >
                    {t("ai.awsAccessKeyLabel")}
                  </label>
                  <input
                    id="ai-aws-access-key"
                    type="text"
                    autoComplete="off"
                    value={formAwsAccessKeyId}
                    onChange={(e) => setFormAwsAccessKeyId(e.target.value)}
                    placeholder="AKIA..."
                    className="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
                  />
                </div>

                <div>
                  <label
                    htmlFor="ai-aws-secret-key"
                    className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]"
                  >
                    {t("ai.awsSecretKeyLabel")}
                  </label>
                  <input
                    id="ai-aws-secret-key"
                    type="password"
                    autoComplete="off"
                    value={formAwsSecretKey}
                    onChange={(e) => setFormAwsSecretKey(e.target.value)}
                    placeholder={
                      selectedCredStatus.hasKey
                        ? "••••••••••••••••"
                        : t("ai.awsSecretKeyPlaceholder")
                    }
                    className="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
                  />
                </div>

                <div>
                  <label
                    htmlFor="ai-aws-session-token"
                    className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]"
                  >
                    {t("ai.awsSessionTokenLabel")}
                  </label>
                  <input
                    id="ai-aws-session-token"
                    type="password"
                    autoComplete="off"
                    value={formAwsSessionToken}
                    onChange={(e) => setFormAwsSessionToken(e.target.value)}
                    placeholder={
                      selectedCredStatus.hasSessionToken
                        ? "••••••••••••••••"
                        : t("ai.awsSessionTokenPlaceholder")
                    }
                    className="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
                  />
                </div>
              </div>
            ) : (
              <div className="space-y-2.5">
                {selectedPreset.supportsCustomBaseUrl ? (
                  <div>
                    <label
                      htmlFor="ai-base-url"
                      className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]"
                    >
                      {t("ai.baseUrlLabel")}
                    </label>
                    <input
                      id="ai-base-url"
                      type="text"
                      value={formBaseUrl}
                      onChange={(e) => setFormBaseUrl(e.target.value)}
                      placeholder="http://127.0.0.1:11434/v1"
                      className="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
                    />
                    <p className="mt-1 text-[10px] text-[var(--text-muted)]">
                      {t("ai.baseUrlHint")}
                    </p>
                  </div>
                ) : null}

                <div>
                  <label
                    htmlFor="ai-api-key"
                    className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]"
                  >
                    {t("ai.apiKeyLabel")}
                  </label>
                  <input
                    id="ai-api-key"
                    type="password"
                    autoComplete="off"
                    value={formApiKey}
                    onChange={(e) => setFormApiKey(e.target.value)}
                    placeholder={
                      selectedCredStatus.hasKey ? "••••••••••••••••" : t("ai.apiKeyPlaceholder")
                    }
                    className="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
                  />
                </div>
              </div>
            )}

            {/* Inline Status / Error / Connection Test Result */}
            {settingsNotice ? (
              <div className="flex items-center gap-1.5 rounded-lg border border-[var(--env-dev)]/35 bg-[var(--env-dev-soft)] px-2.5 py-1.5 text-[11px] text-[var(--env-dev)]">
                <IconCheck size={12} />
                <span>{settingsNotice}</span>
              </div>
            ) : null}

            {aiError ? (
              <div
                role="alert"
                className="flex items-start gap-1.5 rounded-lg border border-[var(--env-prod)]/35 bg-[var(--env-prod-soft)] px-2.5 py-1.5 text-[11px] text-[var(--env-prod)]"
              >
                <IconAlertTriangle size={12} className="mt-0.5 shrink-0" />
                <span className="break-words">{aiError}</span>
              </div>
            ) : null}

            {aiTestResult ? (
              <div
                data-testid="ai-test-result"
                className={`rounded-lg border px-2.5 py-2 text-[11px] ${
                  aiTestResult.ok
                    ? "border-[var(--env-dev)]/35 bg-[var(--env-dev-soft)] text-[var(--env-dev)]"
                    : "border-[var(--env-prod)]/35 bg-[var(--env-prod-soft)] text-[var(--env-prod)]"
                }`}
              >
                <div className="flex items-center justify-between gap-2 font-semibold">
                  <span>{aiTestResult.ok ? "OK" : "Error"}</span>
                  <span className="font-mono text-[10px] tabular-nums">
                    {aiTestResult.latencyMs} ms · {aiTestResult.model}
                  </span>
                </div>
                {aiTestResult.detail ? (
                  <p className="mt-1 break-words opacity-90">{aiTestResult.detail}</p>
                ) : null}
              </div>
            ) : null}

            {/* Compact AI Security Permissions */}
            <div className="space-y-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3">
              <div className="text-[11px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                {t("ai.permSettingsTitle")}
              </div>
              <label className="flex cursor-pointer items-center gap-2 text-xs text-[var(--text-primary)]">
                <input
                  type="checkbox"
                  aria-label={t("ai.permAlwaysSchema")}
                  checked={!aiRequireSchemaApproval}
                  onChange={(e) => setAiRequireSchemaApproval(!e.target.checked)}
                  className="accent-[var(--accent-solid)]"
                />
                <span>{t("ai.permAlwaysSchema")}</span>
              </label>
              <label className="flex cursor-pointer items-center gap-2 text-xs text-[var(--text-primary)]">
                <input
                  type="checkbox"
                  aria-label={t("ai.permAlwaysReadOnly")}
                  checked={aiAlwaysAllowReadOnlyExec}
                  onChange={(e) => setAiAlwaysAllowReadOnlyExec(e.target.checked)}
                  className="accent-[var(--accent-solid)]"
                />
                <span>{t("ai.permAlwaysReadOnly")}</span>
              </label>
              <p className="text-[10px] text-[var(--text-muted)]">{t("ai.permWriteNotice")}</p>
            </div>

            {/* Action Buttons */}
            <div className="flex flex-wrap items-center gap-2 pt-1">
              <button
                type="button"
                disabled={savingConfig}
                onClick={() => void handleSaveSettings()}
                className="rounded-lg bg-[var(--accent-solid)] px-3.5 py-1.5 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:opacity-45"
              >
                {savingConfig ? t("ai.saving") : t("ai.saveKeys")}
              </button>
              <button
                type="button"
                disabled={aiTestingConnection}
                onClick={() => void handleTestConnection()}
                className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-45"
              >
                {aiTestingConnection ? t("ai.testing") : t("ai.testConnection")}
              </button>
              <button
                type="button"
                onClick={() => void handleRemoveKeys()}
                className="ml-auto inline-flex items-center gap-1 rounded-lg border border-[var(--env-prod)]/35 bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--env-prod)] hover:bg-[var(--env-prod-soft)]"
              >
                <IconTrash size={12} />
                <span>{t("ai.removeKeys")}</span>
              </button>
            </div>
          </div>
        ) : (
          <>
            {/* Conversation Thread / Empty State */}
            <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-3.5 text-xs">
              {messages.length === 0 ? (
                <div className="space-y-3 pt-1">
                  {!configured && !blockedByAirGap ? (
                    <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3.5">
                      <div className="flex items-center gap-2 text-xs font-semibold text-[var(--text-primary)]">
                        <IconKey size={14} className="text-[var(--accent)]" />
                        <span>{t("ai.setupTitle")}</span>
                      </div>
                      <p className="mt-1.5 text-[11px] leading-relaxed text-[var(--text-secondary)]">
                        {t("ai.setupDesc")}
                      </p>
                      <button
                        type="button"
                        onClick={() => setAiDrawerMode("settings")}
                        className="mt-3 rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)]"
                      >
                        {t("ai.setupAction")}
                      </button>
                    </div>
                  ) : (
                    <p className="text-[11px] leading-relaxed text-[var(--text-secondary)]">
                      {t("ai.emptyHint")}
                    </p>
                  )}

                  <div className="grid grid-cols-1 gap-1.5">
                    {starterChips.map((chip) => (
                      <button
                        key={chip.label}
                        type="button"
                        disabled={aiLoading || blockedByAirGap}
                        onClick={() => {
                          if (chip.fillOnly || !configured) {
                            setAiDraftPrompt(chip.label);
                            composerRef.current?.focus();
                          } else {
                            void handleSend(chip.label, chip.taskKind);
                          }
                        }}
                        className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2 text-left text-xs text-[var(--text-primary)] transition hover:border-[var(--border-strong)] hover:bg-[var(--bg-hover)] disabled:opacity-45"
                      >
                        {chip.label}
                      </button>
                    ))}
                  </div>
                </div>
              ) : (
                messages.map((msg) => (
                  <div
                    key={msg.id}
                    className={`rounded-xl border px-3 py-2.5 ${
                      msg.role === "user"
                        ? "ml-6 border-[var(--accent)]/30 bg-[var(--accent-soft)]/55 text-[var(--text-primary)]"
                        : "mr-2 border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-primary)]"
                    }`}
                  >
                    {msg.role === "assistant" && (msg.model || msg.contextSummary) ? (
                      <div className="mb-1.5 flex flex-wrap items-center justify-between gap-1 text-[10px] text-[var(--text-muted)]">
                        <span className="font-mono">
                          {msg.provider ? `${shortProviderLabel(msg.provider)} · ` : ""}
                          {msg.model ?? ""}
                        </span>
                        {msg.contextSummary ? (
                          <span>
                            {t("ai.contextBadge", {
                              tables: msg.contextSummary.tablesIncluded,
                              rows: msg.contextSummary.rowsSent,
                            })}
                          </span>
                        ) : null}
                      </div>
                    ) : null}

                    <div className="whitespace-pre-wrap text-xs leading-relaxed">
                      {msg.content}
                    </div>

                    {msg.role === "user" && msg.failed ? (
                      <div className="mt-1.5 flex items-center justify-between gap-2 border-t border-[var(--env-prod)]/25 pt-1.5 text-[10px] text-[var(--env-prod)]">
                        <span className="truncate">{msg.errorText || "Request failed"}</span>
                        <button
                          type="button"
                          disabled={aiLoading || blockedByAirGap}
                          onClick={() => void handleSend(msg.content, msg.taskKind)}
                          className="shrink-0 rounded border border-[var(--env-prod)]/40 bg-[var(--bg-surface)] px-2 py-0.5 font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
                        >
                          Retry
                        </button>
                      </div>
                    ) : null}

                    {msg.suggestedQueries && msg.suggestedQueries.length > 0 ? (
                      <div className="mt-2.5 space-y-2">
                        {msg.suggestedQueries.map((sq, idx) => {
                          const cardKey = `${msg.id}-q-${idx}`;
                          const isWriteOrRisky = sq.safety !== "read";
                          return (
                            <div
                              key={cardKey}
                              data-testid="ai-suggested-query"
                              data-safety={sq.safety}
                              className="overflow-hidden rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)]"
                            >
                              <div className="flex flex-wrap items-center justify-between gap-1.5 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-2.5 py-1.5">
                                <div className="flex items-center gap-1.5">
                                  <span className="font-mono text-[10px] font-semibold uppercase text-[var(--text-secondary)]">
                                    {sq.language || "SQL"}
                                  </span>
                                  <span
                                    className={`rounded border px-1.5 py-0.5 font-mono text-[9px] font-semibold ${safetyBadgeClass(sq.safety)}`}
                                  >
                                    {safetyLabel(sq.safety)}
                                  </span>
                                </div>
                                {sq.summary ? (
                                  <span className="truncate text-[10px] text-[var(--text-muted)]">
                                    {sq.summary}
                                  </span>
                                ) : null}
                              </div>

                              <pre className="max-h-48 overflow-auto px-2.5 py-2 font-mono text-[11px] leading-relaxed text-[var(--text-primary)]">
                                {sq.query}
                              </pre>

                              <div className="flex items-center gap-1.5 border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/35 px-2.5 py-1.5">
                                <button
                                  type="button"
                                  onClick={() => void handleInsertOrRun(sq, false)}
                                  className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                                >
                                  {t("ai.insert")}
                                </button>
                                <button
                                  type="button"
                                  onClick={() => void handleInsertOrRun(sq, true)}
                                  className={`inline-flex items-center gap-1 rounded-md px-2 py-0.5 text-[11px] font-semibold transition ${
                                    isWriteOrRisky
                                      ? "border border-[var(--env-staging)]/50 bg-[var(--env-staging-soft)] text-[var(--env-staging)] hover:opacity-90"
                                      : "bg-[var(--accent-solid)] text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
                                  }`}
                                >
                                  <IconPlay size={10} />
                                  <span>
                                    {isWriteOrRisky ? t("ai.runWithPolicy") : t("ai.run")}
                                  </span>
                                </button>
                                <button
                                  type="button"
                                  onClick={() => handleCopyQuery(cardKey, sq.query)}
                                  className="ml-auto inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                                >
                                  <IconCopy size={10} />
                                  <span>
                                    {copiedKey === cardKey ? t("common.copied") : t("common.copy")}
                                  </span>
                                </button>
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    ) : null}
                  </div>
                ))
              )}

              {pendingPermission ? (
                <div
                  data-testid="ai-permission-card"
                  data-permission-kind={pendingPermission.kind}
                  className="rounded-xl border border-[var(--accent)]/45 bg-[var(--bg-elevated)] p-3 text-xs shadow-xs"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="inline-flex items-center gap-1.5 font-semibold text-[var(--text-primary)]">
                      <IconShield size={13} className="text-[var(--accent)]" />
                      <span>
                        {pendingPermission.kind === "schema"
                          ? t("ai.permSchemaTitle")
                          : t("ai.permExecTitle")}
                      </span>
                    </span>
                    <span
                      className={`rounded border px-1.5 py-0.5 font-mono text-[9px] font-semibold ${
                        pendingPermission.kind === "schema"
                          ? "border-[var(--status-info)]/35 bg-[var(--status-info-soft)] text-[var(--status-info)]"
                          : safetyBadgeClass(pendingPermission.query.safety)
                      }`}
                    >
                      {pendingPermission.kind === "schema"
                        ? t("ai.permBadgeSchema")
                        : safetyLabel(pendingPermission.query.safety)}
                    </span>
                  </div>

                  {pendingPermission.kind === "schema" ? (
                    <p className="mt-1.5 text-[11px] text-[var(--text-secondary)]">
                      {t("ai.permSchemaScope", { tables: tableCount })}
                    </p>
                  ) : (
                    <>
                      <pre className="mt-2 max-h-28 overflow-auto rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-[11px] text-[var(--text-primary)]">
                        {pendingPermission.query.query}
                      </pre>
                      {!pendingPermission.strictlyReadOnly ? (
                        <p className="mt-1.5 text-[10px] text-[var(--env-staging)]">
                          {t("ai.permWriteNotice")}
                        </p>
                      ) : null}
                    </>
                  )}

                  <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
                    <button
                      type="button"
                      onClick={() => void handleApprovePermission(false)}
                      className="rounded-md bg-[var(--accent-solid)] px-2.5 py-1 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
                    >
                      {t("ai.permAllowOnce")}
                    </button>
                    {pendingPermission.kind === "schema" ? (
                      <button
                        type="button"
                        onClick={() => void handleApprovePermission(true)}
                        className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                      >
                        {t("ai.permAlwaysSchema")}
                      </button>
                    ) : pendingPermission.strictlyReadOnly ? (
                      <button
                        type="button"
                        onClick={() => void handleApprovePermission(true)}
                        className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                      >
                        {t("ai.permAlwaysReadOnly")}
                      </button>
                    ) : null}
                    <button
                      type="button"
                      onClick={() => setPendingPermission(null)}
                      className="ml-auto rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    >
                      {t("ai.permDeny")}
                    </button>
                  </div>
                </div>
              ) : null}

              {aiLoading ? (
                <div className="mr-6 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2 text-[11px] text-[var(--text-muted)]">
                  {t("ai.sending")}
                </div>
              ) : null}

              {aiError ? (
                <div
                  role="alert"
                  className="flex items-start gap-1.5 rounded-lg border border-[var(--env-prod)]/35 bg-[var(--env-prod-soft)] px-2.5 py-2 text-[11px] text-[var(--env-prod)]"
                >
                  <IconAlertTriangle size={12} className="mt-0.5 shrink-0" />
                  <span className="break-words">{aiError}</span>
                </div>
              ) : null}

              <div ref={threadEndRef} />
            </div>

            {/* Bottom Composer */}
            <div className="shrink-0 border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/50 p-3">
              <textarea
                ref={composerRef}
                rows={3}
                aria-label={t("ai.composerPlaceholder")}
                disabled={aiLoading || blockedByAirGap}
                value={draftPrompt}
                onChange={(e) => setAiDraftPrompt(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    void handleSend();
                  }
                }}
                placeholder={t("ai.composerPlaceholder")}
                className="w-full resize-none rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-2 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none disabled:opacity-50"
              />
              <div className="mt-2 flex items-center justify-between gap-2">
                <label className="inline-flex cursor-pointer items-center gap-1.5 text-[11px] text-[var(--text-secondary)]">
                  <input
                    type="checkbox"
                    aria-label={t("ai.autoRunReadOnly")}
                    checked={aiAutoRunReadOnly}
                    onChange={(e) => setAiAutoRunReadOnly(e.target.checked)}
                    className="accent-[var(--accent-solid)]"
                  />
                  <span>{t("ai.autoRunReadOnly")}</span>
                </label>

                <button
                  type="button"
                  disabled={aiLoading || blockedByAirGap || !draftPrompt.trim()}
                  onClick={() => void handleSend()}
                  className="rounded-lg bg-[var(--accent-solid)] px-3.5 py-1.5 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
                >
                  {aiLoading ? t("ai.sending") : t("ai.send")}
                </button>
              </div>
            </div>
          </>
        )}
      </div>
    </div>
  );
}
