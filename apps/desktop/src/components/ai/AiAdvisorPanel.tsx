import { useEffect, useMemo, useState } from "react";

import type {
  AiAssistResponse,
  AiQuerySafety,
  AiSuggestedQuery,
  AiTaskKind,
  EngineId,
  RelationalSchema,
} from "../../ipc/tauriClient";
import { translate, useI18nStore } from "../../i18n";
import { useToastStore } from "../../store/toastStore";
import { writeTextToClipboard } from "../../utils/clipboard";
import {
  IconAlertTriangle,
  IconCheck,
  IconCopy,
  IconLock,
  IconShield,
  IconSparkles,
} from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export type AiAdvisorMode = "index_advisor" | "migration_review";

export interface AiAdvisorRequest {
  mode: AiAdvisorMode;
  prompt: string;
  taskKind: AiTaskKind;
  currentSql?: string | undefined;
  explainPlanSummary?: string | undefined;
  migrationDdl?: string | undefined;
  tableName?: string | undefined;
  includeSchemaContext: boolean;
}

export interface AiAdvisorPanelProps {
  open: boolean;
  mode: AiAdvisorMode;
  onModeChange?: ((mode: AiAdvisorMode) => void) | undefined;
  onClose: () => void;
  aiConfigured: boolean;
  airGapped: boolean;
  engine?: EngineId | undefined;
  schema?: RelationalSchema | null | undefined;
  tableName?: string | undefined;
  currentSql?: string | undefined;
  initialExplainPlan?: string | undefined;
  initialMigrationDdl?: string | undefined;
  onOpenAiSettings?: (() => void) | undefined;
  /** Sends schema/DDL/EXPLAIN-only analysis request via BYOK AI (0 rows sent). */
  onAnalyze: (req: AiAdvisorRequest) => Promise<AiAssistResponse | null>;
  /** Opens a recommended SQL or rollback script in the SQL editor WITHOUT executing it. */
  onOpenInEditor: (sql: string, title?: string) => void;
}

export interface ExtractedSqlRecommendation {
  id: string;
  sql: string;
  safety: AiQuerySafety;
  summary?: string | undefined;
  isRollback: boolean;
}

interface MigrationHighlights {
  lockingHazards: string[];
  dataLossRisks: string[];
  zeroDowntimeTips: string[];
}

