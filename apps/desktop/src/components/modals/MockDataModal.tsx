import { useEffect, useMemo, useState } from "react";

import { translate, useI18nStore } from "../../i18n";
import type { EnvironmentTag, RelationalSchema } from "../../ipc/tauriClient";
import { useToastStore } from "../../store/toastStore";
import { writeTextToClipboard } from "../../utils/clipboard";
import {
  MAX_MOCK_ROW_COUNT,
  MOCK_GENERATOR_KINDS,
  type MockGeneratorKind,
  buildMockInsertSql,
  generateMockRows,
  inferColumnGeneratorKind,
} from "../../utils/mockDataGenerator";
import { listSchemaTables } from "../../utils/queryBuilder";
import { IconAlertTriangle, IconCheck, IconCopy, IconPlay, IconRefresh } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface MockDataModalLabels {
  title?: string | undefined;
  subtitle?: string | undefined;
  targetTable?: string | undefined;
  rowCount?: string | undefined;
  seed?: string | undefined;
  batchSize?: string | undefined;
  columnGenerators?: string | undefined;
  sqlPreview?: string | undefined;
  copySql?: string | undefined;
  copied?: string | undefined;
  openInEditor?: string | undefined;
  runInTransaction?: string | undefined;
  running?: string | undefined;
  productionGuardTitle?: string | undefined;
  productionGuardDetail?: string | undefined;
  readOnlyNotice?: string | undefined;
  noSchema?: string | undefined;
  close?: string | undefined;
}

export interface MockDataModalProps {
  open: boolean;
  schema: RelationalSchema | null | undefined;
  dialect?: string | undefined;
  environment?: EnvironmentTag | undefined;
  readOnly?: boolean | undefined;
  initialTable?: string | undefined;
  initialSchema?: string | undefined;
  labels?: MockDataModalLabels | undefined;
  onClose: () => void;
  onOpenInEditor: (sql: string) => void;
  onExecuteSql?: ((sql: string) => Promise<void> | void) | undefined;
}

const PRESET_ROW_COUNTS = [10, 50, 100, 500] as const;
const MAX_PREVIEW_CHARS = 8000;

