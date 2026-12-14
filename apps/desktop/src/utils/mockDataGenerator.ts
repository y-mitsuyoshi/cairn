import type { ColumnMeta, TableMeta } from "../ipc/tauriClient";
import {
  escapeSqlStringLiteral,
  isBracketDialect,
  isOracleDialect,
  quoteDialectIdentifier,
  quoteDialectTable,
} from "./queryBuilder";

export type MockGeneratorKind =
  | "uuid"
  | "email"
  | "full_name"
  | "phone"
  | "url"
  | "date"
  | "timestamp"
  | "boolean"
  | "integer"
  | "decimal"
  | "json"
  | "text"
  | "null";

export const MOCK_GENERATOR_KINDS: ReadonlyArray<{ value: MockGeneratorKind; label: string }> = [
  { value: "uuid", label: "UUID" },
  { value: "email", label: "Email (example.com)" },
  { value: "full_name", label: "Full Name" },
  { value: "phone", label: "Phone (555-01xx)" },
  { value: "url", label: "URL (example.com)" },
  { value: "date", label: "Date (YYYY-MM-DD)" },
  { value: "timestamp", label: "Timestamp (ISO-8601)" },
  { value: "boolean", label: "Boolean" },
  { value: "integer", label: "Integer" },
  { value: "decimal", label: "Decimal" },
  { value: "json", label: "JSON Object" },
  { value: "text", label: "Text" },
  { value: "null", label: "NULL" },
];

export const MAX_MOCK_ROW_COUNT = 1000;

export type MockRowValue = string | number | boolean | null;
export type MockRow = Record<string, MockRowValue>;

// 100% obviously synthetic placeholder vocabulary (zero real PII)
const SYNTHETIC_FIRST_NAMES = [
  "Alex",
  "Sam",
  "Jordan",
  "Casey",
  "Morgan",
  "Taylor",
  "Riley",
  "Quinn",
  "Avery",
  "Drew",
  "Rowan",
  "Sage",
] as const;

const SYNTHETIC_LAST_NAMES = [
  "Stone",
  "River",
  "Pine",
  "Brook",
  "Vale",
  "Ridge",
  "Meadow",
  "Cedar",
  "Cliff",
  "Harbor",
  "Summit",
  "Trail",
] as const;

const SYNTHETIC_WORDS = [
  "amber",
  "basalt",
  "cairn",
  "delta",
  "granite",
  "harbor",
  "lichen",
  "meadow",
  "pebble",
  "quartz",
  "sandstone",
  "terrace",
] as const;

const SYNTHETIC_STATUSES = ["active", "pending", "archived", "draft"] as const;

