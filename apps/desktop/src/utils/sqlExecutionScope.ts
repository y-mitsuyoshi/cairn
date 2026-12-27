/**
 * Smart SQL execution scope resolution, comment-driven result tab naming,
 * and script structure outline parsing.
 *
 * All scanning respects:
 * - Single-quoted strings (`'...'`, `''`, `\'`)
 * - Double-quoted identifiers (`"..."`, `""`)
 * - Backtick-quoted identifiers (`` `...` ``, `` `` ``)
 * - Line comments (`-- ...`)
 * - Block comments (`/* ... *\/`, including nested PostgreSQL block comments)
 * - PostgreSQL dollar-quoted blocks (`$$...$$` and `$tag$...$tag$`)
 */

export type SqlExecutionMode =
  | "selection"
  | "cursor_statement"
  | "smallest_statement"
  | "largest_statement"
  | "full_script";

export interface SqlStatementSpan {
  index: number;
  /** Offset including any leading comments attached to this statement. */
  rawStart: number;
  /** Offset of the first non-whitespace, non-comment SQL token. */
  codeStart: number;
  /** End offset (exclusive) of the statement (excluding trailing semicolon). */
  endOffset: number;
  /** 1-based line number where the statement begins (codeStart). */
  line: number;
  /** Raw slice including leading comments (trimmed). */
  rawSql: string;
  /** Trimmed SQL statement text. */
  sql: string;
}

export interface ExecutionTarget {
  sql: string;
  startOffset: number;
  endOffset: number;
  mode: SqlExecutionMode;
  tabName: string | null;
}

export interface ScriptOutlineItem {
  index: number;
  line: number;
  startOffset: number;
  endOffset: number;
  kind: string;
  label: string;
  preview: string;
}

interface ParenSpan {
  openIndex: number;
  closeIndex: number;
}

const DOLLAR_TAG_RE = /^\$([A-Za-z_][A-Za-z0-9_]*)?\$/;

function matchDollarTag(sql: string, pos: number): string | null {
  if (sql[pos] !== "$") return null;
  const slice = sql.slice(pos, Math.min(sql.length, pos + 64));
  const m = DOLLAR_TAG_RE.exec(slice);
  return m ? m[0] : null;
}

/**
 * Advance index past any SQL comment, quote, or dollar-quoted block starting at `pos`.
 * Returns the new index if a non-code token was consumed, or `-1` otherwise.
 */
function skipNonCodeToken(sql: string, pos: number): number {
  const len = sql.length;
  const ch = sql[pos];
  const next = sql[pos + 1];

  // Line comment --
  if (ch === "-" && next === "-") {
    let i = pos + 2;
    while (i < len && sql[i] !== "\n") i += 1;
    return i < len ? i + 1 : i;
  }

  // Block comment /* ... */ (supports PostgreSQL nested block comments)
  if (ch === "/" && next === "*") {
    let i = pos + 2;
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
    return i;
  }

  // Single / double / backtick quotes
  if (ch === "'" || ch === '"' || ch === "`") {
    const quote = ch;
    let i = pos + 1;
    while (i < len) {
      if (quote === "'" && sql[i] === "\\" && i + 1 < len && sql[i + 1] === "'") {
        // Count preceding backslashes to distinguish `\'` from `\\'`
        let bs = 0;
        let k = i;
        while (k >= pos + 1 && sql[k] === "\\") {
          bs += 1;
          k -= 1;
        }
        if (bs % 2 === 1) {
          i += 2;
          continue;
        }
      }
      if (sql[i] === quote) {
        if (sql[i + 1] === quote) {
          i += 2;
          continue;
        }
        return i + 1;
      }
      i += 1;
    }
    return len;
  }

  // PostgreSQL dollar-quoted string $$...$$ or $tag$...$tag$
  if (ch === "$") {
    const tag = matchDollarTag(sql, pos);
    if (tag) {
      const closePos = sql.indexOf(tag, pos + tag.length);
      return closePos === -1 ? len : closePos + tag.length;
    }
  }

  return -1;
}

