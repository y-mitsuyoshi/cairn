import type { EngineId, ParamBindValue, QueryParamSpec, RelationalSchema, TableMeta } from "../ipc/tauriClient";
import { formatSqlLiteral, quoteQualifiedTableName, quoteSqlIdentifier } from "./exportData";

export type SpannerDialectKind = "google_sql" | "postgres";

export interface InferredTableTarget {
  tableName: string;
  namespace?: string;
  pkColumns: string[];
}

export type CellDisplayCategory =
  | "null"
  | "bigint"
  | "decimal"
  | "numeric"
  | "binary"
  | "json"
  | "bool"
  | "timestamp"
  | "text";

export type VisualFilterOperator =
  | "="
  | "!="
  | ">"
  | ">="
  | "<"
  | "<="
  | "LIKE"
  | "ILIKE"
  | "IS NULL"
  | "IS NOT NULL"
  | "IN";

export interface VisualFilterChip {
  id: string;
  column: string;
  operator: VisualFilterOperator;
  value: string;
}

export interface VisualSortChip {
  id: string;
  column: string;
  direction: "ASC" | "DESC";
}

export interface VisualBrowseSqlOptions {
  tableName: string;
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  filters: VisualFilterChip[];
  sorts: VisualSortChip[];
  limit?: number | undefined;
}

export function engineToSqlDialect(
  engine: EngineId | undefined,
  spannerDialect?: SpannerDialectKind,
): string {
  switch (engine) {
    case "postgres":
      return "postgres";
    case "mysql":
    case "maria_db":
    case "ti_db":
      return "mysql";
    case "sqlite":
      return "sqlite";
    case "cloud_spanner":
      return spannerDialect === "postgres" ? "postgres" : "spanner_google_sql";
    default:
      return "ansi";
  }
}