/** Mulberry32 deterministic PRNG for reproducible mock datasets. */
function createSeededRng(seed: number): () => number {
  let state = (Math.floor(seed) || 1) >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function nextInt(rng: () => number, min: number, max: number): number {
  return min + Math.floor(rng() * (max - min + 1));
}

function pick<T>(rng: () => number, list: readonly T[]): T {
  const idx = Math.floor(rng() * list.length);
  return list[idx] ?? list[0]!;
}

function randomHex(rng: () => number, length: number): string {
  const hex = "0123456789abcdef";
  let out = "";
  for (let i = 0; i < length; i += 1) {
    out += hex[Math.floor(rng() * 16)] ?? "0";
  }
  return out;
}

function generateDeterministicUuid(rng: () => number): string {
  const variantChars = ["8", "9", "a", "b"] as const;
  const variant = pick(rng, variantChars);
  return `${randomHex(rng, 8)}-${randomHex(rng, 4)}-4${randomHex(rng, 3)}-${variant}${randomHex(rng, 3)}-${randomHex(rng, 12)}`;
}

/**
 * Infer an appropriate synthetic generator kind from column name and SQL data type.
 */
export function inferColumnGeneratorKind(columnName: string, dataType: string): MockGeneratorKind {
  const name = columnName.trim().toLowerCase();
  const type = dataType.trim().toLowerCase();

  if (type.includes("uuid") || type.includes("guid") || name === "uuid" || name.endsWith("_uuid") || name.includes("guid")) {
    return "uuid";
  }
  if (name.includes("email") || name.includes("e_mail")) {
    return "email";
  }
  if (
    name.includes("phone") ||
    name.includes("mobile") ||
    name.includes("telephone") ||
    name === "tel" ||
    name.endsWith("_tel")
  ) {
    return "phone";
  }
  if (
    name === "url" ||
    name.endsWith("_url") ||
    name.endsWith("_uri") ||
    name.includes("website") ||
    name.includes("homepage") ||
    name.includes("endpoint")
  ) {
    return "url";
  }
  if (type.includes("json")) {
    return "json";
  }
  if (type === "bool" || type === "boolean" || type === "bit") {
    return "boolean";
  }
  if (
    type.includes("timestamp") ||
    type.includes("datetime") ||
    name.endsWith("_at") ||
    name.includes("timestamp")
  ) {
    return "timestamp";
  }
  if (type === "date" || name.endsWith("_date") || name === "date" || name.includes("birth")) {
    return "date";
  }
  if (
    type.includes("decimal") ||
    type.includes("numeric") ||
    type.includes("float") ||
    type.includes("double") ||
    type.includes("real") ||
    type.includes("money")
  ) {
    return "decimal";
  }
  if (
    type.includes("int") ||
    type === "serial" ||
    type === "bigserial" ||
    type === "smallserial" ||
    type === "number"
  ) {
    return "integer";
  }
  if (
    name === "full_name" ||
    name === "fullname" ||
    name === "display_name" ||
    name === "customer_name" ||
    name === "user_name" ||
    name === "contact_name" ||
    name === "author_name" ||
    name === "person_name" ||
    name === "name"
  ) {
    return "full_name";
  }
  if (
    name.startsWith("is_") ||
    name.startsWith("has_") ||
    name === "active" ||
    name === "enabled" ||
    name === "verified"
  ) {
    return "boolean";
  }
  if (
    name === "metadata" ||
    name === "payload" ||
    name === "attributes" ||
    name === "settings" ||
    name === "properties"
  ) {
    return "json";
  }
  if (
    name.includes("price") ||
    name.includes("amount") ||
    name.includes("total") ||
    name.includes("balance") ||
    name.includes("rate")
  ) {
    return "decimal";
  }
  if (name === "id" || name.endsWith("_id") || name === "count" || name === "quantity" || name === "age") {
    return "integer";
  }
  return "text";
}

function generateValueForKind(
  kind: MockGeneratorKind,
  col: ColumnMeta,
  rowIndex: number,
  rng: () => number,
): MockRowValue {
  switch (kind) {
    case "null":
      return null;
    case "uuid":
      return generateDeterministicUuid(rng);
    case "email": {
      const first = pick(rng, SYNTHETIC_FIRST_NAMES).toLowerCase();
      const last = pick(rng, SYNTHETIC_LAST_NAMES).toLowerCase();
      return `${first}.${last}.${rowIndex + 1}@example.com`;
    }
    case "full_name": {
      const first = pick(rng, SYNTHETIC_FIRST_NAMES);
      const last = pick(rng, SYNTHETIC_LAST_NAMES);
      return `${first} ${last}`;
    }
    case "phone": {
      // Strictly fictional NANP 555-0100..555-0199 range
      const ext = String(100 + ((rowIndex + nextInt(rng, 0, 99)) % 100)).padStart(4, "0");
      return `+1-555-${ext}`;
    }
    case "url": {
      const slug = pick(rng, SYNTHETIC_WORDS);
      return `https://example.com/${slug}/${rowIndex + 1}`;
    }
    case "date": {
      const year = nextInt(rng, 2022, 2026);
      const month = String(nextInt(rng, 1, 12)).padStart(2, "0");
      const day = String(nextInt(rng, 1, 28)).padStart(2, "0");
      return `${year}-${month}-${day}`;
    }
    case "timestamp": {
      const year = nextInt(rng, 2023, 2026);
      const month = String(nextInt(rng, 1, 12)).padStart(2, "0");
      const day = String(nextInt(rng, 1, 28)).padStart(2, "0");
      const hour = String(nextInt(rng, 0, 23)).padStart(2, "0");
      const min = String(nextInt(rng, 0, 59)).padStart(2, "0");
      const sec = String(nextInt(rng, 0, 59)).padStart(2, "0");
      return `${year}-${month}-${day}T${hour}:${min}:${sec}Z`;
    }
    case "boolean":
      return rng() >= 0.5;
    case "integer":
      if (col.is_primary_key) {
        return rowIndex + 1;
      }
      return nextInt(rng, 1, 10_000);
    case "decimal": {
      const raw = nextInt(rng, 100, 99_999) / 100;
      return Number(raw.toFixed(2));
    }
    case "json": {
      const tag = pick(rng, SYNTHETIC_WORDS);
      const status = pick(rng, SYNTHETIC_STATUSES);
      return JSON.stringify({ sample: true, tag, status, seq: rowIndex + 1 });
    }
    case "text":
    default: {
      const w1 = pick(rng, SYNTHETIC_WORDS);
      const w2 = pick(rng, SYNTHETIC_WORDS);
      return `${w1}_${w2}_${rowIndex + 1}`;
    }
  }
}

/**
 * Generate reproducible synthetic rows for a table using a deterministic seeded PRNG.
 * All generated emails and URLs strictly use `example.com`; phones use fictional `555-01xx`.
 */
export function generateMockRows(
  table: TableMeta,
  count: number,
  seed = 42,
  overrides?: Record<string, MockGeneratorKind>,
): MockRow[] {
  const safeCount = Math.max(0, Math.min(Math.floor(count), MAX_MOCK_ROW_COUNT));
  const rng = createSeededRng(seed);
  const rows: MockRow[] = [];

  const colKinds = table.columns.map((col) => ({
    col,
    kind: overrides?.[col.name] ?? inferColumnGeneratorKind(col.name, col.data_type),
  }));

  for (let i = 0; i < safeCount; i += 1) {
    const row: MockRow = {};
    for (const { col, kind } of colKinds) {
      row[col.name] = generateValueForKind(kind, col, i, rng);
    }
    rows.push(row);
  }

  return rows;
}

function formatMockSqlValue(value: MockRowValue, dialect?: string): string {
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
  return escapeSqlStringLiteral(value, dialect);
}

/**
 * Build safe dialect-quoted batched `INSERT INTO ... VALUES ...` statements.
 */
export function buildMockInsertSql(
  table: TableMeta | string,
  rows: ReadonlyArray<MockRow>,
  dialect?: string,
  batchSize = 50,
  schemaName?: string,
): string {
  if (rows.length === 0) {
    return "";
  }
  const tableName = typeof table === "string" ? table : table.name;
  if (!tableName.trim()) {
    return "";
  }

  const columns =
    typeof table === "string"
      ? Object.keys(rows[0] ?? {})
      : table.columns.length > 0
        ? table.columns.map((c) => c.name)
        : Object.keys(rows[0] ?? {});

  if (columns.length === 0) {
    return "";
  }

  const safeBatch = Math.max(1, Math.min(Math.floor(batchSize) || 50, 500));
  const tableIdent = quoteDialectTable(tableName, schemaName, dialect);
  const colIdents = columns.map((c) => quoteDialectIdentifier(c, dialect)).join(", ");
  const statements: string[] = [];

  for (let start = 0; start < rows.length; start += safeBatch) {
    const chunk = rows.slice(start, start + safeBatch);
    const tuples = chunk.map((row) => {
      const vals = columns.map((col) => formatMockSqlValue(row[col] ?? null, dialect));
      return `(${vals.join(", ")})`;
    });
    statements.push(`INSERT INTO ${tableIdent} (${colIdents})\nVALUES\n  ${tuples.join(",\n  ")};`);
  }

  return statements.join("\n\n");
}
