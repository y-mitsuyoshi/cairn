import type {
  ColumnMeta,
  EngineId,
  ParamBindValue,
  QueryParamSpec,
  RelationalSchema,
  TableMeta,
} from "../ipc/tauriClient";
import { formatSqlLiteral, quoteQualifiedTableName, quoteSqlIdentifier } from "./exportData";
import { sanitizeUriPassword } from "./uriUtils";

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
  | "NOT LIKE"
  | "ILIKE"
  | "IS NULL"
  | "IS NOT NULL"
  | "IN";

export type VisualFilterCombinator = "AND" | "OR";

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
  combinator?: VisualFilterCombinator | undefined;
  sorts: VisualSortChip[];
  limit?: number | undefined;
  /** Optional column name -> SQL/Arrow dataType map for type-safe numeric/boolean filter literals. */
  columnTypes?: Record<string, string> | undefined;
}

export function isNumericSqlType(dataType: string | undefined): boolean {
  if (!dataType) return false;
  const low = dataType.toLowerCase();
  return (
    low.includes("int") ||
    low.includes("float") ||
    low.includes("double") ||
    low.includes("real") ||
    low.includes("decimal") ||
    low.includes("numeric") ||
    low.includes("number") ||
    low.includes("money") ||
    low === "serial" ||
    low === "bigserial"
  );
}

export function isBooleanSqlType(dataType: string | undefined): boolean {
  if (!dataType) return false;
  const low = dataType.toLowerCase();
  return low === "bool" || low === "boolean" || low === "bit";
}

const STRICT_NUMERIC_LITERAL_RE = /^-?(?:0|[1-9]\d*)(?:\.\d+)?$/;

export function formatTypedFilterLiteral(
  rawValue: string,
  dataType: string | undefined,
  engine: EngineId,
  spannerDialect?: SpannerDialectKind,
): string {
  const trimmed = rawValue.trim();
  if (isNumericSqlType(dataType) && STRICT_NUMERIC_LITERAL_RE.test(trimmed)) {
    return trimmed;
  }
  if (isBooleanSqlType(dataType) && /^(true|false)$/i.test(trimmed)) {
    const upper = trimmed.toUpperCase();
    if (engine === "sql_server") {
      return upper === "TRUE" ? "1" : "0";
    }
    return upper;
  }
  return formatSqlLiteral(rawValue, engine, spannerDialect);
}

export interface SelectLimitSqlOptions {
  engine: EngineId;
  tableName: string;
  spannerDialect?: SpannerDialectKind | undefined;
  selectExpr?: string | undefined;
  whereClause?: string | undefined;
  orderByClause?: string | undefined;
  limit?: number | undefined;
}

/**
 * Dialect-safe bounded SELECT generator.
 * Uses `SELECT TOP N` for SQL Server (T-SQL) and `LIMIT N` for all other SQL engines.
 */
export function buildSelectLimitSql(opts: SelectLimitSqlOptions): string {
  const {
    engine,
    tableName,
    spannerDialect,
    selectExpr = "*",
    whereClause,
    orderByClause,
    limit = 100,
  } = opts;
  const safeLimit = Math.max(1, Math.min(Math.floor(limit), 100_000));
  const tableIdent = quoteQualifiedTableName(tableName, engine, spannerDialect);
  const wherePart = whereClause?.trim() ? ` WHERE ${whereClause.trim()}` : "";
  const orderPart = orderByClause?.trim() ? ` ORDER BY ${orderByClause.trim()}` : "";
  if (engine === "sql_server") {
    return `SELECT TOP ${safeLimit} ${selectExpr} FROM ${tableIdent}${wherePart}${orderPart};`;
  }
  if (engine === "oracle") {
    return `SELECT ${selectExpr} FROM ${tableIdent}${wherePart}${orderPart} FETCH FIRST ${safeLimit} ROWS ONLY;`;
  }
  return `SELECT ${selectExpr} FROM ${tableIdent}${wherePart}${orderPart} LIMIT ${safeLimit};`;
}

/**
 * Convert a UTF-8 byte offset (e.g. from Rust or TextEncoder) into a JS UTF-16 code-unit index.
 * Essential for CJK/emoji SQL scripts so local fallback `extractStatementAtOffset` never overshoots.
 */