function classifySqlBlockSafety(sql: string): AiQuerySafety {
  const cleaned = sql
    .replace(/--[^\n]*/g, " ")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .trim();
  if (/\b(DROP\s+TABLE|DROP\s+DATABASE|DROP\s+SCHEMA|DROP\s+COLUMN|TRUNCATE)\b/i.test(cleaned)) {
    return "destructive";
  }
  if (/\b(CREATE|ALTER|DROP|RENAME)\b/i.test(cleaned)) {
    return "ddl";
  }
  if (/\b(INSERT|UPDATE|DELETE|MERGE|REPLACE)\b/i.test(cleaned)) {
    return "write";
  }
  if (/^\s*(SELECT|WITH|EXPLAIN|SHOW|PRAGMA|DESCRIBE)\b/i.test(cleaned)) {
    return "read";
  }
  return "unknown";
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

function safetyBadgeLabel(safety: AiQuerySafety): string {
  switch (safety) {
    case "read":
      return "READ";
    case "write":
      return "WRITE";
    case "ddl":
      return "DDL";
    case "destructive":
      return "DESTRUCTIVE";
    default:
      return "SQL";
  }
}

function isRollbackSnippet(sql: string, summary?: string | null): boolean {
  const s = (summary ?? "").toLowerCase();
  if (s.includes("rollback") || s.includes("revert") || s.includes("down")) return true;
  if (/--\s*(rollback|revert|down)/i.test(sql)) return true;
  return false;
}

function extractSqlRecommendations(response: AiAssistResponse): ExtractedSqlRecommendation[] {
  const out: ExtractedSqlRecommendation[] = [];
  const seen = new Set<string>();

  const pushUnique = (
    sql: string,
    safety: AiQuerySafety,
    summary?: string | null,
  ) => {
    const trimmed = sql.trim();
    if (!trimmed) return;
    const key = trimmed.replace(/\s+/g, " ");
    if (seen.has(key)) return;
    seen.add(key);
    out.push({
      id: `rec-${out.length}`,
      sql: trimmed,
      safety,
      ...(summary?.trim() ? { summary: summary.trim() } : {}),
      isRollback: isRollbackSnippet(trimmed, summary),
    });
  };

  for (const sq of response.suggestedQueries as AiSuggestedQuery[]) {
    pushUnique(sq.query, sq.safety, sq.summary);
  }

  const fenceRe = /```(?:sql|postgresql|postgres|mysql|sqlite)?\s*\n([\s\S]*?)```/gi;
  let match: RegExpExecArray | null;
  while ((match = fenceRe.exec(response.reply)) !== null) {
    const body = match[1]?.trim() ?? "";
    if (!body) continue;
    const before = response.reply.slice(Math.max(0, match.index - 120), match.index);
    const isRb = /rollback|revert|undo/i.test(before);
    pushUnique(body, classifySqlBlockSafety(body), isRb ? "Rollback SQL" : undefined);
  }

  return out;
}

function detectStaticDdlHazards(ddl: string): MigrationHighlights {
  const lockingHazards: string[] = [];
  const dataLossRisks: string[] = [];
  const zeroDowntimeTips: string[] = [];
  const src = ddl.trim();
  if (!src) {
    return { lockingHazards, dataLossRisks, zeroDowntimeTips };
  }

  if (/\bCREATE\s+(?:UNIQUE\s+)?INDEX\b(?![\s\S]{0,40}\bCONCURRENTLY\b)/i.test(src)) {
    lockingHazards.push("CREATE INDEX without CONCURRENTLY can block writes on large tables.");
    zeroDowntimeTips.push("Consider CREATE INDEX CONCURRENTLY (or online DDL algorithm) to avoid write locks.");
  }
  if (/\bALTER\s+TABLE\b[\s\S]*?\bADD\s+COLUMN\b[\s\S]*?\bNOT\s+NULL\b(?![\s\S]*?\bDEFAULT\b)/i.test(src)) {
    lockingHazards.push("Adding a NOT NULL column without a DEFAULT requires validation or table rewrite.");
    zeroDowntimeTips.push("Add the column nullable first, backfill in batches, then add a NOT VALID constraint and VALIDATE.");
  }
  if (/\bALTER\s+TABLE\b[\s\S]*?\b(ALTER\s+COLUMN|MODIFY\s+COLUMN)\b[\s\S]*?\bTYPE\b/i.test(src)) {
    lockingHazards.push("Changing column data type typically acquires an ACCESS EXCLUSIVE table lock.");
    dataLossRisks.push("Column type alteration may truncate or fail on existing values.");
  }
  if (/\bDROP\s+(TABLE|COLUMN|SCHEMA|DATABASE)\b|\bTRUNCATE\b/i.test(src)) {
    dataLossRisks.push("Destructive DROP / TRUNCATE statement permanently deletes data or schema objects.");
    zeroDowntimeTips.push("Use expand-and-contract: stop reading/writing the target column/table in app code before dropping.");
  }

  return { lockingHazards, dataLossRisks, zeroDowntimeTips };
}

function extractReplyMigrationHighlights(reply: string, ddl: string): MigrationHighlights {
  const base = detectStaticDdlHazards(ddl);
  const lines = reply.split(/\r?\n/).map((l) => l.trim());
  let currentBucket: keyof MigrationHighlights | null = null;

  for (const line of lines) {
    if (!line) continue;
    const lower = line.toLowerCase();
    if (/lock(ing)?|exclusive|blocking/.test(lower) && (line.startsWith("#") || line.endsWith(":"))) {
      currentBucket = "lockingHazards";
      continue;
    }
    if (/data[- ]loss|destructive|truncat|drop risk/.test(lower) && (line.startsWith("#") || line.endsWith(":"))) {
      currentBucket = "dataLossRisks";
      continue;
    }
    if (/zero[- ]downtime|online|expand|mitigat|safe rollout/.test(lower) && (line.startsWith("#") || line.endsWith(":"))) {
      currentBucket = "zeroDowntimeTips";
      continue;
    }
    if (/^[-*•]\s+/.test(line)) {
      const cleaned = line.replace(/^[-*•]\s+/, "").trim();
      if (!cleaned) continue;
      const target: keyof MigrationHighlights | null =
        currentBucket ??
        (/lock|access exclusive|blocks writes/i.test(cleaned)
          ? "lockingHazards"
          : /data[- ]loss|drop|truncate|irreversible/i.test(cleaned)
            ? "dataLossRisks"
            : /concurrently|zero[- ]downtime|backfill|not valid|expand/i.test(cleaned)
              ? "zeroDowntimeTips"
              : null);
      if (target && !base[target].includes(cleaned)) {
        base[target].push(cleaned);
      }
    }
  }

  return base;
}

/**
 * BYOK AI Index Advisor & Migration Reviewer Panel.
 * Enforces Air-Gapped offline lock, sends schema/DDL/EXPLAIN only (0 rows sent),
 * and NEVER auto-executes DDL — only provides Copy SQL & Open in Editor actions.
 */
export function AiAdvisorPanel({
  open,
  mode,
  onModeChange,
  onClose,
  aiConfigured,
  airGapped,
  engine,
  schema,
  tableName,
  currentSql,
  initialExplainPlan = "",
  initialMigrationDdl = "",
  onOpenAiSettings,
  onAnalyze,
  onOpenInEditor,
}: AiAdvisorPanelProps) {
  const [activeMode, setActiveMode] = useState<AiAdvisorMode>(mode);
  const [explainText, setExplainText] = useState(initialExplainPlan);
  const [migrationDdl, setMigrationDdl] = useState(initialMigrationDdl);
  const [focusNote, setFocusNote] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [response, setResponse] = useState<AiAssistResponse | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);

  useEffect(() => {
    setActiveMode(mode);
  }, [mode]);

  useEffect(() => {
    if (!open) return;
    setExplainText(initialExplainPlan);
    setMigrationDdl(initialMigrationDdl);
    setError(null);
    setResponse(null);
  }, [open, initialExplainPlan, initialMigrationDdl]);

  const tableCount = useMemo(() => {
    if (!schema) return 0;
    return schema.namespaces.reduce((sum, ns) => sum + ns.tables.length, 0);
  }, [schema]);

  const recommendations = useMemo(
    () => (response ? extractSqlRecommendations(response) : []),
    [response],
  );

  const migrationHighlights = useMemo(() => {
    if (activeMode !== "migration_review") return null;
    if (response) {
      return extractReplyMigrationHighlights(response.reply, migrationDdl);
    }
    return detectStaticDdlHazards(migrationDdl);
  }, [activeMode, response, migrationDdl]);

  const switchMode = (next: AiAdvisorMode) => {
    setActiveMode(next);
    setResponse(null);
    setError(null);
    onModeChange?.(next);
  };

  const handleCopySql = async (id: string, sql: string) => {
    const ok = await writeTextToClipboard(sql);
    if (!ok) {
      useToastStore
        .getState()
        .pushToast(translate(useI18nStore.getState().locale, "common.copyFailed"), "error", 3000);
      return;
    }
    setCopiedId(id);
    setTimeout(() => setCopiedId((cur) => (cur === id ? null : cur)), 1500);
  };

  const handleAnalyze = async () => {
    if (loading || airGapped || !aiConfigured) return;
    if (activeMode === "migration_review" && !migrationDdl.trim()) {
      setError("Paste or supply Schema Diff DDL to review.");
      return;
    }

    setLoading(true);
    setError(null);
    try {
      const prompt =
        activeMode === "index_advisor"
          ? [
              `Analyze schema${tableName ? ` (focus table: ${tableName})` : ""}${engine ? ` on ${engine}` : ""} and recommend targeted indexes with CREATE INDEX DDL.`,
              explainText.trim() ? `EXPLAIN Plan:\n${explainText.trim()}` : "",
              focusNote.trim() ? `Additional context: ${focusNote.trim()}` : "",
              "Explain tradeoffs (write overhead, selectivity) concisely and output SQL in fenced ```sql blocks. Never assume table rows.",
            ]
              .filter(Boolean)
              .join("\n\n")
          : [
              `Review the following migration DDL${engine ? ` for ${engine}` : ""} for:`,
              "1. Locking hazards (table rewrites, ACCESS EXCLUSIVE locks, blocking index builds)",
              "2. Data-loss risks (DROP/TRUNCATE/narrowing types)",
              "3. Zero-downtime rollout suggestions",
              "4. Rollback SQL in a fenced ```sql block labeled Rollback SQL",
              `Migration DDL:\n\`\`\`sql\n${migrationDdl.trim()}\n\`\`\``,
              focusNote.trim() ? `Additional context: ${focusNote.trim()}` : "",
            ]
              .filter(Boolean)
              .join("\n\n");

      const res = await onAnalyze({
        mode: activeMode,
        prompt,
        taskKind: activeMode === "index_advisor" ? "optimize_plan" : "inspect_schema",
        ...(currentSql?.trim() ? { currentSql } : {}),
        ...(activeMode === "index_advisor" && explainText.trim()
          ? { explainPlanSummary: explainText.trim() }
          : {}),
        ...(activeMode === "migration_review" && migrationDdl.trim()
          ? { migrationDdl: migrationDdl.trim() }
          : {}),
        ...(tableName ? { tableName } : {}),
        includeSchemaContext: true,
      });
      if (!res) {
        setError("No analysis was returned by the AI provider.");
      } else {
        setResponse(res);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "AI analysis request failed.");
    } finally {
      setLoading(false);
    }
  };

  const analyzeDisabled =
    airGapped ||
    !aiConfigured ||
    loading ||
    (activeMode === "migration_review" && !migrationDdl.trim());

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      variant="drawer"
      maxWidthClass="max-w-xl"
      title={activeMode === "index_advisor" ? "AI Index Advisor" : "AI Migration Reviewer"}
      subtitle="BYOK schema & DDL analysis · DDL is never auto-executed"
      ariaLabel="AI Advisor Panel"
      headerRight={
        <div
          role="tablist"
          aria-label="AI Advisor modes"
          className="flex items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
        >
          <button
            type="button"
            role="tab"
            data-testid="ai-advisor-tab-index"
            aria-selected={activeMode === "index_advisor"}
            onClick={() => switchMode("index_advisor")}
            className={`rounded-md px-2 py-0.5 font-medium transition ${
              activeMode === "index_advisor"
                ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
            }`}
          >
            Index Advisor
          </button>
          <button
            type="button"
            role="tab"
            data-testid="ai-advisor-tab-migration"
            aria-selected={activeMode === "migration_review"}
            onClick={() => switchMode("migration_review")}
            className={`rounded-md px-2 py-0.5 font-medium transition ${
              activeMode === "migration_review"
                ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
            }`}
          >
            Migration Review
          </button>
        </div>
      }
    >
      <div className="space-y-4 p-4 text-xs" data-testid="ai-advisor-panel" data-mode={activeMode}>
        {/* Privacy / Air-Gap Status Strip */}
        {airGapped ? (
          <div
            role="status"
            data-testid="ai-advisor-airgap-notice"
            className="flex items-start gap-2 rounded-xl border border-[var(--env-prod)]/35 bg-[var(--env-prod-soft)] px-3 py-2 text-[11px] text-[var(--env-prod)]"
          >
            <IconLock size={13} className="mt-0.5 shrink-0" />
            <span>
              Air-Gapped offline mode is enabled — external AI Advisor requests are locked.
            </span>
          </div>
        ) : (
          <div
            data-testid="ai-advisor-privacy-badge"
            className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2 text-[11px] text-[var(--text-secondary)]"
          >
            <span className="inline-flex items-center gap-1.5">
              <IconShield size={12} className="shrink-0 text-[var(--env-dev)]" />
              <span>
                Schema &amp; DDL only · {tableCount > 0 ? `${tableCount} tables · ` : ""}0 rows sent
              </span>
            </span>
            <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[10px] text-[var(--text-muted)]">
              Read-only review (never runs DDL)
            </span>
          </div>
        )}

        {/* BYOK Not Configured Notice */}
        {!aiConfigured && !airGapped ? (
          <div
            data-testid="ai-advisor-setup-banner"
            className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--border-strong)] bg-[var(--bg-elevated)]/70 px-3 py-2.5 text-[11px]"
          >
            <span className="text-[var(--text-secondary)]">
              Connect your own BYOK AI provider key to run Index Advisor and Migration Reviews.
            </span>
            {onOpenAiSettings ? (
              <button
                type="button"
                data-testid="ai-advisor-setup-btn"
                onClick={onOpenAiSettings}
                className="rounded-lg bg-[var(--accent-solid)] px-2.5 py-1 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
              >
                Configure BYOK AI
              </button>
            ) : null}
          </div>
        ) : null}

        {/* Mode-specific Input Form */}
        {activeMode === "index_advisor" ? (
          <div className="space-y-3">
            <div className="flex flex-wrap items-center gap-2 text-[11px] text-[var(--text-secondary)]">
              {tableName ? (
                <span className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 font-mono text-[11px] text-[var(--text-primary)]">
                  Table: {tableName}
                </span>
              ) : null}
              {engine ? (
                <span className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 font-mono text-[10px] uppercase">
                  {engine}
                </span>
              ) : null}
            </div>

            <div className="space-y-1">
              <label
                htmlFor="ai-advisor-explain-input"
                className="block text-[11px] font-semibold text-[var(--text-secondary)]"
              >
                EXPLAIN / Query Plan (optional)
              </label>
              <textarea
                id="ai-advisor-explain-input"
                data-testid="ai-advisor-explain-input"
                rows={4}
                disabled={airGapped}
                value={explainText}
                onChange={(e) => setExplainText(e.target.value)}
                placeholder="Paste EXPLAIN ANALYZE output or slow query plan…"
                className="w-full rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2.5 font-mono text-[11px] text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none disabled:opacity-50"
              />
            </div>

            <div className="space-y-1">
              <label
                htmlFor="ai-advisor-note-input"
                className="block text-[11px] font-semibold text-[var(--text-secondary)]"
              >
                Workload note (optional)
              </label>
              <input
                id="ai-advisor-note-input"
                type="text"
                disabled={airGapped}
                value={focusNote}
                onChange={(e) => setFocusNote(e.target.value)}
                placeholder="e.g. High-write orders table, filter by customer_id + created_at…"
                className="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none disabled:opacity-50"
              />
            </div>
          </div>
        ) : (
          <div className="space-y-3">
            <div className="space-y-1">
              <label
                htmlFor="ai-advisor-ddl-input"
                className="block text-[11px] font-semibold text-[var(--text-secondary)]"
              >
                Schema Diff / Migration DDL
              </label>
              <textarea
                id="ai-advisor-ddl-input"
                data-testid="ai-advisor-ddl-input"
                rows={6}
                disabled={airGapped}
                value={migrationDdl}
                onChange={(e) => setMigrationDdl(e.target.value)}
                placeholder="ALTER TABLE orders ADD COLUMN status TEXT NOT NULL;"
                className="w-full rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2.5 font-mono text-[11px] text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none disabled:opacity-50"
              />
            </div>
          </div>
        )}

        <div className="flex items-center justify-end gap-2">
          <button
            type="button"
            data-testid="ai-advisor-run-btn"
            disabled={analyzeDisabled}
            onClick={() => void handleAnalyze()}
            className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:opacity-45"
          >
            <IconSparkles size={13} />
            <span>
              {loading
                ? "Analyzing…"
                : activeMode === "index_advisor"
                  ? "Analyze Indexes"
                  : "Review Migration"}
            </span>
          </button>
        </div>

        {error ? (
          <div
            role="alert"
            data-testid="ai-advisor-error"
            className="rounded-xl border border-[var(--env-prod)]/35 bg-[var(--env-prod-soft)] px-3 py-2 text-[11px] text-[var(--env-prod)]"
          >
            {error}
          </div>
        ) : null}

        {/* Migration Review Structured Risk Highlights */}
        {activeMode === "migration_review" &&
        migrationHighlights &&
        (migrationHighlights.lockingHazards.length > 0 ||
          migrationHighlights.dataLossRisks.length > 0 ||
          migrationHighlights.zeroDowntimeTips.length > 0) ? (
          <div data-testid="ai-advisor-migration-highlights" className="space-y-2">
            {migrationHighlights.lockingHazards.length > 0 ? (
              <div className="rounded-xl border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)]/50 p-3">
                <div className="mb-1 flex items-center gap-1.5 text-[11px] font-semibold text-[var(--env-staging)]">
                  <IconAlertTriangle size={12} />
                  <span>Locking Hazards</span>
                </div>
                <ul className="list-disc space-y-1 pl-4 text-[11px] text-[var(--text-primary)]">
                  {migrationHighlights.lockingHazards.map((item, idx) => (
                    <li key={idx}>{item}</li>
                  ))}
                </ul>
              </div>
            ) : null}

            {migrationHighlights.dataLossRisks.length > 0 ? (
              <div className="rounded-xl border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)]/55 p-3">
                <div className="mb-1 flex items-center gap-1.5 text-[11px] font-semibold text-[var(--env-prod)]">
                  <IconAlertTriangle size={12} />
                  <span>Data-Loss Risks</span>
                </div>
                <ul className="list-disc space-y-1 pl-4 text-[11px] text-[var(--text-primary)]">
                  {migrationHighlights.dataLossRisks.map((item, idx) => (
                    <li key={idx}>{item}</li>
                  ))}
                </ul>
              </div>
            ) : null}

            {migrationHighlights.zeroDowntimeTips.length > 0 ? (
              <div className="rounded-xl border border-[var(--env-dev)]/35 bg-[var(--env-dev-soft)]/45 p-3">
                <div className="mb-1 flex items-center gap-1.5 text-[11px] font-semibold text-[var(--env-dev)]">
                  <IconShield size={12} />
                  <span>Zero-Downtime Suggestions</span>
                </div>
                <ul className="list-disc space-y-1 pl-4 text-[11px] text-[var(--text-primary)]">
                  {migrationHighlights.zeroDowntimeTips.map((item, idx) => (
                    <li key={idx}>{item}</li>
                  ))}
                </ul>
              </div>
            ) : null}
          </div>
        ) : null}

        {/* AI Response Advice & Extracted SQL Cards */}
        {response ? (
          <div data-testid="ai-advisor-result" className="space-y-3">
            <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3">
              <div className="mb-1.5 flex items-center justify-between gap-2 text-[10px] text-[var(--text-muted)]">
                <span className="font-semibold uppercase tracking-wide text-[var(--text-secondary)]">
                  {activeMode === "index_advisor" ? "Index Recommendations" : "Migration Assessment"}
                </span>
                <span className="font-mono">
                  {response.model} · rowsSent: {response.contextSummary?.rowsSent ?? 0}
                </span>
              </div>
              <div className="whitespace-pre-wrap leading-relaxed text-[var(--text-primary)]">
                {response.reply}
              </div>
            </div>

            {recommendations.length > 0 ? (
              <div className="space-y-2">
                <div className="text-[11px] font-semibold uppercase tracking-wide text-[var(--text-muted)]">
                  Recommended SQL ({recommendations.length})
                </div>
                {recommendations.map((rec) => (
                  <div
                    key={rec.id}
                    data-testid="ai-advisor-sql-card"
                    data-safety={rec.safety}
                    className="overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)]"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/65 px-2.5 py-1.5">
                      <div className="flex items-center gap-1.5">
                        <span
                          className={`rounded border px-1.5 py-0.5 text-[10px] font-semibold ${safetyBadgeClass(rec.safety)}`}
                        >
                          {safetyBadgeLabel(rec.safety)}
                        </span>
                        {rec.isRollback ? (
                          <span className="rounded bg-[var(--status-info-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--status-info)]">
                            Rollback
                          </span>
                        ) : null}
                        {rec.summary ? (
                          <span className="truncate text-[11px] text-[var(--text-secondary)]">
                            {rec.summary}
                          </span>
                        ) : null}
                      </div>

                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          data-testid="ai-advisor-copy-sql-btn"
                          onClick={() => handleCopySql(rec.id, rec.sql)}
                          className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                        >
                          {copiedId === rec.id ? <IconCheck size={10} /> : <IconCopy size={10} />}
                          <span>{copiedId === rec.id ? "Copied" : "Copy SQL"}</span>
                        </button>
                        <button
                          type="button"
                          data-testid="ai-advisor-open-editor-btn"
                          onClick={() =>
                            onOpenInEditor(
                              rec.sql,
                              rec.isRollback
                                ? "Rollback SQL"
                                : activeMode === "index_advisor"
                                  ? "Index Recommendation"
                                  : "Migration SQL",
                            )
                          }
                          className="rounded-md bg-[var(--accent-soft)] px-2 py-0.5 text-[10px] font-semibold text-[var(--accent)] hover:opacity-90"
                        >
                          Open in Editor
                        </button>
                      </div>
                    </div>
                    <pre className="overflow-x-auto whitespace-pre-wrap break-all p-2.5 font-mono text-[11px] text-[var(--text-primary)]">
                      {rec.sql}
                    </pre>
                  </div>
                ))}
              </div>
            ) : null}
          </div>
        ) : null}
      </div>
    </ModalShell>
  );
}
