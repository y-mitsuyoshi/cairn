export type SqlParamStyle = "colon" | "brace" | "at";

export interface SqlParamOccurrence {
  from: number;
  to: number;
  raw: string;
  style: SqlParamStyle;
}

export interface NamedSqlParam {
  name: string;
  style: SqlParamStyle;
  occurrences: SqlParamOccurrence[];
}

export type SqlParamKind = "text" | "number" | "boolean" | "null" | "raw_ident";

export interface SqlParamBinding {
  kind: SqlParamKind;
  value?: string | number | boolean | null | undefined;
}

export interface ExtractNamedSqlParamsOptions {
  /** Whether to recognize `@param_name` placeholders (default: true; always ignores `@@system_var` and emails). */
  includeAtParams?: boolean | undefined;
  /** Optional SQL dialect hint (affects backslash string escaping in MySQL/BigQuery/etc.). */
  dialect?: string | undefined;
}

const STRICT_FINITE_NUMBER_RE = /^[+-]?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?$/;
const SAFE_IDENT_PART_RE = /^[A-Za-z_][A-Za-z0-9_]*$/;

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

function quoteRawIdentifier(rawIdent: string, dialect?: string): string {
  const trimmed = rawIdent.trim();
  if (!trimmed) {
    throw new Error("Identifier parameter cannot be empty.");
  }
  if (/[\0\r\n;]/.test(trimmed) || trimmed.length > 256) {
    throw new Error(`Invalid SQL identifier: "${trimmed}".`);
  }
  const parts = trimmed.split(".");
  for (const part of parts) {
    if (!part || !SAFE_IDENT_PART_RE.test(part)) {
      throw new Error(
        `Invalid SQL identifier "${trimmed}". Use letters, digits, underscores, and optional dot-separated segments.`,
      );
    }
  }
  if (usesBracketDialect(dialect)) {
    return parts.map((p) => `[${p.replace(/]/g, "]]")}]`).join(".");
  }
  if (usesBacktickDialect(dialect)) {
    return parts.map((p) => `\`${p.replace(/`/g, "``")}\``).join(".");
  }
  return parts.map((p) => `"${p.replace(/"/g, '""')}"`).join(".");
}

/**
 * Validate a single `SqlParamBinding` without throwing.
 * Returns an error message string if invalid, or `null` if valid.
 */
export function validateSqlParamBinding(binding: SqlParamBinding): string | null {
  switch (binding.kind) {
    case "null":
    case "boolean":
    case "text":
      return null;
    case "number": {
      if (typeof binding.value === "number") {
        return Number.isFinite(binding.value) ? null : "Must be a finite number.";
      }
      const raw = String(binding.value ?? "").trim();
      if (!raw || !STRICT_FINITE_NUMBER_RE.test(raw)) {
        return "Must be a valid finite numeric literal.";
      }
      const parsed = Number(raw);
      if (!Number.isFinite(parsed)) {
        return "Number is out of finite range.";
      }
      return null;
    }
    case "raw_ident": {
      const raw = String(binding.value ?? "").trim();
      if (!raw) return "Identifier cannot be empty.";
      if (/[\0\r\n;]/.test(raw) || raw.length > 256) {
        return "Identifier contains disallowed characters.";
      }
      const parts = raw.split(".");
      if (parts.some((p) => !p || !SAFE_IDENT_PART_RE.test(p))) {
        return "Identifier must contain only letters, digits, underscores, and optional dots.";
      }
      return null;
    }
  }
}

/**
 * Format a single `SqlParamBinding` into a safe SQL literal or quoted identifier.
 * Throws on invalid numeric literals or unsafe identifiers to prevent SQL injection.
 */
