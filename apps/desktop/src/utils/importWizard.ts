import {
  escapeSqlStringLiteral,
  isBracketDialect,
  isOracleDialect,
  quoteDialectIdentifier,
  quoteDialectTable,
} from "./queryBuilder";

export type ImportFormat = "csv" | "tsv" | "json" | "ndjson";
export type InferredImportType = "integer" | "number" | "boolean" | "timestamp" | "json" | "text";
export type ImportWriteMode = "insert" | "upsert" | "ignore";
export type ImportCellValue = string | number | boolean | null;

export interface ParsedImportPayload {
  headers: string[];
  rows: ImportCellValue[][];
  inferredTypes: Record<string, InferredImportType>;
  warnings: string[];
}

export interface ImportColumnMapping {
  sourceColumn: string;
  targetColumn: string;
  inferredType?: InferredImportType | undefined;
}

export interface BuildImportSqlOptions {
  targetSchema?: string | undefined;
  targetTable: string;
  mappings: ReadonlyArray<ImportColumnMapping>;
  rows: ReadonlyArray<ReadonlyArray<ImportCellValue>>;
  sourceHeaders?: ReadonlyArray<string> | undefined;
  dialect?: string | undefined;
  mode: ImportWriteMode;
  conflictColumns?: ReadonlyArray<string> | undefined;
  batchSize?: number | undefined;
}

const STRICT_INT_RE = /^-?\d+$/;
const STRICT_NUMBER_RE = /^-?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/;
const ISO_TIMESTAMP_RE =
  /^\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?)?$/;

interface DelimitedCell {
  value: string;
  quoted: boolean;
}

/**
 * RFC 4180 compliant delimited text parser (CSV / TSV).
 * Properly handles quoted delimiters, escaped double quotes (`""`), CRLF / LF / CR newlines,
 * and distinguishes quoted empty strings (`""`) from unquoted empty fields (`null`).
 */
function parseDelimitedText(raw: string, delimiter: "," | "\t"): DelimitedCell[][] {
  const input = raw.replace(/^\uFEFF/, "");
  const records: DelimitedCell[][] = [];
  let row: DelimitedCell[] = [];
  let field = "";
  let inQuotes = false;
  let fieldQuoted = false;
  let i = 0;
  const len = input.length;

  while (i < len) {
    const ch = input[i]!;
    if (inQuotes) {
      if (ch === '"') {
        if (input[i + 1] === '"') {
          field += '"';
          i += 2;
        } else {
          inQuotes = false;
          i += 1;
        }
      } else {
        field += ch;
        i += 1;
      }
      continue;
    }

    if (ch === '"' && field.length === 0 && !fieldQuoted) {
      inQuotes = true;
      fieldQuoted = true;
      i += 1;
      continue;
    }
    if (ch === delimiter) {
      row.push({ value: field, quoted: fieldQuoted });
      field = "";
      fieldQuoted = false;
      i += 1;
      continue;
    }
    if (ch === "\r" || ch === "\n") {
      row.push({ value: field, quoted: fieldQuoted });
      field = "";
      fieldQuoted = false;
      records.push(row);
      row = [];
      if (ch === "\r" && input[i + 1] === "\n") {
        i += 2;
      } else {
        i += 1;
      }
      continue;
    }
    field += ch;
    i += 1;
  }

  if (field.length > 0 || fieldQuoted || row.length > 0) {
    row.push({ value: field, quoted: fieldQuoted });
    records.push(row);
  }

  // Drop trailing completely empty unquoted line
  while (
    records.length > 0 &&
    records[records.length - 1]!.length === 1 &&
    !records[records.length - 1]![0]!.quoted &&
    records[records.length - 1]![0]!.value === ""
  ) {
    records.pop();
  }

  return records;
}

function normalizeJsonValue(value: unknown): ImportCellValue {
  if (value === null || value === undefined) return null;
  if (typeof value === "boolean" || typeof value === "number" || typeof value === "string") {
    return value;
  }
  return JSON.stringify(value);
}