export function MockDataModal({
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
}: MockDataModalProps) {
  const tables = useMemo(() => listSchemaTables(schema), [schema]);
  const [selectedKey, setSelectedKey] = useState<string>("");
  const [rowCount, setRowCount] = useState<number>(10);
  const [seed, setSeed] = useState<number>(42);
  const [batchSize, setBatchSize] = useState<number>(50);
  const [overrides, setOverrides] = useState<Record<string, MockGeneratorKind>>({});
  const [copied, setCopied] = useState(false);
  const [executing, setExecuting] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const selectedEntry = useMemo(() => {
    if (!selectedKey) return tables[0] ?? null;
    return (
      tables.find((t) => `${t.schema}.${t.table.name}` === selectedKey) ??
      tables[0] ??
      null
    );
  }, [tables, selectedKey]);

  useEffect(() => {
    if (!open) return;
    setCopied(false);
    setExecuting(false);
    setErrorMsg(null);
    const preferred =
      tables.find(
        (t) =>
          initialTable &&
          t.table.name.toLowerCase() === initialTable.toLowerCase() &&
          (!initialSchema || t.schema.toLowerCase() === initialSchema.toLowerCase()),
      ) ?? tables[0];
    setSelectedKey(preferred ? `${preferred.schema}.${preferred.table.name}` : "");
    setOverrides({});
    setRowCount(10);
    setSeed(42);
    setBatchSize(50);
  }, [open, initialTable, initialSchema, tables]);

  const effectiveRowCount = Math.max(1, Math.min(rowCount, MAX_MOCK_ROW_COUNT));

  const generatedSql = useMemo(() => {
    if (!selectedEntry) return "";
    const rows = generateMockRows(selectedEntry.table, effectiveRowCount, seed, overrides);
    const omitNs =
      !selectedEntry.schema ||
      selectedEntry.schema === "main" ||
      selectedEntry.schema === "public";
    return buildMockInsertSql(
      selectedEntry.table,
      rows,
      dialect,
      batchSize,
      omitNs ? undefined : selectedEntry.schema,
    );
  }, [selectedEntry, effectiveRowCount, seed, overrides, dialect, batchSize]);

  const transactionalSql = useMemo(() => {
    if (!generatedSql) return "";
    return `BEGIN;\n${generatedSql}\nCOMMIT;`;
  }, [generatedSql]);

  const isProd = environment === "production";
  const canExecuteDirect = Boolean(onExecuteSql) && !isProd && !readOnly && Boolean(generatedSql);

  const handleCopy = async () => {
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

  const previewText =
    generatedSql.length > MAX_PREVIEW_CHARS
      ? `${generatedSql.slice(0, MAX_PREVIEW_CHARS)}\n-- ... preview truncated (${generatedSql.length.toLocaleString()} chars total)`
      : generatedSql;

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={labels?.title ?? "Mock / Seed Data Generator"}
      subtitle={labels?.subtitle ?? "Generate deterministic synthetic rows (example.com, zero PII)"}
      maxWidthClass="max-w-4xl"
      heightClass="max-h-[88vh]"
      footer={
        <div className="flex w-full items-center justify-between gap-2 text-xs">
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {labels?.close ?? "Close"}
          </button>
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={!generatedSql}
              onClick={() => void handleCopy()}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
            >
              {copied ? <IconCheck size={13} /> : <IconCopy size={13} />}
              <span>{copied ? (labels?.copied ?? "Copied") : (labels?.copySql ?? "Copy SQL")}</span>
            </button>
            <button
              type="button"
              data-testid="mock-open-editor-btn"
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
                data-testid="mock-run-tx-btn"
                disabled={!canExecuteDirect || executing}
                onClick={() => void handleRunInTransaction()}
                className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent-solid)] px-3.5 py-1.5 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
              >
                <IconPlay size={12} />
                <span>
                  {executing
                    ? (labels?.running ?? "Seeding...")
                    : (labels?.runInTransaction ?? "Run in Transaction")}
                </span>
              </button>
            ) : null}
          </div>
        </div>
      }
    >
      {isProd ? (
        <div
          role="alert"
          data-testid="mock-prod-guard"
          className="flex items-start gap-2.5 border-b border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-4 py-2.5 text-xs text-[var(--env-prod)]"
        >
          <IconAlertTriangle size={15} className="mt-0.5 shrink-0" />
          <div>
            <div className="font-semibold">
              {labels?.productionGuardTitle ?? "Production safety guard active"}
            </div>
            <div className="opacity-90">
              {labels?.productionGuardDetail ??
                "Direct mock data execution is disabled on Production connections. You can still copy or inspect the SQL in the editor."}
            </div>
          </div>
        </div>
      ) : null}

      {readOnly ? (
        <div className="border-b border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-4 py-2 text-xs text-[var(--env-staging)]">
          {labels?.readOnlyNotice ??
            "Read-Only mode is active. Direct execution is disabled."}
        </div>
      ) : null}

      {tables.length === 0 ? (
        <div className="p-8 text-center text-xs text-[var(--text-muted)]">
          {labels?.noSchema ?? "Connect to a SQL database with tables to generate mock seed data."}
        </div>
      ) : (
        <div className="space-y-4 p-4 text-xs">
          {/* Controls bar */}
          <div className="grid gap-3 sm:grid-cols-12">
            <label className="space-y-1 sm:col-span-4">
              <span className="font-medium text-[var(--text-secondary)]">
                {labels?.targetTable ?? "Target Table"}
              </span>
              <select
                aria-label="Mock target table"
                value={selectedEntry ? `${selectedEntry.schema}.${selectedEntry.table.name}` : ""}
                onChange={(e) => {
                  setSelectedKey(e.target.value);
                  setOverrides({});
                }}
                className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-[var(--text-primary)]"
              >
                {tables.map((t) => (
                  <option key={`${t.schema}.${t.table.name}`} value={`${t.schema}.${t.table.name}`}>
                    {t.qualifiedName}
                  </option>
                ))}
              </select>
            </label>

            <div className="space-y-1 sm:col-span-4">
              <span className="font-medium text-[var(--text-secondary)]">
                {labels?.rowCount ?? `Rows (max ${MAX_MOCK_ROW_COUNT})`}
              </span>
              <div className="flex items-center gap-1.5">
                {PRESET_ROW_COUNTS.map((preset) => (
                  <button
                    key={preset}
                    type="button"
                    onClick={() => setRowCount(preset)}
                    className={
                      rowCount === preset
                        ? "rounded-md bg-[var(--accent-solid)] px-2 py-1 font-mono text-[11px] font-semibold text-[var(--accent-fg)]"
                        : "rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 font-mono text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                    }
                  >
                    {preset}
                  </button>
                ))}
                <input
                  type="number"
                  aria-label="Mock row count"
                  min={1}
                  max={MAX_MOCK_ROW_COUNT}
                  value={rowCount}
                  onChange={(e) => {
                    const n = Number.parseInt(e.target.value, 10);
                    if (Number.isFinite(n)) {
                      setRowCount(Math.max(1, Math.min(n, MAX_MOCK_ROW_COUNT)));
                    }
                  }}
                  className="w-16 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 font-mono tabular-nums text-[var(--text-primary)]"
                />
              </div>
            </div>

            <label className="space-y-1 sm:col-span-2">
              <span className="font-medium text-[var(--text-secondary)]">
                {labels?.seed ?? "Seed"}
              </span>
              <div className="flex items-center gap-1">
                <input
                  type="number"
                  aria-label="Deterministic seed"
                  value={seed}
                  onChange={(e) => {
                    const n = Number.parseInt(e.target.value, 10);
                    setSeed(Number.isFinite(n) ? n : 42);
                  }}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1.5 font-mono tabular-nums text-[var(--text-primary)]"
                />
                <button
                  type="button"
                  aria-label="Randomize seed"
                  onClick={() => setSeed(Math.floor(Math.random() * 99999) + 1)}
                  className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                >
                  <IconRefresh size={12} />
                </button>
              </div>
            </label>

            <label className="space-y-1 sm:col-span-2">
              <span className="font-medium text-[var(--text-secondary)]">
                {labels?.batchSize ?? "Batch"}
              </span>
              <input
                type="number"
                aria-label="Insert batch size"
                min={1}
                max={500}
                value={batchSize}
                onChange={(e) => {
                  const n = Number.parseInt(e.target.value, 10);
                  if (Number.isFinite(n)) {
                    setBatchSize(Math.max(1, Math.min(n, 500)));
                  }
                }}
                className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1.5 font-mono tabular-nums text-[var(--text-primary)]"
              />
            </label>
          </div>

          {/* Per-column generator overrides */}
          {selectedEntry ? (
            <div className="space-y-1.5">
              <div className="font-semibold text-[var(--text-primary)]">
                {labels?.columnGenerators ?? "Column Generators"}
              </div>
              <div className="grid max-h-44 gap-1.5 overflow-auto sm:grid-cols-2">
                {selectedEntry.table.columns.map((col) => {
                  const inferred = inferColumnGeneratorKind(col.name, col.data_type);
                  const current = overrides[col.name] ?? inferred;
                  return (
                    <div
                      key={col.name}
                      className="flex items-center justify-between gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5"
                    >
                      <div className="min-w-0">
                        <div className="flex items-center gap-1.5 font-mono text-[11px] font-medium text-[var(--text-primary)]">
                          <span className="truncate">{col.name}</span>
                          {col.is_primary_key ? (
                            <span className="rounded bg-[var(--accent-soft)] px-1 py-0.2 text-[9px] font-semibold text-[var(--accent)]">
                              PK
                            </span>
                          ) : null}
                        </div>
                        <div className="truncate font-mono text-[10px] text-[var(--text-muted)]">
                          {col.data_type}
                        </div>
                      </div>
                      <select
                        aria-label={`Generator for ${col.name}`}
                        value={current}
                        onChange={(e) =>
                          setOverrides((prev) => ({
                            ...prev,
                            [col.name]: e.target.value as MockGeneratorKind,
                          }))
                        }
                        className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 text-[11px] text-[var(--text-primary)]"
                      >
                        {MOCK_GENERATOR_KINDS.map((k) => (
                          <option key={k.value} value={k.value}>
                            {k.label}
                          </option>
                        ))}
                      </select>
                    </div>
                  );
                })}
              </div>
            </div>
          ) : null}

          {/* Live SQL Preview */}
          <div className="space-y-1.5">
            <div className="flex items-center justify-between">
              <span className="font-semibold text-[var(--text-primary)]">
                {labels?.sqlPreview ?? "SQL Preview"}
              </span>
              <span className="font-mono text-[10px] text-[var(--text-muted)]">
                {effectiveRowCount} rows · seed {seed} · {dialect}
              </span>
            </div>
            <pre
              data-testid="mock-sql-preview"
              className="max-h-56 overflow-auto rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-editor)] p-3 font-mono text-[11px] leading-relaxed text-[var(--text-primary)] whitespace-pre-wrap"
            >
              {previewText || "-- No SQL generated"}
            </pre>
          </div>

          {errorMsg ? (
            <div
              role="alert"
              className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 font-mono text-xs text-[var(--env-prod)]"
            >
              {errorMsg}
            </div>
          ) : null}
        </div>
      )}
    </ModalShell>
  );
}
