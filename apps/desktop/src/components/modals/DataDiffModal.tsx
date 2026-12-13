import { useMemo, useState } from "react";

import { useI18n } from "../../i18n";
import type { DecodedArrowPage } from "../../ipc/tauriClient";
import type { PinnedResultSnapshot } from "../../store/sessionStore";
import { ModalShell } from "../ui/ModalShell";

export interface DataDiffModalProps {
  open: boolean;
  currentPage: DecodedArrowPage | null;
  pinnedResults: PinnedResultSnapshot[];
  onClose: () => void;
}

interface DatasetOption {
  id: string;
  label: string;
  page: DecodedArrowPage;
}

export function DataDiffModal({
  open,
  currentPage,
  pinnedResults,
  onClose,
}: DataDiffModalProps) {
  const { t } = useI18n();

  const datasets = useMemo<DatasetOption[]>(() => {
    const list: DatasetOption[] = [];
    if (currentPage) {
      list.push({
        id: "__current__",
        label: `Current Result (${currentPage.rowCount} rows)`,
        page: currentPage,
      });
    }
    for (const pin of pinnedResults) {
      list.push({
        id: pin.id,
        label: `${pin.label} (${pin.pageData.rowCount} rows)`,
        page: pin.pageData,
      });
    }
    return list;
  }, [currentPage, pinnedResults]);

  const [leftId, setLeftId] = useState("");
  const [rightId, setRightId] = useState("");
  const [keyCol, setKeyCol] = useState("__index__");
  const [diffsOnly, setDiffsOnly] = useState(true);

  const leftDs = datasets.find((d) => d.id === leftId) ?? datasets[0] ?? null;
  const rightDs = datasets.find((d) => d.id === rightId) ?? datasets[1] ?? datasets[0] ?? null;

  const { mergedColumns, effectiveKeyCol, diffRows, duplicateKeyCount } = useMemo(() => {
    if (!leftDs || !rightDs) {
      return {
        mergedColumns: [] as string[],
        effectiveKeyCol: "__index__",
        diffRows: [] as Array<{
          key: string;
          status: "same" | "changed" | "added" | "removed";
          cells: Array<{ left: string | null; right: string | null; changed: boolean }>;
        }>,
        duplicateKeyCount: 0,
      };
    }

    const colSet = new Set<string>();
    leftDs.page.columns.forEach((c) => colSet.add(c.name));
    rightDs.page.columns.forEach((c) => colSet.add(c.name));
    const cols = Array.from(colSet);
    const resolvedKeyCol =
      keyCol === "__index__" || cols.includes(keyCol) ? keyCol : "__index__";

    const leftIdxMap = new Map(leftDs.page.columns.map((c, i) => [c.name, i]));
    const rightIdxMap = new Map(rightDs.page.columns.map((c, i) => [c.name, i]));

    let dupCount = 0;
    const buildRowMap = (
      page: DecodedArrowPage,
      idxMap: Map<string, number>,
    ): Map<string, (string | null)[]> => {
      const m = new Map<string, (string | null)[]>();
      const seenCounts = new Map<string, number>();
      const kIdx = resolvedKeyCol === "__index__" ? -1 : (idxMap.get(resolvedKeyCol) ?? -1);
      page.rows.slice(0, 2000).forEach((row, rIdx) => {
        const baseKey = kIdx >= 0 ? String(row[kIdx] ?? `NULL#${rIdx}`) : `Row #${rIdx + 1}`;
        const prevCount = seenCounts.get(baseKey) ?? 0;
        seenCounts.set(baseKey, prevCount + 1);
        if (prevCount > 0) {
          dupCount += 1;
          m.set(`${baseKey} (dup #${prevCount + 1})`, row);
        } else {
          m.set(baseKey, row);
        }
      });
      return m;
    };

    const leftMap = buildRowMap(leftDs.page, leftIdxMap);
    const rightMap = buildRowMap(rightDs.page, rightIdxMap);
    const allKeys = Array.from(new Set([...leftMap.keys(), ...rightMap.keys()]));

    const out = allKeys.map((k) => {
      const lRow = leftMap.get(k);
      const rRow = rightMap.get(k);
      const cells = cols.map((colName) => {
        const li = leftIdxMap.get(colName);
        const ri = rightIdxMap.get(colName);
        const lv = lRow && li !== undefined ? (lRow[li] ?? null) : null;
        const rv = rRow && ri !== undefined ? (rRow[ri] ?? null) : null;
        return { left: lv, right: rv, changed: lv !== rv };
      });
      let status: "same" | "changed" | "added" | "removed" = "same";
      if (!lRow && rRow) status = "added";
      else if (lRow && !rRow) status = "removed";
      else if (cells.some((c) => c.changed)) status = "changed";
      return { key: k, status, cells };
    });

    return {
      mergedColumns: cols,
      effectiveKeyCol: resolvedKeyCol,
      diffRows: out,
      duplicateKeyCount: dupCount,
    };
  }, [leftDs, rightDs, keyCol]);

  const visibleRows = diffsOnly ? diffRows.filter((r) => r.status !== "same") : diffRows;

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("diff.dataTitle")}
      maxWidthClass="max-w-5xl"
      ariaLabel="Compare Result Sets"
    >
      <div className="space-y-4 p-4 text-xs">
        {datasets.length < 2 ? (
          <div className="rounded-xl border border-dashed border-[var(--border-subtle)] p-8 text-center text-[var(--text-muted)]">
            Run a query, click <strong>Pin</strong> on the result strip, then run a second query to compare results.
          </div>
        ) : (
          <>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  Left (Baseline)
                </label>
                <select
                  aria-label="Left result set"
                  value={leftDs?.id ?? ""}
                  onChange={(e) => setLeftId(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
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
                  Right (Comparison)
                </label>
                <select
                  aria-label="Right result set"
                  value={rightDs?.id ?? ""}
                  onChange={(e) => setRightId(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-xs"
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
                  Match Key Column
                </label>
                <select
                  aria-label="Match key column"
                  value={effectiveKeyCol}
                  onChange={(e) => setKeyCol(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs"
                >
                  <option value="__index__">Row Index (#)</option>
                  {mergedColumns.map((c) => (
                    <option key={c} value={c}>
                      {c}
                    </option>
                  ))}
                </select>
              </div>
            </div>

            <div className="flex items-center justify-between">
              <label className="inline-flex cursor-pointer items-center gap-1.5 text-xs text-[var(--text-secondary)]">
                <input
                  type="checkbox"
                  checked={diffsOnly}
                  onChange={(e) => setDiffsOnly(e.target.checked)}
                />
                {t("diff.differencesOnly")}
              </label>
              <span className="tabular-nums text-[11px] text-[var(--text-muted)]">
                {diffRows.filter((r) => r.status !== "same").length} differing row(s) of{" "}
                {diffRows.length}
              </span>
            </div>

            {duplicateKeyCount > 0 ? (
              <div
                role="alert"
                className="rounded-lg border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] px-3 py-1.5 text-[11px] text-[var(--text-primary)]"
              >
                Warning: {duplicateKeyCount} duplicate value(s) detected in match key column{" "}
                <span className="font-mono font-semibold">{effectiveKeyCol}</span> — duplicates are
                disambiguated with <span className="font-mono">(dup #N)</span> suffixes.
              </div>
            ) : null}

            <div className="max-h-[52vh] overflow-auto rounded-xl border border-[var(--border-subtle)]">
              <table className="w-max min-w-full border-collapse text-left font-mono text-xs">
                <thead className="sticky top-0 z-10 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[11px] text-[var(--text-secondary)]">
                  <tr>
                    <th className="px-3 py-2 font-semibold">Key</th>
                    <th className="px-3 py-2 font-semibold">Status</th>
                    {mergedColumns.map((col) => (
                      <th key={col} className="px-3 py-2 font-semibold">
                        {col}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--border-subtle)]/70">
                  {visibleRows.length === 0 ? (
                    <tr>
                      <td
                        colSpan={mergedColumns.length + 2}
                        className="p-6 text-center font-sans text-[var(--text-muted)]"
                      >
                        {t("diff.noDifferences")}
                      </td>
                    </tr>
                  ) : (
                    visibleRows.slice(0, 500).map((row) => (
                      <tr
                        key={row.key}
                        className={
                          row.status === "added"
                            ? "bg-[var(--env-dev-soft)]/50"
                            : row.status === "removed"
                              ? "bg-[var(--env-prod-soft)]/50"
                              : ""
                        }
                      >
                        <td className="px-3 py-1.5 font-semibold">{row.key}</td>
                        <td className="px-3 py-1.5 text-[10px] uppercase">{row.status}</td>
                        {row.cells.map((cell, idx) => (
                          <td
                            key={idx}
                            className={`max-w-[240px] truncate px-3 py-1.5 ${
                              cell.changed && row.status === "changed"
                                ? "bg-[var(--env-staging-soft)]"
                                : ""
                            }`}
                          >
                            {cell.changed && row.status === "changed" ? (
                              <span>
                                <span className="line-through opacity-60">
                                  {cell.left ?? "NULL"}
                                </span>{" "}
                                → <span className="font-semibold">{cell.right ?? "NULL"}</span>
                              </span>
                            ) : (
                              (cell.right ?? cell.left ?? "NULL")
                            )}
                          </td>
                        ))}
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>
            {visibleRows.length > 500 ? (
              <div className="text-right text-[11px] text-[var(--text-muted)]">
                Showing first 500 of {visibleRows.length.toLocaleString()} matching rows.
              </div>
            ) : null}
          </>
        )}
      </div>
    </ModalShell>
  );
}
