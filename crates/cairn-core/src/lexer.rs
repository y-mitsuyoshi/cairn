//! State-machine SQL lexer supporting quotes, comments, dialect-gated nested block comments,
//! MySQL conditional comments, dollar-quoted strings (`$$...$$` / `$tag$...$tag$`),
//! Spanner raw strings, atomic numeric and prefixed string literals, statement splitting,
//! statement safety classification, identifier quoting, literal escaping,
//! and token-based SQL formatting.

use serde::{Deserialize, Serialize};

use crate::driver::SqlDialect;

/// Token types emitted by the SQL lexical analyzer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlTokenKind {
    Word,
    Number,
    SingleQuotedString,
    DoubleQuotedIdent,
    BacktickIdent,
    DollarQuotedString,
    LineComment,
    BlockComment,
    ConditionalCommentOpen,
    ConditionalCommentClose,
    Semicolon,
    LParen,
    RParen,
    Operator,
    Whitespace,
    Other,
}

/// A single lexed SQL token with exact byte offsets in the source string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SqlToken {
    pub kind: SqlTokenKind,
    pub start: usize,
    pub end: usize,
}

/// High-level semantic classification of a SQL statement for Read-Only & policy enforcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatementKind {
    Read,
    Write,
    Ddl,
    Transaction,
    Unknown,
}

/// A single SQL statement split strictly at top-level semicolon token boundaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlStatement {
    pub raw_slice: String,
    pub start_byte: usize,
    pub end_byte: usize,
    pub kind: StatementKind,
    pub first_keyword: Option<String>,
    pub has_where_clause: bool,
    pub is_destructive_ddl: bool,
}

/// Read-only SQLite inspection PRAGMAs permitted in Read-Only mode.
const READ_ONLY_SQLITE_PRAGMAS: &[&str] = &[
    "TABLE_INFO",
    "TABLE_XINFO",
    "INDEX_LIST",
    "INDEX_INFO",
    "INDEX_XINFO",
    "FOREIGN_KEY_LIST",
    "DATABASE_LIST",
    "COMPILE_OPTIONS",
    "COLLATION_LIST",
    "INTEGRITY_CHECK",
    "QUICK_CHECK",
    "SHOW_TABLES",
    "SHOW_TABLES_EXPANDED",
    "VERSION",
    "PLATFORM",
    "STORAGE_INFO",
    "METADATA_INFO",
    "FUNCTIONS",
];

