import { useVirtualizer } from "@tanstack/react-virtual";
import { memo, useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../../i18n";
import type { CollectionMeta, EngineId, EnvironmentTag } from "../../ipc/tauriClient";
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
import { getEngineMeta } from "../../utils/engineCatalog";

export interface DocumentViewerProps {
  engine?: EngineId | undefined;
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
  onFixWithAi?: (() => void) | undefined;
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
          <span className="text-[var(--status-info)]">&quot;{label}&quot;: </span>
        ) : null}
        <span className="italic text-[var(--text-muted)]">null</span>
      </div>
    );
  }

  if (typeof value === "string") {
    return (
      <div style={{ paddingLeft: `${depth * 14}px` }} className="leading-5">
        {label !== undefined ? (
          <span className="text-[var(--status-info)]">&quot;{label}&quot;: </span>
        ) : null}
        <span className="text-[var(--env-dev)]">&quot;{value}&quot;</span>
      </div>
    );
  }

  if (typeof value === "number" || typeof value === "boolean") {
    return (
      <div style={{ paddingLeft: `${depth * 14}px` }} className="leading-5">
        {label !== undefined ? (
          <span className="text-[var(--status-info)]">&quot;{label}&quot;: </span>
        ) : null}
        <span className="text-[var(--env-staging)]">{String(value)}</span>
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
            <span className="text-[var(--status-info)]">&quot;{label}&quot;: </span>
          ) : null}
          <span className="rounded bg-[var(--tag-plum)]/15 px-1 text-[var(--tag-plum)]">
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
          className="flex w-full items-center gap-1 text-left leading-5 hover:bg-[var(--bg-hover)]"
        >
          <span className="text-[10px] text-[var(--text-muted)]">{expanded ? "▾" : "▸"}</span>
          {label !== undefined ? (
            <span className="text-[var(--status-info)]">&quot;{label}&quot;: </span>
          ) : null}
          <span className="text-[var(--text-muted)]">
            {expanded ? "{" : `{ ${entries.length} ${entries.length === 1 ? "field" : "fields"} }`}
          </span>
        </button>
        {expanded ? (
          <div>
            {entries.map(([k, v]) => (
              <JsonTreeBranch key={k} label={k} value={v} depth={depth + 1} />
            ))}
            <div style={{ paddingLeft: `${depth * 14}px` }} className="text-[var(--text-muted)]">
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
          className="flex w-full items-center gap-1 text-left leading-5 hover:bg-[var(--bg-hover)]"
        >
          <span className="text-[10px] text-[var(--text-muted)]">{expanded ? "▾" : "▸"}</span>
          {label !== undefined ? (
            <span className="text-[var(--status-info)]">&quot;{label}&quot;: </span>
          ) : null}
          <span className="text-[var(--text-muted)]">
            {expanded ? "[" : `[ ${value.length} items ]`}
          </span>
        </button>
        {expanded ? (
          <div>
            {value.map((item, idx) => (
              <JsonTreeBranch key={idx} label={String(idx)} value={item} depth={depth + 1} />
            ))}
            <div style={{ paddingLeft: `${depth * 14}px` }} className="text-[var(--text-muted)]">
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
  engine = "mongo_db",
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
  onFixWithAi,
}: DocumentViewerProps) {
  const { t } = useI18n();
  const engineLabel = getEngineMeta(engine).label;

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

  // P1 Production CONFIRMATION_REQUIRED fix: when pendingConfirmation becomes active,
  // close Insert/Edit/Delete sub-modals immediately so the inline banner is visible & actionable.
  useEffect(() => {
    if (pendingConfirmation) {
      setInsertOpen(false);
      setEditingDoc(null);
      setDeletingFilter(null);
    }
  }, [pendingConfirmation]);

  // Perf: only flatten documents when Flatten Table view is active.
  const flatTable = useMemo(
    () => (viewMode === "table" ? flattenDocuments(documents) : EMPTY_FLAT),
    [viewMode, documents],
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
    const idFilter = extractDocumentIdFilter(doc, engine);

    return (
      <div className="border-b border-[var(--border-subtle)] px-3 py-2">
        <div className="mb-1 flex items-center justify-between text-[10px] text-[var(--text-muted)]">
          <span>Document #{pageWindow.offset + idx + 1}</span>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => copyJson(JSON.stringify(doc, null, 2))}
              className="rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {t("common.copy")}
            </button>
            {!readOnly && idFilter && onReplaceDocument ? (
              <button
                type="button"
                onClick={() => {
                  const pretty = JSON.stringify(doc, null, 2);
                  setEditingDoc({
                    filterJson: idFilter,
                    originalText: pretty,
                    draftText: pretty,
                  });
                }}
                className="rounded border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-1.5 py-0.5 text-[var(--env-staging)] hover:opacity-90"
              >
                {t("doc.edit")}
              </button>
            ) : null}
            {!readOnly && idFilter && onDeleteDocument ? (
              <button
                type="button"
                onClick={() => setDeletingFilter(idFilter)}
                className="rounded border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-1.5 py-0.5 text-[var(--env-prod)] hover:opacity-90"
              >
                {t("doc.delete")}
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
    <div className="flex min-h-0 flex-1 bg-[var(--bg-canvas)] text-[var(--text-primary)]">
      {/* Collections Sidebar */}
      <aside className="w-60 shrink-0 overflow-auto border-r border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3 text-xs">
        <div className="mb-2 flex items-center justify-between">
          <h2 className="font-semibold uppercase tracking-wider text-[var(--text-muted)]">
            {t("doc.collections")}
          </h2>
          {onRefreshCollections ? (
            <button
              type="button"
              disabled={!connected || isLoading}
              onClick={() => onRefreshCollections(database || undefined)}
              className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-1.5 py-0.5 text-[10px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
            >
              {t("doc.refresh")}
            </button>
          ) : null}
        </div>

        {!connected ? (
          <p className="text-[var(--text-muted)]">
            Connect to {engineLabel} to browse collections.
          </p>
        ) : collections.length === 0 ? (
          <p className="text-[var(--text-muted)]">No collections discovered.</p>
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
                    className={`flex w-full items-center justify-between rounded-md px-2 py-1 text-left font-mono transition ${
                      isSelected
                        ? "bg-[var(--accent-soft)] font-semibold text-[var(--accent)]"
                        : "text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                    }`}
                  >
                    <span className="truncate">
                      {c.database}.{c.name}
                    </span>
                    {c.estimated_document_count !== null ? (
                      <span className="ml-1 shrink-0 tabular-nums text-[10px] text-[var(--text-muted)]">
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
              ? "border-[var(--env-prod)]/50 bg-[var(--env-prod-soft)]"
              : "border-[var(--border-subtle)] bg-[var(--bg-surface)]"
          }`}
        >
          <div className="flex flex-wrap items-center gap-2">
            {/* Find vs Aggregation Pipeline Toggle */}
            <div className="flex items-center gap-0.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5">
              <button
                type="button"
                onClick={() => onModeChange?.("find")}
                className={`rounded-md px-2 py-0.5 text-[11px] font-medium transition ${
                  mode === "find"
                    ? "bg-[var(--accent-solid)] text-[var(--accent-fg)]"
                    : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                }`}
              >
                {t("doc.find")}
              </button>
              <button
                type="button"
                onClick={() => onModeChange?.("aggregate")}
                className={`rounded-md px-2 py-0.5 text-[11px] font-medium transition ${
                  mode === "aggregate"
                    ? "bg-[var(--accent-solid)] text-[var(--accent-fg)]"
                    : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                }`}
              >
                {t("doc.aggregate")}
              </button>
            </div>

            <input
              type="text"
              aria-label="Document database"
              list="cairn-doc-databases"
              value={database}
              onChange={(e) => {
                const nextDb = e.target.value;
                onDatabaseChange?.(nextDb);
                if (connected && databases.includes(nextDb) && onRefreshCollections) {
                  onRefreshCollections(nextDb);
                }
              }}
              placeholder="Database"
              className="w-28 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
            />
            <datalist id="cairn-doc-databases">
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
              className="w-36 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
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
                  className={`min-w-44 flex-1 rounded-md border bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)] ${
                    filterValidation.valid
                      ? "border-[var(--border-strong)]"
                      : "border-[var(--env-prod)]"
                  }`}
                />
                <input
                  type="text"
                  aria-label="Projection JSON"
                  value={projectionJson}
                  onChange={(e) => onProjectionChange?.(e.target.value)}
                  placeholder="Projection (optional)"
                  className="w-32 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                />
                <input
                  type="text"
                  aria-label="Sort JSON"
                  value={sortJson}
                  onChange={(e) => onSortChange?.(e.target.value)}
                  placeholder="Sort (optional)"
                  className="w-28 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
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
                  className="w-20 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)]"
                />
                <button
                  type="button"
                  disabled={!connected || isLoading || !collection.trim() || !filterValidation.valid}
                  onClick={() => onRunFind?.()}
                  className="rounded-lg bg-[var(--accent-solid)] px-3 py-1 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
                >
                  {isLoading ? t("editor.running") : t("doc.runFind")}
                </button>
              </>
            ) : (
              <button
                type="button"
                disabled={
                  !connected || isLoading || !collection.trim() || !pipelineValidation.valid
                }
                onClick={() => onRunAggregate?.(false)}
                className="rounded-lg bg-[var(--accent-solid)] px-3 py-1 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
              >
                {isLoading ? t("editor.running") : t("doc.runPipeline")}
              </button>
            )}

            {isLoading && onCancel ? (
              <button
                type="button"
                onClick={onCancel}
                className="rounded-lg border border-[var(--env-prod)]/60 bg-[var(--env-prod-soft)] px-2.5 py-1 font-medium text-[var(--env-prod)] hover:opacity-90"
              >
                {t("conn.cancel")}
              </button>
            ) : null}

            <div className="ml-auto flex items-center gap-1.5">
              {!readOnly && onOpenImport ? (
                <button
                  type="button"
                  disabled={!connected || !collection.trim()}
                  onClick={onOpenImport}
                  className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
                >
                  {t("schema.import")}
                </button>
              ) : null}
              {!readOnly && onInsertDocument ? (
                <button
                  type="button"
                  disabled={!connected || !collection.trim()}
                  onClick={() => setInsertOpen(true)}
                  className="rounded-lg border border-[var(--accent)]/50 bg-[var(--accent-soft)] px-2.5 py-1 font-medium text-[var(--accent)] hover:opacity-90 disabled:opacity-40"
                >
                  {t("doc.insertDoc")}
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
                className={`w-full rounded-md border bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] ${
                  pipelineValidation.valid
                    ? "border-[var(--border-strong)]"
                    : "border-[var(--env-prod)]"
                }`}
              />
              {!pipelineValidation.valid ? (
                <p className="font-mono text-[11px] text-[var(--env-prod)]">
                  Invalid JSON Pipeline: {pipelineValidation.error}
                </p>
              ) : null}
            </div>
          ) : !filterValidation.valid ? (
            <p className="font-mono text-[11px] text-[var(--env-prod)]">
              Invalid Filter JSON: {filterValidation.error}
            </p>
          ) : null}
        </div>

        {/* Status, Export & View Toggle Bar */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-3 py-1.5 text-xs">
          <span className="font-mono tabular-nums text-[var(--text-secondary)]">
            {engineLabel} Extended JSON — {totalItems.toLocaleString()} documents
            {elapsedMs !== null ? ` (${elapsedMs} ms)` : ""}
          </span>
          <div className="flex flex-wrap items-center gap-2">
            {onExport && documents.length > 0 ? (
              <div className="flex items-center gap-1 border-r border-[var(--border-subtle)] pr-2">
                <select
                  aria-label="Document export scope"
                  value={exportScope}
                  onChange={(e) => setExportScope(e.target.value as "page" | "all")}
                  className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1 py-0.5 text-[10px] text-[var(--text-secondary)]"
                >
                  <option value="page">Page ({documents.length})</option>
                  <option value="all">All ({totalItems.toLocaleString()})</option>
                </select>
                {(["json", "ndjson", "csv"] as const).map((fmt) => (
                  <button
                    key={fmt}
                    type="button"
                    onClick={() => onExport(fmt, exportScope, csvFormulaGuard)}
                    className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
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
                    className="rounded-md border border-[var(--accent)]/50 bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--accent)] hover:opacity-90"
                  >
                    Save File
                  </button>
                ) : null}
                <label className="ml-1 flex cursor-pointer items-center gap-1 text-[10px] text-[var(--text-muted)]">
                  <input
                    type="checkbox"
                    aria-label="Document CSV Formula Guard"
                    checked={csvFormulaGuard}
                    onChange={(e) => setCsvFormulaGuard(e.target.checked)}
                    className="h-3 w-3 accent-[var(--accent-solid)]"
                  />
                  <span>Safe CSV</span>
                </label>
              </div>
            ) : null}

            <div className="flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5">
              <button
                type="button"
                onClick={() => setViewMode("tree")}
                className={`rounded-md px-2 py-0.5 transition ${
                  viewMode === "tree"
                    ? "bg-[var(--accent-solid)] text-[var(--accent-fg)]"
                    : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                }`}
              >
                {t("doc.treeView")}
              </button>
              <button
                type="button"
                onClick={() => setViewMode("table")}
                className={`rounded-md px-2 py-0.5 transition ${
                  viewMode === "table"
                    ? "bg-[var(--accent-solid)] text-[var(--accent-fg)]"
                    : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                }`}
              >
                {t("doc.tableView")}
              </button>
            </div>
          </div>
        </div>

        {/* Backend Policy Confirmation Banner (P0 guardrail — never auto-bypassed) */}
        {pendingConfirmation ? (
          <div className="flex items-center justify-between gap-3 border-b border-[var(--env-staging)]/50 bg-[var(--env-staging-soft)] px-4 py-2 text-xs text-[var(--text-primary)]">
            <span className="truncate font-mono text-[var(--env-staging)]">
              {pendingConfirmation.reason} ({pendingConfirmation.kind})
            </span>
            <div className="flex shrink-0 items-center gap-2">
              <button
                type="button"
                onClick={() => onDismissConfirmation?.()}
                className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
              >
                {t("conn.cancel")}
              </button>
              <button
                type="button"
                onClick={() => onConfirmPendingAction?.()}
                className="rounded-lg bg-[var(--env-staging)] px-2.5 py-1 font-semibold text-white hover:opacity-90"
              >
                {t("common.confirmExecute")}
              </button>
            </div>
          </div>
        ) : null}

        {errorMessage ? (
          <div className="flex items-center justify-between gap-2 border-b border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-4 py-2 font-mono text-xs text-[var(--env-prod)]">
            <span className="break-all">{errorMessage}</span>
            <div className="flex shrink-0 items-center gap-1.5">
              {onFixWithAi ? (
                <button
                  type="button"
                  onClick={onFixWithAi}
                  className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-0.5 font-sans text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                >
                  {t("ai.fixWithAi")}
                </button>
              ) : null}
              {onClearError ? (
                <button
                  type="button"
                  aria-label="Dismiss error"
                  onClick={onClearError}
                  className="shrink-0 rounded px-1.5 py-0.5 hover:bg-[var(--env-prod)]/20"
                >
                  ✕
                </button>
              ) : null}
            </div>
          </div>
        ) : null}

        {/* Delete Confirmation Banner */}
        {deletingFilter ? (
          <div className="flex items-center justify-between gap-3 border-b border-[var(--env-prod)]/50 bg-[var(--env-prod-soft)] px-4 py-2 text-xs text-[var(--env-prod)]">
            <span className="truncate font-mono">
              {isProd ? "[PRODUCTION] " : ""}Delete document matching {deletingFilter}?
            </span>
            <div className="flex shrink-0 items-center gap-2">
              <button
                type="button"
                onClick={() => setDeletingFilter(null)}
                className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
              >
                {t("conn.cancel")}
              </button>
              <button
                type="button"
                onClick={() => {
                  const target = deletingFilter;
                  setDeletingFilter(null);
                  // P0 fix: always pass confirmedDangerous = false initially so PreExecutionPolicy runs cleanly.
                  void onDeleteDocument?.(target, false);
                }}
                className="rounded-lg bg-[var(--env-prod)] px-2.5 py-1 font-semibold text-white hover:opacity-90"
              >
                Confirm Delete
              </button>
            </div>
          </div>
        ) : null}

        {/* Virtualized Document Viewport */}
        <div
          ref={scrollRef}
          className="min-h-0 flex-1 overflow-auto bg-[var(--bg-surface)] font-mono text-xs"
        >
          {documents.length === 0 ? (
            <div className="flex h-full items-center justify-center p-4 font-sans text-[var(--text-muted)]">
              {connected
                ? `Select a collection and click ${t("doc.runFind")} to inspect ${engineLabel} documents.`
                : `Connect to ${engineLabel} to query documents.`}
            </div>
          ) : viewMode === "table" ? (
            <>
              <div
                style={{ width: `${totalTableWidth}px` }}
                className="sticky top-0 z-10 flex min-w-max border-b border-[var(--border-strong)] bg-[var(--bg-elevated)] font-semibold text-[var(--text-secondary)]"
              >
                {flatTable.columns.map((col, idx) => (
                  <div
                    key={idx}
                    style={{ width: `${FLAT_COL_WIDTH_PX}px` }}
                    className="shrink-0 truncate border-r border-[var(--border-subtle)] px-2.5 py-1.5"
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
                        className="flex border-b border-[var(--border-subtle)] hover:bg-[var(--bg-hover)]"
                      >
                        {flatTable.columns.map((_col, idx) => (
                          <div
                            key={idx}
                            style={{ width: `${FLAT_COL_WIDTH_PX}px` }}
                            className="shrink-0 truncate border-r border-[var(--border-subtle)] px-2.5 py-1 text-[var(--text-primary)]"
                          >
                            {row[idx] ?? <span className="italic text-[var(--text-muted)]">null</span>}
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
                      className="flex border-b border-[var(--border-subtle)] hover:bg-[var(--bg-hover)]"
                    >
                      {flatTable.columns.map((_col, idx) => (
                        <div
                          key={idx}
                          style={{ width: `${FLAT_COL_WIDTH_PX}px` }}
                          className="shrink-0 truncate border-r border-[var(--border-subtle)] px-2.5 py-1 text-[var(--text-primary)]"
                        >
                          {row[idx] ?? <span className="italic text-[var(--text-muted)]">null</span>}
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
        <div className="flex items-center justify-between border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-3 py-1.5 text-xs text-[var(--text-secondary)]">
          <span className="font-mono tabular-nums">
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
              className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-0.5 text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
            >
              {t("grid.prev")}
            </button>
            <button
              type="button"
              disabled={!canNext || isLoading}
              onClick={() => onPageChange?.(pageWindow.offset + pageSize)}
              className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-0.5 text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
            >
              {t("grid.next")}
            </button>
          </div>
        </div>
      </div>

      {/* Insert Document Modal */}
      {insertOpen ? (
        <div
          role="dialog"
          aria-modal="true"
          aria-label={`Insert ${engineLabel} Document`}
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-6 backdrop-blur-[2px]"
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
            style={{ boxShadow: "var(--shadow-modal)" }}
            className="flex w-full max-w-xl flex-col overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-4 py-3">
              <h3 className="text-sm font-semibold text-[var(--text-primary)]">
                Insert Document into {database}.{collection}
              </h3>
              <button
                type="button"
                onClick={() => setInsertOpen(false)}
                className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                {t("common.close")}
              </button>
            </div>
            <div className="space-y-2 p-4">
              <textarea
                aria-label="New Document JSON"
                rows={10}
                value={insertDraft}
                onChange={(e) => setInsertDraft(e.target.value)}
                className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2 font-mono text-xs text-[var(--text-primary)]"
              />
              {insertValidation && !insertValidation.valid ? (
                <p className="font-mono text-[11px] text-[var(--env-prod)]">
                  {insertValidation.error}
                </p>
              ) : null}
            </div>
            <div className="flex items-center justify-between border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/50 px-4 py-3 text-xs">
              {isProd ? (
                <span className="font-semibold text-[var(--env-prod)]">
                  Production write policy active (confirmation required)
                </span>
              ) : (
                <span />
              )}
              <button
                type="button"
                disabled={!insertValidation?.valid}
                onClick={() => {
                  // P0/P1 fix: always pass confirmedDangerous = false initially so PreExecutionPolicy runs,
                  // and close the modal even when ok === false so pendingConfirmation/error banners are visible.
                  void Promise.resolve(onInsertDocument?.(insertDraft, false)).then(() => {
                    setInsertOpen(false);
                  });
                }}
                className="rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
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
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-6 backdrop-blur-[2px]"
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
            style={{ boxShadow: "var(--shadow-modal)" }}
            className="flex max-h-[85vh] w-full max-w-3xl flex-col overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-4 py-3">
              <h3 className="truncate font-mono text-sm font-semibold text-[var(--text-primary)]">
                Edit Document ({editingDoc.filterJson})
              </h3>
              <button
                type="button"
                onClick={() => setEditingDoc(null)}
                className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                {t("common.close")}
              </button>
            </div>
            <div className="grid min-h-0 flex-1 gap-3 overflow-auto p-4 md:grid-cols-2">
              <div className="flex flex-col space-y-1">
                <span className="text-[11px] font-semibold uppercase text-[var(--text-muted)]">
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
                  className="flex-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2 font-mono text-xs text-[var(--text-primary)]"
                />
                {editValidation && !editValidation.valid ? (
                  <p className="font-mono text-[11px] text-[var(--env-prod)]">
                    {editValidation.error}
                  </p>
                ) : null}
              </div>
              <div className="flex flex-col space-y-1">
                <span className="text-[11px] font-semibold uppercase text-[var(--text-muted)]">
                  JSON Diff Preview
                </span>
                <pre className="max-h-80 flex-1 overflow-auto rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2 font-mono text-[11px] text-[var(--text-primary)]">
                  {editDiffLines.map((line, i) => (
                    <div
                      key={i}
                      className={
                        line.kind === "add"
                          ? "bg-[var(--env-dev-soft)] text-[var(--env-dev)]"
                          : line.kind === "remove"
                            ? "bg-[var(--env-prod-soft)] text-[var(--env-prod)]"
                            : "text-[var(--text-secondary)]"
                      }
                    >
                      {line.kind === "add" ? "+ " : line.kind === "remove" ? "- " : "  "}
                      {line.text}
                    </div>
                  ))}
                </pre>
              </div>
            </div>
            <div className="flex items-center justify-between border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/50 px-4 py-3 text-xs">
              {isProd ? (
                <span className="font-semibold text-[var(--env-prod)]">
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
                  // P0/P1 fix: always pass confirmedDangerous = false initially so PreExecutionPolicy runs,
                  // and close the modal even when ok === false so pendingConfirmation/error banners are visible.
                  void Promise.resolve(
                    onReplaceDocument?.(target.filterJson, target.draftText, false),
                  ).then(() => {
                    setEditingDoc(null);
                  });
                }}
                className="rounded-lg bg-[var(--env-staging)] px-3 py-1.5 font-semibold text-white hover:opacity-90 disabled:opacity-40"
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
