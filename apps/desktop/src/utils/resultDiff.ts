import type { DecodedArrowPage } from "../ipc/tauriClient";

export interface ResultDiffDataset {
  id: string;
  label: string;
  page: DecodedArrowPage;
}

export interface ResultDiffOptions {
  /** Column name used to align rows, or `"__index__"` for positional comparison. */
  keyColumn?: string | undefined;
  /** Maximum allowed absolute numeric delta treated as equal (e.g., 0, 0.001, 0.01). */
  numericTolerance?: number | undefined;
  /** Rows differing in <= this many non-excluded columns are classified as `near_matched`. */
  maxDiffColumnsPerRow?: number | undefined;
  /** Columns ignored during diffing (e.g., `updated_at`, `created_at`, `id`). */
  excludedColumns?: string[] | undefined;
  /** Maximum rows per dataset to compare (bounded rendering guard). */
  maxRows?: number | undefined;
}

export type DiffRowStatus = "matched" | "near_matched" | "changed" | "only_left" | "only_right";

export interface DiffCell {
  column: string;
  left: string | null;
  right: string | null;
  differs: boolean;
  withinTolerance: boolean;
  excluded: boolean;
}

export interface DiffRow {
  key: string;
  status: DiffRowStatus;
  diffCount: number;
  cells: DiffCell[];
}

export interface ResultDiffSummary {
  total: number;
  matched: number;
  nearMatched: number;
  changed: number;
  onlyLeft: number;
  onlyRight: number;
  duplicateKeyCount: number;
}

export interface ResultDiffResult {
  columns: string[];
  activeColumns: string[];
  effectiveKeyColumn: string;
  rows: DiffRow[];
  summary: ResultDiffSummary;
}

const STRICT_NUMBER_RE = /^-?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/;

/**
 * Compare two nullable string cell values with optional absolute numeric tolerance.
 */
export function valuesEqualWithTolerance(
  left: string | null,
  right: string | null,
  numericTolerance = 0,
): { equal: boolean; withinTolerance: boolean } {
  if (left === right) {
    return { equal: true, withinTolerance: false };
  }
  if (left === null || right === null) {
    return { equal: false, withinTolerance: false };
  }

  const tol = Number.isFinite(numericTolerance) && numericTolerance > 0 ? numericTolerance : 0;
  if (tol > 0) {
    const tl = left.trim();
    const tr = right.trim();
    if (STRICT_NUMBER_RE.test(tl) && STRICT_NUMBER_RE.test(tr)) {
      const nl = Number(tl);
      const nr = Number(tr);
      if (Number.isFinite(nl) && Number.isFinite(nr)) {
        // Add tiny IEEE-754 epsilon so e.g. |1.01 - 1.00| <= 0.01 evaluates reliably.
        if (Math.abs(nl - nr) <= tol + 1e-12) {
          return { equal: true, withinTolerance: true };
        }
      }
    }
  }

  return { equal: false, withinTolerance: false };
}

/**
 * Compare two Arrow result pages side-by-side with numeric tolerance,
 * per-row diff-column tolerance, and excluded-column filtering.
 */
