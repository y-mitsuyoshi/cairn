import type { EngineId, RelationalSchema, TableMeta } from "../ipc/tauriClient";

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
