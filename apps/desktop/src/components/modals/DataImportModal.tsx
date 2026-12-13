import { useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../../i18n";
import type {
  EnvironmentTag,
  ImportDataToTableRequest,
  ImportDocumentsRequest,
  ImportOutcome,
  ImportPreview,
  RelationalSchema,
} from "../../ipc/tauriClient";
import { findTableMeta, listSchemaTableNames } from "../../utils/sqlUtils";

export interface DataImportModalProps {
  open: boolean;
  mode: "relational" | "document";
  schema?: RelationalSchema | null | undefined;
  initialNamespace?: string | undefined;
  initialTable?: string | undefined;
  initialDatabase?: string | undefined;
  initialCollection?: string | undefined;
  readOnly: boolean;
  environment: EnvironmentTag;
  onClose: () => void;
  onPreviewContent: (content: string, format?: string) => Promise<ImportPreview | null>;
  onImportRelational?:
    | ((
        req: Omit<ImportDataToTableRequest, "connectionId">,
      ) => Promise<{ outcome?: ImportOutcome; needsConfirmation?: boolean; error?: string }>)
    | undefined;
  onImportDocuments?:
    | ((
        req: Omit<ImportDocumentsRequest, "connectionId">,
      ) => Promise<{ outcome?: ImportOutcome; needsConfirmation?: boolean; error?: string }>)
    | undefined;
}

export const MAX_IMPORT_BYTES = 16 * 1024 * 1024;
const LARGE_TEXTAREA_THRESHOLD = 256 * 1024;

export function DataImportModal({
  open,
  mode,
  schema,
  initialNamespace = "",
  initialTable = "",
  initialDatabase = "",
  initialCollection = "",
  readOnly,
  environment,
  onClose,
  onPreviewContent,
  onImportRelational,
  onImportDocuments,
}: DataImportModalProps) {
  const { t } = useI18n();
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const [step, setStep] = useState<1 | 2 | 3>(1);
  const [content, setContent] = useState("");
  const [loadedFileMeta, setLoadedFileMeta] = useState<{ name: string; size: number } | null>(null);
  const [formatOverride, setFormatOverride] = useState<"" | "csv" | "tsv" | "json" | "ndjson">("");
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [namespace, setNamespace] = useState(initialNamespace);
  const [table, setTable] = useState(initialTable);
  const [database, setDatabase] = useState(initialDatabase);
  const [collection, setCollection] = useState(initialCollection);
  const [columnMapping, setColumnMapping] = useState<Record<string, string>>({});
  const [batchSize, setBatchSize] = useState(500);
  const [isBusy, setIsBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [needsConfirmation, setNeedsConfirmation] = useState(false);
  const [outcome, setOutcome] = useState<ImportOutcome | null>(null);

  useEffect(() => {
    if (!open) {
      if (previouslyFocusedRef.current) {
        previouslyFocusedRef.current.focus();
        previouslyFocusedRef.current = null;
      }
      return;
    }
    previouslyFocusedRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setStep(1);
    setContent("");
    setLoadedFileMeta(null);
    setFormatOverride("");
    setPreview(null);
    setNamespace(initialNamespace);
    setTable(initialTable);
    setDatabase(initialDatabase);
    setCollection(initialCollection);
    setColumnMapping({});
    setBatchSize(500);
    setError(null);
    setNeedsConfirmation(false);
    setOutcome(null);
    const onWinKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onWinKey);
    return () => window.removeEventListener("keydown", onWinKey);
  }, [open, initialNamespace, initialTable, initialDatabase, initialCollection]);

  const tableNames = useMemo(() => listSchemaTableNames(schema), [schema]);

  const targetTableColumns = useMemo(() => {
    const qualified = namespace.trim() ? `${namespace.trim()}.${table.trim()}` : table.trim();
    const meta = findTableMeta(schema, qualified);
    return meta ? meta.table.columns.map((c) => c.name) : [];
  }, [schema, namespace, table]);

  if (!open) {
    return null;
  }

  const isProd = environment === "production";

  const handleFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    if (file.size > MAX_IMPORT_BYTES) {
      setError(
        `File "${file.name}" is ${(file.size / (1024 * 1024)).toFixed(1)} MiB, exceeding the 16 MiB import limit.`,
      );
      e.target.value = "";
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") {
        setContent(reader.result);
        setLoadedFileMeta({ name: file.name, size: file.size });
        setError(null);
      }
    };
    reader.onerror = () => {
      setError(`Failed to read file "${file.name}".`);
    };
    reader.readAsText(file);
  };

  const handlePreview = async () => {
    if (!content.trim()) {
      setError("Paste data or choose a file to preview.");
      return;
    }
    if (new TextEncoder().encode(content).byteLength > MAX_IMPORT_BYTES) {
      setError("Import payload exceeds the 16 MiB maximum size limit.");
      return;
    }
    setIsBusy(true);
    setError(null);
    try {
      const result = await onPreviewContent(content, formatOverride || undefined);
      if (!result) {
        setError("Unable to parse input content.");
        return;
      }
      setPreview(result);
      const initialMap: Record<string, string> = {};
      for (const col of result.columns) {
        initialMap[col.name] = col.name;
      }
      setColumnMapping(initialMap);
      setStep(2);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setIsBusy(false);
    }
  };

  const runImport = async (confirmedDangerous: boolean) => {
    setIsBusy(true);
    setError(null);
    try {
      if (mode === "relational" && onImportRelational) {
        if (!table.trim()) {
          setError("Target table name is required.");
          return;
        }
        let targetNs = namespace.trim();
        let targetTbl = table.trim();
        if (!targetNs && targetTbl.includes(".")) {
          const dot = targetTbl.indexOf(".");
          targetNs = targetTbl.slice(0, dot).trim();
          targetTbl = targetTbl.slice(dot + 1).trim();
        }
        const detectedFmt =
          (formatOverride || preview?.detectedFormat || "csv") as
            | "csv"
            | "tsv"
            | "json"
            | "ndjson";
        const filteredMapping: Record<string, string> = {};
        for (const [src, dst] of Object.entries(columnMapping)) {
          if (dst.trim()) {
            filteredMapping[src] = dst.trim();
          }
        }
        const res = await onImportRelational({
          ...(targetNs ? { namespace: targetNs } : {}),
          table: targetTbl,
          content,
          format: detectedFmt,
          columnMapping: filteredMapping,
          batchSize,
          confirmedDangerous,
        });
        if (res.needsConfirmation) {
          setNeedsConfirmation(true);
          setError(res.error ?? "Confirmation required before importing into this environment.");
          return;
        }
        if (res.error) {
          setError(res.error);
          return;
        }
        setNeedsConfirmation(false);
        setOutcome(res.outcome ?? null);
        setStep(3);
      } else if (mode === "document" && onImportDocuments) {
        if (!database.trim() || !collection.trim()) {
          setError("Target database and collection are required.");
          return;
        }
        const rawFmt = formatOverride || preview?.detectedFormat || "json";
        const docFmt: "json" | "ndjson" | "csv" =
          rawFmt === "ndjson"
            ? "ndjson"
            : rawFmt === "csv" || rawFmt === "tsv"
              ? "csv"
              : "json";
        const res = await onImportDocuments({
          database: database.trim(),
          collection: collection.trim(),
          content,
          format: docFmt,
          batchSize,
          confirmedDangerous,
        });
        if (res.needsConfirmation) {
          setNeedsConfirmation(true);
          setError(res.error ?? "Confirmation required before importing documents.");
          return;
        }
        if (res.error) {
          setError(res.error);
          return;
        }
        setNeedsConfirmation(false);
        setOutcome(res.outcome ?? null);
        setStep(3);
      }
    } finally {
      setIsBusy(false);
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Data Import Wizard"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-6 backdrop-blur-[2px]"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onClose();
        } else if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'input:not([disabled]), textarea:not([disabled]), select:not([disabled]), button:not([disabled])',
          );
          if (focusables.length > 0) {
            const first = focusables[0];
            const last = focusables[focusables.length - 1];
            if (e.shiftKey && document.activeElement === first) {
              e.preventDefault();
              last?.focus();
            } else if (!e.shiftKey && document.activeElement === last) {
              e.preventDefault();
              first?.focus();
            }
          }
        }
      }}
    >
      <div
        ref={dialogRef}
        style={{ boxShadow: "var(--shadow-modal)" }}
        className="flex max-h-[86vh] w-full max-w-3xl flex-col overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-4 py-3">
          <div className="flex items-center gap-2">
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              {t("modal.importData")} ({mode === "document" ? "Documents" : "Table"})
            </h2>
            <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 font-mono tabular-nums text-[10px] text-[var(--text-secondary)]">
              Step {step} / 3
            </span>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {t("common.close")}
          </button>
        </div>

        {readOnly ? (
          <div className="border-b border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-4 py-2 text-xs text-[var(--env-staging)]">
            Connection is in True Read-Only mode. Disable Read-Only to execute data imports.
          </div>
        ) : null}

        {isProd ? (
          <div className="border-b border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-4 py-1.5 text-xs font-medium text-[var(--env-prod)]">
            Production target — confirmation required before importing.
          </div>
        ) : null}

        <div className="min-h-0 flex-1 space-y-3 overflow-auto p-4 text-xs">
          {step === 1 ? (
            <>
              <div className="flex flex-wrap items-center gap-3">
                <label className="flex items-center gap-2 text-[var(--text-secondary)]">
                  <span className="font-medium text-[var(--text-primary)]">Choose File:</span>
                  <input
                    type="file"
                    aria-label="Import file"
                    accept=".csv,.tsv,.json,.ndjson,.txt"
                    onChange={handleFileChange}
                    className="text-xs text-[var(--text-secondary)]"
                  />
                </label>
                <label className="ml-auto flex items-center gap-1.5 text-[var(--text-secondary)]">
                  <span>Format:</span>
                  <select
                    aria-label="Import format"
                    value={formatOverride}
                    onChange={(e) =>
                      setFormatOverride(
                        e.target.value as "" | "csv" | "tsv" | "json" | "ndjson",
                      )
                    }
                    className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 text-[var(--text-primary)]"
                  >
                    <option value="">Auto-detect</option>
                    <option value="csv">CSV</option>
                    <option value="tsv">TSV</option>
                    <option value="json">JSON Array</option>
                    <option value="ndjson">NDJSON</option>
                  </select>
                </label>
              </div>

              {content.length > LARGE_TEXTAREA_THRESHOLD ? (
                <div className="space-y-2 rounded-xl border border-[var(--accent)]/40 bg-[var(--accent-soft)] p-3">
                  <div className="flex items-center justify-between">
                    <span className="font-mono font-semibold text-[var(--accent)]">
                      Loaded {loadedFileMeta?.name ?? "large payload"} (
                      {(content.length / 1024).toFixed(0)} KiB) — direct textarea editing disabled
                      for smooth performance
                    </span>
                    <button
                      type="button"
                      onClick={() => {
                        setContent("");
                        setLoadedFileMeta(null);
                      }}
                      className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    >
                      Clear File
                    </button>
                  </div>
                  <pre className="max-h-40 overflow-auto rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2 font-mono text-[11px] text-[var(--text-secondary)]">
                    {content.slice(0, 4096)}
                    {"\n... (preview truncated to first 4 KiB)"}
                  </pre>
                </div>
              ) : (
                <label className="block space-y-1">
                  <span className="text-[var(--text-secondary)]">
                    Or paste CSV / TSV / JSON / NDJSON content directly (max 16 MiB):
                  </span>
                  <textarea
                    aria-label="Import content"
                    rows={10}
                    value={content}
                    onChange={(e) => {
                      setContent(e.target.value);
                      setLoadedFileMeta(null);
                    }}
                    placeholder={'id,name,email\n1,Alice,alice@example.com\n2,Bob,bob@example.com'}
                    className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                  />
                </label>
              )}
            </>
          ) : step === 2 && preview ? (
            <>
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2 font-mono">
                <span className="text-[var(--text-secondary)]">
                  Detected: <strong className="text-[var(--text-primary)]">{preview.detectedFormat.toUpperCase()}</strong> ·{" "}
                  {preview.columns.length} columns · ~
                  {preview.estimatedRows.toLocaleString()} rows
                </span>
                <label className="flex items-center gap-1.5 text-[var(--text-secondary)]">
                  <span>Batch Size:</span>
                  <input
                    type="number"
                    aria-label="Import batch size"
                    min={1}
                    max={5000}
                    value={batchSize}
                    onChange={(e) => {
                      const n = Number.parseInt(e.target.value, 10);
                      setBatchSize(Number.isFinite(n) && n > 0 ? n : 500);
                    }}
                    className="w-20 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-0.5 text-[var(--text-primary)]"
                  />
                </label>
              </div>

              {preview.warnings && preview.warnings.length > 0 ? (
                <div className="space-y-1 rounded-xl border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-3 py-2 text-xs text-[var(--env-staging)]">
                  <div className="font-semibold">Import Preview Warnings:</div>
                  {preview.warnings.map((w, idx) => (
                    <div key={idx} className="font-mono text-[11px]">
                      • {w}
                    </div>
                  ))}
                </div>
              ) : null}

              {mode === "relational" ? (
                <div className="grid gap-2 sm:grid-cols-2">
                  <label className="space-y-1">
                    <span className="text-[var(--text-secondary)]">
                      Namespace / Schema (optional)
                    </span>
                    <input
                      type="text"
                      aria-label="Import target namespace"
                      value={namespace}
                      onChange={(e) => setNamespace(e.target.value)}
                      placeholder="public"
                      className="w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-[var(--text-secondary)]">Target Table</span>
                    <input
                      type="text"
                      aria-label="Import target table"
                      list="cairn-import-tables"
                      value={table}
                      onChange={(e) => {
                        const raw = e.target.value;
                        if (!namespace.trim() && raw.includes(".") && tableNames.includes(raw)) {
                          const dot = raw.indexOf(".");
                          setNamespace(raw.slice(0, dot));
                          setTable(raw.slice(dot + 1));
                        } else {
                          setTable(raw);
                        }
                      }}
                      placeholder="users"
                      className="w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                    />
                    <datalist id="cairn-import-tables">
                      {tableNames.map((tbl) => (
                        <option key={tbl} value={tbl} />
                      ))}
                    </datalist>
                  </label>
                </div>
              ) : (
                <div className="grid gap-2 sm:grid-cols-2">
                  <label className="space-y-1">
                    <span className="text-[var(--text-secondary)]">Target Database</span>
                    <input
                      type="text"
                      aria-label="Import target database"
                      value={database}
                      onChange={(e) => setDatabase(e.target.value)}
                      className="w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 font-mono text-[var(--text-primary)]"
                    />
                  </label>
                  <label className="space-y-1">
                    <span className="text-[var(--text-secondary)]">Target Collection</span>
                    <input
                      type="text"
                      aria-label="Import target collection"
                      value={collection}
                      onChange={(e) => setCollection(e.target.value)}
                      className="w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 font-mono text-[var(--text-primary)]"
                    />
                  </label>
                </div>
              )}

              {/* Column Mapping for Relational Imports */}
              {mode === "relational" && preview.columns.length > 0 ? (
                <div className="space-y-1.5">
                  <div className="font-semibold text-[var(--text-primary)]">
                    Column Mapping (leave blank to skip column)
                  </div>
                  <div className="grid gap-1.5 sm:grid-cols-2">
                    {preview.columns.map((col) => (
                      <div
                        key={col.name}
                        className="flex items-center gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1"
                      >
                        <span className="min-w-0 flex-1 truncate font-mono text-[var(--text-primary)]">
                          {col.name}{" "}
                          <span className="text-[10px] text-[var(--text-muted)]">
                            ({col.inferredType})
                          </span>
                        </span>
                        <span className="text-[var(--text-muted)]">→</span>
                        <input
                          type="text"
                          aria-label={`Map column ${col.name}`}
                          list="cairn-import-target-cols"
                          value={columnMapping[col.name] ?? ""}
                          onChange={(e) =>
                            setColumnMapping((prev) => ({
                              ...prev,
                              [col.name]: e.target.value,
                            }))
                          }
                          className="w-32 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[var(--text-primary)]"
                        />
                      </div>
                    ))}
                    <datalist id="cairn-import-target-cols">
                      {targetTableColumns.map((c) => (
                        <option key={c} value={c} />
                      ))}
                    </datalist>
                  </div>
                </div>
              ) : null}

              {/* Sample Data Preview */}
              <div>
                <div className="mb-1 font-semibold text-[var(--text-primary)]">
                  Sample Rows Preview ({preview.sampleRows.length})
                </div>
                <div className="max-h-44 overflow-auto rounded-xl border border-[var(--border-subtle)]">
                  <table className="w-full border-collapse font-mono text-[11px]">
                    <thead className="bg-[var(--bg-elevated)] text-[var(--text-secondary)]">
                      <tr>
                        {preview.columns.map((c, i) => (
                          <th
                            key={i}
                            className="border-b border-r border-[var(--border-subtle)] px-2 py-1 text-left"
                          >
                            {c.name}
                          </th>
                        ))}
                      </tr>
                    </thead>
                    <tbody>
                      {preview.sampleRows.slice(0, 10).map((row, rIdx) => (
                        <tr
                          key={rIdx}
                          className="border-b border-[var(--border-subtle)] text-[var(--text-primary)]"
                        >
                          {preview.columns.map((_c, cIdx) => (
                            <td
                              key={cIdx}
                              className="max-w-44 truncate border-r border-[var(--border-subtle)] px-2 py-1"
                            >
                              {row[cIdx] ?? (
                                <span className="italic text-[var(--text-muted)]">NULL</span>
                              )}
                            </td>
                          ))}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            </>
          ) : (
            <div className="space-y-2 rounded-xl border border-[var(--env-dev)]/40 bg-[var(--env-dev-soft)] p-4 text-center">
              <div className="text-sm font-semibold text-[var(--env-dev)]">
                Import Completed Successfully
              </div>
              {outcome ? (
                <p className="font-mono text-xs text-[var(--text-secondary)]">
                  Imported {outcome.rowsImported.toLocaleString()} rows in {outcome.batchesExecuted}{" "}
                  {outcome.batchesExecuted === 1 ? "batch" : "batches"} ({outcome.elapsedMs} ms).
                </p>
              ) : null}
            </div>
          )}

          {error ? (
            <div className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] p-2 font-mono text-xs text-[var(--env-prod)]">
              {error}
            </div>
          ) : null}
        </div>

        <div className="flex items-center justify-between border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/50 px-4 py-3 text-xs">
          {step === 2 ? (
            <button
              type="button"
              onClick={() => {
                setStep(1);
                setNeedsConfirmation(false);
                setError(null);
              }}
              className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              Back
            </button>
          ) : (
            <span />
          )}

          <div className="flex items-center gap-2">
            {step === 1 ? (
              <button
                type="button"
                disabled={isBusy || !content.trim()}
                onClick={() => void handlePreview()}
                className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
              >
                {isBusy ? "Parsing..." : "Preview & Map"}
              </button>
            ) : step === 2 ? (
              needsConfirmation ? (
                <button
                  type="button"
                  disabled={isBusy || readOnly}
                  onClick={() => void runImport(true)}
                  className="rounded-lg bg-[var(--env-staging)] px-4 py-1.5 font-semibold text-white hover:opacity-90 disabled:opacity-40"
                >
                  {isBusy ? "Importing..." : "Confirm & Import"}
                </button>
              ) : (
                <button
                  type="button"
                  disabled={isBusy || readOnly}
                  onClick={() => void runImport(false)}
                  className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
                >
                  {isBusy ? "Importing..." : "Run Transactional Import"}
                </button>
              )
            ) : (
              <button
                type="button"
                onClick={onClose}
                className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
              >
                Done
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