export function formatSqlParamValue(binding: SqlParamBinding, dialect?: string): string {
  switch (binding.kind) {
    case "null":
      return "NULL";
    case "boolean": {
      const b =
        typeof binding.value === "boolean"
          ? binding.value
          : String(binding.value ?? "").trim().toLowerCase() === "true";
      return b ? "TRUE" : "FALSE";
    }
    case "number": {
      if (typeof binding.value === "number") {
        if (!Number.isFinite(binding.value)) {
          throw new Error(`Invalid numeric parameter: ${String(binding.value)}`);
        }
        return String(binding.value);
      }
      const raw = String(binding.value ?? "").trim();
      if (!raw || !STRICT_FINITE_NUMBER_RE.test(raw)) {
        throw new Error(`Invalid numeric parameter literal: "${raw}"`);
      }
      const parsed = Number(raw);
      if (!Number.isFinite(parsed)) {
        throw new Error(`Numeric parameter out of finite range: "${raw}"`);
      }
      return raw;
    }
    case "raw_ident":
      return quoteRawIdentifier(String(binding.value ?? ""), dialect);
    case "text": {
      let safe = String(binding.value ?? "").replace(/\0/g, "");
      if (usesBacktickDialect(dialect)) {
        safe = safe.replace(/\\/g, "\\\\");
      }
      safe = safe.replace(/'/g, "''");
      return `'${safe}'`;
    }
  }
}

/**
 * Extract named SQL parameters (`:param_name`, `${param_name}`, and optionally `@param_name`)
 * while strictly ignoring PostgreSQL `::type` casts, quoted strings/identifiers, `--` / `/* *\/`
 * comments, PostgreSQL `$$...$$` / `$tag$...$tag$` dollar-quoted blocks, MySQL `@@system_var`,
 * and email-like literals.
 *
 * Returns deduplicated parameters in first-appearance order with exact occurrence spans.
 */
export function extractNamedSqlParams(
  sql: string,
  options?: ExtractNamedSqlParamsOptions,
): NamedSqlParam[] {
  const includeAtParams = options?.includeAtParams ?? true;
  const allowBackslash = usesBacktickDialect(options?.dialect);

  const byName = new Map<string, NamedSqlParam>();
  const ordered: NamedSqlParam[] = [];

  const recordParam = (name: string, style: SqlParamStyle, from: number, to: number) => {
    const occ: SqlParamOccurrence = {
      from,
      to,
      raw: sql.slice(from, to),
      style,
    };
    const existing = byName.get(name);
    if (existing) {
      existing.occurrences.push(occ);
    } else {
      const entry: NamedSqlParam = { name, style, occurrences: [occ] };
      byName.set(name, entry);
      ordered.push(entry);
    }
  };

  const len = sql.length;
  let i = 0;

  while (i < len) {
    const ch = sql[i] ?? "";
    const next = sql[i + 1] ?? "";

    // 1. Line comment `-- ...`
    if (ch === "-" && next === "-") {
      i += 2;
      while (i < len && sql[i] !== "\n") i += 1;
      continue;
    }

    // 2. Block comment `/* ... */` (supports nested PostgreSQL comments)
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

    // 3. Single-quoted string literal `'...'`
    if (ch === "'") {
      const prevChar = i > 0 ? (sql[i - 1] ?? "") : "";
      const isPgEscape = prevChar === "E" || prevChar === "e";
      i += 1;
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
      continue;
    }

    // 4. Double-quoted or backtick-quoted identifier `"..."` / `` `...` ``
    if (ch === '"' || ch === "`") {
      const quote = ch;
      i += 1;
      while (i < len) {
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

    // 5. Brace parameter `${param_name}`
    if (ch === "$" && next === "{") {
      const m = /^\$\{([A-Za-z_][A-Za-z0-9_]*)\}/.exec(sql.slice(i));
      if (m && m[1]) {
        const fullLen = m[0].length;
        recordParam(m[1], "brace", i, i + fullLen);
        i += fullLen;
        continue;
      }
    }

    // 6. PostgreSQL dollar-quoted string `$$...$$` or `$tag$...$tag$`
    if (ch === "$") {
      const tagMatch = /^\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$/.exec(sql.slice(i));
      if (tagMatch) {
        const tag = tagMatch[0];
        const closeIdx = sql.indexOf(tag, i + tag.length);
        if (closeIdx === -1) {
          break;
        }
        i = closeIdx + tag.length;
        continue;
      }
    }

    // 7. PostgreSQL type cast `::type` or assignment `:=`
    if (ch === ":" && (next === ":" || next === "=")) {
      i += 2;
      continue;
    }

    // 8. Colon parameter `:param_name`
    if (ch === ":" && /[A-Za-z_]/.test(next)) {
      const prevCh = i > 0 ? (sql[i - 1] ?? "") : "";
      if (!/[A-Za-z0-9_:]/.test(prevCh)) {
        const start = i;
        i += 2;
        while (i < len && /[A-Za-z0-9_]/.test(sql[i] ?? "")) i += 1;
        const name = sql.slice(start + 1, i);
        recordParam(name, "colon", start, i);
        continue;
      }
    }

    // 9. MySQL system variable `@@var` (always ignored) or `@param_name`
    if (ch === "@") {
      if (next === "@") {
        i += 2;
        while (i < len && /[A-Za-z0-9_.]/.test(sql[i] ?? "")) i += 1;
        continue;
      }
      if (includeAtParams && /[A-Za-z_]/.test(next)) {
        const prevCh = i > 0 ? (sql[i - 1] ?? "") : "";
        // Ignore email addresses (e.g. user@example.com) and adjacent identifier chars
        if (!/[A-Za-z0-9_.+-]/.test(prevCh)) {
          const start = i;
          i += 2;
          while (i < len && /[A-Za-z0-9_]/.test(sql[i] ?? "")) i += 1;
          // If immediately followed by `.domain`, treat as unquoted email-like token and skip
          if (sql[i] === "." && /[A-Za-z]/.test(sql[i + 1] ?? "")) {
            continue;
          }
          const name = sql.slice(start + 1, i);
          recordParam(name, "at", start, i);
          continue;
        }
      }
    }

    i += 1;
  }

  return ordered;
}

/**
 * Safely bind named SQL parameters into `sql` by substituting right-to-left using exact
 * character spans so bound values containing `:other` or `${other}` are NEVER double-substituted.
 */
export function bindNamedSqlParams(
  sql: string,
  values: Record<string, SqlParamBinding>,
  dialect?: string,
): string {
  const params = extractNamedSqlParams(sql, { dialect });
  if (params.length === 0) {
    return sql;
  }

  // Collect all concrete spans to substitute, validating & formatting each bound value once
  const replacements: Array<{ from: number; to: number; formatted: string }> = [];

  for (const param of params) {
    const binding = values[param.name];
    if (!binding) {
      continue;
    }
    const formatted = formatSqlParamValue(binding, dialect);
    for (const occ of param.occurrences) {
      replacements.push({ from: occ.from, to: occ.to, formatted });
    }
  }

  if (replacements.length === 0) {
    return sql;
  }

  // Sort right-to-left by exact character offset so earlier spans are unaffected
  replacements.sort((a, b) => b.from - a.from);

  let result = sql;
  for (const rep of replacements) {
    result = result.slice(0, rep.from) + rep.formatted + result.slice(rep.to);
  }
  return result;
}
