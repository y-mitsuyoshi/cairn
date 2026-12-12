import { useVirtualizer } from "@tanstack/react-virtual";
import { useRef } from "react";

import type { DecodedArrowPage, QueryResultMeta } from "../ipc/client";

interface VirtualResultGridProps {
  meta: QueryResultMeta | null;
  pageData: DecodedArrowPage | null;
  pageOffset: number;
  pageSize: number;
  onPageChange: (nextOffset: number) => void;
}

const ROW_HEIGHT_PX = 28;

export function VirtualResultGrid({
  meta,
  pageData,
  pageOffset,
  pageSize,
  onPageChange,
}: VirtualResultGridProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const rows = pageData?.rows ?? [];
  const columns = pageData?.columns ?? [];

  const rowVirtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT_PX,
    overscan: 12,
  });

  if (!meta) {
    return (
      <div className="flex flex-1 items-center justify-center text-sm text-slate-500">
        Run a SQL query to inspect results via Apache Arrow Binary IPC.
      </div>
    );
  }

  if (!meta.is_result_set) {
    return (
      <div className="flex flex-1 flex-col items-center justify-center gap-1 text-sm text-slate-300">
        <p className="font-medium text-emerald-400">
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

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex items-center justify-between border-b border-slate-800 bg-slate-900/60 px-3 py-1.5 text-xs text-slate-400">
        <div className="flex items-center gap-3 font-mono">
          <span>
            Rows {pageStart}–{pageEnd} of {totalRows.toLocaleString()}
          </span>
          <span>{meta.elapsed_ms} ms</span>
        </div>
        <div className="flex items-center gap-2">
          <button
            type="button"
            disabled={!canPrev}
            onClick={() => onPageChange(Math.max(0, pageOffset - pageSize))}
            className="rounded border border-slate-700 px-2 py-0.5 text-slate-200 hover:bg-slate-800 disabled:opacity-40"
          >
            Prev
          </button>
          <button
            type="button"
            disabled={!canNext}
            onClick={() => onPageChange(pageOffset + pageSize)}
            className="rounded border border-slate-700 px-2 py-0.5 text-slate-200 hover:bg-slate-800 disabled:opacity-40"
          >
            Next
          </button>
        </div>
      </div>

      <div ref={scrollRef} className="min-h-0 flex-1 overflow-auto font-mono text-xs">
        <div className="sticky top-0 z-10 flex border-b border-slate-700 bg-slate-900 font-semibold text-slate-300">
          <div className="w-14 shrink-0 border-r border-slate-800 px-2 py-1.5 text-right text-slate-500">
            #
          </div>
          {columns.map((col) => (
            <div
              key={col.name}
              className="w-48 shrink-0 truncate border-r border-slate-800 px-2.5 py-1.5"
              title={`${col.name} (${col.typeLabel})`}
            >
              <span>{col.name}</span>
              <span className="ml-1.5 text-[10px] font-normal text-slate-500">
                {col.typeLabel}
              </span>
            </div>
          ))}
        </div>

        <div
          style={{
            height: `${rowVirtualizer.getTotalSize()}px`,
            position: "relative",
            width: "100%",
          }}
        >
          {rowVirtualizer.getVirtualItems().map((vRow) => {
            const rowCells = rows[vRow.index] ?? [];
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
                className="flex border-b border-slate-900 hover:bg-slate-900/70"
              >
                <div className="w-14 shrink-0 border-r border-slate-900 px-2 py-1 text-right text-slate-600">
                  {pageOffset + vRow.index + 1}
                </div>
                {columns.map((col, colIdx) => {
                  const val = rowCells[colIdx] ?? null;
                  return (
                    <div
                      key={`${vRow.key}-${col.name}`}
                      className="w-48 shrink-0 truncate border-r border-slate-900 px-2.5 py-1 text-slate-200"
                      title={val ?? "NULL"}
                    >
                      {val === null ? (
                        <span className="italic text-slate-500">NULL</span>
                      ) : (
                        val
                      )}
                    </div>
                  );
                })}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
