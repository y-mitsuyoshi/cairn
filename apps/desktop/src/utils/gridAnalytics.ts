/**
 * Pure analytics, FK query generation, chart preparation, and column-pinning
 * helpers for VirtualResultGrid. Zero external dependencies, safe on large datasets.
 */

export const DEFAULT_ROW_GUTTER_WIDTH = 74;

const STRICT_NUMERIC_RE = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/;

export interface CellSelectionStats {
  count: number;
  nonNullCount: number;
  nullCount: number;
  distinctCount: number;
  numericCount: number;
  sum: number | null;
  avg: number | null;
  min: number | null;
  max: number | null;
  formattedSummary: string;
}

export interface ChartPoint {
  label: string;
  rawLabel: string;
  value: number;
  sourceRowCount: number;
}

export interface ChartSeriesResult {
  xColumn: string;
  yColumn: string;
  points: ChartPoint[];
  totalInputRows: number;
  truncated: boolean;
  minValue: number;
  maxValue: number;
  sumValue: number;
}

export interface DefaultChartAxes {
  xColIndex: number;
  yColIndex: number | null;
  numericColIndices: number[];
}

/**
 * Safely parse a cell value as a finite JavaScript number.
 * Supports `number`, `bigint`, and clean decimal/scientific numeric strings.
 * Rejects empty strings, whitespace, hex literals, booleans, NaN, and Infinity.
 */