function lineNumberAtOffset(sql: string, offset: number): number {
  let line = 1;
  const clamped = Math.max(0, Math.min(offset, sql.length));
  for (let i = 0; i < clamped; i += 1) {
    if (sql[i] === "\n") line += 1;
  }
  return line;
}

/** Find offset of first real SQL code character (skipping leading whitespace & comments). */
function findCodeStart(sql: string, start: number, end: number): number {
  let i = start;
  while (i < end) {
    const ch = sql[i] ?? "";
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }
    if (ch === "-" && sql[i + 1] === "-") {
      while (i < end && sql[i] !== "\n") i += 1;
      continue;
    }
    if (ch === "/" && sql[i + 1] === "*") {
      const after = skipNonCodeToken(sql, i);
      i = after > i ? Math.min(after, end) : i + 2;
      continue;
    }
    return i;
  }
  return -1;
}

/** Trim trailing whitespace (and keep offsets accurate). */
function trimEndOffset(sql: string, start: number, end: number): number {
  let e = end;
  while (e > start && /\s/.test(sql[e - 1] ?? "")) {
    e -= 1;
  }
  return e;
}

/** Trim leading whitespace (preserving leading comments). */
function trimStartWhitespace(sql: string, start: number, end: number): number {
  let s = start;
  while (s < end && /\s/.test(sql[s] ?? "")) {
    s += 1;
  }
  return s;
}

const DELIMITER_DIRECTIVE_RE = /^[ \t]*DELIMITER[ \t]+(\S+)[ \t]*(?:\r?\n|$)/i;
const TSQL_GO_SEPARATOR_RE = /^[ \t]*GO(?:[ \t]+\d+)?[ \t]*(?:--[^\r\n]*)?(?:\r?\n|$)/i;

const TX_BEGIN_FOLLOWERS = new Set([
  "TRANSACTION",
  "TRAN",
  "WORK",
  "DEFERRED",
  "IMMEDIATE",
  "EXCLUSIVE",
  "DISTRIBUTED",
  "ISOLATION",
  "READ",
]);

const END_NON_BLOCK_FOLLOWERS = new Set(["IF", "LOOP", "WHILE", "REPEAT", "FOR"]);

/** Peek at the next non-whitespace/non-comment character or identifier word after `pos`. */
function peekNextCodeWord(sql: string, pos: number): { char: string; word: string } {
  const len = sql.length;
  let i = pos;
  while (i < len) {
    const ch = sql[i] ?? "";
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }
    if ((ch === "-" && sql[i + 1] === "-") || (ch === "/" && sql[i + 1] === "*")) {
      const skipped = skipNonCodeToken(sql, i);
      if (skipped > i) {
        i = skipped;
        continue;
      }
    }
    if (/[A-Za-z_]/.test(ch)) {
      const start = i;
      i += 1;
      while (i < len && /[A-Za-z0-9_]/.test(sql[i] ?? "")) i += 1;
      return { char: ch, word: sql.slice(start, i).toUpperCase() };
    }
    return { char: ch, word: "" };
  }
  return { char: "", word: "" };
}

/**
 * Split a SQL script into individual top-level statements while respecting quotes,
 * comments, parentheses, PostgreSQL dollar-quoted blocks (`$$...$$`),
 * MySQL `DELIMITER` directives and `BEGIN ... END` compound blocks,
 * and T-SQL `GO` batch separators.
 */