/// Lex `sql` into tokens using dialect-aware rules.
pub fn lex_sql(sql: &str, dialect: SqlDialect) -> Vec<SqlToken> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0usize;

    let hash_line_comment = matches!(
        dialect,
        SqlDialect::Mysql | SqlDialect::SpannerGoogleSql | SqlDialect::BigQuery
    );
    let slash_slash_line_comment = matches!(dialect, SqlDialect::Cql);
    let backslash_escape = matches!(
        dialect,
        SqlDialect::Mysql
            | SqlDialect::SpannerGoogleSql
            | SqlDialect::ClickHouse
            | SqlDialect::BigQuery
            | SqlDialect::Snowflake
    );
    let nested_block_comments = matches!(
        dialect,
        SqlDialect::Postgres
            | SqlDialect::Ansi
            | SqlDialect::TSql
            | SqlDialect::DuckDb
            | SqlDialect::Snowflake
    );
    let mysql_conditional_comment = matches!(dialect, SqlDialect::Mysql);
    let mysql_dash_comment_requires_ws = matches!(dialect, SqlDialect::Mysql);
    let dollar_quotes_enabled = matches!(
        dialect,
        SqlDialect::Postgres
            | SqlDialect::Ansi
            | SqlDialect::Cql
            | SqlDialect::DuckDb
            | SqlDialect::Snowflake
    );
    let postgres_escape_strings = matches!(dialect, SqlDialect::Postgres | SqlDialect::DuckDb);
    let google_sql_strings = matches!(dialect, SqlDialect::SpannerGoogleSql | SqlDialect::BigQuery);
    let tsql_brackets = matches!(dialect, SqlDialect::TSql);
    let oracle_q_quotes = matches!(dialect, SqlDialect::Oracle);

    let mut in_mysql_cond_comment = false;

    while i < len {
        let start = i;
        let b = bytes[i];

        // 1. Whitespace
        if b.is_ascii_whitespace() {
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            tokens.push(SqlToken {
                kind: SqlTokenKind::Whitespace,
                start,
                end: i,
            });
            continue;
        }

        // 2. Closing delimiter of an active MySQL conditional comment `*/`
        if in_mysql_cond_comment && b == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            in_mysql_cond_comment = false;
            tokens.push(SqlToken {
                kind: SqlTokenKind::ConditionalCommentClose,
                start,
                end: i,
            });
            continue;
        }

        // 3. Line comment `-- ...`
        // Per MySQL / MariaDB / TiDB specification, `--` starts a comment only when followed
        // by ASCII whitespace, an ASCII control character, or end-of-input.
        if b == b'-'
            && i + 1 < len
            && bytes[i + 1] == b'-'
            && (!mysql_dash_comment_requires_ws
                || i + 2 >= len
                || bytes[i + 2].is_ascii_whitespace()
                || bytes[i + 2].is_ascii_control())
        {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            tokens.push(SqlToken {
                kind: SqlTokenKind::LineComment,
                start,
                end: i,
            });
            continue;
        }

        // 4. MySQL / Spanner / BigQuery GoogleSQL `# ...` line comment
        if hash_line_comment && b == b'#' {
            i += 1;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            tokens.push(SqlToken {
                kind: SqlTokenKind::LineComment,
                start,
                end: i,
            });
            continue;
        }

        // 4b. CQL `// ...` line comment
        if slash_slash_line_comment && b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            tokens.push(SqlToken {
                kind: SqlTokenKind::LineComment,
                start,
                end: i,
            });
            continue;
        }

        // 5. Block comment `/* ... */` (nested for Postgres/Ansi/TSql; MySQL `/*!...*/` and
        //    MariaDB `/*M!...*/` conditional comments execute inner SQL)
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let cond_prefix_len = if mysql_conditional_comment && !in_mysql_cond_comment {
                if i + 2 < len && bytes[i + 2] == b'!' {
                    Some(3usize)
                } else if i + 3 < len && bytes[i + 2] == b'M' && bytes[i + 3] == b'!' {
                    Some(4usize)
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(prefix_len) = cond_prefix_len {
                // MySQL `/*!` / `/*!50000` and MariaDB `/*M!` / `/*M!100001` conditional
                // execution comment: emit opening marker and lex inner SQL tokens normally.
                i += prefix_len;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                in_mysql_cond_comment = true;
                tokens.push(SqlToken {
                    kind: SqlTokenKind::ConditionalCommentOpen,
                    start,
                    end: i,
                });
                continue;
            }

            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if nested_block_comments && bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*'
                {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            tokens.push(SqlToken {
                kind: SqlTokenKind::BlockComment,
                start,
                end: i,
            });
            continue;
        }

        // 6. Spanner / BigQuery GoogleSQL raw & bytes-prefixed string literals (`r'...'`, `R"..."`,
        //    `r'''...'''`, `r"""..."""`, `rb'...'`, `br'...'`, `b'...'`, `B"..."`).
        //    Raw strings do NOT treat `\` as a quote escape so `r'C:\'; DROP TABLE t;` splits safely.
        if google_sql_strings {
            if let Some((prefix_len, is_raw)) = match_spanner_string_prefix(bytes, i) {
                let q_pos = i + prefix_len;
                let quote = bytes[q_pos];
                let allow_backslash = !is_raw;
                i = consume_quoted_string(bytes, q_pos, quote, allow_backslash, true);
                tokens.push(SqlToken {
                    kind: SqlTokenKind::SingleQuotedString,
                    start,
                    end: i,
                });
                continue;
            }
        }

        // 6b. Oracle alternative quoting `q'[...]'`, `q'(...)'`, `q'{...}'`, `q'<...>'`, `q'!...!'`
        if oracle_q_quotes && (b == b'q' || b == b'Q') && i + 2 < len && bytes[i + 1] == b'\'' {
            let delim = bytes[i + 2];
            let close_delim = match delim {
                b'[' => b']',
                b'(' => b')',
                b'{' => b'}',
                b'<' => b'>',
                other => other,
            };
            i += 3;
            while i < len {
                if bytes[i] == close_delim && i + 1 < len && bytes[i + 1] == b'\'' {
                    i += 2;
                    break;
                }
                i += 1;
            }
            tokens.push(SqlToken {
                kind: SqlTokenKind::SingleQuotedString,
                start,
                end: i,
            });
            continue;
        }

        // 7. PostgreSQL / ANSI / MySQL / SQLite prefixed string literals (`E'...'`, `X'...'`,
        //    `B'...'`, `N'...'`, `U&'...'`) lexed as atomic tokens for lossless formatting.
        if let Some((prefix_len, allow_bs)) =
            match_standard_prefixed_string(bytes, i, postgres_escape_strings, backslash_escape)
        {
            let q_pos = i + prefix_len;
            i = consume_quoted_string(bytes, q_pos, b'\'', allow_bs, false);
            tokens.push(SqlToken {
                kind: SqlTokenKind::SingleQuotedString,
                start,
                end: i,
            });
            continue;
        }

        // 8. Spanner / BigQuery GoogleSQL triple-quoted strings `'''...'''` and `"""..."""`
        if google_sql_strings
            && (b == b'\'' || b == b'"')
            && i + 2 < len
            && bytes[i + 1] == b
            && bytes[i + 2] == b
        {
            i = consume_quoted_string(bytes, i, b, true, true);
            tokens.push(SqlToken {
                kind: SqlTokenKind::SingleQuotedString,
                start,
                end: i,
            });
            continue;
        }

        // 9. Single-quoted string literal `'...'`
        if b == b'\'' {
            i = consume_quoted_string(bytes, i, b'\'', backslash_escape, false);
            tokens.push(SqlToken {
                kind: SqlTokenKind::SingleQuotedString,
                start,
                end: i,
            });
            continue;
        }

        // 10. Double-quoted identifier / string `"..."`
        if b == b'"' {
            i = consume_quoted_string(bytes, i, b'"', backslash_escape, false);
            tokens.push(SqlToken {
                kind: SqlTokenKind::DoubleQuotedIdent,
                start,
                end: i,
            });
            continue;
        }

        // 11. Backtick-quoted identifier `` `...` ``
        if b == b'`' {
            i += 1;
            while i < len {
                if bytes[i] == b'`' {
                    if i + 1 < len && bytes[i + 1] == b'`' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            tokens.push(SqlToken {
                kind: SqlTokenKind::BacktickIdent,
                start,
                end: i,
            });
            continue;
        }

        // 11b. T-SQL bracket-quoted identifier `[...]` (with `]]` escape)
        if tsql_brackets && b == b'[' {
            i += 1;
            while i < len {
                if bytes[i] == b']' {
                    if i + 1 < len && bytes[i + 1] == b']' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            tokens.push(SqlToken {
                kind: SqlTokenKind::DoubleQuotedIdent,
                start,
                end: i,
            });
            continue;
        }

        // 12. PostgreSQL dollar-quoted string `$$...$$` or `$tag$...$tag$`
        if dollar_quotes_enabled && b == b'$' {
            if let Some(tag_end) = parse_dollar_tag_end(bytes, i) {
                let tag = &sql[i..=tag_end];
                let content_start = tag_end + 1;
                if let Some(rel_close) = sql[content_start..].find(tag) {
                    i = content_start + rel_close + tag.len();
                } else {
                    // Unterminated dollar-quoted literal extends to EOF.
                    i = len;
                }
                tokens.push(SqlToken {
                    kind: SqlTokenKind::DollarQuotedString,
                    start,
                    end: i,
                });
                continue;
            }
        }

        // 13. Structural delimiters
        if b == b';' {
            i += 1;
            tokens.push(SqlToken {
                kind: SqlTokenKind::Semicolon,
                start,
                end: i,
            });
            continue;
        }
        if b == b'(' {
            i += 1;
            tokens.push(SqlToken {
                kind: SqlTokenKind::LParen,
                start,
                end: i,
            });
            continue;
        }
        if b == b')' {
            i += 1;
            tokens.push(SqlToken {
                kind: SqlTokenKind::RParen,
                start,
                end: i,
            });
            continue;
        }

        // 14. Operators (`=`, `!=`, `<>`, etc.)
        if matches!(b, b'=' | b'<' | b'>' | b'!' | b'+' | b'-' | b'*' | b'/') {
            i += 1;
            tokens.push(SqlToken {
                kind: SqlTokenKind::Operator,
                start,
                end: i,
            });
            continue;
        }

        // 15. Numeric literals (`0x1A`, `0b101`, `42`, `1.5e-3`, `.5`)
        if b.is_ascii_digit() || (b == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit()) {
            i = consume_number_literal(bytes, i);
            tokens.push(SqlToken {
                kind: SqlTokenKind::Number,
                start,
                end: i,
            });
            continue;
        }

        // 16. Word / keyword / unquoted identifier
        if b.is_ascii_alphabetic() || b == b'_' {
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            tokens.push(SqlToken {
                kind: SqlTokenKind::Word,
                start,
                end: i,
            });
            continue;
        }

        // 17. Any other character (advance by UTF-8 char length)
        let ch_len = sql[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        i += ch_len;
        tokens.push(SqlToken {
            kind: SqlTokenKind::Other,
            start,
            end: i,
        });
    }

    tokens
}

fn match_spanner_string_prefix(bytes: &[u8], pos: usize) -> Option<(usize, bool)> {
    let len = bytes.len();
    let b0 = bytes.get(pos)?.to_ascii_lowercase();
    if pos + 2 < len {
        let b1 = bytes[pos + 1].to_ascii_lowercase();
        let b2 = bytes[pos + 2];
        if ((b0 == b'r' && b1 == b'b') || (b0 == b'b' && b1 == b'r')) && (b2 == b'\'' || b2 == b'"')
        {
            return Some((2, true));
        }
    }
    if pos + 1 < len {
        let b1 = bytes[pos + 1];
        if b1 == b'\'' || b1 == b'"' {
            if b0 == b'r' {
                return Some((1, true));
            }
            if b0 == b'b' {
                return Some((1, false));
            }
        }
    }
    None
}

fn match_standard_prefixed_string(
    bytes: &[u8],
    pos: usize,
    postgres_escape_strings: bool,
    dialect_backslash_escape: bool,
) -> Option<(usize, bool)> {
    let len = bytes.len();
    let b0 = bytes.get(pos)?.to_ascii_lowercase();
    if b0 == b'u' && pos + 2 < len && bytes[pos + 1] == b'&' && bytes[pos + 2] == b'\'' {
        return Some((2, dialect_backslash_escape));
    }
    if pos + 1 < len && bytes[pos + 1] == b'\'' {
        match b0 {
            b'e' => return Some((1, postgres_escape_strings || dialect_backslash_escape)),
            b'n' => return Some((1, dialect_backslash_escape)),
            b'x' | b'b' | b'r' => return Some((1, false)),
            _ => {}
        }
    }
    None
}

fn consume_quoted_string(
    bytes: &[u8],
    quote_pos: usize,
    quote: u8,
    allow_backslash: bool,
    allow_triple: bool,
) -> usize {
    let len = bytes.len();
    if allow_triple
        && quote_pos + 2 < len
        && bytes[quote_pos + 1] == quote
        && bytes[quote_pos + 2] == quote
    {
        let mut i = quote_pos + 3;
        while i < len {
            if allow_backslash && bytes[i] == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if bytes[i] == quote && i + 2 < len && bytes[i + 1] == quote && bytes[i + 2] == quote {
                return i + 3;
            }
            i += 1;
        }
        return len;
    }

    let mut i = quote_pos + 1;
    while i < len {
        if allow_backslash && bytes[i] == b'\\' && i + 1 < len {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            if i + 1 < len && bytes[i + 1] == quote {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    len
}

fn consume_number_literal(bytes: &[u8], start: usize) -> usize {
    let len = bytes.len();
    let mut i = start;

    // Hex (`0x1A`) or binary (`0b1010`) integer literal
    if bytes[i] == b'0' && i + 2 < len {
        let prefix = bytes[i + 1];
        if (prefix == b'x' || prefix == b'X') && bytes[i + 2].is_ascii_hexdigit() {
            i += 2;
            while i < len && (bytes[i].is_ascii_hexdigit() || bytes[i] == b'_') {
                i += 1;
            }
            return i;
        }
        if (prefix == b'b' || prefix == b'B') && matches!(bytes[i + 2], b'0' | b'1') {
            i += 2;
            while i < len && matches!(bytes[i], b'0' | b'1' | b'_') {
                i += 1;
            }
            return i;
        }
    }

    while i < len && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i < len && bytes[i] == b'.' && (i + 1 < len && bytes[i + 1].is_ascii_digit()) {
        i += 1;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut exp_pos = i + 1;
        if exp_pos < len && (bytes[exp_pos] == b'+' || bytes[exp_pos] == b'-') {
            exp_pos += 1;
        }
        if exp_pos < len && bytes[exp_pos].is_ascii_digit() {
            i = exp_pos;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
    }
    i
}

/// Checks if `bytes[pos..]` starts a valid PostgreSQL dollar-quote tag (`$$` or `$tag$`),
/// returning the index of the closing `$` of the opening tag.
fn parse_dollar_tag_end(bytes: &[u8], pos: usize) -> Option<usize> {
    if bytes.get(pos) != Some(&b'$') {
        return None;
    }
    let next = *bytes.get(pos + 1)?;
    if next == b'$' {
        return Some(pos + 1);
    }
    if !(next.is_ascii_alphabetic() || next == b'_') {
        return None;
    }
    let mut i = pos + 2;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'$' {
            return Some(i);
        }
        if !(b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        i += 1;
    }
    None
}

/// Split a SQL script into individual classified statements, ignoring comments/whitespace-only segments.
pub fn split_statements(sql: &str, dialect: SqlDialect) -> Vec<SqlStatement> {
    split_statements_with_terminators(sql, dialect)
        .into_iter()
        .map(|(stmt, _)| stmt)
        .collect()
}

/// Locate the 0-based statement index and classified `SqlStatement` at `byte_offset`.
///
/// Supports IDE-style "Execute Current Statement (`Cmd/Ctrl + Enter`)" cleanly across
/// multi-statement scripts, inline comments, and trailing semicolons. Returns `None` for
/// empty or comment-only scripts.
pub fn statement_at_cursor(
    sql: &str,
    byte_offset: usize,
    dialect: SqlDialect,
) -> Option<(usize, SqlStatement)> {
    let entries = split_statements_with_terminators(sql, dialect);
    if entries.is_empty() {
        return None;
    }

    let mut cursor = byte_offset.min(sql.len());
    while cursor > 0 && !sql.is_char_boundary(cursor) {
        cursor -= 1;
    }

    // 1. Direct hit within a statement's byte span (inclusive of both bounds).
    for (idx, (stmt, _)) in entries.iter().enumerate() {
        if cursor >= stmt.start_byte && cursor <= stmt.end_byte {
            return Some((idx, stmt.clone()));
        }
    }

    // 2. Cursor is in leading whitespace/comments before the first statement.
    if cursor < entries[0].0.start_byte {
        return Some((0, entries[0].0.clone()));
    }

    // 3. Cursor lies between `entries[idx]` and `entries[idx + 1]`:
    //    - Before or immediately on/after `prev`'s terminating `;`: select `prev`.
    //    - Past `;` on a subsequent line (after `\n`): select `next`.
    //    - Past `;` on the same line: select `prev`.
    for idx in 0..entries.len().saturating_sub(1) {
        let (prev, prev_semi_end) = &entries[idx];
        let (next, _) = &entries[idx + 1];
        if cursor > prev.end_byte && cursor < next.start_byte {
            if let Some(semi_end) = *prev_semi_end {
                if cursor <= semi_end {
                    return Some((idx, prev.clone()));
                }
                if sql[semi_end..cursor].contains('\n') {
                    return Some((idx + 1, next.clone()));
                }
                return Some((idx, prev.clone()));
            }
            if sql[prev.end_byte..cursor].contains('\n') {
                return Some((idx + 1, next.clone()));
            }
            return Some((idx, prev.clone()));
        }
    }

    // 4. Cursor is in trailing whitespace, semicolon, or comments after the last statement.
    let last_idx = entries.len() - 1;
    Some((last_idx, entries[last_idx].0.clone()))
}

fn split_statements_with_terminators(
    sql: &str,
    dialect: SqlDialect,
) -> Vec<(SqlStatement, Option<usize>)> {
    let tokens = lex_sql(sql, dialect);
    let mut statements = Vec::new();
    let mut seg_start_tok = 0usize;

    for (idx, tok) in tokens.iter().enumerate() {
        if tok.kind == SqlTokenKind::Semicolon {
            if let Some(stmt) = build_statement(sql, &tokens[seg_start_tok..idx], dialect) {
                statements.push((stmt, Some(tok.end)));
            }
            seg_start_tok = idx + 1;
        }
    }

    if seg_start_tok < tokens.len() {
        if let Some(stmt) = build_statement(sql, &tokens[seg_start_tok..], dialect) {
            statements.push((stmt, None));
        }
    }

    statements
}

fn is_trivia(kind: SqlTokenKind) -> bool {
    matches!(
        kind,
        SqlTokenKind::Whitespace
            | SqlTokenKind::LineComment
            | SqlTokenKind::BlockComment
            | SqlTokenKind::ConditionalCommentOpen
            | SqlTokenKind::ConditionalCommentClose
    )
}

fn build_statement(sql: &str, slice: &[SqlToken], dialect: SqlDialect) -> Option<SqlStatement> {
    let first_non_trivia = slice.iter().position(|t| !is_trivia(t.kind))?;
    let last_non_trivia = slice.iter().rposition(|t| !is_trivia(t.kind))?;

    let mut start_tok = first_non_trivia;
    let mut end_tok = last_non_trivia;

    // Preserve paired MySQL conditional comment wrappers `/*!40100 ... */` around/at end of statements
    // without letting an unmatched open/close across a semicolon split corrupt SQL syntax.
    let leading_open = slice[..first_non_trivia]
        .iter()
        .rposition(|t| t.kind == SqlTokenKind::ConditionalCommentOpen);
    let trailing_close = slice[last_non_trivia + 1..]
        .iter()
        .position(|t| t.kind == SqlTokenKind::ConditionalCommentClose)
        .map(|rel| last_non_trivia + 1 + rel);

    let mut open_balance = 0isize;
    let mut min_balance = 0isize;
    for tok in &slice[first_non_trivia..=last_non_trivia] {
        match tok.kind {
            SqlTokenKind::ConditionalCommentOpen => open_balance += 1,
            SqlTokenKind::ConditionalCommentClose => {
                open_balance -= 1;
                if open_balance < min_balance {
                    min_balance = open_balance;
                }
            }
            _ => {}
        }
    }

    let mut included_leading_open = false;
    if let Some(open_idx) = leading_open {
        if min_balance < 0 || (open_balance == 0 && trailing_close.is_some()) {
            start_tok = open_idx;
            included_leading_open = true;
        }
    }

    let effective_balance = open_balance + if included_leading_open { 1 } else { 0 };
    if let Some(close_idx) = trailing_close {
        if effective_balance > 0 {
            end_tok = close_idx;
        }
    }

    let start_byte = slice[start_tok].start;
    let end_byte = slice[end_tok].end;
    let raw_slice = sql[start_byte..end_byte].to_string();

    let significant: Vec<&SqlToken> = slice[first_non_trivia..=last_non_trivia]
        .iter()
        .filter(|t| !is_trivia(t.kind))
        .collect();

    let (kind, first_keyword, has_where_clause, is_destructive_ddl) =
        classify_statement(sql, &significant, dialect);

    Some(SqlStatement {
        raw_slice,
        start_byte,
        end_byte,
        kind,
        first_keyword,
        has_where_clause,
        is_destructive_ddl,
    })
}

fn classify_statement(
    sql: &str,
    tokens: &[&SqlToken],
    dialect: SqlDialect,
) -> (StatementKind, Option<String>, bool, bool) {
    // Skip balanced leading parentheses so `(SELECT 1) UNION (SELECT 2)` classifies as `Read`.
    let lead_idx = tokens
        .iter()
        .position(|t| t.kind != SqlTokenKind::LParen)
        .unwrap_or(tokens.len());

    let Some(first) = tokens.get(lead_idx) else {
        return (StatementKind::Unknown, None, false, false);
    };
    if first.kind != SqlTokenKind::Word {
        return (StatementKind::Unknown, None, false, false);
    }

    let first_kw = sql[first.start..first.end].to_ascii_uppercase();
    let tail = &tokens[lead_idx..];

    // Resolve main verb if statement starts with `WITH [RECURSIVE] ...`, `EXPLAIN ...`, or
    // MariaDB query-plan `ANALYZE [FORMAT=JSON] SELECT/WITH/DML ...`.
    let (effective_start, effective_end, effective_kw) = if first_kw == "WITH" {
        find_cte_main_verb(sql, tail).unwrap_or((0usize, tail.len(), first_kw.clone()))
    } else if first_kw == "EXPLAIN" {
        classify_explain(sql, tail)
    } else if first_kw == "ANALYZE" {
        classify_analyze(sql, tail, dialect)
    } else {
        (0usize, tail.len(), first_kw.clone())
    };

    let effective_slice = &tail[effective_start..effective_end.min(tail.len())];

    let kind = match effective_kw.as_str() {
        "SELECT" => {
            // PostgreSQL `SELECT * INTO new_tbl FROM src` and MySQL `SELECT ... INTO OUTFILE`
            // mutate database or server filesystem state and must NOT pass as Read.
            if has_top_level_keyword(sql, effective_slice, "INTO") {
                StatementKind::Write
            } else {
                StatementKind::Read
            }
        }
        "SHOW" | "DESCRIBE" | "DESC" | "VALUES" | "TABLE" => StatementKind::Read,
        "EXPLAIN" => StatementKind::Read,
        "PRAGMA" => classify_pragma(sql, effective_slice),
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "REPLACE" | "UPSERT" | "CALL" | "DO"
        | "ATTACH" | "DETACH" => StatementKind::Write,
        "VACUUM" => {
            if has_top_level_keyword(sql, effective_slice, "INTO") {
                StatementKind::Write
            } else {
                StatementKind::Ddl
            }
        }
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "RENAME" | "GRANT" | "REVOKE" | "REINDEX"
        | "ANALYZE" => StatementKind::Ddl,
        "BEGIN" => {
            // CQL `BEGIN BATCH ... APPLY BATCH` and Oracle PL/SQL `BEGIN ... END;` can mutate state.
            if matches!(dialect, SqlDialect::Cql | SqlDialect::Oracle) {
                StatementKind::Write
            } else {
                StatementKind::Transaction
            }
        }
        "START" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "RELEASE" | "END" => {
            StatementKind::Transaction
        }
        "APPLY" if dialect == SqlDialect::Cql => StatementKind::Write,
        "OPTIMIZE" | "SYSTEM" | "EXCHANGE" | "MOVE" | "SYNC" | "UNDROP"
            if dialect == SqlDialect::ClickHouse =>
        {
            StatementKind::Write
        }
        "KILL"
            if matches!(
                dialect,
                SqlDialect::ClickHouse | SqlDialect::TSql | SqlDialect::Mysql
            ) =>
        {
            StatementKind::Write
        }
        "EXPORT" | "LOAD" if dialect == SqlDialect::BigQuery => StatementKind::Write,
        "EXEC" | "EXECUTE" | "DBCC" | "BULK" | "WRITETEXT" | "UPDATETEXT" | "READTEXT"
        | "SHUTDOWN" | "RECONFIGURE"
            if dialect == SqlDialect::TSql =>
        {
            StatementKind::Write
        }
        "BACKUP" | "RESTORE" if dialect == SqlDialect::TSql => StatementKind::Ddl,
        "FROM" | "SUMMARIZE" | "PIVOT" | "UNPIVOT" if dialect == SqlDialect::DuckDb => {
            StatementKind::Read
        }
        "COPY" | "EXPORT" | "IMPORT" | "INSTALL" | "LOAD" | "SET" | "RESET" | "CHECKPOINT"
        | "FORCE"
            if dialect == SqlDialect::DuckDb =>
        {
            StatementKind::Write
        }
        "LIST" | "LS" if dialect == SqlDialect::Snowflake => StatementKind::Read,
        "COPY" | "PUT" | "GET" | "REMOVE" | "RM" | "USE" | "SET" | "UNSET" | "EXECUTE"
        | "UNDROP"
            if dialect == SqlDialect::Snowflake =>
        {
            StatementKind::Write
        }
        "COMMENT" | "CLONE" if dialect == SqlDialect::Snowflake => StatementKind::Ddl,
        "UNLOAD" | "SET" | "RESET" | "EXECUTE" | "PREPARE" | "DEALLOCATE" | "MSCK"
            if dialect == SqlDialect::Athena =>
        {
            StatementKind::Write
        }
        "OPTIMIZE" if dialect == SqlDialect::Athena => StatementKind::Ddl,
        "EXEC" | "EXECUTE" | "DECLARE" | "LOCK" | "SET" | "PURGE" | "FLASHBACK"
            if dialect == SqlDialect::Oracle =>
        {
            StatementKind::Write
        }
        "COMMENT" | "AUDIT" | "NOAUDIT" if dialect == SqlDialect::Oracle => StatementKind::Ddl,
        _ => StatementKind::Unknown,
    };

    let is_destructive_ddl = matches!(
        effective_kw.as_str(),
        "DROP" | "TRUNCATE" | "ATTACH" | "DETACH"
    ) || (effective_kw == "VACUUM"
        && has_top_level_keyword(sql, effective_slice, "INTO"));
    let has_where_clause = has_top_level_keyword(sql, effective_slice, "WHERE");

    (
        kind,
        Some(effective_kw),
        has_where_clause,
        is_destructive_ddl,
    )
}

fn is_dml_write_verb(word: &str) -> bool {
    matches!(word, "INSERT" | "UPDATE" | "DELETE" | "MERGE")
}

/// Risk rank for selecting the highest-risk mutating clause across ALL CTE bodies and the
/// outer statement:
/// - `3`: unguarded `DELETE` or `UPDATE` without a top-level `WHERE` clause
/// - `2`: guarded `DELETE` or `UPDATE` with a top-level `WHERE` clause
/// - `1`: any other DML write (`INSERT`, `MERGE`, etc.)
fn cte_write_risk(sql: &str, tokens: &[&SqlToken], start: usize, end: usize, verb: &str) -> u8 {
    let slice = &tokens[start..end.min(tokens.len())];
    if matches!(verb, "DELETE" | "UPDATE") {
        if has_top_level_keyword(sql, slice, "WHERE") {
            2
        } else {
            3
        }
    } else {
        1
    }
}

fn select_highest_risk_write(
    sql: &str,
    tokens: &[&SqlToken],
    candidates: Vec<(usize, usize, String)>,
) -> Option<(usize, usize, String)> {
    let mut best: Option<(u8, usize, usize, String)> = None;
    for (start, end, verb) in candidates {
        let risk = cte_write_risk(sql, tokens, start, end, &verb);
        let replace = match best.as_ref() {
            None => true,
            Some((best_risk, _, _, _)) => risk > *best_risk,
        };
        if replace {
            best = Some((risk, start, end, verb));
        }
    }
    best.map(|(_, start, end, verb)| (start, end, verb))
}

/// For `WITH [RECURSIVE] cte [(cols)] AS [NOT] [MATERIALIZED] (...) [, ...] <main_verb>`,
/// locates the highest-risk effective verb and its token range `(start, end, verb)`.
///
/// Scans ALL CTE bodies at ANY nesting depth so multi-CTE statements such as
/// `WITH a AS (INSERT INTO log VALUES (1)), b AS (DELETE FROM users RETURNING *) SELECT * FROM a`
/// escalate to the unguarded `DELETE` (propagating `has_where_clause = false`) rather than
/// stopping at the first CTE or hiding behind a lower-risk outer verb.
fn find_cte_main_verb(sql: &str, tokens: &[&SqlToken]) -> Option<(usize, usize, String)> {
    let mut depth = 0usize;
    let mut expect_cte_body = false;
    let mut in_cte_body = false;
    let mut saw_cte_body = false;

    let mut mutating_ctes: Vec<(usize, usize, String)> = Vec::new();
    let mut active_writes: Vec<(usize, usize, String)> = Vec::new(); // (idx, start_depth, verb)

    for (idx, tok) in tokens.iter().enumerate().skip(1) {
        match tok.kind {
            SqlTokenKind::LParen => {
                if depth == 0 && expect_cte_body {
                    in_cte_body = true;
                    expect_cte_body = false;
                    active_writes.clear();
                }
                depth += 1;
            }
            SqlTokenKind::RParen => {
                while active_writes
                    .last()
                    .is_some_and(|(_, write_depth, _)| *write_depth == depth)
                {
                    if let Some((write_idx, _, write_verb)) = active_writes.pop() {
                        mutating_ctes.push((write_idx, idx, write_verb));
                    }
                }
                depth = depth.saturating_sub(1);
                if depth == 0 && in_cte_body {
                    in_cte_body = false;
                    saw_cte_body = true;
                    for (write_idx, _, write_verb) in active_writes.drain(..) {
                        mutating_ctes.push((write_idx, idx, write_verb));
                    }
                }
            }
            SqlTokenKind::Other if depth == 0 && &sql[tok.start..tok.end] == "," => {
                if saw_cte_body {
                    // Another CTE follows after `,`; do not confuse the next CTE name with a main verb.
                    saw_cte_body = false;
                    expect_cte_body = false;
                }
            }
            SqlTokenKind::Word => {
                let word = sql[tok.start..tok.end].to_ascii_uppercase();
                if depth == 0 {
                    if word == "AS" {
                        expect_cte_body = true;
                    } else if saw_cte_body
                        && matches!(
                            word.as_str(),
                            "SELECT"
                                | "INSERT"
                                | "UPDATE"
                                | "DELETE"
                                | "MERGE"
                                | "VALUES"
                                | "TABLE"
                        )
                    {
                        if is_dml_write_verb(&word) {
                            mutating_ctes.push((idx, tokens.len(), word));
                            return select_highest_risk_write(sql, tokens, mutating_ctes);
                        }
                        if !mutating_ctes.is_empty() {
                            return select_highest_risk_write(sql, tokens, mutating_ctes);
                        }
                        return Some((idx, tokens.len(), word));
                    }
                } else if in_cte_body
                    && is_dml_write_verb(&word)
                    && active_writes
                        .last()
                        .is_none_or(|(_, write_depth, _)| *write_depth < depth)
                {
                    let prev_kind = tokens.get(idx.saturating_sub(1)).map(|t| t.kind);
                    let starts_after_paren = prev_kind == Some(SqlTokenKind::LParen);
                    let starts_after_nested_cte = prev_kind == Some(SqlTokenKind::RParen)
                        && is_dml_continuation(sql, tokens, idx, &word);
                    if starts_after_paren || starts_after_nested_cte {
                        active_writes.push((idx, depth, word));
                    }
                }
            }
            _ => {}
        }
    }

    for (write_idx, _, write_verb) in active_writes {
        mutating_ctes.push((write_idx, tokens.len(), write_verb));
    }
    select_highest_risk_write(sql, tokens, mutating_ctes)
}

fn is_dml_continuation(sql: &str, tokens: &[&SqlToken], idx: usize, verb: &str) -> bool {
    let Some(next) = tokens.get(idx + 1) else {
        return false;
    };
    match verb {
        "DELETE" => {
            next.kind == SqlTokenKind::Word
                && sql[next.start..next.end].eq_ignore_ascii_case("FROM")
        }
        "INSERT" | "MERGE" => {
            next.kind == SqlTokenKind::Word
                && sql[next.start..next.end].eq_ignore_ascii_case("INTO")
        }
        "UPDATE" => matches!(
            next.kind,
            SqlTokenKind::Word | SqlTokenKind::DoubleQuotedIdent | SqlTokenKind::BacktickIdent
        ),
        _ => false,
    }
}

/// Top-level option keywords allowed between `EXPLAIN` and the inner SQL statement.
const EXPLAIN_OPTION_WORDS: &[&str] = &[
    "ANALYZE",
    "ANALYSE",
    "VERBOSE",
    "QUERY",
    "PLAN",
    "FORMAT",
    "EXTENDED",
    "PARTITIONS",
    "JSON",
    "TEXT",
    "XML",
    "YAML",
    "TREE",
    "TRADITIONAL",
    "USING",
    "TABULAR",
    "TYPE",
    "LOGICAL",
    "DISTRIBUTED",
    "VALIDATE",
    "IO",
    "FOR",
];

/// Classifies `EXPLAIN [QUERY PLAN | ANALYZE | (...)] <stmt>`.
///
/// `EXPLAIN ANALYZE` actually executes the inner statement, so we classify by its inner verb
/// and fail closed (`Unknown`) if `ANALYZE` wraps an unrecognized inner statement (such as
/// PostgreSQL `EXPLAIN ANALYZE EXECUTE ...` or `CALL ...`).
fn classify_explain(sql: &str, tokens: &[&SqlToken]) -> (usize, usize, String) {
    let mut depth = 0usize;
    let mut is_analyze = false;
    let mut skip_next_format_value = false;

    for (idx, tok) in tokens.iter().enumerate().skip(1) {
        match tok.kind {
            SqlTokenKind::LParen => depth += 1,
            SqlTokenKind::RParen => depth = depth.saturating_sub(1),
            SqlTokenKind::Operator if depth == 0 && &sql[tok.start..tok.end] == "=" => {}
            SqlTokenKind::Word => {
                let word = sql[tok.start..tok.end].to_ascii_uppercase();
                if matches!(word.as_str(), "ANALYZE" | "ANALYSE") {
                    is_analyze = true;
                    continue;
                }
                if depth > 0 {
                    continue;
                }
                if skip_next_format_value {
                    skip_next_format_value = false;
                    continue;
                }
                if word == "FORMAT" {
                    skip_next_format_value = true;
                    continue;
                }
                if EXPLAIN_OPTION_WORDS.contains(&word.as_str()) {
                    continue;
                }

                // First non-option word at depth 0 is the inner SQL statement verb.
                if is_analyze {
                    if word == "WITH" {
                        if let Some((rel_start, rel_end, verb)) =
                            find_cte_main_verb(sql, &tokens[idx..])
                        {
                            return (idx + rel_start, idx + rel_end, verb);
                        }
                        return (idx, tokens.len(), "UNKNOWN".to_string());
                    }
                    return (idx, tokens.len(), word);
                }
                return (0, tokens.len(), "EXPLAIN".to_string());
            }
            _ => {}
        }
    }

    if is_analyze {
        (0, tokens.len(), "UNKNOWN".to_string())
    } else {
        (0, tokens.len(), "EXPLAIN".to_string())
    }
}

/// Classifies `ANALYZE ...`, distinguishing MariaDB query-plan analysis (`ANALYZE SELECT ...`,
/// `ANALYZE WITH ...`, `ANALYZE DELETE/UPDATE/INSERT/REPLACE ...`, `ANALYZE FORMAT=JSON ...`)
/// from table statistics DDL (`ANALYZE TABLE ...`, `ANALYZE <ident>`, `ANALYZE VERBOSE ...`).
fn classify_analyze(
    sql: &str,
    tokens: &[&SqlToken],
    dialect: SqlDialect,
) -> (usize, usize, String) {
    let mut idx = 1usize;
    let mut saw_format = false;

    if let Some(tok) = tokens.get(idx) {
        if tok.kind == SqlTokenKind::Word && sql[tok.start..tok.end].eq_ignore_ascii_case("FORMAT")
        {
            saw_format = true;
            idx += 1;
            if let Some(eq_tok) = tokens.get(idx) {
                if eq_tok.kind == SqlTokenKind::Operator && &sql[eq_tok.start..eq_tok.end] == "=" {
                    idx += 1;
                }
            }
            if tokens
                .get(idx)
                .is_some_and(|t| t.kind == SqlTokenKind::Word)
            {
                idx += 1;
            }
        }
    }

    let Some(next) = tokens.get(idx) else {
        return (0, tokens.len(), "ANALYZE".to_string());
    };
    if next.kind != SqlTokenKind::Word {
        return (0, tokens.len(), "ANALYZE".to_string());
    }

    let word = sql[next.start..next.end].to_ascii_uppercase();
    if word == "SELECT" {
        return (idx, tokens.len(), word);
    }
    if word == "WITH" {
        if let Some((rel_start, rel_end, verb)) = find_cte_main_verb(sql, &tokens[idx..]) {
            return (idx + rel_start, idx + rel_end, verb);
        }
        return (idx, tokens.len(), "UNKNOWN".to_string());
    }
    if dialect == SqlDialect::Mysql
        && matches!(word.as_str(), "DELETE" | "UPDATE" | "INSERT" | "REPLACE")
    {
        return (idx, tokens.len(), word);
    }
    if saw_format {
        return (idx, tokens.len(), word);
    }

    (0, tokens.len(), "ANALYZE".to_string())
}

/// SQLite PRAGMA classification using an explicit read-only allowlist.
///
/// Only strictly read-only inspection PRAGMAs without `=` assignment classify as `Read`;
/// all others (including parenthesized mutators like `PRAGMA query_only(0)`,
/// `PRAGMA wal_checkpoint(TRUNCATE)`, `PRAGMA writable_schema(1)`) classify as `Write`.
fn classify_pragma(sql: &str, tokens: &[&SqlToken]) -> StatementKind {
    // Reject any top-level `=` assignment unconditionally.
    let mut depth = 0usize;
    for tok in tokens.iter().skip(1) {
        match tok.kind {
            SqlTokenKind::LParen => depth += 1,
            SqlTokenKind::RParen => depth = depth.saturating_sub(1),
            SqlTokenKind::Operator if depth == 0 && &sql[tok.start..tok.end] == "=" => {
                return StatementKind::Write;
            }
            _ => {}
        }
    }

    // Extract pragma name, supporting optional schema qualifier `PRAGMA main.table_info(...)`.
    let mut idx = 1usize;
    let Some(first_name_tok) = tokens.get(idx) else {
        return StatementKind::Write;
    };
    let mut pragma_name = extract_unquoted_ident(sql, first_name_tok);
    idx += 1;
    if let Some(dot_tok) = tokens.get(idx) {
        if dot_tok.kind == SqlTokenKind::Other && &sql[dot_tok.start..dot_tok.end] == "." {
            if let Some(second_name_tok) = tokens.get(idx + 1) {
                pragma_name = extract_unquoted_ident(sql, second_name_tok);
            } else {
                return StatementKind::Write;
            }
        }
    }

    let upper = pragma_name.to_ascii_uppercase();
    if READ_ONLY_SQLITE_PRAGMAS.contains(&upper.as_str()) {
        StatementKind::Read
    } else {
        StatementKind::Write
    }
}

fn extract_unquoted_ident(sql: &str, tok: &SqlToken) -> String {
    let raw = &sql[tok.start..tok.end];
    match tok.kind {
        SqlTokenKind::DoubleQuotedIdent if raw.len() >= 2 => {
            if raw.starts_with('[') && raw.ends_with(']') {
                raw[1..raw.len() - 1].replace("]]", "]")
            } else {
                raw[1..raw.len() - 1].replace("\"\"", "\"")
            }
        }
        SqlTokenKind::BacktickIdent if raw.len() >= 2 => raw[1..raw.len() - 1].replace("``", "`"),
        _ => raw.to_string(),
    }
}

fn has_top_level_keyword(sql: &str, tokens: &[&SqlToken], target: &str) -> bool {
    let mut depth = 0usize;
    for tok in tokens {
        match tok.kind {
            SqlTokenKind::LParen => depth += 1,
            SqlTokenKind::RParen => depth = depth.saturating_sub(1),
            SqlTokenKind::Word
                if depth == 0 && sql[tok.start..tok.end].eq_ignore_ascii_case(target) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Safely quote a SQL identifier (or dot-qualified `schema.table` name) for the target dialect.
///
/// Uses backticks for MySQL/MariaDB/TiDB, Spanner GoogleSQL, ClickHouse, and BigQuery;
/// square brackets `[...]` for T-SQL; and double-quotes for PostgreSQL, SQLite, CQL, and ANSI SQL.
/// Strips embedded NUL bytes.
pub fn quote_sql_identifier(ident: &str, dialect: SqlDialect) -> String {
    let cleaned = ident.replace('\0', "");
    let quote_segment = |segment: &str| match dialect {
        SqlDialect::Mysql
        | SqlDialect::SpannerGoogleSql
        | SqlDialect::ClickHouse
        | SqlDialect::BigQuery => format!("`{}`", segment.replace('`', "``")),
        SqlDialect::TSql => format!("[{}]", segment.replace(']', "]]")),
        SqlDialect::Postgres
        | SqlDialect::Sqlite
        | SqlDialect::Ansi
        | SqlDialect::Cql
        | SqlDialect::DuckDb
        | SqlDialect::Snowflake
        | SqlDialect::Athena
        | SqlDialect::Oracle => {
            format!("\"{}\"", segment.replace('"', "\"\""))
        }
    };

    if cleaned.contains('.') {
        cleaned
            .split('.')
            .map(quote_segment)
            .collect::<Vec<_>>()
            .join(".")
    } else {
        quote_segment(&cleaned)
    }
}

/// Format an optional string value as a dialect-safe SQL literal (or `NULL`).
///
/// Escapes `'` as `''`, escapes `\` as `\\` for dialects supporting backslash escapes
/// (MySQL/MariaDB/TiDB, Spanner GoogleSQL, ClickHouse, BigQuery), and strips embedded NUL bytes.
pub fn format_sql_literal(value: Option<&str>, dialect: SqlDialect) -> String {
    let Some(raw) = value else {
        return "NULL".to_string();
    };
    let stripped = raw.replace('\0', "");
    let escaped = if matches!(
        dialect,
        SqlDialect::Mysql
            | SqlDialect::SpannerGoogleSql
            | SqlDialect::ClickHouse
            | SqlDialect::BigQuery
            | SqlDialect::Snowflake
    ) {
        stripped.replace('\\', "\\\\").replace('\'', "''")
    } else {
        stripped.replace('\'', "''")
    };
    format!("'{escaped}'")
}

const FORMAT_UPPERCASE_KEYWORDS: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "AND",
    "OR",
    "NOT",
    "IN",
    "IS",
    "NULL",
    "TRUE",
    "FALSE",
    "AS",
    "DISTINCT",
    "ALL",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "FULL",
    "OUTER",
    "CROSS",
    "ON",
    "USING",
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
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "WITH",
    "RECURSIVE",
    "INSERT",
    "INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE",
    "MERGE",
    "RETURNING",
    "CREATE",
    "ALTER",
    "DROP",
    "TRUNCATE",
    "TABLE",
    "VIEW",
    "INDEX",
    "IF",
    "EXISTS",
    "PRIMARY",
    "KEY",
    "FOREIGN",
    "REFERENCES",
    "UNIQUE",
    "CONSTRAINT",
    "DEFAULT",
    "CHECK",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "BETWEEN",
    "LIKE",
    "ILIKE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "EXPLAIN",
    "ANALYZE",
    "PRAGMA",
    "SHOW",
    "DESCRIBE",
    "OVER",
    "PARTITION",
    "WINDOW",
];

const SPACE_BEFORE_LPAREN_KEYWORDS: &[&str] = &[
    "IN",
    "AS",
    "VALUES",
    "AND",
    "OR",
    "NOT",
    "WHERE",
    "ON",
    "HAVING",
    "SELECT",
    "FROM",
    "SET",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "USING",
    "OVER",
    "BY",
    "INTO",
    "UNION",
    "INTERSECT",
    "EXCEPT",
];

fn next_significant_word_upper(sql: &str, tokens: &[SqlToken], start: usize) -> Option<String> {
    for tok in &tokens[start..] {
        if is_trivia(tok.kind) {
            continue;
        }
        if tok.kind == SqlTokenKind::Word {
            return Some(sql[tok.start..tok.end].to_ascii_uppercase());
        }
        return None;
    }
    None
}

/// Token-based dialect-aware SQL formatter.
///
/// Preserves string literals, prefixed literals (`X'..'`, `B'..'`, `N'..'`, `E'..'`, `r'..'`,
/// `U&'..'`), numeric literals (`0x1A`, `1.5e-3`), dollar-quoted strings, quoted identifiers,
/// `:param` placeholders, `::` casts, `t.*`, and comments verbatim while uppercasing major SQL
/// keywords and placing top-level clauses on readable lines.
pub fn format_sql(sql: &str, dialect: SqlDialect) -> String {
    let tokens = lex_sql(sql, dialect);
    let mut out = String::with_capacity(sql.len() + 32);
    let mut depth = 0usize;
    let mut prev_kind: Option<SqlTokenKind> = None;
    let mut prev_end: usize = 0;
    let mut prev_word_upper = String::new();
    let mut prev_other = String::new();

    for (idx, tok) in tokens.iter().enumerate() {
        if tok.kind == SqlTokenKind::Whitespace {
            continue;
        }
        let raw = &sql[tok.start..tok.end];

        match tok.kind {
            SqlTokenKind::LineComment => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push(' ');
                }
                out.push_str(raw.trim_end_matches('\r'));
                out.push('\n');
                prev_kind = Some(tok.kind);
                prev_end = tok.end;
                continue;
            }
            SqlTokenKind::BlockComment
            | SqlTokenKind::ConditionalCommentOpen
            | SqlTokenKind::ConditionalCommentClose => {
                if !out.is_empty() && !out.ends_with('\n') && !out.ends_with('(') {
                    out.push(' ');
                }
                out.push_str(raw);
                prev_kind = Some(tok.kind);
                prev_end = tok.end;
                continue;
            }
            SqlTokenKind::Semicolon => {
                out.push(';');
                out.push('\n');
                depth = 0;
                prev_kind = Some(tok.kind);
                prev_end = tok.end;
                prev_word_upper.clear();
                prev_other.clear();
                continue;
            }
            SqlTokenKind::LParen => {
                let needs_space = match prev_kind {
                    None
                    | Some(
                        SqlTokenKind::LParen | SqlTokenKind::Semicolon | SqlTokenKind::LineComment,
                    ) => false,
                    // Keep function calls like `COUNT(`, `LEFT(`, `RIGHT(` compact; add space after clause keywords.
                    Some(SqlTokenKind::Word) => {
                        SPACE_BEFORE_LPAREN_KEYWORDS.contains(&prev_word_upper.as_str())
                    }
                    Some(SqlTokenKind::Other) if prev_other == "." => false,
                    _ => true,
                };
                if needs_space && !out.ends_with('\n') && !out.ends_with(' ') {
                    out.push(' ');
                }
                out.push('(');
                depth += 1;
                prev_kind = Some(tok.kind);
                prev_end = tok.end;
                prev_word_upper.clear();
                prev_other.clear();
                continue;
            }
            SqlTokenKind::RParen => {
                depth = depth.saturating_sub(1);
                out.push(')');
                prev_kind = Some(tok.kind);
                prev_end = tok.end;
                prev_word_upper.clear();
                prev_other.clear();
                continue;
            }
            SqlTokenKind::Operator => {
                let glued_operator =
                    prev_kind == Some(SqlTokenKind::Operator) && tok.start == prev_end;
                let glued_assign = raw == "="
                    && prev_kind == Some(SqlTokenKind::Other)
                    && prev_other == ":"
                    && tok.start == prev_end;
                let glued_dot_star =
                    raw == "*" && prev_kind == Some(SqlTokenKind::Other) && prev_other == ".";
                if !glued_operator
                    && !glued_assign
                    && !glued_dot_star
                    && !out.is_empty()
                    && !out.ends_with('\n')
                    && !out.ends_with(' ')
                    && !out.ends_with('(')
                {
                    out.push(' ');
                }
                out.push_str(raw);
                prev_kind = Some(tok.kind);
                prev_end = tok.end;
                prev_word_upper.clear();
                prev_other.clear();
                continue;
            }
            SqlTokenKind::Word => {
                let upper = raw.to_ascii_uppercase();
                let is_kw = FORMAT_UPPERCASE_KEYWORDS.contains(&upper.as_str());
                let rendered = if is_kw { upper.as_str() } else { raw };

                let is_clause_newline = depth == 0
                    && !out.is_empty()
                    && !out.ends_with('\n')
                    && match upper.as_str() {
                        "FROM" => prev_word_upper != "DELETE",
                        "WHERE" | "GROUP" | "HAVING" | "ORDER" | "LIMIT" | "OFFSET" | "UNION"
                        | "INTERSECT" | "EXCEPT" | "SET" | "VALUES" | "RETURNING" | "SELECT" => {
                            prev_word_upper != "EXPLAIN"
                                && prev_word_upper != "ANALYZE"
                                && prev_word_upper != "UNION"
                                && prev_word_upper != "ALL"
                        }
                        "INNER" | "LEFT" | "RIGHT" | "FULL" | "CROSS" => matches!(
                            next_significant_word_upper(sql, &tokens, idx + 1).as_deref(),
                            Some("JOIN" | "OUTER")
                        ),
                        "JOIN" => !matches!(
                            prev_word_upper.as_str(),
                            "INNER" | "LEFT" | "RIGHT" | "FULL" | "OUTER" | "CROSS"
                        ),
                        _ => false,
                    };

                let is_indented_logic = depth == 0
                    && !out.is_empty()
                    && !out.ends_with('\n')
                    && matches!(upper.as_str(), "AND" | "OR");

                let glued_after_punct = prev_kind == Some(SqlTokenKind::Other)
                    && (prev_other == "."
                        || (prev_other == ":" && tok.start == prev_end)
                        || (prev_other == "{" && tok.start == prev_end));

                if is_clause_newline {
                    out.push('\n');
                } else if is_indented_logic {
                    out.push_str("\n  ");
                } else if !out.is_empty()
                    && !out.ends_with('\n')
                    && !out.ends_with(' ')
                    && !out.ends_with('(')
                    && !glued_after_punct
                {
                    out.push(' ');
                }

                out.push_str(rendered);
                prev_kind = Some(tok.kind);
                prev_end = tok.end;
                prev_word_upper = upper;
                prev_other.clear();
                continue;
            }
            SqlTokenKind::Other => {
                if raw == "," {
                    out.push(',');
                } else if raw == "." {
                    out.push('.');
                } else if raw == ":" {
                    let prev_is_adj_colon = prev_kind == Some(SqlTokenKind::Other)
                        && prev_other == ":"
                        && tok.start == prev_end;
                    let next_is_adj_colon = tokens.get(idx + 1).is_some_and(|next| {
                        next.kind == SqlTokenKind::Other
                            && &sql[next.start..next.end] == ":"
                            && next.start == tok.end
                    });
                    // Glue PostgreSQL `::` cast without leading space; space single `:param` / `:=`.
                    let is_cast_colon = prev_is_adj_colon || next_is_adj_colon;
                    if !is_cast_colon
                        && !out.is_empty()
                        && !out.ends_with('\n')
                        && !out.ends_with(' ')
                        && !out.ends_with('(')
                    {
                        out.push(' ');
                    }
                    out.push(':');
                } else if raw == "}" {
                    out.push('}');
                } else {
                    let glued = prev_kind == Some(SqlTokenKind::Other)
                        && prev_other != ","
                        && tok.start == prev_end;
                    if !glued
                        && !out.is_empty()
                        && !out.ends_with('\n')
                        && !out.ends_with(' ')
                        && !out.ends_with('(')
                        && !(prev_kind == Some(SqlTokenKind::Other)
                            && matches!(prev_other.as_str(), "." | ":" | "{"))
                    {
                        out.push(' ');
                    }
                    out.push_str(raw);
                }
                prev_kind = Some(tok.kind);
                prev_end = tok.end;
                prev_word_upper.clear();
                prev_other = raw.to_string();
                continue;
            }
            SqlTokenKind::Number
            | SqlTokenKind::SingleQuotedString
            | SqlTokenKind::DoubleQuotedIdent
            | SqlTokenKind::BacktickIdent
            | SqlTokenKind::DollarQuotedString => {
                let glued_after_punct = prev_kind == Some(SqlTokenKind::Other)
                    && matches!(prev_other.as_str(), "." | ":")
                    && (prev_other == "." || tok.start == prev_end);
                if !out.is_empty()
                    && !out.ends_with('\n')
                    && !out.ends_with(' ')
                    && !out.ends_with('(')
                    && !glued_after_punct
                {
                    out.push(' ');
                }
                out.push_str(raw);
                prev_kind = Some(tok.kind);
                prev_end = tok.end;
                prev_word_upper.clear();
                prev_other.clear();
                continue;
            }
            SqlTokenKind::Whitespace => {}
        }
    }

    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mysql_double_dash_requires_trailing_whitespace_or_control() {
        // MySQL: `SELECT 1--1` is arithmetic (`1 - (-1)`), NOT a comment.
        let mysql_tokens = lex_sql("SELECT 1--1", SqlDialect::Mysql);
        assert!(
            !mysql_tokens
                .iter()
                .any(|t| t.kind == SqlTokenKind::LineComment),
            "MySQL must not treat `--1` as a line comment: {mysql_tokens:?}"
        );
        let ops: Vec<&str> = mysql_tokens
            .iter()
            .filter(|t| t.kind == SqlTokenKind::Operator)
            .map(|t| &"SELECT 1--1"[t.start..t.end])
            .collect();
        assert_eq!(ops, vec!["-", "-"]);

        // Security check: `; DROP TABLE users` after `1--1` must split into a second DDL statement in MySQL!
        let stmts = split_statements("SELECT 1--1; DROP TABLE users;", SqlDialect::Mysql);
        assert_eq!(stmts.len(), 2);
        assert_eq!(stmts[0].kind, StatementKind::Read);
        assert_eq!(stmts[1].kind, StatementKind::Ddl);

        // MySQL: `-- ` (space), `--\t`, `--\n`, and trailing `--` at EOF ARE line comments.
        for sql in [
            "SELECT 1 -- comment",
            "SELECT 1--\tcomment",
            "SELECT 1--\nSELECT 2",
            "SELECT 1--",
        ] {
            let toks = lex_sql(sql, SqlDialect::Mysql);
            assert!(
                toks.iter().any(|t| t.kind == SqlTokenKind::LineComment),
                "expected LineComment in MySQL for `{sql}`"
            );
        }

        // PostgreSQL: `--1` IS a line comment per SQL standard.
        let pg_tokens = lex_sql("SELECT 1--1", SqlDialect::Postgres);
        assert!(
            pg_tokens
                .iter()
                .any(|t| t.kind == SqlTokenKind::LineComment),
            "PostgreSQL must treat `--1` as a line comment"
        );
        let pg_stmts = split_statements("SELECT 1--1; DROP TABLE users;", SqlDialect::Postgres);
        assert_eq!(pg_stmts.len(), 1);
        assert_eq!(pg_stmts[0].kind, StatementKind::Read);
    }
}
