import type { DecodedArrowPage, EngineId } from "../ipc/tauriClient";
import { flattenDocuments } from "./documentUtils";
import { buildXlsxBytes, formatMarkdownTable } from "./exportFormats";
import type { SpannerDialectKind } from "./sqlUtils";

export { buildXlsxBytes, formatMarkdownTable };

export type ExportFormat = "csv" | "json" | "ndjson" | "sql" | "xlsx" | "md";
export type TextExportFormat = "csv" | "json" | "ndjson" | "sql" | "md";
export type BackendExportFormat = "csv" | "json" | "ndjson" | "sql";

export const XLSX_MIME_TYPE =
  "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

/** Warn users before attempting to copy huge result buffers to the clipboard. */
export const COPY_ROW_WARN_LIMIT = 10_000;

function usesBacktickQuoting(engine: EngineId, spannerDialect?: SpannerDialectKind): boolean {
  if (
    engine === "mysql" ||
    engine === "maria_db" ||
    engine === "ti_db" ||
    engine === "click_house" ||
    engine === "big_query"
  ) {
    return true;
  }
  if (engine === "cloud_spanner" && spannerDialect !== "postgres") {
    return true;
  }
  return false;
}

function usesBracketQuoting(engine: EngineId): boolean {
  return engine === "sql_server";
}

function usesBackslashEscapes(
  engine?: EngineId,
  spannerDialect?: SpannerDialectKind,
): boolean {
  if (!engine) {
    return false;
  }
  return usesBacktickQuoting(engine, spannerDialect);
}

/** Quote a single SQL identifier safely according to target database engine dialect. */
export function quoteSqlIdentifier(
  ident: string,
  engine: EngineId,
  spannerDialect?: SpannerDialectKind,
): string {
  const clean = ident.replace(/\0/g, "");
  if (usesBracketQuoting(engine)) {
    return `[${clean.replace(/]/g, "]]")}]`;
  }
  if (usesBacktickQuoting(engine, spannerDialect)) {
    return `\`${clean.replace(/`/g, "``")}\``;
  }
  return `"${clean.replace(/"/g, '""')}"`;
}