export function splitSqlStatements(sql: string): SqlStatementSpan[] {
  const spans: SqlStatementSpan[] = [];
  const len = sql.length;
  let stmtStart = 0;
  let parenDepth = 0;
  let activeDelimiter = ";";
  let atLineStart = true;
  const blockStack: Array<"BEGIN" | "CASE"> = [];
  let i = 0;

  const pushSlice = (rawStart: number, rawEnd: number) => {
    const trimmedStart = trimStartWhitespace(sql, rawStart, rawEnd);
    const trimmedEnd = trimEndOffset(sql, trimmedStart, rawEnd);
    if (trimmedEnd <= trimmedStart) return;

    const codeStart = findCodeStart(sql, trimmedStart, trimmedEnd);
    if (codeStart === -1 || codeStart >= trimmedEnd) {
      // Pure comment block with no SQL statement
      return;
    }

    const rawSql = sql.slice(trimmedStart, trimmedEnd).trim();
    const stmtSql = sql.slice(codeStart, trimmedEnd).trim();
    if (!stmtSql) return;

    spans.push({
      index: spans.length,
      rawStart: trimmedStart,
      codeStart,
      endOffset: trimmedEnd,
      line: lineNumberAtOffset(sql, codeStart),
      rawSql,
      sql: stmtSql,
    });
  };

  while (i < len) {
    // Handle line-oriented directives (MySQL DELIMITER, T-SQL GO) at top level
    if (atLineStart && parenDepth === 0) {
      const rest = sql.slice(i);
      if (blockStack.length === 0) {
        const delimMatch = DELIMITER_DIRECTIVE_RE.exec(rest);
        if (delimMatch && delimMatch[1]) {
          pushSlice(stmtStart, i);
          activeDelimiter = delimMatch[1];
          i += delimMatch[0].length;
          stmtStart = i;
          atLineStart = true;
          continue;
        }
      }

      if (activeDelimiter === ";") {
        const goMatch = TSQL_GO_SEPARATOR_RE.exec(rest);
        if (goMatch) {
          pushSlice(stmtStart, i);
          blockStack.length = 0;
          i += goMatch[0].length;
          stmtStart = i;
          atLineStart = true;
          continue;
        }
      }
    }

    // Custom MySQL DELIMITER check runs BEFORE dollar-quote scanning (handles `DELIMITER $$`)
    if (activeDelimiter !== ";" && parenDepth === 0 && sql.startsWith(activeDelimiter, i)) {
      pushSlice(stmtStart, i);
      blockStack.length = 0;
      i += activeDelimiter.length;
      stmtStart = i;
      atLineStart = false;
      continue;
    }

    const skipped = skipNonCodeToken(sql, i);
    if (skipped !== -1) {
      const segment = sql.slice(i, skipped);
      if (segment.endsWith("\n")) {
        atLineStart = true;
      } else if (segment.includes("\n")) {
        atLineStart = false;
      } else {
        atLineStart = false;
      }
      i = skipped;
      continue;
    }

    const ch = sql[i] ?? "";
    if (ch === "\n") {
      atLineStart = true;
      i += 1;
      continue;
    }
    if (ch === " " || ch === "\t" || ch === "\r") {
      i += 1;
      continue;
    }

    atLineStart = false;

    if (ch === "(") {
      parenDepth += 1;
      i += 1;
      continue;
    }
    if (ch === ")") {
      if (parenDepth > 0) parenDepth -= 1;
      i += 1;
      continue;
    }
    if (activeDelimiter === ";" && ch === ";" && parenDepth === 0 && blockStack.length === 0) {
      pushSlice(stmtStart, i);
      stmtStart = i + 1;
      i += 1;
      continue;
    }

    // Track BEGIN ... END compound blocks (and nested CASE ... END) when using default `;` delimiter
    if (activeDelimiter === ";" && parenDepth === 0 && /[A-Za-z_]/.test(ch)) {
      const wordStart = i;
      i += 1;
      while (i < len && /[A-Za-z0-9_]/.test(sql[i] ?? "")) {
        i += 1;
      }
      const upper = sql.slice(wordStart, i).toUpperCase();
      if (upper === "BEGIN") {
        const nextTok = peekNextCodeWord(sql, i);
        const isTxStart =
          nextTok.char === "" ||
          nextTok.char === ";" ||
          (nextTok.word !== "" && TX_BEGIN_FOLLOWERS.has(nextTok.word));
        if (!isTxStart) {
          blockStack.push("BEGIN");
        }
      } else if (upper === "CASE" && blockStack.length > 0) {
        blockStack.push("CASE");
      } else if (upper === "END" && blockStack.length > 0) {
        const nextTok = peekNextCodeWord(sql, i);
        if (nextTok.word === "CASE") {
          if (blockStack[blockStack.length - 1] === "CASE") {
            blockStack.pop();
          }
        } else if (nextTok.word === "TRY" || nextTok.word === "CATCH") {
          if (blockStack[blockStack.length - 1] === "BEGIN") {
            blockStack.pop();
          }
        } else if (!END_NON_BLOCK_FOLLOWERS.has(nextTok.word)) {
          blockStack.pop();
        }
      }
      continue;
    }

    i += 1;
  }

  pushSlice(stmtStart, len);
  return spans;
}

