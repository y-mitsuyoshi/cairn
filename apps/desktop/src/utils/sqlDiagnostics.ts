import type { EngineId, RelationalSchema } from "../ipc/tauriClient";
import type { SpannerDialectKind } from "./sqlUtils";

export type SqlDiagnosticSeverity = "error" | "warning" | "info";

export interface SqlDiagnostic {
  from: number;
  to: number;
  severity: SqlDiagnosticSeverity;
  code: string;
  message: string;
}

const MAX_LINT_BYTES = 100_000;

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

interface SqlToken {
  kind: "word" | "symbol" | "string" | "ident";
  text: string;
  upper: string;
  from: number;
  to: number;
}

function usesBackslashStringEscapes(
  engine?: EngineId,
  spannerDialect?: SpannerDialectKind,
): boolean {
  return (
    engine === "mysql" ||
    engine === "maria_db" ||
    engine === "ti_db" ||
    engine === "click_house" ||
    engine === "big_query" ||
    (engine === "cloud_spanner" && spannerDialect !== "postgres")
  );
}

/**
 * DataGrip-inspired zero-dependency live SQL linter.
 * Quote/comment/dollar-quote aware; skipped on huge buffers (>100KB) for 60fps typing.
 */
export function lintSqlText(
  sql: string,
  schema?: RelationalSchema | null,
  engine?: EngineId,
  spannerDialect?: SpannerDialectKind,
): SqlDiagnostic[] {
  if (!sql.trim() || sql.length > MAX_LINT_BYTES) {
    return [];
  }

  const allowBackslashEscape = usesBackslashStringEscapes(engine, spannerDialect);

  const diagnostics: SqlDiagnostic[] = [];
  const tokens: SqlToken[] = [];
  const parenStack: number[] = [];

  let i = 0;
  const len = sql.length;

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

    // Block comment /* ... */
    if (ch === "/" && next === "*") {
      const start = i;
      i += 2;
      let closed = false;
      while (i + 1 < len) {
        if (sql[i] === "*" && sql[i + 1] === "/") {
          i += 2;
          closed = true;
          break;
        }
        i += 1;
      }
      if (!closed) {
        diagnostics.push({
          from: start,
          to: Math.min(len, start + 2),
          severity: "error",
          code: "UNCLOSED_COMMENT",
          message: "Unclosed block comment `/* ... */`.",
        });
        break;
      }
      continue;
    }

    // PostgreSQL dollar-quoted string $tag$...$tag$
    if (ch === "$") {
      const tagMatch = /^\$[A-Za-z_0-9]*\$/.exec(sql.slice(i));
      if (tagMatch) {
        const tag = tagMatch[0];
        const start = i;
        const closeIdx = sql.indexOf(tag, i + tag.length);
        if (closeIdx === -1) {
          diagnostics.push({
            from: start,
            to: start + tag.length,
            severity: "error",
            code: "UNCLOSED_DOLLAR_QUOTE",
            message: `Unclosed dollar-quoted string starting with ${tag}.`,
          });
          break;
        }
        tokens.push({
          kind: "string",
          text: sql.slice(start, closeIdx + tag.length),
          upper: "",
          from: start,
          to: closeIdx + tag.length,
        });
        i = closeIdx + tag.length;
        continue;
      }
    }

    // Quoted string / identifier
    if (ch === "'" || ch === '"' || ch === "`") {
      const quote = ch;
      const start = i;
      i += 1;
      let closed = false;
      while (i < len) {
        if (allowBackslashEscape && quote === "'" && sql[i] === "\\") {
          i += 2;
          continue;
        }
        if (sql[i] === quote) {
          if (sql[i + 1] === quote) {
            i += 2;
            continue;
          }
          i += 1;
          closed = true;
          break;
        }
        i += 1;
      }
      if (!closed) {
        diagnostics.push({
          from: start,
          to: Math.min(len, start + 1),
          severity: "error",
          code: "UNCLOSED_QUOTE",
          message: `Unclosed ${quote === "'" ? "string literal" : "quoted identifier"} (${quote}).`,
        });
        break;
      }
      const rawText = sql.slice(start, i);
      tokens.push({
        kind: quote === "'" ? "string" : "ident",
        text: rawText.slice(1, -1),
        upper: rawText.slice(1, -1).toUpperCase(),
        from: start,
        to: i,
      });
      continue;
    }

    // Parentheses balance check
    if (ch === "(") {
      parenStack.push(i);
      tokens.push({ kind: "symbol", text: "(", upper: "(", from: i, to: i + 1 });
      i += 1;
      continue;
    }
    if (ch === ")") {
      if (parenStack.length === 0) {
        diagnostics.push({
          from: i,
          to: i + 1,
          severity: "error",
          code: "UNMATCHED_CLOSE_PAREN",
          message: "Unexpected closing parenthesis `)` with no matching `(`.",
        });
      } else {
        parenStack.pop();
      }
      tokens.push({ kind: "symbol", text: ")", upper: ")", from: i, to: i + 1 });
      i += 1;
      continue;
    }

    if (ch === ";" || ch === "." || ch === ",") {
      tokens.push({ kind: "symbol", text: ch, upper: ch, from: i, to: i + 1 });
      i += 1;
      continue;
    }

    // Word / identifier
    if (/[A-Za-z_]/.test(ch)) {
      const start = i;
      i += 1;
      while (i < len && /[A-Za-z0-9_$]/.test(sql[i] ?? "")) i += 1;
      const word = sql.slice(start, i);
      tokens.push({ kind: "word", text: word, upper: word.toUpperCase(), from: start, to: i });
      continue;
    }

    i += 1;
  }

  for (const openIdx of parenStack) {
    diagnostics.push({
      from: openIdx,
      to: openIdx + 1,
      severity: "error",
      code: "UNCLOSED_PAREN",
      message: "Unclosed opening parenthesis `(`.",
    });
  }

  // Split tokens into statements by `;`
  const statements: SqlToken[][] = [];
  let current: SqlToken[] = [];
  for (const tok of tokens) {
    if (tok.kind === "symbol" && tok.text === ";") {
      if (current.length > 0) statements.push(current);
      current = [];
    } else {
      current.push(tok);
    }
  }
  if (current.length > 0) statements.push(current);

  // Build known schema table lookup if schema is loaded
  const knownTableLower = new Set<string>();
  const knownDisplayNames: string[] = [];
  if (schema && schema.namespaces.length > 0) {
    for (const ns of schema.namespaces) {
      const nsLow = ns.name.toLowerCase();
      for (const t of ns.tables) {
        const tLow = t.name.toLowerCase();
        knownTableLower.add(tLow);
        knownTableLower.add(`${nsLow}.${tLow}`);
        knownDisplayNames.push(t.name);
      }
    }
  }

  for (const stmt of statements) {
    // Track CTE names declared via `WITH cte_name AS (...)`
    const cteNames = new Set<string>();
    let depth = 0;
    for (let idx = 0; idx < stmt.length; idx += 1) {
      const t = stmt[idx];
      if (!t) continue;
      if (t.kind === "symbol" && t.text === "(") depth += 1;
      else if (t.kind === "symbol" && t.text === ")") depth = Math.max(0, depth - 1);

      if (depth === 0 && (t.upper === "WITH" || (t.kind === "symbol" && t.text === ","))) {
        let nextIdx = idx + 1;
        if (stmt[nextIdx]?.upper === "RECURSIVE") nextIdx += 1;
        const nameTok = stmt[nextIdx];
        const afterTok = stmt[nextIdx + 1];
        if (
          nameTok &&
          (nameTok.kind === "word" || nameTok.kind === "ident") &&
          afterTok &&
          (afterTok.upper === "AS" || (afterTok.kind === "symbol" && afterTok.text === "("))
        ) {
          cteNames.add(nameTok.text.toLowerCase());
        }
      }
    }

    // Rule 1: UPDATE or DELETE without a top-level WHERE clause
    const firstWord = stmt.find((t) => t.kind === "word");
    const hasTopLevelWhere = (() => {
      let d = 0;
      return stmt.some((t) => {
        if (t.kind === "symbol" && t.text === "(") d += 1;
        else if (t.kind === "symbol" && t.text === ")") d = Math.max(0, d - 1);
        return d === 0 && t.kind === "word" && t.upper === "WHERE";
      });
    })();

    if (firstWord && (firstWord.upper === "UPDATE" || firstWord.upper === "DELETE") && !hasTopLevelWhere) {
      diagnostics.push({
        from: firstWord.from,
        to: firstWord.to,
        severity: "warning",
        code: "DML_WITHOUT_WHERE",
        message: `${firstWord.upper} statement has no WHERE clause and will affect all rows in the table.`,
      });
    }

    // Rule 2: Unknown table in FROM / JOIN when schema is populated
    if (knownTableLower.size > 0) {
      for (let idx = 0; idx < stmt.length - 1; idx += 1) {
        const kw = stmt[idx];
        if (!kw || kw.kind !== "word") continue;
        if (kw.upper !== "FROM" && kw.upper !== "JOIN") continue;

        const targetTok = stmt[idx + 1];
        if (!targetTok) continue;
        // Skip subqueries `FROM (SELECT ...)` or `FROM LATERAL ...` or `EXTRACT(DAY FROM col)`
        if (targetTok.kind === "symbol" && targetTok.text === "(") continue;
        // Skip function calls like EXTRACT(DAY FROM col), TRIM(BOTH 'x' FROM col), SUBSTRING(a FROM 1)
        const isInsideFromFuncCall = (() => {
          if (kw.upper !== "FROM") return false;
          let parenDepth = 0;
          for (let back = idx - 1; back >= 0; back -= 1) {
            const bt = stmt[back];
            if (!bt) continue;
            if (bt.kind === "symbol" && bt.text === ")") {
              parenDepth += 1;
            } else if (bt.kind === "symbol" && bt.text === "(") {
              if (parenDepth === 0) {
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
              parenDepth -= 1;
            }
          }
          return false;
        })();
        if (isInsideFromFuncCall) continue;
        if (targetTok.upper === "LATERAL" || targetTok.upper === "UNNEST" || targetTok.upper === "VALUES") {
          continue;
        }
        if (targetTok.kind !== "word" && targetTok.kind !== "ident") continue;

        let fullTable = targetTok.text;
        let endOffset = targetTok.to;
        if (
          stmt[idx + 2]?.kind === "symbol" &&
          stmt[idx + 2]?.text === "." &&
          stmt[idx + 3] &&
          (stmt[idx + 3]?.kind === "word" || stmt[idx + 3]?.kind === "ident")
        ) {
          fullTable = `${targetTok.text}.${stmt[idx + 3]!.text}`;
          endOffset = stmt[idx + 3]!.to;
        }

        // Skip function calls like `FROM generate_series(...)`
        const afterEndIdx = fullTable.includes(".") ? idx + 4 : idx + 2;
        if (stmt[afterEndIdx]?.kind === "symbol" && stmt[afterEndIdx]?.text === "(") {
          continue;
        }

        const lowered = fullTable.toLowerCase();
        const bare = lowered.includes(".") ? (lowered.split(".").pop() ?? lowered) : lowered;
        if (
          knownTableLower.has(lowered) ||
          knownTableLower.has(bare) ||
          cteNames.has(bare) ||
          SYSTEM_TABLE_PREFIXES.some((p) => lowered.startsWith(p) || bare.startsWith(p))
        ) {
          continue;
        }

        // Find closest Levenshtein suggestion
        let bestName: string | null = null;
        let bestDist = 3;
        for (const cand of knownDisplayNames) {
          const d = levenshtein(bare, cand.toLowerCase());
          if (d < bestDist) {
            bestDist = d;
            bestName = cand;
          }
        }
        diagnostics.push({
          from: targetTok.from,
          to: endOffset,
          severity: "info",
          code: "UNKNOWN_TABLE",
          message: bestName
            ? `Table "${fullTable}" not found in loaded schema. Did you mean "${bestName}"?`
            : `Table "${fullTable}" not found in loaded schema.`,
        });
      }
    }
  }

  return diagnostics;
}
