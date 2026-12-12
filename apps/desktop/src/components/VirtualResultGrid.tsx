import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";

import type {
  ColumnStats,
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
  type VisualFilterChip,
  type VisualFilterOperator,
  type VisualSortChip,
  buildVisualBrowseSql,
  bytesToHexString,
  classifyCellType,
  compareGridCellValues,
  findTableMeta,
  formatFullHexDump,
  listSchemaTableNames,
} from "../utils/sqlUtils";

export interface VirtualResultGridProps {
  meta: QueryResultMeta | null;
  pageData: DecodedArrowPage | null;
  pageCache?: Record<number, DecodedArrowPage> | undefined;
  pageOffset: number;
  pageSize: number;
  engine?: EngineId | undefined;
  spannerDialect?: SpannerDialectKind | undefined;
  schema?: RelationalSchema | null | undefined;
  readOnly?: boolean | undefined;
  isLoading?: boolean | undefined;
  onPageChange: (nextOffset: number) => void;
  onFetchCachePage?: ((pageIndex: number) => Promise<DecodedArrowPage | null> | void) | undefined;
  onComputeColumnStats?: ((colIdx: number) => Promise<ColumnStats | null>) | undefined;
  onRunVisualSql?: ((sql: string) => void) | undefined;
  onExport?: ((format: ExportFormat, content: string) => void) | undefined;
  onExportRequest?:
    | ((format: ExportFormat, scope: "page" | "all", csvFormulaGuard: boolean) => void)
    | undefined;
  onExportToFile?:
    | ((format: ExportFormat, fileName: string, csvFormulaGuard: boolean) => void)
    | undefined;
}

const ROW_HEIGHT_PX = 28;
const DEFAULT_COL_WIDTH = 184;
const ROW_NUM_COL_WIDTH = 72;
const H_VIRT_COL_THRESHOLD = 25;

const FILTER_OPERATORS: VisualFilterOperator[] = [
  "=",
  "!=",
  ">",
  ">=",
  "<",
  "<=",
  "LIKE",
  "ILIKE",
  "IS NULL",
  "IS NOT NULL",
  "IN",
];

