import { useEffect, useMemo, useRef, useState } from "react";

import { computeLineDiff } from "../../utils/localHistory";
import { IconCheck, IconClose, IconLock, IconShield, IconSparkles } from "../ui/Icons";
import { isTopEscapeLayer, popEscapeLayer, pushEscapeLayer } from "../ui/ModalShell";

export interface InlineAiSelectionContext {
  sql: string;
  selectedText: string;
  from: number;
  to: number;
}

export interface InlineAiGenerateResult {
  proposedSql: string;
  summary?: string | undefined;
  model?: string | undefined;
  /** Always 0 — Cairn never transmits table rows to AI providers. */
  rowsSent?: number | undefined;
}

export interface InlineAiBarProps {
  open: boolean;
  currentSql: string;
  selection?: InlineAiSelectionContext | null | undefined;
  aiConfigured: boolean;
  airGapped: boolean;
  requireSchemaApproval?: boolean | undefined;
  schemaApproved?: boolean | undefined;
  tableCount?: number | undefined;
  onApproveSchema?: ((rememberAlways: boolean) => void) | undefined;
  onOpenAiSettings?: (() => void) | undefined;
  onGenerate: (req: {
    prompt: string;
    currentSql: string;
    selectedText: string;
    from: number;
    to: number;
  }) => Promise<InlineAiGenerateResult | null>;
  onAccept: (
    proposedSql: string,
    range: { from: number; to: number; isSelection: boolean },
  ) => void;
  onClose: () => void;
}

/**
 * Floating inline SQL AI edit bar (Cmd/Ctrl + I).
 * 100% optional BYOK, enforces Air-Gapped offline lock, sends schema/SQL only (0 rows),
 * shows a line-by-line Before vs After diff, and NEVER silently mutates user SQL.
 */
