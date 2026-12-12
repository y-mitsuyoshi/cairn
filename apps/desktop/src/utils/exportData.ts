import type { DecodedArrowPage, EngineId } from "../ipc/tauriClient";
import { flattenDocuments } from "./documentUtils";
import type { SpannerDialectKind } from "./sqlUtils";

export type ExportFormat = "csv" | "json" | "ndjson" | "sql";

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

/**
 * Escape a cell value as a safe SQL literal (or `NULL`).
 * Strips NUL bytes and escapes backslashes for MySQL/MariaDB/TiDB/ClickHouse/BigQuery/Spanner GoogleSQL.
 */
export function formatSqlLiteral(
  value: string | null,
  engine?: EngineId,
  spannerDialect?: SpannerDialectKind,
): string {
  if (value === null) {
    return "NULL";
  }
  let safe = value.replace(/\0/g, "");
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
    const records = page.rows.map((row) => {
      const obj: Record<string, string | null> = {};
      cols.forEach((col, idx) => {
        obj[col] = row[idx] ?? null;
      });
      return obj;
    });
    return JSON.stringify(records, null, 2);
  }

  if (format === "ndjson") {
    return page.rows
      .map((row) => {
        const obj: Record<string, string | null> = {};
        cols.forEach((col, idx) => {
          obj[col] = row[idx] ?? null;
        });
        return JSON.stringify(obj);
      })
      .join("\n");
  }

  const engine = options?.engine ?? "sqlite";
  const spannerDialect = options?.spannerDialect;
  const tableIdent = quoteQualifiedTableName(
    options?.tableName ?? "exported_table",
    engine,
    spannerDialect,
  );
  const colIdents = cols.map((c) => quoteSqlIdentifier(c, engine, spannerDialect)).join(", ");
  return page.rows
    .map((row) => {
      const vals = cols
        .map((_, idx) => formatSqlLiteral(row[idx] ?? null, engine, spannerDialect))
        .join(", ");
      return `INSERT INTO ${tableIdent} (${colIdents}) VALUES (${vals});`;
    })
    .join("\n");
}

/** DataGrip Copy As: TSV with spreadsheet formula guard (defaults ON). */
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

/** DataGrip Copy As: GitHub-Flavored Markdown table with pipe & newline escaping. */
export function formatAsMarkdownTable(columns: string[], rows: (string | null)[][]): string {
  const escMd = (v: string | null): string => {
    if (v === null) return "NULL";
    return v.replace(/\|/g, "\\|").replace(/\r?\n/g, "<br>");
  };
  const header = `| ${columns.map((c) => escMd(c)).join(" | ")} |`;
  const sep = `| ${columns.map(() => "---").join(" | ")} |`;
  const body = rows.map((row) => `| ${columns.map((_, idx) => escMd(row[idx] ?? null)).join(" | ")} |`);
  return [header, sep, ...body].join("\n");
}

const PURE_NUMERIC_LITERAL_RE = /^-?(?:0|[1-9]\d*)(?:\.\d+)?$/;

/** DataGrip Copy As: deduplicated SQL `IN (...)` list with unquoted numbers and NULL warning count. */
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
