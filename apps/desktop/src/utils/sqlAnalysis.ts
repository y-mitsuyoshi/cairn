export type SqlDiagnosticSeverity = "error" | "warning" | "info";

export type SqlDiagnosticCode =
  | "expand_star"
  | "unknown_table"
  | "unknown_column"
  | "ambiguous_column"
  | (string & {});

export interface SqlQuickFix {
  label: string;
  from: number;
  to: number;
  replacement: string;
}

export interface SqlDiagnostic {
  severity: SqlDiagnosticSeverity;
  from: number;
  to: number;
  code: SqlDiagnosticCode;
  message: string;
  quickFix?: SqlQuickFix | undefined;
}

export interface SchemaColumnSnapshot {
  name: string;
  data_type?: string | undefined;
  nullable?: boolean | undefined;
  is_primary_key?: boolean | undefined;
  default_expr?: string | null | undefined;
}

export interface SchemaTableSnapshot {
  name: string;
  kind?: string | undefined;
  columns: readonly SchemaColumnSnapshot[];
}

export interface SchemaNamespaceSnapshot {
  name: string;
  tables: readonly SchemaTableSnapshot[];
}

/** Structural superset of `RelationalSchema` so callers and tests can pass full or minimal schemas. */
export interface SchemaSnapshot {
  namespaces: readonly SchemaNamespaceSnapshot[];
}

export interface ResolvedSqlSymbol {
  kind: "table" | "column";
  schemaName?: string | undefined;
  tableName: string;
  columnName?: string | undefined;
  aliasName?: string | undefined;
  from: number;
  to: number;
}

export interface RenameAliasEdit {
  from: number;
  to: number;
  replacement: string;
}

export interface RenameAliasResult {
  sql: string;
  oldAlias: string;
  newAlias: string;
  editCount: number;
  edits: RenameAliasEdit[];
}

type TokenKind = "word" | "ident" | "string" | "number" | "symbol" | "operator" | "param";

interface SqlToken {
  kind: TokenKind;
  text: string;
  raw: string;
  upper: string;
  from: number;
  to: number;
  quoteChar?: '"' | "`" | "[" | undefined;
}

interface IndexedSchemaTable {
  schemaName: string;
  table: SchemaTableSnapshot;
  columnsByLower: Map<string, SchemaColumnSnapshot>;
  columnNames: string[];
}

interface SchemaIndex {
  byQualified: Map<string, IndexedSchemaTable>;
  byBare: Map<string, IndexedSchemaTable[]>;
  allTables: IndexedSchemaTable[];
}

interface TableBinding {
  schemaName?: string | undefined;
  tableName: string;
  rawName: string;
  from: number;
  to: number;
  schemaToken?: SqlToken | undefined;
  tableToken?: SqlToken | undefined;
  alias?: string | undefined;
  aliasToken?: SqlToken | undefined;
  resolved: IndexedSchemaTable | null;
  isCte: boolean;
  isDerived: boolean;
  isSystem: boolean;
}

interface QueryScope {
  id: number;
  parentId: number | null;
  startTokenIdx: number;
  endTokenIdx: number;
  statementKind: string;
  bindings: TableBinding[];
  byAliasOrName: Map<string, TableBinding>;
  selectAliases: Set<string>;
}

const MAX_ANALYSIS_BYTES = 120_000;

const SYSTEM_TABLE_PREFIXES = [
  "sqlite_",
  "pg_",
  "information_schema",
  "sys.",
  "sys_",
  "performance_schema",
  "mysql.",
  "system.",
  "dual",
];

/** Keywords that cannot be implicit table aliases after `FROM table_name`. */
const NON_ALIAS_KEYWORDS = new Set([
  "WHERE",
  "JOIN",
  "INNER",
  "LEFT",
  "RIGHT",
  "FULL",
  "CROSS",
  "NATURAL",
  "OUTER",
  "STRAIGHT_JOIN",
  "ON",
  "USING",
  "GROUP",
  "ORDER",
  "HAVING",
  "LIMIT",
  "OFFSET",
  "FETCH",
  "UNION",
  "INTERSECT",
  "EXCEPT",
  "SET",
  "VALUES",
  "RETURNING",
  "FOR",
  "WINDOW",
  "QUALIFY",
  "INTO",
  "AS",
  "AND",
  "OR",
  "SELECT",
  "FROM",
  "WITH",
  "WHEN",
  "THEN",
  "ELSE",
  "END",
  "ASC",
  "DESC",
  "NULLS",
  "LATERAL",
  "APPLY",
  "PREWHERE",
  "FINAL",
  "SAMPLE",
  "FORMAT",
  "SETTINGS",
  "LOCK",
  "PIVOT",
  "UNPIVOT",
  "TABLESAMPLE",
  "FORCE",
  "USE",
  "IGNORE",
]);

/** Clause keywords that terminate a `FROM` table list. */
const FROM_TERMINATORS = new Set([
  "WHERE",
  "GROUP",
  "HAVING",
  "ORDER",
  "LIMIT",
  "OFFSET",
  "FETCH",
  "UNION",
  "INTERSECT",
  "EXCEPT",
  "WINDOW",
  "QUALIFY",
  "FOR",
  "INTO",
  "RETURNING",
  "SET",
  "VALUES",
  "PREWHERE",
  "FORMAT",
  "SETTINGS",
  "SELECT",
]);

/** SQL keywords, built-in constants, types, and interval units that are not column references. */
const SQL_NON_COLUMN_WORDS = new Set([
  "SELECT",
  "DISTINCT",
  "ALL",
  "TOP",
  "PERCENT",
  "WITH",
  "RECURSIVE",
  "MATERIALIZED",
  "FROM",
  "WHERE",
  "AND",
  "OR",
  "NOT",
  "XOR",
  "IS",
  "NULL",
  "TRUE",
  "FALSE",
  "UNKNOWN",
  "IN",
  "BETWEEN",
  "LIKE",
  "ILIKE",
  "SIMILAR",
  "TO",
  "ESCAPE",
  "REGEXP",
  "RLIKE",
  "GLOB",
  "MATCH",
  "EXISTS",
  "ANY",
  "SOME",
  "AS",
  "ON",
  "USING",
  "JOIN",
  "INNER",
  "LEFT",
  "RIGHT",
  "FULL",
  "OUTER",
  "CROSS",
  "NATURAL",
  "LATERAL",
  "GROUP",
  "BY",
  "HAVING",
  "ORDER",
  "ASC",
  "DESC",
  "NULLS",
  "FIRST",
  "LAST",
  "LIMIT",
  "OFFSET",
  "FETCH",
  "NEXT",
  "ROW",
  "ROWS",
  "ONLY",
  "TIES",
  "UNION",
  "INTERSECT",
  "EXCEPT",
  "CASE",
  "WHEN",
  "THEN",
  "ELSE",
  "END",
  "CAST",
  "CONVERT",
  "TRY_CAST",
  "SAFE_CAST",
  "OVER",
  "PARTITION",
  "RANGE",
  "GROUPS",
  "UNBOUNDED",
  "PRECEDING",
  "FOLLOWING",
  "CURRENT",
  "EXCLUDE",
  "NO",
  "OTHERS",
  "WINDOW",
  "FILTER",
  "WITHIN",
  "COLLATE",
  "DEFAULT",
  "VALUES",
  "SET",
  "UPDATE",
  "DELETE",
  "INSERT",
  "INTO",
  "RETURNING",
  "CONFLICT",
  "DO",
  "NOTHING",
  "DUPLICATE",
  "KEY",
  "QUALIFY",
  "FOR",
  "SHARE",
  "NOWAIT",
  "SKIP",
  "LOCKED",
  "OF",
  "ONLY",
  "CUBE",
  "ROLLUP",
  "GROUPING",
  "SETS",
  "LATERAL",
  "BOTH",
  "LEADING",
  "TRAILING",
  // Common niladic SQL functions / constants
  "CURRENT_DATE",
  "CURRENT_TIME",
  "CURRENT_TIMESTAMP",
  "CURRENT_USER",
  "SESSION_USER",
  "SYSTEM_USER",
  "LOCALTIME",
  "LOCALTIMESTAMP",
  "USER",
  "SYSDATE",
  "SYSTIMESTAMP",
  "ROWNUM",
  "ROWID",
  "CTID",
  "OID",
  // Date / interval units & extract fields
  "INTERVAL",
  "YEAR",
  "YEARS",
  "MONTH",
  "MONTHS",
  "WEEK",
  "WEEKS",
  "DAY",
  "DAYS",
  "HOUR",
  "HOURS",
  "MINUTE",
  "MINUTES",
  "SECOND",
  "SECONDS",
  "MILLISECOND",
  "MICROSECOND",
  "EPOCH",
  "QUARTER",
  "DOW",
  "DOY",
  "TIMEZONE",
  "ZONE",
  "AT",
  "TIME",
  // Common SQL types (used in CAST / literals)
  "INT",
  "INT2",
  "INT4",
  "INT8",
  "INT64",
  "INTEGER",
  "BIGINT",
  "SMALLINT",
  "TINYINT",
  "MEDIUMINT",
  "NUMERIC",
  "DECIMAL",
  "FLOAT",
  "FLOAT4",
  "FLOAT8",
  "FLOAT64",
  "DOUBLE",
  "PRECISION",
  "REAL",
  "BOOL",
  "BOOLEAN",
  "TEXT",
  "VARCHAR",
  "NVARCHAR",
  "CHAR",
  "CHARACTER",
  "VARYING",
  "STRING",
  "BYTES",
  "BLOB",
  "BYTEA",
  "CLOB",
  "DATE",
  "DATETIME",
  "TIMESTAMP",
  "TIMESTAMPTZ",
  "JSON",
  "JSONB",
  "UUID",
  "ARRAY",
  "STRUCT",
  "SIGNED",
  "UNSIGNED",
  // Special keywords in DML/DDL
  "EXCLUDED",
  "NEW",
  "OLD",
]);

