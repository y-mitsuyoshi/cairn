import type { ColumnMeta, RelationalSchema, TableMeta } from "../ipc/tauriClient";

export type JoinType = "INNER" | "LEFT" | "RIGHT" | "FULL";
export type AggregateFn = "" | "COUNT" | "SUM" | "AVG" | "MIN" | "MAX";
export type FilterOperator =
  | "="
  | "!="
  | ">"
  | ">="
  | "<"
  | "<="
  | "LIKE"
  | "IN"
  | "IS NULL"
  | "IS NOT NULL";
export type FilterCombinator = "AND" | "OR";

export interface VisualQueryJoin {
  id: string;
  joinType: JoinType;
  table: string;
  schema?: string | undefined;
  alias?: string | undefined;
  leftTable: string;
  leftColumn: string;
  rightColumn: string;
}

export interface VisualQueryColumn {
  id: string;
  table: string;
  column: string;
  aggregate?: AggregateFn | undefined;
  alias?: string | undefined;
  selected?: boolean | undefined;
}

export interface VisualQueryFilter {
  id: string;
  table?: string | undefined;
  column: string;
  operator: FilterOperator;
  value: string;
  dataType?: string | undefined;
}

export interface VisualQueryOrder {
  id: string;
  table?: string | undefined;
  column: string;
  direction: "ASC" | "DESC";
}

export interface VisualQueryGroup {
  table?: string | undefined;
  column: string;
}

export interface VisualQuerySpec {
  baseSchema?: string | undefined;
  baseTable: string;
  baseAlias?: string | undefined;
  distinct?: boolean | undefined;
  joins?: VisualQueryJoin[] | undefined;
  columns?: VisualQueryColumn[] | undefined;
  filters?: VisualQueryFilter[] | undefined;
  filterCombinator?: FilterCombinator | undefined;
  groupBy?: VisualQueryGroup[] | undefined;
  orderBy?: VisualQueryOrder[] | undefined;
  limit?: number | null | undefined;
}

export interface SuggestedFkJoin {
  id: string;
  direction: "outgoing" | "incoming";
  constraintName: string;
  joinType: JoinType;
  targetSchema?: string | undefined;
  targetTable: string;
  leftTable: string;
  leftColumn: string;
  rightColumn: string;
  label: string;
}

const STRICT_NUMERIC_RE = /^-?(?:0|[1-9]\d*)(?:\.\d+)?$/;
const ALLOWED_AGGREGATES = new Set<AggregateFn>(["COUNT", "SUM", "AVG", "MIN", "MAX"]);
const ALLOWED_JOIN_TYPES = new Set<JoinType>(["INNER", "LEFT", "RIGHT", "FULL"]);
const ALLOWED_OPERATORS = new Set<FilterOperator>([
  "=",
  "!=",
  ">",
  ">=",
  "<",
  "<=",
  "LIKE",
  "IN",
  "IS NULL",
  "IS NOT NULL",
]);

function normalizeDialect(dialect?: string): string {
  return (dialect ?? "postgres").trim().toLowerCase();
}

export function isBacktickDialect(dialect?: string): boolean {
  const d = normalizeDialect(dialect);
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
    d === "google_sql" ||
    d === "spanner_google_sql"
  );
}

export function isBracketDialect(dialect?: string): boolean {
  const d = normalizeDialect(dialect);
  return d === "t_sql" || d === "tsql" || d === "sql_server" || d === "mssql";
}

export function isOracleDialect(dialect?: string): boolean {
  const d = normalizeDialect(dialect);
  return d === "oracle" || d === "plsql";
}

/** Quote a single identifier safely according to SQL dialect, stripping NUL bytes. */
export function quoteDialectIdentifier(ident: string, dialect?: string): string {
  const clean = ident.replace(/\0/g, "").trim();
  if (isBracketDialect(dialect)) {
    return `[${clean.replace(/]/g, "]]")}]`;
  }
  if (isBacktickDialect(dialect)) {
    return `\`${clean.replace(/`/g, "``")}\``;
  }
  return `"${clean.replace(/"/g, '""')}"`;
}

