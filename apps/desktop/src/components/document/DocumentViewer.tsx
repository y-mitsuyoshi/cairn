import { useVirtualizer } from "@tanstack/react-virtual";
import { useMemo, useRef, useState } from "react";

import type { CollectionMeta } from "../../ipc/client";
import { computeBoundedPageWindow, flattenDocuments } from "../../utils/documentUtils";

export interface DocumentViewerProps {
  collections?: CollectionMeta[] | undefined;
  database?: string | undefined;
  collection?: string | undefined;
  filterJson?: string | undefined;
  projectionJson?: string | undefined;
  sortJson?: string | undefined;
  limit?: number | undefined;
  documents: Record<string, unknown>[];
  totalItems: number;
  pageOffset?: number | undefined;
  pageSize?: number | undefined;
  elapsedMs?: number | null | undefined;
  connected?: boolean | undefined;
  isLoading?: boolean | undefined;
  errorMessage?: string | null | undefined;
  onDatabaseChange?: ((db: string) => void) | undefined;
  onCollectionChange?: ((col: string) => void) | undefined;
  onSelectCollection?: ((db: string, col: string) => void) | undefined;
  onFilterChange?: ((filterJson: string) => void) | undefined;
  onProjectionChange?: ((projectionJson: string) => void) | undefined;
  onSortChange?: ((sortJson: string) => void) | undefined;
  onLimitChange?: ((limit: number) => void) | undefined;
  onRefreshCollections?: (() => void) | undefined;
  onRunFind?: (() => void) | undefined;
  onPageChange?: ((offset: number) => void) | undefined;
}