export function parseNumericCellValue(value: unknown): number | null {
  if (value === null || value === undefined) return null;
  if (typeof value === "number") {
    return Number.isFinite(value) ? value : null;
  }
  if (typeof value === "bigint") {
    const asNum = Number(value);
    return Number.isFinite(asNum) ? asNum : null;
  }
  if (typeof value === "string") {
    const trimmed = value.trim();
    if (trimmed.length === 0 || !STRICT_NUMERIC_RE.test(trimmed)) {
      return null;
    }
    const parsed = Number(trimmed);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

function canonicalDistinctKey(value: unknown): string {
  if (typeof value === "string") return `s:${value}`;
  if (typeof value === "number") return `n:${Object.is(value, -0) ? "0" : String(value)}`;
  if (typeof value === "bigint") return `b:${value.toString()}`;
  if (typeof value === "boolean") return `bool:${String(value)}`;
  if (value instanceof Date) return `d:${value.toISOString()}`;
  try {
    return `o:${JSON.stringify(value)}`;
  } catch {
    return `o:${String(value)}`;
  }
}

/** Format a numeric aggregate cleanly without floating-point noise. */
export function formatAggregateNumber(value: number): string {
  if (!Number.isFinite(value)) return String(value);
  if (Number.isInteger(value)) {
    return value.toLocaleString("en-US");
  }
  const abs = Math.abs(value);
  if (abs >= 1e12 || (abs > 0 && abs < 1e-4)) {
    return value.toExponential(3);
  }
  const rounded = Number(value.toFixed(4));
  return rounded.toLocaleString("en-US", { maximumFractionDigits: 4 });
}

/**
 * Compute live summary statistics over an arbitrary selection of grid cells.
 * Single O(n) pass — never uses spread operators so huge selections cannot overflow the stack.
 */
export function computeCellSelectionStats(values: readonly unknown[]): CellSelectionStats {
  const count = values.length;
  let nonNullCount = 0;
  let nullCount = 0;
  const distinct = new Set<string>();

  let numericCount = 0;
  let sum = 0;
  let min = Number.POSITIVE_INFINITY;
  let max = Number.NEGATIVE_INFINITY;

  for (let i = 0; i < count; i += 1) {
    const raw = values[i];
    if (raw === null || raw === undefined) {
      nullCount += 1;
      continue;
    }
    nonNullCount += 1;
    distinct.add(canonicalDistinctKey(raw));

    const num = parseNumericCellValue(raw);
    if (num !== null) {
      numericCount += 1;
      sum += num;
      if (num < min) min = num;
      if (num > max) max = num;
    }
  }

  const hasNumeric = numericCount > 0;
  const finalSum = hasNumeric ? sum : null;
  const finalAvg = hasNumeric ? sum / numericCount : null;
  const finalMin = hasNumeric ? min : null;
  const finalMax = hasNumeric ? max : null;

  const parts: string[] = [`Count: ${count.toLocaleString("en-US")}`];
  if (nullCount > 0) {
    parts.push(`Nulls: ${nullCount.toLocaleString("en-US")}`);
  }
  parts.push(`Distinct: ${distinct.size.toLocaleString("en-US")}`);
  if (hasNumeric && finalSum !== null && finalAvg !== null && finalMin !== null && finalMax !== null) {
    parts.push(`Sum: ${formatAggregateNumber(finalSum)}`);
    parts.push(`Avg: ${formatAggregateNumber(finalAvg)}`);
    parts.push(`Min: ${formatAggregateNumber(finalMin)}`);
    parts.push(`Max: ${formatAggregateNumber(finalMax)}`);
  }

  return {
    count,
    nonNullCount,
    nullCount,
    distinctCount: distinct.size,
    numericCount,
    sum: finalSum,
    avg: finalAvg,
    min: finalMin,
    max: finalMax,
    formattedSummary: parts.join(" · "),
  };
}

type DialectStyle = "ansi" | "backtick" | "mssql" | "oracle";

function resolveDialectStyle(dialect?: string): DialectStyle {
  const norm = (dialect ?? "").trim().toLowerCase();
  if (norm === "sql_server" || norm === "mssql" || norm === "tsql" || norm === "sqlserver") {
    return "mssql";
  }
  if (norm === "oracle" || norm === "oracledb") {
    return "oracle";
  }
  if (
    norm === "mysql" ||
    norm === "maria_db" ||
    norm === "mariadb" ||
    norm === "ti_db" ||
    norm === "tidb" ||
    norm === "click_house" ||
    norm === "clickhouse" ||
    norm === "big_query" ||
    norm === "bigquery" ||
    norm === "cloud_spanner" ||
    norm === "spanner"
  ) {
    return "backtick";
  }
  return "ansi";
}

function quoteDialectIdentifier(ident: string, style: DialectStyle): string {
  const clean = ident.replace(/\0/g, "");
  if (style === "mssql") {
    return `[${clean.replace(/]/g, "]]")}]`;
  }
  if (style === "backtick") {
    return `\`${clean.replace(/`/g, "``")}\``;
  }
  return `"${clean.replace(/"/g, '""')}"`;
}