export function compareResultPages(
  leftPage: DecodedArrowPage,
  rightPage: DecodedArrowPage,
  options: ResultDiffOptions = {},
): ResultDiffResult {
  const numericTolerance = Math.max(0, options.numericTolerance ?? 0);
  const maxDiffColumnsPerRow = Math.max(0, Math.floor(options.maxDiffColumnsPerRow ?? 0));
  const maxRows = Math.max(1, Math.min(options.maxRows ?? 2000, 10_000));

  const excludedSet = new Set(
    (options.excludedColumns ?? []).map((c) => c.toLowerCase()),
  );

  const colSet = new Set<string>();
  for (const c of leftPage.columns) colSet.add(c.name);
  for (const c of rightPage.columns) colSet.add(c.name);
  const columns = Array.from(colSet);
  const activeColumns = columns.filter((c) => !excludedSet.has(c.toLowerCase()));

  const requestedKey = options.keyColumn ?? "__index__";
  const effectiveKeyColumn =
    requestedKey === "__index__" || columns.includes(requestedKey) ? requestedKey : "__index__";

  const leftIdxMap = new Map(leftPage.columns.map((c, idx) => [c.name, idx]));
  const rightIdxMap = new Map(rightPage.columns.map((c, idx) => [c.name, idx]));

  let duplicateKeyCount = 0;

  const buildRowMap = (
    page: DecodedArrowPage,
    idxMap: Map<string, number>,
  ): Map<string, (string | null)[]> => {
    const map = new Map<string, (string | null)[]>();
    const seen = new Map<string, number>();
    const keyIdx = effectiveKeyColumn === "__index__" ? -1 : (idxMap.get(effectiveKeyColumn) ?? -1);

    const boundedRows = page.rows.slice(0, maxRows);
    for (let rIdx = 0; rIdx < boundedRows.length; rIdx += 1) {
      const row = boundedRows[rIdx]!;
      const baseKey = keyIdx >= 0 ? String(row[keyIdx] ?? `NULL#${rIdx + 1}`) : `#${rIdx + 1}`;
      const prevCount = seen.get(baseKey) ?? 0;
      seen.set(baseKey, prevCount + 1);
      if (prevCount > 0) {
        duplicateKeyCount += 1;
        map.set(`${baseKey} (dup #${prevCount + 1})`, row);
      } else {
        map.set(baseKey, row);
      }
    }
    return map;
  };

  const leftMap = buildRowMap(leftPage, leftIdxMap);
  const rightMap = buildRowMap(rightPage, rightIdxMap);
  const allKeys = Array.from(new Set([...leftMap.keys(), ...rightMap.keys()]));

  let matched = 0;
  let nearMatched = 0;
  let changed = 0;
  let onlyLeft = 0;
  let onlyRight = 0;

  const rows: DiffRow[] = allKeys.map((key) => {
    const lRow = leftMap.get(key);
    const rRow = rightMap.get(key);

    let diffCount = 0;
    const cells: DiffCell[] = columns.map((column) => {
      const li = leftIdxMap.get(column);
      const ri = rightIdxMap.get(column);
      const left = lRow && li !== undefined ? (lRow[li] ?? null) : null;
      const right = rRow && ri !== undefined ? (rRow[ri] ?? null) : null;
      const excluded = excludedSet.has(column.toLowerCase());

      if (!lRow || !rRow) {
        return {
          column,
          left,
          right,
          differs: !excluded,
          withinTolerance: false,
          excluded,
        };
      }

      if (excluded) {
        return {
          column,
          left,
          right,
          differs: false,
          withinTolerance: false,
          excluded: true,
        };
      }

      const cmp = valuesEqualWithTolerance(left, right, numericTolerance);
      if (!cmp.equal) {
        diffCount += 1;
      }
      return {
        column,
        left,
        right,
        differs: !cmp.equal,
        withinTolerance: cmp.withinTolerance,
        excluded: false,
      };
    });

    let status: DiffRowStatus;
    if (lRow && !rRow) {
      status = "only_left";
      onlyLeft += 1;
    } else if (!lRow && rRow) {
      status = "only_right";
      onlyRight += 1;
    } else if (diffCount === 0) {
      status = "matched";
      matched += 1;
    } else if (maxDiffColumnsPerRow > 0 && diffCount <= maxDiffColumnsPerRow) {
      status = "near_matched";
      nearMatched += 1;
    } else {
      status = "changed";
      changed += 1;
    }

    return { key, status, diffCount, cells };
  });

  return {
    columns,
    activeColumns,
    effectiveKeyColumn,
    rows,
    summary: {
      total: rows.length,
      matched,
      nearMatched,
      changed,
      onlyLeft,
      onlyRight,
      duplicateKeyCount,
    },
  };
}