/** Quote a table name with optional schema namespace (omitting default `main`/`public` only when empty). */
export function quoteDialectTable(
  table: string,
  schema?: string,
  dialect?: string,
): string {
  const cleanTable = table.trim();
  const cleanSchema = schema?.trim();
  if (cleanSchema) {
    return `${quoteDialectIdentifier(cleanSchema, dialect)}.${quoteDialectIdentifier(cleanTable, dialect)}`;
  }
  const parts = cleanTable
    .split(".")
    .map((p) => p.replace(/^["`[]|["`\]]$/g, "").trim())
    .filter((p) => p.length > 0);
  if (parts.length >= 2) {
    return parts.map((p) => quoteDialectIdentifier(p, dialect)).join(".");
  }
  return quoteDialectIdentifier(parts[0] ?? cleanTable, dialect);
}

function isNumericType(dataType?: string): boolean {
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

function isBooleanType(dataType?: string): boolean {
  if (!dataType) return false;
  const low = dataType.toLowerCase();
  return low === "bool" || low === "boolean" || low === "bit";
}

/** Format a safe SQL string literal (escaping quotes, stripping NULs, escaping backslashes for MySQL-family). */
export function escapeSqlStringLiteral(value: string, dialect?: string): string {
  let safe = value.replace(/\0/g, "");
  if (isBacktickDialect(dialect)) {
    safe = safe.replace(/\\/g, "\\\\");
  }
  safe = safe.replace(/'/g, "''");
  return `'${safe}'`;
}

/** Format a filter value safely with zero SQL injection risk. */
export function formatSafeFilterLiteral(
  rawValue: string,
  dataType: string | undefined,
  dialect?: string,
): string {
  const trimmed = rawValue.trim();
  if (isNumericType(dataType) && STRICT_NUMERIC_RE.test(trimmed)) {
    return trimmed;
  }
  if (isBooleanType(dataType) && /^(true|false)$/i.test(trimmed)) {
    const isTrue = trimmed.toLowerCase() === "true";
    if (isBracketDialect(dialect) || isOracleDialect(dialect)) {
      return isTrue ? "1" : "0";
    }
    return isTrue ? "TRUE" : "FALSE";
  }
  return escapeSqlStringLiteral(rawValue, dialect);
}

function stripIdentQuotes(raw: string): string {
  return raw.replace(/^["`[]|["`\]]$/g, "").trim();
}

function splitQualifiedName(raw: string): { schema?: string; table: string } {
  const parts = raw
    .split(".")
    .map(stripIdentQuotes)
    .filter((p) => p.length > 0);
  if (parts.length >= 2) {
    return {
      schema: parts[parts.length - 2]!,
      table: parts[parts.length - 1]!,
    };
  }
  return { table: parts[0] ?? raw.trim() };
}

function findTableEntry(
  schema: RelationalSchema | null | undefined,
  tableName: string,
  schemaName?: string,
): { namespace: string; table: TableMeta } | null {
  if (!schema || !tableName.trim()) return null;
  const parsed = splitQualifiedName(tableName);
  const targetSchema = (schemaName?.trim() || parsed.schema || "").toLowerCase();
  const targetTable = parsed.table.toLowerCase();

  if (targetSchema) {
    for (const ns of schema.namespaces) {
      if (ns.name.toLowerCase() === targetSchema) {
        const hit = ns.tables.find((t) => t.name.toLowerCase() === targetTable);
        if (hit) return { namespace: ns.name, table: hit };
      }
    }
  }
  for (const ns of schema.namespaces) {
    const hit = ns.tables.find((t) => t.name.toLowerCase() === targetTable);
    if (hit) return { namespace: ns.name, table: hit };
  }
  return null;
}

/**
 * Inspect foreign keys in the schema and auto-suggest exact JOIN clauses
 * (both outgoing FKs from `baseTable` and incoming FKs pointing to `baseTable`).
 */
export function inferForeignKeyJoins(
  schema: RelationalSchema | null | undefined,
  baseTable: string,
  baseSchema?: string,
): SuggestedFkJoin[] {
  const baseEntry = findTableEntry(schema, baseTable, baseSchema);
  if (!schema || !baseEntry) return [];

  const suggestions: SuggestedFkJoin[] = [];
  const seen = new Set<string>();
  const baseLower = baseEntry.table.name.toLowerCase();

  // 1. Outgoing FKs on baseTable
  for (const fk of baseEntry.table.foreign_keys ?? []) {
    const leftCol = fk.columns[0];
    const rightCol = fk.referenced_columns[0];
    if (!leftCol || !rightCol || !fk.referenced_table) continue;
    const refParsed = splitQualifiedName(fk.referenced_table);
    const refEntry = findTableEntry(schema, refParsed.table, refParsed.schema ?? baseEntry.namespace);
    const targetTable = refEntry?.table.name ?? refParsed.table;
    const targetSchema = refEntry?.namespace ?? refParsed.schema;
    const dedupeKey = `out:${baseLower}.${leftCol.toLowerCase()}->${targetTable.toLowerCase()}.${rightCol.toLowerCase()}`;
    if (seen.has(dedupeKey)) continue;
    seen.add(dedupeKey);

    suggestions.push({
      id: `fk-out-${fk.name || targetTable}-${leftCol}`,
      direction: "outgoing",
      constraintName: fk.name,
      joinType: "INNER",
      ...(targetSchema ? { targetSchema } : {}),
      targetTable,
      leftTable: baseEntry.table.name,
      leftColumn: leftCol,
      rightColumn: rightCol,
      label: `${targetTable} (${baseEntry.table.name}.${leftCol} = ${targetTable}.${rightCol})`,
    });
  }

  // 2. Incoming FKs from other tables referencing baseTable
  for (const ns of schema.namespaces) {
    for (const tbl of ns.tables) {
      if (tbl.name.toLowerCase() === baseLower && ns.name === baseEntry.namespace) {
        continue;
      }
      for (const fk of tbl.foreign_keys ?? []) {
        const refParsed = splitQualifiedName(fk.referenced_table);
        if (refParsed.table.toLowerCase() !== baseLower) continue;
        if (refParsed.schema && refParsed.schema.toLowerCase() !== baseEntry.namespace.toLowerCase()) {
          continue;
        }
        const otherCol = fk.columns[0];
        const baseCol = fk.referenced_columns[0];
        if (!otherCol || !baseCol) continue;

        const dedupeKey = `in:${baseLower}.${baseCol.toLowerCase()}->${tbl.name.toLowerCase()}.${otherCol.toLowerCase()}`;
        if (seen.has(dedupeKey)) continue;
        seen.add(dedupeKey);

        suggestions.push({
          id: `fk-in-${fk.name || tbl.name}-${otherCol}`,
          direction: "incoming",
          constraintName: fk.name,
          joinType: "LEFT",
          targetSchema: ns.name,
          targetTable: tbl.name,
          leftTable: baseEntry.table.name,
          leftColumn: baseCol,
          rightColumn: otherCol,
          label: `${tbl.name} (${baseEntry.table.name}.${baseCol} = ${tbl.name}.${otherCol})`,
        });
      }
    }
  }

  return suggestions;
}

/** Return flat list of tables from a RelationalSchema for UI pickers. */
export function listSchemaTables(
  schema: RelationalSchema | null | undefined,
): Array<{ schema: string; table: TableMeta; qualifiedName: string }> {
  if (!schema) return [];
  const out: Array<{ schema: string; table: TableMeta; qualifiedName: string }> = [];
  for (const ns of schema.namespaces) {
    const omitNs = !ns.name || ns.name === "main" || ns.name === "public";
    for (const table of ns.tables) {
      out.push({
        schema: ns.name,
        table,
        qualifiedName: omitNs ? table.name : `${ns.name}.${table.name}`,
      });
    }
  }
  return out;
}

/** Collect columns for a given table from schema. */
export function getTableColumnsFromSchema(
  schema: RelationalSchema | null | undefined,
  tableName: string,
  schemaName?: string,
): ColumnMeta[] {
  return findTableEntry(schema, tableName, schemaName)?.table.columns ?? [];
}

function formatColumnRef(
  tableRef: string | undefined,
  column: string,
  dialect: string | undefined,
  shouldQualify: boolean,
): string {
  const cleanCol = column.trim();
  if (cleanCol === "*") {
    return shouldQualify && tableRef?.trim()
      ? `${quoteDialectIdentifier(tableRef.trim(), dialect)}.*`
      : "*";
  }
  const quotedCol = quoteDialectIdentifier(cleanCol, dialect);
  if (shouldQualify && tableRef?.trim()) {
    return `${quoteDialectIdentifier(tableRef.trim(), dialect)}.${quotedCol}`;
  }
  return quotedCol;
}

/**
 * Build a clean, formatted, dialect-aware SQL query from a VisualQuerySpec.
 * All identifiers are dialect-quoted and all filter literals are safely escaped.
 */
export function buildVisualQuerySql(spec: VisualQuerySpec, dialect?: string): string {
  const baseTable = spec.baseTable.trim();
  if (!baseTable) {
    return "";
  }

  const joins = (spec.joins ?? []).filter(
    (j) => j.table.trim() && j.leftTable.trim() && j.leftColumn.trim() && j.rightColumn.trim(),
  );
  const hasJoins = joins.length > 0;
  const baseRef = spec.baseAlias?.trim() || splitQualifiedName(baseTable).table;

  // 1. SELECT clause
  const activeCols = (spec.columns ?? []).filter(
    (c) => c.selected !== false && c.column.trim().length > 0,
  );
  const selectExprs: string[] = [];
  if (activeCols.length === 0) {
    selectExprs.push("*");
  } else {
    for (const col of activeCols) {
      const ref = formatColumnRef(
        col.table || baseRef,
        col.column,
        dialect,
        hasJoins || Boolean(col.table?.trim() && col.table.trim() !== baseRef),
      );
      const agg = col.aggregate && ALLOWED_AGGREGATES.has(col.aggregate) ? col.aggregate : "";
      let expr = agg ? `${agg}(${ref})` : ref;
      const alias = col.alias?.trim();
      if (alias) {
        expr = `${expr} AS ${quoteDialectIdentifier(alias, dialect)}`;
      }
      selectExprs.push(expr);
    }
  }

  const safeLimit =
    typeof spec.limit === "number" && Number.isFinite(spec.limit) && spec.limit > 0
      ? Math.max(1, Math.min(Math.floor(spec.limit), 100_000))
      : null;

  const selectPrefixParts = ["SELECT"];
  if (spec.distinct) {
    selectPrefixParts.push("DISTINCT");
  }
  if (safeLimit !== null && isBracketDialect(dialect)) {
    selectPrefixParts.push(`TOP ${safeLimit}`);
  }

  const lines: string[] = [];
  if (selectExprs.length <= 3) {
    lines.push(`${selectPrefixParts.join(" ")} ${selectExprs.join(", ")}`);
  } else {
    lines.push(selectPrefixParts.join(" "));
    selectExprs.forEach((expr, idx) => {
      lines.push(`  ${expr}${idx < selectExprs.length - 1 ? "," : ""}`);
    });
  }

  // 2. FROM clause
  const baseTableIdent = quoteDialectTable(baseTable, spec.baseSchema, dialect);
  const baseAliasPart = spec.baseAlias?.trim()
    ? ` AS ${quoteDialectIdentifier(spec.baseAlias.trim(), dialect)}`
    : "";
  lines.push(`FROM ${baseTableIdent}${baseAliasPart}`);

  // 3. JOIN clauses
  for (const j of joins) {
    const joinKind = ALLOWED_JOIN_TYPES.has(j.joinType) ? j.joinType : "INNER";
    const rightIdent = quoteDialectTable(j.table, j.schema, dialect);
    const rightRef = j.alias?.trim() || splitQualifiedName(j.table).table;
    const rightAliasPart = j.alias?.trim()
      ? ` AS ${quoteDialectIdentifier(j.alias.trim(), dialect)}`
      : "";
    const leftExpr = `${quoteDialectIdentifier(j.leftTable.trim(), dialect)}.${quoteDialectIdentifier(j.leftColumn.trim(), dialect)}`;
    const rightExpr = `${quoteDialectIdentifier(rightRef, dialect)}.${quoteDialectIdentifier(j.rightColumn.trim(), dialect)}`;
    lines.push(`${joinKind} JOIN ${rightIdent}${rightAliasPart} ON ${leftExpr} = ${rightExpr}`);
  }

  // 4. WHERE clause
  const combinator: FilterCombinator = spec.filterCombinator === "OR" ? "OR" : "AND";
  const whereClauses: string[] = [];
  for (const f of spec.filters ?? []) {
    if (!f.column.trim()) continue;
    const op = ALLOWED_OPERATORS.has(f.operator) ? f.operator : "=";
    const colExpr = formatColumnRef(
      f.table || baseRef,
      f.column,
      dialect,
      hasJoins || Boolean(f.table?.trim()),
    );
    if (op === "IS NULL" || op === "IS NOT NULL") {
      whereClauses.push(`${colExpr} ${op}`);
      continue;
    }
    if (op === "IN") {
      const items = f.value
        .split(",")
        .map((s) => s.trim())
        .filter((s) => s.length > 0)
        .map((s) => formatSafeFilterLiteral(s, f.dataType, dialect));
      if (items.length === 0) continue;
      whereClauses.push(`${colExpr} IN (${items.join(", ")})`);
      continue;
    }
    if (op === "LIKE") {
      whereClauses.push(`${colExpr} LIKE ${escapeSqlStringLiteral(f.value, dialect)}`);
      continue;
    }
    whereClauses.push(`${colExpr} ${op} ${formatSafeFilterLiteral(f.value, f.dataType, dialect)}`);
  }

  if (whereClauses.length > 0) {
    lines.push(`WHERE ${whereClauses.join(`\n  ${combinator} `)}`);
  }

  // 5. GROUP BY clause
  const groupCols = (spec.groupBy ?? []).filter((g) => g.column.trim().length > 0);
  if (groupCols.length > 0) {
    const groupExprs = groupCols.map((g) =>
      formatColumnRef(g.table || baseRef, g.column, dialect, hasJoins || Boolean(g.table?.trim())),
    );
    lines.push(`GROUP BY ${groupExprs.join(", ")}`);
  }

  // 6. ORDER BY clause
  const orderCols = (spec.orderBy ?? []).filter((o) => o.column.trim().length > 0);
  if (orderCols.length > 0) {
    const orderExprs = orderCols.map((o) => {
      const dir = o.direction === "DESC" ? "DESC" : "ASC";
      const ref = formatColumnRef(
        o.table || baseRef,
        o.column,
        dialect,
        hasJoins || Boolean(o.table?.trim()),
      );
      return `${ref} ${dir}`;
    });
    lines.push(`ORDER BY ${orderExprs.join(", ")}`);
  }

  // 7. Dialect-aware LIMIT / FETCH FIRST
  if (safeLimit !== null && !isBracketDialect(dialect)) {
    if (isOracleDialect(dialect)) {
      lines.push(`FETCH FIRST ${safeLimit} ROWS ONLY`);
    } else {
      lines.push(`LIMIT ${safeLimit}`);
    }
  }

  return `${lines.join("\n")};`;
}