/** Reserved words that should be quoted when emitted in expanded column lists. */
const RESERVED_COLUMN_KEYWORDS = new Set([
  "SELECT",
  "FROM",
  "WHERE",
  "ORDER",
  "GROUP",
  "HAVING",
  "LIMIT",
  "OFFSET",
  "JOIN",
  "INNER",
  "LEFT",
  "RIGHT",
  "FULL",
  "OUTER",
  "CROSS",
  "ON",
  "USING",
  "AS",
  "IN",
  "IS",
  "NOT",
  "AND",
  "OR",
  "NULL",
  "TRUE",
  "FALSE",
  "CASE",
  "WHEN",
  "THEN",
  "ELSE",
  "END",
  "TABLE",
  "INDEX",
  "CREATE",
  "DROP",
  "ALTER",
  "INSERT",
  "INTO",
  "VALUES",
  "UPDATE",
  "SET",
  "DELETE",
  "DEFAULT",
  "PRIMARY",
  "FOREIGN",
  "KEY",
  "REFERENCES",
  "CONSTRAINT",
  "CHECK",
  "UNIQUE",
  "DISTINCT",
  "UNION",
  "ALL",
  "USER",
  "DESC",
  "ASC",
  "BY",
  "TO",
  "FOR",
  "WITH",
  "RETURN",
  "RETURNING",
  "WINDOW",
]);

function usesBacktickDialect(dialect?: string): boolean {
  if (!dialect) return false;
  const d = dialect.toLowerCase();
  return (
    d === "mysql" ||
    d === "maria_db" ||
    d === "mariadb" ||
    d === "ti_db" ||
    d === "tidb" ||
    d === "click_house" ||
    d === "clickhouse" ||
    d === "big_query" ||
    d === "bigquery" ||
    d === "spanner_google_sql" ||
    d === "google_sql"
  );
}

function usesBracketDialect(dialect?: string): boolean {
  if (!dialect) return false;
  const d = dialect.toLowerCase();
  return d === "t_sql" || d === "tsql" || d === "sql_server" || d === "mssql";
}

function usesBackslashStringEscapes(dialect?: string): boolean {
  return usesBacktickDialect(dialect);
}

export function formatSqlIdentifier(ident: string, dialect?: string): string {
  const clean = ident.replace(/\0/g, "");
  const isSimple = /^[A-Za-z_][A-Za-z0-9_]*$/.test(clean);
  if (isSimple && !RESERVED_COLUMN_KEYWORDS.has(clean.toUpperCase())) {
    return clean;
  }
  if (usesBracketDialect(dialect)) {
    return `[${clean.replace(/]/g, "]]")}]`;
  }
  if (usesBacktickDialect(dialect)) {
    return `\`${clean.replace(/`/g, "``")}\``;
  }
  return `"${clean.replace(/"/g, '""')}"`;
}

function levenshtein(a: string, b: string): number {
  const la = a.length;
  const lb = b.length;
  if (la === 0) return lb;
  if (lb === 0) return la;
  const prev = new Array<number>(lb + 1);
  const curr = new Array<number>(lb + 1);
  for (let j = 0; j <= lb; j += 1) prev[j] = j;
  for (let i = 1; i <= la; i += 1) {
    curr[0] = i;
    const ca = a[i - 1];
    for (let j = 1; j <= lb; j += 1) {
      const cost = ca === b[j - 1] ? 0 : 1;
      curr[j] = Math.min(
        (prev[j] ?? 0) + 1,
        (curr[j - 1] ?? 0) + 1,
        (prev[j - 1] ?? 0) + cost,
      );
    }
    for (let j = 0; j <= lb; j += 1) prev[j] = curr[j] ?? 0;
  }
  return prev[lb] ?? 0;
}

function findClosestMatch(needle: string, candidates: readonly string[], maxDist = 2): string | null {
  const lowNeedle = needle.toLowerCase();
  let best: string | null = null;
  let bestDist = maxDist + 1;
  for (const cand of candidates) {
    const lowCand = cand.toLowerCase();
    if (Math.abs(lowCand.length - lowNeedle.length) > maxDist) continue;
    const d = levenshtein(lowNeedle, lowCand);
    if (d > 0 && d < bestDist) {
      bestDist = d;
      best = cand;
    }
  }
  return best;
}

function buildSchemaIndex(schema: SchemaSnapshot | null | undefined): SchemaIndex {
  const byQualified = new Map<string, IndexedSchemaTable>();
  const byBare = new Map<string, IndexedSchemaTable[]>();
  const allTables: IndexedSchemaTable[] = [];

  if (!schema) {
    return { byQualified, byBare, allTables };
  }

  for (const ns of schema.namespaces) {
    const nsLow = ns.name.toLowerCase();
    for (const table of ns.tables) {
      const columnsByLower = new Map<string, SchemaColumnSnapshot>();
      const columnNames: string[] = [];
      for (const col of table.columns) {
        columnsByLower.set(col.name.toLowerCase(), col);
        columnNames.push(col.name);
      }
      const entry: IndexedSchemaTable = {
        schemaName: ns.name,
        table,
        columnsByLower,
        columnNames,
      };
      allTables.push(entry);
      const tLow = table.name.toLowerCase();
      byQualified.set(`${nsLow}.${tLow}`, entry);
      const list = byBare.get(tLow) ?? [];
      list.push(entry);
      byBare.set(tLow, list);
    }
  }

  return { byQualified, byBare, allTables };
}

function lookupSchemaTable(
  index: SchemaIndex,
  tableName: string,
  schemaName?: string,
): IndexedSchemaTable | null {
  const tLow = tableName.toLowerCase();
  if (schemaName) {
    const q = index.byQualified.get(`${schemaName.toLowerCase()}.${tLow}`);
    if (q) return q;
  }
  const matches = index.byBare.get(tLow);
  return matches && matches.length > 0 ? (matches[0] ?? null) : null;
}

function isSystemTableName(rawLower: string, bareLower: string): boolean {
  return SYSTEM_TABLE_PREFIXES.some(
    (prefix) => rawLower.startsWith(prefix) || bareLower.startsWith(prefix),
  );
}

/**
 * Quote-, comment-, and PostgreSQL dollar-quote-aware SQL lexer.
 */