function inferColumnType(values: ReadonlyArray<ImportCellValue>): InferredImportType {
  const samples: ImportCellValue[] = [];
  for (const v of values) {
    if (v === null || v === undefined) continue;
    if (typeof v === "string" && v.trim() === "") continue;
    samples.push(v);
    if (samples.length >= 200) break;
  }
  if (samples.length === 0) return "text";

  const isAllBoolean = samples.every(
    (v) =>
      typeof v === "boolean" ||
      (typeof v === "string" && /^(true|false)$/i.test(v.trim())),
  );
  if (isAllBoolean) return "boolean";

  const isAllInteger = samples.every(
    (v) =>
      (typeof v === "number" && Number.isInteger(v)) ||
      (typeof v === "string" && STRICT_INT_RE.test(v.trim())),
  );
  if (isAllInteger) return "integer";

  const isAllNumber = samples.every(
    (v) =>
      (typeof v === "number" && Number.isFinite(v)) ||
      (typeof v === "string" && STRICT_NUMBER_RE.test(v.trim())),
  );
  if (isAllNumber) return "number";

  const isAllTimestamp = samples.every(
    (v) => typeof v === "string" && ISO_TIMESTAMP_RE.test(v.trim()),
  );
  if (isAllTimestamp) return "timestamp";

  const isAllJson = samples.every((v) => {
    if (typeof v !== "string") return false;
    const t = v.trim();
    if (!(t.startsWith("{") && t.endsWith("}")) && !(t.startsWith("[") && t.endsWith("]"))) {
      return false;
    }
    try {
      JSON.parse(t);
      return true;
    } catch {
      return false;
    }
  });
  if (isAllJson) return "json";

  return "text";
}

function buildInferredTypes(
  headers: ReadonlyArray<string>,
  rows: ReadonlyArray<ReadonlyArray<ImportCellValue>>,
): Record<string, InferredImportType> {
  const types: Record<string, InferredImportType> = {};
  headers.forEach((header, idx) => {
    const colValues = rows.map((r) => r[idx] ?? null);
    types[header] = inferColumnType(colValues);
  });
  return types;
}

/**
 * Parse raw CSV, TSV, JSON array, or NDJSON text into tabular headers, rows,
 * inferred column types, and non-fatal parse warnings.
 */
