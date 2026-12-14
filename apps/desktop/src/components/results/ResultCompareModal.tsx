import { useEffect, useMemo, useState } from "react";

import { useI18n } from "../../i18n";
import type { DecodedArrowPage } from "../../ipc/tauriClient";
import type { NamedResultSnapshot, PinnedResultSnapshot } from "../../store/sessionStore";
import { type ResultDiffDataset, compareResultPages } from "../../utils/resultDiff";
import { ModalShell } from "../ui/ModalShell";

export interface ResultCompareModalProps {
  open: boolean;
  currentPage: DecodedArrowPage | null;
  resultSnapshots: NamedResultSnapshot[];
  pinnedResults: PinnedResultSnapshot[];
  initialLeftId?: string | undefined;
  initialRightId?: string | undefined;
  onClose: () => void;
}

const NUMERIC_TOLERANCE_PRESETS = ["0", "0.001", "0.01", "0.1"] as const;
const MAX_RENDERED_ROWS = 500;

export function ResultCompareModal({
  open,
  currentPage,
  resultSnapshots,
  pinnedResults,
  initialLeftId,
  initialRightId,
  onClose,
}: ResultCompareModalProps) {
  const { t } = useI18n();

  const datasets = useMemo<ResultDiffDataset[]>(() => {
    const list: ResultDiffDataset[] = [];
    // Newest snapshots first so comparing the last two runs is instant
    const orderedSnapshots = [...resultSnapshots].reverse();
    for (const snap of orderedSnapshots) {
      list.push({
        id: snap.id,
        label: `${snap.label} (${snap.pageData.rowCount})`,
        page: snap.pageData,
      });
    }
    if (currentPage && orderedSnapshots.length === 0) {
      list.push({
        id: "__current__",
        label: `${t("editor.liveResult")} (${currentPage.rowCount})`,
        page: currentPage,
      });
    }
    for (const pin of pinnedResults) {
      list.push({
        id: pin.id,
        label: `${pin.label} (${pin.pageData.rowCount})`,
        page: pin.pageData,
      });
    }
    return list;
  }, [currentPage, pinnedResults, resultSnapshots, t]);

  const [leftId, setLeftId] = useState(initialLeftId ?? "");
  const [rightId, setRightId] = useState(initialRightId ?? "");
  const [keyColumn, setKeyColumn] = useState("__index__");
  const [numericToleranceRaw, setNumericToleranceRaw] = useState("0");
  const [maxDiffCols, setMaxDiffCols] = useState(0);
  const [excludedColumns, setExcludedColumns] = useState<string[]>([]);
  const [filterMode, setFilterMode] = useState<"all" | "diffs">("all");

  useEffect(() => {
    if (!open) return;
    if (initialLeftId) setLeftId(initialLeftId);
    if (initialRightId) setRightId(initialRightId);
  }, [open, initialLeftId, initialRightId]);

  const leftDs = datasets.find((d) => d.id === leftId) ?? datasets[1] ?? datasets[0] ?? null;
  const rightDs = datasets.find((d) => d.id === rightId) ?? datasets[0] ?? null;

  const numericTolerance = useMemo(() => {
    const parsed = Number.parseFloat(numericToleranceRaw);
    return Number.isFinite(parsed) && parsed > 0 ? parsed : 0;
  }, [numericToleranceRaw]);

  const diff = useMemo(() => {
    if (!leftDs || !rightDs) return null;
    return compareResultPages(leftDs.page, rightDs.page, {
      keyColumn,
      numericTolerance,
      maxDiffColumnsPerRow: maxDiffCols,
      excludedColumns,
    });
  }, [leftDs, rightDs, keyColumn, numericTolerance, maxDiffCols, excludedColumns]);

  const toggleExcludeColumn = (col: string) => {
    setExcludedColumns((prev) =>
      prev.includes(col) ? prev.filter((c) => c !== col) : [...prev, col],
    );
  };

  const visibleRows = useMemo(() => {
    if (!diff) return [];
    if (filterMode === "all") return diff.rows;
    return diff.rows.filter((r) => r.status !== "matched");
  }, [diff, filterMode]);

  const excludedSet = useMemo(
    () => new Set(excludedColumns.map((c) => c.toLowerCase())),
    [excludedColumns],
  );

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("compare.title")}
      maxWidthClass="max-w-5xl"
      heightClass="max-h-[86vh]"
      ariaLabel={t("compare.title")}
    >
      <div className="flex min-h-0 flex-1 flex-col gap-3 p-4 text-xs">
        {datasets.length < 2 ? (
          <div className="rounded-xl border border-dashed border-[var(--border-subtle)] p-8 text-center text-[var(--text-muted)]">
            {t("compare.emptyHint")}
          </div>
        ) : diff ? (
          <>
            {/* Top Controls: Left / Right / Key Column */}
            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("compare.left")}
                </label>
                <select
                  aria-label={t("compare.left")}
                  value={leftDs?.id ?? ""}
                  onChange={(e) => setLeftId(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)]"
                >
                  {datasets.map((d) => (
                    <option key={d.id} value={d.id}>
                      {d.label}
                    </option>
                  ))}
                </select>
              </div>
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("compare.right")}
                </label>
                <select
                  aria-label={t("compare.right")}
                  value={rightDs?.id ?? ""}
                  onChange={(e) => setRightId(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs text-[var(--text-primary)]"
                >
                  {datasets.map((d) => (
                    <option key={d.id} value={d.id}>
                      {d.label}
                    </option>
                  ))}
                </select>
              </div>
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("compare.keyColumn")}
                </label>
                <select
                  aria-label={t("compare.keyColumn")}
                  value={diff.effectiveKeyColumn}
                  onChange={(e) => setKeyColumn(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)]"
                >
                  <option value="__index__">{t("compare.rowIndex")}</option>
                  {diff.columns.map((c) => (
                    <option key={c} value={c}>
                      {c}
                    </option>
                  ))}
                </select>
              </div>
            </div>

            {/* Tolerance Controls + Filter */}
            <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/45 px-3 py-2">
              <div className="flex flex-wrap items-center gap-3">
                <div className="flex items-center gap-1.5">
                  <label
                    htmlFor="compare-num-tol"
                    className="text-[11px] text-[var(--text-secondary)]"
                  >
                    {t("compare.numericTolerance")}
                  </label>
                  <input
                    id="compare-num-tol"
                    type="number"
                    min={0}
                    step="0.001"
                    aria-label={t("compare.numericTolerance")}
                    value={numericToleranceRaw}
                    onChange={(e) => setNumericToleranceRaw(e.target.value)}
                    className="w-20 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-0.5 font-mono text-[11px] text-[var(--text-primary)]"
                  />
                  <div className="hidden items-center gap-1 sm:flex">
                    {NUMERIC_TOLERANCE_PRESETS.map((preset) => (
                      <button
                        key={preset}
                        type="button"
                        onClick={() => setNumericToleranceRaw(preset)}
                        className={`rounded px-1.5 py-0.5 font-mono text-[10px] transition ${
                          numericToleranceRaw === preset
                            ? "bg-[var(--accent-soft)] font-semibold text-[var(--accent)]"
                            : "text-[var(--text-muted)] hover:bg-[var(--bg-hover)]"
                        }`}
                      >
                        {preset}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="flex items-center gap-1.5">
                  <label
                    htmlFor="compare-max-diff-cols"
                    className="text-[11px] text-[var(--text-secondary)]"
                  >
                    {t("compare.maxDiffCols")}
                  </label>
                  <input
                    id="compare-max-diff-cols"
                    type="number"
                    min={0}
                    max={Math.max(1, diff.columns.length)}
                    step={1}
                    aria-label={t("compare.maxDiffCols")}
                    value={maxDiffCols}
                    onChange={(e) => {
                      const n = Number.parseInt(e.target.value, 10);
                      setMaxDiffCols(Number.isFinite(n) && n >= 0 ? n : 0);
                    }}
                    className="w-14 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-0.5 font-mono text-[11px] text-[var(--text-primary)]"
                  />
                </div>
              </div>

              <div className="flex items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5 text-[11px]">
                <button
                  type="button"
                  onClick={() => setFilterMode("all")}
                  className={`rounded-md px-2 py-0.5 font-medium transition ${
                    filterMode === "all"
                      ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                      : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  {t("compare.filterAll")}
                </button>
                <button
                  type="button"
                  onClick={() => setFilterMode("diffs")}
                  className={`rounded-md px-2 py-0.5 font-medium transition ${
                    filterMode === "diffs"
                      ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                      : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  {t("compare.filterDiffs")}
                </button>
              </div>
            </div>

            {/* Exclude Columns Toggle Chips */}
            {diff.columns.length > 0 ? (
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="text-[11px] text-[var(--text-muted)]">
                  {t("compare.excludeColumns")}:
                </span>
                {diff.columns.map((col) => {
                  const excluded = excludedSet.has(col.toLowerCase());
                  return (
                    <button
                      key={col}
                      type="button"
                      aria-pressed={excluded}
                      onClick={() => toggleExcludeColumn(col)}
                      className={`rounded-full border px-2 py-0.5 font-mono text-[10px] transition ${
                        excluded
                          ? "border-[var(--accent)]/50 bg-[var(--accent-soft)] text-[var(--accent)] line-through"
                          : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                      }`}
                    >
                      {col}
                    </button>
                  );
                })}
              </div>
            ) : null}

            {/* Summary Badges */}
            <div
              data-testid="result-compare-summary"
              className="flex flex-wrap items-center gap-2 text-[11px]"
            >
              <span className="rounded-md bg-[var(--env-dev-soft)] px-2 py-0.5 font-medium tabular-nums text-[var(--env-dev)]">
                {t("compare.matched")}: {diff.summary.matched}
              </span>
              {diff.summary.nearMatched > 0 ? (
                <span className="rounded-md bg-[var(--status-info-soft)] px-2 py-0.5 font-medium tabular-nums text-[var(--status-info)]">
                  {t("compare.nearMatched")}: {diff.summary.nearMatched}
                </span>
              ) : null}
              <span className="rounded-md bg-[var(--env-staging-soft)] px-2 py-0.5 font-medium tabular-nums text-[var(--env-staging)]">
                {t("compare.changed")}: {diff.summary.changed}
              </span>
              <span className="rounded-md bg-[var(--env-prod-soft)] px-2 py-0.5 font-medium tabular-nums text-[var(--env-prod)]">
                {t("compare.onlyLeft")}: {diff.summary.onlyLeft}
              </span>
              <span className="rounded-md bg-[var(--accent-soft)] px-2 py-0.5 font-medium tabular-nums text-[var(--accent)]">
                {t("compare.onlyRight")}: {diff.summary.onlyRight}
              </span>
            </div>

            {/* Diff Grid */}
            <div className="min-h-0 flex-1 overflow-auto rounded-xl border border-[var(--border-subtle)]">
              <table className="w-max min-w-full border-collapse text-left font-mono text-xs">
                <thead className="sticky top-0 z-10 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[11px] text-[var(--text-secondary)]">
                  <tr>
                    <th className="px-2.5 py-2 font-semibold">#</th>
                    <th className="px-2.5 py-2 font-semibold">Status</th>
                    {diff.columns.map((col) => (
                      <th
                        key={col}
                        className={`px-2.5 py-2 font-semibold ${
                          excludedSet.has(col.toLowerCase()) ? "opacity-45 line-through" : ""
                        }`}
                      >
                        {col}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--border-subtle)]/70">
                  {visibleRows.length === 0 ? (
                    <tr>
                      <td
                        colSpan={diff.columns.length + 2}
                        className="p-6 text-center font-sans text-[var(--text-muted)]"
                      >
                        {t("diff.noDifferences")}
                      </td>
                    </tr>
                  ) : (
                    visibleRows.slice(0, MAX_RENDERED_ROWS).map((row) => (
                      <tr
                        key={row.key}
                        data-diff-status={row.status}
                        className={
                          row.status === "only_right"
                            ? "bg-[var(--env-dev-soft)]/45"
                            : row.status === "only_left"
                              ? "bg-[var(--env-prod-soft)]/45"
                              : row.status === "near_matched"
                                ? "bg-[var(--status-info-soft)]/30"
                                : ""
                        }
                      >
                        <td className="px-2.5 py-1.5 font-semibold text-[var(--text-secondary)]">
                          {row.key}
                        </td>
                        <td className="px-2.5 py-1.5 text-[10px] font-semibold uppercase">
                          {row.status === "matched"
                            ? t("compare.matched")
                            : row.status === "near_matched"
                              ? t("compare.nearMatched")
                              : row.status === "changed"
                                ? t("compare.changed")
                                : row.status === "only_left"
                                  ? t("compare.onlyLeft")
                                  : t("compare.onlyRight")}
                        </td>
                        {row.cells.map((cell) => (
                          <td
                            key={cell.column}
                            className={`max-w-[240px] truncate px-2.5 py-1.5 ${
                              cell.excluded
                                ? "opacity-40"
                                : cell.differs &&
                                    (row.status === "changed" || row.status === "near_matched")
                                  ? "bg-[var(--env-staging-soft)]"
                                  : cell.withinTolerance
                                    ? "bg-[var(--status-info-soft)]/45"
                                    : ""
                            }`}
                          >
                            {cell.differs &&
                            (row.status === "changed" || row.status === "near_matched") ? (
                              <span>
                                <span className="line-through opacity-60">
                                  {cell.left ?? "NULL"}
                                </span>{" "}
                                → <span className="font-semibold">{cell.right ?? "NULL"}</span>
                              </span>
                            ) : cell.withinTolerance ? (
                              <span title={`${cell.left} ≈ ${cell.right}`}>
                                {cell.right ?? "NULL"}{" "}
                                <span className="text-[10px] text-[var(--status-info)]">≈</span>
                              </span>
                            ) : row.status === "only_left" ? (
                              cell.left ?? "NULL"
                            ) : (
                              cell.right ?? cell.left ?? "NULL"
                            )}
                          </td>
                        ))}
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>

            {visibleRows.length > MAX_RENDERED_ROWS ? (
              <div className="text-right text-[11px] tabular-nums text-[var(--text-muted)]">
                {MAX_RENDERED_ROWS} / {visibleRows.length.toLocaleString()}
              </div>
            ) : null}
          </>
        ) : null}
      </div>
    </ModalShell>
  );
}