export function utf8ByteOffsetToUtf16Index(text: string, byteOffset: number): number {
  if (byteOffset <= 0) return 0;
  let bytes = 0;
  let i = 0;
  const len = text.length;
  while (i < len && bytes < byteOffset) {
    const cp = text.codePointAt(i) ?? 0;
    const utf8Len = cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4;
    const utf16Len = cp > 0xffff ? 2 : 1;
    if (bytes + utf8Len > byteOffset) {
      break;
    }
    bytes += utf8Len;
    i += utf16Len;
  }
  return i;
}

export function engineToSqlDialect(
  engine: EngineId | undefined,
  spannerDialect?: SpannerDialectKind,
): string {
  switch (engine) {
    case "postgres":
    case "cockroach_db":
    case "redshift":
      return "postgres";
    case "mysql":
    case "maria_db":
    case "ti_db":
      return "mysql";
    case "sqlite":
    case "libsql":
      return "sqlite";
    case "sql_server":
      return "t_sql";
    case "click_house":
      return "click_house";
    case "big_query":
      return "big_query";
    case "cassandra":
      return "cql";
    case "duck_db":
      return "duck_db";
    case "snowflake":
      return "snowflake";
    case "athena":
      return "athena";
    case "oracle":
      return "oracle";
    case "cloud_spanner":
      return spannerDialect === "postgres" ? "postgres" : "spanner_google_sql";
    default:
      return "ansi";
  }
}