export function findTableMeta(
  schema: RelationalSchema | null | undefined,
  rawTableName: string,
): { namespace: string; table: TableMeta } | null {
  if (!schema || !rawTableName.trim()) {
    return null;
  }
  const cleaned = rawTableName
    .trim()
    .split(".")
    .map((part) => part.replace(/^["`[]|["`\]]$/g, "").trim())
    .filter((p) => p.length > 0);

  if (cleaned.length === 0) {
    return null;
  }

  if (cleaned.length >= 2) {
    const nsName = cleaned[cleaned.length - 2] ?? "";
    const tblName = cleaned[cleaned.length - 1] ?? "";
    for (const ns of schema.namespaces) {
      if (ns.name.toLowerCase() === nsName.toLowerCase()) {
        const match = ns.tables.find((t) => t.name.toLowerCase() === tblName.toLowerCase());
        if (match) {
          return { namespace: ns.name, table: match };
        }
      }
    }
  }

  const target = (cleaned[cleaned.length - 1] ?? "").toLowerCase();
  for (const ns of schema.namespaces) {
    const match = ns.tables.find((t) => t.name.toLowerCase() === target);
    if (match) {
      return { namespace: ns.name, table: match };
    }
  }
  return null;
}

/**
 * Infer the primary target table and its real PK columns from a SQL query + introspected schema.
 */
export function inferTargetTableFromSql(
  sql: string,
  schema: RelationalSchema | null | undefined,
): InferredTableTarget | null {
  const stripped = sql
    .replace(/--[^\n]*/g, " ")
    .replace(/\/\*[\s\S]*?\*\//g, " ")
    .trim();

  const match = /\bFROM\s+((?:["`\[]?[A-Za-z0-9_$-]+["`\]]?\.)?["`\[]?[A-Za-z0-9_$-]+["`\]]?)/i.exec(
    stripped,
  );
  const rawIdent = match?.[1];
  if (!rawIdent) {
    return null;
  }

  const segments = rawIdent
    .split(".")
    .map((part) => part.replace(/^["`[]|["`\]]$/g, "").trim())
    .filter((p) => p.length > 0);
  if (segments.length === 0) {
    return null;
  }

  const tablePart = segments[segments.length - 1] ?? "";
  const nsPart = segments.length >= 2 ? segments[segments.length - 2] : undefined;
  const qualified = nsPart ? `${nsPart}.${tablePart}` : tablePart;

  const meta = findTableMeta(schema, qualified);
  if (meta) {
    const pkCols = meta.table.columns.filter((c) => c.is_primary_key).map((c) => c.name);
    const shouldQualify =
      Boolean(nsPart) ||
      (meta.namespace !== "main" && meta.namespace !== "public" && meta.namespace !== "");
    return {
      tableName: shouldQualify ? `${meta.namespace}.${meta.table.name}` : meta.table.name,
      namespace: meta.namespace,
      pkColumns: pkCols,
    };
  }

  return {
    tableName: qualified,
    ...(nsPart ? { namespace: nsPart } : {}),
    pkColumns: [],
  };
}

export function listSchemaTableNames(schema: RelationalSchema | null | undefined): string[] {
  if (!schema) {
    return [];
  }
  const names: string[] = [];
  for (const ns of schema.namespaces) {
    const qualify = ns.name !== "main" && ns.name !== "public" && ns.name !== "";
    for (const t of ns.tables) {
      names.push(qualify ? `${ns.name}.${t.name}` : t.name);
    }
  }
  return names;
}

const INTEGER_RE = /^-?\d+$/;

/**
 * Lossless cell comparator that compares 64-bit / arbitrary integer strings with BigInt
 * (never losing precision on 64-bit Snowflake IDs like 9007199254740992 vs 9007199254740993),
 * falls back to finite floating-point numbers, and otherwise uses localeCompare.
 */
export function compareGridCellValues(va: string | null, vb: string | null): number {
  if (va === null && vb === null) return 0;
  if (va === null) return 1;
  if (vb === null) return -1;

  const ta = va.trim();
  const tb = vb.trim();
  if (INTEGER_RE.test(ta) && INTEGER_RE.test(tb)) {
    try {
      const ba = BigInt(ta);
      const bb = BigInt(tb);
      return ba < bb ? -1 : ba > bb ? 1 : 0;
    } catch {
      // Fall through to float / lexical compare
    }
  }

  if (ta !== "" && tb !== "") {
    const na = Number(ta);
    const nb = Number(tb);
    if (Number.isFinite(na) && Number.isFinite(nb)) {
      return na - nb;
    }
  }
  return va.localeCompare(vb);
}

/** Build a dialect-safe SELECT query from visual WHERE filters & ORDER BY chips. */
export function buildVisualBrowseSql(opts: VisualBrowseSqlOptions): string {
  const { tableName, engine, spannerDialect, filters, sorts, limit = 200 } = opts;
  const tableIdent = quoteQualifiedTableName(tableName, engine, spannerDialect);
  const parts: string[] = [`SELECT * FROM ${tableIdent}`];

  const validFilters = filters.filter((f) => f.column.trim().length > 0);
  if (validFilters.length > 0) {
    const clauses = validFilters.map((f) => {
      const col = quoteSqlIdentifier(f.column, engine, spannerDialect);
      if (f.operator === "IS NULL" || f.operator === "IS NOT NULL") {
        return `${col} ${f.operator}`;
      }
      if (f.operator === "IN") {
        const items = f.value
          .split(",")
          .map((item) => item.trim())
          .filter((item) => item.length > 0)
          .map((item) => formatSqlLiteral(item, engine, spannerDialect));
        const listExpr = items.length > 0 ? items.join(", ") : "''";
        return `${col} IN (${listExpr})`;
      }
      return `${col} ${f.operator} ${formatSqlLiteral(f.value, engine, spannerDialect)}`;
    });
    parts.push(`WHERE ${clauses.join(" AND ")}`);
  }

  const validSorts = sorts.filter((s) => s.column.trim().length > 0);
  if (validSorts.length > 0) {
    const orderClauses = validSorts.map(
      (s) => `${quoteSqlIdentifier(s.column, engine, spannerDialect)} ${s.direction}`,
    );
    parts.push(`ORDER BY ${orderClauses.join(", ")}`);
  }

  parts.push(`LIMIT ${Math.max(1, Math.min(limit, 100_000))};`);
  return parts.join(" ");
}

/**
 * Lightweight client-side `:param` / `{{var}}` detector ignoring SQL strings and comments.
 * Used as an instant preview / fallback when backend `extract_sql_params` IPC is unavailable.
 */
export function extractSqlParamsLocal(sql: string): QueryParamSpec[] {
  const seen = new Map<string, QueryParamSpec>();
  let i = 0;
  const len = sql.length;

  while (i < len) {
    const ch = sql[i] ?? "";
    const next = sql[i + 1] ?? "";

    // Line comment --
    if (ch === "-" && next === "-") {
      while (i < len && sql[i] !== "\n") i += 1;
      continue;
    }
    // Block comment /* ... */
    if (ch === "/" && next === "*") {
      i += 2;
      while (i + 1 < len && !(sql[i] === "*" && sql[i + 1] === "/")) i += 1;
      i += 2;
      continue;
    }
    // Single / double / backtick quoted literals or identifiers
    if (ch === "'" || ch === '"' || ch === "`") {
      const quote = ch;
      i += 1;
      while (i < len) {
        if (sql[i] === "\\" && quote !== '"') {
          i += 2;
          continue;
        }
        if (sql[i] === quote) {
          if (sql[i + 1] === quote) {
            i += 2;
            continue;
          }
          i += 1;
          break;
        }
        i += 1;
      }
      continue;
    }
    // {{var}} placeholder
    if (ch === "{" && next === "{") {
      const close = sql.indexOf("}}", i + 2);
      if (close !== -1) {
        const name = sql.slice(i + 2, close).trim();
        if (/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) {
          const existing = seen.get(name);
          if (existing) {
            existing.occurrences += 1;
          } else {
            seen.set(name, { name, style: "mustache", occurrences: 1 });
          }
        }
        i = close + 2;
        continue;
      }
    }
    // :param placeholder (skip :: cast and := assignment)
    if (ch === ":" && next !== ":" && next !== "=") {
      const prev = i > 0 ? (sql[i - 1] ?? "") : "";
      if (prev !== ":" && !/[A-Za-z0-9_\])]/.test(prev) && /[A-Za-z_]/.test(next)) {
        let end = i + 1;
        while (end < len && /[A-Za-z0-9_]/.test(sql[end] ?? "")) {
          end += 1;
        }
        const name = sql.slice(i + 1, end);
        const existing = seen.get(name);
        if (existing) {
          existing.occurrences += 1;
        } else {
          seen.set(name, { name, style: "colon", occurrences: 1 });
        }
        i = end;
        continue;
      }
    }
    i += 1;
  }

  return Array.from(seen.values());
}

