import { type ChangeEvent, useEffect, useMemo, useState } from "react";

import { translate, useI18nStore } from "../../i18n";
import type { EnvironmentTag, RelationalSchema } from "../../ipc/tauriClient";
import { useToastStore } from "../../store/toastStore";
import { writeTextToClipboard } from "../../utils/clipboard";
import {
  type ImportColumnMapping,
  type ImportFormat,
  type ImportWriteMode,
  type ParsedImportPayload,
  buildImportSql,
  parseImportPayload,
} from "../../utils/importWizard";
import { listSchemaTables } from "../../utils/queryBuilder";
import { IconAlertTriangle, IconCheck, IconCopy, IconPlay, IconUpload } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface ImportWizardLabels {
  title?: string | undefined;
  subtitle?: string | undefined;
  stepSource?: string | undefined;
  stepMapping?: string | undefined;
  stepReview?: string | undefined;
  chooseFile?: string | undefined;
  pasteContent?: string | undefined;
  format?: string | undefined;
  targetTable?: string | undefined;
  targetSchema?: string | undefined;
  writeMode?: string | undefined;
  conflictColumns?: string | undefined;
  batchSize?: string | undefined;
  previewRows?: string | undefined;
  sqlPreview?: string | undefined;
  copySql?: string | undefined;
  copied?: string | undefined;
  openInEditor?: string | undefined;
  runInTransaction?: string | undefined;
  productionGuardTitle?: string | undefined;
  productionGuardDetail?: string | undefined;
  readOnlyNotice?: string | undefined;
  back?: string | undefined;
  next?: string | undefined;
  close?: string | undefined;
}

export interface ImportWizardModalProps {
  open: boolean;
  schema?: RelationalSchema | null | undefined;
  dialect?: string | undefined;
  environment?: EnvironmentTag | undefined;
  readOnly?: boolean | undefined;
  initialTable?: string | undefined;
  initialSchema?: string | undefined;
  labels?: ImportWizardLabels | undefined;
  onClose: () => void;
  onOpenInEditor: (sql: string) => void;
  onExecuteSql?: ((sql: string) => Promise<void> | void) | undefined;
}

const MAX_UPLOAD_BYTES = 16 * 1024 * 1024;
const MAX_SQL_PREVIEW_CHARS = 10_000;

function detectFormatFromFilename(filename: string): ImportFormat | null {
  const low = filename.toLowerCase();
  if (low.endsWith(".tsv")) return "tsv";
  if (low.endsWith(".ndjson") || low.endsWith(".jsonl")) return "ndjson";
  if (low.endsWith(".json")) return "json";
  if (low.endsWith(".csv")) return "csv";
  return null;
}

