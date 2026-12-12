import { useVirtualizer } from "@tanstack/react-virtual";
import { useRef, useState } from "react";

import type { DecodedArrowPage, EngineId, QueryResultMeta } from "../ipc/client";
import { useStagingStore } from "../store/stagingStore";
import { type ExportFormat, exportArrowPage } from "../utils/exportData";

interface VirtualResultGridProps {
  meta: QueryResultMeta | null;
  pageData: DecodedArrowPage | null;
  pageOffset: number;
  pageSize: number;
  engine?: EngineId | undefined;
  readOnly?: boolean | undefined;
  onPageChange: (nextOffset: number) => void;
  onExport?: ((format: ExportFormat, content: string) => void) | undefined;
}

const ROW_HEIGHT_PX = 28;

interface SelectedCellInfo {
  rowIndex: number;
  colName: string;
  colType: string;
  rawValue: string | null;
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

export function VirtualResultGrid({
  meta,
  pageData,
  pageOffset,
  pageSize,
  engine = "sqlite",
  readOnly = false,
  onPageChange,
  onExport,
}: VirtualResultGridProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [selectedCell, setSelectedCell] = useState<SelectedCellInfo | null>(null);
  const [draftEdit, setDraftEdit] = useState<string>("");
  const updates = useStagingStore((s) => s.updates);
  const stageCellEdit = useStagingStore((s) => s.stageCellEdit);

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
        Run a SQL query to inspect results via Apache Arrow Binary IPC (Cmd/Ctrl + K for Command
        Palette).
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
  const pkCol = columns[0]?.name ?? "id";

  const triggerExport = (format: ExportFormat) => {
    if (!pageData) {
      return;
    }
    const content = exportArrowPage(pageData, format, { engine });
    if (onExport) {
      onExport(format, content);
      return;
    }
    if (typeof Blob !== "undefined" && typeof URL.createObjectURL === "function") {
      const blob = new Blob([content], { type: "text/plain;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `cairn-export.${format}`;
      a.click();
      URL.revokeObjectURL(url);
    }
  };

  const prettyJson = selectedCell ? tryPrettyJson(selectedCell.rawValue) : null;

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-800 bg-slate-900/60 px-3 py-1.5 text-xs text-slate-400">
        <div className="flex items-center gap-3 font-mono">
          <span>
            Rows {pageStart}–{pageEnd} of {totalRows.toLocaleString()}
          </span>
          <span>{meta.elapsed_ms} ms</span>
        </div>
        <div className="flex items-center gap-2">
          <div className="flex items-center gap-1 border-r border-slate-800 pr-2">
            {(["csv", "json", "ndjson", "sql"] as const).map((fmt) => (
              <button
                key={fmt}
                type="button"
                onClick={() => triggerExport(fmt)}
                className="rounded border border-slate-700 px-1.5 py-0.5 uppercase text-[10px] text-slate-300 hover:bg-slate-800"
              >
                {fmt}
              </button>
            ))}
          </div>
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

      <div className="flex min-h-0 flex-1">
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
              const rowKey = String(rowCells[0] ?? pageOffset + vRow.index);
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
                    const original = rowCells[colIdx] ?? null;
                    const staged = updates[`${rowKey}::${col.name}`];
                    const displayed = staged ? staged.nextValue : original;
                    return (
                      <div
                        key={`${vRow.key}-${col.name}`}
                        onClick={() => {
                          setSelectedCell({
                            rowIndex: vRow.index,
                            colName: col.name,
                            colType: col.typeLabel,
                            rawValue: displayed,
                          });
                          setDraftEdit(displayed ?? "");
                        }}
                        className={`w-48 shrink-0 cursor-pointer truncate border-r border-slate-900 px-2.5 py-1 ${
                          staged
                            ? "bg-amber-500/20 text-amber-200"
                            : "text-slate-200"
                        }`}
                        title={displayed ?? "NULL"}
                      >
                        {displayed === null ? (
                          <span className="italic text-slate-500">NULL</span>
                        ) : (
                          displayed
                        )}
                      </div>
                    );
                  })}
                </div>
              );
            })}
          </div>
        </div>

        {selectedCell ? (
          <aside className="flex w-80 shrink-0 flex-col border-l border-slate-800 bg-slate-900/80 p-3 font-mono text-xs">
            <div className="mb-2 flex items-center justify-between">
              <div>
                <div className="font-semibold text-emerald-300">{selectedCell.colName}</div>
                <div className="text-[10px] text-slate-500">{selectedCell.colType}</div>
              </div>
              <button
                type="button"
                onClick={() => setSelectedCell(null)}
                className="rounded border border-slate-700 px-1.5 py-0.5 text-[10px] text-slate-400 hover:bg-slate-800"
              >
                Close
              </button>
            </div>

            <pre className="min-h-24 flex-1 overflow-auto rounded border border-slate-800 bg-slate-950 p-2 text-[11px] text-slate-200">
              {prettyJson ?? selectedCell.rawValue ?? "NULL"}
            </pre>

            {!readOnly ? (
              <div className="mt-2 space-y-1.5 border-t border-slate-800 pt-2">
                <label className="block text-[10px] uppercase text-slate-400">
                  Stage Cell Edit
                </label>
                <input
                  type="text"
                  value={draftEdit}
                  onChange={(e) => setDraftEdit(e.target.value)}
                  className="w-full rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-100"
                />
                <button
                  type="button"
                  onClick={() => {
                    const row = rows[selectedCell.rowIndex] ?? [];
                    const pkVal = String(row[0] ?? selectedCell.rowIndex);
                    const colIdx = columns.findIndex((c) => c.name === selectedCell.colName);
                    const orig = colIdx >= 0 ? (row[colIdx] ?? null) : null;
                    stageCellEdit({
                      rowKey: pkVal,
                      pkColumn: pkCol,
                      pkValue: pkVal,
                      column: selectedCell.colName,
                      originalValue: orig,
                      nextValue: draftEdit,
                    });
                  }}
                  className="w-full rounded bg-amber-600/80 px-2 py-1 text-xs font-semibold text-white hover:bg-amber-500"
                >
                  Stage Change (Local Buffer)
                </button>
              </div>
            ) : null}
          </aside>
        ) : null}
      </div>
    </div>
  );
}