function findStatementAtOffset(
  spans: SqlStatementSpan[],
  cursorOffset: number,
): SqlStatementSpan | null {
  if (spans.length === 0) return null;
  const clamped = Math.max(0, cursorOffset);

  // 1. Direct containment (including leading comments and trailing semicolon position)
  for (const span of spans) {
    if (clamped >= span.rawStart && clamped <= span.endOffset + 1) {
      return span;
    }
  }

  // 2. Cursor is in whitespace between statements: prefer nearest preceding, else first following
  let preceding: SqlStatementSpan | null = null;
  for (const span of spans) {
    if (span.endOffset < clamped) {
      preceding = span;
    } else if (span.rawStart > clamped) {
      // If cursor is on blank lines directly before a statement and there is no preceding statement, pick it
      return preceding ?? span;
    }
  }
  return preceding ?? spans[spans.length - 1] ?? null;
}

const SUBQUERY_START_RE = /^(?:SELECT|WITH|VALUES|TABLE|EXPLAIN)\b/i;

/**
 * Find the innermost balanced parenthesized subquery `(SELECT ...)` / `(WITH ...)`
 * containing `cursorOffset` within `[boundStart, boundEnd]`.
 */
function findInnermostSubquery(
  sql: string,
  boundStart: number,
  boundEnd: number,
  cursorOffset: number,
): { sql: string; startOffset: number; endOffset: number } | null {
  const stack: number[] = [];
  const pairs: ParenSpan[] = [];
  let i = boundStart;

  while (i < boundEnd) {
    const skipped = skipNonCodeToken(sql, i);
    if (skipped !== -1) {
      i = Math.min(skipped, boundEnd);
      continue;
    }
    const ch = sql[i];
    if (ch === "(") {
      stack.push(i);
    } else if (ch === ")" && stack.length > 0) {
      const openIndex = stack.pop()!;
      pairs.push({ openIndex, closeIndex: i });
    }
    i += 1;
  }

  let best: { sql: string; startOffset: number; endOffset: number; size: number } | null = null;

  for (const pair of pairs) {
    if (cursorOffset > pair.openIndex && cursorOffset <= pair.closeIndex) {
      const innerStart = trimStartWhitespace(sql, pair.openIndex + 1, pair.closeIndex);
      const innerEnd = trimEndOffset(sql, innerStart, pair.closeIndex);
      if (innerEnd <= innerStart) continue;

      const innerCodeStart = findCodeStart(sql, innerStart, innerEnd);
      if (innerCodeStart === -1) continue;

      const innerCode = sql.slice(innerCodeStart, innerEnd);
      if (!SUBQUERY_START_RE.test(innerCode)) continue;

      const size = innerEnd - innerStart;
      if (!best || size < best.size) {
        best = {
          sql: sql.slice(innerStart, innerEnd).trim(),
          startOffset: innerStart,
          endOffset: innerEnd,
          size,
        };
      }
    }
  }

  return best
    ? { sql: best.sql, startOffset: best.startOffset, endOffset: best.endOffset }
    : null;
}

