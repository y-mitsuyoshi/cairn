import { useCallback, useEffect, useMemo, useState } from "react";

import { useI18n } from "../../i18n";
import {
  type DiffSchemasIpcRequest,
  type EngineId,
  type RelationalSchema,
  type SchemaDiffReport,
  diffSchemasIpc,
  diffSchemasLocal,
  isTauriRuntime,
} from "../../ipc/tauriClient";
import type { WorkspaceTab } from "../../store/sessionStore";
import { useToastStore } from "../../store/toastStore";
import { type SpannerDialectKind, engineToSqlDialect } from "../../utils/sqlUtils";
import { IconAlertTriangle, IconCopy, IconSparkles } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface SchemaDiffModalProps {
  open: boolean;
  tabs: WorkspaceTab[];
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  onClose: () => void;
  onOpenSqlInEditor: (sql: string) => void;
  onOpenSqlInNewTab?: ((sql: string) => void) | undefined;
  onDiffSchemas?: ((request: DiffSchemasIpcRequest) => Promise<SchemaDiffReport>) | undefined;
  onReviewWithAi?: ((migrationSql: string) => void) | undefined;
}

const PASTE_JSON_OPTION = "__paste_json__";

const DIALECT_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
  { value: "postgres", label: "PostgreSQL" },
  { value: "mysql", label: "MySQL / MariaDB / TiDB" },
  { value: "sqlite", label: "SQLite" },
  { value: "t_sql", label: "SQL Server (T-SQL)" },
  { value: "oracle", label: "Oracle" },
  { value: "snowflake", label: "Snowflake" },
  { value: "duck_db", label: "DuckDB" },
  { value: "click_house", label: "ClickHouse" },
  { value: "google_sql", label: "GoogleSQL / BigQuery / Spanner" },
];

interface TabSchemaOption {
  id: string;
  label: string;
  connectionId: string | null;
  schema: RelationalSchema | null;
  engine: EngineId;
}

function parseSnapshotJson(raw: string): { schema: RelationalSchema | null; error: string | null } {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { schema: null, error: null };
  }
  try {
    const parsed = JSON.parse(trimmed) as unknown;
    if (
      typeof parsed === "object" &&
      parsed !== null &&
      Array.isArray((parsed as Record<string, unknown>)["namespaces"])
    ) {
      return { schema: parsed as RelationalSchema, error: null };
    }
    return { schema: null, error: "Expected JSON with a top-level `namespaces` array." };
  } catch (err) {
    return {
      schema: null,
      error: err instanceof Error ? err.message : "Invalid JSON",
    };
  }
}

