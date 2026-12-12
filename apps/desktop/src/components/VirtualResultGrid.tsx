import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";

import type {
  DecodedArrowColumn,
  DecodedArrowPage,
  EngineId,
  QueryResultMeta,
  RelationalSchema,
} from "../ipc/tauriClient";
import {
  type StagedCellUpdate,
  type StagedRowDelete,
  useStagingStore,
} from "../store/stagingStore";
import { useToastStore } from "../store/toastStore";
import {
  type ExportFormat,
  downloadTextFile,
  exportArrowPage,
} from "../utils/exportData";
import {
  type SpannerDialectKind,
  bytesToHexString,
  classifyCellType,
  findTableMeta,
  formatFullHexDump,
  listSchemaTableNames,
} from "../utils/sqlUtils";

export interface VirtualResultGridProps {
  meta: QueryResultMeta | null;
  pageData: DecodedArrowPage | null;
  pageOffset: number;
  pageSize: number;
  engine?: EngineId | undefined;
  spannerDialect?: SpannerDialectKind | undefined;
  schema?: RelationalSchema | null | undefined;
  readOnly?: boolean | undefined;
  isLoading?: boolean | undefined;
  onPageChange: (nextOffset: number) => void;
  onExport?: ((format: ExportFormat, content: string) => void) | undefined;
  onExportRequest?:
    | ((format: ExportFormat, scope: "page" | "all", csvFormulaGuard: boolean) => void)
    | undefined;
}

const ROW_HEIGHT_PX = 28;
const DEFAULT_COL_WIDTH = 184;
const ROW_NUM_COL_WIDTH = 72;

interface SelectedCellInfo {
  origRowIndex: number;
  colIdx: number;
  colName: string;
  colType: string;
  rawValue: string | null;
  rawBytes?: Uint8Array | undefined;
  rowKey: string;
  pkColumn: string;
  pkValue: string;
  pkValues?: Record<string, string | null> | undefined;
}

interface SortState {
  colIdx: number;
  dir: "asc" | "desc";
}

function tryPrettyJson(raw: string | null): string | null {
  if (!raw) {
    return null;
  }
  const trimmed = raw.trim();
  if (!(trimmed.startsWith("{") || trimmed.startsWith("["))) {
    return null;
  }
  try {
    return JSON.stringify(JSON.parse(trimmed), null, 2);
  } catch {
    return null;
  }
}

interface GridRowProps {
  displayRowNum: number;
  origRowIndex: number;
  rowCells: (string | null)[];
  rowKey: string;
  columns: DecodedArrowColumn[];
  colWidths: number[];
  totalWidth: number;
  topPx: number;
  heightPx: number;
  isDeleted: boolean;
  readOnly: boolean;
  updates: Record<string, StagedCellUpdate>;
  selectedColIdx: number | null;
  onSelectCell: (origRowIndex: number, colIdx: number, focusEditor: boolean) => void;
  onToggleDeleteRow: (origRowIndex: number) => void;
}

