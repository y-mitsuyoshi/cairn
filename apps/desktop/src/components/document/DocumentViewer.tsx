import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useEffect, useMemo, useRef, useState } from "react";

import type { CollectionMeta, EnvironmentTag } from "../../ipc/tauriClient";
import type { DocumentQueryMode, PendingDocConfirmation } from "../../store/sessionStore";
import { useToastStore } from "../../store/toastStore";
import {
  type FlattenedDocumentTable,
  computeBoundedPageWindow,
  computeJsonDiffLines,
  extractDocumentIdFilter,
  flattenDocuments,
  formatExtendedJsonLeaf,
  isExtendedJsonWrapper,
  validateJsonText,
} from "../../utils/documentUtils";

export interface DocumentViewerProps {
  collections?: CollectionMeta[] | undefined;
  databases?: string[] | undefined;
  mode?: DocumentQueryMode | undefined;
  database?: string | undefined;
  collection?: string | undefined;
  filterJson?: string | undefined;
  projectionJson?: string | undefined;
  sortJson?: string | undefined;
  pipelineJson?: string | undefined;
  limit?: number | undefined;
  documents: Record<string, unknown>[];
  totalItems: number;
  pageOffset?: number | undefined;
  pageSize?: number | undefined;
  elapsedMs?: number | null | undefined;
  connected?: boolean | undefined;
  readOnly?: boolean | undefined;
  environment?: EnvironmentTag | undefined;
  isLoading?: boolean | undefined;
  errorMessage?: string | null | undefined;
  pendingConfirmation?: PendingDocConfirmation | null | undefined;
  onModeChange?: ((mode: DocumentQueryMode) => void) | undefined;
  onDatabaseChange?: ((db: string) => void) | undefined;
  onCollectionChange?: ((col: string) => void) | undefined;
  onSelectCollection?: ((db: string, col: string) => void) | undefined;
  onFilterChange?: ((filterJson: string) => void) | undefined;
  onProjectionChange?: ((projectionJson: string) => void) | undefined;
  onSortChange?: ((sortJson: string) => void) | undefined;
  onPipelineChange?: ((pipelineJson: string) => void) | undefined;
  onLimitChange?: ((limit: number) => void) | undefined;
  onRefreshCollections?: ((databaseOverride?: string) => void) | undefined;
  onRunFind?: (() => void) | undefined;
  onRunAggregate?: ((confirmedDangerous?: boolean) => void) | undefined;
  onCancel?: (() => void) | undefined;
  onInsertDocument?:
    | ((documentJson: string, confirmedDangerous?: boolean) => Promise<boolean> | void)
    | undefined;
  onReplaceDocument?:
    | ((
        filterJson: string,
        replacementJson: string,
        confirmedDangerous?: boolean,
      ) => Promise<boolean> | void)
    | undefined;
  onDeleteDocument?:
    | ((filterJson: string, confirmedDangerous?: boolean) => Promise<boolean> | void)
    | undefined;
  onConfirmPendingAction?: (() => void) | undefined;
  onDismissConfirmation?: (() => void) | undefined;
  onPageChange?: ((offset: number) => void) | undefined;
  onExport?:
    | ((
        format: "json" | "ndjson" | "csv",
        scope: "page" | "all",
        csvFormulaGuard?: boolean,
      ) => void)
    | undefined;
  onExportToFile?:
    | ((format: "json" | "ndjson" | "csv", fileName: string, csvFormulaGuard?: boolean) => void)
    | undefined;
  onOpenImport?: (() => void) | undefined;
  onClearError?: (() => void) | undefined;
}

const EMPTY_FLAT: FlattenedDocumentTable = { columns: [], rows: [] };
const FLAT_COL_WIDTH_PX = 192;