export function SchemaDiffModal({
  open,
  tabs,
  engine,
  spannerDialect,
  onClose,
  onOpenSqlInEditor,
  onOpenSqlInNewTab,
  onDiffSchemas,
  onReviewWithAi,
}: SchemaDiffModalProps) {
  const { t } = useI18n();

  const tabOptions = useMemo<TabSchemaOption[]>(() => {
    const out: TabSchemaOption[] = [];
    for (const tab of tabs) {
      if (!tab.schema && !tab.connection) continue;
      const tableCount =
        tab.schema?.namespaces.reduce((acc, ns) => acc + ns.tables.length, 0) ?? 0;
      out.push({
        id: tab.id,
        label: `${tab.title}${tableCount > 0 ? ` (${tableCount})` : ""}`,
        connectionId: tab.connection?.connectionId ?? null,
        schema: tab.schema,
        engine: tab.connection?.engine ?? engine,
      });
    }
    return out;
  }, [tabs, engine]);

  const defaultDialect = useMemo(
    () => engineToSqlDialect(engine, spannerDialect),
    [engine, spannerDialect],
  );

  const [sourceChoice, setSourceChoice] = useState<string>("");
  const [targetChoice, setTargetChoice] = useState<string>("");
  const [sourceJsonText, setSourceJsonText] = useState<string>("");
  const [targetJsonText, setTargetJsonText] = useState<string>("");
  const [dialect, setDialect] = useState<string>(defaultDialect);
  const [includeDestructive, setIncludeDestructive] = useState<boolean>(false);
  const [report, setReport] = useState<SchemaDiffReport | null>(null);
  const [isComparing, setIsComparing] = useState<boolean>(false);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setDialect(defaultDialect);
  }, [open, defaultDialect]);

  const effectiveSourceChoice =
    sourceChoice === PASTE_JSON_OPTION
      ? PASTE_JSON_OPTION
      : tabOptions.some((o) => o.id === sourceChoice)
        ? sourceChoice
        : (tabOptions[0]?.id ?? PASTE_JSON_OPTION);

  const effectiveTargetChoice =
    targetChoice === PASTE_JSON_OPTION
      ? PASTE_JSON_OPTION
      : tabOptions.some((o) => o.id === targetChoice)
        ? targetChoice
        : (tabOptions[1]?.id ?? tabOptions[0]?.id ?? PASTE_JSON_OPTION);

  const runDiff = useCallback(async () => {
    setErrorMessage(null);

    let sourceConnectionId: string | null = null;
    let sourceSnapshot: RelationalSchema | null = null;
    if (effectiveSourceChoice === PASTE_JSON_OPTION) {
      const parsed = parseSnapshotJson(sourceJsonText);
      if (parsed.error) {
        setErrorMessage(`${t("diff.invalidSnapshot")} (${parsed.error})`);
        setReport(null);
        return;
      }
      sourceSnapshot = parsed.schema;
    } else {
      const opt = tabOptions.find((o) => o.id === effectiveSourceChoice);
      sourceConnectionId = opt?.connectionId ?? null;
      sourceSnapshot = opt?.schema ?? null;
    }

    let targetConnectionId: string | null = null;
    let targetSnapshot: RelationalSchema | null = null;
    if (effectiveTargetChoice === PASTE_JSON_OPTION) {
      const parsed = parseSnapshotJson(targetJsonText);
      if (parsed.error) {
        setErrorMessage(`${t("diff.invalidSnapshot")} (${parsed.error})`);
        setReport(null);
        return;
      }
      targetSnapshot = parsed.schema;
    } else {
      const opt = tabOptions.find((o) => o.id === effectiveTargetChoice);
      targetConnectionId = opt?.connectionId ?? null;
      targetSnapshot = opt?.schema ?? null;
    }

    if (!sourceConnectionId && !sourceSnapshot) {
      setReport(null);
      return;
    }
    if (!targetConnectionId && !targetSnapshot) {
      setReport(null);
      return;
    }

    const request: DiffSchemasIpcRequest = {
      sourceConnectionId,
      targetConnectionId,
      sourceSnapshot,
      targetSnapshot,
      dialect,
      includeDestructive,
    };

    setIsComparing(true);
    try {
      let next: SchemaDiffReport;
      if (onDiffSchemas) {
        next = await onDiffSchemas(request);
      } else if (isTauriRuntime()) {
        next = await diffSchemasIpc(request);
      } else {
        next = diffSchemasLocal(
          sourceSnapshot ?? { namespaces: [] },
          targetSnapshot ?? { namespaces: [] },
          dialect,
          includeDestructive,
        );
      }
      setReport(next);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setErrorMessage(msg);
      setReport(null);
    } finally {
      setIsComparing(false);
    }
  }, [
    dialect,
    effectiveSourceChoice,
    effectiveTargetChoice,
    includeDestructive,
    onDiffSchemas,
    sourceJsonText,
    t,
    tabOptions,
    targetJsonText,
  ]);

  useEffect(() => {
    if (!open) return;
    void runDiff();
  }, [open, runDiff]);

  const migrationText = report?.combinedSql ?? "";

  const copySql = () => {
    if (!migrationText) return;
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(migrationText).catch(() => undefined);
    }
    useToastStore.getState().pushToast("Copied migration DDL", "info", 2000);
  };

  const handleOpenInNewTab = () => {
    if (!migrationText) return;
    if (onOpenSqlInNewTab) {
      onOpenSqlInNewTab(migrationText);
    } else {
      onOpenSqlInEditor(migrationText);
    }
    onClose();
  };

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("diff.schemaTitle")}
      maxWidthClass="max-w-4xl"
      heightClass="max-h-[86vh]"
      ariaLabel={t("diff.schemaTitle")}
    >
      <div className="space-y-4 p-4 text-xs">
        {/* Source / Target / Dialect Controls */}
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
          <div>
            <label
              htmlFor="schema-diff-source"
              className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]"
            >
              {t("diff.source")}
            </label>
            <select
              id="schema-diff-source"
              data-testid="schema-diff-source-select"
              aria-label={t("diff.source")}
              value={effectiveSourceChoice}
              onChange={(e) => setSourceChoice(e.target.value)}
              className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)]"
            >
              {tabOptions.map((o) => (
                <option key={o.id} value={o.id}>
                  {o.label}
                </option>
              ))}
              <option value={PASTE_JSON_OPTION}>{t("diff.pasteSnapshot")}</option>
            </select>
          </div>

          <div>
            <label
              htmlFor="schema-diff-target"
              className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]"
            >
              {t("diff.target")}
            </label>
            <select
              id="schema-diff-target"
              data-testid="schema-diff-target-select"
              aria-label={t("diff.target")}
              value={effectiveTargetChoice}
              onChange={(e) => setTargetChoice(e.target.value)}
              className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)]"
            >
              {tabOptions.map((o) => (
                <option key={o.id} value={o.id}>
                  {o.label}
                </option>
              ))}
              <option value={PASTE_JSON_OPTION}>{t("diff.pasteSnapshot")}</option>
            </select>
          </div>

          <div>
            <label
              htmlFor="schema-diff-dialect"
              className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]"
            >
              {t("diff.dialect")}
            </label>
            <select
              id="schema-diff-dialect"
              data-testid="schema-diff-dialect-select"
              aria-label={t("diff.dialect")}
              value={dialect}
              onChange={(e) => setDialect(e.target.value)}
              className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)]"
            >
              {DIALECT_OPTIONS.map((opt) => (
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          </div>
        </div>

        {/* Optional JSON snapshot paste inputs */}
        {(effectiveSourceChoice === PASTE_JSON_OPTION ||
          effectiveTargetChoice === PASTE_JSON_OPTION) && (
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            {effectiveSourceChoice === PASTE_JSON_OPTION && (
              <div>
                <label className="mb-1 block text-[11px] text-[var(--text-secondary)]">
                  {t("diff.source")} JSON
                </label>
                <textarea
                  rows={3}
                  data-testid="schema-diff-source-json"
                  value={sourceJsonText}
                  onChange={(e) => setSourceJsonText(e.target.value)}
                  placeholder={t("diff.snapshotPlaceholder")}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2 font-mono text-[11px] text-[var(--text-primary)]"
                />
              </div>
            )}
            {effectiveTargetChoice === PASTE_JSON_OPTION && (
              <div>
                <label className="mb-1 block text-[11px] text-[var(--text-secondary)]">
                  {t("diff.target")} JSON
                </label>
                <textarea
                  rows={3}
                  data-testid="schema-diff-target-json"
                  value={targetJsonText}
                  onChange={(e) => setTargetJsonText(e.target.value)}
                  placeholder={t("diff.snapshotPlaceholder")}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2 font-mono text-[11px] text-[var(--text-primary)]"
                />
              </div>
            )}
          </div>
        )}

        {/* Destructive Toggle + Compare Trigger */}
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2">
          <div className="flex flex-wrap items-center gap-2.5">
            <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-[var(--text-primary)]">
              <input
                type="checkbox"
                data-testid="schema-diff-destructive-toggle"
                checked={includeDestructive}
                onChange={(e) => setIncludeDestructive(e.target.checked)}
                className="h-3.5 w-3.5 accent-[var(--env-prod)]"
              />
              <span>{t("diff.includeDestructive")}</span>
            </label>
            {includeDestructive && (
              <span
                data-testid="schema-diff-destructive-warning"
                className="inline-flex items-center gap-1 rounded-md border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--env-prod)]"
              >
                <IconAlertTriangle size={11} />
                {t("diff.destructiveWarning")}
              </span>
            )}
          </div>
          <button
            type="button"
            data-testid="schema-diff-compare-btn"
            disabled={isComparing}
            onClick={() => void runDiff()}
            className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3 py-1 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-50"
          >
            {isComparing ? t("diff.comparing") : t("diff.compareNow")}
          </button>
        </div>

        {errorMessage && (
          <div
            role="alert"
            className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 text-[11px] text-[var(--env-prod)]"
          >
            {errorMessage}
          </div>
        )}

        {/* Summary Pills */}
        {report && (
          <>
            <div
              data-testid="schema-diff-summary"
              className="flex flex-wrap items-center gap-1.5 text-[11px]"
            >
              <span className="rounded-md bg-[var(--env-dev-soft)] px-2 py-0.5 font-mono font-medium text-[var(--env-dev)]">
                {t("diff.summaryTablesAdded")} {report.summary.tablesAdded}
              </span>
              <span className="rounded-md bg-[var(--env-prod-soft)] px-2 py-0.5 font-mono font-medium text-[var(--env-prod)]">
                {t("diff.summaryTablesRemoved")} {report.summary.tablesRemoved}
              </span>
              <span className="rounded-md bg-[var(--env-staging-soft)] px-2 py-0.5 font-mono font-medium text-[var(--env-staging)]">
                {t("diff.summaryTablesModified")} {report.summary.tablesModified}
              </span>
              <span className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-[var(--text-secondary)]">
                {t("diff.summaryColsAdded")} {report.summary.columnsAdded}
              </span>
              <span className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-[var(--text-secondary)]">
                {t("diff.summaryColsRemoved")} {report.summary.columnsRemoved}
              </span>
              <span
                className={`rounded-md px-2 py-0.5 font-mono font-semibold ${
                  report.summary.destructiveCount > 0
                    ? "bg-[var(--env-prod-soft)] text-[var(--env-prod)]"
                    : "bg-[var(--bg-elevated)] text-[var(--text-muted)]"
                }`}
              >
                {t("diff.summaryDestructive")} {report.summary.destructiveCount}
              </span>
            </div>

            {report.warnings.length > 0 && (
              <div className="space-y-1 rounded-lg border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)]/50 px-3 py-2 text-[11px] text-[var(--env-staging)]">
                {report.warnings.map((w, idx) => (
                  <p key={idx}>{w}</p>
                ))}
              </div>
            )}

            {/* Diff Items Table */}
            <div className="max-h-56 overflow-auto rounded-xl border border-[var(--border-subtle)]">
              <table className="w-full border-collapse text-left font-mono text-xs">
                <thead className="sticky top-0 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[10px] tracking-wide text-[var(--text-secondary)] uppercase">
                  <tr>
                    <th className="px-3 py-2 font-semibold">Change</th>
                    <th className="px-3 py-2 font-semibold">Object</th>
                    <th className="px-3 py-2 font-semibold">Detail</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--border-subtle)]/70">
                  {report.items.length === 0 ? (
                    <tr>
                      <td colSpan={3} className="p-4 text-center font-sans text-[var(--text-muted)]">
                        {t("diff.noDifferences")}
                      </td>
                    </tr>
                  ) : (
                    report.items.map((item, idx) => {
                      const targetPath = item.objectName
                        ? `${item.namespace}.${item.tableName}.${item.objectName}`
                        : `${item.namespace}.${item.tableName}`;
                      return (
                        <tr
                          key={`${item.objectKind}-${targetPath}-${idx}`}
                          className={
                            item.change === "added"
                              ? "bg-[var(--env-dev-soft)]/45"
                              : item.change === "removed"
                                ? "bg-[var(--env-prod-soft)]/45"
                                : "bg-[var(--env-staging-soft)]/45"
                          }
                        >
                          <td className="px-3 py-1.5 whitespace-nowrap">
                            <span className="rounded bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] font-semibold uppercase">
                              {item.change}
                            </span>
                            {item.destructive && (
                              <span className="ml-1.5 rounded bg-[var(--env-prod-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--env-prod)] uppercase">
                                {t("diff.destructiveBadge")}
                              </span>
                            )}
                          </td>
                          <td className="px-3 py-1.5 whitespace-nowrap">
                            <span className="mr-1.5 text-[10px] text-[var(--text-muted)] uppercase">
                              {item.objectKind}
                            </span>
                            <span className="font-semibold text-[var(--text-primary)]">
                              {targetPath}
                            </span>
                          </td>
                          <td className="px-3 py-1.5 font-sans text-[var(--text-secondary)]">
                            {item.detail}
                          </td>
                        </tr>
                      );
                    })
                  )}
                </tbody>
              </table>
            </div>

            {/* Migration DDL Preview */}
            <div>
              <div className="mb-1.5 flex items-center justify-between gap-2">
                <span className="font-semibold text-[var(--text-primary)]">
                  {t("diff.migrationPreview")}
                </span>
                <div className="flex items-center gap-1.5">
                  {onReviewWithAi && migrationText.trim().length > 0 ? (
                    <button
                      type="button"
                      data-testid="schema-diff-review-ai-btn"
                      onClick={() => onReviewWithAi(migrationText)}
                      className="inline-flex items-center gap-1 rounded-lg border border-[var(--accent)]/40 bg-[var(--accent-soft)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent)] hover:opacity-90"
                    >
                      <IconSparkles size={11} />
                      {t("ai.reviewWithAi")}
                    </button>
                  ) : null}
                  <button
                    type="button"
                    data-testid="schema-diff-copy-btn"
                    disabled={!migrationText}
                    onClick={copySql}
                    className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
                  >
                    <IconCopy size={11} />
                    {t("diff.copyMigration")}
                  </button>
                  <button
                    type="button"
                    data-testid="schema-diff-open-tab-btn"
                    disabled={!migrationText}
                    onClick={handleOpenInNewTab}
                    className="rounded-lg bg-[var(--accent-solid)] px-3 py-1 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
                  >
                    {t("diff.openInNewTab")}
                  </button>
                </div>
              </div>
              <pre
                data-testid="schema-diff-ddl-preview"
                className="max-h-48 overflow-auto rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3 font-mono text-[11px] text-[var(--text-primary)]"
              >
                {migrationText || `-- ${t("diff.noDifferences")}`}
              </pre>
            </div>
          </>
        )}
      </div>
    </ModalShell>
  );
}