const GridRow = memo(function GridRow({
  displayRowNum,
  origRowIndex,
  rowCells,
  rowKey,
  columns,
  colWidths,
  totalWidth,
  topPx,
  heightPx,
  isDeleted,
  readOnly,
  updates,
  selectedColIdx,
  onSelectCell,
  onToggleDeleteRow,
}: GridRowProps) {
  return (
    <div
      style={{
        position: "absolute",
        top: 0,
        left: 0,
        width: `${totalWidth}px`,
        height: `${heightPx}px`,
        transform: `translateY(${topPx}px)`,
      }}
      className={`flex border-b border-slate-200 dark:border-slate-900 ${
        isDeleted
          ? "bg-red-100/70 line-through opacity-75 dark:bg-red-950/40"
          : "hover:bg-slate-100 dark:hover:bg-slate-900/70"
      }`}
    >
      <div
        style={{ width: `${ROW_NUM_COL_WIDTH}px` }}
        className="flex shrink-0 items-center justify-between border-r border-slate-200 px-1.5 py-1 text-right text-slate-500 dark:border-slate-900 dark:text-slate-600"
      >
        {!readOnly ? (
          <button
            type="button"
            aria-label={isDeleted ? `Undo delete row ${displayRowNum}` : `Stage delete row ${displayRowNum}`}
            title={isDeleted ? "Undo row delete" : "Stage row delete"}
            onClick={() => onToggleDeleteRow(origRowIndex)}
            className={`rounded px-1 text-[10px] ${
              isDeleted
                ? "bg-red-600 text-white hover:bg-red-500"
                : "text-slate-400 hover:bg-red-500/20 hover:text-red-500"
            }`}
          >
            {isDeleted ? "↺" : "✕"}
          </button>
        ) : (
          <span />
        )}
        <span className="truncate">{displayRowNum}</span>
      </div>

      {columns.map((col, colIdx) => {
        const original = rowCells[colIdx] ?? null;
        const staged = updates[`${rowKey}::${col.name}`];
        const displayed = staged ? staged.nextValue : original;
        const cellMeta = classifyCellType(col.typeLabel, displayed);
        const width = colWidths[colIdx] ?? DEFAULT_COL_WIDTH;
        const isSelected = selectedColIdx === colIdx;

        return (
          <div
            key={colIdx}
            style={{ width: `${width}px` }}
            onClick={() => onSelectCell(origRowIndex, colIdx, false)}
            onDoubleClick={() => onSelectCell(origRowIndex, colIdx, true)}
            className={`flex shrink-0 cursor-pointer items-center gap-1 truncate border-r border-slate-200 px-2.5 py-1 dark:border-slate-900 ${
              cellMeta.rightAlign ? "justify-end text-right" : ""
            } ${
              isSelected
                ? "ring-1 ring-inset ring-emerald-500"
                : ""
            } ${
              staged
                ? "bg-amber-200/60 text-amber-950 dark:bg-amber-500/20 dark:text-amber-200"
                : "text-slate-800 dark:text-slate-200"
            }`}
            title={displayed ?? "NULL"}
          >
            {displayed === null ? (
              <span className="rounded bg-slate-200/80 px-1 py-0 text-[10px] italic text-slate-500 dark:bg-slate-800 dark:text-slate-400">
                NULL
              </span>
            ) : (
              <>
                {cellMeta.badge && cellMeta.category !== "null" ? (
                  <span
                    className={`shrink-0 rounded px-1 text-[9px] font-semibold ${
                      cellMeta.category === "bigint"
                        ? "bg-violet-500/15 text-violet-700 dark:text-violet-300"
                        : cellMeta.category === "decimal"
                          ? "bg-sky-500/15 text-sky-700 dark:text-sky-300"
                          : cellMeta.category === "binary"
                            ? "bg-amber-500/15 text-amber-700 dark:text-amber-300"
                            : cellMeta.category === "json"
                              ? "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                              : "bg-slate-500/15 text-slate-600 dark:text-slate-300"
                    }`}
                  >
                    {cellMeta.badge}
                  </span>
                ) : null}
                <span className="truncate">{displayed}</span>
              </>
            )}
          </div>
        );
      })}
    </div>
  );
});