interface SelectedCellCoord {
  /** Global 0-based row index across the full result set (pageOffset + rowInPage). */
  absRowIndex: number;
  /** Row index inside the page that supplied the row. */
  rowInPage: number;
  /** Page index supplying the row. */
  pageIndex: number;
  colIdx: number;
  colName: string;
  colType: string;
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

function computeLocalColumnStats(
  col: DecodedArrowColumn,
  rows: (string | null)[][],
  colIdx: number,
): ColumnStats {
  let nonNull = 0;
  let nullCount = 0;
  const freq = new Map<string, number>();
  let minVal: string | null = null;
  let maxVal: string | null = null;
  let numSum = 0;
  let numCount = 0;
  const nums: number[] = [];
  let minLen = Number.POSITIVE_INFINITY;
  let maxLen = 0;
  let lenSum = 0;
  let trueCount = 0;
  let falseCount = 0;

  for (const r of rows) {
    const val = r[colIdx] ?? null;
    if (val === null) {
      nullCount += 1;
      continue;
    }
    nonNull += 1;
    freq.set(val, (freq.get(val) ?? 0) + 1);
    if (minVal === null || compareGridCellValues(val, minVal) < 0) {
      minVal = val;
    }
    if (maxVal === null || compareGridCellValues(val, maxVal) > 0) {
      maxVal = val;
    }
    const trimmed = val.trim();
    const num = Number(trimmed);
    if (trimmed !== "" && Number.isFinite(num)) {
      numSum += num;
      numCount += 1;
      nums.push(num);
    }
    const lower = trimmed.toLowerCase();
    if (lower === "true") trueCount += 1;
    if (lower === "false") falseCount += 1;
    minLen = Math.min(minLen, val.length);
    maxLen = Math.max(maxLen, val.length);
    lenSum += val.length;
  }

  let mean: number | null = null;
  let stddev: number | null = null;
  if (numCount > 0 && numCount === nonNull) {
    mean = numSum / numCount;
    const variance =
      nums.reduce((acc, n) => acc + (n - (mean ?? 0)) * (n - (mean ?? 0)), 0) / numCount;
    stddev = Math.sqrt(variance);
  }

  const topValues = Array.from(freq.entries())
    .sort((a, b) => b[1] - a[1])
    .slice(0, 8)
    .map(([value, count]) => ({ value, count }));

  return {
    columnIndex: colIdx,
    columnName: col.name,
    dataType: col.typeLabel,
    totalRows: rows.length,
    nonNullCount: nonNull,
    nullCount,
    distinctCount: freq.size,
    distinctIsExact: true,
    minValue: minVal,
    maxValue: maxVal,
    numericSum: mean !== null ? numSum : null,
    numericMean: mean,
    numericStddev: stddev,
    stringMinLen: nonNull > 0 ? minLen : null,
    stringMaxLen: nonNull > 0 ? maxLen : null,
    stringAvgLen: nonNull > 0 ? lenSum / nonNull : null,
    trueCount: trueCount + falseCount > 0 ? trueCount : null,
    falseCount: trueCount + falseCount > 0 ? falseCount : null,
    topValues,
  };
}

interface GridRowProps {
  displayRowNum: number;
  absRowIndex: number;
  rowInPage: number;
  pageIndex: number;
  rowCells: (string | null)[] | null;
  rowKey: string;
  columns: DecodedArrowColumn[];
  pinnedColIndices: number[];
  pinnedLeftOffsets: Record<number, number>;
  visibleUnpinnedColIndices: number[];
  unpinnedLeftSpacerPx: number;
  unpinnedRightSpacerPx: number;
  colWidths: number[];
  totalWidth: number;
  topPx: number;
  heightPx: number;
  isDeleted: boolean;
  readOnly: boolean;
  updates: Record<string, StagedCellUpdate>;
  selectedColIdx: number | null;
  onSelectCell: (
    absRowIndex: number,
    pageIndex: number,
    rowInPage: number,
    colIdx: number,
    focusEditor: boolean,
  ) => void;
  onToggleDeleteRow: (absRowIndex: number, pageIndex: number, rowInPage: number) => void;
}

const GridRow = memo(function GridRow({
  displayRowNum,
  absRowIndex,
  rowInPage,
  pageIndex,
  rowCells,
  rowKey,
  columns,
  pinnedColIndices,
  pinnedLeftOffsets,
  visibleUnpinnedColIndices,
  unpinnedLeftSpacerPx,
  unpinnedRightSpacerPx,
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
  const renderCell = (colIdx: number, isPinned: boolean) => {
    const col = columns[colIdx];
    if (!col) return null;
    const width = colWidths[colIdx] ?? DEFAULT_COL_WIDTH;
    const stickyLeft = isPinned ? pinnedLeftOffsets[colIdx] : undefined;

    if (!rowCells) {
      return (
        <div
          key={colIdx}
          style={{
            width: `${width}px`,
            ...(stickyLeft !== undefined ? { left: `${stickyLeft}px` } : {}),
          }}
          className={`flex shrink-0 items-center border-r border-slate-200 px-2.5 py-1 dark:border-slate-900 ${
            isPinned ? "sticky z-10 bg-white dark:bg-slate-950" : ""
          }`}
        >
          <span className="h-3 w-3/4 animate-pulse rounded bg-slate-200 dark:bg-slate-800" />
        </div>
      );
    }

    const original = rowCells[colIdx] ?? null;
    const staged = updates[`${rowKey}::${col.name}`];
    const displayed = staged ? staged.nextValue : original;
    const cellMeta = classifyCellType(col.typeLabel, displayed);
    const isSelected = selectedColIdx === colIdx;
    const isLastPinned =
      isPinned && pinnedColIndices[pinnedColIndices.length - 1] === colIdx;

    return (
      <div
        key={colIdx}
        role="gridcell"
        aria-selected={isSelected}
        style={{
          width: `${width}px`,
          ...(stickyLeft !== undefined ? { left: `${stickyLeft}px` } : {}),
        }}
        onClick={() => onSelectCell(absRowIndex, pageIndex, rowInPage, colIdx, false)}
        onDoubleClick={() => onSelectCell(absRowIndex, pageIndex, rowInPage, colIdx, true)}
        className={`flex shrink-0 cursor-pointer items-center gap-1 truncate border-r border-slate-200 px-2.5 py-1 dark:border-slate-900 ${
          cellMeta.rightAlign ? "justify-end text-right" : ""
        } ${isSelected ? "ring-1 ring-inset ring-emerald-500" : ""} ${
          isPinned
            ? `sticky z-10 ${isLastPinned ? "shadow-[2px_0_4px_-2px_rgba(0,0,0,0.2)]" : ""}`
            : ""
        } ${
          staged
            ? "bg-amber-200/70 text-amber-950 dark:bg-amber-500/20 dark:text-amber-200"
            : isPinned
              ? "bg-white text-slate-800 dark:bg-slate-950 dark:text-slate-200"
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
  };

  return (
    <div
      role="row"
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
        style={{ width: `${ROW_NUM_COL_WIDTH}px`, left: 0 }}
        className="sticky z-10 flex shrink-0 items-center justify-between border-r border-slate-200 bg-slate-50 px-1.5 py-1 text-right text-slate-500 dark:border-slate-900 dark:bg-slate-950 dark:text-slate-500"
      >
        {!readOnly && rowCells ? (
          <button
            type="button"
            aria-label={
              isDeleted
                ? `Undo delete row ${displayRowNum}`
                : `Stage delete row ${displayRowNum}`
            }
            title={isDeleted ? "Undo row delete" : "Stage row delete"}
            onClick={() => onToggleDeleteRow(absRowIndex, pageIndex, rowInPage)}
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

      {pinnedColIndices.map((colIdx) => renderCell(colIdx, true))}
      {unpinnedLeftSpacerPx > 0 ? (
        <div style={{ width: `${unpinnedLeftSpacerPx}px` }} className="shrink-0" />
      ) : null}
      {visibleUnpinnedColIndices.map((colIdx) => renderCell(colIdx, false))}
      {unpinnedRightSpacerPx > 0 ? (
        <div style={{ width: `${unpinnedRightSpacerPx}px` }} className="shrink-0" />
      ) : null}
    </div>
  );
});

export function VirtualResultGrid({
  meta,
  pageData,
  pageCache,
  pageOffset,
  pageSize,
  engine = "sqlite",
  spannerDialect,
  schema,
  readOnly = false,
  isLoading = false,
  onPageChange,
  onFetchCachePage,
  onComputeColumnStats,
  onRunVisualSql,
  onExport,
  onExportRequest,
  onExportToFile,
}: VirtualResultGridProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const editTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const requestedPagesRef = useRef<Set<number>>(new Set());

  const [selectedCell, setSelectedCell] = useState<SelectedCellCoord | null>(null);
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [inspectorWidthPx, setInspectorWidthPx] = useState(336);
  const [draftEdit, setDraftEdit] = useState<string>("");
  const [draftIsNull, setDraftIsNull] = useState(false);
  const [inspectorTab, setInspectorTab] = useState<"formatted" | "raw" | "hex">("formatted");
  const [quickFilter, setQuickFilter] = useState("");
  const [sortState, setSortState] = useState<SortState | null>(null);
  const [colWidths, setColWidths] = useState<number[]>([]);
  const [pinnedCols, setPinnedCols] = useState<number[]>([]);
  const [exportScope, setExportScope] = useState<"page" | "all">("page");
  const [saveFileFormat, setSaveFileFormat] = useState<ExportFormat>("csv");
  const [csvFormulaGuard, setCsvFormulaGuard] = useState(false);
  const [jumpRowDraft, setJumpRowDraft] = useState("");

  // Column Stats popover state
  const [statsState, setStatsState] = useState<{
    colIdx: number;
    loading: boolean;
    stats: ColumnStats | null;
    error: string | null;
  } | null>(null);

  // Visual Filter & Sort SQL Builder state
  const [visualBarOpen, setVisualBarOpen] = useState(false);
  const [visualFilters, setVisualFilters] = useState<VisualFilterChip[]>([]);
  const [visualSorts, setVisualSorts] = useState<VisualSortChip[]>([]);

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

  const currentPageIdx = Math.floor(pageOffset / Math.max(1, pageSize));
  const rows = pageData?.rows ?? [];
  const columns = pageData?.columns ?? [];
  const schemaTables = useMemo(() => listSchemaTableNames(schema), [schema]);

  // Cleanup any active drag resize listeners on unmount
  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
      dragCleanupRef.current = null;
    };
  }, []);

  // Clear stale Cell Inspector, stats popover, and scroll to top on query or explicit page change.
  useEffect(() => {
    setSelectedCell(null);
    setStatsState(null);
    requestedPagesRef.current.clear();
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
    }
  }, [meta?.session_id, meta?.elapsed_ms, pageOffset]);

  // Reset column widths, pinning, sort, and quick filter when result schema changes.
  const colSignature = useMemo(
    () => columns.map((c) => `${c.name}:${c.typeLabel}`).join("|"),
    [columns],
  );
  useEffect(() => {
    setColWidths(columns.map(() => DEFAULT_COL_WIDTH));
    setPinnedCols([]);
    setSortState(null);
    setQuickFilter("");
    setVisualFilters([]);
    setVisualSorts([]);
  }, [colSignature, columns.length]);

  // Resolve real PK columns from introspected schema (supports composite PKs + PK-less detection).
  const pkResolution = useMemo(() => {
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
        return { indices: matched, hasVerifiedPk: true, isPkLessTable: false };
      }
      return {
        indices: columns.length > 0 ? [0] : [],
        hasVerifiedPk: false,
        isPkLessTable: true,
      };
    }
    return {
      indices: columns.length > 0 ? [0] : [],
      hasVerifiedPk: false,
      isPkLessTable: false,
    };
  }, [schema, tableName, columns]);

  const pkColIndices = pkResolution.indices;

  // Detect whether col0 values on the current page have duplicates when no schema PK is verified.
  const hasDuplicateFallbackKeys = useMemo(() => {
    if (pkResolution.hasVerifiedPk || pkColIndices.length !== 1) {
      return false;
    }
    const pkIdx = pkColIndices[0] ?? 0;
    const seen = new Set<string>();
    for (const r of rows) {
      const v = r[pkIdx];
      if (v === null || v === undefined) {
        return true;
      }
      if (seen.has(v)) {
        return true;
      }
      seen.add(v);
    }
    return false;
  }, [pkResolution.hasVerifiedPk, pkColIndices, rows]);

  const computeRowIdentity = useCallback(
    (rowCells: (string | null)[], absRowIndex: number) => {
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
        const firstVal = rowCells[firstIdx] ?? String(absRowIndex);
        return {
          rowKey: keyParts.join("|"),
          pkColumn: firstCol,
          pkValue: firstVal,
          pkValues,
        };
      }

      const pkIdx = pkColIndices[0] ?? 0;
      const pkCol = columns[pkIdx]?.name ?? "id";
      const rawPk = rowCells[pkIdx];
      const pkVal = String(rawPk ?? absRowIndex);
      const useSafeRowKey =
        pkResolution.isPkLessTable || hasDuplicateFallbackKeys || rawPk === null || rawPk === undefined;
      return {
        rowKey: useSafeRowKey ? `__row_${absRowIndex}` : pkVal,
        pkColumn: pkCol,
        pkValue: pkVal,
        pkValues: undefined,
      };
    },
    [pkColIndices, columns, pkResolution.isPkLessTable, hasDuplicateFallbackKeys],
  );

  // Resolve any cached page by page index.
  const getPageByIndex = useCallback(
    (pIdx: number): DecodedArrowPage | null => {
      if (pIdx === currentPageIdx && pageData) {
        return pageData;
      }
      return pageCache?.[pIdx] ?? null;
    },
    [currentPageIdx, pageData, pageCache],
  );

  // Continuous virtual scrolling across all meta.total_rows when pageCache fetching is wired
  // and no local page-only filter/sort is active.
  const totalRows = meta?.total_rows ?? 0;
  const isLocalTransformActive = quickFilter.trim().length > 0 || sortState !== null;
  const continuousMode =
    Boolean(onFetchCachePage) &&
    totalRows > pageSize &&
    !isLocalTransformActive &&
    pageOffset === 0;

  // Client-side filter & sort over loaded page rows, using BigInt-safe compare + effective staged values.
  const visibleRowIndices = useMemo(() => {
    let indices = rows.map((_, i) => i);
    const q = quickFilter.trim().toLowerCase();
    if (q) {
      indices = indices.filter((idx) => {
        const row = rows[idx] ?? [];
        const ident = computeRowIdentity(row, pageOffset + idx);
        return columns.some((col, colIdx) => {
          const staged = updates[`${ident.rowKey}::${col.name}`];
          const val = staged ? staged.nextValue : (row[colIdx] ?? null);
          return (val ?? "null").toLowerCase().includes(q);
        });
      });
    }
    if (sortState) {
      const { colIdx, dir } = sortState;
      const colName = columns[colIdx]?.name ?? "";
      const mul = dir === "asc" ? 1 : -1;
      indices = [...indices].sort((a, b) => {
        const rowA = rows[a] ?? [];
        const rowB = rows[b] ?? [];
        const identA = computeRowIdentity(rowA, pageOffset + a);
        const identB = computeRowIdentity(rowB, pageOffset + b);
        const stagedA = updates[`${identA.rowKey}::${colName}`];
        const stagedB = updates[`${identB.rowKey}::${colName}`];
        const va = stagedA ? stagedA.nextValue : (rowA[colIdx] ?? null);
        const vb = stagedB ? stagedB.nextValue : (rowB[colIdx] ?? null);
        return compareGridCellValues(va, vb) * mul;
      });
    }
    return indices;
  }, [rows, columns, quickFilter, sortState, updates, computeRowIdentity, pageOffset]);

  const effectiveColWidths = useMemo(
    () => columns.map((_, idx) => colWidths[idx] ?? DEFAULT_COL_WIDTH),
    [columns, colWidths],
  );

  const pinnedColIndices = useMemo(
    () => pinnedCols.filter((idx) => idx >= 0 && idx < columns.length),
    [pinnedCols, columns.length],
  );

  const unpinnedColIndices = useMemo(() => {
    const pinnedSet = new Set(pinnedColIndices);
    const result: number[] = [];
    for (let i = 0; i < columns.length; i += 1) {
      if (!pinnedSet.has(i)) {
        result.push(i);
      }
    }
    return result;
  }, [columns.length, pinnedColIndices]);

  const pinnedLeftOffsets = useMemo(() => {
    const map: Record<number, number> = {};
    let left = ROW_NUM_COL_WIDTH;
    for (const idx of pinnedColIndices) {
      map[idx] = left;
      left += effectiveColWidths[idx] ?? DEFAULT_COL_WIDTH;
    }
    return map;
  }, [pinnedColIndices, effectiveColWidths]);

  const totalWidth = useMemo(
    () =>
      ROW_NUM_COL_WIDTH +
      effectiveColWidths.reduce((acc, w) => acc + w, 0),
    [effectiveColWidths],
  );

  const rowVirtualizer = useVirtualizer({
    count: continuousMode ? totalRows : visibleRowIndices.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT_PX,
    overscan: 12,
  });

  const shouldVirtualizeCols = columns.length > H_VIRT_COL_THRESHOLD;
  const colVirtualizer = useVirtualizer({
    horizontal: true,
    count: shouldVirtualizeCols ? unpinnedColIndices.length : 0,
    getScrollElement: () => scrollRef.current,
    estimateSize: (i) => {
      const colIdx = unpinnedColIndices[i] ?? 0;
      return effectiveColWidths[colIdx] ?? DEFAULT_COL_WIDTH;
    },
    overscan: 6,
  });

  const virtualRowItems = rowVirtualizer.getVirtualItems();
  const virtualColItems = shouldVirtualizeCols ? colVirtualizer.getVirtualItems() : [];

  const { visibleUnpinnedColIndices, unpinnedLeftSpacerPx, unpinnedRightSpacerPx } =
    useMemo(() => {
      if (!shouldVirtualizeCols || virtualColItems.length === 0) {
        return {
          visibleUnpinnedColIndices: unpinnedColIndices,
          unpinnedLeftSpacerPx: 0,
          unpinnedRightSpacerPx: 0,
        };
      }
      const first = virtualColItems[0];
      const last = virtualColItems[virtualColItems.length - 1];
      const totalUnpinnedSize = colVirtualizer.getTotalSize();
      const leftPx = first ? first.start : 0;
      const rightPx = last ? Math.max(0, totalUnpinnedSize - last.end) : 0;
      const indices: number[] = [];
      for (const vc of virtualColItems) {
        const colIdx = unpinnedColIndices[vc.index];
        if (colIdx !== undefined) {
          indices.push(colIdx);
        }
      }
      return {
        visibleUnpinnedColIndices: indices,
        unpinnedLeftSpacerPx: leftPx,
        unpinnedRightSpacerPx: rightPx,
      };
    }, [shouldVirtualizeCols, virtualColItems, unpinnedColIndices, colVirtualizer]);

  // Prefetch missing visible pages + adjacent next page in continuous virtual scroll mode.
  useEffect(() => {
    if (!continuousMode || !onFetchCachePage || virtualRowItems.length === 0) {
      return;
    }
    const needed = new Set<number>();
    let maxPageSeen = 0;
    for (const vr of virtualRowItems) {
      const pIdx = Math.floor(vr.index / Math.max(1, pageSize));
      needed.add(pIdx);
      if (pIdx > maxPageSeen) {
        maxPageSeen = pIdx;
      }
    }
    // Prefetch 1 page ahead for silky 60fps scrolling
    const maxPages = Math.ceil(totalRows / Math.max(1, pageSize));
    if (maxPageSeen + 1 < maxPages) {
      needed.add(maxPageSeen + 1);
    }
    for (const pIdx of needed) {
      if (getPageByIndex(pIdx) || requestedPagesRef.current.has(pIdx)) {
        continue;
      }
      requestedPagesRef.current.add(pIdx);
      void Promise.resolve(onFetchCachePage(pIdx)).finally(() => {
        requestedPagesRef.current.delete(pIdx);
      });
    }
  }, [continuousMode, onFetchCachePage, virtualRowItems, pageSize, totalRows, getPageByIndex]);

  // Live derivation of selectedCell value so reverting or clearing staging updates inspector immediately!
  const selectedCellLiveValue = useMemo(() => {
    if (!selectedCell) {
      return null;
    }
    const staged = updates[`${selectedCell.rowKey}::${selectedCell.colName}`];
    if (staged) {
      return staged.nextValue;
    }
    const page = getPageByIndex(selectedCell.pageIndex);
    return page?.rows[selectedCell.rowInPage]?.[selectedCell.colIdx] ?? null;
  }, [selectedCell, updates, getPageByIndex]);

  // Sync draft editor when staging externally reverts or clears the selected cell.
  const prevSelectedLiveRef = useRef<string | null | undefined>(undefined);
  useEffect(() => {
    if (!selectedCell) {
      prevSelectedLiveRef.current = undefined;
      return;
    }
    if (prevSelectedLiveRef.current !== selectedCellLiveValue) {
      prevSelectedLiveRef.current = selectedCellLiveValue;
      setDraftEdit(selectedCellLiveValue ?? "");
      setDraftIsNull(selectedCellLiveValue === null);
    }
  }, [selectedCell, selectedCellLiveValue]);

  const handleSelectCell = useCallback(
    (
      absRowIndex: number,
      pIdx: number,
      rowInPage: number,
      colIdx: number,
      focusEditor: boolean,
    ) => {
      const col = columns[colIdx];
      const page = getPageByIndex(pIdx);
      const rowCells = page?.rows[rowInPage];
      if (!col || !rowCells) return;
      const ident = computeRowIdentity(rowCells, absRowIndex);
      const original = rowCells[colIdx] ?? null;
      const staged = updates[`${ident.rowKey}::${col.name}`];
      const displayed = staged ? staged.nextValue : original;
      const rawBytes = page?.rawBinaryCells?.[`${rowInPage}:${colIdx}`];

      prevSelectedLiveRef.current = displayed;
      setSelectedCell({
        absRowIndex,
        rowInPage,
        pageIndex: pIdx,
        colIdx,
        colName: col.name,
        colType: col.typeLabel,
        rawBytes,
        rowKey: ident.rowKey,
        pkColumn: ident.pkColumn,
        pkValue: ident.pkValue,
        pkValues: ident.pkValues,
      });
      setInspectorOpen(true);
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
    [columns, getPageByIndex, computeRowIdentity, updates, readOnly],
  );

  const handleToggleDeleteRow = useCallback(
    (absRowIndex: number, pIdx: number, rowInPage: number) => {
      const page = getPageByIndex(pIdx);
      const rowCells = page?.rows[rowInPage] ?? [];
      const ident = computeRowIdentity(rowCells, absRowIndex);
      const del: StagedRowDelete = {
        rowKey: ident.rowKey,
        pkColumn: ident.pkColumn,
        pkValue: ident.pkValue,
        ...(ident.pkValues ? { pkValues: ident.pkValues } : {}),
      };
      toggleRowDelete(del);
    },
    [getPageByIndex, computeRowIdentity, toggleRowDelete],
  );

  const startResizeColumn = (colIdx: number, startX: number) => {
    dragCleanupRef.current?.();
    const startWidth = effectiveColWidths[colIdx] ?? DEFAULT_COL_WIDTH;
    const onMove = (e: MouseEvent) => {
      const next = Math.max(80, Math.min(600, startWidth + (e.clientX - startX)));
      setColWidths((prev) => {
        const copy = columns.map((_, i) => prev[i] ?? DEFAULT_COL_WIDTH);
        copy[colIdx] = next;
        return copy;
      });
    };
    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", cleanup);
      dragCleanupRef.current = null;
    };
    dragCleanupRef.current = cleanup;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", cleanup);
  };

  const startResizeInspector = (startX: number) => {
    dragCleanupRef.current?.();
    const initial = inspectorWidthPx;
    const onMove = (e: MouseEvent) => {
      const next = Math.max(240, Math.min(640, initial - (e.clientX - startX)));
      setInspectorWidthPx(next);
    };
    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", cleanup);
      dragCleanupRef.current = null;
    };
    dragCleanupRef.current = cleanup;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", cleanup);
  };

  const copyToClipboard = (text: string, label: string) => {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(text).catch(() => undefined);
    }
    useToastStore.getState().pushToast(`Copied ${label}`, "info", 2000);
  };

  const handleOpenColumnStats = async (colIdx: number) => {
    const col = columns[colIdx];
    if (!col) return;
    if (statsState?.colIdx === colIdx) {
      setStatsState(null);
      return;
    }
    if (!onComputeColumnStats) {
      setStatsState({
        colIdx,
        loading: false,
        stats: computeLocalColumnStats(col, rows, colIdx),
        error: null,
      });
      return;
    }
    setStatsState({ colIdx, loading: true, stats: null, error: null });
    try {
      const result = await onComputeColumnStats(colIdx);
      setStatsState({
        colIdx,
        loading: false,
        stats: result ?? computeLocalColumnStats(col, rows, colIdx),
        error: null,
      });
    } catch (err) {
      setStatsState({
        colIdx,
        loading: false,
        stats: computeLocalColumnStats(col, rows, colIdx),
        error: err instanceof Error ? err.message : "Failed to compute column stats",
      });
    }
  };

  const handleJumpToRow = () => {
    const parsed = Number.parseInt(jumpRowDraft.trim(), 10);
    if (!Number.isFinite(parsed) || parsed < 1 || totalRows === 0) {
      return;
    }
    const clamped = Math.min(totalRows, Math.max(1, parsed));
    const targetAbs = clamped - 1;
    if (continuousMode) {
      rowVirtualizer.scrollToIndex(targetAbs, { align: "center" });
    } else {
      const targetOffset = Math.floor(targetAbs / Math.max(1, pageSize)) * pageSize;
      onPageChange(targetOffset);
    }
  };

  // Spreadsheet Keyboard Navigation on grid container
  const handleGridKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const tag = (e.target as HTMLElement | null)?.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") {
      return;
    }
    if (columns.length === 0) return;

    const maxVisRow = continuousMode ? totalRows - 1 : visibleRowIndices.length - 1;
    if (maxVisRow < 0) return;

    if (e.key === "Escape") {
      if (statsState) {
        e.preventDefault();
        setStatsState(null);
      } else if (selectedCell) {
        e.preventDefault();
        setSelectedCell(null);
      }
      return;
    }

    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "c" && selectedCell) {
      e.preventDefault();
      if (e.shiftKey) {
        const page = getPageByIndex(selectedCell.pageIndex);
        const row = page?.rows[selectedCell.rowInPage] ?? [];
        const obj: Record<string, string | null> = {};
        columns.forEach((c, idx) => {
          obj[c.name] = row[idx] ?? null;
        });
        copyToClipboard(JSON.stringify(obj, null, 2), "row JSON");
      } else {
        copyToClipboard(selectedCellLiveValue ?? "NULL", "cell value");
      }
      return;
    }

    if (e.key === " " && selectedCell) {
      e.preventDefault();
      setInspectorOpen((prev) => !prev);
      return;
    }

    if ((e.key === "Enter" || e.key === "F2") && selectedCell && !readOnly) {
      e.preventDefault();
      setInspectorOpen(true);
      requestAnimationFrame(() => editTextareaRef.current?.focus());
      return;
    }

    const navKeys = [
      "ArrowDown",
      "ArrowUp",
      "ArrowRight",
      "ArrowLeft",
      "Tab",
      "Home",
      "End",
    ];
    if (!navKeys.includes(e.key)) {
      return;
    }
    e.preventDefault();

    let currentVisRow = 0;
    let currentCol = 0;
    if (selectedCell) {
      currentCol = selectedCell.colIdx;
      if (continuousMode) {
        currentVisRow = selectedCell.absRowIndex;
      } else {
        const found = visibleRowIndices.indexOf(selectedCell.rowInPage);
        currentVisRow = found >= 0 ? found : 0;
      }
    }

    let nextVisRow = currentVisRow;
    let nextCol = currentCol;

    if (e.key === "ArrowDown") {
      nextVisRow = Math.min(maxVisRow, currentVisRow + 1);
    } else if (e.key === "ArrowUp") {
      nextVisRow = Math.max(0, currentVisRow - 1);
    } else if (e.key === "ArrowRight" || (e.key === "Tab" && !e.shiftKey)) {
      if (currentCol + 1 < columns.length) {
        nextCol = currentCol + 1;
      } else if (e.key === "Tab" && currentVisRow + 1 <= maxVisRow) {
        nextVisRow = currentVisRow + 1;
        nextCol = 0;
      }
    } else if (e.key === "ArrowLeft" || (e.key === "Tab" && e.shiftKey)) {
      if (currentCol - 1 >= 0) {
        nextCol = currentCol - 1;
      } else if (e.key === "Tab" && currentVisRow - 1 >= 0) {
        nextVisRow = currentVisRow - 1;
        nextCol = columns.length - 1;
      }
    } else if (e.key === "Home") {
      nextCol = 0;
    } else if (e.key === "End") {
      nextCol = columns.length - 1;
    }

    rowVirtualizer.scrollToIndex(nextVisRow, { align: "auto" });

    if (continuousMode) {
      const nextPageIdx = Math.floor(nextVisRow / Math.max(1, pageSize));
      const nextRowInPage = nextVisRow % Math.max(1, pageSize);
      if (getPageByIndex(nextPageIdx)) {
        handleSelectCell(nextVisRow, nextPageIdx, nextRowInPage, nextCol, false);
      } else if (onFetchCachePage) {
        void Promise.resolve(onFetchCachePage(nextPageIdx)).then((loaded) => {
          if (loaded) {
            handleSelectCell(nextVisRow, nextPageIdx, nextRowInPage, nextCol, false);
          }
        });
      }
    } else {
      const origIdx = visibleRowIndices[nextVisRow] ?? 0;
      handleSelectCell(pageOffset + origIdx, currentPageIdx, origIdx, nextCol, false);
    }
  };

  const visualSqlPreview = useMemo(() => {
    if (!visualBarOpen || !tableName.trim()) return "";
    return buildVisualBrowseSql({
      tableName,
      engine,
      ...(spannerDialect ? { spannerDialect } : {}),
      filters: visualFilters,
      sorts: visualSorts,
      limit: Math.max(pageSize, 100),
    });
  }, [visualBarOpen, tableName, engine, spannerDialect, visualFilters, visualSorts, pageSize]);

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

  const pageStart =
    continuousMode && virtualRowItems.length > 0
      ? (virtualRowItems[0]?.index ?? 0) + 1
      : totalRows === 0
        ? 0
        : pageOffset + 1;
  const pageEnd =
    continuousMode && virtualRowItems.length > 0
      ? Math.min((virtualRowItems[virtualRowItems.length - 1]?.index ?? 0) + 1, totalRows)
      : Math.min(pageOffset + rows.length, totalRows);
  const canPrev = continuousMode ? pageStart > 1 : pageOffset > 0;
  const canNext = continuousMode ? pageEnd < totalRows : pageOffset + pageSize < totalRows;
  const isPartialPage = totalRows > pageSize;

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

  const togglePinColumn = (colIdx: number) => {
    setPinnedCols((prev) =>
      prev.includes(colIdx) ? prev.filter((c) => c !== colIdx) : [...prev, colIdx],
    );
  };

  const prettyJson = selectedCell ? tryPrettyJson(selectedCellLiveValue) : null;
  const selectedStaged = selectedCell
    ? updates[`${selectedCell.rowKey}::${selectedCell.colName}`]
    : undefined;

  const renderHeaderCell = (colIdx: number, isPinned: boolean) => {
    const col = columns[colIdx];
    if (!col) return null;
    const width = effectiveColWidths[colIdx] ?? DEFAULT_COL_WIDTH;
    const isSorted = sortState?.colIdx === colIdx;
    const isPk = pkResolution.hasVerifiedPk
      ? pkColIndices.includes(colIdx)
      : !pkResolution.isPkLessTable && pkColIndices.includes(colIdx);
    const stickyLeft = isPinned ? pinnedLeftOffsets[colIdx] : undefined;
    const isLastPinned =
      isPinned && pinnedColIndices[pinnedColIndices.length - 1] === colIdx;

    return (
      <div
        key={colIdx}
        role="columnheader"
        style={{
          width: `${width}px`,
          ...(stickyLeft !== undefined ? { left: `${stickyLeft}px` } : {}),
        }}
        className={`relative flex shrink-0 items-center justify-between gap-1 border-r border-slate-200 px-2 py-1.5 dark:border-slate-800 ${
          isPinned
            ? `sticky z-20 bg-slate-100 dark:bg-slate-900 ${
                isLastPinned ? "shadow-[2px_0_4px_-2px_rgba(0,0,0,0.2)]" : ""
              }`
            : ""
        }`}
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
            <span className="shrink-0 text-emerald-600 dark:text-emerald-400">
              {sortState.dir === "asc" ? "▲" : "▼"}
            </span>
          ) : null}
        </button>
        <div className="flex shrink-0 items-center gap-0.5 pr-1">
          <button
            type="button"
            aria-label={`Column stats for ${col.name}`}
            title="Column statistics & distribution"
            onClick={(e) => {
              e.stopPropagation();
              void handleOpenColumnStats(colIdx);
            }}
            className={`rounded px-1 text-[10px] ${
              statsState?.colIdx === colIdx
                ? "bg-emerald-600 text-white"
                : "text-slate-400 hover:bg-slate-200 hover:text-slate-700 dark:hover:bg-slate-800 dark:hover:text-slate-200"
            }`}
          >
            Σ
          </button>
          <button
            type="button"
            aria-label={isPinned ? `Unpin column ${col.name}` : `Pin column ${col.name}`}
            title={isPinned ? "Unfreeze column" : "Freeze column left"}
            onClick={(e) => {
              e.stopPropagation();
              togglePinColumn(colIdx);
            }}
            className={`rounded px-0.5 text-[10px] ${
              isPinned
                ? "text-emerald-600 dark:text-emerald-400"
                : "text-slate-400 hover:text-slate-700 dark:hover:text-slate-200"
            }`}
          >
            {isPinned ? "◉" : "○"}
          </button>
        </div>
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
  };

  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      {/* Result Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200 bg-slate-100/80 px-3 py-1.5 text-xs text-slate-600 dark:border-slate-800 dark:bg-slate-900/60 dark:text-slate-400">
        <div className="flex flex-wrap items-center gap-2 font-mono">
          <span>
            Rows {pageStart}–{pageEnd} of {totalRows.toLocaleString()}
          </span>
          <span>{meta.elapsed_ms} ms</span>
          {continuousMode ? (
            <span
              title="Continuous virtual scroll across all pages via LRU cache"
              className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] text-emerald-700 dark:text-emerald-300"
            >
              Continuous
            </span>
          ) : null}
          <input
            type="text"
            aria-label="Filter grid rows"
            value={quickFilter}
            onChange={(e) => setQuickFilter(e.target.value)}
            placeholder={isPartialPage ? "Filter page..." : "Filter rows..."}
            className="w-32 rounded border border-slate-300 bg-white px-2 py-0.5 text-[11px] text-slate-900 placeholder:text-slate-400 focus:border-emerald-500 focus:outline-none dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
          />
          {isPartialPage && isLocalTransformActive ? (
            <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-700 dark:text-amber-300">
              page-only
            </span>
          ) : null}
          {onRunVisualSql && columns.length > 0 ? (
            <button
              type="button"
              onClick={() => setVisualBarOpen((prev) => !prev)}
              className={`rounded border px-2 py-0.5 text-[11px] ${
                visualBarOpen
                  ? "border-emerald-500 bg-emerald-600 text-white"
                  : "border-slate-300 bg-white text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
              }`}
            >
              Visual Filter
            </button>
          ) : null}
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
          {/* Export Controls: Page vs All + Save to File */}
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
                title={`Export ${
                  exportScope === "all"
                    ? `all ${totalRows.toLocaleString()} rows`
                    : `current page (${rows.length} rows)`
                } as ${fmt.toUpperCase()}`}
                className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] uppercase text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
              >
                {fmt}
              </button>
            ))}
            {onExportToFile && meta.session_id ? (
              <div className="ml-1 flex items-center gap-0.5">
                <select
                  aria-label="Save to file format"
                  value={saveFileFormat}
                  onChange={(e) => setSaveFileFormat(e.target.value as ExportFormat)}
                  className="rounded border border-emerald-600/50 bg-white px-1 py-0.5 text-[10px] uppercase text-emerald-800 dark:bg-slate-950 dark:text-emerald-200"
                >
                  <option value="csv">CSV</option>
                  <option value="json">JSON</option>
                  <option value="ndjson">NDJSON</option>
                  <option value="sql">SQL</option>
                </select>
                <button
                  type="button"
                  onClick={() =>
                    onExportToFile(
                      saveFileFormat,
                      `${tableName || "cairn-export"}.${saveFileFormat}`,
                      csvFormulaGuard,
                    )
                  }
                  title="Stream full result set directly to a local file in exports directory"
                  className="rounded border border-emerald-600/50 bg-emerald-50 px-1.5 py-0.5 text-[10px] font-medium text-emerald-800 hover:bg-emerald-100 dark:bg-emerald-950/60 dark:text-emerald-200"
                >
                  Save File
                </button>
              </div>
            ) : null}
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

          {totalRows > pageSize ? (
            <div className="flex items-center gap-1">
              <input
                type="number"
                aria-label="Jump to row"
                min={1}
                max={totalRows}
                value={jumpRowDraft}
                onChange={(e) => setJumpRowDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    handleJumpToRow();
                  }
                }}
                placeholder="Row #"
                className="w-20 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono text-[10px] text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
              />
              <button
                type="button"
                onClick={handleJumpToRow}
                className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
              >
                Go
              </button>
            </div>
          ) : null}

          <button
            type="button"
            disabled={!canPrev || isLoading}
            onClick={() => {
              if (continuousMode) {
                rowVirtualizer.scrollToIndex(Math.max(0, pageStart - 1 - pageSize), {
                  align: "start",
                });
              } else {
                onPageChange(Math.max(0, pageOffset - pageSize));
              }
            }}
            className="rounded border border-slate-300 px-2 py-0.5 text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
          >
            Prev
          </button>
          <button
            type="button"
            disabled={!canNext || isLoading}
            onClick={() => {
              if (continuousMode) {
                rowVirtualizer.scrollToIndex(
                  Math.min(totalRows - 1, Math.max(0, pageStart - 1) + pageSize),
                  { align: "start" },
                );
              } else {
                onPageChange(pageOffset + pageSize);
              }
            }}
            className="rounded border border-slate-300 px-2 py-0.5 text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:text-slate-200 dark:hover:bg-slate-800"
          >
            Next
          </button>
        </div>
      </div>

      {/* PK-less Table Safety Warning */}
      {pkResolution.isPkLessTable && !readOnly ? (
        <div className="border-b border-amber-500/40 bg-amber-50 px-3 py-1 text-[11px] text-amber-900 dark:bg-amber-950/40 dark:text-amber-200">
          Warning: No primary key detected on <span className="font-mono font-semibold">{tableName}</span> — staged UPDATE/DELETE statements use fallback column matching and may affect multiple rows.
        </div>
      ) : null}

      {/* Visual Filter & Sort SQL Builder Bar */}
      {visualBarOpen && onRunVisualSql ? (
        <div className="space-y-2 border-b border-slate-200 bg-slate-50 px-3 py-2 text-xs dark:border-slate-800 dark:bg-slate-900/70">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-semibold text-slate-700 dark:text-slate-300">
              Visual Query Builder:
            </span>
            <button
              type="button"
              onClick={() =>
                setVisualFilters((prev) => [
                  ...prev,
                  {
                    id: `vf-${Date.now()}-${prev.length}`,
                    column: columns[0]?.name ?? "id",
                    operator: "=",
                    value: "",
                  },
                ])
              }
              className="rounded border border-emerald-600/50 px-2 py-0.5 text-[11px] text-emerald-700 hover:bg-emerald-500/15 dark:text-emerald-300"
            >
              + WHERE Filter
            </button>
            <button
              type="button"
              onClick={() =>
                setVisualSorts((prev) => [
                  ...prev,
                  {
                    id: `vs-${Date.now()}-${prev.length}`,
                    column: columns[0]?.name ?? "id",
                    direction: "ASC",
                  },
                ])
              }
              className="rounded border border-sky-600/50 px-2 py-0.5 text-[11px] text-sky-700 hover:bg-sky-500/15 dark:text-sky-300"
            >
              + ORDER BY
            </button>
            <button
              type="button"
              disabled={!visualSqlPreview}
              onClick={() => onRunVisualSql(visualSqlPreview)}
              className="ml-auto rounded bg-emerald-600 px-3 py-0.5 text-[11px] font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
            >
              Run Visual Query
            </button>
          </div>

          {visualFilters.length > 0 ? (
            <div className="flex flex-wrap gap-1.5">
              {visualFilters.map((f) => (
                <div
                  key={f.id}
                  className="flex items-center gap-1 rounded border border-slate-300 bg-white px-1.5 py-0.5 dark:border-slate-700 dark:bg-slate-950"
                >
                  <select
                    aria-label="Filter column"
                    value={f.column}
                    onChange={(e) =>
                      setVisualFilters((prev) =>
                        prev.map((x) => (x.id === f.id ? { ...x, column: e.target.value } : x)),
                      )
                    }
                    className="bg-transparent font-mono text-[11px] text-slate-900 dark:text-slate-100"
                  >
                    {columns.map((c, idx) => (
                      <option key={idx} value={c.name}>
                        {c.name}
                      </option>
                    ))}
                  </select>
                  <select
                    aria-label="Filter operator"
                    value={f.operator}
                    onChange={(e) =>
                      setVisualFilters((prev) =>
                        prev.map((x) =>
                          x.id === f.id
                            ? { ...x, operator: e.target.value as VisualFilterOperator }
                            : x,
                        ),
                      )
                    }
                    className="bg-transparent font-mono text-[11px] text-emerald-700 dark:text-emerald-300"
                  >
                    {FILTER_OPERATORS.map((op) => (
                      <option key={op} value={op}>
                        {op}
                      </option>
                    ))}
                  </select>
                  {f.operator !== "IS NULL" && f.operator !== "IS NOT NULL" ? (
                    <input
                      type="text"
                      aria-label="Filter value"
                      value={f.value}
                      onChange={(e) =>
                        setVisualFilters((prev) =>
                          prev.map((x) => (x.id === f.id ? { ...x, value: e.target.value } : x)),
                        )
                      }
                      placeholder="value"
                      className="w-24 rounded border border-slate-200 bg-slate-50 px-1 py-0.5 font-mono text-[11px] text-slate-900 dark:border-slate-800 dark:bg-slate-900 dark:text-slate-100"
                    />
                  ) : null}
                  <button
                    type="button"
                    aria-label="Remove filter chip"
                    onClick={() =>
                      setVisualFilters((prev) => prev.filter((x) => x.id !== f.id))
                    }
                    className="px-1 text-red-500 hover:bg-red-500/15"
                  >
                    ✕
                  </button>
                </div>
              ))}
            </div>
          ) : null}

          {visualSorts.length > 0 ? (
            <div className="flex flex-wrap gap-1.5">
              {visualSorts.map((s) => (
                <div
                  key={s.id}
                  className="flex items-center gap-1 rounded border border-sky-500/40 bg-white px-1.5 py-0.5 dark:bg-slate-950"
                >
                  <select
                    aria-label="Sort column"
                    value={s.column}
                    onChange={(e) =>
                      setVisualSorts((prev) =>
                        prev.map((x) => (x.id === s.id ? { ...x, column: e.target.value } : x)),
                      )
                    }
                    className="bg-transparent font-mono text-[11px] text-slate-900 dark:text-slate-100"
                  >
                    {columns.map((c, idx) => (
                      <option key={idx} value={c.name}>
                        {c.name}
                      </option>
                    ))}
                  </select>
                  <button
                    type="button"
                    onClick={() =>
                      setVisualSorts((prev) =>
                        prev.map((x) =>
                          x.id === s.id
                            ? { ...x, direction: x.direction === "ASC" ? "DESC" : "ASC" }
                            : x,
                        ),
                      )
                    }
                    className="font-mono text-[11px] font-semibold text-sky-700 dark:text-sky-300"
                  >
                    {s.direction}
                  </button>
                  <button
                    type="button"
                    aria-label="Remove sort chip"
                    onClick={() => setVisualSorts((prev) => prev.filter((x) => x.id !== s.id))}
                    className="px-1 text-red-500 hover:bg-red-500/15"
                  >
                    ✕
                  </button>
                </div>
              ))}
            </div>
          ) : null}

          {visualSqlPreview ? (
            <div className="truncate rounded border border-slate-200 bg-white px-2 py-1 font-mono text-[11px] text-slate-700 dark:border-slate-800 dark:bg-slate-950 dark:text-emerald-300">
              {visualSqlPreview}
            </div>
          ) : null}
        </div>
      ) : null}

      {/* Column Statistics Popover Panel */}
      {statsState ? (
        <div
          role="region"
          aria-label="Column Statistics"
          className="border-b border-emerald-500/40 bg-slate-50 px-3 py-2 text-xs text-slate-800 dark:bg-slate-900/90 dark:text-slate-200"
        >
          <div className="mb-1.5 flex items-center justify-between">
            <span className="font-mono font-semibold text-emerald-700 dark:text-emerald-300">
              Column Statistics: {columns[statsState.colIdx]?.name} (
              {columns[statsState.colIdx]?.typeLabel})
            </span>
            <button
              type="button"
              onClick={() => setStatsState(null)}
              className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] text-slate-600 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              Close
            </button>
          </div>
          {statsState.error ? (
            <div
              role="alert"
              className="mb-2 rounded border border-amber-500/40 bg-amber-50 px-2.5 py-1.5 font-mono text-[11px] text-amber-900 dark:bg-amber-950/40 dark:text-amber-200"
            >
              Backend stats error ({statsState.error}) — showing loaded page statistics below.
            </div>
          ) : null}
          {statsState.loading ? (
            <p className="text-slate-500">Computing column statistics across Arrow session...</p>
          ) : statsState.stats ? (
            <div className="grid gap-3 md:grid-cols-2">
              <div className="grid grid-cols-3 gap-2 font-mono text-[11px]">
                <div className="rounded border border-slate-200 bg-white p-1.5 dark:border-slate-800 dark:bg-slate-950">
                  <div className="text-[10px] text-slate-500">Rows</div>
                  <div className="font-semibold">
                    {statsState.stats.totalRows.toLocaleString()}
                  </div>
                </div>
                <div className="rounded border border-slate-200 bg-white p-1.5 dark:border-slate-800 dark:bg-slate-950">
                  <div className="text-[10px] text-slate-500">Nulls</div>
                  <div className="font-semibold">
                    {statsState.stats.nullCount.toLocaleString()} (
                    {statsState.stats.totalRows > 0
                      ? `${((statsState.stats.nullCount / statsState.stats.totalRows) * 100).toFixed(1)}%`
                      : "0%"}
                    )
                  </div>
                </div>
                <div className="rounded border border-slate-200 bg-white p-1.5 dark:border-slate-800 dark:bg-slate-950">
                  <div className="text-[10px] text-slate-500">Distinct</div>
                  <div className="font-semibold">
                    {statsState.stats.distinctIsExact ? "" : "~"}
                    {statsState.stats.distinctCount.toLocaleString()}
                  </div>
                </div>
                {statsState.stats.minValue !== null &&
                statsState.stats.minValue !== undefined ? (
                  <div className="rounded border border-slate-200 bg-white p-1.5 dark:border-slate-800 dark:bg-slate-950">
                    <div className="text-[10px] text-slate-500">Min</div>
                    <div className="truncate font-semibold" title={statsState.stats.minValue}>
                      {statsState.stats.minValue}
                    </div>
                  </div>
                ) : null}
                {statsState.stats.maxValue !== null &&
                statsState.stats.maxValue !== undefined ? (
                  <div className="rounded border border-slate-200 bg-white p-1.5 dark:border-slate-800 dark:bg-slate-950">
                    <div className="text-[10px] text-slate-500">Max</div>
                    <div className="truncate font-semibold" title={statsState.stats.maxValue}>
                      {statsState.stats.maxValue}
                    </div>
                  </div>
                ) : null}
                {statsState.stats.numericMean !== null &&
                statsState.stats.numericMean !== undefined ? (
                  <div className="rounded border border-slate-200 bg-white p-1.5 dark:border-slate-800 dark:bg-slate-950">
                    <div className="text-[10px] text-slate-500">Mean / σ</div>
                    <div className="truncate font-semibold">
                      {statsState.stats.numericMean.toFixed(2)}
                      {statsState.stats.numericStddev !== null &&
                      statsState.stats.numericStddev !== undefined
                        ? ` / ${statsState.stats.numericStddev.toFixed(2)}`
                        : ""}
                    </div>
                  </div>
                ) : null}
              </div>

              <div className="space-y-1">
                <div className="text-[10px] font-semibold uppercase text-slate-500">
                  Top Value Distribution
                </div>
                {statsState.stats.topValues.length === 0 ? (
                  <div className="text-[11px] text-slate-500">No non-null values.</div>
                ) : (
                  statsState.stats.topValues.map((bucket, idx) => {
                    const maxCount = statsState.stats?.topValues[0]?.count ?? 1;
                    const pct = Math.max(4, Math.round((bucket.count / Math.max(1, maxCount)) * 100));
                    return (
                      <div key={idx} className="flex items-center gap-2 font-mono text-[11px]">
                        <span className="w-28 truncate text-slate-700 dark:text-slate-300" title={bucket.value}>
                          {bucket.value}
                        </span>
                        <div className="h-2.5 flex-1 overflow-hidden rounded bg-slate-200 dark:bg-slate-800">
                          <div
                            style={{ width: `${pct}%` }}
                            className="h-full bg-emerald-500"
                          />
                        </div>
                        <span className="w-12 text-right text-slate-500">
                          {bucket.count.toLocaleString()}
                        </span>
                      </div>
                    );
                  })
                )}
              </div>
            </div>
          ) : null}
        </div>
      ) : null}

      {isLoading ? (
        <div className="border-b border-emerald-500/30 bg-emerald-50 px-3 py-1 text-[11px] text-emerald-800 dark:bg-emerald-950/40 dark:text-emerald-200">
          Loading Apache Arrow result page...
        </div>
      ) : null}

      <div className="flex min-h-0 flex-1">
        <div
          ref={scrollRef}
          role="grid"
          tabIndex={0}
          aria-label="Query results grid"
          onKeyDown={handleGridKeyDown}
          className="min-h-0 flex-1 overflow-auto font-mono text-xs focus:outline-none"
        >
          {/* Sticky Header with Sticky # Gutter, Pinned Columns & Horizontal Virtualization */}
          <div
            role="row"
            style={{ width: `${totalWidth}px` }}
            className="sticky top-0 z-20 flex min-w-max border-b border-slate-300 bg-slate-100 font-semibold text-slate-700 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
          >
            <div
              style={{ width: `${ROW_NUM_COL_WIDTH}px`, left: 0 }}
              className="sticky z-30 shrink-0 border-r border-slate-200 bg-slate-100 px-2 py-1.5 text-right text-slate-500 dark:border-slate-800 dark:bg-slate-900"
            >
              #
            </div>
            {pinnedColIndices.map((colIdx) => renderHeaderCell(colIdx, true))}
            {unpinnedLeftSpacerPx > 0 ? (
              <div style={{ width: `${unpinnedLeftSpacerPx}px` }} className="shrink-0" />
            ) : null}
            {visibleUnpinnedColIndices.map((colIdx) => renderHeaderCell(colIdx, false))}
            {unpinnedRightSpacerPx > 0 ? (
              <div style={{ width: `${unpinnedRightSpacerPx}px` }} className="shrink-0" />
            ) : null}
          </div>

          {/* Staged Inserted Rows Preview (Editable Inline with Explicit NULL Toggle) */}
          {inserts.length > 0 ? (
            <div
              style={{ width: `${totalWidth}px` }}
              className="min-w-max border-b border-emerald-500/40"
            >
              {inserts.map((ins, insIdx) => (
                <div
                  key={ins.tempId}
                  className="flex items-center border-b border-emerald-500/20 bg-emerald-50/70 dark:bg-emerald-950/30"
                >
                  <div
                    style={{ width: `${ROW_NUM_COL_WIDTH}px`, left: 0 }}
                    className="sticky z-10 flex shrink-0 items-center justify-between border-r border-emerald-500/20 bg-emerald-50 px-1.5 py-1 text-[10px] font-semibold text-emerald-700 dark:bg-emerald-950/70 dark:text-emerald-300"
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
                  {pinnedColIndices.map((colIdx) => {
                    const col = columns[colIdx];
                    if (!col) return null;
                    const width = effectiveColWidths[colIdx] ?? DEFAULT_COL_WIDTH;
                    const stickyLeft = pinnedLeftOffsets[colIdx];
                    const val = ins.values[col.name] ?? null;
                    const isNull = val === null;
                    return (
                      <div
                        key={colIdx}
                        style={{
                          width: `${width}px`,
                          ...(stickyLeft !== undefined ? { left: `${stickyLeft}px` } : {}),
                        }}
                        className="sticky z-10 flex shrink-0 items-center gap-1 border-r border-emerald-500/20 bg-emerald-50 px-1 py-0.5 dark:bg-emerald-950/80"
                      >
                        <input
                          type="text"
                          aria-label={`New row ${insIdx + 1} ${col.name}`}
                          disabled={isNull}
                          value={isNull ? "" : val}
                          placeholder={isNull ? "NULL" : '""'}
                          onChange={(e) =>
                            updateRowInsertCell(ins.tempId, col.name, e.target.value)
                          }
                          className="min-w-0 flex-1 rounded border border-emerald-500/30 bg-white px-1.5 py-0.5 text-[11px] text-slate-900 placeholder:italic placeholder:text-slate-400 disabled:opacity-50 dark:bg-slate-950 dark:text-emerald-100"
                        />
                        <button
                          type="button"
                          aria-label={`Toggle NULL for new row ${insIdx + 1} ${col.name}`}
                          title={isNull ? "Switch to empty string" : "Set to NULL"}
                          onClick={() =>
                            updateRowInsertCell(ins.tempId, col.name, isNull ? "" : null)
                          }
                          className={`shrink-0 rounded px-1 py-0.5 text-[9px] font-semibold ${
                            isNull
                              ? "bg-slate-300 text-slate-700 dark:bg-slate-700 dark:text-slate-200"
                              : "border border-slate-300 text-slate-400 hover:text-slate-700 dark:border-slate-700"
                          }`}
                        >
                          ∅
                        </button>
                      </div>
                    );
                  })}
                  {unpinnedLeftSpacerPx > 0 ? (
                    <div style={{ width: `${unpinnedLeftSpacerPx}px` }} className="shrink-0" />
                  ) : null}
                  {visibleUnpinnedColIndices.map((colIdx) => {
                    const col = columns[colIdx];
                    if (!col) return null;
                    const width = effectiveColWidths[colIdx] ?? DEFAULT_COL_WIDTH;
                    const val = ins.values[col.name] ?? null;
                    const isNull = val === null;
                    return (
                      <div
                        key={colIdx}
                        style={{ width: `${width}px` }}
                        className="flex shrink-0 items-center gap-1 border-r border-emerald-500/20 px-1 py-0.5"
                      >
                        <input
                          type="text"
                          aria-label={`New row ${insIdx + 1} ${col.name}`}
                          disabled={isNull}
                          value={isNull ? "" : val}
                          placeholder={isNull ? "NULL" : '""'}
                          onChange={(e) =>
                            updateRowInsertCell(ins.tempId, col.name, e.target.value)
                          }
                          className="min-w-0 flex-1 rounded border border-emerald-500/30 bg-white px-1.5 py-0.5 text-[11px] text-slate-900 placeholder:italic placeholder:text-slate-400 disabled:opacity-50 dark:bg-slate-950 dark:text-emerald-100"
                        />
                        <button
                          type="button"
                          aria-label={`Toggle NULL for new row ${insIdx + 1} ${col.name}`}
                          title={isNull ? "Switch to empty string" : "Set to NULL"}
                          onClick={() =>
                            updateRowInsertCell(ins.tempId, col.name, isNull ? "" : null)
                          }
                          className={`shrink-0 rounded px-1 py-0.5 text-[9px] font-semibold ${
                            isNull
                              ? "bg-slate-300 text-slate-700 dark:bg-slate-700 dark:text-slate-200"
                              : "border border-slate-300 text-slate-400 hover:text-slate-700 dark:border-slate-700"
                          }`}
                        >
                          ∅
                        </button>
                      </div>
                    );
                  })}
                  {unpinnedRightSpacerPx > 0 ? (
                    <div style={{ width: `${unpinnedRightSpacerPx}px` }} className="shrink-0" />
                  ) : null}
                </div>
              ))}
            </div>
          ) : null}

          {/* Virtualized Rows (Continuous or Paged, with jsdom fallback when virtualRowItems is empty) */}
          {virtualRowItems.length > 0 ? (
            <div
              style={{
                height: `${rowVirtualizer.getTotalSize()}px`,
                width: `${totalWidth}px`,
                position: "relative",
              }}
              className="min-w-max"
            >
              {virtualRowItems.map((vRow) => {
                if (continuousMode) {
                  const absIdx = vRow.index;
                  const pIdx = Math.floor(absIdx / Math.max(1, pageSize));
                  const rowInPage = absIdx % Math.max(1, pageSize);
                  const page = getPageByIndex(pIdx);
                  const rowCells = page?.rows[rowInPage] ?? null;
                  const ident = rowCells
                    ? computeRowIdentity(rowCells, absIdx)
                    : { rowKey: `__loading_${absIdx}` };
                  const isDeleted = rowCells ? Boolean(deletes[ident.rowKey]) : false;
                  const selectedCol =
                    selectedCell && selectedCell.absRowIndex === absIdx
                      ? selectedCell.colIdx
                      : null;

                  return (
                    <GridRow
                      key={vRow.key}
                      displayRowNum={absIdx + 1}
                      absRowIndex={absIdx}
                      rowInPage={rowInPage}
                      pageIndex={pIdx}
                      rowCells={rowCells}
                      rowKey={ident.rowKey}
                      columns={columns}
                      pinnedColIndices={pinnedColIndices}
                      pinnedLeftOffsets={pinnedLeftOffsets}
                      visibleUnpinnedColIndices={visibleUnpinnedColIndices}
                      unpinnedLeftSpacerPx={unpinnedLeftSpacerPx}
                      unpinnedRightSpacerPx={unpinnedRightSpacerPx}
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
                }

                const origIdx = visibleRowIndices[vRow.index] ?? vRow.index;
                const absIdx = pageOffset + origIdx;
                const rowCells = rows[origIdx] ?? [];
                const ident = computeRowIdentity(rowCells, absIdx);
                const isDeleted = Boolean(deletes[ident.rowKey]);
                const selectedCol =
                  selectedCell && selectedCell.absRowIndex === absIdx
                    ? selectedCell.colIdx
                    : null;

                return (
                  <GridRow
                    key={vRow.key}
                    displayRowNum={absIdx + 1}
                    absRowIndex={absIdx}
                    rowInPage={origIdx}
                    pageIndex={currentPageIdx}
                    rowCells={rowCells}
                    rowKey={ident.rowKey}
                    columns={columns}
                    pinnedColIndices={pinnedColIndices}
                    pinnedLeftOffsets={pinnedLeftOffsets}
                    visibleUnpinnedColIndices={visibleUnpinnedColIndices}
                    unpinnedLeftSpacerPx={unpinnedLeftSpacerPx}
                    unpinnedRightSpacerPx={unpinnedRightSpacerPx}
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
            <div
              style={{
                width: `${totalWidth}px`,
                position: "relative",
                height: `${Math.min(visibleRowIndices.length, 50) * ROW_HEIGHT_PX}px`,
              }}
              className="min-w-max"
            >
              {visibleRowIndices.slice(0, 50).map((origIdx, visIdx) => {
                const absIdx = pageOffset + origIdx;
                const rowCells = rows[origIdx] ?? [];
                const ident = computeRowIdentity(rowCells, absIdx);
                const isDeleted = Boolean(deletes[ident.rowKey]);
                const selectedCol =
                  selectedCell && selectedCell.absRowIndex === absIdx
                    ? selectedCell.colIdx
                    : null;
                return (
                  <GridRow
                    key={origIdx}
                    displayRowNum={absIdx + 1}
                    absRowIndex={absIdx}
                    rowInPage={origIdx}
                    pageIndex={currentPageIdx}
                    rowCells={rowCells}
                    rowKey={ident.rowKey}
                    columns={columns}
                    pinnedColIndices={pinnedColIndices}
                    pinnedLeftOffsets={pinnedLeftOffsets}
                    visibleUnpinnedColIndices={visibleUnpinnedColIndices}
                    unpinnedLeftSpacerPx={unpinnedLeftSpacerPx}
                    unpinnedRightSpacerPx={unpinnedRightSpacerPx}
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
              {quickFilter.trim()
                ? "No rows match filter on this page."
                : "Result set has 0 rows."}
            </div>
          )}
        </div>

        {/* Resizable & Collapsible Cell Inspector */}
        {selectedCell && inspectorOpen ? (
          <div className="relative flex shrink-0">
            <div
              role="separator"
              aria-orientation="vertical"
              aria-label="Resize Cell Inspector"
              onMouseDown={(e) => {
                e.preventDefault();
                startResizeInspector(e.clientX);
              }}
              className="w-1.5 cursor-col-resize bg-slate-200/70 transition-colors hover:bg-emerald-500/60 dark:bg-slate-800/80"
            />
            <aside
              aria-label="Cell Inspector"
              style={{ width: `${inspectorWidthPx}px` }}
              className="flex shrink-0 flex-col border-l border-slate-200 bg-slate-50 p-3 font-mono text-xs dark:border-slate-800 dark:bg-slate-900/80"
            >
              <div className="mb-2 flex items-center justify-between gap-2">
                <div className="min-w-0">
                  <div className="truncate font-semibold text-emerald-700 dark:text-emerald-300">
                    {selectedCell.colName}
                  </div>
                  <div className="text-[10px] text-slate-500">
                    {selectedCell.colType} · Row #{selectedCell.absRowIndex + 1}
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
                        : "text-slate-500 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-100"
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
                        : "text-slate-500 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-100"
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
                        : "text-slate-500 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-100"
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
                          : (selectedCellLiveValue ?? "NULL");
                      copyToClipboard(text, "cell value");
                    }}
                    className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                  >
                    Copy Cell
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      const page = getPageByIndex(selectedCell.pageIndex);
                      const row = page?.rows[selectedCell.rowInPage] ?? [];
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
                    : selectedCellLiveValue !== null
                      ? formatFullHexDump(new TextEncoder().encode(selectedCellLiveValue))
                      : "NULL"
                  : inspectorTab === "formatted"
                    ? (prettyJson ?? selectedCellLiveValue ?? "NULL")
                    : (selectedCellLiveValue ?? "NULL")}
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
                        const page = getPageByIndex(selectedCell.pageIndex);
                        const row = page?.rows[selectedCell.rowInPage] ?? [];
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
          </div>
        ) : null}
      </div>
    </div>
  );
}
