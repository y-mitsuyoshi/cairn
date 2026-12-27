import { useEffect, useMemo, useState } from "react";

import { useI18n } from "../../i18n";
import type { DecodedArrowColumn, EngineId } from "../../ipc/tauriClient";
import { useToastStore } from "../../store/toastStore";
import {
  buildRowJsonObject,
  formatSqlLiteral,
  quoteQualifiedTableName,
  quoteSqlIdentifier,
} from "../../utils/exportData";
import {
  type SpannerDialectKind,
  bytesToHexString,
  formatFullHexDump,
} from "../../utils/sqlUtils";
import {
  IconCheck,
  IconChevronDown,
  IconChevronRight,
  IconChevronUp,
  IconCopy,
  IconSearch,
} from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface RecordInspectorDrawerProps {
  open: boolean;
  onClose: () => void;
  columns: ReadonlyArray<DecodedArrowColumn>;
  /** Effective values for the inspected row (same order as columns). */
  rowValues: ReadonlyArray<string | null>;
  /** Optional raw binary cells keyed by column index. */
  rawBinaryByCol?: Readonly<Record<number, Uint8Array>> | undefined;
  /** 0-based absolute row index for display (Row #N). */
  rowIndex: number;
  totalRows?: number | undefined;
  tableName?: string | undefined;
  engine?: EngineId | undefined;
  spannerDialect?: SpannerDialectKind | undefined;
  canPrev?: boolean | undefined;
  canNext?: boolean | undefined;
  onPrevRow?: (() => void) | undefined;
  onNextRow?: (() => void) | undefined;
  /** Optional callback triggered after copying JSON, INSERT SQL, or a field value. */
  onCopy?: ((kind: "json" | "insert" | "value", text: string) => void) | undefined;
}

const ISO_TIMESTAMP_RE =
  /^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?$/;

const BINARY_TYPE_RE = /\b(bytea|blob|binary|varbinary|bytes|raw)\b/i;

function tryParsePrettyJson(raw: string | null): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!(trimmed.startsWith("{") || trimmed.startsWith("["))) return null;
  try {
    return JSON.stringify(JSON.parse(trimmed), null, 2);
  } catch {
    return null;
  }
}

function tryParseIsoTimestamp(raw: string | null, colType: string): Date | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  const looksTimestampType = /timestamp|datetime|timestamptz/i.test(colType);
  if (!ISO_TIMESTAMP_RE.test(trimmed) && !looksTimestampType) {
    return null;
  }
  // Normalize space separator to T for consistent Date parsing
  const normalized = trimmed.includes(" ") && !trimmed.includes("T")
    ? trimmed.replace(" ", "T")
    : trimmed;
  const hasZone = /(?:Z|[+-]\d{2}:?\d{2})$/i.test(normalized);
  const parsed = new Date(hasZone ? normalized : `${normalized}Z`);
  if (Number.isNaN(parsed.getTime())) {
    return null;
  }
  return parsed;
}

function formatTimestamp(date: Date, mode: "utc" | "local"): string {
  if (mode === "utc") {
    return `${date.toISOString().replace("T", " ").replace(/\.\d{3}Z$/, " UTC")}`;
  }
  const pad = (n: number) => String(n).padStart(2, "0");
  const y = date.getFullYear();
  const m = pad(date.getMonth() + 1);
  const d = pad(date.getDate());
  const hh = pad(date.getHours());
  const mm = pad(date.getMinutes());
  const ss = pad(date.getSeconds());
  const offsetMin = -date.getTimezoneOffset();
  const sign = offsetMin >= 0 ? "+" : "-";
  const absMin = Math.abs(offsetMin);
  const offH = pad(Math.floor(absMin / 60));
  const offM = pad(absMin % 60);
  return `${y}-${m}-${d} ${hh}:${mm}:${ss} ${sign}${offH}:${offM}`;
}