/** Quote a possibly schema-qualified table identifier (e.g. `public.users` -> `"public"."users"`). */
export function quoteQualifiedTableName(
  tableName: string,
  engine: EngineId,
  spannerDialect?: SpannerDialectKind,
): string {
  const trimmed = tableName.trim();
  if (!trimmed) {
    return quoteSqlIdentifier("untitled_table", engine, spannerDialect);
  }
  const parts = trimmed
    .split(".")
    .map((p) => p.replace(/^["`[]|["`\]]$/g, "").trim())
    .filter((p) => p.length > 0);
  if (parts.length === 0) {
    return quoteSqlIdentifier(trimmed, engine, spannerDialect);
  }
  return parts.map((seg) => quoteSqlIdentifier(seg, engine, spannerDialect)).join(".");
}

function unwrapTypeModifiers(raw: string): string {
  let s = raw.trim();
  // Unwrap ClickHouse Nullable(...) / LowCardinality(...) wrappers iteratively
  let changed = true;
  while (changed) {
    changed = false;
    const match = /^(?:nullable|lowcardinality)\s*\((.*)\)$/i.exec(s);
    if (match?.[1]) {
      s = match[1].trim();
      changed = true;
    }
  }
  return s;
}

const NUMERIC_SQL_TYPE_RE =
  /^(?:unsigned\s+)?(?:(?:tiny|small|medium|big)?int(?:eger)?\d*|u?int\d*|float\d*|double(?:\s+precision)?|real|decimal\d*|bigdecimal|numeric|bignumeric|number|smallmoney|money|(?:small|big)?serial)(?:\s*\([^)]*\))?(?:\s+unsigned)?$/i;

const BOOLEAN_SQL_TYPE_RE = /^(?:bool(?:ean)?|bit(?:\s*\(\s*1\s*\))?)$/i;

const SAFE_SQL_NUMERIC_LITERAL_RE = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?$/;

const STRICTLY_TYPED_SQL_ENGINES: ReadonlySet<EngineId> = new Set<EngineId>([
  "cloud_spanner",
  "big_query",
  "click_house",
  "cassandra",
  "duck_db",
  "snowflake",
  "athena",
  "oracle",
  "sql_server",
]);

/** Returns true if a SQL or Arrow data type name represents a numeric column. */
export function isNumericSqlType(dataType?: string | null): boolean {
  if (!dataType) return false;
  return NUMERIC_SQL_TYPE_RE.test(unwrapTypeModifiers(dataType));
}

/** Returns true if a SQL or Arrow data type name represents a boolean column. */
export function isBooleanSqlType(dataType?: string | null): boolean {
  if (!dataType) return false;
  return BOOLEAN_SQL_TYPE_RE.test(unwrapTypeModifiers(dataType));
}

/** Returns true for SQL engines that reject string-quoted literals for numeric/boolean columns. */
export function isStrictlyTypedSqlEngine(engine?: EngineId): boolean {
  return engine ? STRICTLY_TYPED_SQL_ENGINES.has(engine) : false;
}

/**
 * Format a cell value as a safe SQL literal (or `NULL`).
 * - When `dataType` indicates a numeric or boolean column and `value` is a safe literal
 *   of that type, emits an unquoted numeric or boolean literal so strongly typed engines
 *   (Cloud Spanner, BigQuery, ClickHouse, Snowflake, etc.) accept DML without type errors.
 * - Preserves lossless precision for >15-digit integers without JS Number conversion.
 * - Falls back to safely escaped single-quoted string literals (stripping NUL bytes and
 *   escaping backslashes on MySQL/MariaDB/TiDB/ClickHouse/BigQuery/Spanner GoogleSQL).
 */
export function formatSqlLiteral(
  value: string | null,
  engine?: EngineId,
  spannerDialect?: SpannerDialectKind,
  dataType?: string | null,
): string {
  if (value === null) {
    return "NULL";
  }
  const clean = value.replace(/\0/g, "");
  if (dataType) {
    const trimmed = clean.trim();
    if (isBooleanSqlType(dataType)) {
      const lower = trimmed.toLowerCase();
      if (lower === "true" || lower === "1") {
        return engine === "sql_server" ? "1" : "TRUE";
      }
      if (lower === "false" || lower === "0") {
        return engine === "sql_server" ? "0" : "FALSE";
      }
    } else if (isNumericSqlType(dataType) && SAFE_SQL_NUMERIC_LITERAL_RE.test(trimmed)) {
      return trimmed;
    }
  }
  let safe = clean;
  if (usesBackslashEscapes(engine, spannerDialect)) {
    safe = safe.replace(/\\/g, "\\\\");
  }
  safe = safe.replace(/'/g, "''");
  return `'${safe}'`;
}

/**
 * Neutralize spreadsheet CSV/TSV formula injection (M7).
 * Guards leading `=`, `+`, `-`, `@`, `\t`, `\r`, `\n`, as well as leading whitespace
 * followed by a formula trigger character (e.g. `"  =SUM(A1)"` or `"\n=1+1"`).
 */
export function guardSpreadsheetFormula(value: string): string {
  if (/^[=+\-@\t\r\n]/.test(value)) {
    return `'${value}`;
  }
  const trimmed = value.trimStart();
  if (trimmed.length > 0 && /^[=+\-@]/.test(trimmed)) {
    return `'${value}`;
  }
  return value;
}

function escapeCsvCell(value: string | null, formulaGuard = true): string {
  if (value === null) {
    return "";
  }
  const out = formulaGuard ? guardSpreadsheetFormula(value) : value;
  if (out.includes(",") || out.includes('"') || out.includes("\n") || out.includes("\r")) {
    return `"${out.replace(/"/g, '""')}"`;
  }
  return out;
}

/**
 * Disambiguate duplicate column names (`id`, `id_2`, `id_3`, ...) so JOIN / alias collisions
 * never silently overwrite earlier columns when serializing rows to JSON objects.
 */
export function disambiguateColumnNames(
  columns: ReadonlyArray<string | { name: string }>,
): string[] {
  const used = new Set<string>();
  return columns.map((col, idx) => {
    const base = (typeof col === "string" ? col : col.name) || `column_${idx + 1}`;
    if (!used.has(base)) {
      used.add(base);
      return base;
    }
    let suffix = 2;
    let candidate = `${base}_${suffix}`;
    while (used.has(candidate)) {
      suffix += 1;
      candidate = `${base}_${suffix}`;
    }
    used.add(candidate);
    return candidate;
  });
}

/** Build a JSON-serializable row object while preserving duplicate column names cleanly. */
export function buildRowJsonObject(
  columns: ReadonlyArray<string | { name: string }>,
  rowValues: ReadonlyArray<string | null>,
): Record<string, string | null> {
  const keys = disambiguateColumnNames(columns);
  const obj: Record<string, string | null> = {};
  for (let idx = 0; idx < keys.length; idx += 1) {
    obj[keys[idx]!] = rowValues[idx] ?? null;
  }
  return obj;
}

/**
 * Export decoded Arrow result page to CSV (RFC 4180), JSON, NDJSON, or SQL INSERT script.
 * Security (M7): `csvFormulaGuard` defaults to `true`.
 */
export function exportArrowPage(
  page: DecodedArrowPage,
  format: ExportFormat,
  options?: {
    tableName?: string;
    engine?: EngineId;
    spannerDialect?: SpannerDialectKind;
    csvFormulaGuard?: boolean;
    /** Emit unquoted numeric/boolean literals based on Arrow column types (auto-enabled for strictly typed engines). */
    typedLiterals?: boolean;
  },
): string {
  const cols = page.columns.map((c) => c.name);
  const formulaGuard = options?.csvFormulaGuard ?? true;

  if (format === "csv") {
    const lines: string[] = [cols.map((c) => escapeCsvCell(c, formulaGuard)).join(",")];
    for (const row of page.rows) {
      lines.push(cols.map((_, idx) => escapeCsvCell(row[idx] ?? null, formulaGuard)).join(","));
    }
    return lines.join("\n");
  }

  if (format === "json") {
    const records = page.rows.map((row) => buildRowJsonObject(cols, row));
    return JSON.stringify(records, null, 2);
  }

  if (format === "ndjson") {
    return page.rows.map((row) => JSON.stringify(buildRowJsonObject(cols, row))).join("\n");
  }

  if (format === "md") {
    return formatMarkdownTable(cols, page.rows);
  }

  if (format === "xlsx") {
    // Text fallback for callers expecting a string; binary callers should use exportArrowPageXlsx.
    return formatMarkdownTable(cols, page.rows);
  }

  const engine = options?.engine ?? "sqlite";
  const spannerDialect = options?.spannerDialect;
  const useTypedLiterals =
    options?.typedLiterals !== undefined
      ? options.typedLiterals
      : isStrictlyTypedSqlEngine(engine);
  const tableIdent = quoteQualifiedTableName(
    options?.tableName ?? "exported_table",
    engine,
    spannerDialect,
  );
  const colIdents = cols.map((c) => quoteSqlIdentifier(c, engine, spannerDialect)).join(", ");
  return page.rows
    .map((row) => {
      const vals = cols
        .map((_, idx) =>
          formatSqlLiteral(
            row[idx] ?? null,
            engine,
            spannerDialect,
            useTypedLiterals ? page.columns[idx]?.typeLabel : undefined,
          ),
        )
        .join(", ");
      return `INSERT INTO ${tableIdent} (${colIdents}) VALUES (${vals});`;
    })
    .join("\n");
}

const NUMERIC_ARROW_TYPE_RE = /(?:^|\b)(?:u?int\d*|float\d*|double|real|decimal|numeric|number)\b/i;

/**
 * Export a decoded Arrow page to a valid ECMA-376 `.xlsx` workbook buffer.
 * Safe finite numbers (<= 15 significant digits) in numeric Arrow columns are written as
 * native Excel numbers; long integer IDs and all strings remain lossless inline strings
 * with formula-injection neutralization.
 */
export function exportArrowPageXlsx(page: DecodedArrowPage, sheetName = "Sheet1"): Uint8Array {
  const cols = page.columns.map((c) => c.name);
  const isNumericCol = page.columns.map((c) => NUMERIC_ARROW_TYPE_RE.test(c.typeLabel));
  const typedRows: unknown[][] = page.rows.map((row) =>
    cols.map((_, idx) => {
      const cell = row[idx] ?? null;
      if (cell === null) return null;
      if (isNumericCol[idx]) {
        const trimmed = cell.trim();
        if (
          trimmed.length > 0 &&
          trimmed.length <= 15 &&
          PURE_NUMERIC_LITERAL_RE.test(trimmed)
        ) {
          const parsed = Number(trimmed);
          if (Number.isFinite(parsed)) {
            return parsed;
          }
        }
      }
      return cell;
    }),
  );
  return buildXlsxBytes(cols, typedRows, sheetName);
}

/** Grid Copy As: TSV with spreadsheet formula guard (defaults ON). */
export function formatAsTsv(
  columns: string[],
  rows: (string | null)[][],
  formulaGuard = true,
): string {
  const cleanCell = (v: string | null): string => {
    if (v === null) return "";
    const guarded = formulaGuard ? guardSpreadsheetFormula(v) : v;
    return guarded.replace(/\t/g, " ").replace(/\r?\n/g, " ");
  };
  const lines = [columns.map((c) => cleanCell(c)).join("\t")];
  for (const row of rows) {
    lines.push(columns.map((_, idx) => cleanCell(row[idx] ?? null)).join("\t"));
  }
  return lines.join("\n");
}

/** Grid Copy As: GitHub-Flavored Markdown table with pipe & newline escaping. */
export function formatAsMarkdownTable(columns: string[], rows: (string | null)[][]): string {
  return formatMarkdownTable(columns, rows);
}

const PURE_NUMERIC_LITERAL_RE = /^-?(?:0|[1-9]\d*)(?:\.\d+)?$/;

/** Grid Copy As: deduplicated SQL `IN (...)` list with unquoted numbers and NULL warning count. */
export function formatAsSqlInClause(
  values: (string | null)[],
  engine: EngineId = "postgres",
  spannerDialect?: SpannerDialectKind,
): { sql: string; valueCount: number; skippedNulls: number } {
  const seen = new Set<string>();
  const literals: string[] = [];
  let skippedNulls = 0;

  for (const raw of values) {
    if (raw === null) {
      skippedNulls += 1;
      continue;
    }
    if (seen.has(raw)) {
      continue;
    }
    seen.add(raw);
    const trimmed = raw.trim();
    if (PURE_NUMERIC_LITERAL_RE.test(trimmed) && trimmed.length <= 18) {
      literals.push(trimmed);
    } else {
      literals.push(formatSqlLiteral(raw, engine, spannerDialect));
    }
  }

  return {
    sql: `IN (${literals.join(", ")})`,
    valueCount: literals.length,
    skippedNulls,
  };
}

/** Export MongoDB / Document Extended JSON documents to JSON, NDJSON, or flattened CSV. */
export function exportDocuments(
  docs: Record<string, unknown>[],
  format: "json" | "ndjson" | "csv",
  csvFormulaGuard = true,
): string {
  if (format === "json") {
    return JSON.stringify(docs, null, 2);
  }
  if (format === "ndjson") {
    return docs.map((d) => JSON.stringify(d)).join("\n");
  }
  const flat = flattenDocuments(docs);
  const lines: string[] = [flat.columns.map((c) => escapeCsvCell(c, csvFormulaGuard)).join(",")];
  for (const row of flat.rows) {
    lines.push(
      flat.columns.map((_, idx) => escapeCsvCell(row[idx] ?? null, csvFormulaGuard)).join(","),
    );
  }
  return lines.join("\n");
}

/**
 * Trigger a browser/WebView text file download with deferred Object URL revocation
 * so WKWebView / WebView2 downloads never truncate to 0 bytes.
 */
export function downloadTextFile(
  content: string,
  filename: string,
  mimeType = "text/plain;charset=utf-8",
): void {
  if (typeof Blob === "undefined" || typeof URL.createObjectURL !== "function") {
    return;
  }
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => {
    URL.revokeObjectURL(url);
  }, 1000);
}

/**
 * Trigger a browser/WebView binary file download (e.g. `.xlsx`) with deferred Object URL revocation.
 */
export function downloadBinaryFile(
  bytes: Uint8Array,
  filename: string,
  mimeType = XLSX_MIME_TYPE,
): void {
  if (typeof Blob === "undefined" || typeof URL.createObjectURL !== "function") {
    return;
  }
  const copy = new Uint8Array(bytes.byteLength);
  copy.set(bytes);
  const blob = new Blob([copy], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => {
    URL.revokeObjectURL(url);
  }, 1000);
}
