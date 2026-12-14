import { useEffect, useRef, useState } from "react";

import { useI18n } from "../../i18n";
import type { DecodedArrowPage, QueryResultMeta } from "../../ipc/tauriClient";
import type { ExecuteSqlTextResult } from "../../store/sessionStore";
import {
  extractExplicitCommentName,
  splitSqlStatements,
} from "../../utils/sqlExecutionScope";
import {
  IconChevronDown,
  IconChevronUp,
  IconPlay,
  IconPlus,
  IconTrash,
} from "../ui/Icons";

export interface NotebookCellRunState {
  status: "idle" | "running" | "ok" | "error";
  pageData?: DecodedArrowPage | null;
  resultMeta?: QueryResultMeta | null;
  error?: string | null;
}

interface NotebookCell {
  id: string;
  title: string;
  sql: string;
}

export interface NotebookConsoleViewProps {
  sql: string;
  connected: boolean;
  isExecuting: boolean;
  onChangeSql: (nextSql: string) => void;
  onExecuteCell: (cellSql: string) => Promise<ExecuteSqlTextResult>;
}

const MAX_INLINE_ROWS = 50;

function stripLeadingNameComment(rawSql: string): string {
  const lines = rawSql.split(/\r?\n/);
  let idx = 0;
  while (idx < lines.length && !lines[idx]?.trim()) idx += 1;
  const first = lines[idx]?.trim() ?? "";
  if (/^--\s*(?:@name\b\s*:?|name\s*:)/i.test(first)) {
    return lines.slice(idx + 1).join("\n").trim();
  }
  return rawSql.trim();
}

function parseSqlToCells(sql: string): NotebookCell[] {
  const spans = splitSqlStatements(sql);
  if (spans.length === 0) {
    return [{ id: "cell-1", title: "", sql: sql.trim() }];
  }
  return spans.map((span, idx) => {
    const title = extractExplicitCommentName(span.rawSql) ?? "";
    const body = stripLeadingNameComment(span.rawSql);
    return {
      id: `cell-${idx + 1}`,
      title,
      sql: body,
    };
  });
}

function serializeCellsToSql(cells: NotebookCell[]): string {
  return cells
    .map((cell) => {
      const body = cell.sql.trim().replace(/;+\s*$/, "");
      const header = cell.title.trim() ? `-- @name ${cell.title.trim()}\n` : "";
      if (!body) {
        return header ? header.trimEnd() : "";
      }
      return `${header}${body};`;
    })
    .filter((block) => block.length > 0)
    .join("\n\n");
}