function buildRowInsertSql(
  columns: ReadonlyArray<DecodedArrowColumn>,
  rowValues: ReadonlyArray<string | null>,
  tableName: string,
  engine: EngineId,
  spannerDialect?: SpannerDialectKind,
): string {
  const target = quoteQualifiedTableName(tableName || "untitled_table", engine, spannerDialect);
  const quotedCols = columns
    .map((c) => quoteSqlIdentifier(c.name, engine, spannerDialect))
    .join(", ");
  const literals = columns
    .map((_, idx) => formatSqlLiteral(rowValues[idx] ?? null, engine, spannerDialect))
    .join(", ");
  return `INSERT INTO ${target} (${quotedCols}) VALUES (${literals});`;
}

/**
 * Single Record Vertical Inspector slide-over drawer.
 * Displays a single row vertically (Column Name | Data Type | Formatted Value) with
 * column name filtering, collapsible JSON pretty-printing, HEX binary preview,
 * Local/UTC ISO timestamp toggle, Prev/Next row navigation, and Copy as JSON / INSERT SQL.
 */
export function RecordInspectorDrawer({
  open,
  onClose,
  columns,
  rowValues,
  rawBinaryByCol,
  rowIndex,
  totalRows,
  tableName = "untitled_table",
  engine = "sqlite",
  spannerDialect,
  canPrev = false,
  canNext = false,
  onPrevRow,
  onNextRow,
  onCopy,
}: RecordInspectorDrawerProps) {
  const { t } = useI18n();
  const [colFilter, setColFilter] = useState("");
  const [tzMode, setTzMode] = useState<"utc" | "local">("utc");
  const [collapsedJsonCols, setCollapsedJsonCols] = useState<Set<number>>(() => new Set());
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      setColFilter("");
      setCollapsedJsonCols(new Set());
    }
  }, [open]);

  const filteredEntries = useMemo(() => {
    const q = colFilter.trim().toLowerCase();
    return columns
      .map((col, idx) => ({
        col,
        idx,
        value: rowValues[idx] ?? null,
        rawBytes: rawBinaryByCol?.[idx],
      }))
      .filter((entry) => !q || entry.col.name.toLowerCase().includes(q));
  }, [columns, rowValues, rawBinaryByCol, colFilter]);

  const hasAnyTimestamp = useMemo(
    () =>
      columns.some((col, idx) => Boolean(tryParseIsoTimestamp(rowValues[idx] ?? null, col.typeLabel))),
    [columns, rowValues],
  );

  const performCopy = async (key: string, kind: "json" | "insert" | "value", text: string) => {
    const hasClipboardApi =
      typeof navigator !== "undefined" && typeof navigator.clipboard?.writeText === "function";
    if (hasClipboardApi) {
      try {
        await navigator.clipboard.writeText(text);
      } catch {
        useToastStore.getState().pushToast(t("common.copyFailed"), "error", 3200);
        return;
      }
    } else if (!onCopy) {
      useToastStore.getState().pushToast(t("common.copyFailed"), "error", 3200);
      return;
    }
    onCopy?.(kind, text);
    setCopiedKey(key);
    setTimeout(() => setCopiedKey((cur) => (cur === key ? null : cur)), 1500);
  };

  const handleCopyJson = () => {
    const obj = buildRowJsonObject(columns, rowValues);
    void performCopy("json", "json", JSON.stringify(obj, null, 2));
  };

  const handleCopyInsert = () => {
    const sql = buildRowInsertSql(columns, rowValues, tableName, engine, spannerDialect);
    void performCopy("insert", "insert", sql);
  };

  const toggleJsonCollapse = (colIdx: number) => {
    setCollapsedJsonCols((prev) => {
      const next = new Set(prev);
      if (next.has(colIdx)) {
        next.delete(colIdx);
      } else {
        next.add(colIdx);
      }
      return next;
    });
  };

  const rowLabel =
    totalRows !== undefined && totalRows > 0
      ? `Row #${rowIndex + 1} of ${totalRows.toLocaleString()}`
      : `Row #${rowIndex + 1}`;

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      variant="drawer"
      maxWidthClass="max-w-lg"
      title={`Record Inspector · ${rowLabel}`}
      subtitle={`${tableName || "Result row"} · ${columns.length} columns`}
      ariaLabel="Record Inspector"
      headerRight={
        onPrevRow || onNextRow ? (
          <div className="flex items-center gap-1">
            <button
              type="button"
              data-testid="record-inspector-prev-row"
              aria-label="Previous row"
              title="Previous row (↑)"
              disabled={!canPrev || !onPrevRow}
              onClick={() => onPrevRow?.()}
              className="inline-flex h-7 items-center gap-0.5 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 text-[11px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
            >
              <IconChevronUp size={12} />
              <span className="sr-only">Prev</span>
            </button>
            <button
              type="button"
              data-testid="record-inspector-next-row"
              aria-label="Next row"
              title="Next row (↓)"
              disabled={!canNext || !onNextRow}
              onClick={() => onNextRow?.()}
              className="inline-flex h-7 items-center gap-0.5 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 text-[11px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
            >
              <IconChevronDown size={12} />
              <span className="sr-only">Next</span>
            </button>
          </div>
        ) : undefined
      }
      footer={
        <div className="flex w-full flex-wrap items-center justify-between gap-2 text-xs">
          <span className="font-mono text-[10px] text-[var(--text-muted)]">
            {filteredEntries.length} / {columns.length} columns
          </span>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              data-testid="record-inspector-copy-json"
              onClick={handleCopyJson}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
            >
              {copiedKey === "json" ? <IconCheck size={11} /> : <IconCopy size={11} />}
              <span>{copiedKey === "json" ? "Copied JSON" : "Copy as JSON"}</span>
            </button>
            <button
              type="button"
              data-testid="record-inspector-copy-insert"
              onClick={handleCopyInsert}
              className="inline-flex items-center gap-1 rounded-lg bg-[var(--accent-solid)] px-2.5 py-1 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
            >
              {copiedKey === "insert" ? <IconCheck size={11} /> : <IconCopy size={11} />}
              <span>{copiedKey === "insert" ? "Copied INSERT" : "Copy as INSERT SQL"}</span>
            </button>
          </div>
        </div>
      }
    >
      <div className="flex h-full flex-col" data-testid="record-inspector-drawer">
        {/* Sticky Search & Timestamp Timezone Bar */}
        <div className="sticky top-0 z-10 flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-4 py-2.5">
          <div className="relative min-w-[160px] flex-1">
            <IconSearch
              size={12}
              className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-[var(--text-muted)]"
            />
            <input
              type="text"
              data-testid="record-inspector-filter"
              aria-label="Filter columns by name"
              value={colFilter}
              onChange={(e) => setColFilter(e.target.value)}
              placeholder="Filter columns…"
              className="w-full rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] py-1 pr-2.5 pl-7 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
            />
          </div>

          {hasAnyTimestamp ? (
            <div
              role="group"
              aria-label="Timestamp timezone display"
              className="inline-flex items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[10px]"
            >
              <button
                type="button"
                data-testid="record-inspector-tz-utc"
                aria-pressed={tzMode === "utc"}
                onClick={() => setTzMode("utc")}
                className={`rounded-md px-2 py-0.5 font-medium transition ${
                  tzMode === "utc"
                    ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                    : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                }`}
              >
                UTC
              </button>
              <button
                type="button"
                data-testid="record-inspector-tz-local"
                aria-pressed={tzMode === "local"}
                onClick={() => setTzMode("local")}
                className={`rounded-md px-2 py-0.5 font-medium transition ${
                  tzMode === "local"
                    ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                    : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                }`}
              >
                Local
              </button>
            </div>
          ) : null}
        </div>

        {/* Vertical Column List */}
        <div className="divide-y divide-[var(--border-subtle)]/70 px-4 py-2 text-xs">
          {filteredEntries.length === 0 ? (
            <div className="py-8 text-center text-[var(--text-muted)]">
              No columns match “{colFilter}”.
            </div>
          ) : (
            filteredEntries.map(({ col, idx, value, rawBytes }) => {
              const prettyJson = tryParsePrettyJson(value);
              const parsedTs = prettyJson ? null : tryParseIsoTimestamp(value, col.typeLabel);
              const isBinary =
                Boolean(rawBytes) ||
                BINARY_TYPE_RE.test(col.typeLabel) ||
                Boolean(value && /^\\x[0-9a-f]+$/i.test(value.trim()));
              const isJsonCollapsed = collapsedJsonCols.has(idx);
              const copyValKey = `col-${idx}`;

              return (
                <div
                  key={`${col.name}-${idx}`}
                  data-testid={`record-col-row-${col.name}`}
                  className="group py-2.5"
                >
                  <div className="mb-1 flex items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <span className="truncate font-mono text-xs font-semibold text-[var(--text-primary)]">
                        {col.name}
                      </span>
                      <span className="shrink-0 rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--text-muted)]">
                        {col.typeLabel}
                      </span>
                      {prettyJson ? (
                        <span className="shrink-0 rounded bg-[var(--status-info-soft)] px-1 text-[9px] font-semibold text-[var(--status-info)]">
                          JSON
                        </span>
                      ) : null}
                      {isBinary ? (
                        <span className="shrink-0 rounded bg-[var(--env-staging-soft)] px-1 text-[9px] font-semibold text-[var(--env-staging)]">
                          HEX{rawBytes ? ` · ${rawBytes.length} B` : ""}
                        </span>
                      ) : null}
                    </div>

                    <button
                      type="button"
                      aria-label={`Copy ${col.name}`}
                      onClick={() =>
                        performCopy(
                          copyValKey,
                          "value",
                          rawBytes ? bytesToHexString(rawBytes) : (value ?? "NULL"),
                        )
                      }
                      className="rounded p-1 text-[var(--text-muted)] opacity-0 transition hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] focus:opacity-100 group-hover:opacity-100"
                    >
                      {copiedKey === copyValKey ? <IconCheck size={11} /> : <IconCopy size={11} />}
                    </button>
                  </div>

                  {/* Formatted Value */}
                  {value === null && !rawBytes ? (
                    <span className="inline-block rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 font-mono text-[10px] italic text-[var(--text-muted)]">
                      NULL
                    </span>
                  ) : isBinary ? (
                    <pre
                      data-testid={`record-hex-${col.name}`}
                      className="max-h-36 overflow-auto whitespace-pre-wrap break-all rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2 font-mono text-[11px] text-[var(--text-primary)]"
                    >
                      {rawBytes
                        ? formatFullHexDump(rawBytes)
                        : value && /^\\x[0-9a-f]+$/i.test(value.trim())
                          ? value
                          : value
                            ? formatFullHexDump(new TextEncoder().encode(value))
                            : ""}
                    </pre>
                  ) : prettyJson ? (
                    <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)]">
                      <button
                        type="button"
                        data-testid={`record-json-toggle-${col.name}`}
                        aria-expanded={!isJsonCollapsed}
                        onClick={() => toggleJsonCollapse(idx)}
                        className="flex w-full items-center gap-1 px-2 py-1 text-left font-mono text-[10px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                      >
                        {isJsonCollapsed ? (
                          <IconChevronRight size={11} />
                        ) : (
                          <IconChevronDown size={11} />
                        )}
                        <span>{isJsonCollapsed ? "Expand JSON" : "Collapse JSON"}</span>
                      </button>
                      {!isJsonCollapsed ? (
                        <pre
                          data-testid={`record-json-pretty-${col.name}`}
                          className="max-h-56 overflow-auto border-t border-[var(--border-subtle)] p-2 font-mono text-[11px] whitespace-pre-wrap break-all text-[var(--text-primary)]"
                        >
                          {prettyJson}
                        </pre>
                      ) : (
                        <div className="truncate border-t border-[var(--border-subtle)] px-2 py-1 font-mono text-[10px] text-[var(--text-muted)]">
                          {value}
                        </div>
                      )}
                    </div>
                  ) : parsedTs ? (
                    <div className="flex flex-col gap-0.5 font-mono text-xs">
                      <span
                        data-testid={`record-ts-${col.name}`}
                        className="text-[var(--text-primary)]"
                      >
                        {formatTimestamp(parsedTs, tzMode)}
                      </span>
                      <span className="text-[10px] text-[var(--text-muted)]">Raw: {value}</span>
                    </div>
                  ) : (
                    <div className="whitespace-pre-wrap break-all font-mono text-xs text-[var(--text-primary)]">
                      {value}
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>
      </div>
    </ModalShell>
  );
}