function trapModalTab(e: React.KeyboardEvent<HTMLDivElement>, container: HTMLElement | null): void {
  if (e.key !== "Tab" || !container) return;
  const focusables = container.querySelectorAll<HTMLElement>(
    'input:not([disabled]), textarea:not([disabled]), select:not([disabled]), button:not([disabled]), [tabindex]:not([tabindex="-1"])',
  );
  if (focusables.length === 0) return;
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

const JsonTreeBranch = memo(function JsonTreeBranch({
  label,
  value,
  depth,
}: {
  label?: string;
  value: unknown;
  depth: number;
}) {
  const [expanded, setExpanded] = useState(depth < 2);

  if (value === null || value === undefined) {
    return (
      <div style={{ paddingLeft: `${depth * 14}px` }} className="leading-5">
        {label !== undefined ? (
          <span className="text-sky-700 dark:text-sky-300">&quot;{label}&quot;: </span>
        ) : null}
        <span className="italic text-slate-500">null</span>
      </div>
    );
  }

  if (typeof value === "string") {
    return (
      <div style={{ paddingLeft: `${depth * 14}px` }} className="leading-5">
        {label !== undefined ? (
          <span className="text-sky-700 dark:text-sky-300">&quot;{label}&quot;: </span>
        ) : null}
        <span className="text-emerald-700 dark:text-emerald-300">&quot;{value}&quot;</span>
      </div>
    );
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return (
      <div style={{ paddingLeft: `${depth * 14}px` }} className="leading-5">
        {label !== undefined ? (
          <span className="text-sky-700 dark:text-sky-300">&quot;{label}&quot;: </span>
        ) : null}
        <span className="text-amber-700 dark:text-amber-300">{String(value)}</span>
      </div>
    );
  }

  if (typeof value === "object" && !Array.isArray(value)) {
    const obj = value as Record<string, unknown>;
    if (isExtendedJsonWrapper(obj)) {
      const formatted = formatExtendedJsonLeaf(obj) ?? JSON.stringify(obj);
      return (
        <div style={{ paddingLeft: `${depth * 14}px` }} className="leading-5">
          {label !== undefined ? (
            <span className="text-sky-700 dark:text-sky-300">&quot;{label}&quot;: </span>
          ) : null}
          <span className="rounded bg-violet-500/15 px-1 text-violet-700 dark:text-violet-300">
            {formatted}
          </span>
        </div>
      );
    }

    const entries = Object.entries(obj);
    return (
      <div>
        <button
          type="button"
          onClick={() => setExpanded((prev) => !prev)}
          style={{ paddingLeft: `${depth * 14}px` }}
          className="flex w-full items-center gap-1 text-left leading-5 hover:bg-slate-200/60 dark:hover:bg-slate-800/60"
        >
          <span className="text-[10px] text-slate-500">{expanded ? "▾" : "▸"}</span>
          {label !== undefined ? (
            <span className="text-sky-700 dark:text-sky-300">&quot;{label}&quot;: </span>
          ) : null}
          <span className="text-slate-500">
            {expanded ? "{" : `{ ${entries.length} ${entries.length === 1 ? "field" : "fields"} }`}
          </span>
        </button>
        {expanded ? (
          <div>
            {entries.map(([k, v]) => (
              <JsonTreeBranch key={k} label={k} value={v} depth={depth + 1} />
            ))}
            <div style={{ paddingLeft: `${depth * 14}px` }} className="text-slate-500">
              {"}"}
            </div>
          </div>
        ) : null}
      </div>
    );
  }

  if (Array.isArray(value)) {
    return (
      <div>
        <button
          type="button"
          onClick={() => setExpanded((prev) => !prev)}
          style={{ paddingLeft: `${depth * 14}px` }}
          className="flex w-full items-center gap-1 text-left leading-5 hover:bg-slate-200/60 dark:hover:bg-slate-800/60"
        >
          <span className="text-[10px] text-slate-500">{expanded ? "▾" : "▸"}</span>
          {label !== undefined ? (
            <span className="text-sky-700 dark:text-sky-300">&quot;{label}&quot;: </span>
          ) : null}
          <span className="text-slate-500">
            {expanded ? "[" : `[ ${value.length} items ]`}
          </span>
        </button>
        {expanded ? (
          <div>
            {value.map((item, idx) => (
              <JsonTreeBranch key={idx} label={String(idx)} value={item} depth={depth + 1} />
            ))}
            <div style={{ paddingLeft: `${depth * 14}px` }} className="text-slate-500">
              ]
            </div>
          </div>
        ) : null}
      </div>
    );
  }

  return null;
});

