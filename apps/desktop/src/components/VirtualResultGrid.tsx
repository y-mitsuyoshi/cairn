import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../i18n";
import type {
  ColumnStats,
  DecodedArrowColumn,
  DecodedArrowPage,
  EngineId,
  ForeignKeyMeta,
  QueryResultMeta,
  RelationalSchema,
} from "../ipc/tauriClient";
import type { FkBreadcrumbEntry } from "../store/sessionStore";
import {
  type StagedCellUpdate,
  type StagedRowDelete,
  useStagingStore,
} from "../store/stagingStore";
import { useToastStore } from "../store/toastStore";
import { copyTextWithToast } from "../utils/clipboard";
import {
  type BackendExportFormat,
  COPY_ROW_WARN_LIMIT,
  type ExportFormat,
  buildRowJsonObject,
  downloadBinaryFile,
  downloadTextFile,
  exportArrowPage,
  exportArrowPageXlsx,
  formatAsMarkdownTable,
  formatAsSqlInClause,
  formatAsTsv,
  formatSqlLiteral,
  quoteSqlIdentifier,
} from "../utils/exportData";
import {
  type SpannerDialectKind,
  type VisualFilterChip,
  type VisualFilterCombinator,
  type VisualFilterOperator,
  type VisualSortChip,
  buildSelectLimitSql,
  buildVisualBrowseSql,
  bytesToHexString,
  classifyCellType,
  compareGridCellValues,
  findTableMeta,
  formatFullHexDump,
  isNumericSqlType,
  listSchemaTableNames,
} from "../utils/sqlUtils";
import {
  buildFkJumpQuery,
  buildReverseFkJumpQuery,
  computeCellSelectionStats,
  computePinnedColumnOffsets,
  formatAggregateNumber,
} from "../utils/gridAnalytics";
import { RecordInspectorDrawer } from "./results/RecordInspectorDrawer";
import { ResultChartView } from "./results/ResultChartView";
import {
  IconArrowLeft,
  IconBarChart,
  IconChevronDown,
  IconClose,
  IconColumns,
  IconCopy,
  IconDownload,
  IconKey,
  IconLink,
  IconList,
  IconPin,
  IconPlus,
  IconSparkles,
  IconTable,
  IconView,
} from "./ui/Icons";
import { ModalShell } from "./ui/ModalShell";
import { PopoverMenu } from "./ui/PopoverMenu";

export interface GridForeignKeyRef {
  columnName: string;
  referencedTable: string;
  referencedColumn: string;
  referencedSchema?: string | undefined;
}

export interface GridReverseForeignKeyRef {
  fromTable: string;
  fromColumn: string;
  fromSchema?: string | undefined;
  localColumn: string;
}

export interface GridFkJumpPayload {
  targetSchema?: string | undefined;
  targetTable: string;
  targetColumn: string;
  value: unknown;
  sql: string;
  label: string;
  direction?: "outgoing" | "incoming" | undefined;
  inNewTab?: boolean | undefined;
}

export interface VirtualResultGridProps {
  meta: QueryResultMeta | null;
  /** Stable identifier for the active result set or snapshot (distinct from streaming meta updates). */
  resultId?: string | number | null | undefined;
  pageData: DecodedArrowPage | null;
  pageCache?: Record<number, DecodedArrowPage> | undefined;
  pageOffset: number;
  pageSize: number;
  engine?: EngineId | undefined;
  dialect?: string | undefined;
  spannerDialect?: SpannerDialectKind | undefined;
  schema?: RelationalSchema | null | undefined;
  foreignKeys?: ReadonlyArray<GridForeignKeyRef> | undefined;
  reverseForeignKeys?: ReadonlyArray<GridReverseForeignKeyRef> | undefined;
  readOnly?: boolean | undefined;
  isLoading?: boolean | undefined;
  fkNavHistory?: FkBreadcrumbEntry[] | undefined;
  onPageChange: (nextOffset: number) => void;
  onFetchCachePage?: ((pageIndex: number) => Promise<DecodedArrowPage | null> | void) | undefined;
  onComputeColumnStats?: ((colIdx: number) => Promise<ColumnStats | null>) | undefined;
  onRunVisualSql?: ((sql: string) => void) | undefined;
  onFkJump?: ((payload: GridFkJumpPayload) => void) | undefined;
  onNavigateFk?: ((targetTable: string, sql: string, inNewTab: boolean) => void) | undefined;
  onFkBack?: (() => void) | undefined;
  onExport?: ((format: ExportFormat, content: string) => void) | undefined;
  onExportRequest?:
    | ((format: ExportFormat, scope: "page" | "all", csvFormulaGuard: boolean) => void)
    | undefined;
  onExportToFile?:
    | ((format: BackendExportFormat, fileName: string, csvFormulaGuard: boolean) => void)
    | undefined;
  onExportSqlDump?: (() => void) | undefined;
  /** Optional BYOK AI natural-language filter callback (drafts safe WHERE/ORDER BY SQL). */
  onAiFilterPrompt?: ((prompt: string) => void) | undefined;
  /** True only when BYOK AI is configured and not Air-Gapped; hides AI Filter pill when false. */
  aiEnabled?: boolean | undefined;
  /** Optional callback to stop an active background progressive result stream. */
  onCancelStreaming?: (() => void) | undefined;
}

const ROW_HEIGHT_PX = 34;
const DEFAULT_COL_WIDTH = 184;
const ROW_NUM_COL_WIDTH = 74;
const H_VIRT_COL_THRESHOLD = 25;

const FILTER_OPERATORS: VisualFilterOperator[] = [
  "=",
  "!=",
  ">",
  ">=",
  "<",
  "<=",
  "LIKE",
  "NOT LIKE",
  "ILIKE",
  "IS NULL",
  "IS NOT NULL",
  "IN",
];

const PURE_INT_RE = /^-?\d+$/;

interface SelectedCellCoord {
  absRowIndex: number;
  rowInPage: number;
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
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!(trimmed.startsWith("{") || trimmed.startsWith("["))) return null;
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
    if (minVal === null || compareGridCellValues(val, minVal) < 0) minVal = val;
    if (maxVal === null || compareGridCellValues(val, maxVal) > 0) maxVal = val;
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

interface ResolvedOutgoingFk {
  columnName: string;
  referencedTable: string;
  referencedColumn: string;
  referencedSchema?: string | undefined;
  legacyMeta?: ForeignKeyMeta | undefined;
}

interface MultiCellCoord {
  absRowIndex: number;
  pageIndex: number;
  rowInPage: number;
  colIdx: number;
}

interface CellClickModifiers {
  shiftKey: boolean;
  ctrlOrMeta: boolean;
}

interface GridRowProps {
  displayRowNum: number;
  visRowIndex: number;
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
  multiSelectedCols: ReadonlySet<number> | undefined;
  canJumpFk: boolean;
  fkByColName: Map<string, ResolvedOutgoingFk>;
  reverseFksByColName: Map<string, GridReverseForeignKeyRef[]>;
  onCellClick: (
    visRowIndex: number,
    absRowIndex: number,
    pageIndex: number,
    rowInPage: number,
    colIdx: number,
    mods: CellClickModifiers,
  ) => void;
  onSelectCell: (
    absRowIndex: number,
    pageIndex: number,
    rowInPage: number,
    colIdx: number,
    focusEditor: boolean,
  ) => void;
  onJumpFk: (
    fk: ResolvedOutgoingFk,
    rowCells: (string | null)[],
    displayedValue: string | null,
    colType: string,
    inNewTab: boolean,
  ) => void;
  onJumpReverseFk: (
    ref: GridReverseForeignKeyRef,
    displayedValue: string | null,
    colType: string,
    inNewTab: boolean,
  ) => void;
  onToggleDeleteRow: (absRowIndex: number, pageIndex: number, rowInPage: number) => void;
  onInspectRow: (absRowIndex: number, pageIndex: number, rowInPage: number) => void;
}