const EXPLICIT_LINE_NAME_RE = /^--\s*(?:@name\b\s*:?|name\s*:)\s*(.+)$/i;
const EXPLICIT_BLOCK_NAME_RE = /^\/\*\s*(?:@name\b\s*:?|name\s*:)\s*([\s\S]+?)\s*\*\/$/i;
const DECORATIVE_COMMENT_RE = /^[-=*#/~_\s]+$/;

function inferTableTarget(codeSql: string): string | null {
  // Blank out comments and string literals while keeping quoted identifiers intact
  let sanitized = "";
  let i = 0;
  const len = codeSql.length;
  while (i < len) {
    const ch = codeSql[i] ?? "";
    const next = codeSql[i + 1] ?? "";
    if (
      (ch === "-" && next === "-") ||
      (ch === "/" && next === "*") ||
      ch === "'" ||
      (ch === "$" && matchDollarTag(codeSql, i) !== null)
    ) {
      const skipped = skipNonCodeToken(codeSql, i);
      if (skipped > i) {
        sanitized += " ";
        i = skipped;
        continue;
      }
    }
    sanitized += ch;
    i += 1;
  }

  const match =
    /\b(?:FROM|INTO|UPDATE|TABLE)\s+((?:["`\[]?[A-Za-z0-9_$-]+["`\]]?\.)?["`\[]?[A-Za-z0-9_$-]+["`\]]?)/i.exec(
      sanitized.trim(),
    );
  const raw = match?.[1];
  if (!raw) return null;
  const parts = raw
    .split(".")
    .map((p) => p.replace(/^["`[]|["`\]]$/g, "").trim())
    .filter(Boolean);
  return parts[parts.length - 1] ?? null;
}

/**
 * Parse a clean result tab name from leading SQL comments:
 * 1. `-- @name <Title>` or `-- name: <Title>` (or block-comment equivalents)
 * 2. Concise `-- <Title>` comment directly preceding the statement
 * 3. Inferred primary table name (`FROM <table>`, `INTO <table>`, etc.)
 * 4. Fallback `Result N`
 */
export function extractResultTabName(sql: string, fallbackIndex = 0): string {
  const lines = sql.split(/\r?\n/);
  let conciseLineComment: string | null = null;

  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) {
      continue;
    }

    if (line.startsWith("--")) {
      const explicit = EXPLICIT_LINE_NAME_RE.exec(line);
      if (explicit?.[1]?.trim()) {
        return explicit[1].trim().slice(0, 64);
      }
      if (!conciseLineComment) {
        const body = line.slice(2).trim();
        if (body.length > 0 && body.length <= 48 && !DECORATIVE_COMMENT_RE.test(body)) {
          conciseLineComment = body;
        }
      }
      continue;
    }

    if (line.startsWith("/*")) {
      const explicitBlock = EXPLICIT_BLOCK_NAME_RE.exec(line);
      if (explicitBlock?.[1]?.trim()) {
        return explicitBlock[1].trim().slice(0, 64);
      }
      continue;
    }

    // Reached first non-comment SQL line
    break;
  }

  if (conciseLineComment) {
    return conciseLineComment;
  }

  const table = inferTableTarget(sql);
  if (table) {
    return table;
  }

  return `Result ${fallbackIndex + 1}`;
}

/**
 * Extract only an explicit comment-derived name (without table/Result fallback),
 * useful when deciding whether a script outline entry has a custom author title.
 */
export function extractExplicitCommentName(sql: string): string | null {
  const lines = sql.split(/\r?\n/);
  let conciseLineComment: string | null = null;

  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) continue;
    if (line.startsWith("--")) {
      const explicit = EXPLICIT_LINE_NAME_RE.exec(line);
      if (explicit?.[1]?.trim()) {
        return explicit[1].trim().slice(0, 64);
      }
      if (!conciseLineComment) {
        const body = line.slice(2).trim();
        if (body.length > 0 && body.length <= 48 && !DECORATIVE_COMMENT_RE.test(body)) {
          conciseLineComment = body;
        }
      }
      continue;
    }
    if (line.startsWith("/*")) {
      const explicitBlock = EXPLICIT_BLOCK_NAME_RE.exec(line);
      if (explicitBlock?.[1]?.trim()) {
        return explicitBlock[1].trim().slice(0, 64);
      }
      continue;
    }
    break;
  }

  return conciseLineComment;
}

/**
 * Resolve the exact SQL target to execute according to smart execution modes.
 */
export function extractExecutionTarget(
  sql: string,
  cursorOffset: number,
  selectionStart: number,
  selectionEnd: number,
  mode: SqlExecutionMode,
): ExecutionTarget {
  const len = sql.length;
  const selStart = Math.max(0, Math.min(selectionStart, selectionEnd, len));
  const selEnd = Math.max(0, Math.min(Math.max(selectionStart, selectionEnd), len));

  if (mode === "selection" && selEnd > selStart) {
    const selected = sql.slice(selStart, selEnd).trim();
    if (selected.length > 0) {
      return {
        sql: selected,
        startOffset: selStart,
        endOffset: selEnd,
        mode: "selection",
        tabName: extractResultTabName(selected, 0),
      };
    }
  }

  if (mode === "full_script") {
    const trimmed = sql.trim();
    return {
      sql: trimmed,
      startOffset: 0,
      endOffset: len,
      mode: "full_script",
      tabName: trimmed ? extractResultTabName(trimmed, 0) : null,
    };
  }

  const spans = splitSqlStatements(sql);
  const activeSpan = findStatementAtOffset(spans, cursorOffset);
  if (!activeSpan) {
    const trimmed = sql.trim();
    return {
      sql: trimmed,
      startOffset: 0,
      endOffset: len,
      mode,
      tabName: trimmed ? extractResultTabName(trimmed, 0) : null,
    };
  }

  if (mode === "smallest_statement") {
    const subquery = findInnermostSubquery(
      sql,
      activeSpan.codeStart,
      activeSpan.endOffset,
      cursorOffset,
    );
    if (subquery) {
      return {
        sql: subquery.sql,
        startOffset: subquery.startOffset,
        endOffset: subquery.endOffset,
        mode: "smallest_statement",
        tabName: extractResultTabName(subquery.sql, activeSpan.index),
      };
    }
  }

  // Both "cursor_statement", "largest_statement", and fallback for "selection"/"smallest_statement"
  return {
    sql: activeSpan.rawSql,
    startOffset: activeSpan.rawStart,
    endOffset: activeSpan.endOffset,
    mode,
    tabName: extractResultTabName(activeSpan.rawSql, activeSpan.index),
  };
}

function classifyStatementKind(codeSql: string): string {
  const m = /^([A-Za-z]+)/.exec(codeSql.trim());
  const kw = m?.[1]?.toUpperCase() ?? "SQL";
  if (kw === "BEGIN" || kw === "START" || kw === "COMMIT" || kw === "ROLLBACK" || kw === "SAVEPOINT") {
    return "TX";
  }
  return kw;
}

/**
 * Parse a SQL script into an ordered structure outline for instant navigation and execution.
 */
export function parseScriptStructure(sql: string): ScriptOutlineItem[] {
  const spans = splitSqlStatements(sql);
  return spans.map((span) => {
    const kind = classifyStatementKind(span.sql);
    const explicitName = extractExplicitCommentName(span.rawSql);
    const targetTable = inferTableTarget(span.sql);
    const compactPreview = span.sql.replace(/\s+/g, " ").trim().slice(0, 96);

    const label =
      explicitName ??
      (targetTable ? `${kind} ${targetTable}` : compactPreview.slice(0, 42));

    return {
      index: span.index,
      line: span.line,
      startOffset: span.rawStart,
      endOffset: span.endOffset,
      kind,
      label,
      preview: compactPreview,
    };
  });
}