/** Client-side safe preview substitution for QueryParamsModal. */
export function previewBindSqlParams(
  sql: string,
  values: Record<string, ParamBindValue>,
  engine: EngineId,
  spannerDialect?: SpannerDialectKind,
): string {
  const formatVal = (v: ParamBindValue | undefined): string => {
    if (!v || v.kind === "null") return "NULL";
    if (v.kind === "bool") return v.value ? "TRUE" : "FALSE";
    if (v.kind === "int" || v.kind === "float") return String(v.value);
    if (v.kind === "identifier") return quoteSqlIdentifier(v.value, engine, spannerDialect);
    return formatSqlLiteral(v.value, engine, spannerDialect);
  };

  let out = "";
  let i = 0;
  const len = sql.length;

  while (i < len) {
    const ch = sql[i] ?? "";
    const next = sql[i + 1] ?? "";
    if (ch === "-" && next === "-") {
      const start = i;
      while (i < len && sql[i] !== "\n") i += 1;
      out += sql.slice(start, i);
      continue;
    }
    if (ch === "/" && next === "*") {
      const start = i;
      i += 2;
      while (i + 1 < len && !(sql[i] === "*" && sql[i + 1] === "/")) i += 1;
      i = Math.min(len, i + 2);
      out += sql.slice(start, i);
      continue;
    }
    if (ch === "'" || ch === '"' || ch === "`") {
      const quote = ch;
      const start = i;
      i += 1;
      while (i < len) {
        if (sql[i] === "\\" && quote !== '"') {
          i += 2;
          continue;
        }
        if (sql[i] === quote) {
          if (sql[i + 1] === quote) {
            i += 2;
            continue;
          }
          i += 1;
          break;
        }
        i += 1;
      }
      out += sql.slice(start, i);
      continue;
    }
    if (ch === "{" && next === "{") {
      const close = sql.indexOf("}}", i + 2);
      if (close !== -1) {
        const name = sql.slice(i + 2, close).trim();
        if (name in values) {
          out += formatVal(values[name]);
          i = close + 2;
          continue;
        }
      }
    }
    if (ch === ":" && next !== ":" && next !== "=") {
      const prev = i > 0 ? (sql[i - 1] ?? "") : "";
      if (prev !== ":" && !/[A-Za-z0-9_\])]/.test(prev) && /[A-Za-z_]/.test(next)) {
        let end = i + 1;
        while (end < len && /[A-Za-z0-9_]/.test(sql[end] ?? "")) end += 1;
        const name = sql.slice(i + 1, end);
        if (name in values) {
          out += formatVal(values[name]);
          i = end;
          continue;
        }
      }
    }
    out += ch;
    i += 1;
  }
  return out;
}