function tokenizeSql(sql: string, dialect?: string): SqlToken[] {
  const tokens: SqlToken[] = [];
  const allowBackslash = usesBackslashStringEscapes(dialect);
  const len = sql.length;
  let i = 0;

  while (i < len) {
    const ch = sql[i] ?? "";
    const next = sql[i + 1] ?? "";

    // Whitespace
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }

    // Line comment --
    if (ch === "-" && next === "-") {
      while (i < len && sql[i] !== "\n") i += 1;
      continue;
    }

    // Block comment /* ... */ (supports PostgreSQL nested block comments)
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

    // Brace parameter ${param_name}
    if (ch === "$" && next === "{") {
      const m = /^\$\{[A-Za-z_][A-Za-z0-9_]*\}/.exec(sql.slice(i));
      if (m) {
        const raw = m[0];
        tokens.push({
          kind: "param",
          text: raw,
          raw,
          upper: "",
          from: i,
          to: i + raw.length,
        });
        i += raw.length;
        continue;
      }
    }

    // PostgreSQL dollar-quoted string $tag$...$tag$
    if (ch === "$") {
      const tagMatch = /^\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$/.exec(sql.slice(i));
      if (tagMatch) {
        const tag = tagMatch[0];
        const start = i;
        const closeIdx = sql.indexOf(tag, i + tag.length);
        if (closeIdx === -1) {
          tokens.push({
            kind: "string",
            text: sql.slice(start),
            raw: sql.slice(start),
            upper: "",
            from: start,
            to: len,
          });
          break;
        }
        const end = closeIdx + tag.length;
        const raw = sql.slice(start, end);
        tokens.push({
          kind: "string",
          text: raw,
          raw,
          upper: "",
          from: start,
          to: end,
        });
        i = end;
        continue;
      }
      // Positional parameter $1, $2
      const posMatch = /^\$\d+/.exec(sql.slice(i));
      if (posMatch) {
        const raw = posMatch[0];
        tokens.push({
          kind: "param",
          text: raw,
          raw,
          upper: "",
          from: i,
          to: i + raw.length,
        });
        i += raw.length;
        continue;
      }
    }

    // Single-quoted string literal
    if (ch === "'") {
      const start = i;
      i += 1;
      const prevChar = start > 0 ? (sql[start - 1] ?? "") : "";
      const isPgEscape = prevChar === "E" || prevChar === "e";
      while (i < len) {
        if ((allowBackslash || isPgEscape) && sql[i] === "\\") {
          i += 2;
          continue;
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
      const raw = sql.slice(start, i);
      tokens.push({
        kind: "string",
        text: raw.slice(1, raw.endsWith("'") && raw.length >= 2 ? -1 : undefined),
        raw,
        upper: "",
        from: start,
        to: i,
      });
      continue;
    }

    // Quoted identifiers: "..." or `...`
    if (ch === '"' || ch === "`") {
      const quote = ch;
      const start = i;
      i += 1;
      let inner = "";
      while (i < len) {
        if (sql[i] === quote) {
          if (sql[i + 1] === quote) {
            inner += quote;
            i += 2;
            continue;
          }
          i += 1;
          break;
        }
        inner += sql[i] ?? "";
        i += 1;
      }
      const raw = sql.slice(start, i);
      tokens.push({
        kind: "ident",
        text: inner,
        raw,
        upper: inner.toUpperCase(),
        from: start,
        to: i,
        quoteChar: quote,
      });
      continue;
    }

    // Bracket-quoted identifier [col] (T-SQL)
    if (ch === "[" && usesBracketDialect(dialect)) {
      const start = i;
      i += 1;
      let inner = "";
      while (i < len) {
        if (sql[i] === "]") {
          if (sql[i + 1] === "]") {
            inner += "]";
            i += 2;
            continue;
          }
          i += 1;
          break;
        }
        inner += sql[i] ?? "";
        i += 1;
      }
      const raw = sql.slice(start, i);
      tokens.push({
        kind: "ident",
        text: inner,
        raw,
        upper: inner.toUpperCase(),
        from: start,
        to: i,
        quoteChar: "[",
      });
      continue;
    }

    // PostgreSQL cast operator ::
    if (ch === ":" && next === ":") {
      tokens.push({
        kind: "operator",
        text: "::",
        raw: "::",
        upper: "::",
        from: i,
        to: i + 2,
      });
      i += 2;
      continue;
    }

    // Assignment operator :=
    if (ch === ":" && next === "=") {
      tokens.push({
        kind: "operator",
        text: ":=",
        raw: ":=",
        upper: ":=",
        from: i,
        to: i + 2,
      });
      i += 2;
      continue;
    }

    // Named colon parameter :param_name
    if (ch === ":" && /[A-Za-z_]/.test(next)) {
      const prevCh = i > 0 ? (sql[i - 1] ?? "") : "";
      if (!/[A-Za-z0-9_:]/.test(prevCh)) {
        const start = i;
        i += 2;
        while (i < len && /[A-Za-z0-9_]/.test(sql[i] ?? "")) i += 1;
        const raw = sql.slice(start, i);
        tokens.push({
          kind: "param",
          text: raw,
          raw,
          upper: "",
          from: start,
          to: i,
        });
        continue;
      }
    }

    // MySQL system variable @@var or named @param
    if (ch === "@") {
      if (next === "@") {
        const start = i;
        i += 2;
        while (i < len && /[A-Za-z0-9_.]/.test(sql[i] ?? "")) i += 1;
        const raw = sql.slice(start, i);
        tokens.push({
          kind: "param",
          text: raw,
          raw,
          upper: raw.toUpperCase(),
          from: start,
          to: i,
        });
        continue;
      }
      if (/[A-Za-z_]/.test(next)) {
        const prevCh = i > 0 ? (sql[i - 1] ?? "") : "";
        if (!/[A-Za-z0-9_.+-]/.test(prevCh)) {
          const start = i;
          i += 2;
          while (i < len && /[A-Za-z0-9_]/.test(sql[i] ?? "")) i += 1;
          const raw = sql.slice(start, i);
          tokens.push({
            kind: "param",
            text: raw,
            raw,
            upper: "",
            from: start,
            to: i,
          });
          continue;
        }
      }
    }

    // Numbers
    if (/[0-9]/.test(ch)) {
      const start = i;
      i += 1;
      while (i < len && /[0-9._eE]/.test(sql[i] ?? "")) {
        if ((sql[i] === "e" || sql[i] === "E") && (sql[i + 1] === "+" || sql[i + 1] === "-")) {
          i += 2;
          continue;
        }
        i += 1;
      }
      const raw = sql.slice(start, i);
      tokens.push({
        kind: "number",
        text: raw,
        raw,
        upper: raw,
        from: start,
        to: i,
      });
      continue;
    }

    // Punctuation / symbols
    if (ch === "(" || ch === ")" || ch === "," || ch === ";" || ch === "." || ch === "*") {
      tokens.push({
        kind: "symbol",
        text: ch,
        raw: ch,
        upper: ch,
        from: i,
        to: i + 1,
      });
      i += 1;
      continue;
    }

    // Multi-char operators
    const two = ch + next;
    if (
      two === "!=" ||
      two === "<>" ||
      two === "<=" ||
      two === ">=" ||
      two === "||" ||
      two === "->" ||
      two === "#>" ||
      two === "@>" ||
      two === "<@"
    ) {
      let end = i + 2;
      if ((two === "->" || two === "#>") && sql[end] === ">") {
        end += 1;
      }
      const raw = sql.slice(i, end);
      tokens.push({
        kind: "operator",
        text: raw,
        raw,
        upper: raw,
        from: i,
        to: end,
      });
      i = end;
      continue;
    }

    // Single-char operators
    if (/[+\-/%<>=&|^~!?]/.test(ch)) {
      tokens.push({
        kind: "operator",
        text: ch,
        raw: ch,
        upper: ch,
        from: i,
        to: i + 1,
      });
      i += 1;
      continue;
    }

    // Bare word / identifier
    if (/[A-Za-z_]/.test(ch)) {
      const start = i;
      i += 1;
      while (i < len && /[A-Za-z0-9_$]/.test(sql[i] ?? "")) i += 1;
      const raw = sql.slice(start, i);
      tokens.push({
        kind: "word",
        text: raw,
        raw,
        upper: raw.toUpperCase(),
        from: start,
        to: i,
      });
      continue;
    }

    i += 1;
  }

  return tokens;
}

function splitStatements(tokens: SqlToken[]): SqlToken[][] {
  const stmts: SqlToken[][] = [];
  let cur: SqlToken[] = [];
  for (const tok of tokens) {
    if (tok.kind === "symbol" && tok.text === ";") {
      if (cur.length > 0) stmts.push(cur);
      cur = [];
    } else {
      cur.push(tok);
    }
  }
  if (cur.length > 0) stmts.push(cur);
  return stmts;
}

function isIdentLike(tok: SqlToken | undefined): tok is SqlToken {
  return Boolean(tok && (tok.kind === "word" || tok.kind === "ident"));
}

function findMatchingCloseParen(stmt: SqlToken[], openIdx: number): number {
  let depth = 0;
  for (let i = openIdx; i < stmt.length; i += 1) {
    const t = stmt[i];
    if (!t) continue;
    if (t.kind === "symbol" && t.text === "(") depth += 1;
    else if (t.kind === "symbol" && t.text === ")") {
      depth -= 1;
      if (depth === 0) return i;
    }
  }
  return stmt.length - 1;
}

function isInsideFromFunctionCall(stmt: SqlToken[], fromIdx: number): boolean {
  let depth = 0;
  for (let back = fromIdx - 1; back >= 0; back -= 1) {
    const bt = stmt[back];
    if (!bt) continue;
    if (bt.kind === "symbol" && bt.text === ")") {
      depth += 1;
    } else if (bt.kind === "symbol" && bt.text === "(") {
      if (depth === 0) {
        const fnTok = stmt[back - 1];
        return Boolean(
          fnTok &&
            fnTok.kind === "word" &&
            (fnTok.upper === "EXTRACT" ||
              fnTok.upper === "TRIM" ||
              fnTok.upper === "SUBSTRING" ||
              fnTok.upper === "OVERLAY"),
        );
      }
      depth -= 1;
    }
  }
  return false;
}

/** Extract CTE names declared in `WITH [RECURSIVE] name [(...)] AS (...)` at top level of a statement. */
function extractCteNames(stmt: SqlToken[]): Set<string> {
  const cteNames = new Set<string>();
  let idx = 0;
  if (stmt[idx]?.kind !== "word" || stmt[idx]?.upper !== "WITH") {
    return cteNames;
  }
  idx += 1;
  if (stmt[idx]?.kind === "word" && stmt[idx]?.upper === "RECURSIVE") {
    idx += 1;
  }

  while (idx < stmt.length) {
    const nameTok = stmt[idx];
    if (!isIdentLike(nameTok)) break;
    let cursor = idx + 1;

    // Optional CTE column list: `WITH cte (a, b) AS (...)`
    if (stmt[cursor]?.kind === "symbol" && stmt[cursor]?.text === "(") {
      cursor = findMatchingCloseParen(stmt, cursor) + 1;
    }

    if (stmt[cursor]?.kind !== "word" || stmt[cursor]?.upper !== "AS") {
      break;
    }
    cteNames.add(nameTok.text.toLowerCase());
    cursor += 1;

    // Optional PostgreSQL `[NOT] MATERIALIZED`
    if (stmt[cursor]?.kind === "word" && stmt[cursor]?.upper === "NOT") {
      cursor += 1;
    }
    if (stmt[cursor]?.kind === "word" && stmt[cursor]?.upper === "MATERIALIZED") {
      cursor += 1;
    }

    if (stmt[cursor]?.kind === "symbol" && stmt[cursor]?.text === "(") {
      cursor = findMatchingCloseParen(stmt, cursor) + 1;
    } else {
      break;
    }

    if (stmt[cursor]?.kind === "symbol" && stmt[cursor]?.text === ",") {
      idx = cursor + 1;
      continue;
    }
    break;
  }

  return cteNames;
}

function parseOptionalAlias(
  stmt: SqlToken[],
  startIdx: number,
  endLimit: number,
): { alias?: string; aliasToken?: SqlToken; nextIdx: number } {
  const tok = stmt[startIdx];
  if (!tok || startIdx > endLimit) {
    return { nextIdx: startIdx };
  }
  if (tok.kind === "word" && tok.upper === "AS") {
    const aliasTok = stmt[startIdx + 1];
    if (aliasTok && startIdx + 1 <= endLimit && isIdentLike(aliasTok)) {
      return { alias: aliasTok.text, aliasToken: aliasTok, nextIdx: startIdx + 2 };
    }
    return { nextIdx: startIdx + 1 };
  }
  if (isIdentLike(tok) && (tok.kind === "ident" || !NON_ALIAS_KEYWORDS.has(tok.upper))) {
    return { alias: tok.text, aliasToken: tok, nextIdx: startIdx + 1 };
  }
  return { nextIdx: startIdx };
}

function parseSingleTableSource(
  stmt: SqlToken[],
  startIdx: number,
  endLimit: number,
  schemaIndex: SchemaIndex,
  cteNames: Set<string>,
): { binding: TableBinding | null; nextIdx: number } {
  let idx = startIdx;
  // Skip optional LATERAL / ONLY modifiers
  while (
    idx <= endLimit &&
    stmt[idx]?.kind === "word" &&
    (stmt[idx]?.upper === "LATERAL" || stmt[idx]?.upper === "ONLY")
  ) {
    idx += 1;
  }
  const tok = stmt[idx];
  if (!tok || idx > endLimit) {
    return { binding: null, nextIdx: idx };
  }

  // Derived table / subquery: `(SELECT ...) [AS] alias`
  if (tok.kind === "symbol" && tok.text === "(") {
    const closeIdx = Math.min(endLimit, findMatchingCloseParen(stmt, idx));
    const aliasRes = parseOptionalAlias(stmt, closeIdx + 1, endLimit);
    if (aliasRes.alias && aliasRes.aliasToken) {
      return {
        binding: {
          tableName: aliasRes.alias,
          rawName: aliasRes.alias,
          from: tok.from,
          to: stmt[closeIdx]?.to ?? tok.to,
          alias: aliasRes.alias,
          aliasToken: aliasRes.aliasToken,
          resolved: null,
          isCte: false,
          isDerived: true,
          isSystem: false,
        },
        nextIdx: aliasRes.nextIdx,
      };
    }
    return { binding: null, nextIdx: aliasRes.nextIdx };
  }

  // Skip VALUES / UNNEST
  if (
    tok.kind === "word" &&
    (tok.upper === "VALUES" || tok.upper === "UNNEST")
  ) {
    const nextTok = stmt[idx + 1];
    if (nextTok?.kind === "symbol" && nextTok.text === "(") {
      const closeIdx = Math.min(endLimit, findMatchingCloseParen(stmt, idx + 1));
      const aliasRes = parseOptionalAlias(stmt, closeIdx + 1, endLimit);
      if (aliasRes.alias && aliasRes.aliasToken) {
        return {
          binding: {
            tableName: aliasRes.alias,
            rawName: aliasRes.alias,
            from: tok.from,
            to: stmt[closeIdx]?.to ?? tok.to,
            alias: aliasRes.alias,
            aliasToken: aliasRes.aliasToken,
            resolved: null,
            isCte: false,
            isDerived: true,
            isSystem: false,
          },
          nextIdx: aliasRes.nextIdx,
        };
      }
      return { binding: null, nextIdx: aliasRes.nextIdx };
    }
    return { binding: null, nextIdx: idx + 1 };
  }

  if (!isIdentLike(tok)) {
    return { binding: null, nextIdx: idx + 1 };
  }

  // Parse qualified name: `table`, `schema.table`, or `catalog.schema.table`
  const parts: SqlToken[] = [tok];
  let cursor = idx + 1;
  while (
    cursor + 1 <= endLimit &&
    stmt[cursor]?.kind === "symbol" &&
    stmt[cursor]?.text === "." &&
    isIdentLike(stmt[cursor + 1])
  ) {
    parts.push(stmt[cursor + 1]!);
    cursor += 2;
  }

  // Table-valued function call e.g. `FROM generate_series(1, 10) g`
  if (cursor <= endLimit && stmt[cursor]?.kind === "symbol" && stmt[cursor]?.text === "(") {
    const closeIdx = Math.min(endLimit, findMatchingCloseParen(stmt, cursor));
    const aliasRes = parseOptionalAlias(stmt, closeIdx + 1, endLimit);
    if (aliasRes.alias && aliasRes.aliasToken) {
      return {
        binding: {
          tableName: aliasRes.alias,
          rawName: aliasRes.alias,
          from: tok.from,
          to: stmt[closeIdx]?.to ?? tok.to,
          alias: aliasRes.alias,
          aliasToken: aliasRes.aliasToken,
          resolved: null,
          isCte: false,
          isDerived: true,
          isSystem: false,
        },
        nextIdx: aliasRes.nextIdx,
      };
    }
    return { binding: null, nextIdx: aliasRes.nextIdx };
  }

  const tableToken = parts[parts.length - 1]!;
  const schemaToken = parts.length >= 2 ? parts[parts.length - 2] : undefined;
  const schemaName = schemaToken?.text;
  const tableName = tableToken.text;
  const rawName = parts.map((p) => p.text).join(".");
  const from = parts[0]!.from;
  const to = tableToken.to;

  const rawLower = rawName.toLowerCase();
  const bareLower = tableName.toLowerCase();
  const isCte = !schemaName && cteNames.has(bareLower);
  const isSystem = isSystemTableName(rawLower, bareLower);
  const resolved = isCte ? null : lookupSchemaTable(schemaIndex, tableName, schemaName);

  const aliasRes = parseOptionalAlias(stmt, cursor, endLimit);

  return {
    binding: {
      schemaName,
      tableName,
      rawName,
      from,
      to,
      schemaToken,
      tableToken,
      alias: aliasRes.alias,
      aliasToken: aliasRes.aliasToken,
      resolved,
      isCte,
      isDerived: false,
      isSystem,
    },
    nextIdx: aliasRes.nextIdx,
  };
}

/**
 * Build nested query scopes for a statement: root scope + one child scope per parenthesized
 * subquery (`(SELECT ...)` or `(WITH ...)`).
 */
function buildQueryScopes(
  stmt: SqlToken[],
  schemaIndex: SchemaIndex,
  cteNames: Set<string>,
): { scopes: QueryScope[]; tokenScopeId: number[] } {
  const scopes: QueryScope[] = [];
  const tokenScopeId = new Array<number>(stmt.length).fill(0);

  const firstWord = stmt.find((t) => t.kind === "word")?.upper ?? "";

  function createScope(
    parentId: number | null,
    startTokenIdx: number,
    endTokenIdx: number,
    statementKind: string,
  ): QueryScope {
    const scope: QueryScope = {
      id: scopes.length,
      parentId,
      startTokenIdx,
      endTokenIdx,
      statementKind,
      bindings: [],
      byAliasOrName: new Map(),
      selectAliases: new Set(),
    };
    scopes.push(scope);
    return scope;
  }

  // First pass: discover parenthesized SELECT/WITH subqueries and assign each token its innermost scope
  const rootScope = createScope(null, 0, stmt.length - 1, firstWord);

  function discoverSubScopes(parentScope: QueryScope, fromIdx: number, toIdx: number): void {
    let i = fromIdx;
    while (i <= toIdx) {
      const tok = stmt[i];
      if (!tok) {
        i += 1;
        continue;
      }
      tokenScopeId[i] = parentScope.id;
      if (tok.kind === "symbol" && tok.text === "(") {
        const closeIdx = Math.min(toIdx, findMatchingCloseParen(stmt, i));
        const innerFirst = stmt[i + 1];
        if (
          innerFirst &&
          innerFirst.kind === "word" &&
          (innerFirst.upper === "SELECT" || innerFirst.upper === "WITH")
        ) {
          const child = createScope(parentScope.id, i + 1, closeIdx - 1, innerFirst.upper);
          discoverSubScopes(child, i + 1, closeIdx - 1);
          tokenScopeId[closeIdx] = parentScope.id;
          i = closeIdx + 1;
          continue;
        }
      }
      i += 1;
    }
  }

  discoverSubScopes(rootScope, 0, stmt.length - 1);

  // Second pass: populate bindings and SELECT aliases for each scope using only tokens owned by that scope
  for (const scope of scopes) {
    populateScopeBindings(stmt, scope, tokenScopeId, schemaIndex, cteNames);
    populateSelectAliases(stmt, scope, tokenScopeId);
  }

  return { scopes, tokenScopeId };
}

function registerBinding(scope: QueryScope, binding: TableBinding): void {
  scope.bindings.push(binding);
  if (binding.alias) {
    scope.byAliasOrName.set(binding.alias.toLowerCase(), binding);
  } else {
    scope.byAliasOrName.set(binding.tableName.toLowerCase(), binding);
    if (binding.schemaName) {
      scope.byAliasOrName.set(`${binding.schemaName.toLowerCase()}.${binding.tableName.toLowerCase()}`, binding);
    }
  }
  // Also allow referencing by full schema.table or tableName if not shadowed by an alias
  if (binding.alias) {
    const tLow = binding.tableName.toLowerCase();
    if (!scope.byAliasOrName.has(tLow)) {
      scope.byAliasOrName.set(tLow, binding);
    }
  }
}

function populateScopeBindings(
  stmt: SqlToken[],
  scope: QueryScope,
  tokenScopeId: number[],
  schemaIndex: SchemaIndex,
  cteNames: Set<string>,
): void {
  // Determine where the main query body starts if this scope begins with `WITH ...`
  let i = scope.startTokenIdx;
  if (stmt[i]?.kind === "word" && stmt[i]?.upper === "WITH") {
    i += 1;
    if (stmt[i]?.kind === "word" && stmt[i]?.upper === "RECURSIVE") i += 1;
    while (i <= scope.endTokenIdx) {
      if (!isIdentLike(stmt[i])) break;
      i += 1;
      if (stmt[i]?.kind === "symbol" && stmt[i]?.text === "(") {
        i = findMatchingCloseParen(stmt, i) + 1;
      }
      if (stmt[i]?.kind !== "word" || stmt[i]?.upper !== "AS") break;
      i += 1;
      if (stmt[i]?.kind === "word" && stmt[i]?.upper === "NOT") i += 1;
      if (stmt[i]?.kind === "word" && stmt[i]?.upper === "MATERIALIZED") i += 1;
      if (stmt[i]?.kind === "symbol" && stmt[i]?.text === "(") {
        i = findMatchingCloseParen(stmt, i) + 1;
      }
      if (stmt[i]?.kind === "symbol" && stmt[i]?.text === ",") {
        i += 1;
        continue;
      }
      break;
    }
  }

  let parenDepth = 0;
  let inFromClause = false;

  while (i <= scope.endTokenIdx) {
    if (tokenScopeId[i] !== scope.id) {
      i += 1;
      continue;
    }
    const tok = stmt[i];
    if (!tok) {
      i += 1;
      continue;
    }

    if (tok.kind === "symbol" && tok.text === "(") {
      parenDepth += 1;
      i += 1;
      continue;
    }
    if (tok.kind === "symbol" && tok.text === ")") {
      parenDepth = Math.max(0, parenDepth - 1);
      i += 1;
      continue;
    }

    if (parenDepth === 0 && tok.kind === "word") {
      if (tok.upper === "FROM" && !isInsideFromFunctionCall(stmt, i)) {
        inFromClause = true;
        const parsed = parseSingleTableSource(stmt, i + 1, scope.endTokenIdx, schemaIndex, cteNames);
        if (parsed.binding) registerBinding(scope, parsed.binding);
        i = parsed.nextIdx;
        continue;
      }

      if (tok.upper === "JOIN") {
        inFromClause = true;
        const parsed = parseSingleTableSource(stmt, i + 1, scope.endTokenIdx, schemaIndex, cteNames);
        if (parsed.binding) registerBinding(scope, parsed.binding);
        i = parsed.nextIdx;
        continue;
      }

      if (tok.upper === "UPDATE") {
        const parsed = parseSingleTableSource(stmt, i + 1, scope.endTokenIdx, schemaIndex, cteNames);
        if (parsed.binding) registerBinding(scope, parsed.binding);
        i = parsed.nextIdx;
        continue;
      }

      if (tok.upper === "INTO" && stmt[i - 1]?.kind === "word" && stmt[i - 1]?.upper === "INSERT") {
        const parsed = parseSingleTableSource(stmt, i + 1, scope.endTokenIdx, schemaIndex, cteNames);
        if (parsed.binding) registerBinding(scope, parsed.binding);
        i = parsed.nextIdx;
        continue;
      }

      if (inFromClause && FROM_TERMINATORS.has(tok.upper)) {
        inFromClause = false;
      }
    }

    // Comma-separated FROM tables: `FROM users u, orders o WHERE ...`
    if (parenDepth === 0 && inFromClause && tok.kind === "symbol" && tok.text === ",") {
      const parsed = parseSingleTableSource(stmt, i + 1, scope.endTokenIdx, schemaIndex, cteNames);
      if (parsed.binding) registerBinding(scope, parsed.binding);
      i = parsed.nextIdx;
      continue;
    }

    i += 1;
  }
}

function populateSelectAliases(
  stmt: SqlToken[],
  scope: QueryScope,
  tokenScopeId: number[],
): void {
  let inSelectList = false;
  let depth = 0;

  for (let i = scope.startTokenIdx; i <= scope.endTokenIdx; i += 1) {
    if (tokenScopeId[i] !== scope.id) continue;
    const tok = stmt[i];
    if (!tok) continue;
    if (tok.kind === "symbol" && tok.text === "(") {
      depth += 1;
      continue;
    }
    if (tok.kind === "symbol" && tok.text === ")") {
      depth = Math.max(0, depth - 1);
      continue;
    }
    if (depth !== 0) continue;

    if (tok.kind === "word" && tok.upper === "SELECT") {
      inSelectList = true;
      continue;
    }
    if (inSelectList && tok.kind === "word" && (tok.upper === "FROM" || FROM_TERMINATORS.has(tok.upper))) {
      inSelectList = false;
      continue;
    }
    if (!inSelectList) continue;

    // `expr AS alias`
    if (tok.kind === "word" && tok.upper === "AS") {
      const next = stmt[i + 1];
      if (next && i + 1 <= scope.endTokenIdx && tokenScopeId[i + 1] === scope.id && isIdentLike(next)) {
        scope.selectAliases.add(next.text.toLowerCase());
      }
      continue;
    }

    // Implicit alias: `expr alias,` or `expr alias FROM`
    if (isIdentLike(tok) && (tok.kind === "ident" || !SQL_NON_COLUMN_WORDS.has(tok.upper))) {
      const prev = stmt[i - 1];
      const next = stmt[i + 1];
      const prevEndsExpr =
        prev &&
        tokenScopeId[i - 1] === scope.id &&
        ((prev.kind === "symbol" && prev.text === ")") ||
          prev.kind === "string" ||
          prev.kind === "number" ||
          (isIdentLike(prev) && (prev.kind === "ident" || !SQL_NON_COLUMN_WORDS.has(prev.upper))));
      const nextEndsItem =
        !next ||
        tokenScopeId[i + 1] !== scope.id ||
        (next.kind === "symbol" && next.text === ",") ||
        (next.kind === "word" && (next.upper === "FROM" || FROM_TERMINATORS.has(next.upper)));

      if (prevEndsExpr && nextEndsItem) {
        scope.selectAliases.add(tok.text.toLowerCase());
      }
    }
  }
}

function resolveBindingInScopeChain(
  scopes: QueryScope[],
  scopeId: number,
  qualifierLower: string,
): TableBinding | null {
  let cur: QueryScope | undefined = scopes[scopeId];
  while (cur) {
    const found = cur.byAliasOrName.get(qualifierLower);
    if (found) return found;
    cur = cur.parentId !== null ? scopes[cur.parentId] : undefined;
  }
  return null;
}

function isTokenPartOfTableDeclaration(scope: QueryScope, tok: SqlToken): boolean {
  for (const b of scope.bindings) {
    if (tok.from >= b.from && tok.to <= b.to) return true;
    if (b.aliasToken && b.aliasToken.from === tok.from && b.aliasToken.to === tok.to) return true;
  }
  return false;
}

function isInsideUsingParen(stmt: SqlToken[], idx: number): boolean {
  let depth = 0;
  for (let back = idx - 1; back >= 0; back -= 1) {
    const bt = stmt[back];
    if (!bt) continue;
    if (bt.kind === "symbol" && bt.text === ")") {
      depth += 1;
    } else if (bt.kind === "symbol" && bt.text === "(") {
      if (depth === 0) {
        const kw = stmt[back - 1];
        return Boolean(kw && kw.kind === "word" && kw.upper === "USING");
      }
      depth -= 1;
    }
  }
  return false;
}

function isSelectAliasToken(stmt: SqlToken[], idx: number, scope: QueryScope, tokenScopeId: number[]): boolean {
  const prev = stmt[idx - 1];
  if (prev && tokenScopeId[idx - 1] === scope.id && prev.kind === "word" && prev.upper === "AS") {
    return true;
  }
  // Check if token is in SELECT list and immediately preceded by an expression token & followed by `,` or `FROM`
  const tok = stmt[idx];
  if (!tok || !scope.selectAliases.has(tok.text.toLowerCase())) return false;

  const next = stmt[idx + 1];
  const prevEndsExpr =
    prev &&
    tokenScopeId[idx - 1] === scope.id &&
    ((prev.kind === "symbol" && prev.text === ")") ||
      prev.kind === "string" ||
      prev.kind === "number" ||
      (isIdentLike(prev) && (prev.kind === "ident" || !SQL_NON_COLUMN_WORDS.has(prev.upper))));
  const nextEndsItem =
    !next ||
    tokenScopeId[idx + 1] !== scope.id ||
    (next.kind === "symbol" && next.text === ",") ||
    (next.kind === "word" && (next.upper === "FROM" || FROM_TERMINATORS.has(next.upper)));

  return Boolean(prevEndsExpr && nextEndsItem);
}

function isTypeAfterCastOrColon(stmt: SqlToken[], idx: number): boolean {
  const prev = stmt[idx - 1];
  if (!prev) return false;
  if (prev.kind === "operator" && prev.text === "::") return true;
  if (prev.kind === "word" && prev.upper === "AS") {
    // Check if inside CAST(... AS type)
    let depth = 0;
    for (let back = idx - 2; back >= 0; back -= 1) {
      const bt = stmt[back];
      if (!bt) continue;
      if (bt.kind === "symbol" && bt.text === ")") depth += 1;
      else if (bt.kind === "symbol" && bt.text === "(") {
        if (depth === 0) {
          const fn = stmt[back - 1];
          return Boolean(
            fn &&
              fn.kind === "word" &&
              (fn.upper === "CAST" || fn.upper === "TRY_CAST" || fn.upper === "SAFE_CAST"),
          );
        }
        depth -= 1;
      }
    }
  }
  return false;
}

function isCteDeclarationToken(stmt: SqlToken[], idx: number, cteNames: Set<string>): boolean {
  const tok = stmt[idx];
  if (!tok || !cteNames.has(tok.text.toLowerCase())) return false;
  const next = stmt[idx + 1];
  if (next && ((next.kind === "word" && next.upper === "AS") || (next.kind === "symbol" && next.text === "("))) {
    const prev = stmt[idx - 1];
    if (
      prev &&
      ((prev.kind === "word" && (prev.upper === "WITH" || prev.upper === "RECURSIVE")) ||
        (prev.kind === "symbol" && prev.text === ","))
    ) {
      return true;
    }
  }
  return false;
}

function formatExpandedColumns(
  tables: Array<{ prefix?: string | undefined; resolved: IndexedSchemaTable }>,
  dialect?: string,
): string {
  const cols: string[] = [];
  for (const item of tables) {
    for (const colName of item.resolved.columnNames) {
      const formattedCol = formatSqlIdentifier(colName, dialect);
      cols.push(item.prefix ? `${item.prefix}.${formattedCol}` : formattedCol);
    }
  }
  return cols.join(", ");
}

/**
 * Analyze SQL against the loaded schema snapshot and produce typed diagnostics
 * (`expand_star`, `unknown_table`, `unknown_column`, `ambiguous_column`) with 1-click Quick-Fixes.
 */
export function analyzeSqlAgainstSchema(
  sql: string,
  schema: SchemaSnapshot | null,
  dialect?: string,
): SqlDiagnostic[] {
  if (!sql.trim() || sql.length > MAX_ANALYSIS_BYTES || !schema) {
    return [];
  }

  const schemaIndex = buildSchemaIndex(schema);
  if (schemaIndex.allTables.length === 0) {
    return [];
  }

  const allTableDisplayNames = Array.from(new Set(schemaIndex.allTables.map((t) => t.table.name)));
  const tokens = tokenizeSql(sql, dialect);
  const statements = splitStatements(tokens);
  const diagnostics: SqlDiagnostic[] = [];

  for (const stmt of statements) {
    const firstWord = stmt.find((t) => t.kind === "word")?.upper ?? "";
    // Skip DDL statements where new table/column identifiers are being defined
    if (
      firstWord === "CREATE" ||
      firstWord === "ALTER" ||
      firstWord === "DROP" ||
      firstWord === "TRUNCATE" ||
      firstWord === "GRANT" ||
      firstWord === "REVOKE" ||
      firstWord === "PRAGMA" ||
      firstWord === "SET" ||
      firstWord === "SHOW" ||
      firstWord === "USE"
    ) {
      continue;
    }

    const cteNames = extractCteNames(stmt);
    const { scopes, tokenScopeId } = buildQueryScopes(stmt, schemaIndex, cteNames);

    // 1. Check unknown_table on each scope's table bindings
    for (const scope of scopes) {
      for (const binding of scope.bindings) {
        if (binding.isDerived || binding.isCte || binding.isSystem || binding.resolved) {
          continue;
        }
        const suggestion = findClosestMatch(binding.tableName, allTableDisplayNames, 2);
        const replacement = suggestion
          ? binding.schemaName
            ? `${formatSqlIdentifier(binding.schemaName, dialect)}.${formatSqlIdentifier(suggestion, dialect)}`
            : formatSqlIdentifier(suggestion, dialect)
          : null;

        diagnostics.push({
          severity: "warning",
          from: binding.from,
          to: binding.to,
          code: "unknown_table",
          message: suggestion
            ? `Unknown table "${binding.rawName}". Did you mean "${suggestion}"?`
            : `Unknown table "${binding.rawName}".`,
          ...(suggestion && replacement
            ? {
                quickFix: {
                  label: `Replace with "${suggestion}"`,
                  from: binding.from,
                  to: binding.to,
                  replacement,
                },
              }
            : {}),
        });
      }
    }

    // 2. Check expand_star in each scope's SELECT projection list
    for (const scope of scopes) {
      let inSelectList = false;
      let depth = 0;

      for (let i = scope.startTokenIdx; i <= scope.endTokenIdx; i += 1) {
        if (tokenScopeId[i] !== scope.id) continue;
        const tok = stmt[i];
        if (!tok) continue;

        if (tok.kind === "symbol" && tok.text === "(") {
          depth += 1;
          continue;
        }
        if (tok.kind === "symbol" && tok.text === ")") {
          depth = Math.max(0, depth - 1);
          continue;
        }
        if (depth !== 0) continue;

        if (tok.kind === "word" && tok.upper === "SELECT") {
          inSelectList = true;
          continue;
        }
        if (inSelectList && tok.kind === "word" && (tok.upper === "FROM" || FROM_TERMINATORS.has(tok.upper))) {
          inSelectList = false;
          continue;
        }
        if (!inSelectList) continue;

        if (tok.kind === "symbol" && tok.text === "*") {
          const prev = stmt[i - 1];
          const prevPrev = stmt[i - 2];

          // Qualified `u.*`
          if (
            prev &&
            prev.kind === "symbol" &&
            prev.text === "." &&
            prevPrev &&
            tokenScopeId[i - 2] === scope.id &&
            isIdentLike(prevPrev)
          ) {
            const binding = resolveBindingInScopeChain(scopes, scope.id, prevPrev.text.toLowerCase());
            if (binding?.resolved && binding.resolved.columnNames.length > 0) {
              const prefix = prevPrev.raw;
              const replacement = formatExpandedColumns(
                [{ prefix, resolved: binding.resolved }],
                dialect,
              );
              diagnostics.push({
                severity: "info",
                from: prevPrev.from,
                to: tok.to,
                code: "expand_star",
                message: `Expand "${prevPrev.text}.*" to ${binding.resolved.columnNames.length} explicit columns.`,
                quickFix: {
                  label: `Expand ${prevPrev.text}.*`,
                  from: prevPrev.from,
                  to: tok.to,
                  replacement,
                },
              });
            }
            continue;
          }

          // Bare `SELECT *` (make sure it's not multiplication like `a * b`)
          const prevIsSelectStartOrComma =
            !prev ||
            (prev.kind === "word" &&
              (prev.upper === "SELECT" || prev.upper === "DISTINCT" || prev.upper === "ALL")) ||
            (prev.kind === "symbol" && prev.text === ",") ||
            (prev.kind === "number" && stmt[i - 2]?.kind === "word" && stmt[i - 2]?.upper === "TOP");

          if (!prevIsSelectStartOrComma) continue;

          const resolvedBindings = scope.bindings.filter(
            (b): b is TableBinding & { resolved: IndexedSchemaTable } =>
              b.resolved !== null && b.resolved.columnNames.length > 0,
          );
          if (resolvedBindings.length > 0 && resolvedBindings.length === scope.bindings.length) {
            const usePrefix =
              resolvedBindings.length > 1 || Boolean(resolvedBindings[0]?.alias);
            const items = resolvedBindings.map((b) => ({
              prefix: usePrefix
                ? b.aliasToken?.raw ?? formatSqlIdentifier(b.tableName, dialect)
                : undefined,
              resolved: b.resolved,
            }));
            const totalCols = resolvedBindings.reduce(
              (acc, b) => acc + b.resolved.columnNames.length,
              0,
            );
            const replacement = formatExpandedColumns(items, dialect);
            diagnostics.push({
              severity: "info",
              from: tok.from,
              to: tok.to,
              code: "expand_star",
              message: `Expand "*" to ${totalCols} explicit columns.`,
              quickFix: {
                label: "Expand *",
                from: tok.from,
                to: tok.to,
                replacement,
              },
            });
          }
        }
      }
    }

    // 3. Check unknown_column (qualified & single-table unqualified) and ambiguous_column
    for (let i = 0; i < stmt.length; i += 1) {
      const tok = stmt[i];
      if (!tok || !isIdentLike(tok)) continue;

      const scopeId = tokenScopeId[i] ?? 0;
      const scope = scopes[scopeId];
      if (!scope) continue;

      // Skip table names, schema names, and alias declarations in FROM / JOIN / UPDATE / INTO
      if (isTokenPartOfTableDeclaration(scope, tok)) continue;
      // Skip CTE name definitions
      if (isCteDeclarationToken(stmt, i, cteNames)) continue;
      // Skip function calls `fn(...)`
      if (stmt[i + 1]?.kind === "symbol" && stmt[i + 1]?.text === "(") continue;
      // Skip type names in CAST(... AS type) or `::type`
      if (isTypeAfterCastOrColon(stmt, i)) continue;
      // Skip SELECT output alias definitions (`expr AS alias`)
      if (isSelectAliasToken(stmt, i, scope, tokenScopeId)) continue;

      const prev = stmt[i - 1];
      const next = stmt[i + 1];

      // Qualified column reference: `qualifier.col`
      if (prev && prev.kind === "symbol" && prev.text === ".") {
        const qualTok = stmt[i - 2];
        if (!qualTok || !isIdentLike(qualTok)) continue;
        // Skip if followed by another `.` (e.g. `catalog.schema.table` middle segment)
        if (next && next.kind === "symbol" && next.text === ".") continue;

        const binding = resolveBindingInScopeChain(scopes, scopeId, qualTok.text.toLowerCase());
        if (!binding || !binding.resolved || binding.isCte || binding.isDerived) continue;

        const colLower = tok.text.toLowerCase();
        if (!binding.resolved.columnsByLower.has(colLower)) {
          const suggestion = findClosestMatch(tok.text, binding.resolved.columnNames, 2);
          diagnostics.push({
            severity: "warning",
            from: tok.from,
            to: tok.to,
            code: "unknown_column",
            message: suggestion
              ? `Unknown column "${tok.text}" on table "${binding.resolved.table.name}". Did you mean "${suggestion}"?`
              : `Unknown column "${tok.text}" on table "${binding.resolved.table.name}".`,
            ...(suggestion
              ? {
                  quickFix: {
                    label: `Replace with "${suggestion}"`,
                    from: tok.from,
                    to: tok.to,
                    replacement: formatSqlIdentifier(suggestion, dialect),
                  },
                }
              : {}),
          });
        }
        continue;
      }

      // Skip qualifier tokens before `.` (e.g. `u` in `u.email`)
      if (next && next.kind === "symbol" && next.text === ".") continue;

      // Skip SQL keywords/constants/types for bare words
      if (tok.kind === "word" && SQL_NON_COLUMN_WORDS.has(tok.upper)) continue;

      // Skip INSERT column list? No — checking INSERT INTO users (emial) is actually helpful,
      // but skip USING (col) for ambiguity since USING mandates unqualified names.
      const colLower = tok.text.toLowerCase();

      // Allow referencing declared SELECT aliases (e.g., in ORDER BY / GROUP BY / HAVING)
      if (scope.selectAliases.has(colLower)) continue;

      // Ambiguous column across >= 2 resolved tables in the current scope
      const resolvedTables = scope.bindings.filter(
        (b): b is TableBinding & { resolved: IndexedSchemaTable } => b.resolved !== null,
      );

      if (resolvedTables.length >= 2 && !isInsideUsingParen(stmt, i)) {
        const matchingBindings = resolvedTables.filter((b) =>
          b.resolved.columnsByLower.has(colLower),
        );
        if (matchingBindings.length >= 2) {
          const first = matchingBindings[0]!;
          const firstPrefix = first.aliasToken?.raw ?? formatSqlIdentifier(first.tableName, dialect);
          const tableLabels = matchingBindings.map((b) =>
            b.alias ? `${b.tableName} (${b.alias})` : b.tableName,
          );
          diagnostics.push({
            severity: "warning",
            from: tok.from,
            to: tok.to,
            code: "ambiguous_column",
            message: `Column "${tok.text}" is ambiguous across ${tableLabels.join(", ")}.`,
            quickFix: {
              label: `Qualify as ${firstPrefix}.${tok.text}`,
              from: tok.from,
              to: tok.to,
              replacement: `${firstPrefix}.${tok.raw}`,
            },
          });
          continue;
        }
      }

      // Unqualified unknown column in a single-table query (all bindings resolved, none CTE/derived)
      if (scope.bindings.length === 1 && resolvedTables.length === 1) {
        const only = resolvedTables[0]!;
        if (!only.resolved.columnsByLower.has(colLower)) {
          // Also check if it's a column from an outer correlated scope before flagging
          let existsInParent = false;
          let parentId = scope.parentId;
          while (parentId !== null) {
            const pScope = scopes[parentId];
            if (!pScope) break;
            if (
              pScope.bindings.some((b) => b.resolved?.columnsByLower.has(colLower)) ||
              pScope.selectAliases.has(colLower)
            ) {
              existsInParent = true;
              break;
            }
            parentId = pScope.parentId;
          }
          if (existsInParent) continue;

          const suggestion = findClosestMatch(tok.text, only.resolved.columnNames, 2);
          diagnostics.push({
            severity: "warning",
            from: tok.from,
            to: tok.to,
            code: "unknown_column",
            message: suggestion
              ? `Unknown column "${tok.text}" on table "${only.resolved.table.name}". Did you mean "${suggestion}"?`
              : `Unknown column "${tok.text}" on table "${only.resolved.table.name}".`,
            ...(suggestion
              ? {
                  quickFix: {
                    label: `Replace with "${suggestion}"`,
                    from: tok.from,
                    to: tok.to,
                    replacement: formatSqlIdentifier(suggestion, dialect),
                  },
                }
              : {}),
          });
        }
      }
    }
  }

  diagnostics.sort((a, b) => a.from - b.from || a.to - b.to);
  return diagnostics;
}

/**
 * Resolve table, alias, or column symbol under a character offset for Cmd/Ctrl+Click Go-to-Definition.
 */
export function resolveSymbolAtOffset(
  sql: string,
  offset: number,
  schema: SchemaSnapshot | null,
  dialect?: string,
): ResolvedSqlSymbol | null {
  if (!sql.trim() || offset < 0 || offset > sql.length) {
    return null;
  }

  const schemaIndex = buildSchemaIndex(schema);
  const tokens = tokenizeSql(sql, dialect);
  const statements = splitStatements(tokens);

  // Locate the statement and token containing `offset`
  let targetStmt: SqlToken[] | null = null;
  let targetIdx = -1;

  for (const stmt of statements) {
    for (let i = 0; i < stmt.length; i += 1) {
      const tok = stmt[i]!;
      if (offset >= tok.from && offset < tok.to) {
        targetStmt = stmt;
        targetIdx = i;
        break;
      }
    }
    if (targetStmt) break;
  }

  // Fallback: offset right at the end edge of a token (`offset === tok.to`)
  if (!targetStmt) {
    for (const stmt of statements) {
      for (let i = 0; i < stmt.length; i += 1) {
        const tok = stmt[i]!;
        if (offset >= tok.from && offset <= tok.to) {
          targetStmt = stmt;
          targetIdx = i;
          break;
        }
      }
      if (targetStmt) break;
    }
  }

  if (!targetStmt || targetIdx === -1) {
    return null;
  }

  const tok = targetStmt[targetIdx];
  if (!tok || !isIdentLike(tok)) {
    return null;
  }
  if (tok.kind === "word" && SQL_NON_COLUMN_WORDS.has(tok.upper)) {
    return null;
  }

  const cteNames = extractCteNames(targetStmt);
  const { scopes, tokenScopeId } = buildQueryScopes(targetStmt, schemaIndex, cteNames);
  const scopeId = tokenScopeId[targetIdx] ?? 0;
  const scope = scopes[scopeId];
  if (!scope) {
    return null;
  }

  const hasSchema = schemaIndex.allTables.length > 0;

  // 1. Direct table reference or table alias declaration in FROM/JOIN/UPDATE/INTO
  for (const b of scope.bindings) {
    if (b.isCte || b.isDerived) continue;
    const onTableSpan = tok.from >= b.from && tok.to <= b.to;
    const onAliasSpan =
      b.aliasToken !== undefined && tok.from === b.aliasToken.from && tok.to === b.aliasToken.to;

    if (onTableSpan || onAliasSpan) {
      if (hasSchema && !b.resolved) {
        return null;
      }
      const resolvedSchema = b.resolved?.schemaName ?? b.schemaName;
      const resolvedTable = b.resolved?.table.name ?? b.tableName;
      return {
        kind: "table",
        ...(resolvedSchema ? { schemaName: resolvedSchema } : {}),
        tableName: resolvedTable,
        ...(b.alias ? { aliasName: b.alias } : {}),
        from: onAliasSpan && b.aliasToken ? b.aliasToken.from : b.from,
        to: onAliasSpan && b.aliasToken ? b.aliasToken.to : b.to,
      };
    }
  }

  const prev = targetStmt[targetIdx - 1];
  const next = targetStmt[targetIdx + 1];

  // 2. Qualifier in `alias.col` or `table.col` (cursor on `alias`)
  if (next && next.kind === "symbol" && next.text === ".") {
    const binding = resolveBindingInScopeChain(scopes, scopeId, tok.text.toLowerCase());
    if (binding && !binding.isCte && !binding.isDerived) {
      if (hasSchema && !binding.resolved) return null;
      const resolvedSchema = binding.resolved?.schemaName ?? binding.schemaName;
      const resolvedTable = binding.resolved?.table.name ?? binding.tableName;
      return {
        kind: "table",
        ...(resolvedSchema ? { schemaName: resolvedSchema } : {}),
        tableName: resolvedTable,
        ...(binding.alias ? { aliasName: binding.alias } : {}),
        from: tok.from,
        to: tok.to,
      };
    }
  }

  // 3. Qualified column in `alias.col` or `table.col` (cursor on `col`)
  if (prev && prev.kind === "symbol" && prev.text === ".") {
    const qualTok = targetStmt[targetIdx - 2];
    if (qualTok && isIdentLike(qualTok)) {
      const binding = resolveBindingInScopeChain(scopes, scopeId, qualTok.text.toLowerCase());
      if (binding && !binding.isCte && !binding.isDerived) {
        if (hasSchema) {
          if (!binding.resolved) return null;
          const colMeta = binding.resolved.columnsByLower.get(tok.text.toLowerCase());
          if (!colMeta) return null;
          return {
            kind: "column",
            schemaName: binding.resolved.schemaName,
            tableName: binding.resolved.table.name,
            columnName: colMeta.name,
            ...(binding.alias ? { aliasName: binding.alias } : {}),
            from: tok.from,
            to: tok.to,
          };
        }
        return {
          kind: "column",
          ...(binding.schemaName ? { schemaName: binding.schemaName } : {}),
          tableName: binding.tableName,
          columnName: tok.text,
          ...(binding.alias ? { aliasName: binding.alias } : {}),
          from: tok.from,
          to: tok.to,
        };
      }
    }
  }

  // 4. Unqualified column reference (resolve against schema tables in current or enclosing scope)
  if (hasSchema && !(next && next.kind === "symbol" && next.text === "(")) {
    const colLower = tok.text.toLowerCase();
    let cur: QueryScope | undefined = scope;
    while (cur) {
      for (const b of cur.bindings) {
        const colMeta = b.resolved?.columnsByLower.get(colLower);
        if (b.resolved && colMeta) {
          return {
            kind: "column",
            schemaName: b.resolved.schemaName,
            tableName: b.resolved.table.name,
            columnName: colMeta.name,
            ...(b.alias ? { aliasName: b.alias } : {}),
            from: tok.from,
            to: tok.to,
          };
        }
      }
      cur = cur.parentId !== null ? scopes[cur.parentId] : undefined;
    }
  }

  return null;
}

/**
 * Safely rename a table alias and all its qualified references (`oldAlias.col`, `oldAlias.*`)
 * within the current SQL statement without touching string literals, comments, or dollar-quoted blocks.
 */
export function renameAliasInStatement(
  sql: string,
  cursorOffset: number,
  newAlias: string,
  dialect?: string,
): RenameAliasResult | null {
  const trimmedNew = newAlias.trim();
  if (!trimmedNew || !/^[A-Za-z_][A-Za-z0-9_]*$/.test(trimmedNew)) {
    return null;
  }
  if (NON_ALIAS_KEYWORDS.has(trimmedNew.toUpperCase())) {
    return null;
  }
  if (!sql.trim() || cursorOffset < 0 || cursorOffset > sql.length) {
    return null;
  }

  const tokens = tokenizeSql(sql, dialect);
  const statements = splitStatements(tokens);

  // Find the statement containing `cursorOffset`
  let targetStmt: SqlToken[] | null = null;
  let targetIdx = -1;

  for (const stmt of statements) {
    for (let i = 0; i < stmt.length; i += 1) {
      const tok = stmt[i]!;
      if (cursorOffset >= tok.from && cursorOffset < tok.to) {
        targetStmt = stmt;
        targetIdx = i;
        break;
      }
    }
    if (targetStmt) break;
  }

  if (!targetStmt) {
    for (const stmt of statements) {
      for (let i = 0; i < stmt.length; i += 1) {
        const tok = stmt[i]!;
        if (cursorOffset >= tok.from && cursorOffset <= tok.to) {
          targetStmt = stmt;
          targetIdx = i;
          break;
        }
      }
      if (targetStmt) break;
    }
  }

  if (!targetStmt || targetIdx === -1) {
    return null;
  }

  const cursorTok = targetStmt[targetIdx];
  if (!cursorTok || !isIdentLike(cursorTok)) {
    return null;
  }

  const emptyIndex = buildSchemaIndex(null);
  const cteNames = extractCteNames(targetStmt);
  const { scopes } = buildQueryScopes(targetStmt, emptyIndex, cteNames);

  // Collect all explicit aliases declared in this statement
  const declaredAliasBindings: TableBinding[] = [];
  for (const scope of scopes) {
    for (const b of scope.bindings) {
      if (b.alias && b.aliasToken) {
        declaredAliasBindings.push(b);
      }
    }
  }

  if (declaredAliasBindings.length === 0) {
    return null;
  }

  // Determine which alias the cursor is targeting:
  // Either directly on an alias declaration token OR on a qualifier `alias.col` / `alias.*`
  let oldAlias: string | null = null;
  const cursorLower = cursorTok.text.toLowerCase();

  const onDeclaredAlias = declaredAliasBindings.find(
    (b) => b.aliasToken && b.aliasToken.from === cursorTok.from && b.aliasToken.to === cursorTok.to,
  );
  if (onDeclaredAlias?.alias) {
    oldAlias = onDeclaredAlias.alias;
  } else {
    const prev = targetStmt[targetIdx - 1];
    const next = targetStmt[targetIdx + 1];
    const isQualifier =
      next?.kind === "symbol" &&
      next.text === "." &&
      !(prev?.kind === "symbol" && prev.text === ".");
    if (isQualifier) {
      const matchingDecl = declaredAliasBindings.find(
        (b) => b.alias?.toLowerCase() === cursorLower,
      );
      if (matchingDecl?.alias) {
        oldAlias = matchingDecl.alias;
      }
    }
  }

  if (!oldAlias) {
    return null;
  }
  if (oldAlias === trimmedNew) {
    return {
      sql,
      oldAlias,
      newAlias: trimmedNew,
      editCount: 0,
      edits: [],
    };
  }

  const oldLower = oldAlias.toLowerCase();
  const editPositions = new Map<number, RenameAliasEdit>();

  // 1. Rename the alias declaration token(s) matching `oldAlias` in this statement
  for (const b of declaredAliasBindings) {
    if (b.aliasToken && b.alias?.toLowerCase() === oldLower) {
      const replacement = b.aliasToken.quoteChar
        ? formatSqlIdentifier(trimmedNew, dialect)
        : trimmedNew;
      editPositions.set(b.aliasToken.from, {
        from: b.aliasToken.from,
        to: b.aliasToken.to,
        replacement,
      });
    }
  }

  // 2. Rename all qualified references `oldAlias.col` and `oldAlias.*` in this statement
  for (let i = 0; i < targetStmt.length - 1; i += 1) {
    const tok = targetStmt[i]!;
    const next = targetStmt[i + 1];
    const prev = targetStmt[i - 1];
    if (!isIdentLike(tok)) continue;
    if (tok.text.toLowerCase() !== oldLower) continue;
    if (!next || next.kind !== "symbol" || next.text !== ".") continue;
    // Skip if preceded by `.` (that would be `schema.table.col` or `other.oldAlias.x`)
    if (prev && prev.kind === "symbol" && prev.text === ".") continue;
    // Skip if this token is actually a schema prefix in a FROM/JOIN table declaration
    const isSchemaPrefixInDecl = scopes.some((s) =>
      s.bindings.some((b) => b.schemaToken?.from === tok.from && b.schemaToken?.to === tok.to),
    );
    if (isSchemaPrefixInDecl) continue;

    const replacement = tok.quoteChar
      ? formatSqlIdentifier(trimmedNew, dialect)
      : trimmedNew;
    editPositions.set(tok.from, {
      from: tok.from,
      to: tok.to,
      replacement,
    });
  }

  const edits = Array.from(editPositions.values()).sort((a, b) => a.from - b.from);
  if (edits.length === 0) {
    return null;
  }

  // Apply right-to-left so offsets never shift
  let nextSql = sql;
  for (let i = edits.length - 1; i >= 0; i -= 1) {
    const edit = edits[i]!;
    nextSql = nextSql.slice(0, edit.from) + edit.replacement + nextSql.slice(edit.to);
  }

  return {
    sql: nextSql,
    oldAlias,
    newAlias: trimmedNew,
    editCount: edits.length,
    edits,
  };
}
