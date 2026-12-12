import { useVirtualizer } from "@tanstack/react-virtual";
import { useMemo, useRef, useState } from "react";

import { flattenDocuments } from "../../utils/documentUtils";

interface DocumentViewerProps {
  documents: Record<string, unknown>[];
  totalItems: number;
}

export function DocumentViewer({ documents, totalItems }: DocumentViewerProps) {
  const [viewMode, setViewMode] = useState<"tree" | "table">("tree");
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const flatTable = useMemo(() => flattenDocuments(documents), [documents]);

  const rowVirtualizer = useVirtualizer({
    count: viewMode === "tree" ? documents.length : flatTable.rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => (viewMode === "tree" ? 96 : 28),
    overscan: 8,
  });

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex items-center justify-between border-b border-slate-800 bg-slate-900/60 px-3 py-1.5 text-xs">
        <span className="font-mono text-slate-400">
          MongoDB Extended JSON — {totalItems.toLocaleString()} documents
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

      <div ref={scrollRef} className="min-h-0 flex-1 overflow-auto font-mono text-xs">
        {viewMode === "table" ? (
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
            <div
              style={{
                height: `${rowVirtualizer.getTotalSize()}px`,
                position: "relative",
              }}
            >
              {rowVirtualizer.getVirtualItems().map((vRow) => {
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
          </>
        ) : (
          <div
            style={{
              height: `${rowVirtualizer.getTotalSize()}px`,
              position: "relative",
            }}
          >
            {rowVirtualizer.getVirtualItems().map((vRow) => {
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
        )}
      </div>
    </div>
  );
}