export function classifyCellType(
  typeLabel: string,
  value: string | null,
): { category: CellDisplayCategory; rightAlign: boolean; badge?: string } {
  if (value === null) {
    return { category: "null", rightAlign: false, badge: "NULL" };
  }
  const lower = typeLabel.toLowerCase();
  if (lower.includes("int64") || lower.includes("bigint") || lower.includes("uint64")) {
    return { category: "bigint", rightAlign: true, badge: "I64" };
  }
  if (lower.includes("decimal") || lower.includes("numeric")) {
    return { category: "decimal", rightAlign: true, badge: "DEC" };
  }
  if (
    lower.includes("int") ||
    lower.includes("float") ||
    lower.includes("double") ||
    lower.includes("real")
  ) {
    return { category: "numeric", rightAlign: true };
  }
  if (lower.includes("binary") || lower.includes("blob") || lower.includes("bytea")) {
    return { category: "binary", rightAlign: false, badge: "HEX" };
  }
  if (lower.includes("bool")) {
    return { category: "bool", rightAlign: false, badge: "BOOL" };
  }
  if (lower.includes("timestamp") || lower.includes("date") || lower.includes("time")) {
    return { category: "timestamp", rightAlign: false };
  }
  const trimmed = value.trim();
  if (
    lower.includes("json") ||
    ((trimmed.startsWith("{") && trimmed.endsWith("}")) ||
      (trimmed.startsWith("[") && trimmed.endsWith("]")))
  ) {
    return { category: "json", rightAlign: false, badge: "JSON" };
  }
  return { category: "text", rightAlign: false };
}

/** Format raw binary bytes as a classic 16-byte-per-row offset + hex + ASCII dump. */
export function formatFullHexDump(bytes: Uint8Array, maxBytes = 65_536): string {
  const limit = Math.min(bytes.length, maxBytes);
  const lines: string[] = [];
  for (let offset = 0; offset < limit; offset += 16) {
    const addr = offset.toString(16).padStart(8, "0");
    let hexPart = "";
    let asciiPart = "";
    for (let i = 0; i < 16; i += 1) {
      if (offset + i < limit) {
        const b = bytes[offset + i] ?? 0;
        hexPart += `${b.toString(16).padStart(2, "0")} `;
        asciiPart += b >= 32 && b <= 126 ? String.fromCharCode(b) : ".";
      } else {
        hexPart += "   ";
      }
      if (i === 7) {
        hexPart += " ";
      }
    }
    lines.push(`${addr}  ${hexPart} |${asciiPart}|`);
  }
  if (bytes.length > maxBytes) {
    lines.push(`... (${bytes.length - maxBytes} more bytes omitted from preview)`);
  }
  return lines.join("\n");
}

export function bytesToHexString(bytes: Uint8Array): string {
  let out = "0x";
  for (let i = 0; i < bytes.length; i += 1) {
    out += (bytes[i] ?? 0).toString(16).padStart(2, "0");
  }
  return out;
}

/** Lightweight client-side SQL formatter fallback when backend IPC is unavailable (e.g. unit tests). */
export function fallbackFormatSql(sql: string): string {
  const majorClauses = [
    "SELECT",
    "FROM",
    "WHERE",
    "LEFT JOIN",
    "RIGHT JOIN",
    "INNER JOIN",
    "OUTER JOIN",
    "FULL JOIN",
    "CROSS JOIN",
    "JOIN",
    "GROUP BY",
    "HAVING",
    "ORDER BY",
    "LIMIT",
    "OFFSET",
    "UNION ALL",
    "UNION",
    "VALUES",
    "SET",
  ];
  let out = sql.trim().replace(/\s+/g, " ");
  for (const clause of majorClauses) {
    const re = new RegExp(`\\b${clause.replace(/ /g, "\\s+")}\\b`, "gi");
    out = out.replace(re, (_m, offset: number) =>
      offset === 0 ? clause : `\n${clause}`,
    );
  }
  return out.replace(/\n+/g, "\n").trim();
}
