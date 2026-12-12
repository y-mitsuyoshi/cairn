//! State-machine SQL lexer supporting quotes, comments, dialect-gated nested block comments,
//! MySQL conditional comments, dollar-quoted strings (`$$...$$` / `$tag$...$tag$`),
//! statement splitting, statement safety classification, identifier quoting, literal escaping,
//! and token-based SQL formatting.

use serde::{Deserialize, Serialize};

use crate::driver::SqlDialect;

/// Token types emitted by the SQL lexical analyzer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlTokenKind {
    Word,
    SingleQuotedString,
    DoubleQuotedIdent,
    BacktickIdent,
    DollarQuotedString,
    LineComment,
    BlockComment,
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
];

/// Lex `sql` into tokens using dialect-aware rules.
pub fn lex_sql(sql: &str, dialect: SqlDialect) -> Vec<SqlToken> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0usize;

    let hash_line_comment = matches!(dialect, SqlDialect::Mysql | SqlDialect::SpannerGoogleSql);
    let backslash_escape = matches!(dialect, SqlDialect::Mysql | SqlDialect::SpannerGoogleSql);
    let nested_block_comments = matches!(dialect, SqlDialect::Postgres | SqlDialect::Ansi);
    let mysql_conditional_comment = matches!(dialect, SqlDialect::Mysql);
    let dollar_quotes_enabled = matches!(dialect, SqlDialect::Postgres | SqlDialect::Ansi);
    let postgres_escape_strings = matches!(dialect, SqlDialect::Postgres);
    let spanner_triple_quotes = matches!(dialect, SqlDialect::SpannerGoogleSql);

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
                kind: SqlTokenKind::BlockComment,
                start,
                end: i,
            });
            continue;
        }

        // 3. Line comment `-- ...`
        if b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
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

        // 4. MySQL / Spanner GoogleSQL `# ...` line comment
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

        // 5. Block comment `/* ... */` (nested ONLY for Postgres/Ansi; MySQL `/*!...*/` executes inner SQL)
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            if mysql_conditional_comment
                && !in_mysql_cond_comment
                && i + 2 < len
                && bytes[i + 2] == b'!'
            {
                // MySQL conditional execution comment `/*!` or `/*!50000`: emit opening marker
                // as trivia and lex inner contents as real executable SQL tokens.
                i += 3;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                in_mysql_cond_comment = true;
                tokens.push(SqlToken {
                    kind: SqlTokenKind::BlockComment,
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

        // 6. PostgreSQL escape string literal `E'...'` / `e'...'`
        if postgres_escape_strings
            && (b == b'e' || b == b'E')
            && i + 1 < len
            && bytes[i + 1] == b'\''
        {
            i += 2;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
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

        // 7. Spanner GoogleSQL triple-quoted strings `'''...'''` and `"""..."""`
        if spanner_triple_quotes
            && (b == b'\'' || b == b'"')
            && i + 2 < len
            && bytes[i + 1] == b
            && bytes[i + 2] == b
        {
            let quote = b;
            i += 3;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote
                    && i + 2 < len
                    && bytes[i + 1] == quote
                    && bytes[i + 2] == quote
                {
                    i += 3;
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

        // 8. Single-quoted string literal `'...'`
        if b == b'\'' {
            i += 1;
            while i < len {
                if backslash_escape && bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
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

        // 9. Double-quoted identifier / string `"..."`
        if b == b'"' {
            i += 1;
            while i < len {
                if backslash_escape && bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    if i + 1 < len && bytes[i + 1] == b'"' {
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

        // 10. Backtick-quoted identifier `` `...` ``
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

        // 11. PostgreSQL dollar-quoted string `$$...$$` or `$tag$...$tag$`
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

        // 12. Structural delimiters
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

        // 13. Operators (`=`, `!=`, `<>`, etc.)
        if matches!(b, b'=' | b'<' | b'>' | b'!' | b'+' | b'-' | b'*' | b'/') {
            i += 1;
            tokens.push(SqlToken {
                kind: SqlTokenKind::Operator,
                start,
                end: i,
            });
            continue;
        }

        // 14. Word / keyword / unquoted identifier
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

        // 15. Any other character (advance by UTF-8 char length)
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
    let tokens = lex_sql(sql, dialect);
    let mut statements = Vec::new();
    let mut seg_start_tok = 0usize;

    for (idx, tok) in tokens.iter().enumerate() {
        if tok.kind == SqlTokenKind::Semicolon {
            if let Some(stmt) = build_statement(sql, &tokens[seg_start_tok..idx]) {
                statements.push(stmt);
            }
            seg_start_tok = idx + 1;
        }
    }

    if seg_start_tok < tokens.len() {
        if let Some(stmt) = build_statement(sql, &tokens[seg_start_tok..]) {
            statements.push(stmt);
        }
    }

    statements
}

fn is_trivia(kind: SqlTokenKind) -> bool {
    matches!(
        kind,
        SqlTokenKind::Whitespace | SqlTokenKind::LineComment | SqlTokenKind::BlockComment
    )
}

fn build_statement(sql: &str, slice: &[SqlToken]) -> Option<SqlStatement> {
    let first_non_trivia = slice.iter().position(|t| !is_trivia(t.kind))?;
    let last_non_trivia = slice.iter().rposition(|t| !is_trivia(t.kind))?;

    let start_byte = slice[first_non_trivia].start;
    let end_byte = slice[last_non_trivia].end;
    let raw_slice = sql[start_byte..end_byte].to_string();

    let significant: Vec<&SqlToken> = slice[first_non_trivia..=last_non_trivia]
        .iter()
        .filter(|t| !is_trivia(t.kind))
        .collect();

    let (kind, first_keyword, has_where_clause, is_destructive_ddl) =
        classify_statement(sql, &significant);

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

    // Resolve main verb if statement starts with `WITH [RECURSIVE] ...` or `EXPLAIN ...`.
    let (effective_start, effective_end, effective_kw) = if first_kw == "WITH" {
        find_cte_main_verb(sql, tail).unwrap_or((0usize, tail.len(), first_kw.clone()))
    } else if first_kw == "EXPLAIN" {
        classify_explain(sql, tail)
    } else {
        (0usize, tail.len(), first_kw.clone())
    };

    let effective_slice = &tail[effective_start..effective_end.min(tail.len())];

    let kind = match effective_kw.as_str() {
        "SELECT" | "SHOW" | "DESCRIBE" | "DESC" | "VALUES" | "TABLE" => StatementKind::Read,
        "EXPLAIN" => StatementKind::Read,
        "PRAGMA" => classify_pragma(sql, effective_slice),
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "REPLACE" | "UPSERT" | "CALL" | "DO" => {
            StatementKind::Write
        }
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "RENAME" | "GRANT" | "REVOKE" | "VACUUM"
        | "REINDEX" | "ANALYZE" | "ATTACH" | "DETACH" => StatementKind::Ddl,
        "BEGIN" | "START" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "RELEASE" | "END" => {
            StatementKind::Transaction
        }
        _ => StatementKind::Unknown,
    };

    let is_destructive_ddl = matches!(effective_kw.as_str(), "DROP" | "TRUNCATE");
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

/// For `WITH [RECURSIVE] cte [(cols)] AS [NOT] [MATERIALIZED] (...) [, ...] <main_verb>`,
/// locates the effective verb and its token range `(start, end, verb)`.
///
/// If any CTE body contains a PostgreSQL data-modifying statement (`INSERT`/`UPDATE`/`DELETE`/`MERGE`)
/// while the outer query is `SELECT`/`VALUES`/`TABLE`, the statement is classified by the
/// data-modifying CTE verb so Read-Only and Production safety guards cannot be bypassed.
fn find_cte_main_verb(sql: &str, tokens: &[&SqlToken]) -> Option<(usize, usize, String)> {
    let mut depth = 0usize;
    let mut expect_cte_body = false;
    let mut in_cte_body = false;
    let mut saw_cte_body = false;

    let mut mutating_cte: Option<(usize, usize, String)> = None;
    let mut current_cte_write: Option<(usize, String)> = None;

    for (idx, tok) in tokens.iter().enumerate().skip(1) {
        match tok.kind {
            SqlTokenKind::LParen => {
                if depth == 0 && expect_cte_body {
                    in_cte_body = true;
                    expect_cte_body = false;
                    current_cte_write = None;
                }
                depth += 1;
            }
            SqlTokenKind::RParen => {
                depth = depth.saturating_sub(1);
                if depth == 0 && in_cte_body {
                    in_cte_body = false;
                    saw_cte_body = true;
                    if let Some((write_idx, write_verb)) = current_cte_write.take() {
                        if mutating_cte.is_none() {
                            mutating_cte = Some((write_idx, idx, write_verb));
                        }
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
                            return Some((idx, tokens.len(), word));
                        }
                        if let Some(cte_write) = mutating_cte {
                            return Some(cte_write);
                        }
                        return Some((idx, tokens.len(), word));
                    }
                } else if in_cte_body
                    && depth == 1
                    && current_cte_write.is_none()
                    && is_dml_write_verb(&word)
                {
                    current_cte_write = Some((idx, word));
                }
            }
            _ => {}
        }
    }

    mutating_cte
}

/// Classifies `EXPLAIN [QUERY PLAN | ANALYZE | (...)] <stmt>`.
/// `EXPLAIN ANALYZE` actually executes the inner statement, so we classify by its inner verb!
fn classify_explain(sql: &str, tokens: &[&SqlToken]) -> (usize, usize, String) {
    let mut depth = 0usize;
    let mut is_analyze = false;

    for (idx, tok) in tokens.iter().enumerate().skip(1) {
        match tok.kind {
            SqlTokenKind::LParen => depth += 1,
            SqlTokenKind::RParen => depth = depth.saturating_sub(1),
            SqlTokenKind::Word => {
                let word = sql[tok.start..tok.end].to_ascii_uppercase();
                if word == "ANALYZE" {
                    is_analyze = true;
                    continue;
                }
                if depth == 0
                    && matches!(
                        word.as_str(),
                        "SELECT"
                            | "INSERT"
                            | "UPDATE"
                            | "DELETE"
                            | "MERGE"
                            | "CREATE"
                            | "DROP"
                            | "ALTER"
                            | "TRUNCATE"
                            | "WITH"
                    )
                {
                    if is_analyze {
                        if word == "WITH" {
                            if let Some((rel_start, rel_end, verb)) =
                                find_cte_main_verb(sql, &tokens[idx..])
                            {
                                return (idx + rel_start, idx + rel_end, verb);
                            }
                        }
                        return (idx, tokens.len(), word);
                    }
                    return (0, tokens.len(), "EXPLAIN".to_string());
                }
            }
            _ => {}
        }
    }

    (0, tokens.len(), "EXPLAIN".to_string())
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
            raw[1..raw.len() - 1].replace("\"\"", "\"")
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
/// Uses backticks for MySQL/MariaDB/TiDB and Spanner GoogleSQL, and double-quotes for
/// PostgreSQL, SQLite, and ANSI SQL. Strips embedded NUL bytes.
pub fn quote_sql_identifier(ident: &str, dialect: SqlDialect) -> String {
    let cleaned = ident.replace('\0', "");
    let use_backtick = matches!(dialect, SqlDialect::Mysql | SqlDialect::SpannerGoogleSql);
    let quote_segment = |segment: &str| {
        if use_backtick {
            format!("`{}`", segment.replace('`', "``"))
        } else {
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
/// Escapes `'` as `''`, escapes `\` as `\\` for MySQL/MariaDB/TiDB and Spanner GoogleSQL
/// (preventing backslash-escape SQL injection), and strips embedded NUL bytes.
pub fn format_sql_literal(value: Option<&str>, dialect: SqlDialect) -> String {
    let Some(raw) = value else {
        return "NULL".to_string();
    };
    let stripped = raw.replace('\0', "");
    let escaped = if matches!(dialect, SqlDialect::Mysql | SqlDialect::SpannerGoogleSql) {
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

/// Token-based dialect-aware SQL formatter.
///
/// Preserves string literals, dollar-quoted strings, quoted identifiers, and comments verbatim
/// while uppercasing major SQL keywords and placing top-level clauses on readable lines.
pub fn format_sql(sql: &str, dialect: SqlDialect) -> String {
    let tokens = lex_sql(sql, dialect);
    let mut out = String::with_capacity(sql.len() + 32);
    let mut depth = 0usize;
    let mut prev_kind: Option<SqlTokenKind> = None;
    let mut prev_end: usize = 0;
    let mut prev_word_upper = String::new();
    let mut prev_other = String::new();

    for tok in &tokens {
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
            SqlTokenKind::BlockComment => {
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
                    // Keep function calls like `COUNT(` compact; add space after SQL keywords.
                    Some(SqlTokenKind::Word) => {
                        FORMAT_UPPERCASE_KEYWORDS.contains(&prev_word_upper.as_str())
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
                let glued = prev_kind == Some(SqlTokenKind::Operator) && tok.start == prev_end;
                if !glued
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
                        "INNER" | "LEFT" | "RIGHT" | "FULL" | "CROSS" => true,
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

                if is_clause_newline {
                    out.push('\n');
                } else if is_indented_logic {
                    out.push_str("\n  ");
                } else if !out.is_empty()
                    && !out.ends_with('\n')
                    && !out.ends_with(' ')
                    && !out.ends_with('(')
                    && !(prev_kind == Some(SqlTokenKind::Other)
                        && matches!(prev_other.as_str(), "." | ":"))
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
                    let glued = prev_kind == Some(SqlTokenKind::Other)
                        && prev_other == ":"
                        && tok.start == prev_end;
                    if !glued
                        && prev_kind != Some(SqlTokenKind::Word)
                        && prev_kind != Some(SqlTokenKind::RParen)
                        && !out.is_empty()
                        && !out.ends_with('\n')
                        && !out.ends_with(' ')
                        && !out.ends_with('(')
                    {
                        out.push(' ');
                    }
                    out.push(':');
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
                            && matches!(prev_other.as_str(), "." | ":"))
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
            SqlTokenKind::SingleQuotedString
            | SqlTokenKind::DoubleQuotedIdent
            | SqlTokenKind::BacktickIdent
            | SqlTokenKind::DollarQuotedString => {
                if !out.is_empty()
                    && !out.ends_with('\n')
                    && !out.ends_with(' ')
                    && !out.ends_with('(')
                    && !(prev_kind == Some(SqlTokenKind::Other) && prev_other == ".")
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