export function InlineAiBar({
  open,
  currentSql,
  selection,
  aiConfigured,
  airGapped,
  requireSchemaApproval = false,
  schemaApproved = true,
  tableCount = 0,
  onApproveSchema,
  onOpenAiSettings,
  onGenerate,
  onAccept,
  onClose,
}: InlineAiBarProps) {
  const [prompt, setPrompt] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [proposed, setProposed] = useState<InlineAiGenerateResult | null>(null);
  const [locallyApproved, setLocallyApproved] = useState(false);
  const [approvalHighlight, setApprovalHighlight] = useState(false);

  const inputRef = useRef<HTMLInputElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  // Reset transient state each time the bar opens & register Escape layer
  useEffect(() => {
    if (!open) {
      return;
    }
    setPrompt("");
    setLoading(false);
    setError(null);
    setProposed(null);
    setLocallyApproved(false);
    setApprovalHighlight(false);

    const rafId =
      typeof requestAnimationFrame === "function"
        ? requestAnimationFrame(() => {
            inputRef.current?.focus();
          })
        : null;

    const layerToken = Symbol("inline-ai-bar");
    pushEscapeLayer(layerToken);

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
      if (rafId !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(rafId);
      }
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [open]);

  const hasSelection = Boolean(
    selection && selection.selectedText.length > 0 && selection.to > selection.from,
  );
  const effectiveFrom = hasSelection && selection ? selection.from : 0;
  const effectiveTo = hasSelection && selection ? selection.to : currentSql.length;
  const beforeSql = hasSelection && selection ? selection.selectedText : currentSql;

  const needsSchemaApproval =
    !airGapped && aiConfigured && requireSchemaApproval && !schemaApproved && !locallyApproved;

  const diffLines = useMemo(() => {
    if (!proposed) return [];
    return computeLineDiff(beforeSql, proposed.proposedSql);
  }, [beforeSql, proposed]);

  const diffCounts = useMemo(() => {
    let added = 0;
    let removed = 0;
    for (const line of diffLines) {
      if (line.kind === "added") added += 1;
      else if (line.kind === "removed") removed += 1;
    }
    return { added, removed };
  }, [diffLines]);

  if (!open) {
    return null;
  }

  const executeGenerate = async (cleanPrompt: string) => {
    if (!cleanPrompt || loading || airGapped || !aiConfigured) return;
    setLoading(true);
    setError(null);
    setProposed(null);
    try {
      const result = await onGenerate({
        prompt: cleanPrompt,
        currentSql,
        selectedText: hasSelection && selection ? selection.selectedText : "",
        from: effectiveFrom,
        to: effectiveTo,
      });
      if (!result || !result.proposedSql.trim()) {
        setError("AI returned no SQL proposal. Try refining your prompt.");
      } else {
        setProposed(result);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "Failed to generate SQL edit.");
    } finally {
      setLoading(false);
    }
  };

  const handleSubmit = async (e?: React.FormEvent) => {
    e?.preventDefault();
    const cleanPrompt = prompt.trim();
    if (!cleanPrompt || loading || airGapped || !aiConfigured) return;
    if (needsSchemaApproval) {
      setApprovalHighlight(true);
      return;
    }
    await executeGenerate(cleanPrompt);
  };

  const handleApproveSchema = async (rememberAlways: boolean) => {
    setLocallyApproved(true);
    setApprovalHighlight(false);
    onApproveSchema?.(rememberAlways);
    const cleanPrompt = prompt.trim();
    if (cleanPrompt) {
      await executeGenerate(cleanPrompt);
    }
  };

  const handleAccept = () => {
    if (!proposed) return;
    onAccept(proposed.proposedSql, {
      from: effectiveFrom,
      to: effectiveTo,
      isSelection: hasSelection,
    });
    setProposed(null);
    onClose();
  };

  const handleDiscard = () => {
    setProposed(null);
    setError(null);
    requestAnimationFrame(() => inputRef.current?.focus());
  };

  const inputDisabled = airGapped || !aiConfigured || loading;

  return (
    <div
      role="region"
      aria-label="Inline SQL AI Edit"
      data-testid="inline-ai-bar"
      className="z-30 border-b border-[var(--border-strong)] bg-[var(--bg-elevated)]/95 px-3 py-2 text-xs text-[var(--text-primary)] shadow-md backdrop-blur-sm"
    >
      {/* Top Row: Prompt input + Privacy badge + Actions */}
      <form onSubmit={(e) => void handleSubmit(e)} className="flex flex-wrap items-center gap-2">
        <span className="inline-flex shrink-0 items-center gap-1 rounded-md bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--accent)]">
          <IconSparkles size={11} />
          <span>{hasSelection ? "Edit selection" : "Inline AI"}</span>
        </span>

        <input
          ref={inputRef}
          type="text"
          data-testid="inline-ai-input"
          aria-label="Describe query or edit"
          disabled={inputDisabled}
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.preventDefault();
              e.stopPropagation();
              onClose();
            }
          }}
          placeholder="Describe query or edit…"
          className="min-w-[200px] flex-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none disabled:opacity-50"
        />

        <span
          data-testid="inline-ai-privacy-badge"
          title="Only schema metadata and SQL text are sent to your configured BYOK provider. 0 table rows are ever sent."
          className="inline-flex shrink-0 items-center gap-1 rounded-full border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[10px] text-[var(--text-secondary)]"
        >
          <IconShield size={10} className="text-[var(--env-dev)]" />
          <span>
            {tableCount > 0 ? `Schema only · ${tableCount} tables (0 rows)` : "Schema only (0 rows)"}
          </span>
        </span>

        <button
          type="submit"
          data-testid="inline-ai-generate-btn"
          disabled={inputDisabled || !prompt.trim()}
          className="inline-flex shrink-0 items-center gap-1 rounded-lg bg-[var(--accent-solid)] px-2.5 py-1 text-[11px] font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:opacity-45"
        >
          {loading ? "Generating…" : "Generate"}
        </button>

        <button
          type="button"
          data-testid="inline-ai-close-btn"
          aria-label="Close inline AI bar"
          onClick={onClose}
          className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-muted)] transition hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        >
          <IconClose size={12} />
        </button>
      </form>

      {/* Air-Gapped Lock Notice */}
      {airGapped ? (
        <div
          role="status"
          data-testid="inline-ai-airgap-notice"
          className="mt-2 flex items-center gap-2 rounded-lg border border-[var(--env-prod)]/35 bg-[var(--env-prod-soft)] px-2.5 py-1.5 text-[11px] text-[var(--env-prod)]"
        >
          <IconLock size={12} className="shrink-0" />
          <span>
            Air-Gapped offline mode is active — external AI generation is disabled.
          </span>
        </div>
      ) : !aiConfigured ? (
        <div
          role="status"
          data-testid="inline-ai-setup-notice"
          className="mt-2 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-[11px] text-[var(--text-secondary)]"
        >
          <span>BYOK AI is optional and not yet configured. Add your own provider key to use Inline AI.</span>
          {onOpenAiSettings ? (
            <button
              type="button"
              data-testid="inline-ai-open-settings-btn"
              onClick={onOpenAiSettings}
              className="rounded-md border border-[var(--accent)]/45 bg-[var(--accent-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--accent)] hover:opacity-90"
            >
              Configure BYOK AI
            </button>
          ) : null}
        </div>
      ) : null}

      {/* Inline 1-Click Schema Approval Strip */}
      {needsSchemaApproval ? (
        <div
          data-testid="inline-ai-schema-approval"
          className={`mt-2 flex flex-wrap items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5 text-[11px] transition ${
            approvalHighlight
              ? "border-[var(--accent)] bg-[var(--accent-soft)]/50 text-[var(--text-primary)]"
              : "border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)]/55 text-[var(--text-primary)]"
          }`}
        >
          <span className="inline-flex items-center gap-1.5">
            <IconShield size={12} className="shrink-0 text-[var(--env-staging)]" />
            <span>
              Allow sending schema metadata &amp; SQL (0 data rows) to your BYOK provider?
            </span>
          </span>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              data-testid="inline-ai-allow-once"
              onClick={() => void handleApproveSchema(false)}
              className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
            >
              Allow once
            </button>
            <button
              type="button"
              data-testid="inline-ai-allow-always"
              onClick={() => void handleApproveSchema(true)}
              className="rounded-md bg-[var(--accent-solid)] px-2 py-0.5 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
            >
              Always allow schema
            </button>
          </div>
        </div>
      ) : null}

      {/* Error Notice */}
      {error ? (
        <div
          role="alert"
          data-testid="inline-ai-error"
          className="mt-2 rounded-lg border border-[var(--env-prod)]/35 bg-[var(--env-prod-soft)] px-2.5 py-1.5 text-[11px] text-[var(--env-prod)]"
        >
          {error}
        </div>
      ) : null}

      {/* Before vs After Line-by-Line Diff Preview */}
      {proposed ? (
        <div
          data-testid="inline-ai-diff"
          className="mt-2 overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)]"
        >
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5">
            <div className="flex min-w-0 items-center gap-2">
              <span className="text-[11px] font-semibold text-[var(--text-primary)]">
                Proposed SQL Diff
              </span>
              <span className="font-mono text-[10px] text-[var(--env-dev)]">
                +{diffCounts.added}
              </span>
              <span className="font-mono text-[10px] text-[var(--env-prod)]">
                -{diffCounts.removed}
              </span>
              {proposed.summary ? (
                <span className="truncate text-[11px] text-[var(--text-muted)]">
                  · {proposed.summary}
                </span>
              ) : null}
            </div>
            <div className="flex items-center gap-1.5">
              <button
                type="button"
                data-testid="inline-ai-discard-btn"
                onClick={handleDiscard}
                className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                Discard
              </button>
              <button
                type="button"
                data-testid="inline-ai-accept-btn"
                onClick={handleAccept}
                className="inline-flex items-center gap-1 rounded-md bg-[var(--env-dev)] px-2.5 py-0.5 text-[11px] font-semibold text-white hover:opacity-90"
              >
                <IconCheck size={11} />
                <span>Accept</span>
              </button>
            </div>
          </div>

          <div className="max-h-56 overflow-auto font-mono text-[11px] leading-relaxed">
            {diffLines.map((line, idx) => (
              <div
                key={idx}
                data-diff-kind={line.kind}
                className={`flex gap-2 px-2.5 py-0.5 whitespace-pre-wrap ${
                  line.kind === "added"
                    ? "bg-[var(--env-dev-soft)]/60 text-[var(--env-dev)]"
                    : line.kind === "removed"
                      ? "bg-[var(--env-prod-soft)]/60 text-[var(--env-prod)]"
                      : "text-[var(--text-secondary)]"
                }`}
              >
                <span className="w-4 shrink-0 select-none text-center opacity-75">
                  {line.kind === "added" ? "+" : line.kind === "removed" ? "-" : " "}
                </span>
                <span className="min-w-0 flex-1 break-all">{line.text || " "}</span>
              </div>
            ))}
          </div>
        </div>
      ) : null}
    </div>
  );
}