function quoteDialectTable(
  targetSchema: string | undefined,
  targetTable: string,
  style: DialectStyle,
): string {
  const cleanSchema = targetSchema?.trim() ?? "";
  const cleanTable = targetTable.trim();
  if (cleanSchema.length > 0 && !cleanTable.includes(".")) {
    return `${quoteDialectIdentifier(cleanSchema, style)}.${quoteDialectIdentifier(cleanTable, style)}`;
  }
  if (cleanTable.includes(".")) {
    const segments = cleanTable
      .split(".")
      .map((seg) => seg.replace(/^["`[]|["`\]]$/g, "").trim())
      .filter((seg) => seg.length > 0);
    if (segments.length > 0) {
      return segments.map((seg) => quoteDialectIdentifier(seg, style)).join(".");
    }
  }
  return quoteDialectIdentifier(cleanTable || "untitled_table", style);
}

function formatDialectValuePredicate(
  quotedColumn: string,
  rawValue: unknown,
  style: DialectStyle,
): string {
  if (rawValue === null || rawValue === undefined) {
    return `${quotedColumn} IS NULL`;
  }
  if (typeof rawValue === "bigint") {
    return `${quotedColumn} = ${rawValue.toString()}`;
  }
  if (typeof rawValue === "number") {
    if (Number.isFinite(rawValue)) {
      return `${quotedColumn} = ${Object.is(rawValue, -0) ? "0" : String(rawValue)}`;
    }
    return `${quotedColumn} = '${String(rawValue).replace(/'/g, "''")}'`;
  }
  if (typeof rawValue === "boolean") {
    if (style === "mssql" || style === "oracle") {
      return `${quotedColumn} = ${rawValue ? "1" : "0"}`;
    }
    return `${quotedColumn} = ${rawValue ? "TRUE" : "FALSE"}`;
  }

  let text = typeof rawValue === "string" ? rawValue : String(rawValue);
  text = text.replace(/\0/g, "");
  if (style === "backtick") {
    text = text.replace(/\\/g, "\\\\");
  }
  text = text.replace(/'/g, "''");
  return `${quotedColumn} = '${text}'`;
}

/**
 * Build a safe, dialect-quoted SELECT query to follow an outgoing foreign key.
 * Handles PostgreSQL/SQLite/MySQL/MSSQL (TOP N)/Oracle (FETCH FIRST N ROWS ONLY),
 * NULL (`IS NULL`), numbers, bigints, booleans, and single-quote escaping.
 */
export function buildFkJumpQuery(
  targetSchema: string | undefined,
  targetTable: string,
  targetColumn: string,
  rawValue: unknown,
  dialect?: string,
  limit = 100,
): string {
  const style = resolveDialectStyle(dialect);
  const safeLimit = Number.isFinite(limit)
    ? Math.max(1, Math.min(10_000, Math.floor(limit)))
    : 100;
  const tableRef = quoteDialectTable(targetSchema, targetTable, style);
  const colRef = quoteDialectIdentifier(targetColumn.trim(), style);
  const predicate = formatDialectValuePredicate(colRef, rawValue, style);

  if (style === "mssql") {
    return `SELECT TOP ${safeLimit} * FROM ${tableRef} WHERE ${predicate};`;
  }
  if (style === "oracle") {
    return `SELECT * FROM ${tableRef} WHERE ${predicate} FETCH FIRST ${safeLimit} ROWS ONLY;`;
  }
  return `SELECT * FROM ${tableRef} WHERE ${predicate} LIMIT ${safeLimit};`;
}

/**
 * Build a safe, dialect-quoted SELECT query to inspect referencing child rows
 * for a primary/local key value (reverse FK navigation).
 */
export function buildReverseFkJumpQuery(
  fromSchema: string | undefined,
  fromTable: string,
  fromColumn: string,
  rawValue: unknown,
  dialect?: string,
  limit = 100,
): string {
  return buildFkJumpQuery(fromSchema, fromTable, fromColumn, rawValue, dialect, limit);
}

const ID_LIKE_COL_RE = /^(?:id|.*_id|pk|.*_pk)$/i;

/**
 * Auto-detect sensible default X (label/category) and Y (numeric metric) columns
 * for quick result-set charting.
 */
export function inferDefaultChartAxes(
  columns: readonly string[],
  rows: readonly (readonly unknown[])[],
): DefaultChartAxes {
  const colCount = columns.length;
  if (colCount === 0) {
    return { xColIndex: 0, yColIndex: null, numericColIndices: [] };
  }

  const sampleLimit = Math.min(rows.length, 200);
  const numericColIndices: number[] = [];

  for (let c = 0; c < colCount; c += 1) {
    let nonNull = 0;
    let numeric = 0;
    for (let r = 0; r < sampleLimit; r += 1) {
      const val = rows[r]?.[c];
      if (val === null || val === undefined) continue;
      nonNull += 1;
      if (parseNumericCellValue(val) !== null) {
        numeric += 1;
      }
    }
    if (nonNull > 0 && numeric / nonNull >= 0.8) {
      numericColIndices.push(c);
    }
  }

  if (numericColIndices.length === 0) {
    return { xColIndex: 0, yColIndex: null, numericColIndices: [] };
  }

  // Prefer a non-ID numeric column for Y if one exists
  const preferredY =
    numericColIndices.find((idx) => !ID_LIKE_COL_RE.test(columns[idx] ?? "")) ??
    numericColIndices[0] ??
    null;

  const numericSet = new Set(numericColIndices);
  let xColIndex = 0;
  const firstCategorical = columns.findIndex((_, idx) => !numericSet.has(idx));
  if (firstCategorical !== -1) {
    xColIndex = firstCategorical;
  } else {
    const firstOther = columns.findIndex((_, idx) => idx !== preferredY);
    xColIndex = firstOther !== -1 ? firstOther : 0;
  }

  return {
    xColIndex,
    yColIndex: preferredY,
    numericColIndices,
  };
}

/**
 * Extract clean numeric chart data points from tabular query results,
 * safely coercing numeric strings/BigInts and capping points for smooth SVG rendering.
 */
export function prepareChartSeries(
  columns: readonly string[],
  rows: readonly (readonly unknown[])[],
  xColIndex: number,
  yColIndex: number,
  maxPoints = 60,
): ChartSeriesResult {
  const safeMax = Number.isFinite(maxPoints)
    ? Math.max(1, Math.min(500, Math.floor(maxPoints)))
    : 60;
  const xColumn = columns[xColIndex] ?? `Column ${xColIndex + 1}`;
  const yColumn = columns[yColIndex] ?? `Column ${yColIndex + 1}`;

  const points: ChartPoint[] = [];
  let validCount = 0;
  let minValue = Number.POSITIVE_INFINITY;
  let maxValue = Number.NEGATIVE_INFINITY;
  let sumValue = 0;

  for (let r = 0; r < rows.length; r += 1) {
    const row = rows[r];
    if (!row) continue;
    const yVal = parseNumericCellValue(row[yColIndex]);
    if (yVal === null) continue;

    validCount += 1;
    if (points.length < safeMax) {
      const rawX = row[xColIndex];
      const rawLabel =
        rawX === null || rawX === undefined ? "(NULL)" : String(rawX);
      const label = rawLabel.length > 32 ? `${rawLabel.slice(0, 31)}…` : rawLabel;
      points.push({
        label,
        rawLabel,
        value: yVal,
        sourceRowCount: 1,
      });
      if (yVal < minValue) minValue = yVal;
      if (yVal > maxValue) maxValue = yVal;
      sumValue += yVal;
    }
  }

  return {
    xColumn,
    yColumn,
    points,
    totalInputRows: rows.length,
    truncated: validCount > safeMax,
    minValue: points.length > 0 ? minValue : 0,
    maxValue: points.length > 0 ? maxValue : 0,
    sumValue,
  };
}

/**
 * Compute deterministic cumulative `left` pixel offsets for sticky pinned columns,
 * accounting for the leading row-index gutter column.
 */
export function computePinnedColumnOffsets(
  columnNames: readonly string[],
  pinnedColumns: ReadonlySet<string>,
  columnWidths: Record<string, number>,
  defaultWidth: number,
  gutterWidth: number = DEFAULT_ROW_GUTTER_WIDTH,
): Record<string, number> {
  const offsets: Record<string, number> = {};
  const safeDefault = Number.isFinite(defaultWidth) && defaultWidth > 0 ? defaultWidth : 184;
  let left = Number.isFinite(gutterWidth) && gutterWidth >= 0 ? gutterWidth : 0;

  for (let i = 0; i < columnNames.length; i += 1) {
    const name = columnNames[i];
    if (name === undefined || !pinnedColumns.has(name)) continue;
    offsets[name] = left;
    const w = columnWidths[name];
    left += typeof w === "number" && Number.isFinite(w) && w > 0 ? w : safeDefault;
  }

  return offsets;
}