function supportsNativeIlike(engine: EngineId, spannerDialect?: SpannerDialectKind): boolean {
  if (engine === "postgres" || engine === "cockroach_db" || engine === "redshift") {
    return true;
  }
  if (engine === "cloud_spanner" && spannerDialect === "postgres") {
    return true;
  }
  return false;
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

interface SqlScanToken {
  kind: "word" | "ident" | "dot" | "other";
  text: string;
  parenDepth: number;
}

const DOLLAR_QUOTE_TAG_RE = /^\$([A-Za-z_][A-Za-z0-9_]*)?\$/;

function tokenizeSqlIgnoringLiteralsAndComments(sql: string): SqlScanToken[] {
  const tokens: SqlScanToken[] = [];
  const len = sql.length;
  let i = 0;
  let parenDepth = 0;

  while (i < len) {
    const ch = sql[i] ?? "";
    const next = sql[i + 1] ?? "";

    // Whitespace
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }

    // Line comment -- ...
    if (ch === "-" && next === "-") {
      i += 2;
      while (i < len && sql[i] !== "\n") i += 1;
      continue;
    }

    // Block comment /* ... */ (supports nested comments)
    if (ch === "/" && next === "*") {
      i += 2;
      let depth = 1;
      while (i < len && depth > 0) {
        if (sql[i] === "/" && sql[i + 1] === "*") {
          depth += 1;
          i += 2;
        } else if (sql[i] === "*" && sql[i + 1] === "/") {
          depth -= 1;
          i += 2;
        } else {
          i += 1;
        }
      }
      continue;
    }

    // Single-quoted string literal ('...' with '' or \' escapes) — skip completely!
    if (ch === "'") {
      i += 1;
      while (i < len) {
        if (sql[i] === "\\" && i + 1 < len && sql[i + 1] === "'") {
          let bs = 0;
          let k = i;
          while (k >= 0 && sql[k] === "\\") {
            bs += 1;
            k -= 1;
          }
          if (bs % 2 === 1) {
            i += 2;
            continue;
          }
        }
        if (sql[i] === "'") {
          if (sql[i + 1] === "'") {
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

    // PostgreSQL dollar-quoted string ($$...$$ or $tag$...$tag$) — skip completely!
    if (ch === "$") {
      const m = DOLLAR_QUOTE_TAG_RE.exec(sql.slice(i, Math.min(len, i + 64)));
      if (m) {
        const tag = m[0];
        const closePos = sql.indexOf(tag, i + tag.length);
        i = closePos === -1 ? len : closePos + tag.length;
        continue;
      }
    }

    // Quoted identifiers ("...", `...`, [...]) — emitted as single `ident` token so keywords inside them never match!
    if (ch === '"' || ch === "`") {
      const quote = ch;
      let raw = "";
      i += 1;
      while (i < len) {
        if (sql[i] === quote) {
          if (sql[i + 1] === quote) {
            raw += quote;
            i += 2;
            continue;
          }
          i += 1;
          break;
        }
        raw += sql[i];
        i += 1;
      }
      tokens.push({ kind: "ident", text: raw.trim(), parenDepth });
      continue;
    }

    if (ch === "[") {
      let raw = "";
      i += 1;
      while (i < len) {
        if (sql[i] === "]") {
          if (sql[i + 1] === "]") {
            raw += "]";
            i += 2;
            continue;
          }
          i += 1;
          break;
        }
        raw += sql[i];
        i += 1;
      }
      tokens.push({ kind: "ident", text: raw.trim(), parenDepth });
      continue;
    }

    if (ch === "(") {
      parenDepth += 1;
      tokens.push({ kind: "other", text: "(", parenDepth });
      i += 1;
      continue;
    }
    if (ch === ")") {
      if (parenDepth > 0) parenDepth -= 1;
      tokens.push({ kind: "other", text: ")", parenDepth });
      i += 1;
      continue;
    }
    if (ch === ".") {
      tokens.push({ kind: "dot", text: ".", parenDepth });
      i += 1;
      continue;
    }

    if (/[A-Za-z_]/.test(ch)) {
      const start = i;
      i += 1;
      while (i < len && /[A-Za-z0-9_$-]/.test(sql[i] ?? "")) {
        i += 1;
      }
      tokens.push({ kind: "word", text: sql.slice(start, i), parenDepth });
      continue;
    }

    tokens.push({ kind: "other", text: ch, parenDepth });
    i += 1;
  }

  return tokens;
}

const FROM_SKIP_MODIFIERS = new Set(["ONLY", "LATERAL"]);

/**
 * Infer the primary target table and its real PK columns from a SQL query + introspected schema.
 * Quote-, dollar-quote-, comment-, and parenthesis-aware so string literals like
 * `SELECT 'FROM customers' AS note;` or scalar `EXTRACT(DAY FROM ts)` never misparse as a table.
 */
export function inferTargetTableFromSql(
  sql: string,
  schema: RelationalSchema | null | undefined,
): InferredTableTarget | null {
  const tokens = tokenizeSqlIgnoringLiteralsAndComments(sql);
  if (tokens.length === 0) {
    return null;
  }

  const extractQualifiedAt = (fromIdx: number): string[] | null => {
    let cursor = fromIdx + 1;
    while (
      cursor < tokens.length &&
      tokens[cursor]?.kind === "word" &&
      FROM_SKIP_MODIFIERS.has(tokens[cursor]!.text.toUpperCase())
    ) {
      cursor += 1;
    }
    const first = tokens[cursor];
    if (!first || (first.kind !== "word" && first.kind !== "ident") || !first.text) {
      return null;
    }
    const segments: string[] = [first.text];
    cursor += 1;
    while (
      cursor + 1 < tokens.length &&
      tokens[cursor]?.kind === "dot" &&
      (tokens[cursor + 1]?.kind === "word" || tokens[cursor + 1]?.kind === "ident")
    ) {
      const seg = tokens[cursor + 1]!.text;
      if (seg) segments.push(seg);
      cursor += 2;
    }
    return segments;
  };

  let segments: string[] | null = null;
  for (let idx = 0; idx < tokens.length; idx += 1) {
    const tok = tokens[idx]!;
    if (tok.kind === "word" && tok.parenDepth === 0 && tok.text.toUpperCase() === "FROM") {
      segments = extractQualifiedAt(idx);
      if (segments) break;
    }
  }

  if (!segments || segments.length === 0) {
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

/** Build a dialect-safe SELECT query from visual WHERE filters (AND/OR) & ORDER BY chips. */
export function buildVisualBrowseSql(opts: VisualBrowseSqlOptions): string {
  const {
    tableName,
    engine,
    spannerDialect,
    filters,
    combinator = "AND",
    sorts,
    limit = 200,
    columnTypes,
  } = opts;

  const lookupColType = (colName: string): string | undefined => {
    if (!columnTypes) return undefined;
    const direct = columnTypes[colName];
    if (direct !== undefined) return direct;
    const lower = colName.toLowerCase();
    for (const [k, v] of Object.entries(columnTypes)) {
      if (k.toLowerCase() === lower) return v;
    }
    return undefined;
  };

  const clauses: string[] = [];
  for (const f of filters) {
    if (!f.column.trim()) continue;
    const col = quoteSqlIdentifier(f.column, engine, spannerDialect);
    const colType = lookupColType(f.column);
    if (f.operator === "IS NULL" || f.operator === "IS NOT NULL") {
      clauses.push(`${col} ${f.operator}`);
      continue;
    }
    if (f.operator === "IN") {
      const items = f.value
        .split(",")
        .map((item) => item.trim())
        .filter((item) => item.length > 0)
        .map((item) => formatTypedFilterLiteral(item, colType, engine, spannerDialect));
      // Never emit invalid empty `IN ()` predicate
      if (items.length === 0) {
        continue;
      }
      clauses.push(`${col} IN (${items.join(", ")})`);
      continue;
    }
    if (f.operator === "ILIKE" && !supportsNativeIlike(engine, spannerDialect)) {
      clauses.push(`LOWER(${col}) LIKE LOWER(${formatSqlLiteral(f.value, engine, spannerDialect)})`);
      continue;
    }
    const isPatternOp =
      f.operator === "LIKE" || f.operator === "NOT LIKE" || f.operator === "ILIKE";
    const literal = isPatternOp
      ? formatSqlLiteral(f.value, engine, spannerDialect)
      : formatTypedFilterLiteral(f.value, colType, engine, spannerDialect);
    clauses.push(`${col} ${f.operator} ${literal}`);
  }

  const whereClause =
    clauses.length > 0
      ? combinator === "OR" && clauses.length > 1
        ? `(${clauses.join(` ${combinator} `)})`
        : clauses.join(` ${combinator} `)
      : undefined;

  const validSorts = sorts.filter((s) => s.column.trim().length > 0);
  const orderByClause =
    validSorts.length > 0
      ? validSorts
          .map((s) => `${quoteSqlIdentifier(s.column, engine, spannerDialect)} ${s.direction}`)
          .join(", ")
      : undefined;

  return buildSelectLimitSql({
    engine,
    tableName,
    ...(spannerDialect !== undefined ? { spannerDialect } : {}),
    ...(whereClause !== undefined ? { whereClause } : {}),
    ...(orderByClause !== undefined ? { orderByClause } : {}),
    limit,
  });
}

const UNQUOTED_SQL_SAFE_VALUES_RE = /^(?:NULL|DEFAULT|TRUE|FALSE|UNKNOWN)$/i;
const BIND_PARAM_OR_COLUMN_REF_RE =
  /^(?:\?|\$\d+|:[A-Za-z_][A-Za-z0-9_]*|@[A-Za-z_][A-Za-z0-9_]*|\{\{[^}]+\}\}|[A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)$/;

const SECRET_KEY_NAMES =
  "PASSWORD|SECRET|SECRET_KEY|CLIENT_SECRET|API_KEY|APIKEY|ACCESS_TOKEN|REFRESH_TOKEN|AUTH_TOKEN|SESSION_TOKEN|TOKEN|PRIVATE_KEY|PASSPHRASE|AWS_SECRET_ACCESS_KEY|MASTER_KEY";

const SECRET_ASSIGNMENT_RE = new RegExp(
  `(["\`]?)\\b(${SECRET_KEY_NAMES})\\b\\1(\\s*(?::=|=>|!=|<>|=|(?<!:):(?!:))\\s*)('(?:''|[^'])*'|"(?:""|[^"])*"|\\$[A-Za-z_0-9]*\\$[\\s\\S]*?\\$[A-Za-z_0-9]*\\$|[^\\s,;)'"]+)`,
  "gi",
);

const SECRET_CLAUSE_LITERAL_RE = new RegExp(
  `\\b(${SECRET_KEY_NAMES})\\b(\\s+)('(?:''|[^'])*'|\\$[A-Za-z_0-9]*\\$[\\s\\S]*?\\$[A-Za-z_0-9]*\\$)`,
  "gi",
);

/**
 * Security (H1/H3): Redact embedded secrets, credentials, tokens, and URI passwords before writing
 * SQL or commands into `localStorage` or the in-memory Activity Console ring buffer.
 *
 * Strictly redacts secret VALUES (URI credentials, `IDENTIFIED BY ...`, explicit `key = value`
 * / `key: value` assignments, DDL `PASSWORD '...'` / `SECRET '...'` string literals, and `Bearer ...`)
 * without ever corrupting ordinary column identifiers or SQL keywords (`SELECT password FROM users;`).
 */
export function redactSqlForClientStorage(raw: string): string {
  if (!raw) return raw;
  let out = raw;
  // 1. Redact URI / DSN credentials (including passwords containing `/`, `?`, `#`)
  out = out.replace(/[a-zA-Z][a-zA-Z0-9+.-]*:\/\/[^\s"'<>]+/g, (uri) => sanitizeUriPassword(uri));
  // 2. Redact SQL DDL IDENTIFIED [WITH plugin] BY clauses (quoted or unquoted password)
  out = out.replace(
    /\b(IDENTIFIED(?:\s+WITH\s+[A-Za-z0-9_'"`-]+)?\s+BY)(\s+)('(?:''|[^'])*'|"(?:""|[^"])*"|[^\s,;)]+)/gi,
    (_m, kw: string, sep: string) => `${kw}${sep}'[REDACTED]'`,
  );
  // 3. Redact explicit assignments / key-value pairs (`password = '...'`, `"api_key": "..."`, `password=raw`)
  //    Never matches PostgreSQL `::` casts, SQL keywords (`NULL`/`DEFAULT`), bind params, or qualified column refs.
  out = out.replace(
    SECRET_ASSIGNMENT_RE,
    (match, quote: string, kw: string, sep: string, val: string) => {
      if (val.startsWith("'") || /^\$[A-Za-z_0-9]*\$/.test(val)) {
        return `${quote}${kw}${quote}${sep}'[REDACTED]'`;
      }
      if (val.startsWith('"')) {
        return `${quote}${kw}${quote}${sep}"[REDACTED]"`;
      }
      if (UNQUOTED_SQL_SAFE_VALUES_RE.test(val) || BIND_PARAM_OR_COLUMN_REF_RE.test(val)) {
        return match;
      }
      return `${quote}${kw}${quote}${sep}'[REDACTED]'`;
    },
  );
  // 4. Redact DDL clause string literals without `=` (e.g. `WITH PASSWORD '...'`, `SECRET '...'`)
  //    Strictly requires a quoted/dollar-quoted literal so `SELECT password FROM users` stays intact.
  out = out.replace(
    SECRET_CLAUSE_LITERAL_RE,
    (_m, kw: string, sep: string) => `${kw}${sep}'[REDACTED]'`,
  );
  // 5. Redact Bearer tokens
  out = out.replace(/\b(Bearer\s+)[A-Za-z0-9._~+/=-]{8,}/gi, "$1[REDACTED]");
  return out;
}

/**
 * Security (H3): Redact sensitive Redis / KV CLI arguments (`AUTH`, `ACL SETUSER`, `CONFIG SET requirepass`)
 * before displaying in CLI output or logging to the Activity Console.
 */
export function redactKvCommandForDisplay(args: string[]): string {
  if (args.length === 0) return "";
  const cmd = (args[0] ?? "").toUpperCase();
  const safe = [...args];
  if (cmd === "AUTH") {
    // AUTH password  OR  AUTH username password
    if (safe.length === 2) {
      safe[1] = "[REDACTED]";
    } else if (safe.length >= 3) {
      safe[2] = "[REDACTED]";
    }
  } else if (cmd === "ACL" && (safe[1] ?? "").toUpperCase() === "SETUSER") {
    for (let i = 3; i < safe.length; i += 1) {
      const tok = safe[i] ?? "";
      if (tok.startsWith(">") || tok.startsWith("<") || tok.startsWith("#")) {
        safe[i] = `${tok[0]}[REDACTED]`;
      }
    }
  } else if (cmd === "CONFIG" && (safe[1] ?? "").toUpperCase() === "SET") {
    const param = (safe[2] ?? "").toLowerCase();
    if ((param.includes("pass") || param.includes("secret") || param.includes("auth")) && safe.length >= 4) {
      safe[3] = "[REDACTED]";
    }
  }
  return safe
    .map((arg) => (/\s/.test(arg) ? JSON.stringify(arg) : arg))
    .join(" ");
}

export interface ExtractedStatement {
  sql: string;
  startOffset: number;
  endOffset: number;
  statementIndex: number;
}

/**
 * Quote/comment/dollar-quote aware SQL statement extractor at a given cursor offset.
 * Used as a fast local fallback when backend `get_statement_at_cursor` IPC is unavailable.
 */
export function extractStatementAtOffset(sql: string, offset: number): ExtractedStatement | null {
  if (!sql.trim()) return null;
  const spans: Array<{ start: number; end: number }> = [];
  let stmtStart = 0;
  let i = 0;
  const len = sql.length;

  while (i < len) {
    const ch = sql[i] ?? "";
    const next = sql[i + 1] ?? "";
    if (ch === "-" && next === "-") {
      while (i < len && sql[i] !== "\n") i += 1;
      continue;
    }
    if (ch === "/" && next === "*") {
      i += 2;
      while (i + 1 < len && !(sql[i] === "*" && sql[i + 1] === "/")) i += 1;
      i = Math.min(len, i + 2);
      continue;
    }
    if (ch === "$") {
      const m = /^\$[A-Za-z_0-9]*\$/.exec(sql.slice(i));
      if (m) {
        const close = sql.indexOf(m[0], i + m[0].length);
        if (close !== -1) {
          i = close + m[0].length;
          continue;
        }
      }
    }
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
    if (ch === ";") {
      spans.push({ start: stmtStart, end: i + 1 });
      stmtStart = i + 1;
      i += 1;
      continue;
    }
    i += 1;
  }
  if (stmtStart < len) {
    spans.push({ start: stmtStart, end: len });
  }

  const nonEmpty = spans
    .map((s) => {
      const raw = sql.slice(s.start, s.end);
      const trimmed = raw.trim();
      const lead = raw.indexOf(trimmed);
      return {
        sql: trimmed,
        startOffset: s.start + (lead >= 0 ? lead : 0),
        endOffset: s.start + (lead >= 0 ? lead : 0) + trimmed.length,
      };
    })
    .filter((s) => s.sql.length > 0);

  if (nonEmpty.length === 0) return null;

  const clamped = Math.max(0, Math.min(offset, len));
  for (let idx = 0; idx < nonEmpty.length; idx += 1) {
    const item = nonEmpty[idx]!;
    if (clamped >= item.startOffset && clamped <= item.endOffset) {
      return { ...item, statementIndex: idx };
    }
  }
  // If cursor is in trailing whitespace after a statement, pick the nearest preceding statement.
  for (let idx = nonEmpty.length - 1; idx >= 0; idx -= 1) {
    const item = nonEmpty[idx]!;
    if (clamped >= item.startOffset) {
      return { ...item, statementIndex: idx };
    }
  }
  const first = nonEmpty[0]!;
  return { ...first, statementIndex: 0 };
}

export interface DdlColumnDraft {
  name: string;
  dataType: string;
  nullable: boolean;
  isPrimaryKey: boolean;
  defaultExpr?: string | null;
}

export type LocalDdlOperation =
  | {
      kind: "create_table";
      namespace?: string | null;
      table: string;
      columns: DdlColumnDraft[];
    }
  | {
      kind: "add_column";
      namespace?: string | null;
      table: string;
      column: DdlColumnDraft;
    }
  | {
      kind: "drop_column";
      namespace?: string | null;
      table: string;
      columnName: string;
    }
  | {
      kind: "create_index";
      namespace?: string | null;
      table: string;
      indexName: string;
      columns: string[];
      unique?: boolean;
    }
  | {
      kind: "drop_index";
      namespace?: string | null;
      table?: string | null;
      indexName: string;
    }
  | {
      kind: "truncate_table";
      namespace?: string | null;
      table: string;
    }
  | {
      kind: "drop_table";
      namespace?: string | null;
      table: string;
    };

/** Dialect-safe DDL builder fallback (never auto-executes; produces SQL preview for user review). */
export function buildDdlSqlLocal(
  op: LocalDdlOperation,
  engine: EngineId,
  spannerDialect?: SpannerDialectKind,
): string {
  const qualify = (ns: string | null | undefined, tbl: string) =>
    quoteQualifiedTableName(
      ns && ns !== "main" && ns !== "public" ? `${ns}.${tbl}` : tbl,
      engine,
      spannerDialect,
    );

  if (op.kind === "create_table") {
    const tblIdent = qualify(op.namespace, op.table);
    const pkCols = op.columns.filter((c) => c.isPrimaryKey).map((c) => c.name);
    const isSpannerGoogleSql = engine === "cloud_spanner" && spannerDialect !== "postgres";
    const colLines = op.columns.map((c) => {
      const colIdent = quoteSqlIdentifier(c.name, engine, spannerDialect);
      const parts = [colIdent, c.dataType.trim() || "TEXT"];
      if (!c.nullable) parts.push("NOT NULL");
      if (c.defaultExpr && c.defaultExpr.trim()) parts.push(`DEFAULT ${c.defaultExpr.trim()}`);
      return `  ${parts.join(" ")}`;
    });
    if (pkCols.length > 0) {
      const pkList = pkCols.map((c) => quoteSqlIdentifier(c, engine, spannerDialect)).join(", ");
      if (isSpannerGoogleSql) {
        return `CREATE TABLE ${tblIdent} (\n${colLines.join(",\n")}\n) PRIMARY KEY (${pkList});`;
      }
      colLines.push(`  PRIMARY KEY (${pkList})`);
    }
    return `CREATE TABLE ${tblIdent} (\n${colLines.join(",\n")}\n);`;
  }

  if (op.kind === "add_column") {
    const tblIdent = qualify(op.namespace, op.table);
    const colIdent = quoteSqlIdentifier(op.column.name, engine, spannerDialect);
    const parts = [colIdent, op.column.dataType.trim() || "TEXT"];
    if (!op.column.nullable) parts.push("NOT NULL");
    if (op.column.defaultExpr && op.column.defaultExpr.trim()) {
      parts.push(`DEFAULT ${op.column.defaultExpr.trim()}`);
    }
    if (engine === "sql_server") {
      return `ALTER TABLE ${tblIdent} ADD ${parts.join(" ")};`;
    }
    return `ALTER TABLE ${tblIdent} ADD COLUMN ${parts.join(" ")};`;
  }

  if (op.kind === "drop_column") {
    const tblIdent = qualify(op.namespace, op.table);
    const colIdent = quoteSqlIdentifier(op.columnName, engine, spannerDialect);
    return `ALTER TABLE ${tblIdent} DROP COLUMN ${colIdent};`;
  }

  if (op.kind === "create_index") {
    const tblIdent = qualify(op.namespace, op.table);
    const idxIdent = quoteSqlIdentifier(op.indexName, engine, spannerDialect);
    const cols = op.columns.map((c) => quoteSqlIdentifier(c, engine, spannerDialect)).join(", ");
    return `CREATE ${op.unique ? "UNIQUE " : ""}INDEX ${idxIdent} ON ${tblIdent} (${cols});`;
  }

  if (op.kind === "drop_index") {
    const idxIdent = quoteSqlIdentifier(op.indexName, engine, spannerDialect);
    if (
      (engine === "mysql" || engine === "maria_db" || engine === "ti_db" || engine === "sql_server") &&
      op.table
    ) {
      return `DROP INDEX ${idxIdent} ON ${qualify(op.namespace, op.table)};`;
    }
    return `DROP INDEX ${idxIdent};`;
  }

  if (op.kind === "truncate_table") {
    const tblIdent = qualify(op.namespace, op.table);
    if (engine === "sqlite" || engine === "libsql") {
      return `DELETE FROM ${tblIdent};`;
    }
    return `TRUNCATE TABLE ${tblIdent};`;
  }

  const tblIdent = qualify(op.namespace, op.table);
  return `DROP TABLE ${tblIdent};`;
}

export interface SchemaColumnDiff {
  columnName: string;
  kind: "added" | "removed" | "changed" | "unchanged";
  left?: ColumnMeta;
  right?: ColumnMeta;
  changes: string[];
}

export interface LocalTableSchemaDiff {
  columns: SchemaColumnDiff[];
  migrationSql: string[];
}

/** Client-side table schema comparator & migration DDL generator (Schema Diff). */
export function diffTableSchemasLocal(
  source: TableMeta,
  target: TableMeta,
  engine: EngineId,
  targetNamespace?: string | null,
  spannerDialect?: SpannerDialectKind,
): LocalTableSchemaDiff {
  const srcMap = new Map(source.columns.map((c) => [c.name.toLowerCase(), c]));
  const tgtMap = new Map(target.columns.map((c) => [c.name.toLowerCase(), c]));
  const columns: SchemaColumnDiff[] = [];
  const migrationSql: string[] = [];

  for (const srcCol of source.columns) {
    const tgtCol = tgtMap.get(srcCol.name.toLowerCase());
    if (!tgtCol) {
      columns.push({
        columnName: srcCol.name,
        kind: "added",
        left: srcCol,
        changes: ["Missing in target"],
      });
      migrationSql.push(
        buildDdlSqlLocal(
          {
            kind: "add_column",
            namespace: targetNamespace ?? null,
            table: target.name,
            column: {
              name: srcCol.name,
              dataType: srcCol.data_type,
              nullable: srcCol.nullable,
              isPrimaryKey: srcCol.is_primary_key,
              defaultExpr: srcCol.default_expr,
            },
          },
          engine,
          spannerDialect,
        ),
      );
    } else {
      const changes: string[] = [];
      if (srcCol.data_type.toLowerCase() !== tgtCol.data_type.toLowerCase()) {
        changes.push(`type: ${tgtCol.data_type} → ${srcCol.data_type}`);
      }
      if (srcCol.nullable !== tgtCol.nullable) {
        changes.push(`nullable: ${String(tgtCol.nullable)} → ${String(srcCol.nullable)}`);
      }
      if ((srcCol.default_expr ?? "") !== (tgtCol.default_expr ?? "")) {
        changes.push(`default: ${tgtCol.default_expr ?? "NULL"} → ${srcCol.default_expr ?? "NULL"}`);
      }
      columns.push({
        columnName: srcCol.name,
        kind: changes.length > 0 ? "changed" : "unchanged",
        left: srcCol,
        right: tgtCol,
        changes,
      });
      if (changes.length > 0) {
        const tblIdent = quoteQualifiedTableName(
          targetNamespace && targetNamespace !== "main" && targetNamespace !== "public"
            ? `${targetNamespace}.${target.name}`
            : target.name,
          engine,
          spannerDialect,
        );
        const colIdent = quoteSqlIdentifier(srcCol.name, engine, spannerDialect);
        const nullClause = srcCol.nullable ? " NULL" : " NOT NULL";
        const defaultClause = srcCol.default_expr?.trim()
          ? ` DEFAULT ${srcCol.default_expr.trim()}`
          : "";
        if (engine === "mysql" || engine === "maria_db" || engine === "ti_db") {
          migrationSql.push(
            `-- Review column change (${changes.join(", ")})\nALTER TABLE ${tblIdent} MODIFY COLUMN ${colIdent} ${srcCol.data_type}${nullClause}${defaultClause};`,
          );
        } else if (engine === "sql_server") {
          migrationSql.push(
            `-- Review column change (${changes.join(", ")})\nALTER TABLE ${tblIdent} ALTER COLUMN ${colIdent} ${srcCol.data_type}${nullClause};`,
          );
        } else if (engine === "sqlite" || engine === "libsql") {
          migrationSql.push(
            `-- SQLite does not support ALTER COLUMN TYPE in place (${changes.join(", ")}) for ${tblIdent}.${colIdent}; rebuild table to apply.`,
          );
        } else {
          migrationSql.push(
            `-- Review column change (${changes.join(", ")})\nALTER TABLE ${tblIdent} ALTER COLUMN ${colIdent} TYPE ${srcCol.data_type};`,
          );
        }
      }
    }
  }

  for (const tgtCol of target.columns) {
    if (!srcMap.has(tgtCol.name.toLowerCase())) {
      columns.push({
        columnName: tgtCol.name,
        kind: "removed",
        right: tgtCol,
        changes: ["Only in target"],
      });
      migrationSql.push(
        buildDdlSqlLocal(
          {
            kind: "drop_column",
            namespace: targetNamespace ?? null,
            table: target.name,
            columnName: tgtCol.name,
          },
          engine,
          spannerDialect,
        ),
      );
    }
  }

  return { columns, migrationSql };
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
    out = out.replace(re, (_m, offset: number) => (offset === 0 ? clause : `\n${clause}`));
  }
  return out.replace(/\n+/g, "\n").trim();
}