export function DocumentViewer({
  collections = [],
  databases = [],
  mode = "find",
  database = "",
  collection = "",
  filterJson = "{}",
  projectionJson = "",
  sortJson = "",
  pipelineJson = '[\n  { "$match": {} }\n]',
  limit = 100,
  documents,
  totalItems,
  pageOffset = 0,
  pageSize = 200,
  elapsedMs = null,
  connected = false,
  readOnly = false,
  environment = "development",
  isLoading = false,
  errorMessage = null,
  pendingConfirmation = null,
  onModeChange,
  onDatabaseChange,
  onCollectionChange,
  onSelectCollection,
  onFilterChange,
  onProjectionChange,
  onSortChange,
  onPipelineChange,
  onLimitChange,
  onRefreshCollections,
  onRunFind,
  onRunAggregate,
  onCancel,
  onInsertDocument,
  onReplaceDocument,
  onDeleteDocument,
  onConfirmPendingAction,
  onDismissConfirmation,
  onPageChange,
  onExport,
  onExportToFile,
  onOpenImport,
  onClearError,
}: DocumentViewerProps) {
  const [viewMode, setViewMode] = useState<"tree" | "table">("tree");
  const [exportScope, setExportScope] = useState<"page" | "all">("page");
  // Security (M7): CSV formula guard defaults to ON
  const [csvFormulaGuard, setCsvFormulaGuard] = useState(true);
  const [insertOpen, setInsertOpen] = useState(false);
  const [insertDraft, setInsertDraft] = useState('{\n  "name": ""\n}');
  const [editingDoc, setEditingDoc] = useState<{
    filterJson: string;
    originalText: string;
    draftText: string;
  } | null>(null);
  const [deletingFilter, setDeletingFilter] = useState<string | null>(null);

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const insertDialogRef = useRef<HTMLDivElement | null>(null);
  const editDialogRef = useRef<HTMLDivElement | null>(null);

  const isProd = environment === "production";

  // Perf: only flatten documents when Flatten Table view is active.
  const flatTable = useMemo(
    () => (viewMode === "table" ? flattenDocuments(documents) : EMPTY_FLAT),
    [viewMode, documents],
  );

  const formattedDocs = useMemo(
    () => documents.map((d) => JSON.stringify(d, null, 2)),
    [documents],
  );

  const itemCount = viewMode === "tree" ? documents.length : flatTable.rows.length;

  const rowVirtualizer = useVirtualizer({
    count: itemCount,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => (viewMode === "tree" ? 132 : 28),
    overscan: 6,
  });

  useEffect(() => {
    rowVirtualizer.measure();
  }, [viewMode, documents, rowVirtualizer]);

  useEffect(() => {
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
    }
  }, [pageOffset]);

  const filterValidation = useMemo(
    () => validateJsonText(filterJson || "{}", false),
    [filterJson],
  );
  const pipelineValidation = useMemo(
    () => validateJsonText(pipelineJson || "[]", true),
    [pipelineJson],
  );
  const editValidation = useMemo(
    () => (editingDoc ? validateJsonText(editingDoc.draftText, false) : null),
    [editingDoc],
  );
  const editDiffLines = useMemo(
    () =>
      editingDoc ? computeJsonDiffLines(editingDoc.originalText, editingDoc.draftText) : [],
    [editingDoc],
  );
  const insertValidation = useMemo(
    () => (insertOpen ? validateJsonText(insertDraft, false) : null),
    [insertOpen, insertDraft],
  );

  const virtualItems = rowVirtualizer.getVirtualItems();
  const pageWindow = computeBoundedPageWindow(totalItems, pageOffset, pageSize);
  const canPrev = pageWindow.offset > 0;
  const canNext = pageWindow.offset + documents.length < totalItems;
  const totalTableWidth = Math.max(flatTable.columns.length * FLAT_COL_WIDTH_PX, FLAT_COL_WIDTH_PX);

  const copyJson = (text: string) => {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(text).catch(() => undefined);
    }
    useToastStore.getState().pushToast("Copied document JSON", "info", 2000);
  };

  const renderDocCard = (doc: Record<string, unknown>, idx: number) => {
    const idFilter = extractDocumentIdFilter(doc);
    const pretty = formattedDocs[idx] ?? JSON.stringify(doc, null, 2);

    return (
      <div className="border-b border-slate-200 px-3 py-2 dark:border-slate-900">
        <div className="mb-1 flex items-center justify-between text-[10px] text-slate-500">
          <span>Document #{pageWindow.offset + idx + 1}</span>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => copyJson(pretty)}
              className="rounded border border-slate-300 px-1.5 py-0.5 text-slate-600 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              Copy
            </button>
            {!readOnly && idFilter && onReplaceDocument ? (
              <button
                type="button"
                onClick={() =>
                  setEditingDoc({
                    filterJson: idFilter,
                    originalText: pretty,
                    draftText: pretty,
                  })
                }
                className="rounded border border-amber-500/40 px-1.5 py-0.5 text-amber-700 hover:bg-amber-500/15 dark:text-amber-300"
              >
                Edit
              </button>
            ) : null}
            {!readOnly && idFilter && onDeleteDocument ? (
              <button
                type="button"
                onClick={() => setDeletingFilter(idFilter)}
                className="rounded border border-red-500/40 px-1.5 py-0.5 text-red-600 hover:bg-red-500/15 dark:text-red-300"
              >
                Delete
              </button>
            ) : null}
          </div>
        </div>
        <div className="text-[11px]">
          <JsonTreeBranch value={doc} depth={0} />
        </div>
      </div>
    );
  };

  return (
    <div className="flex min-h-0 flex-1">
      {/* Collections Sidebar */}
      <aside className="w-60 shrink-0 overflow-auto border-r border-slate-200 bg-slate-50 p-3 text-xs dark:border-slate-800 dark:bg-slate-900/50">
        <div className="mb-2 flex items-center justify-between">
          <h2 className="font-semibold uppercase tracking-wider text-slate-600 dark:text-slate-400">
            Collections
          </h2>
          {onRefreshCollections ? (
            <button
              type="button"
              disabled={!connected || isLoading}
              onClick={() => onRefreshCollections(database || undefined)}
              className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              Refresh
            </button>
          ) : null}
        </div>

        {!connected ? (
          <p className="text-slate-500">Connect to MongoDB to browse collections.</p>
        ) : collections.length === 0 ? (
          <p className="text-slate-500">No collections discovered.</p>
        ) : (
          <ul className="space-y-1">
            {collections.map((c) => {
              const isSelected = c.database === database && c.name === collection;
              return (
                <li key={`${c.database}.${c.name}`}>
                  <button
                    type="button"
                    onClick={() => {
                      if (onSelectCollection) {
                        onSelectCollection(c.database, c.name);
                      } else {
                        onDatabaseChange?.(c.database);
                        onCollectionChange?.(c.name);
                      }
                    }}
                    className={`flex w-full items-center justify-between rounded px-2 py-1 text-left font-mono ${
                      isSelected
                        ? "bg-emerald-600/20 text-emerald-900 dark:bg-emerald-600/25 dark:text-emerald-200"
                        : "text-slate-700 hover:bg-slate-200 dark:text-slate-300 dark:hover:bg-slate-800"
                    }`}
                  >
                    <span className="truncate">
                      {c.database}.{c.name}
                    </span>
                    {c.estimated_document_count !== null ? (
                      <span className="ml-1 shrink-0 text-[10px] text-slate-500">
                        {c.estimated_document_count}
                      </span>
                    ) : null}
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </aside>

      {/* Query Bar + Result Viewer */}
      <div className="flex min-w-0 flex-1 flex-col">
        <div
          className={`space-y-2 border-b px-3 py-2 text-xs ${
            isProd
              ? "border-red-500/50 bg-red-50/40 dark:bg-red-950/15"
              : "border-slate-200 bg-slate-100/60 dark:border-slate-800 dark:bg-slate-900/40"
          }`}
        >
          <div className="flex flex-wrap items-center gap-2">
            {/* Find vs Aggregation Pipeline Toggle */}
            <div className="flex items-center gap-0.5 rounded border border-slate-300 bg-white p-0.5 dark:border-slate-700 dark:bg-slate-950">
              <button
                type="button"
                onClick={() => onModeChange?.("find")}
                className={`rounded px-2 py-0.5 text-[11px] ${
                  mode === "find" ? "bg-emerald-600 text-white" : "text-slate-500 dark:text-slate-400"
                }`}
              >
                Find
              </button>
              <button
                type="button"
                onClick={() => onModeChange?.("aggregate")}
                className={`rounded px-2 py-0.5 text-[11px] ${
                  mode === "aggregate"
                    ? "bg-emerald-600 text-white"
                    : "text-slate-500 dark:text-slate-400"
                }`}
              >
                Aggregate
              </button>
            </div>

            <input
              type="text"
              aria-label="Document database"
              list="cairn-mongo-databases"
              value={database}
              onChange={(e) => {
                const nextDb = e.target.value;
                onDatabaseChange?.(nextDb);
                if (connected && databases.includes(nextDb) && onRefreshCollections) {
                  onRefreshCollections(nextDb);
                }
              }}
              placeholder="Database"
              className="w-28 rounded border border-slate-300 bg-white px-2 py-1 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
            />
            <datalist id="cairn-mongo-databases">
              {databases.map((db) => (
                <option key={db} value={db} />
              ))}
            </datalist>
            <input
              type="text"
              aria-label="Document collection"
              value={collection}
              onChange={(e) => onCollectionChange?.(e.target.value)}
              placeholder="Collection"
              className="w-36 rounded border border-slate-300 bg-white px-2 py-1 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
            />

            {mode === "find" ? (
              <>
                <input
                  type="text"
                  aria-label="Filter JSON"
                  value={filterJson}
                  onChange={(e) => onFilterChange?.(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      if (
                        connected &&
                        !isLoading &&
                        collection.trim() &&
                        filterValidation.valid
                      ) {
                        onRunFind?.();
                      }
                    }
                  }}
                  placeholder='Filter e.g. {"status":"active"}'
                  className={`min-w-44 flex-1 rounded border bg-white px-2 py-1 font-mono text-slate-900 dark:bg-slate-950 dark:text-slate-100 ${
                    filterValidation.valid
                      ? "border-slate-300 dark:border-slate-700"
                      : "border-red-500"
                  }`}
                />
                <input
                  type="text"
                  aria-label="Projection JSON"
                  value={projectionJson}
                  onChange={(e) => onProjectionChange?.(e.target.value)}
                  placeholder="Projection (optional)"
                  className="w-32 rounded border border-slate-300 bg-white px-2 py-1 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                />
                <input
                  type="text"
                  aria-label="Sort JSON"
                  value={sortJson}
                  onChange={(e) => onSortChange?.(e.target.value)}
                  placeholder="Sort (optional)"
                  className="w-28 rounded border border-slate-300 bg-white px-2 py-1 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                />
                <input
                  type="number"
                  aria-label="Document limit"
                  min={1}
                  value={limit}
                  onChange={(e) => {
                    const parsed = Number.parseInt(e.target.value, 10);
                    onLimitChange?.(Number.isFinite(parsed) && parsed > 0 ? parsed : 100);
                  }}
                  className="w-20 rounded border border-slate-300 bg-white px-2 py-1 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                />
                <button
                  type="button"
                  disabled={!connected || isLoading || !collection.trim() || !filterValidation.valid}
                  onClick={() => onRunFind?.()}
                  className="rounded bg-emerald-600 px-3 py-1 font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
                >
                  {isLoading ? "Running..." : "Run Find"}
                </button>
              </>
            ) : (
              <button
                type="button"
                disabled={
                  !connected || isLoading || !collection.trim() || !pipelineValidation.valid
                }
                onClick={() => onRunAggregate?.(false)}
                className="rounded bg-emerald-600 px-3 py-1 font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
              >
                {isLoading ? "Running..." : "Run Pipeline"}
              </button>
            )}

            {isLoading && onCancel ? (
              <button
                type="button"
                onClick={onCancel}
                className="rounded border border-red-500/60 bg-red-100 px-2.5 py-1 font-medium text-red-800 hover:bg-red-200 dark:bg-red-950/60 dark:text-red-200 dark:hover:bg-red-900/60"
              >
                Cancel
              </button>
            ) : null}

            <div className="ml-auto flex items-center gap-1.5">
              {!readOnly && onOpenImport ? (
                <button
                  type="button"
                  disabled={!connected || !collection.trim()}
                  onClick={onOpenImport}
                  className="rounded border border-slate-300 bg-white px-2 py-1 font-medium text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-200 dark:hover:bg-slate-800"
                >
                  Import
                </button>
              ) : null}
              {!readOnly && onInsertDocument ? (
                <button
                  type="button"
                  disabled={!connected || !collection.trim()}
                  onClick={() => setInsertOpen(true)}
                  className="rounded border border-emerald-600/50 bg-emerald-50 px-2.5 py-1 font-medium text-emerald-700 hover:bg-emerald-100 disabled:opacity-40 dark:bg-emerald-950/50 dark:text-emerald-200"
                >
                  + Insert Doc
                </button>
              ) : null}
            </div>
          </div>

          {mode === "aggregate" ? (
            <div className="space-y-1">
              <textarea
                aria-label="Aggregation Pipeline JSON"
                rows={4}
                value={pipelineJson}
                onChange={(e) => onPipelineChange?.(e.target.value)}
                onKeyDown={(e) => {
                  if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                    e.preventDefault();
                    if (connected && !isLoading && collection.trim() && pipelineValidation.valid) {
                      onRunAggregate?.(false);
                    }
                  }
                }}
                placeholder='[ { "$match": {} }, { "$limit": 50 } ]'
                className={`w-full rounded border bg-white px-2.5 py-1.5 font-mono text-xs text-slate-900 dark:bg-slate-950 dark:text-slate-100 ${
                  pipelineValidation.valid
                    ? "border-slate-300 dark:border-slate-700"
                    : "border-red-500"
                }`}
              />
              {!pipelineValidation.valid ? (
                <p className="font-mono text-[11px] text-red-600 dark:text-red-400">
                  Invalid JSON Pipeline: {pipelineValidation.error}
                </p>
              ) : null}
            </div>
          ) : !filterValidation.valid ? (
            <p className="font-mono text-[11px] text-red-600 dark:text-red-400">
              Invalid Filter JSON: {filterValidation.error}
            </p>
          ) : null}
        </div>

        {/* Status, Export & View Toggle Bar */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200 bg-slate-100/80 px-3 py-1.5 text-xs dark:border-slate-800 dark:bg-slate-900/60">
          <span className="font-mono text-slate-600 dark:text-slate-400">
            MongoDB Extended JSON — {totalItems.toLocaleString()} documents
            {elapsedMs !== null ? ` (${elapsedMs} ms)` : ""}
          </span>
          <div className="flex flex-wrap items-center gap-2">
            {onExport && documents.length > 0 ? (
              <div className="flex items-center gap-1 border-r border-slate-300 pr-2 dark:border-slate-800">
                <select
                  aria-label="Document export scope"
                  value={exportScope}
                  onChange={(e) => setExportScope(e.target.value as "page" | "all")}
                  className="rounded border border-slate-300 bg-white px-1 py-0.5 text-[10px] text-slate-700 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300"
                >
                  <option value="page">Page ({documents.length})</option>
                  <option value="all">All ({totalItems.toLocaleString()})</option>
                </select>
                {(["json", "ndjson", "csv"] as const).map((fmt) => (
                  <button
                    key={fmt}
                    type="button"
                    onClick={() => onExport(fmt, exportScope, csvFormulaGuard)}
                    className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] uppercase text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                  >
                    {fmt}
                  </button>
                ))}
                {onExportToFile ? (
                  <button
                    type="button"
                    onClick={() =>
                      onExportToFile(
                        "ndjson",
                        `${collection || "documents"}.ndjson`,
                        csvFormulaGuard,
                      )
                    }
                    className="rounded border border-emerald-600/50 bg-emerald-50 px-1.5 py-0.5 text-[10px] font-medium text-emerald-800 hover:bg-emerald-100 dark:bg-emerald-950/60 dark:text-emerald-200"
                  >
                    Save File
                  </button>
                ) : null}
                <label className="ml-1 flex cursor-pointer items-center gap-1 text-[10px] text-slate-500">
                  <input
                    type="checkbox"
                    aria-label="Document CSV Formula Guard"
                    checked={csvFormulaGuard}
                    onChange={(e) => setCsvFormulaGuard(e.target.checked)}
                    className="h-3 w-3 accent-emerald-500"
                  />
                  <span>Safe CSV</span>
                </label>
              </div>
            ) : null}

            <div className="flex items-center gap-1 rounded border border-slate-300 bg-white p-0.5 dark:border-slate-700 dark:bg-slate-950">
              <button
                type="button"
                onClick={() => setViewMode("tree")}
                className={`rounded px-2 py-0.5 ${
                  viewMode === "tree" ? "bg-emerald-600 text-white" : "text-slate-500 dark:text-slate-400"
                }`}
              >
                JSON Tree
              </button>
              <button
                type="button"
                onClick={() => setViewMode("table")}
                className={`rounded px-2 py-0.5 ${
                  viewMode === "table" ? "bg-emerald-600 text-white" : "text-slate-500 dark:text-slate-400"
                }`}
              >
                Flatten Table
              </button>
            </div>
          </div>
        </div>

        {/* Backend Policy Confirmation Banner (P0 guardrail — never auto-bypassed) */}
        {pendingConfirmation ? (
          <div className="flex items-center justify-between gap-3 border-b border-amber-500/50 bg-amber-50 px-4 py-2 text-xs text-amber-900 dark:bg-amber-950/40 dark:text-amber-200">
            <span className="truncate font-mono">
              {pendingConfirmation.reason} ({pendingConfirmation.kind})
            </span>
            <div className="flex shrink-0 items-center gap-2">
              <button
                type="button"
                onClick={() => onDismissConfirmation?.()}
                className="rounded border border-slate-400 px-2.5 py-1 text-slate-700 hover:bg-slate-200 dark:border-slate-600 dark:text-slate-200 dark:hover:bg-slate-800"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => onConfirmPendingAction?.()}
                className="rounded bg-amber-600 px-2.5 py-1 font-semibold text-white hover:bg-amber-500"
              >
                Confirm &amp; Execute
              </button>
            </div>
          </div>
        ) : null}

        {errorMessage ? (
          <div className="flex items-center justify-between gap-2 border-b border-red-500/40 bg-red-50 px-4 py-2 font-mono text-xs text-red-800 dark:bg-red-950/40 dark:text-red-200">
            <span className="break-all">{errorMessage}</span>
            {onClearError ? (
              <button
                type="button"
                aria-label="Dismiss error"
                onClick={onClearError}
                className="shrink-0 rounded px-1.5 py-0.5 hover:bg-red-500/20"
              >
                ✕
              </button>
            ) : null}
          </div>
        ) : null}

        {/* Delete Confirmation Banner */}
        {deletingFilter ? (
          <div className="flex items-center justify-between gap-3 border-b border-red-500/50 bg-red-100/80 px-4 py-2 text-xs text-red-900 dark:bg-red-950/50 dark:text-red-200">
            <span className="truncate font-mono">
              {isProd ? "[PRODUCTION] " : ""}Delete document matching {deletingFilter}?
            </span>
            <div className="flex shrink-0 items-center gap-2">
              <button
                type="button"
                onClick={() => setDeletingFilter(null)}
                className="rounded border border-slate-400 px-2.5 py-1 text-slate-700 hover:bg-slate-200 dark:border-slate-600 dark:text-slate-200 dark:hover:bg-slate-800"
              >
                Cancel
              </button>
              <button
                type="button"
                onClick={() => {
                  const target = deletingFilter;
                  setDeletingFilter(null);
                  // P0 fix: always pass confirmedDangerous = false initially so PreExecutionPolicy runs cleanly.
                  void onDeleteDocument?.(target, false);
                }}
                className="rounded bg-red-600 px-2.5 py-1 font-semibold text-white hover:bg-red-500"
              >
                Confirm Delete
              </button>
            </div>
          </div>
        ) : null}

        {/* Virtualized Document Viewport */}
        <div ref={scrollRef} className="min-h-0 flex-1 overflow-auto font-mono text-xs">
          {documents.length === 0 ? (
            <div className="flex h-full items-center justify-center p-4 text-slate-500">
              {connected
                ? "Select a collection and click Run Find to inspect Extended JSON documents."
                : "Connect to MongoDB to query documents."}
            </div>
          ) : viewMode === "table" ? (
            <>
              <div
                style={{ width: `${totalTableWidth}px` }}
                className="sticky top-0 z-10 flex min-w-max border-b border-slate-300 bg-slate-100 font-semibold text-slate-700 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300"
              >
                {flatTable.columns.map((col, idx) => (
                  <div
                    key={idx}
                    style={{ width: `${FLAT_COL_WIDTH_PX}px` }}
                    className="shrink-0 truncate border-r border-slate-200 px-2.5 py-1.5 dark:border-slate-800"
                  >
                    {col}
                  </div>
                ))}
              </div>
              {virtualItems.length > 0 ? (
                <div
                  style={{
                    height: `${rowVirtualizer.getTotalSize()}px`,
                    width: `${totalTableWidth}px`,
                    position: "relative",
                  }}
                  className="min-w-max"
                >
                  {virtualItems.map((vRow) => {
                    const row = flatTable.rows[vRow.index] ?? [];
                    return (
                      <div
                        key={vRow.key}
                        style={{
                          position: "absolute",
                          top: 0,
                          left: 0,
                          width: `${totalTableWidth}px`,
                          height: `${vRow.size}px`,
                          transform: `translateY(${vRow.start}px)`,
                        }}
                        className="flex border-b border-slate-200 hover:bg-slate-100 dark:border-slate-900 dark:hover:bg-slate-900/60"
                      >
                        {flatTable.columns.map((_col, idx) => (
                          <div
                            key={idx}
                            style={{ width: `${FLAT_COL_WIDTH_PX}px` }}
                            className="shrink-0 truncate border-r border-slate-200 px-2.5 py-1 text-slate-800 dark:border-slate-900 dark:text-slate-200"
                          >
                            {row[idx] ?? <span className="italic text-slate-500">null</span>}
                          </div>
                        ))}
                      </div>
                    );
                  })}
                </div>
              ) : (
                <div style={{ width: `${totalTableWidth}px` }} className="min-w-max">
                  {flatTable.rows.slice(0, 50).map((row, rowIdx) => (
                    <div
                      key={rowIdx}
                      style={{ width: `${totalTableWidth}px` }}
                      className="flex border-b border-slate-200 hover:bg-slate-100 dark:border-slate-900 dark:hover:bg-slate-900/60"
                    >
                      {flatTable.columns.map((_col, idx) => (
                        <div
                          key={idx}
                          style={{ width: `${FLAT_COL_WIDTH_PX}px` }}
                          className="shrink-0 truncate border-r border-slate-200 px-2.5 py-1 text-slate-800 dark:border-slate-900 dark:text-slate-200"
                        >
                          {row[idx] ?? <span className="italic text-slate-500">null</span>}
                        </div>
                      ))}
                    </div>
                  ))}
                </div>
              )}
            </>
          ) : virtualItems.length > 0 ? (
            <div
              style={{
                height: `${rowVirtualizer.getTotalSize()}px`,
                position: "relative",
              }}
            >
              {virtualItems.map((vRow) => {
                const doc = documents[vRow.index];
                if (!doc) return null;
                return (
                  <div
                    key={vRow.key}
                    data-index={vRow.index}
                    ref={rowVirtualizer.measureElement}
                    style={{
                      position: "absolute",
                      top: 0,
                      left: 0,
                      width: "100%",
                      transform: `translateY(${vRow.start}px)`,
                    }}
                  >
                    {renderDocCard(doc, vRow.index)}
                  </div>
                );
              })}
            </div>
          ) : (
            <div>
              {documents.slice(0, 50).map((doc, idx) => (
                <div key={idx}>{renderDocCard(doc, idx)}</div>
              ))}
            </div>
          )}
        </div>

        {/* Bounded NDJSON Pagination Footer */}
        <div className="flex items-center justify-between border-t border-slate-200 bg-slate-100/80 px-3 py-1.5 text-xs text-slate-600 dark:border-slate-800 dark:bg-slate-900/70 dark:text-slate-400">
          <span className="font-mono">
            {totalItems === 0
              ? "Showing 0 documents"
              : `Showing ${pageWindow.offset + 1}–${Math.min(
                  pageWindow.offset + documents.length,
                  totalItems,
                )} of ${totalItems.toLocaleString()} (Page ${pageWindow.currentPage} / ${pageWindow.totalPages})`}
          </span>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              disabled={!canPrev || isLoading}
              onClick={() => onPageChange?.(Math.max(0, pageWindow.offset - pageSize))}
              className="rounded border border-slate-300 bg-white px-2.5 py-0.5 text-slate-800 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-200 dark:hover:bg-slate-800"
            >
              Prev
            </button>
            <button
              type="button"
              disabled={!canNext || isLoading}
              onClick={() => onPageChange?.(pageWindow.offset + pageSize)}
              className="rounded border border-slate-300 bg-white px-2.5 py-0.5 text-slate-800 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-200 dark:hover:bg-slate-800"
            >
              Next
            </button>
          </div>
        </div>
      </div>

      {/* Insert Document Modal */}
      {insertOpen ? (
        <div
          role="dialog"
          aria-modal="true"
          aria-label="Insert MongoDB Document"
          className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/40 p-6 backdrop-blur-xs dark:bg-slate-950/75"
          onClick={() => setInsertOpen(false)}
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.preventDefault();
              setInsertOpen(false);
            } else {
              trapModalTab(e, insertDialogRef.current);
            }
          }}
        >
          <div
            ref={insertDialogRef}
            className="flex w-full max-w-xl flex-col overflow-hidden rounded-lg border border-slate-300 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between border-b border-slate-200 px-4 py-3 dark:border-slate-800">
              <h3 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                Insert Document into {database}.{collection}
              </h3>
              <button
                type="button"
                onClick={() => setInsertOpen(false)}
                className="rounded border border-slate-300 px-2 py-0.5 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
              >
                Close
              </button>
            </div>
            <div className="space-y-2 p-4">
              <textarea
                aria-label="New Document JSON"
                rows={10}
                value={insertDraft}
                onChange={(e) => setInsertDraft(e.target.value)}
                className="w-full rounded border border-slate-300 bg-slate-50 p-2 font-mono text-xs text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
              />
              {insertValidation && !insertValidation.valid ? (
                <p className="font-mono text-[11px] text-red-600 dark:text-red-400">
                  {insertValidation.error}
                </p>
              ) : null}
            </div>
            <div className="flex items-center justify-between border-t border-slate-200 px-4 py-3 text-xs dark:border-slate-800">
              {isProd ? (
                <span className="font-semibold text-red-600 dark:text-red-300">
                  Production write policy active (confirmation required)
                </span>
              ) : (
                <span />
              )}
              <button
                type="button"
                disabled={!insertValidation?.valid}
                onClick={() => {
                  // P0 fix: always pass confirmedDangerous = false initially so PreExecutionPolicy runs.
                  void Promise.resolve(onInsertDocument?.(insertDraft, false)).then((ok) => {
                    if (ok !== false) {
                      setInsertOpen(false);
                    }
                  });
                }}
                className="rounded bg-emerald-600 px-3 py-1.5 font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
              >
                Insert Document
              </button>
            </div>
          </div>
        </div>
      ) : null}

      {/* Edit Document + JSON Diff Modal */}
      {editingDoc ? (
        <div
          role="dialog"
          aria-modal="true"
          aria-label="Edit Document with JSON Diff"
          className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/40 p-6 backdrop-blur-xs dark:bg-slate-950/75"
          onClick={() => setEditingDoc(null)}
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.preventDefault();
              setEditingDoc(null);
            } else {
              trapModalTab(e, editDialogRef.current);
            }
          }}
        >
          <div
            ref={editDialogRef}
            className="flex max-h-[85vh] w-full max-w-3xl flex-col overflow-hidden rounded-lg border border-slate-300 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between border-b border-slate-200 px-4 py-3 dark:border-slate-800">
              <h3 className="font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
                Edit Document ({editingDoc.filterJson})
              </h3>
              <button
                type="button"
                onClick={() => setEditingDoc(null)}
                className="rounded border border-slate-300 px-2 py-0.5 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
              >
                Close
              </button>
            </div>
            <div className="grid min-h-0 flex-1 gap-3 overflow-auto p-4 md:grid-cols-2">
              <div className="flex flex-col space-y-1">
                <span className="text-[11px] font-semibold uppercase text-slate-500">
                  Edited Extended JSON
                </span>
                <textarea
                  aria-label="Edit Document JSON"
                  rows={14}
                  value={editingDoc.draftText}
                  onChange={(e) =>
                    setEditingDoc((prev) =>
                      prev ? { ...prev, draftText: e.target.value } : null,
                    )
                  }
                  className="flex-1 rounded border border-slate-300 bg-slate-50 p-2 font-mono text-xs text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                />
                {editValidation && !editValidation.valid ? (
                  <p className="font-mono text-[11px] text-red-600 dark:text-red-400">
                    {editValidation.error}
                  </p>
                ) : null}
              </div>
              <div className="flex flex-col space-y-1">
                <span className="text-[11px] font-semibold uppercase text-slate-500">
                  JSON Diff Preview
                </span>
                <pre className="max-h-80 flex-1 overflow-auto rounded border border-slate-300 bg-slate-100 p-2 font-mono text-[11px] text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-200">
                  {editDiffLines.map((line, i) => (
                    <div
                      key={i}
                      className={
                        line.kind === "add"
                          ? "bg-emerald-500/15 text-emerald-800 dark:bg-emerald-500/20 dark:text-emerald-300"
                          : line.kind === "remove"
                            ? "bg-red-500/15 text-red-800 dark:bg-red-500/20 dark:text-red-300"
                            : "text-slate-600 dark:text-slate-400"
                      }
                    >
                      {line.kind === "add" ? "+ " : line.kind === "remove" ? "- " : "  "}
                      {line.text}
                    </div>
                  ))}
                </pre>
              </div>
            </div>
            <div className="flex items-center justify-between border-t border-slate-200 px-4 py-3 text-xs dark:border-slate-800">
              {isProd ? (
                <span className="font-semibold text-red-600 dark:text-red-300">
                  Production write policy active (confirmation required)
                </span>
              ) : (
                <span />
              )}
              <button
                type="button"
                disabled={!editValidation?.valid}
                onClick={() => {
                  const target = editingDoc;
                  // P0 fix: always pass confirmedDangerous = false initially so PreExecutionPolicy runs.
                  void Promise.resolve(
                    onReplaceDocument?.(target.filterJson, target.draftText, false),
                  ).then((ok) => {
                    if (ok !== false) {
                      setEditingDoc(null);
                    }
                  });
                }}
                className="rounded bg-amber-600 px-3 py-1.5 font-semibold text-white hover:bg-amber-500 disabled:opacity-40"
              >
                Save Document
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}