export function parseImportPayload(rawText: string, format: ImportFormat): ParsedImportPayload {
  const warnings: string[] = [];
  const trimmed = rawText.replace(/^\uFEFF/, "").trim();
  if (!trimmed) {
    return { headers: [], rows: [], inferredTypes: {}, warnings: ["Input is empty."] };
  }

  if (format === "csv" || format === "tsv") {
    const delimiter = format === "tsv" ? "\t" : ",";
    const records = parseDelimitedText(rawText, delimiter);
    if (records.length === 0) {
      return { headers: [], rows: [], inferredTypes: {}, warnings: ["No records found."] };
    }
    const rawHeaders = records[0] ?? [];
    const headers = rawHeaders.map((h, i) => {
      const clean = h.value.trim();
      return clean || `column_${i + 1}`;
    });

    const rows: ImportCellValue[][] = [];
    for (let r = 1; r < records.length; r += 1) {
      const rec = records[r]!;
      if (rec.length !== headers.length) {
        warnings.push(
          `Row ${r} has ${rec.length} values (expected ${headers.length}).`,
        );
      }
      const normalized: ImportCellValue[] = headers.map((_h, cIdx) => {
        const cell = rec[cIdx];
        if (cell === undefined) return null;
        // Preserve quoted empty string `""` as `""`; unquoted empty field becomes SQL NULL.
        if (!cell.quoted && cell.value === "") return null;
        return cell.value;
      });
      rows.push(normalized);
    }

    return {
      headers,
      rows,
      inferredTypes: buildInferredTypes(headers, rows),
      warnings,
    };
  }

  if (format === "json") {
    let parsed: unknown;
    try {
      parsed = JSON.parse(trimmed);
    } catch (err) {
      return {
        headers: [],
        rows: [],
        inferredTypes: {},
        warnings: [`Invalid JSON: ${err instanceof Error ? err.message : String(err)}`],
      };
    }

    const items = Array.isArray(parsed)
      ? parsed
      : typeof parsed === "object" && parsed !== null
        ? (warnings.push("Top-level JSON object was wrapped as a 1-row array."), [parsed])
        : [];

    if (items.length === 0) {
      return { headers: [], rows: [], inferredTypes: {}, warnings: [...warnings, "JSON array contains no rows."] };
    }

    const headerSet = new Set<string>();
    const objectRows: Array<Record<string, unknown>> = [];
    items.forEach((item, idx) => {
      if (typeof item === "object" && item !== null && !Array.isArray(item)) {
        const rec = item as Record<string, unknown>;
        for (const k of Object.keys(rec)) {
          headerSet.add(k);
        }
        objectRows.push(rec);
      } else {
        warnings.push(`Skipped non-object JSON item at index ${idx}.`);
      }
    });

    const headers = Array.from(headerSet);
    const rows: ImportCellValue[][] = objectRows.map((rec) =>
      headers.map((h) => normalizeJsonValue(rec[h])),
    );

    return {
      headers,
      rows,
      inferredTypes: buildInferredTypes(headers, rows),
      warnings,
    };
  }

  // NDJSON
  const lines = trimmed.split(/\r?\n/);
  const headerSet = new Set<string>();
  const objectRows: Array<Record<string, unknown>> = [];
  lines.forEach((line, idx) => {
    const clean = line.trim();
    if (!clean) return;
    try {
      const parsed = JSON.parse(clean) as unknown;
      if (typeof parsed === "object" && parsed !== null && !Array.isArray(parsed)) {
        const rec = parsed as Record<string, unknown>;
        for (const k of Object.keys(rec)) {
          headerSet.add(k);
        }
        objectRows.push(rec);
      } else {
        warnings.push(`Line ${idx + 1} is not a JSON object and was skipped.`);
      }
    } catch (err) {
      warnings.push(
        `Line ${idx + 1} failed to parse: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
  });

  const headers = Array.from(headerSet);
  const rows: ImportCellValue[][] = objectRows.map((rec) =>
    headers.map((h) => normalizeJsonValue(rec[h])),
  );

  return {
    headers,
    rows,
    inferredTypes: buildInferredTypes(headers, rows),
    warnings,
  };
}

function formatImportCellLiteral(
  value: ImportCellValue,
  inferredType: InferredImportType | undefined,
  dialect?: string,
): string {
  if (value === null || value === undefined) {
    return "NULL";
  }
  if (typeof value === "boolean") {
    if (isBracketDialect(dialect) || isOracleDialect(dialect)) {
      return value ? "1" : "0";
    }
    return value ? "TRUE" : "FALSE";
  }
  if (typeof value === "number") {
    return Number.isFinite(value) ? String(value) : "NULL";
  }

  const trimmed = value.trim();
  if (inferredType === "integer" && STRICT_INT_RE.test(trimmed)) {
    return trimmed;
  }
  if (inferredType === "number" && STRICT_NUMBER_RE.test(trimmed)) {
    return trimmed;
  }
  if (inferredType === "boolean" && /^(true|false)$/i.test(trimmed)) {
    const isTrue = trimmed.toLowerCase() === "true";
    if (isBracketDialect(dialect) || isOracleDialect(dialect)) {
      return isTrue ? "1" : "0";
    }
    return isTrue ? "TRUE" : "FALSE";
  }
  return escapeSqlStringLiteral(value, dialect);
}

function isSqliteDialect(dialect?: string): boolean {
  const d = (dialect ?? "").trim().toLowerCase();
  return d === "sqlite" || d === "libsql";
}

function isMysqlFamilyDialect(dialect?: string): boolean {
  const d = (dialect ?? "").trim().toLowerCase();
  return d === "mysql" || d === "maria_db" || d === "mariadb" || d === "ti_db" || d === "tidb";
}

function isPostgresOnConflictDialect(dialect?: string): boolean {
  const d = (dialect ?? "").trim().toLowerCase();
  return (
    d === "" ||
    d === "postgres" ||
    d === "postgresql" ||
    d === "cockroach_db" ||
    d === "cockroachdb" ||
    d === "redshift" ||
    d === "duck_db" ||
    d === "duckdb" ||
    d === "spanner_postgres" ||
    d === "ansi"
  );
}

function isAnsiMergeDialect(dialect?: string): boolean {
  const d = (dialect ?? "").trim().toLowerCase();
  return d === "big_query" || d === "bigquery" || d === "snowflake";
}

function buildMergeStatement(
  dialect: string,
  tableIdent: string,
  targetCols: readonly string[],
  effectiveConflictCols: readonly string[],
  updateCols: readonly string[],
  valueRows: readonly (readonly string[])[],
  mode: "upsert" | "ignore",
): string {
  const quotedColNames = targetCols.map((c) => quoteDialectIdentifier(c, dialect));
  const quotedCols = quotedColNames.join(", ");
  const onClause = effectiveConflictCols
    .map((c) => {
      const q = quoteDialectIdentifier(c, dialect);
      return `target.${q} = source.${q}`;
    })
    .join(" AND ");
  const updateClause =
    mode === "upsert" && updateCols.length > 0
      ? `\nWHEN MATCHED THEN UPDATE SET ${updateCols
          .map((c) => {
            const q = quoteDialectIdentifier(c, dialect);
            return `${q} = source.${q}`;
          })
          .join(", ")}`
      : "";
  const insertVals = quotedColNames.map((q) => `source.${q}`).join(", ");

  if (isBracketDialect(dialect)) {
    const tuples = valueRows.map((vals) => `(${vals.join(", ")})`).join(",\n  ");
    return `MERGE INTO ${tableIdent} AS target\nUSING (VALUES\n  ${tuples}\n) AS source (${quotedCols})\nON ${onClause}${updateClause}\nWHEN NOT MATCHED THEN INSERT (${quotedCols}) VALUES (${insertVals});`;
  }

  if (isOracleDialect(dialect)) {
    const selects = valueRows
      .map(
        (vals) =>
          `SELECT ${vals.map((v, idx) => `${v} AS ${quotedColNames[idx]}`).join(", ")} FROM DUAL`,
      )
      .join("\n  UNION ALL\n  ");
    return `MERGE INTO ${tableIdent} target\nUSING (\n  ${selects}\n) source\nON (${onClause})${updateClause}\nWHEN NOT MATCHED THEN INSERT (${quotedCols}) VALUES (${insertVals});`;
  }

  // BigQuery / Snowflake standard MERGE using SELECT ... UNION ALL
  const selects = valueRows
    .map(
      (vals) =>
        `SELECT ${vals.map((v, idx) => `${v} AS ${quotedColNames[idx]}`).join(", ")}`,
    )
    .join("\n  UNION ALL\n  ");
  return `MERGE INTO ${tableIdent} AS target\nUSING (\n  ${selects}\n) AS source\nON ${onClause}${updateClause}\nWHEN NOT MATCHED THEN INSERT (${quotedCols}) VALUES (${insertVals});`;
}

/**
 * Build safe, dialect-quoted batched INSERT / UPSERT / IGNORE SQL from mapped import rows.
 */
export function buildImportSql(options: BuildImportSqlOptions): string {
  const targetTable = options.targetTable.trim();
  if (!targetTable || options.rows.length === 0) {
    return "";
  }

  const activeMappings = options.mappings
    .map((m, idx) => {
      const sourceIdx = options.sourceHeaders
        ? options.sourceHeaders.indexOf(m.sourceColumn)
        : idx;
      return {
        ...m,
        targetColumn: m.targetColumn.trim(),
        sourceIdx,
      };
    })
    .filter((m) => m.targetColumn.length > 0 && m.sourceIdx >= 0);

  if (activeMappings.length === 0) {
    return "";
  }

  const dialect = options.dialect ?? "postgres";
  const tableIdent = quoteDialectTable(targetTable, options.targetSchema, dialect);
  const targetCols = activeMappings.map((m) => m.targetColumn);
  const quotedCols = targetCols.map((c) => quoteDialectIdentifier(c, dialect)).join(", ");
  const safeBatch = Math.max(1, Math.min(Math.floor(options.batchSize ?? 100) || 100, 1000));

  // Strictly match MySQL-family dialects only (never BigQuery, ClickHouse, Spanner GoogleSQL, or Athena).
  const mysqlFamily = isMysqlFamilyDialect(dialect);
  const sqliteFamily = isSqliteDialect(dialect);
  const pgConflictFamily = isPostgresOnConflictDialect(dialect);
  const mergeFamily =
    isBracketDialect(dialect) || isOracleDialect(dialect) || isAnsiMergeDialect(dialect);

  const conflictCols = (options.conflictColumns ?? [])
    .map((c) => c.trim())
    .filter((c) => c.length > 0);
  const effectiveConflictCols =
    conflictCols.length > 0 ? conflictCols : [targetCols[0]!];
  const conflictLower = new Set(effectiveConflictCols.map((c) => c.toLowerCase()));
  const updateCols = targetCols.filter((c) => !conflictLower.has(c.toLowerCase()));

  const statements: string[] = [];

  for (let start = 0; start < options.rows.length; start += safeBatch) {
    const chunk = options.rows.slice(start, start + safeBatch);
    const valueRows = chunk.map((row) =>
      activeMappings.map((m) =>
        formatImportCellLiteral(row[m.sourceIdx] ?? null, m.inferredType, dialect),
      ),
    );
    const tuples = valueRows.map((values) => `(${values.join(", ")})`);

    if (options.mode === "ignore") {
      if (mysqlFamily) {
        statements.push(
          `INSERT IGNORE INTO ${tableIdent} (${quotedCols})\nVALUES\n  ${tuples.join(",\n  ")};`,
        );
      } else if (sqliteFamily) {
        statements.push(
          `INSERT OR IGNORE INTO ${tableIdent} (${quotedCols})\nVALUES\n  ${tuples.join(",\n  ")};`,
        );
      } else if (pgConflictFamily) {
        statements.push(
          `INSERT INTO ${tableIdent} (${quotedCols})\nVALUES\n  ${tuples.join(",\n  ")}\nON CONFLICT DO NOTHING;`,
        );
      } else if (mergeFamily) {
        statements.push(
          buildMergeStatement(
            dialect,
            tableIdent,
            targetCols,
            effectiveConflictCols,
            updateCols,
            valueRows,
            "ignore",
          ),
        );
      } else {
        statements.push(
          `-- Dialect "${dialect}" does not support duplicate-ignore inserts; emitted standard INSERT\nINSERT INTO ${tableIdent} (${quotedCols})\nVALUES\n  ${tuples.join(",\n  ")};`,
        );
      }
      continue;
    }

    if (options.mode === "upsert") {
      if (mysqlFamily) {
        const colsToUpdate = updateCols.length > 0 ? updateCols : targetCols;
        const assignments = colsToUpdate
          .map((c) => {
            const q = quoteDialectIdentifier(c, dialect);
            return `${q} = VALUES(${q})`;
          })
          .join(", ");
        statements.push(
          `INSERT INTO ${tableIdent} (${quotedCols})\nVALUES\n  ${tuples.join(",\n  ")}\nON DUPLICATE KEY UPDATE ${assignments};`,
        );
      } else if (pgConflictFamily || sqliteFamily) {
        const conflictList = effectiveConflictCols
          .map((c) => quoteDialectIdentifier(c, dialect))
          .join(", ");
        if (updateCols.length === 0) {
          statements.push(
            `INSERT INTO ${tableIdent} (${quotedCols})\nVALUES\n  ${tuples.join(",\n  ")}\nON CONFLICT (${conflictList}) DO NOTHING;`,
          );
        } else {
          const assignments = updateCols
            .map((c) => {
              const q = quoteDialectIdentifier(c, dialect);
              return `${q} = EXCLUDED.${q}`;
            })
            .join(", ");
          statements.push(
            `INSERT INTO ${tableIdent} (${quotedCols})\nVALUES\n  ${tuples.join(",\n  ")}\nON CONFLICT (${conflictList}) DO UPDATE SET ${assignments};`,
          );
        }
      } else if (mergeFamily) {
        statements.push(
          buildMergeStatement(
            dialect,
            tableIdent,
            targetCols,
            effectiveConflictCols,
            updateCols,
            valueRows,
            "upsert",
          ),
        );
      } else {
        statements.push(
          `-- Dialect "${dialect}" does not support SQL UPSERT; emitted standard INSERT\nINSERT INTO ${tableIdent} (${quotedCols})\nVALUES\n  ${tuples.join(",\n  ")};`,
        );
      }
      continue;
    }

    statements.push(
      `INSERT INTO ${tableIdent} (${quotedCols})\nVALUES\n  ${tuples.join(",\n  ")};`,
    );
  }

  return statements.join("\n\n");
}