export function ImportWizardModal({
  open,
  schema,
  dialect = "postgres",
  environment = "development",
  readOnly = false,
  initialTable = "",
  initialSchema = "",
  labels,
  onClose,
  onOpenInEditor,
  onExecuteSql,
}: ImportWizardModalProps) {
  const tables = useMemo(() => listSchemaTables(schema), [schema]);

  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [format, setFormat] = useState<ImportFormat>("csv");
  const [rawText, setRawText] = useState("");
  const [fileName, setFileName] = useState<string | null>(null);
  const [parsed, setParsed] = useState<ParsedImportPayload | null>(null);
  const [targetSchema, setTargetSchema] = useState(initialSchema);
  const [targetTable, setTargetTable] = useState(initialTable);
  const [mappings, setMappings] = useState<ImportColumnMapping[]>([]);
  const [writeMode, setWriteMode] = useState<ImportWriteMode>("insert");
  const [conflictColsInput, setConflictColsInput] = useState("");
  const [batchSize, setBatchSize] = useState(100);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [executing, setExecuting] = useState(false);

  useEffect(() => {
    if (!open) return;
    setStep(1);
    setFormat("csv");
    setRawText("");
    setFileName(null);
    setParsed(null);
    setTargetSchema(initialSchema);
    setTargetTable(initialTable || (tables[0]?.table.name ?? ""));
    setMappings([]);
    setWriteMode("insert");
    setConflictColsInput("");
    setBatchSize(100);
    setErrorMsg(null);
    setCopied(false);
    setExecuting(false);
  }, [open, initialTable, initialSchema, tables]);

  const targetTableMeta = useMemo(() => {
    const clean = targetTable.trim().toLowerCase();
    if (!clean) return null;
    return (
      tables.find(
        (t) =>
          t.table.name.toLowerCase() === clean &&
          (!targetSchema.trim() || t.schema.toLowerCase() === targetSchema.trim().toLowerCase()),
      )?.table ?? null
    );
  }, [tables, targetTable, targetSchema]);

  const targetColumns = useMemo(
    () => targetTableMeta?.columns.map((c) => c.name) ?? [],
    [targetTableMeta],
  );

  const handleFileChange = (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    if (file.size > MAX_UPLOAD_BYTES) {
      setErrorMsg(`File exceeds the 16 MiB limit (${(file.size / (1024 * 1024)).toFixed(1)} MiB).`);
      e.target.value = "";
      return;
    }
    const guessed = detectFormatFromFilename(file.name);
    if (guessed) setFormat(guessed);
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") {
        setRawText(reader.result);
        setFileName(file.name);
        setErrorMsg(null);
      }
    };
    reader.onerror = () => setErrorMsg(`Unable to read "${file.name}".`);
    reader.readAsText(file);
  };

  const handleParseAndAdvance = () => {
    setErrorMsg(null);
    const result = parseImportPayload(rawText, format);
    if (result.headers.length === 0 || result.rows.length === 0) {
      setErrorMsg(result.warnings[0] ?? "No tabular rows detected in the provided input.");
      return;
    }
    setParsed(result);
    const targetLowerMap = new Map(targetColumns.map((c) => [c.toLowerCase(), c]));
    setMappings(
      result.headers.map((h) => ({
        sourceColumn: h,
        targetColumn: targetLowerMap.get(h.toLowerCase()) ?? h,
        inferredType: result.inferredTypes[h],
      })),
    );
    if (!conflictColsInput.trim() && targetTableMeta) {
      const pks = targetTableMeta.columns.filter((c) => c.is_primary_key).map((c) => c.name);
      if (pks.length > 0) {
        setConflictColsInput(pks.join(", "));
      }
    }
    setStep(2);
  };

  const generatedSql = useMemo(() => {
    if (!parsed || !targetTable.trim()) return "";
    const conflictColumns = conflictColsInput
      .split(",")
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
    return buildImportSql({
      targetSchema: targetSchema.trim() || undefined,
      targetTable: targetTable.trim(),
      mappings,
      rows: parsed.rows,
      sourceHeaders: parsed.headers,
      dialect,
      mode: writeMode,
      conflictColumns,
      batchSize,
    });
  }, [parsed, targetSchema, targetTable, mappings, dialect, writeMode, conflictColsInput, batchSize]);

  const transactionalSql = useMemo(() => {
    if (!generatedSql) return "";
    return `BEGIN;\n${generatedSql}\nCOMMIT;`;
  }, [generatedSql]);

  const isProd = environment === "production";
  const canExecuteDirect = Boolean(onExecuteSql) && !isProd && !readOnly && Boolean(generatedSql);

  const handleCopySql = async () => {
    if (!generatedSql) return;
    const ok = await writeTextToClipboard(generatedSql);
    if (!ok) {
      useToastStore
        .getState()
        .pushToast(translate(useI18nStore.getState().locale, "common.copyFailed"), "error", 3000);
      return;
    }
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1600);
  };

  const handleRunInTransaction = async () => {
    if (!canExecuteDirect || !onExecuteSql) return;
    setExecuting(true);
    setErrorMsg(null);
    try {
      await onExecuteSql(transactionalSql);
      onClose();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setExecuting(false);
    }
  };

  const previewSqlText =
    generatedSql.length > MAX_SQL_PREVIEW_CHARS
      ? `${generatedSql.slice(0, MAX_SQL_PREVIEW_CHARS)}\n-- ... preview truncated (${generatedSql.length.toLocaleString()} chars total)`
      : generatedSql;

  const stepLabels: ReadonlyArray<{ num: 1 | 2 | 3; label: string }> = [
    { num: 1, label: labels?.stepSource ?? "1. Source & Format" },
    { num: 2, label: labels?.stepMapping ?? "2. Map Columns & Preview" },
    { num: 3, label: labels?.stepReview ?? "3. Review SQL & Apply" },
  ];

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={labels?.title ?? "Import Wizard"}
      subtitle={labels?.subtitle ?? `CSV / TSV / JSON / NDJSON to SQL (${dialect})`}
      maxWidthClass="max-w-4xl"
      heightClass="max-h-[88vh]"
      footer={
        <div className="flex w-full items-center justify-between gap-2 text-xs">
          <div>
            {step > 1 ? (
              <button
                type="button"
                onClick={() => {
                  setErrorMsg(null);
                  setStep((prev) => (prev === 3 ? 2 : 1));
                }}
                className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                {labels?.back ?? "Back"}
              </button>
            ) : (
              <button
                type="button"
                onClick={onClose}
                className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                {labels?.close ?? "Close"}
              </button>
            )}
          </div>

          <div className="flex items-center gap-2">
            {step === 1 ? (
              <button
                type="button"
                data-testid="import-next-step1"
                disabled={!rawText.trim()}
                onClick={handleParseAndAdvance}
                className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
              >
                {labels?.next ?? "Next: Map Columns"}
              </button>
            ) : step === 2 ? (
              <button
                type="button"
                data-testid="import-next-step2"
                disabled={!targetTable.trim() || mappings.every((m) => !m.targetColumn.trim())}
                onClick={() => {
                  setErrorMsg(null);
                  setStep(3);
                }}
                className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
              >
                {labels?.next ?? "Next: Review SQL"}
              </button>
            ) : (
              <>
                <button
                  type="button"
                  disabled={!generatedSql}
                  onClick={() => void handleCopySql()}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
                >
                  {copied ? <IconCheck size={13} /> : <IconCopy size={13} />}
                  <span>{copied ? (labels?.copied ?? "Copied") : (labels?.copySql ?? "Copy SQL")}</span>
                </button>
                <button
                  type="button"
                  data-testid="import-open-editor-btn"
                  disabled={!generatedSql}
                  onClick={() => {
                    if (!generatedSql) return;
                    onOpenInEditor(transactionalSql);
                    onClose();
                  }}
                  className="rounded-lg border border-[var(--accent-solid)]/40 bg-[var(--accent-soft)] px-3 py-1.5 font-medium text-[var(--accent)] hover:opacity-90 disabled:opacity-40"
                >
                  {labels?.openInEditor ?? "Open in Editor"}
                </button>
                {onExecuteSql ? (
                  <button
                    type="button"
                    data-testid="import-run-tx-btn"
                    disabled={!canExecuteDirect || executing}
                    onClick={() => void handleRunInTransaction()}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent-solid)] px-3.5 py-1.5 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
                  >
                    <IconPlay size={12} />
                    <span>{labels?.runInTransaction ?? "Run in Transaction"}</span>
                  </button>
                ) : null}
              </>
            )}
          </div>
        </div>
      }
    >
      {/* Stepper Header */}
      <div className="flex flex-wrap items-center gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70 px-4 py-2 text-xs">
        {stepLabels.map((s) => (
          <div
            key={s.num}
            className={
              step === s.num
                ? "rounded-full bg-[var(--accent-soft)] px-2.5 py-0.5 font-semibold text-[var(--accent)]"
                : step > s.num
                  ? "rounded-full bg-[var(--env-dev-soft)] px-2.5 py-0.5 font-medium text-[var(--env-dev)]"
                  : "rounded-full px-2.5 py-0.5 text-[var(--text-muted)]"
            }
          >
            {s.label}
          </div>
        ))}
      </div>

      {/* Step Content */}
      <div className="space-y-4 p-4 text-xs">
        {step === 1 ? (
          <>
            <div className="flex flex-wrap items-center justify-between gap-3">
              <label className="inline-flex cursor-pointer items-center gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-1.5 text-[var(--text-primary)] hover:bg-[var(--bg-hover)]">
                <IconUpload size={14} />
                <span>{labels?.chooseFile ?? "Choose File"}</span>
                <input
                  type="file"
                  aria-label="Import source file"
                  accept=".csv,.tsv,.json,.ndjson,.jsonl,.txt"
                  onChange={handleFileChange}
                  className="sr-only"
                />
              </label>
              {fileName ? (
                <span className="font-mono text-[11px] text-[var(--text-secondary)]">
                  Loaded: {fileName}
                </span>
              ) : null}

              <label className="ml-auto flex items-center gap-1.5 text-[var(--text-secondary)]">
                <span>{labels?.format ?? "Format"}:</span>
                <select
                  aria-label="Source format"
                  value={format}
                  onChange={(e) => setFormat(e.target.value as ImportFormat)}
                  className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[var(--text-primary)]"
                >
                  <option value="csv">CSV</option>
                  <option value="tsv">TSV</option>
                  <option value="json">JSON Array</option>
                  <option value="ndjson">NDJSON</option>
                </select>
              </label>
            </div>

            <label className="block space-y-1">
              <span className="font-medium text-[var(--text-secondary)]">
                {labels?.pasteContent ?? "Paste data"}
              </span>
              <textarea
                aria-label="Import raw payload"
                rows={10}
                value={rawText}
                onChange={(e) => setRawText(e.target.value)}
                placeholder={'id,name,email\n1,Alex Stone,alex.stone@example.com\n2,Sam River,sam.river@example.com'}
                className="w-full rounded-xl border border-[var(--border-strong)] bg-[var(--bg-editor)] p-3 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
              />
            </label>
          </>
        ) : step === 2 && parsed ? (
          <>
            {/* Target table, write mode, batch size */}
            <div className="grid gap-3 sm:grid-cols-12">
              <label className="space-y-1 sm:col-span-3">
                <span className="font-medium text-[var(--text-secondary)]">
                  {labels?.targetSchema ?? "Schema (optional)"}
                </span>
                <input
                  type="text"
                  aria-label="Target schema"
                  value={targetSchema}
                  onChange={(e) => setTargetSchema(e.target.value)}
                  placeholder="public"
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-[var(--text-primary)]"
                />
              </label>

              <label className="space-y-1 sm:col-span-4">
                <span className="font-medium text-[var(--text-secondary)]">
                  {labels?.targetTable ?? "Target Table"}
                </span>
                <input
                  type="text"
                  aria-label="Target table"
                  list="cairn-import-wizard-tables"
                  value={targetTable}
                  onChange={(e) => setTargetTable(e.target.value)}
                  placeholder="users"
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-[var(--text-primary)]"
                />
                <datalist id="cairn-import-wizard-tables">
                  {tables.map((t) => (
                    <option key={`${t.schema}.${t.table.name}`} value={t.table.name} />
                  ))}
                </datalist>
              </label>

              <label className="space-y-1 sm:col-span-3">
                <span className="font-medium text-[var(--text-secondary)]">
                  {labels?.writeMode ?? "Mode"}
                </span>
                <select
                  aria-label="Write mode"
                  value={writeMode}
                  onChange={(e) => setWriteMode(e.target.value as ImportWriteMode)}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-[var(--text-primary)]"
                >
                  <option value="insert">INSERT</option>
                  <option value="upsert">UPSERT</option>
                  <option value="ignore">INSERT IGNORE</option>
                </select>
              </label>

              <label className="space-y-1 sm:col-span-2">
                <span className="font-medium text-[var(--text-secondary)]">
                  {labels?.batchSize ?? "Batch"}
                </span>
                <input
                  type="number"
                  aria-label="Batch size"
                  min={1}
                  max={1000}
                  value={batchSize}
                  onChange={(e) => {
                    const n = Number.parseInt(e.target.value, 10);
                    if (Number.isFinite(n)) setBatchSize(Math.max(1, Math.min(n, 1000)));
                  }}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono tabular-nums text-[var(--text-primary)]"
                />
              </label>
            </div>

            {writeMode === "upsert" ? (
              <label className="block space-y-1">
                <span className="font-medium text-[var(--text-secondary)]">
                  {labels?.conflictColumns ?? "Conflict / Key Columns (comma-separated)"}
                </span>
                <input
                  type="text"
                  aria-label="Conflict columns"
                  value={conflictColsInput}
                  onChange={(e) => setConflictColsInput(e.target.value)}
                  placeholder="id"
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-[var(--text-primary)]"
                />
              </label>
            ) : null}

            {/* Warnings */}
            {parsed.warnings.length > 0 ? (
              <div className="space-y-1 rounded-xl border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-3 py-2 text-[var(--env-staging)]">
                {parsed.warnings.slice(0, 5).map((w, idx) => (
                  <div key={idx} className="font-mono text-[11px]">
                    • {w}
                  </div>
                ))}
              </div>
            ) : null}

            {/* Column Mappings */}
            <div className="space-y-1.5">
              <div className="font-semibold text-[var(--text-primary)]">
                Column Mapping ({parsed.headers.length} columns · {parsed.rows.length} rows)
              </div>
              <div className="grid max-h-40 gap-1.5 overflow-auto sm:grid-cols-2">
                {mappings.map((m, idx) => (
                  <div
                    key={m.sourceColumn}
                    className="flex items-center gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5"
                  >
                    <div className="min-w-0 flex-1">
                      <span className="truncate font-mono text-[11px] font-medium text-[var(--text-primary)]">
                        {m.sourceColumn}
                      </span>
                      <span className="ml-1.5 rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 font-mono text-[9px] uppercase text-[var(--text-secondary)]">
                        {m.inferredType ?? "text"}
                      </span>
                    </div>
                    <span className="text-[var(--text-muted)]">→</span>
                    {targetColumns.length > 0 ? (
                      <select
                        aria-label={`Map ${m.sourceColumn}`}
                        value={m.targetColumn}
                        onChange={(e) =>
                          setMappings((prev) =>
                            prev.map((item, i) =>
                              i === idx ? { ...item, targetColumn: e.target.value } : item,
                            ),
                          )
                        }
                        className="w-36 rounded border border-[var(--border-strong)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--text-primary)]"
                      >
                        <option value="">(skip)</option>
                        {!targetColumns.includes(m.targetColumn) && m.targetColumn ? (
                          <option value={m.targetColumn}>{m.targetColumn}</option>
                        ) : null}
                        {targetColumns.map((tc) => (
                          <option key={tc} value={tc}>
                            {tc}
                          </option>
                        ))}
                      </select>
                    ) : (
                      <input
                        type="text"
                        aria-label={`Map ${m.sourceColumn}`}
                        value={m.targetColumn}
                        onChange={(e) =>
                          setMappings((prev) =>
                            prev.map((item, i) =>
                              i === idx ? { ...item, targetColumn: e.target.value } : item,
                            ),
                          )
                        }
                        placeholder="skip if empty"
                        className="w-36 rounded border border-[var(--border-strong)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--text-primary)]"
                      />
                    )}
                  </div>
                ))}
              </div>
            </div>

            {/* First 5 rows preview */}
            <div className="space-y-1.5">
              <div className="font-semibold text-[var(--text-primary)]">
                {labels?.previewRows ?? "Preview (first 5 rows)"}
              </div>
              <div className="overflow-auto rounded-xl border border-[var(--border-subtle)]">
                <table className="w-full border-collapse font-mono text-[11px]">
                  <thead className="bg-[var(--bg-elevated)] text-[var(--text-secondary)]">
                    <tr>
                      {parsed.headers.map((h) => (
                        <th
                          key={h}
                          className="border-b border-r border-[var(--border-subtle)] px-2 py-1 text-left"
                        >
                          {h}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {parsed.rows.slice(0, 5).map((row, rIdx) => (
                      <tr
                        key={rIdx}
                        className="border-b border-[var(--border-subtle)] text-[var(--text-primary)]"
                      >
                        {parsed.headers.map((_h, cIdx) => {
                          const cell = row[cIdx];
                          return (
                            <td
                              key={cIdx}
                              className="max-w-44 truncate border-r border-[var(--border-subtle)] px-2 py-1"
                            >
                              {cell === null || cell === undefined ? (
                                <span className="italic text-[var(--text-muted)]">NULL</span>
                              ) : (
                                String(cell)
                              )}
                            </td>
                          );
                        })}
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>
          </>
        ) : (
          <>
            {isProd ? (
              <div
                role="alert"
                data-testid="import-prod-guard"
                className="flex items-start gap-2.5 rounded-xl border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2.5 text-xs text-[var(--env-prod)]"
              >
                <IconAlertTriangle size={15} className="mt-0.5 shrink-0" />
                <div>
                  <div className="font-semibold">
                    {labels?.productionGuardTitle ?? "Production safety guard active"}
                  </div>
                  <div className="opacity-90">
                    {labels?.productionGuardDetail ??
                      "Direct transactional import is disabled on Production connections. Copy or review the SQL in the editor first."}
                  </div>
                </div>
              </div>
            ) : null}

            {readOnly ? (
              <div className="rounded-xl border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-3 py-2 text-xs text-[var(--env-staging)]">
                {labels?.readOnlyNotice ?? "Read-Only mode is active. Direct execution is disabled."}
              </div>
            ) : null}

            <div className="space-y-1.5">
              <div className="flex items-center justify-between">
                <span className="font-semibold text-[var(--text-primary)]">
                  {labels?.sqlPreview ?? "Generated SQL"}
                </span>
                <span className="font-mono text-[10px] text-[var(--text-muted)]">
                  {parsed?.rows.length ?? 0} rows · {writeMode.toUpperCase()} · {dialect}
                </span>
              </div>
              <pre
                data-testid="import-sql-preview"
                className="max-h-72 overflow-auto rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-editor)] p-3 font-mono text-[11px] leading-relaxed text-[var(--text-primary)] whitespace-pre-wrap"
              >
                {previewSqlText || "-- No SQL generated"}
              </pre>
            </div>
          </>
        )}

        {errorMsg ? (
          <div
            role="alert"
            className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 font-mono text-xs text-[var(--env-prod)]"
          >
            {errorMsg}
          </div>
        ) : null}
      </div>
    </ModalShell>
  );
}