export function NotebookConsoleView({
  sql,
  connected,
  isExecuting,
  onChangeSql,
  onExecuteCell,
}: NotebookConsoleViewProps) {
  const { t } = useI18n();
  const nextCellSeqRef = useRef(10);
  const lastEmittedSqlRef = useRef<string | null>(null);

  const [cells, setCells] = useState<NotebookCell[]>(() => parseSqlToCells(sql));
  const [cellResults, setCellResults] = useState<Record<string, NotebookCellRunState>>({});
  const [runningAll, setRunningAll] = useState(false);

  // Sync external SQL changes (e.g. tab switch or Local History restore) into cells
  useEffect(() => {
    if (lastEmittedSqlRef.current === sql) {
      return;
    }
    setCells(parseSqlToCells(sql));
    setCellResults({});
  }, [sql]);

  const commitCells = (nextCells: NotebookCell[]) => {
    const safeCells =
      nextCells.length > 0
        ? nextCells
        : [{ id: `cell-${++nextCellSeqRef.current}`, title: "", sql: "" }];
    setCells(safeCells);
    const serialized = serializeCellsToSql(safeCells);
    lastEmittedSqlRef.current = serialized;
    onChangeSql(serialized);
  };

  const runCell = async (cell: NotebookCell) => {
    const trimmed = cell.sql.trim();
    if (!trimmed || !connected) return;
    const fullSql = cell.title.trim()
      ? `-- @name ${cell.title.trim()}\n${trimmed}`
      : trimmed;

    setCellResults((prev) => ({
      ...prev,
      [cell.id]: { status: "running" },
    }));

    const res = await onExecuteCell(fullSql);
    if (res.ok) {
      setCellResults((prev) => ({
        ...prev,
        [cell.id]: {
          status: "ok",
          pageData: res.pageData ?? null,
          resultMeta: res.resultMeta ?? null,
          error: null,
        },
      }));
    } else {
      setCellResults((prev) => ({
        ...prev,
        [cell.id]: {
          status: "error",
          error: res.error ?? "Execution did not complete.",
        },
      }));
    }
  };

  const handleRunAll = async () => {
    if (!connected || runningAll) return;
    setRunningAll(true);
    try {
      for (const cell of cells) {
        if (!cell.sql.trim()) continue;
        await runCell(cell);
      }
    } finally {
      setRunningAll(false);
    }
  };

  const handleAddCell = () => {
    const id = `cell-${++nextCellSeqRef.current}`;
    commitCells([...cells, { id, title: "", sql: "" }]);
  };

  const handleMoveCell = (index: number, delta: -1 | 1) => {
    const target = index + delta;
    if (target < 0 || target >= cells.length) return;
    const copy = [...cells];
    const [moved] = copy.splice(index, 1);
    if (!moved) return;
    copy.splice(target, 0, moved);
    commitCells(copy);
  };

  const handleDeleteCell = (cellId: string) => {
    const filtered = cells.filter((c) => c.id !== cellId);
    setCellResults((prev) => {
      const next = { ...prev };
      delete next[cellId];
      return next;
    });
    commitCells(filtered);
  };

  return (
    <div
      data-testid="notebook-console-view"
      className="flex min-h-0 flex-1 flex-col overflow-y-auto bg-[var(--bg-canvas)] p-3.5"
    >
      {/* Compact Notebook Action Bar */}
      <div className="mb-3 flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            onClick={handleAddCell}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
          >
            <IconPlus size={12} />
            <span>{t("notebook.addCell")}</span>
          </button>
          <button
            type="button"
            disabled={!connected || isExecuting || runningAll}
            onClick={() => void handleRunAll()}
            className="inline-flex items-center gap-1 rounded-lg bg-[var(--accent-solid)] px-2.5 py-1 text-xs font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
          >
            <IconPlay size={10} />
            <span>{t("notebook.runAll")}</span>
          </button>
        </div>
        <span className="font-mono text-[11px] tabular-nums text-[var(--text-muted)]">
          {cells.length} cell{cells.length === 1 ? "" : "s"}
        </span>
      </div>

      {/* Interactive SQL Cells */}
      <div className="space-y-3">
        {cells.map((cell, idx) => {
          const runState = cellResults[cell.id];
          const inlinePage = runState?.pageData ?? null;
          const inlineMeta = runState?.resultMeta ?? null;

          return (
            <div
              key={cell.id}
              data-testid="notebook-cell"
              className="overflow-hidden rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)]"
            >
              {/* Cell Header */}
              <div className="flex items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/55 px-2.5 py-1.5">
                <div className="flex min-w-0 flex-1 items-center gap-2">
                  <span className="shrink-0 font-mono text-[11px] font-semibold tabular-nums text-[var(--text-muted)]">
                    [{idx + 1}]
                  </span>
                  <input
                    type="text"
                    aria-label={`Cell ${idx + 1} title`}
                    value={cell.title}
                    onChange={(e) => {
                      const val = e.target.value;
                      commitCells(
                        cells.map((c) => (c.id === cell.id ? { ...c, title: val } : c)),
                      );
                    }}
                    placeholder={t("notebook.titlePlaceholder")}
                    className="min-w-0 flex-1 bg-transparent text-xs font-medium text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:outline-none"
                  />
                </div>

                <div className="flex shrink-0 items-center gap-1">
                  <button
                    type="button"
                    disabled={!connected || !cell.sql.trim() || runState?.status === "running"}
                    onClick={() => void runCell(cell)}
                    aria-label={`Run cell ${idx + 1}`}
                    className="inline-flex items-center gap-1 rounded-md bg-[var(--accent-solid)] px-2 py-0.5 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
                  >
                    <IconPlay size={9} />
                    <span>{t("editor.run")}</span>
                  </button>
                  <button
                    type="button"
                    disabled={idx === 0}
                    title={t("notebook.moveUp")}
                    aria-label={t("notebook.moveUp")}
                    onClick={() => handleMoveCell(idx, -1)}
                    className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-30"
                  >
                    <IconChevronUp size={12} />
                  </button>
                  <button
                    type="button"
                    disabled={idx === cells.length - 1}
                    title={t("notebook.moveDown")}
                    aria-label={t("notebook.moveDown")}
                    onClick={() => handleMoveCell(idx, 1)}
                    className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-30"
                  >
                    <IconChevronDown size={12} />
                  </button>
                  <button
                    type="button"
                    title={t("notebook.deleteCell")}
                    aria-label={t("notebook.deleteCell")}
                    onClick={() => handleDeleteCell(cell.id)}
                    className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--env-prod-soft)] hover:text-[var(--env-prod)]"
                  >
                    <IconTrash size={12} />
                  </button>
                </div>
              </div>

              {/* Cell SQL Input */}
              <textarea
                aria-label={`Cell ${idx + 1} SQL`}
                rows={Math.max(2, Math.min(8, cell.sql.split("\n").length + 1))}
                value={cell.sql}
                onChange={(e) => {
                  const val = e.target.value;
                  commitCells(cells.map((c) => (c.id === cell.id ? { ...c, sql: val } : c)));
                }}
                onKeyDown={(e) => {
                  if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                    e.preventDefault();
                    void runCell(cell);
                  }
                }}
                placeholder="SELECT * FROM ..."
                className="w-full resize-y bg-[var(--bg-surface)] px-3 py-2 font-mono text-xs leading-relaxed text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:outline-none"
              />

              {/* Inline Cell Result Output */}
              {runState ? (
                <div
                  data-testid="notebook-cell-output"
                  className="border-t border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70"
                >
                  {runState.status === "running" ? (
                    <div className="px-3 py-2 text-[11px] text-[var(--text-muted)]">
                      {t("editor.running")}
                    </div>
                  ) : runState.status === "error" ? (
                    <div className="bg-[var(--env-prod-soft)]/50 px-3 py-2 font-mono text-[11px] text-[var(--env-prod)]">
                      {runState.error}
                    </div>
                  ) : (
                    <div>
                      <div className="flex items-center justify-between border-b border-[var(--border-subtle)]/70 px-3 py-1 font-mono text-[10px] tabular-nums text-[var(--text-muted)]">
                        <span>
                          {inlineMeta?.is_result_set
                            ? t("status.rows", { count: inlineMeta.total_rows })
                            : t("notebook.rowsAffected", {
                                count: inlineMeta?.rows_affected ?? 0,
                              })}
                        </span>
                        {inlineMeta ? <span>{inlineMeta.elapsed_ms} ms</span> : null}
                      </div>

                      {inlinePage && inlinePage.columns.length > 0 ? (
                        <div className="max-h-56 overflow-auto">
                          <table className="w-max min-w-full border-collapse text-left font-mono text-[11px]">
                            <thead className="sticky top-0 bg-[var(--bg-elevated)] text-[10px] text-[var(--text-secondary)]">
                              <tr>
                                {inlinePage.columns.map((col) => (
                                  <th
                                    key={col.name}
                                    className="border-b border-[var(--border-subtle)] px-2.5 py-1 font-semibold"
                                  >
                                    {col.name}
                                  </th>
                                ))}
                              </tr>
                            </thead>
                            <tbody className="divide-y divide-[var(--border-subtle)]/60">
                              {inlinePage.rows.slice(0, MAX_INLINE_ROWS).map((row, rIdx) => (
                                <tr key={rIdx} className="hover:bg-[var(--bg-hover)]/60">
                                  {row.map((val, cIdx) => (
                                    <td
                                      key={cIdx}
                                      className="max-w-[220px] truncate px-2.5 py-1 text-[var(--text-primary)]"
                                    >
                                      {val === null ? (
                                        <span className="italic text-[var(--text-muted)]">
                                          NULL
                                        </span>
                                      ) : (
                                        val
                                      )}
                                    </td>
                                  ))}
                                </tr>
                              ))}
                            </tbody>
                          </table>
                        </div>
                      ) : null}
                    </div>
                  )}
                </div>
              ) : null}
            </div>
          );
        })}
      </div>
    </div>
  );
}