export function VirtualResultGrid({
  meta,
  pageData,
  pageOffset,
  pageSize,
  engine = "sqlite",
  spannerDialect,
  schema,
  readOnly = false,
  isLoading = false,
  onPageChange,
  onExport,
  onExportRequest,
}: VirtualResultGridProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const editTextareaRef = useRef<HTMLTextAreaElement | null>(null);

  const [selectedCell, setSelectedCell] = useState<SelectedCellInfo | null>(null);
  const [draftEdit, setDraftEdit] = useState<string>("");
  const [draftIsNull, setDraftIsNull] = useState(false);
  const [inspectorTab, setInspectorTab] = useState<"formatted" | "raw" | "hex">("formatted");
  const [quickFilter, setQuickFilter] = useState("");
  const [sortState, setSortState] = useState<SortState | null>(null);
  const [colWidths, setColWidths] = useState<number[]>([]);
  const [exportScope, setExportScope] = useState<"page" | "all">("page");
  const [csvFormulaGuard, setCsvFormulaGuard] = useState(false);

  const tableName = useStagingStore((s) => s.tableName);
  const setTableName = useStagingStore((s) => s.setTableName);
  const updates = useStagingStore((s) => s.updates);
  const inserts = useStagingStore((s) => s.inserts);
  const deletes = useStagingStore((s) => s.deletes);
  const stageCellEdit = useStagingStore((s) => s.stageCellEdit);
  const revertCellEdit = useStagingStore((s) => s.revertCellEdit);
  const stageRowInsert = useStagingStore((s) => s.stageRowInsert);
  const updateRowInsertCell = useStagingStore((s) => s.updateRowInsertCell);
  const removeRowInsert = useStagingStore((s) => s.removeRowInsert);
  const toggleRowDelete = useStagingStore((s) => s.toggleRowDelete);

  const rows = pageData?.rows ?? [];
  const columns = pageData?.columns ?? [];
  const schemaTables = useMemo(() => listSchemaTableNames(schema), [schema]);

  // Clear stale Cell Inspector & scroll to top on query or page change.
  useEffect(() => {
    setSelectedCell(null);
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
    }
  }, [meta?.session_id, meta?.elapsed_ms, pageOffset]);

  // Reset column widths and sort state when result schema changes.
  const colSignature = useMemo(
    () => columns.map((c) => `${c.name}:${c.typeLabel}`).join("|"),
    [columns],
  );
  useEffect(() => {
    setColWidths(columns.map(() => DEFAULT_COL_WIDTH));
    setSortState(null);
    setQuickFilter("");
  }, [colSignature, columns.length]);

  // Resolve real PK columns from introspected schema (supports composite PKs!).
  const pkColIndices = useMemo(() => {
    const tableInfo = findTableMeta(schema, tableName);
    if (tableInfo) {
      const schemaPks = tableInfo.table.columns
        .filter((c) => c.is_primary_key)
        .map((c) => c.name.toLowerCase());
      const matched = columns
        .map((col, idx) => ({ idx, lower: col.name.toLowerCase() }))
        .filter((item) => schemaPks.includes(item.lower))
        .map((item) => item.idx);
      if (matched.length > 0) {
        return matched;
      }
    }
    return columns.length > 0 ? [0] : [];
  }, [schema, tableName, columns]);

  const computeRowIdentity = useCallback(
    (rowCells: (string | null)[], origRowIndex: number) => {
      if (pkColIndices.length > 1) {
        const pkValues: Record<string, string | null> = {};
        const keyParts: string[] = [];
        for (const idx of pkColIndices) {
          const colName = columns[idx]?.name ?? `col_${idx}`;
          const val = rowCells[idx] ?? null;
          pkValues[colName] = val;
          keyParts.push(`${colName}=${val ?? "NULL"}`);
        }
        const firstIdx = pkColIndices[0] ?? 0;
        const firstCol = columns[firstIdx]?.name ?? "id";
        const firstVal = rowCells[firstIdx] ?? String(pageOffset + origRowIndex);
        return {
          rowKey: keyParts.join("|"),
          pkColumn: firstCol,
          pkValue: firstVal,
          pkValues,
        };
      }

      const pkIdx = pkColIndices[0] ?? 0;
      const pkCol = columns[pkIdx]?.name ?? "id";
      const pkVal = String(rowCells[pkIdx] ?? pageOffset + origRowIndex);
      return {
        rowKey: pkVal,
        pkColumn: pkCol,
        pkValue: pkVal,
        pkValues: undefined,
      };
    },
    [pkColIndices, columns, pageOffset],
  );

  // Client-side filter & sort over loaded page rows, preserving original row indices.
  const visibleRowIndices = useMemo(() => {
    let indices = rows.map((_, i) => i);
    const q = quickFilter.trim().toLowerCase();
    if (q) {
      indices = indices.filter((idx) => {
        const row = rows[idx] ?? [];
        return row.some((cell) => (cell ?? "null").toLowerCase().includes(q));
      });
    }
    if (sortState) {
      const { colIdx, dir } = sortState;
      const mul = dir === "asc" ? 1 : -1;
      indices = [...indices].sort((a, b) => {
        const va = rows[a]?.[colIdx] ?? null;
        const vb = rows[b]?.[colIdx] ?? null;
        if (va === null && vb === null) return 0;
        if (va === null) return 1;
        if (vb === null) return -1;
        const na = Number(va);
        const nb = Number(vb);
        if (!Number.isNaN(na) && !Number.isNaN(nb) && va.trim() !== "" && vb.trim() !== "") {
          return (na - nb) * mul;
        }
        return va.localeCompare(vb) * mul;
      });
    }
    return indices;
  }, [rows, quickFilter, sortState]);

  const effectiveColWidths = useMemo(
    () => columns.map((_, idx) => colWidths[idx] ?? DEFAULT_COL_WIDTH),
    [columns, colWidths],
  );

  const totalWidth = useMemo(
    () =>
      ROW_NUM_COL_WIDTH +
      effectiveColWidths.reduce((acc, w) => acc + w, 0),
    [effectiveColWidths],
  );

  const rowVirtualizer = useVirtualizer({
    count: visibleRowIndices.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT_PX,
    overscan: 12,
  });

  const handleSelectCell = useCallback(
    (origRowIndex: number, colIdx: number, focusEditor: boolean) => {
      const col = columns[colIdx];
      const rowCells = rows[origRowIndex] ?? [];
      if (!col) return;
      const ident = computeRowIdentity(rowCells, origRowIndex);
      const original = rowCells[colIdx] ?? null;
      const staged = updates[`${ident.rowKey}::${col.name}`];
      const displayed = staged ? staged.nextValue : original;
      const rawBytes = pageData?.rawBinaryCells?.[`${origRowIndex}:${colIdx}`];

      setSelectedCell({
        origRowIndex,
        colIdx,
        colName: col.name,
        colType: col.typeLabel,
        rawValue: displayed,
        rawBytes,
        rowKey: ident.rowKey,
        pkColumn: ident.pkColumn,
        pkValue: ident.pkValue,
        pkValues: ident.pkValues,
      });
      setDraftEdit(displayed ?? "");
      setDraftIsNull(displayed === null);
      if (rawBytes) {
        setInspectorTab("hex");
      } else {
        setInspectorTab("formatted");
      }
      if (focusEditor && !readOnly) {
        requestAnimationFrame(() => editTextareaRef.current?.focus());
      }
    },
    [columns, rows, computeRowIdentity, updates, pageData?.rawBinaryCells, readOnly],
  );

  const handleToggleDeleteRow = useCallback(
    (origRowIndex: number) => {
      const rowCells = rows[origRowIndex] ?? [];
      const ident = computeRowIdentity(rowCells, origRowIndex);
      const del: StagedRowDelete = {
        rowKey: ident.rowKey,
        pkColumn: ident.pkColumn,
        pkValue: ident.pkValue,
        ...(ident.pkValues ? { pkValues: ident.pkValues } : {}),
      };
      toggleRowDelete(del);
    },
    [rows, computeRowIdentity, toggleRowDelete],
  );

  const startResizeColumn = (colIdx: number, startX: number) => {
    const startWidth = effectiveColWidths[colIdx] ?? DEFAULT_COL_WIDTH;
    const onMove = (e: MouseEvent) => {
      const next = Math.max(80, Math.min(600, startWidth + (e.clientX - startX)));
      setColWidths((prev) => {
        const copy = columns.map((_, i) => prev[i] ?? DEFAULT_COL_WIDTH);
        copy[colIdx] = next;
        return copy;
      });
    };
    const onUp = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  };

  const copyToClipboard = (text: string, label: string) => {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(text).catch(() => undefined);
    }
    useToastStore.getState().pushToast(`Copied ${label}`, "info", 2000);
  };

  if (!meta) {
    return (
      <div className="flex flex-1 items-center justify-center p-4 text-sm text-slate-500">
        Run a SQL query to inspect results via Apache Arrow Binary IPC (Cmd/Ctrl + K for Command
        Palette).
      </div>
    );
  }

  if (!meta.is_result_set) {
    return (
      <div className="flex flex-1 flex-col items-center justify-center gap-1 text-sm text-slate-700 dark:text-slate-300">
        <p className="font-medium text-emerald-600 dark:text-emerald-400">
          Statement completed ({meta.rows_affected ?? 0} rows affected)
        </p>
        <p className="font-mono text-xs text-slate-500">Elapsed: {meta.elapsed_ms} ms</p>
      </div>
    );
  }

  const totalRows = meta.total_rows;
  const pageStart = totalRows === 0 ? 0 : pageOffset + 1;
  const pageEnd = Math.min(pageOffset + rows.length, totalRows);
  const canPrev = pageOffset > 0;
  const canNext = pageOffset + pageSize < totalRows;
  const virtualItems = rowVirtualizer.getVirtualItems();

  const triggerExport = (format: ExportFormat) => {
    if (onExportRequest) {
      onExportRequest(format, exportScope, csvFormulaGuard);
      return;
    }
    if (!pageData) {
      return;
    }
    const content = exportArrowPage(pageData, format, {
      engine,
      ...(spannerDialect ? { spannerDialect } : {}),
      tableName,
      csvFormulaGuard,
    });
    if (onExport) {
      onExport(format, content);
      return;
    }
    downloadTextFile(content, `cairn-export.${format}`);
  };

  const handleAddRow = () => {
    const initial: Record<string, string | null> = {};
    for (const col of columns) {
      initial[col.name] = null;
    }
    stageRowInsert(initial);
  };

  const prettyJson = selectedCell ? tryPrettyJson(selectedCell.rawValue) : null;
  const selectedStaged = selectedCell
    ? updates[`${selectedCell.rowKey}::${selectedCell.colName}`]
    : undefined;

  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      {/* Result Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200 bg-slate-100/80 px-3 py-1.5 text-xs text-slate-600 dark:border-slate-800 dark:bg-slate-900/60 dark:text-slate-400">
        <div className="flex flex-wrap items-center gap-2 font-mono">
          <span>
            Rows {pageStart}–{pageEnd} of {totalRows.toLocaleString()}
          </span>
          <span>{meta.elapsed_ms} ms</span>
          <input
            type="text"
            aria-label="Filter grid rows"
            value={quickFilter}
            onChange={(e) => setQuickFilter(e.target.value)}
            placeholder="Filter page..."
            className="w-32 rounded border border-slate-300 bg-white px-2 py-0.5 text-[11px] text-slate-900 placeholder:text-slate-400 focus:border-emerald-500 focus:outline-none dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
          />
          {!readOnly && columns.length > 0 ? (
            <div className="flex items-center gap-1.5 border-l border-slate-300 pl-2 dark:border-slate-700">
              <button
                type="button"
                onClick={handleAddRow}
                className="rounded border border-emerald-600/50 bg-emerald-50 px-2 py-0.5 text-[11px] font-medium text-emerald-700 hover:bg-emerald-100 dark:bg-emerald-950/60 dark:text-emerald-200 dark:hover:bg-emerald-900/60"
              >
                + Add Row
              </button>
              <input
                type="text"
                aria-label="Grid target table"
                list="cairn-grid-tables"
                value={tableName}
                onChange={(e) => setTableName(e.target.value)}
                title="Target table for staged edits & SQL export"
                className="w-32 rounded border border-slate-300 bg-white px-1.5 py-0.5 text-[11px] text-slate-800 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-200"
              />
              <datalist id="cairn-grid-tables">
                {schemaTables.map((name) => (
                  <option key={name} value={name} />
                ))}
              </datalist>
            </div>
          ) : null}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {/* Export Controls: Page vs All */}
          <div className="flex items-center gap-1 border-r border-slate-300 pr-2 dark:border-slate-800">
            <select
              aria-label="Export scope"
              value={exportScope}
              onChange={(e) => setExportScope(e.target.value as "page" | "all")}
              className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-[10px] text-slate-700 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300"
            >
              <option value="page">Page ({rows.length})</option>
              <option value="all">All ({totalRows.toLocaleString()})</option>
            </select>
            {(["csv", "json", "ndjson", "sql"] as const).map((fmt) => (
              <button
                key={fmt}
                type="button"
                onClick={() => triggerExport(fmt)}
                title={`Export ${exportScope === "all" ? `all ${totalRows.toLocaleString()} rows` : `current page (${rows.length} rows)`} as ${fmt.toUpperCase()}`}
                className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] uppercase text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
              >
                {fmt}
              </button>
            ))}
            <label
              className="ml-1 flex cursor-pointer items-center gap-1 text-[10px] text-slate-500"
              title="Prefix spreadsheet formula triggers (=, +, -, @) when exporting CSV"
            >
              <input
                type="checkbox"
                aria-label="CSV Formula Guard"
                checked={csvFormulaGuard}
                onChange={(e) => setCsvFormulaGuard(e.target.checked)}
                className="h-3 w-3 accent-emerald-500"
              />
              <span>Safe CSV</span>
            </label>
          </div>

          <button
            type="button"
            disabled={!canPrev || isLoading}
            onClick={() => onPageChange(Math.max(0, pageOffset - pageSize))}
            className="rounded border border-slate-300 px-2 py-0.5 text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
          >
            Prev
          </button>
          <button
            type="button"
            disabled={!canNext || isLoading}
            onClick={() => onPageChange(pageOffset + pageSize)}
            className="rounded border border-slate-300 px-2 py-0.5 text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
          >
            Next
          </button>
        </div>
      </div>

      {isLoading ? (
        <div className="border-b border-emerald-500/30 bg-emerald-50 px-3 py-1 text-[11px] text-emerald-800 dark:bg-emerald-950/40 dark:text-emerald-200">
          Loading Apache Arrow result page...
        </div>
      ) : null}

      <div className="flex min-h-0 flex-1">
        <div ref={scrollRef} className="min-h-0 flex-1 overflow-auto font-mono text-xs">
          {/* Sticky Header with explicit min-w-max / totalWidth so horizontal scroll never clips */}
          <div
            style={{ width: `${totalWidth}px` }}
            className="sticky top-0 z-10 flex min-w-max border-b border-slate-300 bg-slate-100 font-semibold text-slate-700 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
          >
            <div
              style={{ width: `${ROW_NUM_COL_WIDTH}px` }}
              className="shrink-0 border-r border-slate-200 px-2 py-1.5 text-right text-slate-500 dark:border-slate-800"
            >
              #
            </div>
            {columns.map((col, colIdx) => {
              const width = effectiveColWidths[colIdx] ?? DEFAULT_COL_WIDTH;
              const isSorted = sortState?.colIdx === colIdx;
              const isPk = pkColIndices.includes(colIdx);
              return (
                <div
                  key={colIdx}
                  style={{ width: `${width}px` }}
                  className="relative flex shrink-0 items-center justify-between border-r border-slate-200 px-2.5 py-1.5 dark:border-slate-800"
                  title={`${col.name} (${col.typeLabel}) — click to sort`}
                >
                  <button
                    type="button"
                    onClick={() =>
                      setSortState((prev) =>
                        prev?.colIdx === colIdx
                          ? prev.dir === "asc"
                            ? { colIdx, dir: "desc" }
                            : null
                          : { colIdx, dir: "asc" },
                      )
                    }
                    className="flex min-w-0 flex-1 items-center gap-1 truncate text-left"
                  >
                    {isPk ? (
                      <span className="shrink-0 rounded bg-amber-500/20 px-1 text-[9px] font-bold text-amber-700 dark:text-amber-300">
                        PK
                      </span>
                    ) : null}
                    <span className="truncate">{col.name}</span>
                    <span className="shrink-0 text-[10px] font-normal text-slate-500">
                      {col.typeLabel}
                    </span>
                    {isSorted ? (
                      <span className="shrink-0 text-emerald-500">
                        {sortState.dir === "asc" ? "▲" : "▼"}
                      </span>
                    ) : null}
                  </button>
                  <div
                    role="separator"
                    aria-orientation="vertical"
                    aria-label={`Resize column ${col.name}`}
                    onMouseDown={(e) => {
                      e.preventDefault();
                      startResizeColumn(colIdx, e.clientX);
                    }}
                    className="absolute top-0 right-0 h-full w-1.5 cursor-col-resize hover:bg-emerald-500/50"
                  />
                </div>
              );
            })}
          </div>

          {/* Staged Inserted Rows Preview (Editable Inline) */}
          {inserts.length > 0 ? (
            <div style={{ width: `${totalWidth}px` }} className="min-w-max border-b border-emerald-500/40">
              {inserts.map((ins, insIdx) => (
                <div
                  key={ins.tempId}
                  className="flex items-center border-b border-emerald-500/20 bg-emerald-50/70 dark:bg-emerald-950/30"
                >
                  <div
                    style={{ width: `${ROW_NUM_COL_WIDTH}px` }}
                    className="flex shrink-0 items-center justify-between border-r border-emerald-500/20 px-1.5 py-1 text-[10px] font-semibold text-emerald-700 dark:text-emerald-300"
                  >
                    <button
                      type="button"
                      aria-label={`Remove staged insert ${insIdx + 1}`}
                      onClick={() => removeRowInsert(ins.tempId)}
                      className="rounded px-1 hover:bg-red-500/20 hover:text-red-500"
                    >
                      ✕
                    </button>
                    <span>+NEW</span>
                  </div>
                  {columns.map((col, colIdx) => {
                    const width = effectiveColWidths[colIdx] ?? DEFAULT_COL_WIDTH;
                    const val = ins.values[col.name] ?? null;
                    return (
                      <div
                        key={colIdx}
                        style={{ width: `${width}px` }}
                        className="shrink-0 border-r border-emerald-500/20 px-1.5 py-0.5"
                      >
                        <input
                          type="text"
                          aria-label={`New row ${insIdx + 1} ${col.name}`}
                          value={val ?? ""}
                          placeholder="NULL"
                          onChange={(e) =>
                            updateRowInsertCell(
                              ins.tempId,
                              col.name,
                              e.target.value === "" ? null : e.target.value,
                            )
                          }
                          className="w-full rounded border border-emerald-500/30 bg-white px-1.5 py-0.5 text-[11px] text-slate-900 placeholder:italic placeholder:text-slate-400 dark:bg-slate-950 dark:text-emerald-100"
                        />
                      </div>
                    );
                  })}
                </div>
              ))}
            </div>
          ) : null}

          {/* Virtualized Rows (with jsdom fallback when virtualItems is empty) */}
          {virtualItems.length > 0 ? (
            <div
              style={{
                height: `${rowVirtualizer.getTotalSize()}px`,
                width: `${totalWidth}px`,
                position: "relative",
              }}
              className="min-w-max"
            >
              {virtualItems.map((vRow) => {
                const origIdx = visibleRowIndices[vRow.index] ?? vRow.index;
                const rowCells = rows[origIdx] ?? [];
                const ident = computeRowIdentity(rowCells, origIdx);
                const isDeleted = Boolean(deletes[ident.rowKey]);
                const selectedCol =
                  selectedCell && selectedCell.origRowIndex === origIdx
                    ? selectedCell.colIdx
                    : null;

                return (
                  <GridRow
                    key={vRow.key}
                    displayRowNum={pageOffset + origIdx + 1}
                    origRowIndex={origIdx}
                    rowCells={rowCells}
                    rowKey={ident.rowKey}
                    columns={columns}
                    colWidths={effectiveColWidths}
                    totalWidth={totalWidth}
                    topPx={vRow.start}
                    heightPx={vRow.size}
                    isDeleted={isDeleted}
                    readOnly={readOnly}
                    updates={updates}
                    selectedColIdx={selectedCol}
                    onSelectCell={handleSelectCell}
                    onToggleDeleteRow={handleToggleDeleteRow}
                  />
                );
              })}
            </div>
          ) : visibleRowIndices.length > 0 ? (
            <div style={{ width: `${totalWidth}px`, position: "relative", height: `${Math.min(visibleRowIndices.length, 50) * ROW_HEIGHT_PX}px` }} className="min-w-max">
              {visibleRowIndices.slice(0, 50).map((origIdx, visIdx) => {
                const rowCells = rows[origIdx] ?? [];
                const ident = computeRowIdentity(rowCells, origIdx);
                const isDeleted = Boolean(deletes[ident.rowKey]);
                const selectedCol =
                  selectedCell && selectedCell.origRowIndex === origIdx
                    ? selectedCell.colIdx
                    : null;
                return (
                  <GridRow
                    key={origIdx}
                    displayRowNum={pageOffset + origIdx + 1}
                    origRowIndex={origIdx}
                    rowCells={rowCells}
                    rowKey={ident.rowKey}
                    columns={columns}
                    colWidths={effectiveColWidths}
                    totalWidth={totalWidth}
                    topPx={visIdx * ROW_HEIGHT_PX}
                    heightPx={ROW_HEIGHT_PX}
                    isDeleted={isDeleted}
                    readOnly={readOnly}
                    updates={updates}
                    selectedColIdx={selectedCol}
                    onSelectCell={handleSelectCell}
                    onToggleDeleteRow={handleToggleDeleteRow}
                  />
                );
              })}
            </div>
          ) : (
            <div className="p-6 text-center text-slate-500">
              {quickFilter.trim() ? "No rows match filter on this page." : "Result set has 0 rows."}
            </div>
          )}
        </div>

        {/* Upgraded Cell Inspector */}
        {selectedCell ? (
          <aside
            aria-label="Cell Inspector"
            className="flex w-84 shrink-0 flex-col border-l border-slate-200 bg-slate-50 p-3 font-mono text-xs dark:border-slate-800 dark:bg-slate-900/80"
          >
            <div className="mb-2 flex items-center justify-between gap-2">
              <div className="min-w-0">
                <div className="truncate font-semibold text-emerald-700 dark:text-emerald-300">
                  {selectedCell.colName}
                </div>
                <div className="text-[10px] text-slate-500">
                  {selectedCell.colType} · Row #{pageOffset + selectedCell.origRowIndex + 1}
                </div>
              </div>
              <button
                type="button"
                onClick={() => setSelectedCell(null)}
                className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] text-slate-600 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-400 dark:hover:bg-slate-800"
              >
                Close
              </button>
            </div>

            {/* View mode tabs + Copy Cell / Row */}
            <div className="mb-2 flex flex-wrap items-center justify-between gap-1">
              <div className="flex items-center gap-1 rounded border border-slate-300 bg-white p-0.5 text-[10px] dark:border-slate-700 dark:bg-slate-950">
                <button
                  type="button"
                  onClick={() => setInspectorTab("formatted")}
                  className={`rounded px-1.5 py-0.5 ${
                    inspectorTab === "formatted"
                      ? "bg-emerald-600 text-white"
                      : "text-slate-500 hover:text-slate-900 dark:text-slate-400"
                  }`}
                >
                  Formatted
                </button>
                <button
                  type="button"
                  onClick={() => setInspectorTab("raw")}
                  className={`rounded px-1.5 py-0.5 ${
                    inspectorTab === "raw"
                      ? "bg-emerald-600 text-white"
                      : "text-slate-500 hover:text-slate-900 dark:text-slate-400"
                  }`}
                >
                  Raw
                </button>
                <button
                  type="button"
                  onClick={() => setInspectorTab("hex")}
                  className={`rounded px-1.5 py-0.5 ${
                    inspectorTab === "hex"
                      ? "bg-emerald-600 text-white"
                      : "text-slate-500 hover:text-slate-900 dark:text-slate-400"
                  }`}
                >
                  HEX
                </button>
              </div>
              <div className="flex items-center gap-1">
                <button
                  type="button"
                  onClick={() => {
                    const text =
                      inspectorTab === "hex" && selectedCell.rawBytes
                        ? bytesToHexString(selectedCell.rawBytes)
                        : (selectedCell.rawValue ?? "NULL");
                    copyToClipboard(text, "cell value");
                  }}
                  className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                >
                  Copy Cell
                </button>
                <button
                  type="button"
                  onClick={() => {
                    const row = rows[selectedCell.origRowIndex] ?? [];
                    const obj: Record<string, string | null> = {};
                    columns.forEach((c, idx) => {
                      obj[c.name] = row[idx] ?? null;
                    });
                    copyToClipboard(JSON.stringify(obj, null, 2), "row JSON");
                  }}
                  className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                >
                  Copy Row
                </button>
              </div>
            </div>

            <pre className="min-h-24 flex-1 overflow-auto whitespace-pre-wrap break-all rounded border border-slate-300 bg-white p-2 text-[11px] text-slate-800 dark:border-slate-800 dark:bg-slate-950 dark:text-slate-200">
              {inspectorTab === "hex"
                ? selectedCell.rawBytes
                  ? formatFullHexDump(selectedCell.rawBytes)
                  : selectedCell.rawValue !== null
                    ? formatFullHexDump(new TextEncoder().encode(selectedCell.rawValue))
                    : "NULL"
                : inspectorTab === "formatted"
                  ? (prettyJson ?? selectedCell.rawValue ?? "NULL")
                  : (selectedCell.rawValue ?? "NULL")}
            </pre>

            {!readOnly ? (
              <div className="mt-2 space-y-1.5 border-t border-slate-200 pt-2 dark:border-slate-800">
                <div className="flex items-center justify-between">
                  <label className="text-[10px] uppercase text-slate-500 dark:text-slate-400">
                    Stage Cell Edit
                  </label>
                  <label className="flex cursor-pointer items-center gap-1 text-[10px] text-slate-600 dark:text-slate-300">
                    <input
                      type="checkbox"
                      aria-label="Set cell to NULL"
                      checked={draftIsNull}
                      onChange={(e) => setDraftIsNull(e.target.checked)}
                      className="h-3 w-3 accent-amber-500"
                    />
                    <span>NULL</span>
                  </label>
                </div>
                <textarea
                  ref={editTextareaRef}
                  aria-label="Cell edit value"
                  rows={3}
                  disabled={draftIsNull}
                  value={draftIsNull ? "" : draftEdit}
                  placeholder={draftIsNull ? "NULL" : "Enter value..."}
                  onChange={(e) => setDraftEdit(e.target.value)}
                  className="w-full rounded border border-slate-300 bg-white px-2 py-1 text-xs text-slate-900 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                />
                <div className="flex gap-1.5">
                  <button
                    type="button"
                    onClick={() => {
                      const row = rows[selectedCell.origRowIndex] ?? [];
                      const orig = row[selectedCell.colIdx] ?? null;
                      const nextVal = draftIsNull ? null : draftEdit;
                      stageCellEdit({
                        rowKey: selectedCell.rowKey,
                        pkColumn: selectedCell.pkColumn,
                        pkValue: selectedCell.pkValue,
                        ...(selectedCell.pkValues ? { pkValues: selectedCell.pkValues } : {}),
                        column: selectedCell.colName,
                        originalValue: orig,
                        nextValue: nextVal,
                      });
                      setSelectedCell((prev) =>
                        prev ? { ...prev, rawValue: nextVal } : null,
                      );
                    }}
                    className="flex-1 rounded bg-amber-600 px-2 py-1 text-xs font-semibold text-white hover:bg-amber-500"
                  >
                    Stage Change (Local Buffer)
                  </button>
                  {selectedStaged ? (
                    <button
                      type="button"
                      onClick={() => {
                        revertCellEdit(selectedCell.rowKey, selectedCell.colName);
                        const orig = selectedStaged.originalValue;
                        setDraftEdit(orig ?? "");
                        setDraftIsNull(orig === null);
                        setSelectedCell((prev) =>
                          prev ? { ...prev, rawValue: orig } : null,
                        );
                      }}
                      className="rounded border border-slate-300 px-2 py-1 text-xs text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                    >
                      Revert
                    </button>
                  ) : null}
                </div>
              </div>
            ) : null}
          </aside>
        ) : null}
      </div>
    </div>
  );
}