const GridRow = memo(function GridRow({
  displayRowNum,
  visRowIndex,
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
  multiSelectedCols,
  canJumpFk,
  fkByColName,
  reverseFksByColName,
  onCellClick,
  onSelectCell,
  onJumpFk,
  onJumpReverseFk,
  onToggleDeleteRow,
  onInspectRow,
}: GridRowProps) {
  const isOdd = displayRowNum % 2 === 1;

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
          className={`flex shrink-0 items-center border-r border-[var(--border-subtle)]/70 px-3 py-1 ${
            isPinned ? "sticky z-10 bg-[var(--bg-surface)]" : ""
          }`}
        >
          <span className="h-3 w-3/4 animate-pulse rounded bg-[var(--bg-elevated)]" />
        </div>
      );
    }

    const original = rowCells[colIdx] ?? null;
    const staged = updates[`${rowKey}::${col.name}`];
    const displayed = staged ? staged.nextValue : original;
    const cellMeta = classifyCellType(col.typeLabel, displayed);
    const isSelected = selectedColIdx === colIdx;
    const isMultiSelected = multiSelectedCols?.has(colIdx) ?? false;
    const isLastPinned = isPinned && pinnedColIndices[pinnedColIndices.length - 1] === colIdx;
    const lowerColName = col.name.toLowerCase();
    const fkMeta = displayed !== null ? fkByColName.get(lowerColName) : undefined;
    const reverseFks =
      displayed !== null && canJumpFk ? reverseFksByColName.get(lowerColName) : undefined;
    const primaryReverseFk = reverseFks?.[0];

    // Warm Cairn calm cells: keep subtle badges ONLY for NULL, JSON, HEX/Binary (zero I64/DEC confetti)
    const showCalmBadge =
      cellMeta.category === "binary" || cellMeta.category === "json";

    return (
      <div
        key={colIdx}
        role="gridcell"
        aria-selected={isSelected || isMultiSelected}
        data-row-idx={absRowIndex}
        data-col-idx={colIdx}
        style={{
          width: `${width}px`,
          ...(stickyLeft !== undefined ? { left: `${stickyLeft}px` } : {}),
        }}
        onClick={(e) => {
          if (fkMeta && canJumpFk && (e.ctrlKey || e.metaKey) && !e.shiftKey) {
            e.preventDefault();
            onJumpFk(fkMeta, rowCells, displayed, col.typeLabel, true);
            return;
          }
          if (e.shiftKey) {
            e.preventDefault();
          }
          onCellClick(visRowIndex, absRowIndex, pageIndex, rowInPage, colIdx, {
            shiftKey: e.shiftKey,
            ctrlOrMeta: e.ctrlKey || e.metaKey,
          });
        }}
        onDoubleClick={() => onSelectCell(absRowIndex, pageIndex, rowInPage, colIdx, true)}
        className={`group/cell flex shrink-0 cursor-pointer items-center gap-1.5 truncate border-r border-[var(--border-subtle)]/70 px-3 py-1 tabular-nums ${
          cellMeta.rightAlign ? "justify-end text-right" : ""
        } ${
          isSelected
            ? "ring-1 ring-inset ring-[var(--accent)]"
            : isMultiSelected
              ? "ring-1 ring-inset ring-[var(--accent)]/60"
              : ""
        } ${
          isPinned
            ? `sticky z-10 ${isLastPinned ? "shadow-[2px_0_6px_-2px_rgba(0,0,0,0.18)]" : ""}`
            : ""
        } ${
          isMultiSelected
            ? "bg-[var(--accent-soft)] text-[var(--text-primary)]"
            : staged
              ? "bg-[var(--env-staging-soft)] text-[var(--text-primary)]"
              : isPinned
                ? isOdd
                  ? "bg-[var(--bg-zebra)] text-[var(--text-primary)]"
                  : "bg-[var(--bg-surface)] text-[var(--text-primary)]"
                : "text-[var(--text-primary)]"
        }`}
        title={displayed ?? "NULL"}
      >
        {displayed === null ? (
          <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[10px] italic text-[var(--text-muted)]">
            NULL
          </span>
        ) : (
          <>
            {showCalmBadge && cellMeta.badge ? (
              <span
                className={`shrink-0 rounded px-1 text-[9px] font-semibold ${
                  cellMeta.category === "binary"
                    ? "bg-[var(--env-staging-soft)] text-[var(--env-staging)]"
                    : "bg-[var(--status-info-soft)] text-[var(--status-info)]"
                }`}
              >
                {cellMeta.badge}
              </span>
            ) : null}
            <span className="truncate">{displayed}</span>
            {fkMeta && (
              <button
                type="button"
                data-testid="fk-jump-btn"
                aria-label={`Jump to ${fkMeta.referencedTable}`}
                title={`Go to ${fkMeta.referencedTable}.${fkMeta.referencedColumn} (Ctrl/⌘+Click for new tab)`}
                onClick={(e) => {
                  e.stopPropagation();
                  onJumpFk(fkMeta, rowCells, displayed, col.typeLabel, e.ctrlKey || e.metaKey);
                }}
                className="ml-auto shrink-0 rounded p-0.5 text-[var(--status-info)] opacity-0 transition hover:bg-[var(--status-info-soft)] focus:opacity-100 group-hover/cell:opacity-100"
              >
                <IconLink size={11} />
              </button>
            )}
            {primaryReverseFk && (
              <button
                type="button"
                data-testid="reverse-fk-jump-btn"
                aria-label={`Inspect referencing rows in ${primaryReverseFk.fromTable}`}
                title={`Referencing rows: ${reverseFks!
                  .map((r) => `${r.fromTable}.${r.fromColumn}`)
                  .join(", ")}`}
                onClick={(e) => {
                  e.stopPropagation();
                  onJumpReverseFk(
                    primaryReverseFk,
                    displayed,
                    col.typeLabel,
                    e.ctrlKey || e.metaKey,
                  );
                }}
                className={`${fkMeta ? "" : "ml-auto "}shrink-0 rounded px-1 py-0.5 font-sans text-[10px] font-medium text-[var(--accent)] opacity-0 transition hover:bg-[var(--accent-soft)] focus:opacity-100 group-hover/cell:opacity-100`}
              >
                ←{reverseFks && reverseFks.length > 1 ? reverseFks.length : ""}
              </button>
            )}
          </>
        )}
      </div>
    );
  };

  return (
    <div
      role="row"
      onContextMenu={(e) => {
        if (!rowCells) return;
        e.preventDefault();
        onInspectRow(absRowIndex, pageIndex, rowInPage);
      }}
      style={{
        position: "absolute",
        top: 0,
        left: 0,
        width: `${totalWidth}px`,
        height: `${heightPx}px`,
        transform: `translateY(${topPx}px)`,
      }}
      className={`flex border-b border-[var(--border-subtle)]/70 ${
        isDeleted
          ? "bg-[var(--env-prod-soft)] line-through opacity-75"
          : isOdd
            ? "bg-[var(--bg-zebra)] hover:bg-[var(--bg-hover)]/70"
            : "bg-[var(--bg-surface)] hover:bg-[var(--bg-hover)]/70"
      }`}
    >
      <div
        style={{ width: `${ROW_NUM_COL_WIDTH}px`, left: 0 }}
        title="Double-click or right-click to inspect record"
        onDoubleClick={() => {
          if (!rowCells) return;
          onInspectRow(absRowIndex, pageIndex, rowInPage);
        }}
        className="sticky z-10 flex shrink-0 cursor-pointer items-center justify-between border-r border-[var(--border-subtle)] bg-[var(--bg-elevated)]/80 px-2 py-1 text-right text-[11px] tabular-nums text-[var(--text-muted)]"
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
            className={`rounded p-0.5 text-[10px] ${
              isDeleted
                ? "bg-[var(--env-prod)] text-white"
                : "text-[var(--text-muted)] hover:bg-[var(--env-prod-soft)] hover:text-[var(--env-prod)]"
            }`}
          >
            {isDeleted ? "↺" : <IconClose size={11} />}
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
  resultId,
  pageData,
  pageCache,
  pageOffset,
  pageSize,
  engine = "sqlite",
  dialect,
  spannerDialect,
  schema,
  foreignKeys,
  reverseForeignKeys,
  readOnly = false,
  isLoading = false,
  fkNavHistory = [],
  onPageChange,
  onFetchCachePage,
  onComputeColumnStats,
  onRunVisualSql,
  onFkJump,
  onNavigateFk,
  onFkBack,
  onExport,
  onExportRequest,
  onExportToFile,
  onExportSqlDump,
  onAiFilterPrompt,
  aiEnabled = false,
  onCancelStreaming,
}: VirtualResultGridProps) {
  const { t } = useI18n();
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const editTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const requestedPagesRef = useRef<Set<number>>(new Set());
  const statsReqSeqRef = useRef(0);
  const pendingJumpAbsRef = useRef<number | null>(null);

  const [selectedCell, setSelectedCell] = useState<SelectedCellCoord | null>(null);
  const [selectionAnchor, setSelectionAnchor] = useState<{
    visRow: number;
    colIdx: number;
  } | null>(null);
  const [multiSelectedCells, setMultiSelectedCells] = useState<Map<string, MultiCellCoord>>(
    () => new Map(),
  );
  const [inspectorOpen, setInspectorOpen] = useState(true);
  const [inspectorMode, setInspectorMode] = useState<"cell" | "row_form">("cell");
  const [inspectorWidthPx, setInspectorWidthPx] = useState(356);
  const [quickLookOpen, setQuickLookOpen] = useState(false);
  const [recordDrawerOpen, setRecordDrawerOpen] = useState(false);
  const [aiFilterOpen, setAiFilterOpen] = useState(false);
  const [aiFilterDraft, setAiFilterDraft] = useState("");
  const [transposed, setTransposed] = useState(false);
  const [viewMode, setViewMode] = useState<"table" | "chart">("table");

  const [draftEdit, setDraftEdit] = useState<string>("");
  const [draftIsNull, setDraftIsNull] = useState(false);
  const [inspectorTab, setInspectorTab] = useState<"formatted" | "raw" | "hex">("formatted");
  const [quickFilter, setQuickFilter] = useState("");
  const [sortState, setSortState] = useState<SortState | null>(null);
  const [colWidths, setColWidths] = useState<number[]>([]);
  const [pinnedCols, setPinnedCols] = useState<number[]>([]);
  const [exportScope, setExportScope] = useState<"page" | "all">("page");
  // Security (M7): Formula guard defaults to ON
  const [csvFormulaGuard, setCsvFormulaGuard] = useState(true);
  const [jumpRowDraft, setJumpRowDraft] = useState("");

  // Column Stats popover state
  const [statsState, setStatsState] = useState<{
    colIdx: number;
    loading: boolean;
    stats: ColumnStats | null;
    error: string | null;
  } | null>(null);

  // Visual Filter & Sort SQL Builder state (AND/OR multi-condition)
  const [visualBarOpen, setVisualBarOpen] = useState(false);
  const [visualCombinator, setVisualCombinator] = useState<VisualFilterCombinator>("AND");
  const [visualFilters, setVisualFilters] = useState<VisualFilterChip[]>([]);
  const [visualSorts, setVisualSorts] = useState<VisualSortChip[]>([]);

  const tableName = useStagingStore((s) => s.tableName);
  const renameTargetTable = useStagingStore((s) => s.renameTargetTable);
  const updates = useStagingStore((s) => s.updates);
  const [tableNameDraft, setTableNameDraft] = useState(tableName);
  useEffect(() => {
    setTableNameDraft(tableName);
  }, [tableName]);

  const commitTableNameDraft = useCallback(() => {
    const trimmed = tableNameDraft.trim();
    if (!trimmed) {
      setTableNameDraft(tableName);
      return;
    }
    if (trimmed !== tableName) {
      renameTargetTable(trimmed);
    }
  }, [tableNameDraft, tableName, renameTargetTable]);
  const inserts = useStagingStore((s) => s.inserts);
  const deletes = useStagingStore((s) => s.deletes);
  const stageCellEdit = useStagingStore((s) => s.stageCellEdit);
  const revertCellEdit = useStagingStore((s) => s.revertCellEdit);
  const stageRowInsert = useStagingStore((s) => s.stageRowInsert);
  const duplicateRowAsInsert = useStagingStore((s) => s.duplicateRowAsInsert);
  const updateRowInsertCell = useStagingStore((s) => s.updateRowInsertCell);
  const removeRowInsert = useStagingStore((s) => s.removeRowInsert);
  const toggleRowDelete = useStagingStore((s) => s.toggleRowDelete);

  const currentPageIdx = Math.floor(pageOffset / Math.max(1, pageSize));
  const rows = pageData?.rows ?? [];
  const columns = pageData?.columns ?? [];
  const schemaTables = useMemo(() => listSchemaTableNames(schema), [schema]);

  const effectiveDialect = useMemo(
    () =>
      dialect ??
      (engine === "cloud_spanner" && spannerDialect === "postgres" ? "postgres" : engine),
    [dialect, engine, spannerDialect],
  );
  const canJumpFk = Boolean(onFkJump || onNavigateFk);

  // Active table FK lookup for FK Cell Jump (merges schema FKs + explicit foreignKeys prop)
  const activeTableMeta = useMemo(() => findTableMeta(schema, tableName), [schema, tableName]);
  const fkByColName = useMemo(() => {
    const map = new Map<string, ResolvedOutgoingFk>();
    const schemaFks = activeTableMeta?.table.foreign_keys ?? [];
    for (const fk of schemaFks) {
      for (let i = 0; i < fk.columns.length; i += 1) {
        const col = fk.columns[i];
        const refCol = fk.referenced_columns[i] ?? col;
        if (!col || !refCol) continue;
        map.set(col.toLowerCase(), {
          columnName: col,
          referencedTable: fk.referenced_table,
          referencedColumn: refCol,
          legacyMeta: fk,
        });
      }
    }
    if (foreignKeys) {
      for (const fk of foreignKeys) {
        map.set(fk.columnName.toLowerCase(), {
          columnName: fk.columnName,
          referencedTable: fk.referencedTable,
          referencedColumn: fk.referencedColumn,
          ...(fk.referencedSchema ? { referencedSchema: fk.referencedSchema } : {}),
        });
      }
    }
    return map;
  }, [activeTableMeta, foreignKeys]);

  // Reverse FK lookup (incoming references to current table's PK/local columns)
  const reverseFksByColName = useMemo(() => {
    const map = new Map<string, GridReverseForeignKeyRef[]>();
    const addRef = (ref: GridReverseForeignKeyRef) => {
      const key = ref.localColumn.toLowerCase();
      const list = map.get(key) ?? [];
      const dup = list.some(
        (item) =>
          item.fromTable.toLowerCase() === ref.fromTable.toLowerCase() &&
          item.fromColumn.toLowerCase() === ref.fromColumn.toLowerCase() &&
          (item.fromSchema ?? "").toLowerCase() === (ref.fromSchema ?? "").toLowerCase(),
      );
      if (!dup) {
        list.push(ref);
        map.set(key, list);
      }
    };

    if (schema && activeTableMeta) {
      const targetNameLower = activeTableMeta.table.name.toLowerCase();
      for (const ns of schema.namespaces) {
        for (const tbl of ns.tables) {
          for (const fk of tbl.foreign_keys ?? []) {
            const refTableBare = fk.referenced_table.split(".").pop()?.toLowerCase() ?? "";
            if (refTableBare !== targetNameLower) continue;
            for (let i = 0; i < fk.columns.length; i += 1) {
              const fromCol = fk.columns[i];
              const localCol = fk.referenced_columns[i] ?? fromCol;
              if (!fromCol || !localCol) continue;
              addRef({
                fromTable: tbl.name,
                fromColumn: fromCol,
                ...(ns.name ? { fromSchema: ns.name } : {}),
                localColumn: localCol,
              });
            }
          }
        }
      }
    }

    if (reverseForeignKeys) {
      for (const ref of reverseForeignKeys) {
        addRef(ref);
      }
    }
    return map;
  }, [schema, activeTableMeta, reverseForeignKeys]);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
      dragCleanupRef.current = null;
    };
  }, []);

  const effectiveResultId = resultId !== undefined ? resultId : (meta?.session_id ?? null);
  const prevResultIdRef = useRef<string | number | null>(effectiveResultId);
  const prevPageOffsetRef = useRef<number>(pageOffset);

  // H4 + Medium fix: Reset scroll, selection, inspector, sort, and quick filter ONLY when
  // the actual result set identity (`effectiveResultId`) changes — NEVER on 250ms streaming
  // updates to `meta.elapsed_ms` or `meta.total_rows`.
  useEffect(() => {
    if (prevResultIdRef.current === effectiveResultId) {
      return;
    }
    prevResultIdRef.current = effectiveResultId;
    statsReqSeqRef.current += 1;
    pendingJumpAbsRef.current = null;
    setSelectedCell(null);
    setSelectionAnchor(null);
    setMultiSelectedCells((prev) => (prev.size > 0 ? new Map() : prev));
    setQuickLookOpen(false);
    setRecordDrawerOpen(false);
    setStatsState(null);
    setSortState(null);
    setQuickFilter("");
    requestedPagesRef.current.clear();
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
    }
  }, [effectiveResultId]);

  // Reset transient page selection/scroll when paginating to a different page offset.
  useEffect(() => {
    if (prevPageOffsetRef.current === pageOffset) {
      return;
    }
    prevPageOffsetRef.current = pageOffset;
    statsReqSeqRef.current += 1;
    setSelectedCell(null);
    setSelectionAnchor(null);
    setMultiSelectedCells((prev) => (prev.size > 0 ? new Map() : prev));
    setQuickLookOpen(false);
    setRecordDrawerOpen(false);
    setStatsState(null);
    requestedPagesRef.current.clear();
    if (scrollRef.current && pendingJumpAbsRef.current === null) {
      scrollRef.current.scrollTop = 0;
    }
  }, [pageOffset]);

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
    setTransposed(false);
    setViewMode("table");
    setSelectionAnchor(null);
    setMultiSelectedCells((prev) => (prev.size > 0 ? new Map() : prev));
  }, [colSignature, columns.length]);

  const pkResolution = useMemo(() => {
    if (activeTableMeta) {
      const schemaPks = activeTableMeta.table.columns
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
  }, [activeTableMeta, columns]);

  const pkColIndices = pkResolution.indices;
  const pkColNames = useMemo(
    () => pkColIndices.map((idx) => columns[idx]?.name ?? "").filter(Boolean),
    [pkColIndices, columns],
  );

  const hasDuplicateFallbackKeys = useMemo(() => {
    if (pkResolution.hasVerifiedPk || pkColIndices.length !== 1) return false;
    const pkIdx = pkColIndices[0] ?? 0;
    const seen = new Set<string>();
    for (const r of rows) {
      const v = r[pkIdx];
      if (v === null || v === undefined || seen.has(v)) return true;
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
        return {
          rowKey: keyParts.join("|"),
          pkColumn: columns[firstIdx]?.name ?? "id",
          pkValue: rowCells[firstIdx] ?? String(absRowIndex),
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

  const getPageByIndex = useCallback(
    (pIdx: number): DecodedArrowPage | null => {
      if (pIdx === currentPageIdx && pageData) return pageData;
      return pageCache?.[pIdx] ?? null;
    },
    [currentPageIdx, pageData, pageCache],
  );

  /** Resolve effective row values including any staged edits (fixes Copy Row / Copy As!). */
  const getEffectiveRowCells = useCallback(
    (rowCells: (string | null)[], absRowIndex: number): (string | null)[] => {
      const ident = computeRowIdentity(rowCells, absRowIndex);
      return columns.map((col, idx) => {
        const staged = updates[`${ident.rowKey}::${col.name}`];
        return staged ? staged.nextValue : (rowCells[idx] ?? null);
      });
    },
    [columns, updates, computeRowIdentity],
  );

  const totalRows = meta?.total_rows ?? 0;
  const isLocalTransformActive = quickFilter.trim().length > 0 || sortState !== null;
  const continuousMode =
    Boolean(onFetchCachePage) &&
    totalRows > pageSize &&
    !isLocalTransformActive &&
    pageOffset === 0 &&
    !transposed;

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

  const pinnedColIndices = useMemo(() => {
    const uniqueSorted = Array.from(
      new Set(pinnedCols.filter((idx) => idx >= 0 && idx < columns.length)),
    ).sort((a, b) => a - b);
    return uniqueSorted;
  }, [pinnedCols, columns.length]);

  const unpinnedColIndices = useMemo(() => {
    const pinnedSet = new Set(pinnedColIndices);
    const result: number[] = [];
    for (let i = 0; i < columns.length; i += 1) {
      if (!pinnedSet.has(i)) result.push(i);
    }
    return result;
  }, [columns.length, pinnedColIndices]);

  const visualColOrder = useMemo(
    () => [...pinnedColIndices, ...unpinnedColIndices],
    [pinnedColIndices, unpinnedColIndices],
  );

  const pinnedLeftOffsets = useMemo(() => {
    const colNames = columns.map((c, idx) => `${c.name}__${idx}`);
    const pinnedNameSet = new Set(pinnedColIndices.map((idx) => colNames[idx] ?? ""));
    const widthByKey: Record<string, number> = {};
    for (let i = 0; i < columns.length; i += 1) {
      const key = colNames[i];
      if (key !== undefined) {
        widthByKey[key] = effectiveColWidths[i] ?? DEFAULT_COL_WIDTH;
      }
    }
    const offsetsByName = computePinnedColumnOffsets(
      colNames,
      pinnedNameSet,
      widthByKey,
      DEFAULT_COL_WIDTH,
      ROW_NUM_COL_WIDTH,
    );
    const map: Record<number, number> = {};
    for (const idx of pinnedColIndices) {
      const key = colNames[idx];
      if (key !== undefined && offsetsByName[key] !== undefined) {
        map[idx] = offsetsByName[key];
      }
    }
    return map;
  }, [columns, pinnedColIndices, effectiveColWidths]);

  const totalWidth = useMemo(
    () => ROW_NUM_COL_WIDTH + effectiveColWidths.reduce((acc, w) => acc + w, 0),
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

  // P0/P1 fix: re-measure horizontal virtualizer whenever column widths change on wide tables (>25 cols)
  useEffect(() => {
    if (shouldVirtualizeCols) {
      colVirtualizer.measure();
    }
  }, [colWidths, shouldVirtualizeCols, colVirtualizer]);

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
        if (colIdx !== undefined) indices.push(colIdx);
      }
      return {
        visibleUnpinnedColIndices: indices,
        unpinnedLeftSpacerPx: leftPx,
        unpinnedRightSpacerPx: rightPx,
      };
    }, [shouldVirtualizeCols, virtualColItems, unpinnedColIndices, colVirtualizer]);

  useEffect(() => {
    if (!continuousMode || !onFetchCachePage || virtualRowItems.length === 0) return;
    const needed = new Set<number>();
    let maxPageSeen = 0;
    for (const vr of virtualRowItems) {
      const pIdx = Math.floor(vr.index / Math.max(1, pageSize));
      needed.add(pIdx);
      if (pIdx > maxPageSeen) maxPageSeen = pIdx;
    }
    const maxPages = Math.ceil(totalRows / Math.max(1, pageSize));
    if (maxPageSeen + 1 < maxPages) needed.add(maxPageSeen + 1);
    for (const pIdx of needed) {
      if (getPageByIndex(pIdx) || requestedPagesRef.current.has(pIdx)) continue;
      requestedPagesRef.current.add(pIdx);
      void Promise.resolve(onFetchCachePage(pIdx)).finally(() => {
        requestedPagesRef.current.delete(pIdx);
      });
    }
  }, [continuousMode, onFetchCachePage, virtualRowItems, pageSize, totalRows, getPageByIndex]);

  const selectedCellLiveValue = useMemo(() => {
    if (!selectedCell) return null;
    const staged = updates[`${selectedCell.rowKey}::${selectedCell.colName}`];
    if (staged) return staged.nextValue;
    const page = getPageByIndex(selectedCell.pageIndex);
    return page?.rows[selectedCell.rowInPage]?.[selectedCell.colIdx] ?? null;
  }, [selectedCell, updates, getPageByIndex]);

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
      setInspectorTab(rawBytes ? "hex" : "formatted");
      if (focusEditor && !readOnly) {
        setInspectorMode("cell");
        requestAnimationFrame(() => editTextareaRef.current?.focus());
      }
    },
    [columns, getPageByIndex, computeRowIdentity, updates, readOnly],
  );

  const handleCellClick = useCallback(
    (
      visRowIndex: number,
      absRowIndex: number,
      pIdx: number,
      rowInPage: number,
      colIdx: number,
      mods: CellClickModifiers,
    ) => {
      if (mods.shiftKey && selectionAnchor) {
        const rMin = Math.min(selectionAnchor.visRow, visRowIndex);
        const rMax = Math.max(selectionAnchor.visRow, visRowIndex);
        const anchorVisCol = visualColOrder.indexOf(selectionAnchor.colIdx);
        const targetVisCol = visualColOrder.indexOf(colIdx);
        const cMin = Math.min(anchorVisCol >= 0 ? anchorVisCol : 0, targetVisCol >= 0 ? targetVisCol : 0);
        const cMax = Math.max(anchorVisCol >= 0 ? anchorVisCol : 0, targetVisCol >= 0 ? targetVisCol : 0);

        const MAX_SELECTION_CELLS = 20_000;
        const nextMap = new Map<string, MultiCellCoord>();

        outer: for (let vr = rMin; vr <= rMax; vr += 1) {
          let rAbs: number;
          let rPage: number;
          let rInPage: number;
          if (continuousMode) {
            rAbs = vr;
            rPage = Math.floor(vr / Math.max(1, pageSize));
            rInPage = vr % Math.max(1, pageSize);
            if (!getPageByIndex(rPage)?.rows[rInPage]) continue;
          } else {
            const origIdx = visibleRowIndices[vr];
            if (origIdx === undefined) continue;
            rAbs = pageOffset + origIdx;
            rPage = currentPageIdx;
            rInPage = origIdx;
          }
          for (let vc = cMin; vc <= cMax; vc += 1) {
            const cIdx = visualColOrder[vc];
            if (cIdx === undefined) continue;
            nextMap.set(`${rAbs}:${cIdx}`, {
              absRowIndex: rAbs,
              pageIndex: rPage,
              rowInPage: rInPage,
              colIdx: cIdx,
            });
            if (nextMap.size >= MAX_SELECTION_CELLS) break outer;
          }
        }
        setMultiSelectedCells(nextMap);
        handleSelectCell(absRowIndex, pIdx, rowInPage, colIdx, false);
        return;
      }

      if (mods.ctrlOrMeta) {
        setMultiSelectedCells((prev) => {
          const next = new Map(prev);
          if (next.size === 0 && selectedCell) {
            next.set(`${selectedCell.absRowIndex}:${selectedCell.colIdx}`, {
              absRowIndex: selectedCell.absRowIndex,
              pageIndex: selectedCell.pageIndex,
              rowInPage: selectedCell.rowInPage,
              colIdx: selectedCell.colIdx,
            });
          }
          const key = `${absRowIndex}:${colIdx}`;
          if (next.has(key)) {
            next.delete(key);
          } else {
            next.set(key, { absRowIndex, pageIndex: pIdx, rowInPage, colIdx });
          }
          return next;
        });
        setSelectionAnchor({ visRow: visRowIndex, colIdx });
        handleSelectCell(absRowIndex, pIdx, rowInPage, colIdx, false);
        return;
      }

      setMultiSelectedCells((prev) => (prev.size > 0 ? new Map() : prev));
      setSelectionAnchor({ visRow: visRowIndex, colIdx });
      handleSelectCell(absRowIndex, pIdx, rowInPage, colIdx, false);
    },
    [
      selectionAnchor,
      visualColOrder,
      continuousMode,
      pageSize,
      getPageByIndex,
      visibleRowIndices,
      pageOffset,
      currentPageIdx,
      selectedCell,
      handleSelectCell,
    ],
  );

  const multiSelectedByRow = useMemo(() => {
    if (multiSelectedCells.size < 2) return null;
    const byRow = new Map<number, Set<number>>();
    for (const coord of multiSelectedCells.values()) {
      let set = byRow.get(coord.absRowIndex);
      if (!set) {
        set = new Set<number>();
        byRow.set(coord.absRowIndex, set);
      }
      set.add(coord.colIdx);
    }
    return byRow;
  }, [multiSelectedCells]);

  const selectionStats = useMemo(() => {
    if (multiSelectedCells.size < 2) return null;
    const values: unknown[] = [];
    for (const coord of multiSelectedCells.values()) {
      const col = columns[coord.colIdx];
      const page = getPageByIndex(coord.pageIndex);
      const rowCells = page?.rows[coord.rowInPage];
      if (!col || !rowCells) continue;
      const ident = computeRowIdentity(rowCells, coord.absRowIndex);
      const staged = updates[`${ident.rowKey}::${col.name}`];
      values.push(staged ? staged.nextValue : (rowCells[coord.colIdx] ?? null));
    }
    return values.length >= 2 ? computeCellSelectionStats(values) : null;
  }, [multiSelectedCells, columns, getPageByIndex, computeRowIdentity, updates]);

  const chartRows = useMemo(() => {
    if (viewMode !== "chart") return [];
    return visibleRowIndices.map((idx) =>
      getEffectiveRowCells(rows[idx] ?? [], pageOffset + idx),
    );
  }, [viewMode, visibleRowIndices, rows, pageOffset, getEffectiveRowCells]);

  const coerceFkLiteralValue = useCallback((val: string | null, colType?: string): unknown => {
    if (val === null) return null;
    const trimmed = val.trim();
    if (isNumericSqlType(colType) && PURE_INT_RE.test(trimmed)) {
      try {
        return BigInt(trimmed);
      } catch {
        return val;
      }
    }
    return val;
  }, []);

  const handleJumpFk = useCallback(
    (
      fk: ResolvedOutgoingFk,
      rowCells: (string | null)[],
      displayedValue: string | null,
      colType: string,
      inNewTab: boolean,
    ) => {
      if (!onFkJump && !onNavigateFk) return;

      // Multi-column composite FK from schema
      if (fk.legacyMeta && fk.legacyMeta.columns.length > 1) {
        const predicates: string[] = [];
        for (let i = 0; i < fk.legacyMeta.columns.length; i += 1) {
          const srcCol = fk.legacyMeta.columns[i];
          const refCol = fk.legacyMeta.referenced_columns[i] ?? srcCol;
          if (!srcCol || !refCol) continue;
          const idx = columns.findIndex((c) => c.name.toLowerCase() === srcCol.toLowerCase());
          if (idx === -1) {
            useToastStore
              .getState()
              .pushToast(
                `Cannot follow composite FK: column "${srcCol}" is not in the current result projection.`,
                "warning",
                3500,
              );
            return;
          }
          const cType = columns[idx]?.typeLabel;
          const val = rowCells[idx] ?? null;
          const refIdent = quoteSqlIdentifier(refCol, engine, spannerDialect);
          if (val === null) {
            predicates.push(`${refIdent} IS NULL`);
          } else if (
            isNumericSqlType(cType) &&
            PURE_INT_RE.test(val.trim()) &&
            val.trim().length <= 18
          ) {
            predicates.push(`${refIdent} = ${val.trim()}`);
          } else {
            predicates.push(`${refIdent} = ${formatSqlLiteral(val, engine, spannerDialect)}`);
          }
        }
        if (predicates.length === 0) return;
        const sql = buildSelectLimitSql({
          engine,
          tableName: fk.referencedTable,
          ...(spannerDialect ? { spannerDialect } : {}),
          whereClause: predicates.join(" AND "),
          limit: 100,
        });
        onFkJump?.({
          ...(fk.referencedSchema ? { targetSchema: fk.referencedSchema } : {}),
          targetTable: fk.referencedTable,
          targetColumn: fk.referencedColumn,
          value: displayedValue,
          sql,
          label: `${fk.referencedTable}.${fk.referencedColumn} = ${displayedValue ?? "NULL"}`,
          direction: "outgoing",
          inNewTab,
        });
        onNavigateFk?.(fk.referencedTable, sql, inNewTab);
        return;
      }

      const typedVal = coerceFkLiteralValue(displayedValue, colType);
      const sql = buildFkJumpQuery(
        fk.referencedSchema,
        fk.referencedTable,
        fk.referencedColumn,
        typedVal,
        effectiveDialect,
        100,
      );
      onFkJump?.({
        ...(fk.referencedSchema ? { targetSchema: fk.referencedSchema } : {}),
        targetTable: fk.referencedTable,
        targetColumn: fk.referencedColumn,
        value: displayedValue,
        sql,
        label: `${fk.referencedTable}.${fk.referencedColumn} = ${displayedValue ?? "NULL"}`,
        direction: "outgoing",
        inNewTab,
      });
      onNavigateFk?.(fk.referencedTable, sql, inNewTab);
    },
    [columns, engine, spannerDialect, effectiveDialect, coerceFkLiteralValue, onFkJump, onNavigateFk],
  );

  const handleJumpReverseFk = useCallback(
    (
      ref: GridReverseForeignKeyRef,
      displayedValue: string | null,
      colType: string,
      inNewTab: boolean,
    ) => {
      if (!onFkJump && !onNavigateFk) return;
      const typedVal = coerceFkLiteralValue(displayedValue, colType);
      const sql = buildReverseFkJumpQuery(
        ref.fromSchema,
        ref.fromTable,
        ref.fromColumn,
        typedVal,
        effectiveDialect,
        100,
      );
      onFkJump?.({
        ...(ref.fromSchema ? { targetSchema: ref.fromSchema } : {}),
        targetTable: ref.fromTable,
        targetColumn: ref.fromColumn,
        value: displayedValue,
        sql,
        label: `${ref.fromTable}.${ref.fromColumn} = ${displayedValue ?? "NULL"}`,
        direction: "incoming",
        inNewTab,
      });
      onNavigateFk?.(ref.fromTable, sql, inNewTab);
    },
    [effectiveDialect, coerceFkLiteralValue, onFkJump, onNavigateFk],
  );

  const handleInspectRow = useCallback(
    (absRowIndex: number, pIdx: number, rowInPage: number) => {
      handleSelectCell(absRowIndex, pIdx, rowInPage, 0, false);
      setRecordDrawerOpen(true);
    },
    [handleSelectCell],
  );

  const handleOpenRecordInspectorFromToolbar = useCallback(() => {
    if (selectedCell) {
      setRecordDrawerOpen(true);
      return;
    }
    if (continuousMode) {
      if (totalRows <= 0) return;
      if (getPageByIndex(0)?.rows[0]) {
        handleSelectCell(0, 0, 0, 0, false);
        setRecordDrawerOpen(true);
      }
      return;
    }
    const firstRowInPage = visibleRowIndices[0];
    if (firstRowInPage === undefined) return;
    handleSelectCell(pageOffset + firstRowInPage, currentPageIdx, firstRowInPage, 0, false);
    setRecordDrawerOpen(true);
  }, [
    selectedCell,
    continuousMode,
    totalRows,
    getPageByIndex,
    handleSelectCell,
    visibleRowIndices,
    pageOffset,
    currentPageIdx,
  ]);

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
      const next = Math.max(84, Math.min(600, startWidth + (e.clientX - startX)));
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

  /** Double-click column divider: auto-fit width based on header + loaded values (88px–480px). */
  const autoFitColumn = (colIdx: number) => {
    const col = columns[colIdx];
    if (!col) return;
    let maxChars = Math.max(col.name.length + col.typeLabel.length + 3, 10);
    for (let i = 0; i < Math.min(rows.length, 200); i += 1) {
      const cell = rows[i]?.[colIdx];
      if (cell) {
        maxChars = Math.max(maxChars, Math.min(cell.length, 64));
      }
    }
    const targetPx = Math.max(88, Math.min(480, Math.round(maxChars * 7.6 + 38)));
    setColWidths((prev) => {
      const copy = columns.map((_, i) => prev[i] ?? DEFAULT_COL_WIDTH);
      copy[colIdx] = targetPx;
      return copy;
    });
  };

  const startResizeInspector = (startX: number) => {
    dragCleanupRef.current?.();
    const initial = inspectorWidthPx;
    const onMove = (e: MouseEvent) => {
      const next = Math.max(260, Math.min(660, initial - (e.clientX - startX)));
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
    void copyTextWithToast(text, t("grid.copiedItem", { label }), 2200);
  };

  const handleCopyAs = (mode: "plain" | "csv" | "tsv" | "json" | "markdown" | "sql_insert" | "sql_in") => {
    const effectiveRows = visibleRowIndices.map((idx) =>
      getEffectiveRowCells(rows[idx] ?? [], pageOffset + idx),
    );
    if (effectiveRows.length > COPY_ROW_WARN_LIMIT) {
      useToastStore
        .getState()
        .pushToast(
          `Result exceeds ${COPY_ROW_WARN_LIMIT.toLocaleString()} rows — use Export to File for large datasets.`,
          "warning",
        );
      return;
    }
    const colNames = columns.map((c) => c.name);
    if (mode === "plain") {
      copyToClipboard(selectedCellLiveValue ?? "NULL", "cell value");
      return;
    }
    if (mode === "tsv") {
      copyToClipboard(formatAsTsv(colNames, effectiveRows, csvFormulaGuard), "TSV");
      return;
    }
    if (mode === "markdown") {
      copyToClipboard(formatAsMarkdownTable(colNames, effectiveRows), "Markdown table");
      return;
    }
    if (mode === "sql_in") {
      const targetColIdx = selectedCell?.colIdx ?? 0;
      const vals = effectiveRows.map((r) => r[targetColIdx] ?? null);
      const res = formatAsSqlInClause(vals, engine, spannerDialect);
      copyToClipboard(
        res.sql,
        res.skippedNulls > 0
          ? `SQL IN (${res.valueCount} values, ${res.skippedNulls} NULLs skipped)`
          : `SQL IN (${res.valueCount} values)`,
      );
      return;
    }
    const syntheticPage: DecodedArrowPage = {
      columns,
      rows: effectiveRows,
      rowCount: effectiveRows.length,
    };
    const fmt: ExportFormat = mode === "sql_insert" ? "sql" : mode;
    const text = exportArrowPage(syntheticPage, fmt, {
      engine,
      ...(spannerDialect ? { spannerDialect } : {}),
      tableName,
      csvFormulaGuard,
    });
    copyToClipboard(text, fmt.toUpperCase());
  };

  const handleOpenColumnStats = async (colIdx: number) => {
    const col = columns[colIdx];
    if (!col) return;
    if (statsState?.colIdx === colIdx) {
      statsReqSeqRef.current += 1;
      setStatsState(null);
      return;
    }
    const seq = ++statsReqSeqRef.current;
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
      if (statsReqSeqRef.current !== seq) return;
      setStatsState({
        colIdx,
        loading: false,
        stats: result ?? computeLocalColumnStats(col, rows, colIdx),
        error: null,
      });
    } catch (err) {
      if (statsReqSeqRef.current !== seq) return;
      setStatsState({
        colIdx,
        loading: false,
        stats: computeLocalColumnStats(col, rows, colIdx),
        error: err instanceof Error ? err.message : "Failed to compute column stats",
      });
    }
  };

  useEffect(() => {
    if (!isLocalTransformActive || !scrollRef.current) return;
    const maxScrollPx = visibleRowIndices.length * ROW_HEIGHT_PX;
    if (scrollRef.current.scrollTop > maxScrollPx) {
      scrollRef.current.scrollTop = 0;
    }
  }, [isLocalTransformActive, visibleRowIndices.length]);

  useEffect(() => {
    const pendingAbs = pendingJumpAbsRef.current;
    if (pendingAbs === null || continuousMode) return;
    if (pendingAbs >= pageOffset && pendingAbs < pageOffset + rows.length) {
      pendingJumpAbsRef.current = null;
      const rowInPage = pendingAbs - pageOffset;
      const visIdx = visibleRowIndices.indexOf(rowInPage);
      if (visIdx >= 0) {
        rowVirtualizer.scrollToIndex(visIdx, { align: "center" });
        handleSelectCell(pendingAbs, currentPageIdx, rowInPage, selectedCell?.colIdx ?? 0, false);
      }
    }
  }, [
    continuousMode,
    pageOffset,
    rows.length,
    visibleRowIndices,
    rowVirtualizer,
    handleSelectCell,
    currentPageIdx,
    selectedCell?.colIdx,
  ]);

  const handleJumpToRow = () => {
    const parsed = Number.parseInt(jumpRowDraft.trim(), 10);
    if (!Number.isFinite(parsed) || parsed < 1 || totalRows === 0) return;
    const clamped = Math.min(totalRows, Math.max(1, parsed));
    const targetAbs = clamped - 1;
    const targetCol = selectedCell?.colIdx ?? 0;

    if (continuousMode) {
      const targetPageIdx = Math.floor(targetAbs / Math.max(1, pageSize));
      const targetRowInPage = targetAbs % Math.max(1, pageSize);
      rowVirtualizer.scrollToIndex(targetAbs, { align: "center" });
      if (getPageByIndex(targetPageIdx)) {
        handleSelectCell(targetAbs, targetPageIdx, targetRowInPage, targetCol, false);
      } else if (onFetchCachePage) {
        void Promise.resolve(onFetchCachePage(targetPageIdx)).then((loaded) => {
          if (loaded) {
            handleSelectCell(targetAbs, targetPageIdx, targetRowInPage, targetCol, false);
          }
        });
      }
      return;
    }

    if (targetAbs >= pageOffset && targetAbs < pageOffset + rows.length) {
      const rowInPage = targetAbs - pageOffset;
      const visIdx = visibleRowIndices.indexOf(rowInPage);
      if (visIdx >= 0) {
        rowVirtualizer.scrollToIndex(visIdx, { align: "center" });
        handleSelectCell(targetAbs, currentPageIdx, rowInPage, targetCol, false);
      } else {
        useToastStore
          .getState()
          .pushToast(t("grid.jumpRowFilteredOut", { row: clamped }), "info", 2400);
      }
      return;
    }

    const targetOffset = Math.floor(targetAbs / Math.max(1, pageSize)) * pageSize;
    pendingJumpAbsRef.current = targetAbs;
    onPageChange(targetOffset);
  };

  const stepSelectedRow = (delta: -1 | 1) => {
    if (!selectedCell) return;
    if (continuousMode) {
      if (totalRows <= 0) return;
      const nextAbs = Math.max(0, Math.min(totalRows - 1, selectedCell.absRowIndex + delta));
      const nextPageIdx = Math.floor(nextAbs / Math.max(1, pageSize));
      const nextRowInPage = nextAbs % Math.max(1, pageSize);
      rowVirtualizer.scrollToIndex(nextAbs, { align: "auto" });
      if (getPageByIndex(nextPageIdx)) {
        handleSelectCell(nextAbs, nextPageIdx, nextRowInPage, selectedCell.colIdx, false);
      } else if (onFetchCachePage) {
        void Promise.resolve(onFetchCachePage(nextPageIdx)).then((loaded) => {
          if (loaded) {
            handleSelectCell(nextAbs, nextPageIdx, nextRowInPage, selectedCell.colIdx, false);
          }
        });
      }
      return;
    }
    const curVisIdx = visibleRowIndices.indexOf(selectedCell.rowInPage);
    if (curVisIdx === -1) return;
    const nextVisIdx = Math.max(0, Math.min(visibleRowIndices.length - 1, curVisIdx + delta));
    const nextRowInPage = visibleRowIndices[nextVisIdx];
    if (nextRowInPage === undefined) return;
    handleSelectCell(pageOffset + nextRowInPage, currentPageIdx, nextRowInPage, selectedCell.colIdx, false);
  };

  // Spreadsheet Keyboard Navigation on grid container
  const handleGridKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const tag = (e.target as HTMLElement | null)?.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || tag === "BUTTON") {
      return;
    }
    if (columns.length === 0) return;

    const maxVisRow = continuousMode ? totalRows - 1 : visibleRowIndices.length - 1;
    if (maxVisRow < 0) return;

    if (e.key === "Escape") {
      if (quickLookOpen) {
        e.preventDefault();
        setQuickLookOpen(false);
      } else if (statsState) {
        e.preventDefault();
        setStatsState(null);
      } else if (multiSelectedCells.size > 0) {
        e.preventDefault();
        setMultiSelectedCells(new Map());
        setSelectionAnchor(null);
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
        const eff = getEffectiveRowCells(row, selectedCell.absRowIndex);
        const obj = buildRowJsonObject(columns, eff);
        copyToClipboard(JSON.stringify(obj, null, 2), "row JSON");
      } else {
        copyToClipboard(selectedCellLiveValue ?? "NULL", "cell value");
      }
      return;
    }

    // Quick Look on Spacebar when grid container is focused
    if (e.key === " " && selectedCell) {
      e.preventDefault();
      setQuickLookOpen((prev) => !prev);
      return;
    }

    if ((e.key === "Enter" || e.key === "F2") && selectedCell && !readOnly) {
      e.preventDefault();
      setInspectorOpen(true);
      setInspectorMode("cell");
      requestAnimationFrame(() => editTextareaRef.current?.focus());
      return;
    }

    const navKeys = ["ArrowDown", "ArrowUp", "ArrowRight", "ArrowLeft", "Tab", "Home", "End"];
    if (!navKeys.includes(e.key)) return;
    e.preventDefault();

    let nextVisRow = 0;
    let nextCol = 0;

    if (!selectedCell) {
      // On an unselected grid, ArrowDown / ArrowRight / ArrowUp / ArrowLeft / Tab / Home
      // focus the first cell (row 0, col 0); End focuses row 0, last column.
      nextVisRow = 0;
      nextCol = e.key === "End" ? columns.length - 1 : 0;
    } else {
      const currentCol = selectedCell.colIdx;
      const currentVisRow = continuousMode
        ? selectedCell.absRowIndex
        : Math.max(0, visibleRowIndices.indexOf(selectedCell.rowInPage));
      nextVisRow = currentVisRow;
      nextCol = currentCol;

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

  const columnTypesMap = useMemo(() => {
    const map: Record<string, string> = {};
    for (const c of columns) {
      map[c.name] = c.typeLabel;
    }
    return map;
  }, [columns]);

  const visualSqlPreview = useMemo(() => {
    if (!visualBarOpen || !tableName.trim()) return "";
    return buildVisualBrowseSql({
      tableName,
      engine,
      ...(spannerDialect ? { spannerDialect } : {}),
      filters: visualFilters,
      combinator: visualCombinator,
      sorts: visualSorts,
      limit: Math.max(pageSize, 100),
      columnTypes: columnTypesMap,
    });
  }, [
    visualBarOpen,
    tableName,
    engine,
    spannerDialect,
    visualFilters,
    visualCombinator,
    visualSorts,
    pageSize,
    columnTypesMap,
  ]);

  if (!meta) {
    return (
      <div className="flex flex-1 items-center justify-center p-6 text-xs text-[var(--text-muted)]">
        {t("grid.emptyPrompt")}
      </div>
    );
  }

  if (!meta.is_result_set) {
    return (
      <div className="flex flex-1 flex-col items-center justify-center gap-1.5 text-sm text-[var(--text-primary)]">
        <p className="font-medium text-[var(--env-dev)]">
          {t("grid.statementCompleted", { count: meta.rows_affected ?? 0 })}
        </p>
        <p className="font-mono text-xs tabular-nums text-[var(--text-muted)]">
          {t("grid.elapsedMs", { ms: meta.elapsed_ms })}
        </p>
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

  const triggerExport = (format: ExportFormat, guardOverride?: boolean) => {
    const guard = guardOverride ?? csvFormulaGuard;
    if (onExportRequest) {
      onExportRequest(format, exportScope, guard);
      return;
    }
    if (!pageData) return;
    if (format === "xlsx") {
      const bytes = exportArrowPageXlsx(pageData, tableName || "Sheet1");
      downloadBinaryFile(bytes, `${tableName || "cairn-export"}.xlsx`);
      return;
    }
    const content = exportArrowPage(pageData, format, {
      engine,
      ...(spannerDialect ? { spannerDialect } : {}),
      tableName,
      csvFormulaGuard: guard,
    });
    if (onExport) {
      onExport(format, content);
      return;
    }
    downloadTextFile(
      content,
      `${tableName || "cairn-export"}.${format}`,
      format === "md" ? "text/markdown;charset=utf-8" : "text/plain;charset=utf-8",
    );
  };

  const handleAddRow = () => {
    const initial: Record<string, string | null> = {};
    for (const col of columns) initial[col.name] = null;
    stageRowInsert(initial);
    // Switch back to Table view automatically so the newly staged row is immediately visible
    if (viewMode !== "table") setViewMode("table");
    if (transposed) setTransposed(false);
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
    }
  };

  const handleDuplicateSelectedRow = () => {
    if (!selectedCell) return;
    const page = getPageByIndex(selectedCell.pageIndex);
    const rawRow = page?.rows[selectedCell.rowInPage];
    if (!rawRow) return;
    const effRow = getEffectiveRowCells(rawRow, selectedCell.absRowIndex);
    const map: Record<string, string | null> = {};
    columns.forEach((col, idx) => {
      map[col.name] = effRow[idx] ?? null;
    });
    duplicateRowAsInsert(map, pkResolution.hasVerifiedPk ? pkColNames : []);
    if (viewMode !== "table") setViewMode("table");
    if (transposed) setTransposed(false);
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
    }
    useToastStore.getState().pushToast("Duplicated row into staged inserts", "info", 2200);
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
  const selectedRowPage = selectedCell ? getPageByIndex(selectedCell.pageIndex) : null;
  const selectedRowRaw = selectedCell ? selectedRowPage?.rows[selectedCell.rowInPage] ?? null : null;
  const lastFkEntry = fkNavHistory.length > 0 ? fkNavHistory[fkNavHistory.length - 1] : null;

  const renderHeaderCell = (colIdx: number, isPinned: boolean) => {
    const col = columns[colIdx];
    if (!col) return null;
    const width = effectiveColWidths[colIdx] ?? DEFAULT_COL_WIDTH;
    const isSorted = sortState?.colIdx === colIdx;
    const isPk = pkResolution.hasVerifiedPk
      ? pkColIndices.includes(colIdx)
      : !pkResolution.isPkLessTable && pkColIndices.includes(colIdx);
    const stickyLeft = isPinned ? pinnedLeftOffsets[colIdx] : undefined;
    const isLastPinned = isPinned && pinnedColIndices[pinnedColIndices.length - 1] === colIdx;

    return (
      <div
        key={colIdx}
        role="columnheader"
        style={{
          width: `${width}px`,
          ...(stickyLeft !== undefined ? { left: `${stickyLeft}px` } : {}),
        }}
        className={`relative flex shrink-0 items-center justify-between gap-1 border-r border-[var(--border-subtle)] px-2.5 py-2 ${
          isPinned
            ? `sticky z-20 bg-[var(--bg-elevated)] ${
                isLastPinned ? "shadow-[2px_0_6px_-2px_rgba(0,0,0,0.18)]" : ""
              }`
            : ""
        }`}
        title={`${col.name} (${col.typeLabel}) — click to sort, double-click right edge to auto-fit`}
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
          className="flex min-w-0 flex-1 items-center gap-1.5 truncate text-left"
        >
          {isPk ? (
            <span
              title="Primary Key"
              className="inline-flex shrink-0 items-center gap-0.5 rounded bg-[var(--env-staging-soft)] px-1 text-[9px] font-bold text-[var(--env-staging)]"
            >
              <IconKey size={9} />
              PK
            </span>
          ) : null}
          <span className="truncate font-semibold text-[var(--text-primary)]">{col.name}</span>
          <span className="shrink-0 text-[10px] font-normal text-[var(--text-muted)]">
            {col.typeLabel}
          </span>
          {isSorted ? (
            <span className="shrink-0 text-[10px] text-[var(--accent)]">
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
            className={`rounded p-0.5 transition ${
              statsState?.colIdx === colIdx
                ? "bg-[var(--accent-solid)] text-[var(--accent-fg)]"
                : "text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            }`}
          >
            <IconBarChart size={12} />
          </button>
          <button
            type="button"
            data-testid={`pin-col-${col.name}`}
            aria-pressed={isPinned}
            aria-label={isPinned ? `Unpin column ${col.name}` : `Pin column ${col.name}`}
            title={isPinned ? "Unfreeze column" : "Freeze column left"}
            onClick={(e) => {
              e.stopPropagation();
              togglePinColumn(colIdx);
            }}
            className={`rounded p-0.5 transition ${
              isPinned
                ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                : "text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            }`}
          >
            <IconPin size={11} />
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
          onDoubleClick={(e) => {
            e.stopPropagation();
            autoFitColumn(colIdx);
          }}
          className="absolute top-0 right-0 h-full w-1.5 cursor-col-resize hover:bg-[var(--accent)]/60"
        />
      </div>
    );
  };

  return (
    <div className="relative flex min-h-0 flex-1 flex-col bg-[var(--bg-surface)]">
      {/* Calm Result Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-3 py-1.5 text-xs text-[var(--text-secondary)]">
        <div className="flex flex-wrap items-center gap-2">
          {lastFkEntry && onFkBack && (
            <button
              type="button"
              onClick={onFkBack}
              className="inline-flex items-center gap-1 rounded-md border border-[var(--status-info)]/40 bg-[var(--status-info-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--status-info)] hover:opacity-90"
            >
              <IconArrowLeft size={11} />
              {t("grid.fkBack", { table: lastFkEntry.label })}
            </button>
          )}

          <span
            data-testid="grid-row-summary"
            className="font-mono text-[11px] tabular-nums text-[var(--text-primary)]"
          >
            {quickFilter.trim().length > 0
              ? isPartialPage
                ? t("grid.rowsFilteredPage", {
                    matched: visibleRowIndices.length.toLocaleString(),
                    loaded: rows.length.toLocaleString(),
                    total: totalRows.toLocaleString(),
                  })
                : t("grid.rowsFilteredSingle", {
                    matched: visibleRowIndices.length.toLocaleString(),
                    total: totalRows.toLocaleString(),
                  })
              : t("grid.rowsRange", {
                  start: pageStart,
                  end: pageEnd,
                  total: totalRows.toLocaleString(),
                })}
          </span>
          {isLocalTransformActive && isPartialPage ? (
            <span
              data-testid="grid-page-local-scope-badge"
              title={t("grid.pageOnlyScopeTitle", {
                loaded: rows.length.toLocaleString(),
                total: totalRows.toLocaleString(),
              })}
              className="inline-flex items-center rounded-full border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--env-staging)]"
            >
              {t("grid.pageOnlyScope")}
            </span>
          ) : null}
          <span className="font-mono text-[11px] tabular-nums text-[var(--text-muted)]">
            {meta.elapsed_ms} ms
          </span>
          {meta.is_streaming ? (
            <span
              data-testid="grid-streaming-pill"
              className="inline-flex items-center gap-1.5 rounded-full border border-[var(--accent)]/40 bg-[var(--accent-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--accent)]"
            >
              <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-[var(--accent)]" />
              <span>{t("grid.streaming")}</span>
              {onCancelStreaming ? (
                <button
                  type="button"
                  data-testid="grid-stop-stream-btn"
                  onClick={onCancelStreaming}
                  className="ml-0.5 rounded px-1 py-0 text-[10px] font-semibold underline hover:opacity-80"
                >
                  {t("grid.stopStreaming")}
                </button>
              ) : null}
            </span>
          ) : meta.stream_error ? (
            <span
              data-testid="grid-stream-stopped-pill"
              title={meta.stream_error}
              className="inline-flex items-center rounded-full border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--text-primary)]"
            >
              {meta.stream_error}
            </span>
          ) : null}

          <input
            type="text"
            aria-label="Filter grid rows"
            value={quickFilter}
            onChange={(e) => setQuickFilter(e.target.value)}
            placeholder={
              isPartialPage ? t("grid.filterPlaceholder") : t("grid.filterRowsPlaceholder")
            }
            className="w-32 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
          />

          {onRunVisualSql && columns.length > 0 ? (
            <button
              type="button"
              onClick={() => setVisualBarOpen((prev) => !prev)}
              className={`rounded-lg border px-2 py-0.5 text-[11px] font-medium transition ${
                visualBarOpen
                  ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                  : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              }`}
            >
              {t("grid.visualFilter")}
            </button>
          ) : null}

          {aiEnabled && onAiFilterPrompt && columns.length > 0 ? (
            <button
              type="button"
              data-testid="grid-ai-filter-toggle"
              aria-pressed={aiFilterOpen}
              onClick={() => setAiFilterOpen((prev) => !prev)}
              title="Draft a safe WHERE / ORDER BY query with BYOK AI (schema only, 0 rows)"
              className={`inline-flex items-center gap-1 rounded-lg border px-2 py-0.5 text-[11px] font-medium transition ${
                aiFilterOpen
                  ? "border-[var(--accent)] bg-[var(--accent-soft)] text-[var(--accent)]"
                  : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              }`}
            >
              <IconSparkles size={11} />
              <span>{t("grid.aiFilter")}</span>
            </button>
          ) : null}

          {!readOnly && columns.length > 0 ? (
            <div className="flex items-center gap-1.5 border-l border-[var(--border-subtle)] pl-2">
              <button
                type="button"
                onClick={handleAddRow}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--env-dev)]/40 bg-[var(--env-dev-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--env-dev)] hover:opacity-90"
              >
                <IconPlus size={11} />
                {t("grid.addRow")}
              </button>
              {selectedCell && (
                <button
                  type="button"
                  onClick={handleDuplicateSelectedRow}
                  className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                >
                  <IconCopy size={11} />
                  {t("grid.duplicateRow")}
                </button>
              )}
              <input
                type="text"
                aria-label="Grid target table"
                list="cairn-grid-tables"
                value={tableNameDraft}
                onChange={(e) => setTableNameDraft(e.target.value)}
                onBlur={commitTableNameDraft}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    commitTableNameDraft();
                    e.currentTarget.blur();
                  } else if (e.key === "Escape") {
                    e.preventDefault();
                    setTableNameDraft(tableName);
                    e.currentTarget.blur();
                  }
                }}
                title="Target table for staged edits & SQL export (Enter to apply)"
                className="w-28 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 font-mono text-[11px] text-[var(--text-primary)]"
              />
              <datalist id="cairn-grid-tables">
                {schemaTables.map((name) => (
                  <option key={name} value={name} />
                ))}
              </datalist>
            </div>
          ) : null}
        </div>

        {/* Right Controls: Inspect Row, Table/Chart, Transpose, Copy As ▾, Export ▾, Pagination */}
        <div className="flex flex-wrap items-center gap-1.5">
          {columns.length > 0 && (continuousMode ? totalRows > 0 : visibleRowIndices.length > 0) ? (
            <button
              type="button"
              data-testid="grid-record-inspector-btn"
              aria-label={t("grid.inspectRow")}
              title="Inspect selected row vertically"
              onClick={handleOpenRecordInspectorFromToolbar}
              className={`inline-flex items-center gap-1 rounded-lg border px-2 py-0.5 text-[11px] transition ${
                recordDrawerOpen
                  ? "border-[var(--accent)] bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                  : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              }`}
            >
              <IconList size={12} />
              <span className="hidden lg:inline">{t("grid.inspectRow")}</span>
            </button>
          ) : null}

          {columns.length > 0 ? (
            <button
              type="button"
              data-testid="grid-chart-toggle"
              aria-pressed={viewMode === "chart"}
              onClick={() =>
                setViewMode((prev) => {
                  const next = prev === "chart" ? "table" : "chart";
                  if (next === "chart") setTransposed(false);
                  return next;
                })
              }
              title={viewMode === "chart" ? "Switch to Table view" : "Switch to Chart view"}
              className={`inline-flex items-center gap-1 rounded-lg border px-2 py-0.5 text-[11px] transition ${
                viewMode === "chart"
                  ? "border-[var(--accent)] bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                  : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              }`}
            >
              {viewMode === "chart" ? <IconTable size={12} /> : <IconBarChart size={12} />}
              <span className="hidden lg:inline">
                {viewMode === "chart" ? t("grid.viewTable") : t("grid.viewChart")}
              </span>
            </button>
          ) : null}

          <button
            type="button"
            data-testid="grid-transpose-toggle"
            aria-pressed={transposed}
            onClick={() => {
              setViewMode("table");
              setTransposed((v) => !v);
            }}
            title="Transpose Rows ↔ Columns"
            className={`inline-flex items-center gap-1 rounded-lg border px-2 py-0.5 text-[11px] transition ${
              transposed && viewMode === "table"
                ? "border-[var(--accent)] bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            }`}
          >
            <IconColumns size={12} />
            <span className="hidden lg:inline">{t("grid.transpose")}</span>
          </button>

          {/* Copy As ▾ PopoverMenu */}
          <PopoverMenu
            align="right"
            widthClass="w-48"
            trigger={({ toggle }) => (
              <button
                type="button"
                onClick={toggle}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              >
                <IconCopy size={11} />
                <span>{t("grid.copyAs")}</span>
                <IconChevronDown size={10} />
              </button>
            )}
          >
            {({ close }) => (
              <div className="px-1 text-xs">
                {(
                  [
                    ["plain", t("grid.copyPlain")],
                    ["csv", t("grid.copyCsv")],
                    ["tsv", t("grid.copyTsv")],
                    ["json", t("grid.copyJson")],
                    ["markdown", t("grid.copyMarkdown")],
                    ["sql_insert", t("grid.copySqlInsert")],
                    ["sql_in", t("grid.copySqlIn")],
                  ] as const
                ).map(([mode, label]) => (
                  <button
                    key={mode}
                    type="button"
                    onClick={() => {
                      handleCopyAs(mode);
                      close();
                    }}
                    className="flex w-full items-center rounded-lg px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                  >
                    {label}
                  </button>
                ))}
              </div>
            )}
          </PopoverMenu>

          {/* Consolidated Export ▾ PopoverMenu */}
          <PopoverMenu
            align="right"
            widthClass="w-56"
            trigger={({ toggle }) => (
              <button
                type="button"
                onClick={toggle}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              >
                <IconDownload size={11} />
                <span>{t("grid.export")}</span>
                <IconChevronDown size={10} />
              </button>
            )}
          >
            {({ close }) => (
              <div className="space-y-1 px-1.5 text-xs">
                <div className="flex items-center justify-between gap-2 px-2 py-1">
                  <span className="text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                    {t("grid.exportScope")}
                  </span>
                  <select
                    aria-label="Export scope"
                    value={exportScope}
                    onChange={(e) => setExportScope(e.target.value as "page" | "all")}
                    className="rounded border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-1.5 py-0.5 text-[10px]"
                  >
                    <option value="page">
                      {t("grid.exportScopePage", { count: rows.length })}
                    </option>
                    <option value="all" disabled={Boolean(meta.is_streaming)}>
                      {t("grid.exportScopeAll", { count: totalRows.toLocaleString() })}
                      {meta.is_streaming ? ` — ${t("grid.streaming")}` : ""}
                    </option>
                  </select>
                </div>

                <label className="flex cursor-pointer items-center justify-between gap-2 rounded-lg px-2 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]">
                  <span>{t("grid.safeCsvGuard")}</span>
                  <input
                    type="checkbox"
                    aria-label="CSV Formula Guard"
                    checked={csvFormulaGuard}
                    onChange={(e) => setCsvFormulaGuard(e.target.checked)}
                  />
                </label>

                <div className="border-t border-[var(--border-subtle)] pt-1">
                  {(
                    [
                      ["csv", t("grid.exportSafeCsv")],
                      ["xlsx", t("grid.exportXlsx")],
                      ["md", t("grid.exportMarkdown")],
                      ["json", t("grid.exportJson")],
                      ["ndjson", t("grid.exportNdjson")],
                      ["sql", t("grid.exportSql")],
                    ] as const
                  ).map(([fmt, label]) => (
                    <button
                      key={fmt}
                      type="button"
                      data-testid={`grid-export-${fmt}-btn`}
                      onClick={() => {
                        triggerExport(fmt);
                        close();
                      }}
                      className="flex w-full items-center justify-between rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                    >
                      <span>{label}</span>
                      <span className="font-mono text-[10px] text-[var(--text-muted)] uppercase">
                        .{fmt}
                      </span>
                    </button>
                  ))}
                </div>

                {onExportToFile && meta.session_id && (
                  <div className="border-t border-[var(--border-subtle)] pt-1">
                    <div className="px-2 py-0.5 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                      {t("grid.saveToFile")}
                    </div>
                    <div className="grid grid-cols-2 gap-1 px-1.5 py-1">
                      {(["csv", "json", "ndjson", "sql"] as const).map((fmt) => (
                        <button
                          key={fmt}
                          type="button"
                          disabled={Boolean(meta.is_streaming)}
                          title={meta.is_streaming ? t("grid.streamingExportDisabled") : undefined}
                          onClick={() => {
                            onExportToFile(
                              fmt,
                              `${tableName || "cairn-export"}.${fmt}`,
                              csvFormulaGuard,
                            );
                            close();
                          }}
                          className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-[10px] font-medium uppercase hover:bg-[var(--bg-hover)] disabled:cursor-not-allowed disabled:opacity-45"
                        >
                          {t("grid.saveExt", { ext: fmt })}
                        </button>
                      ))}
                    </div>
                  </div>
                )}

                {onExportSqlDump && (
                  <div className="border-t border-[var(--border-subtle)] pt-1">
                    <button
                      type="button"
                      onClick={() => {
                        onExportSqlDump();
                        close();
                      }}
                      className="flex w-full items-center rounded-lg px-2 py-1.5 font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)]"
                    >
                      {t("grid.exportSqlDump")}
                    </button>
                  </div>
                )}
              </div>
            )}
          </PopoverMenu>

          {totalRows > pageSize ? (
            <div className="hidden items-center gap-1 sm:flex">
              <input
                type="number"
                aria-label="Jump to row"
                min={1}
                max={totalRows}
                value={jumpRowDraft}
                onChange={(e) => setJumpRowDraft(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") handleJumpToRow();
                }}
                placeholder={t("grid.jumpToRowPlaceholder")}
                className="w-16 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[10px] tabular-nums"
              />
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
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
          >
            {t("grid.prev")}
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
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
          >
            {t("grid.next")}
          </button>
        </div>
      </div>

      {/* PK-less Table Safety Warning */}
      {pkResolution.isPkLessTable && !readOnly ? (
        <div className="border-b border-[var(--env-staging)]/35 bg-[var(--env-staging-soft)] px-3 py-1 text-[11px] text-[var(--text-primary)]">
          <span className="font-mono font-semibold">{tableName}</span> — {t("grid.noPkWarning")}
        </div>
      ) : null}

      {/* Inline BYOK AI Filter Bar (hidden when AI disabled or Air-Gapped) */}
      {aiEnabled && onAiFilterPrompt && aiFilterOpen ? (
        <form
          data-testid="grid-ai-filter-bar"
          onSubmit={(e) => {
            e.preventDefault();
            const clean = aiFilterDraft.trim();
            if (!clean) return;
            onAiFilterPrompt(clean);
          }}
          className="flex flex-wrap items-center gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs"
        >
          <span className="inline-flex shrink-0 items-center gap-1 text-[11px] font-medium text-[var(--accent)]">
            <IconSparkles size={11} />
            <span>{t("grid.aiFilter")}</span>
          </span>
          <input
            type="text"
            data-testid="grid-ai-filter-input"
            aria-label="AI filter prompt"
            value={aiFilterDraft}
            onChange={(e) => setAiFilterDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.preventDefault();
                setAiFilterOpen(false);
              }
            }}
            placeholder={t("grid.aiFilterPlaceholder")}
            className="min-w-[200px] flex-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
          />
          <button
            type="submit"
            data-testid="grid-ai-filter-submit"
            disabled={!aiFilterDraft.trim()}
            className="rounded-lg bg-[var(--accent-solid)] px-2.5 py-1 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-45"
          >
            {t("grid.aiFilterSubmit")}
          </button>
          <button
            type="button"
            aria-label="Close AI filter"
            onClick={() => setAiFilterOpen(false)}
            className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            <IconClose size={12} />
          </button>
        </form>
      ) : null}

      {/* AND/OR Multi-Condition Visual Filter & Sort Bar */}
      {visualBarOpen && onRunVisualSql ? (
        <div className="space-y-2 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2 text-xs">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-semibold text-[var(--text-primary)]">
              {t("grid.visualQueryBuilder")}
            </span>
            <div className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[10px]">
              {(["AND", "OR"] as const).map((comb) => (
                <button
                  key={comb}
                  type="button"
                  onClick={() => setVisualCombinator(comb)}
                  className={`rounded-md px-2 py-0.5 font-medium ${
                    visualCombinator === comb
                      ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                      : "text-[var(--text-muted)]"
                  }`}
                >
                  {comb === "AND" ? t("grid.matchAll") : t("grid.matchAny")}
                </button>
              ))}
            </div>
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
              className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
            >
              {t("grid.addFilter")}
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
              className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] hover:bg-[var(--bg-hover)]"
            >
              {t("grid.addSort")}
            </button>
            <button
              type="button"
              disabled={!visualSqlPreview}
              onClick={() => onRunVisualSql(visualSqlPreview)}
              className="ml-auto rounded-lg bg-[var(--accent-solid)] px-3 py-1 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
            >
              Run Visual Query
            </button>
          </div>

          {visualFilters.length > 0 ? (
            <div className="flex flex-wrap gap-1.5">
              {visualFilters.map((f) => (
                <div
                  key={f.id}
                  className="flex items-center gap-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1"
                >
                  <select
                    aria-label="Filter column"
                    value={f.column}
                    onChange={(e) =>
                      setVisualFilters((prev) =>
                        prev.map((x) => (x.id === f.id ? { ...x, column: e.target.value } : x)),
                      )
                    }
                    className="bg-transparent font-mono text-[11px]"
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
                    className="bg-transparent font-mono text-[11px] font-semibold text-[var(--accent)]"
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
                      placeholder={f.operator === "IN" ? "a, b, c" : "value"}
                      className="w-28 rounded border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-1.5 py-0.5 font-mono text-[11px]"
                    />
                  ) : null}
                  <button
                    type="button"
                    aria-label="Remove filter chip"
                    onClick={() => setVisualFilters((prev) => prev.filter((x) => x.id !== f.id))}
                    className="rounded p-0.5 text-[var(--env-prod)] hover:bg-[var(--env-prod-soft)]"
                  >
                    <IconClose size={11} />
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
                  className="flex items-center gap-1 rounded-lg border border-[var(--status-info)]/40 bg-[var(--bg-surface)] px-2 py-1"
                >
                  <select
                    aria-label="Sort column"
                    value={s.column}
                    onChange={(e) =>
                      setVisualSorts((prev) =>
                        prev.map((x) => (x.id === s.id ? { ...x, column: e.target.value } : x)),
                      )
                    }
                    className="bg-transparent font-mono text-[11px]"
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
                    className="font-mono text-[11px] font-semibold text-[var(--status-info)]"
                  >
                    {s.direction}
                  </button>
                  <button
                    type="button"
                    aria-label="Remove sort chip"
                    onClick={() => setVisualSorts((prev) => prev.filter((x) => x.id !== s.id))}
                    className="rounded p-0.5 text-[var(--env-prod)] hover:bg-[var(--env-prod-soft)]"
                  >
                    <IconClose size={11} />
                  </button>
                </div>
              ))}
            </div>
          ) : null}

          {visualSqlPreview ? (
            <div className="truncate rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 font-mono text-[11px] text-[var(--accent)]">
              {visualSqlPreview}
            </div>
          ) : null}
        </div>
      ) : null}

      {/* Column Statistics Panel */}
      {statsState ? (
        <div
          role="region"
          aria-label="Column Statistics"
          className="border-b border-[var(--accent)]/35 bg-[var(--bg-canvas)] px-4 py-2.5 text-xs"
        >
          <div className="mb-2 flex items-center justify-between">
            <span className="font-mono font-semibold text-[var(--accent)]">
              Column Statistics: {columns[statsState.colIdx]?.name} (
              {columns[statsState.colIdx]?.typeLabel})
            </span>
            <button
              type="button"
              onClick={() => {
                statsReqSeqRef.current += 1;
                setStatsState(null);
              }}
              className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
            >
              {t("common.close")}
            </button>
          </div>
          {statsState.error ? (
            <div
              role="alert"
              className="mb-2 rounded-lg border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-2.5 py-1.5 font-mono text-[11px]"
            >
              Backend stats error ({statsState.error}) — showing loaded page statistics below.
            </div>
          ) : null}
          {statsState.loading ? (
            <p className="text-[var(--text-muted)]">Computing column statistics…</p>
          ) : statsState.stats ? (
            <div className="grid gap-3 md:grid-cols-2">
              <div className="grid grid-cols-3 gap-2 font-mono text-[11px] tabular-nums">
                <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2">
                  <div className="text-[10px] text-[var(--text-muted)]">Rows</div>
                  <div className="font-semibold">{statsState.stats.totalRows.toLocaleString()}</div>
                </div>
                <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2">
                  <div className="text-[10px] text-[var(--text-muted)]">Nulls</div>
                  <div className="font-semibold">
                    {statsState.stats.nullCount.toLocaleString()} (
                    {statsState.stats.totalRows > 0
                      ? `${((statsState.stats.nullCount / statsState.stats.totalRows) * 100).toFixed(1)}%`
                      : "0%"}
                    )
                  </div>
                </div>
                <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2">
                  <div className="text-[10px] text-[var(--text-muted)]">Distinct</div>
                  <div className="font-semibold">
                    {statsState.stats.distinctIsExact ? "" : "~"}
                    {statsState.stats.distinctCount.toLocaleString()}
                  </div>
                </div>
                {statsState.stats.minValue !== null && statsState.stats.minValue !== undefined ? (
                  <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2">
                    <div className="text-[10px] text-[var(--text-muted)]">Min</div>
                    <div className="truncate font-semibold" title={statsState.stats.minValue}>
                      {statsState.stats.minValue}
                    </div>
                  </div>
                ) : null}
                {statsState.stats.maxValue !== null && statsState.stats.maxValue !== undefined ? (
                  <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2">
                    <div className="text-[10px] text-[var(--text-muted)]">Max</div>
                    <div className="truncate font-semibold" title={statsState.stats.maxValue}>
                      {statsState.stats.maxValue}
                    </div>
                  </div>
                ) : null}
                {statsState.stats.numericMean !== null && statsState.stats.numericMean !== undefined ? (
                  <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2">
                    <div className="text-[10px] text-[var(--text-muted)]">Mean / σ</div>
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
                <div className="text-[10px] font-semibold uppercase text-[var(--text-muted)]">
                  Top Value Distribution
                </div>
                {statsState.stats.topValues.length === 0 ? (
                  <div className="text-[11px] text-[var(--text-muted)]">No non-null values.</div>
                ) : (
                  statsState.stats.topValues.map((bucket, idx) => {
                    const maxCount = statsState.stats?.topValues[0]?.count ?? 1;
                    const pct = Math.max(4, Math.round((bucket.count / Math.max(1, maxCount)) * 100));
                    return (
                      <div key={idx} className="flex items-center gap-2 font-mono text-[11px] tabular-nums">
                        <span className="w-28 truncate" title={bucket.value}>
                          {bucket.value}
                        </span>
                        <div className="h-2 flex-1 overflow-hidden rounded-full bg-[var(--bg-elevated)]">
                          <div
                            style={{ width: `${pct}%`, backgroundColor: "var(--accent)" }}
                            className="h-full rounded-full"
                          />
                        </div>
                        <span className="w-12 text-right text-[var(--text-muted)]">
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
        <div className="border-b border-[var(--accent)]/30 bg-[var(--accent-soft)] px-3 py-1 text-[11px] text-[var(--accent)]">
          {t("grid.loadingPage")}
        </div>
      ) : null}

      <div className="flex min-h-0 flex-1">
        {viewMode === "chart" ? (
          <ResultChartView
            columns={columns}
            rows={chartRows}
            title={tableName || undefined}
          />
        ) : transposed ? (
          /* Transposed View (Columns as rows, Loaded Rows as columns) */
          <div
            tabIndex={0}
            aria-label="Transposed results grid"
            onKeyDown={handleGridKeyDown}
            className="flex min-h-0 flex-1 flex-col overflow-auto font-mono text-xs focus:outline-none"
          >
            {visibleRowIndices.length > 50 ? (
              <div className="sticky left-0 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/70 px-3 py-1 font-sans text-[11px] text-[var(--text-muted)]">
                {t("grid.transposeTruncated", {
                  shown: 50,
                  total: visibleRowIndices.length.toLocaleString(),
                })}
              </div>
            ) : null}
            <table className="w-max min-w-full border-collapse">
              <thead className="sticky top-0 z-10 bg-[var(--bg-elevated)] text-left text-[11px]">
                <tr className="border-b border-[var(--border-subtle)]">
                  <th className="sticky left-0 z-20 w-48 border-r border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-2 font-semibold">
                    Column
                  </th>
                  {visibleRowIndices.slice(0, 50).map((origIdx) => (
                    <th
                      key={origIdx}
                      className="min-w-[160px] border-r border-[var(--border-subtle)] px-3 py-2 font-semibold tabular-nums text-[var(--text-secondary)]"
                    >
                      Row #{pageOffset + origIdx + 1}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {columns.map((col, colIdx) => (
                  <tr
                    key={colIdx}
                    className="border-b border-[var(--border-subtle)]/70 odd:bg-[var(--bg-zebra)]"
                  >
                    <td className="sticky left-0 z-10 border-r border-[var(--border-subtle)] bg-[var(--bg-elevated)]/90 px-3 py-2 font-semibold">
                      <div>{col.name}</div>
                      <div className="text-[10px] font-normal text-[var(--text-muted)]">
                        {col.typeLabel}
                      </div>
                    </td>
                    {visibleRowIndices.slice(0, 50).map((origIdx) => {
                      const absIdx = pageOffset + origIdx;
                      const rawRow = rows[origIdx] ?? [];
                      const ident = computeRowIdentity(rawRow, absIdx);
                      const staged = updates[`${ident.rowKey}::${col.name}`];
                      const val = staged ? staged.nextValue : (rawRow[colIdx] ?? null);
                      const isSel =
                        selectedCell?.absRowIndex === absIdx && selectedCell.colIdx === colIdx;
                      return (
                        <td
                          key={origIdx}
                          onClick={() =>
                            handleSelectCell(absIdx, currentPageIdx, origIdx, colIdx, false)
                          }
                          className={`max-w-[260px] cursor-pointer truncate border-r border-[var(--border-subtle)]/70 px-3 py-2 ${
                            isSel ? "ring-1 ring-inset ring-[var(--accent)]" : ""
                          } ${staged ? "bg-[var(--env-staging-soft)]" : ""}`}
                        >
                          {val === null ? (
                            <span className="rounded bg-[var(--bg-elevated)] px-1 text-[10px] italic text-[var(--text-muted)]">
                              NULL
                            </span>
                          ) : (
                            val
                          )}
                        </td>
                      );
                    })}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : (
          /* Standard Virtualized 60fps Spreadsheet Grid */
          <div
            ref={scrollRef}
            role="grid"
            tabIndex={0}
            aria-label="Query results grid"
            onKeyDown={handleGridKeyDown}
            className="min-h-0 flex-1 overflow-auto font-mono text-xs focus:outline-none"
          >
            <div
              role="row"
              style={{ width: `${totalWidth}px` }}
              className="sticky top-0 z-20 flex min-w-max border-b border-[var(--border-strong)] bg-[var(--bg-elevated)] text-[var(--text-secondary)]"
            >
              <div
                style={{ width: `${ROW_NUM_COL_WIDTH}px`, left: 0 }}
                className="sticky z-30 shrink-0 border-r border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 py-2 text-right font-semibold text-[var(--text-muted)]"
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

            {/* Staged Inserted Rows Preview */}
            {inserts.length > 0 ? (
              <div
                style={{ width: `${totalWidth}px` }}
                className="min-w-max border-b border-[var(--env-dev)]/40"
              >
                {inserts.map((ins, insIdx) => (
                  <div
                    key={ins.tempId}
                    className="flex items-center border-b border-[var(--env-dev)]/25 bg-[var(--env-dev-soft)]"
                  >
                    <div
                      style={{ width: `${ROW_NUM_COL_WIDTH}px`, left: 0 }}
                      className="sticky z-10 flex shrink-0 items-center justify-between border-r border-[var(--env-dev)]/30 bg-[var(--bg-surface)] px-1.5 py-1.5 text-[10px] font-semibold text-[var(--env-dev)]"
                    >
                      <button
                        type="button"
                        aria-label={`Remove staged insert ${insIdx + 1}`}
                        onClick={() => removeRowInsert(ins.tempId)}
                        className="rounded p-0.5 hover:bg-[var(--env-prod-soft)] hover:text-[var(--env-prod)]"
                      >
                        <IconClose size={11} />
                      </button>
                      <span>+NEW</span>
                    </div>
                    {(() => {
                      const renderInsertCell = (colIdx: number, isPinned: boolean) => {
                        const col = columns[colIdx];
                        if (!col) return null;
                        const width = effectiveColWidths[colIdx] ?? DEFAULT_COL_WIDTH;
                        const stickyLeft = isPinned ? pinnedLeftOffsets[colIdx] : undefined;
                        const val = ins.values[col.name] ?? null;
                        const isNull = val === null;
                        return (
                          <div
                            key={colIdx}
                            style={{
                              width: `${width}px`,
                              ...(stickyLeft !== undefined ? { left: `${stickyLeft}px` } : {}),
                            }}
                            className={`flex shrink-0 items-center gap-1 border-r border-[var(--env-dev)]/25 px-1.5 py-1 ${
                              isPinned ? "sticky z-10 bg-[var(--bg-surface)]" : ""
                            }`}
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
                              className="min-w-0 flex-1 rounded border border-[var(--border-strong)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[11px] text-[var(--text-primary)] placeholder:italic placeholder:text-[var(--text-muted)] disabled:opacity-50"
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
                                  ? "bg-[var(--bg-elevated)] text-[var(--text-primary)]"
                                  : "border border-[var(--border-subtle)] text-[var(--text-muted)]"
                              }`}
                            >
                              NULL
                            </button>
                          </div>
                        );
                      };
                      return (
                        <>
                          {pinnedColIndices.map((colIdx) => renderInsertCell(colIdx, true))}
                          {unpinnedLeftSpacerPx > 0 ? (
                            <div
                              style={{ width: `${unpinnedLeftSpacerPx}px` }}
                              className="shrink-0"
                            />
                          ) : null}
                          {visibleUnpinnedColIndices.map((colIdx) =>
                            renderInsertCell(colIdx, false),
                          )}
                          {unpinnedRightSpacerPx > 0 ? (
                            <div
                              style={{ width: `${unpinnedRightSpacerPx}px` }}
                              className="shrink-0"
                            />
                          ) : null}
                        </>
                      );
                    })()}
                  </div>
                ))}
              </div>
            ) : null}

            {/* Virtualized Rows */}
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
                        visRowIndex={vRow.index}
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
                        multiSelectedCols={multiSelectedByRow?.get(absIdx)}
                        canJumpFk={canJumpFk}
                        fkByColName={fkByColName}
                        reverseFksByColName={reverseFksByColName}
                        onCellClick={handleCellClick}
                        onSelectCell={handleSelectCell}
                        onJumpFk={handleJumpFk}
                        onJumpReverseFk={handleJumpReverseFk}
                        onToggleDeleteRow={handleToggleDeleteRow}
                        onInspectRow={handleInspectRow}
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
                      visRowIndex={vRow.index}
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
                      multiSelectedCols={multiSelectedByRow?.get(absIdx)}
                      canJumpFk={canJumpFk}
                      fkByColName={fkByColName}
                      reverseFksByColName={reverseFksByColName}
                      onCellClick={handleCellClick}
                      onSelectCell={handleSelectCell}
                      onJumpFk={handleJumpFk}
                      onJumpReverseFk={handleJumpReverseFk}
                      onToggleDeleteRow={handleToggleDeleteRow}
                      onInspectRow={handleInspectRow}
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
                      visRowIndex={visIdx}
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
                      multiSelectedCols={multiSelectedByRow?.get(absIdx)}
                      canJumpFk={canJumpFk}
                      fkByColName={fkByColName}
                      reverseFksByColName={reverseFksByColName}
                      onCellClick={handleCellClick}
                      onSelectCell={handleSelectCell}
                      onJumpFk={handleJumpFk}
                      onJumpReverseFk={handleJumpReverseFk}
                      onToggleDeleteRow={handleToggleDeleteRow}
                      onInspectRow={handleInspectRow}
                    />
                  );
                })}
              </div>
            ) : (
              <div className="p-8 text-center text-xs text-[var(--text-muted)]">
                {quickFilter.trim()
                  ? t("grid.noMatchingRows")
                  : t("grid.emptyResultSet")}
              </div>
            )}
          </div>
        )}

        {/* Resizable Cell & Vertical Row Form Inspector */}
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
              className="w-1.5 cursor-col-resize bg-[var(--border-subtle)] transition-colors hover:bg-[var(--accent)]/60"
            />
            <aside
              aria-label="Cell Inspector"
              style={{ width: `${inspectorWidthPx}px` }}
              className="flex shrink-0 flex-col border-l border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3 font-mono text-xs"
            >
              {/* Inspector Mode Switcher (Cell | Row Form) + Quick Look + Close */}
              <div className="mb-2 flex items-center justify-between gap-2">
                <div className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[10px]">
                  <button
                    type="button"
                    onClick={() => setInspectorMode("cell")}
                    className={`rounded-md px-2 py-0.5 font-sans font-medium ${
                      inspectorMode === "cell"
                        ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                        : "text-[var(--text-secondary)]"
                    }`}
                  >
                    {t("grid.inspectorCell")}
                  </button>
                  <button
                    type="button"
                    onClick={() => setInspectorMode("row_form")}
                    className={`rounded-md px-2 py-0.5 font-sans font-medium ${
                      inspectorMode === "row_form"
                        ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                        : "text-[var(--text-secondary)]"
                    }`}
                  >
                    {t("grid.inspectorRowForm")}
                  </button>
                </div>

                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    title={`${t("grid.quickLook")} (Space)`}
                    aria-label="Quick Look cell"
                    onClick={() => setQuickLookOpen(true)}
                    className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  >
                    <IconView size={12} />
                  </button>
                  <button
                    type="button"
                    onClick={() => setSelectedCell(null)}
                    className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-sans text-[10px] hover:bg-[var(--bg-hover)]"
                  >
                    {t("common.close")}
                  </button>
                </div>
              </div>

              {inspectorMode === "row_form" && selectedRowRaw ? (
                /* Vertical Row Form View */
                <div className="flex min-h-0 flex-1 flex-col">
                  <div className="mb-2 flex items-center justify-between border-b border-[var(--border-subtle)] pb-1.5 font-sans text-[11px]">
                    <span className="font-semibold text-[var(--text-primary)]">
                      Row #{selectedCell.absRowIndex + 1}
                    </span>
                    <div className="flex items-center gap-1">
                      <button
                        type="button"
                        onClick={() => stepSelectedRow(-1)}
                        className="rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                      >
                        ↑ {t("grid.prevRow")}
                      </button>
                      <button
                        type="button"
                        onClick={() => stepSelectedRow(1)}
                        className="rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] hover:bg-[var(--bg-hover)]"
                      >
                        ↓ {t("grid.nextRow")}
                      </button>
                    </div>
                  </div>

                  <div className="min-h-0 flex-1 space-y-2 overflow-y-auto pr-1">
                    {columns.map((col, idx) => {
                      const orig = selectedRowRaw[idx] ?? null;
                      const staged = updates[`${selectedCell.rowKey}::${col.name}`];
                      const val = staged ? staged.nextValue : orig;
                      const isBinary = Boolean(
                        selectedRowPage?.rawBinaryCells?.[`${selectedCell.rowInPage}:${idx}`],
                      );
                      const isNull = val === null;
                      return (
                        <div
                          key={idx}
                          className={`rounded-lg border p-2 ${
                            staged
                              ? "border-[var(--env-staging)]/50 bg-[var(--env-staging-soft)]/50"
                              : "border-[var(--border-subtle)] bg-[var(--bg-surface)]"
                          }`}
                        >
                          <div className="mb-1 flex items-center justify-between gap-1">
                            <span className="truncate font-semibold text-[var(--text-primary)]">
                              {col.name}
                              <span className="ml-1.5 font-normal text-[10px] text-[var(--text-muted)]">
                                {col.typeLabel}
                              </span>
                            </span>
                            {!readOnly && !isBinary && (
                              <label className="inline-flex cursor-pointer items-center gap-1 font-sans text-[10px] text-[var(--text-secondary)]">
                                <input
                                  type="checkbox"
                                  checked={isNull}
                                  onChange={(e) =>
                                    stageCellEdit({
                                      rowKey: selectedCell.rowKey,
                                      pkColumn: selectedCell.pkColumn,
                                      pkValue: selectedCell.pkValue,
                                      ...(selectedCell.pkValues
                                        ? { pkValues: selectedCell.pkValues }
                                        : {}),
                                      column: col.name,
                                      originalValue: orig,
                                      nextValue: e.target.checked ? null : "",
                                    })
                                  }
                                />
                                NULL
                              </label>
                            )}
                          </div>
                          {isBinary ? (
                            <div className="rounded bg-[var(--bg-canvas)] px-2 py-1 text-[10px] text-[var(--text-muted)]">
                              Binary blob (read-only) — switch to Cell HEX tab to inspect.
                            </div>
                          ) : (
                            <input
                              type="text"
                              disabled={readOnly || isNull}
                              value={isNull ? "" : val}
                              placeholder={isNull ? "NULL" : ""}
                              onChange={(e) =>
                                stageCellEdit({
                                  rowKey: selectedCell.rowKey,
                                  pkColumn: selectedCell.pkColumn,
                                  pkValue: selectedCell.pkValue,
                                  ...(selectedCell.pkValues
                                    ? { pkValues: selectedCell.pkValues }
                                    : {}),
                                  column: col.name,
                                  originalValue: orig,
                                  nextValue: e.target.value,
                                })
                              }
                              className="w-full rounded border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-[11px] text-[var(--text-primary)] disabled:opacity-50"
                            />
                          )}
                        </div>
                      );
                    })}
                  </div>
                </div>
              ) : (
                /* Single Cell Inspector */
                <>
                  <div className="mb-2 min-w-0">
                    <div className="truncate font-semibold text-[var(--accent)]">
                      {selectedCell.colName}
                    </div>
                    <div className="text-[10px] text-[var(--text-muted)]">
                      {selectedCell.colType} · Row #{selectedCell.absRowIndex + 1}
                    </div>
                  </div>

                  <div className="mb-2 flex flex-wrap items-center justify-between gap-1">
                    <div className="flex items-center gap-0.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[10px]">
                      {(["formatted", "raw", "hex"] as const).map((tabKey) => (
                        <button
                          key={tabKey}
                          type="button"
                          onClick={() => setInspectorTab(tabKey)}
                          className={`rounded-md px-1.5 py-0.5 capitalize ${
                            inspectorTab === tabKey
                              ? "bg-[var(--accent-soft)] font-semibold text-[var(--accent)]"
                              : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                          }`}
                        >
                          {tabKey === "hex" ? "HEX" : tabKey}
                        </button>
                      ))}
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
                        className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-sans text-[10px] hover:bg-[var(--bg-hover)]"
                      >
                        {t("grid.copyCell")}
                      </button>
                      <button
                        type="button"
                        onClick={() => {
                          const page = getPageByIndex(selectedCell.pageIndex);
                          const row = page?.rows[selectedCell.rowInPage] ?? [];
                          const eff = getEffectiveRowCells(row, selectedCell.absRowIndex);
                          const obj = buildRowJsonObject(columns, eff);
                          copyToClipboard(JSON.stringify(obj, null, 2), "row JSON");
                        }}
                        className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-sans text-[10px] hover:bg-[var(--bg-hover)]"
                      >
                        {t("grid.copyRow")}
                      </button>
                    </div>
                  </div>

                  <pre className="min-h-24 flex-1 overflow-auto whitespace-pre-wrap break-all rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2.5 text-[11px] text-[var(--text-primary)]">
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
                    selectedCell.rawBytes ? (
                      <div className="mt-2.5 border-t border-[var(--border-subtle)] pt-2 font-sans text-[11px] text-[var(--text-muted)]">
                        {t("grid.binaryReadOnlyHint")}
                      </div>
                    ) : (
                      <div className="mt-2.5 space-y-1.5 border-t border-[var(--border-subtle)] pt-2">
                        <div className="flex items-center justify-between font-sans">
                          <label className="text-[10px] font-medium uppercase text-[var(--text-muted)]">
                            {t("grid.stageCellEdit")}
                          </label>
                          <label className="flex cursor-pointer items-center gap-1 text-[10px] text-[var(--text-secondary)]">
                            <input
                              type="checkbox"
                              aria-label="Set cell to NULL"
                              checked={draftIsNull}
                              onChange={(e) => setDraftIsNull(e.target.checked)}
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
                          placeholder={draftIsNull ? "NULL" : "Enter value…"}
                          onChange={(e) => setDraftEdit(e.target.value)}
                          className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1.5 text-xs text-[var(--text-primary)] disabled:opacity-50"
                        />
                        <div className="flex gap-1.5 font-sans">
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
                                ...(selectedCell.pkValues
                                  ? { pkValues: selectedCell.pkValues }
                                  : {}),
                                column: selectedCell.colName,
                                originalValue: orig,
                                nextValue: nextVal,
                              });
                            }}
                            className="flex-1 rounded-lg bg-[var(--accent-solid)] px-2 py-1.5 text-xs font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
                          >
                            {t("grid.stageChange")}
                          </button>
                          {selectedStaged ? (
                            <button
                              type="button"
                              onClick={() =>
                                revertCellEdit(selectedCell.rowKey, selectedCell.colName)
                              }
                              className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs hover:bg-[var(--bg-hover)]"
                            >
                              {t("grid.revert")}
                            </button>
                          ) : null}
                        </div>
                      </div>
                    )
                  ) : null}
                </>
              )}
            </aside>
          </div>
        ) : null}
      </div>

      {/* Progressive-Disclosure Live Multi-Cell Selection Aggregation Bar (>= 2 cells) */}
      {selectionStats && viewMode === "table" ? (
        <div
          data-testid="grid-selection-stats"
          role="status"
          aria-live="polite"
          className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/85 px-3 py-1 text-[11px] text-[var(--text-secondary)]"
        >
          <div className="flex flex-wrap items-center gap-3 font-mono tabular-nums">
            <span>
              {t("grid.statsCount")}{" "}
              <strong className="font-semibold text-[var(--text-primary)]">
                {selectionStats.count.toLocaleString("en-US")}
              </strong>
            </span>
            {selectionStats.nullCount > 0 ? (
              <span>
                {t("grid.statsNulls")}{" "}
                <strong className="font-semibold text-[var(--text-primary)]">
                  {selectionStats.nullCount.toLocaleString("en-US")}
                </strong>
              </span>
            ) : null}
            <span>
              {t("grid.statsDistinct")}{" "}
              <strong className="font-semibold text-[var(--text-primary)]">
                {selectionStats.distinctCount.toLocaleString("en-US")}
              </strong>
            </span>
            {selectionStats.numericCount > 0 &&
            selectionStats.sum !== null &&
            selectionStats.avg !== null &&
            selectionStats.min !== null &&
            selectionStats.max !== null ? (
              <>
                <span className="border-l border-[var(--border-subtle)] pl-3">
                  {t("grid.statsSum")}{" "}
                  <strong className="font-semibold text-[var(--accent)]">
                    {formatAggregateNumber(selectionStats.sum)}
                  </strong>
                </span>
                <span>
                  {t("grid.statsAvg")}{" "}
                  <strong className="font-semibold text-[var(--text-primary)]">
                    {formatAggregateNumber(selectionStats.avg)}
                  </strong>
                </span>
                <span>
                  {t("grid.statsMin")}{" "}
                  <strong className="font-semibold text-[var(--text-primary)]">
                    {formatAggregateNumber(selectionStats.min)}
                  </strong>
                </span>
                <span>
                  {t("grid.statsMax")}{" "}
                  <strong className="font-semibold text-[var(--text-primary)]">
                    {formatAggregateNumber(selectionStats.max)}
                  </strong>
                </span>
              </>
            ) : null}
          </div>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              data-testid="grid-copy-stats-btn"
              onClick={() => copyToClipboard(selectionStats.formattedSummary, "selection stats")}
              className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[10px] font-medium text-[var(--text-primary)] transition hover:bg-[var(--bg-hover)]"
            >
              <IconCopy size={10} />
              <span>{t("grid.copyStats")}</span>
            </button>
            <button
              type="button"
              aria-label="Clear cell selection"
              onClick={() => {
                setMultiSelectedCells(new Map());
                setSelectionAnchor(null);
              }}
              className="rounded-md p-0.5 text-[var(--text-muted)] transition hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              <IconClose size={11} />
            </button>
          </div>
        </div>
      ) : null}

      {/* Single Record Vertical Inspector Drawer */}
      {recordDrawerOpen && selectedCell && selectedRowRaw ? (
        (() => {
          const effRow = getEffectiveRowCells(selectedRowRaw, selectedCell.absRowIndex);
          const rawBinaryByCol: Record<number, Uint8Array> = {};
          if (selectedRowPage?.rawBinaryCells) {
            for (let cIdx = 0; cIdx < columns.length; cIdx += 1) {
              const bytes = selectedRowPage.rawBinaryCells[`${selectedCell.rowInPage}:${cIdx}`];
              if (bytes) {
                rawBinaryByCol[cIdx] = bytes;
              }
            }
          }
          const curVisIdx = continuousMode
            ? selectedCell.absRowIndex
            : visibleRowIndices.indexOf(selectedCell.rowInPage);
          const maxVisIdx = continuousMode ? totalRows - 1 : visibleRowIndices.length - 1;
          return (
            <RecordInspectorDrawer
              open={recordDrawerOpen}
              onClose={() => setRecordDrawerOpen(false)}
              columns={columns}
              rowValues={effRow}
              rawBinaryByCol={rawBinaryByCol}
              rowIndex={selectedCell.absRowIndex}
              totalRows={totalRows}
              tableName={tableName}
              engine={engine}
              spannerDialect={spannerDialect}
              canPrev={curVisIdx > 0}
              canNext={curVisIdx >= 0 && curVisIdx < maxVisIdx}
              onPrevRow={() => stepSelectedRow(-1)}
              onNextRow={() => stepSelectedRow(1)}
              onCopy={(kind) => {
                useToastStore
                  .getState()
                  .pushToast(
                    kind === "json"
                      ? "Copied row as JSON"
                      : kind === "insert"
                        ? "Copied row as INSERT SQL"
                        : "Copied value",
                    "info",
                    2000,
                  );
              }}
            />
          );
        })()
      ) : null}

      {/* Quick Look Modal (Spacebar) */}
      <ModalShell
        open={quickLookOpen && Boolean(selectedCell)}
        onClose={() => setQuickLookOpen(false)}
        title={selectedCell ? `${selectedCell.colName} (${selectedCell.colType})` : t("grid.quickLook")}
        subtitle={selectedCell ? `Row #${selectedCell.absRowIndex + 1} · ${tableName}` : undefined}
        maxWidthClass="max-w-2xl"
        ariaLabel="Quick Look"
        headerRight={
          <button
            type="button"
            onClick={() =>
              copyToClipboard(
                selectedCell?.rawBytes
                  ? bytesToHexString(selectedCell.rawBytes)
                  : (selectedCellLiveValue ?? "NULL"),
                "cell value",
              )
            }
            className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
          >
            <IconCopy size={12} />
            {t("common.copy")}
          </button>
        }
      >
        <pre className="p-4 font-mono text-xs whitespace-pre-wrap break-all text-[var(--text-primary)]">
          {selectedCell?.rawBytes
            ? formatFullHexDump(selectedCell.rawBytes)
            : (prettyJson ?? selectedCellLiveValue ?? "NULL")}
        </pre>
      </ModalShell>
    </div>
  );
}