export function DocumentViewer({
  collections = [],
  database = "",
  collection = "",
  filterJson = "{}",
  projectionJson = "",
  sortJson = "",
  limit = 100,
  documents,
  totalItems,
  pageOffset = 0,
  pageSize = 200,
  elapsedMs = null,
  connected = false,
  isLoading = false,
  errorMessage = null,
  onDatabaseChange,
  onCollectionChange,
  onSelectCollection,
  onFilterChange,
  onProjectionChange,
  onSortChange,
  onLimitChange,
  onRefreshCollections,
  onRunFind,
  onPageChange,
}: DocumentViewerProps) {
  const [viewMode, setViewMode] = useState<"tree" | "table">("tree");
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const flatTable = useMemo(() => flattenDocuments(documents), [documents]);
  const itemCount = viewMode === "tree" ? documents.length : flatTable.rows.length;

  const rowVirtualizer = useVirtualizer({
    count: itemCount,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => (viewMode === "tree" ? 96 : 28),
    overscan: 8,
  });

  const virtualItems = rowVirtualizer.getVirtualItems();
  const pageWindow = computeBoundedPageWindow(totalItems, pageOffset, pageSize);
  const canPrev = pageWindow.offset > 0;
  const canNext = pageWindow.offset + documents.length < totalItems;

  return (
    <div className="flex min-h-0 flex-1">
      {/* Collections Sidebar */}
      <aside className="w-60 shrink-0 overflow-auto border-r border-slate-800 bg-slate-900/50 p-3 text-xs">
        <div className="mb-2 flex items-center justify-between">
          <h2 className="font-semibold uppercase tracking-wider text-slate-400">Collections</h2>
          {onRefreshCollections ? (
            <button
              type="button"
              disabled={!connected || isLoading}
              onClick={onRefreshCollections}
              className="rounded border border-slate-700 px-1.5 py-0.5 text-[10px] text-slate-300 hover:bg-slate-800 disabled:opacity-40"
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
                        ? "bg-emerald-600/25 text-emerald-200"
                        : "text-slate-300 hover:bg-slate-800"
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
        <div className="flex flex-wrap items-center gap-2 border-b border-slate-800 bg-slate-900/40 px-3 py-2 text-xs">
          <input
            type="text"
            aria-label="Document database"
            value={database}
            onChange={(e) => onDatabaseChange?.(e.target.value)}
            placeholder="Database"
            className="w-28 rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-slate-100"
          />
          <input
            type="text"
            aria-label="Document collection"
            value={collection}
            onChange={(e) => onCollectionChange?.(e.target.value)}
            placeholder="Collection"
            className="w-36 rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-slate-100"
          />
          <input
            type="text"
            aria-label="Filter JSON"
            value={filterJson}
            onChange={(e) => onFilterChange?.(e.target.value)}
            placeholder='Filter e.g. {"status":"active"}'
            className="min-w-44 flex-1 rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-slate-100"
          />
          <input
            type="text"
            aria-label="Projection JSON"
            value={projectionJson}
            onChange={(e) => onProjectionChange?.(e.target.value)}
            placeholder="Projection (optional)"
            className="w-36 rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-slate-100"
          />
          <input
            type="text"
            aria-label="Sort JSON"
            value={sortJson}
            onChange={(e) => onSortChange?.(e.target.value)}
            placeholder="Sort (optional)"
            className="w-32 rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-slate-100"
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
            className="w-20 rounded border border-slate-700 bg-slate-950 px-2 py-1 font-mono text-slate-100"
          />
          <button
            type="button"
            disabled={!connected || isLoading || !collection.trim()}
            onClick={() => onRunFind?.()}
            className="rounded bg-emerald-600 px-3 py-1 font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
          >
            {isLoading ? "Running..." : "Run Find"}
          </button>
        </div>

        <div className="flex items-center justify-between border-b border-slate-800 bg-slate-900/60 px-3 py-1.5 text-xs">
          <span className="font-mono text-slate-400">
            MongoDB Extended JSON — {totalItems.toLocaleString()} documents
            {elapsedMs !== null ? ` (${elapsedMs} ms)` : ""}
          </span>
          <div className="flex items-center gap-1 rounded border border-slate-700 bg-slate-950 p-0.5">
            <button
              type="button"
              onClick={() => setViewMode("tree")}
              className={`rounded px-2 py-0.5 ${
                viewMode === "tree" ? "bg-emerald-600 text-white" : "text-slate-400"
              }`}
            >
              JSON Tree
            </button>
            <button
              type="button"
              onClick={() => setViewMode("table")}
              className={`rounded px-2 py-0.5 ${
                viewMode === "table" ? "bg-emerald-600 text-white" : "text-slate-400"
              }`}
            >
              Flatten Table
            </button>
          </div>
        </div>

        {errorMessage ? (
          <div className="border-b border-red-500/40 bg-red-950/40 px-4 py-2 font-mono text-xs text-red-200">
            {errorMessage}
          </div>
        ) : null}

        <div ref={scrollRef} className="min-h-0 flex-1 overflow-auto font-mono text-xs">
          {documents.length === 0 ? (
            <div className="flex h-full items-center justify-center p-4 text-slate-500">
              {connected
                ? "Select a collection and click Run Find to inspect Extended JSON documents."
                : "Connect to MongoDB to query documents."}
            </div>
          ) : viewMode === "table" ? (
            <>
              <div className="sticky top-0 z-10 flex border-b border-slate-700 bg-slate-900 font-semibold text-slate-300">
                {flatTable.columns.map((col) => (
                  <div
                    key={col}
                    className="w-48 shrink-0 truncate border-r border-slate-800 px-2.5 py-1.5"
                  >
                    {col}
                  </div>
                ))}
              </div>
              {virtualItems.length > 0 ? (
                <div
                  style={{
                    height: `${rowVirtualizer.getTotalSize()}px`,
                    position: "relative",
                  }}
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
                          height: `${vRow.size}px`,
                          transform: `translateY(${vRow.start}px)`,
                        }}
                        className="flex border-b border-slate-900 hover:bg-slate-900/60"
                      >
                        {flatTable.columns.map((col, idx) => (
                          <div
                            key={`${vRow.key}-${col}`}
                            className="w-48 shrink-0 truncate border-r border-slate-900 px-2.5 py-1 text-slate-200"
                          >
                            {row[idx] ?? <span className="italic text-slate-500">null</span>}
                          </div>
                        ))}
                      </div>
                    );
                  })}
                </div>
              ) : (
                <div>
                  {flatTable.rows.slice(0, 50).map((row, rowIdx) => (
                    <div
                      key={rowIdx}
                      className="flex border-b border-slate-900 hover:bg-slate-900/60"
                    >
                      {flatTable.columns.map((col, idx) => (
                        <div
                          key={`${rowIdx}-${col}`}
                          className="w-48 shrink-0 truncate border-r border-slate-900 px-2.5 py-1 text-slate-200"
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
                return (
                  <pre
                    key={vRow.key}
                    style={{
                      position: "absolute",
                      top: 0,
                      left: 0,
                      transform: `translateY(${vRow.start}px)`,
                    }}
                    className="w-full overflow-x-auto border-b border-slate-900 px-3 py-2 text-[11px] text-emerald-200"
                  >
                    {JSON.stringify(doc, null, 2)}
                  </pre>
                );
              })}
            </div>
          ) : (
            <div>
              {documents.slice(0, 50).map((doc, idx) => (
                <pre
                  key={idx}
                  className="w-full overflow-x-auto border-b border-slate-900 px-3 py-2 text-[11px] text-emerald-200"
                >
                  {JSON.stringify(doc, null, 2)}
                </pre>
              ))}
            </div>
          )}
        </div>

        {/* Bounded NDJSON Pagination Footer */}
        <div className="flex items-center justify-between border-t border-slate-800 bg-slate-900/70 px-3 py-1.5 text-xs text-slate-400">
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
              className="rounded border border-slate-700 bg-slate-950 px-2.5 py-0.5 text-slate-200 hover:bg-slate-800 disabled:opacity-40"
            >
              Prev
            </button>
            <button
              type="button"
              disabled={!canNext || isLoading}
              onClick={() => onPageChange?.(pageWindow.offset + pageSize)}
              className="rounded border border-slate-700 bg-slate-950 px-2.5 py-0.5 text-slate-200 hover:bg-slate-800 disabled:opacity-40"
            >
              Next
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
