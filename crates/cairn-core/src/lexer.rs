//! State-machine SQL lexer supporting quotes, comments, nested block comments,
//! dollar-quoted strings (`$$...$$` / `$tag$...$tag$`), statement splitting,
//! and statement safety classification.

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

/// Lex `sql` into tokens using dialect-aware rules.
pub fn lex_sql(sql: &str, dialect: SqlDialect) -> Vec<SqlToken> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0usize;

    let mysql_hash_comment = matches!(dialect, SqlDialect::Mysql);
    let mysql_backslash_escape = matches!(dialect, SqlDialect::Mysql);
    let dollar_quotes_enabled = matches!(dialect, SqlDialect::Postgres | SqlDialect::Ansi);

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

        // 2. Line comment `-- ...`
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

        // 3. MySQL `# ...` line comment
        if mysql_hash_comment && b == b'#' {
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

        // 4. Nested block comment `/* ... /* ... */ ... */`
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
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

        // 5. Single-quoted string literal `'...'`
        if b == b'\'' {
            i += 1;
            while i < len {
                if mysql_backslash_escape && bytes[i] == b'\\' && i + 1 < len {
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

        // 6. Double-quoted identifier `"..."`
        if b == b'"' {
            i += 1;
            while i < len {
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

        // 7. Backtick-quoted identifier `` `...` ``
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

        // 8. PostgreSQL dollar-quoted string `$$...$$` or `$tag$...$tag$`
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

        // 9. Structural delimiters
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

        // 10. Operators (`=`, `!=`, `<>`, etc.)
        if matches!(b, b'=' | b'<' | b'>' | b'!' | b'+' | b'-' | b'*' | b'/') {
            i += 1;
            tokens.push(SqlToken {
                kind: SqlTokenKind::Operator,
                start,
                end: i,
            });
            continue;
        }

        // 11. Word / keyword / unquoted identifier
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

        // 12. Any other character (advance by UTF-8 char length)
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
    let Some(first) = tokens.first() else {
        return (StatementKind::Unknown, None, false, false);
    };
    if first.kind != SqlTokenKind::Word {
        return (StatementKind::Unknown, None, false, false);
    }

    let first_kw = sql[first.start..first.end].to_ascii_uppercase();

    // Resolve main verb if statement starts with `WITH [RECURSIVE] ...`
    let (effective_idx, effective_kw) = if first_kw == "WITH" {
        find_cte_main_verb(sql, tokens).unwrap_or((0usize, first_kw.clone()))
    } else if first_kw == "EXPLAIN" {
        classify_explain(sql, tokens)
    } else {
        (0usize, first_kw.clone())
    };

    let kind = match effective_kw.as_str() {
        "SELECT" | "SHOW" | "DESCRIBE" | "DESC" | "VALUES" | "TABLE" => StatementKind::Read,
        "EXPLAIN" => StatementKind::Read,
        "PRAGMA" => classify_pragma(sql, &tokens[effective_idx..]),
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
    let has_where_clause = has_top_level_keyword(sql, &tokens[effective_idx..], "WHERE");

    (
        kind,
        Some(effective_kw),
        has_where_clause,
        is_destructive_ddl,
    )
}

/// For `WITH [RECURSIVE] cte AS (...) [, cte2 AS (...)] <main_verb>`, locates the main verb at depth 0.
fn find_cte_main_verb(sql: &str, tokens: &[&SqlToken]) -> Option<(usize, String)> {
    let mut depth = 0usize;
    let mut saw_cte_body = false;

    for (idx, tok) in tokens.iter().enumerate().skip(1) {
        match tok.kind {
            SqlTokenKind::LParen => depth += 1,
            SqlTokenKind::RParen => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    saw_cte_body = true;
                }
            }
            SqlTokenKind::Word if depth == 0 && saw_cte_body => {
                let word = sql[tok.start..tok.end].to_ascii_uppercase();
                if matches!(
                    word.as_str(),
                    "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "VALUES"
                ) {
                    return Some((idx, word));
                }
            }
            _ => {}
        }
    }
    None
}

/// Classifies `EXPLAIN [QUERY PLAN | ANALYZE | (...)] <stmt>`.
/// `EXPLAIN ANALYZE` actually executes the inner statement, so we classify by its inner verb!
fn classify_explain(sql: &str, tokens: &[&SqlToken]) -> (usize, String) {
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
                            if let Some((rel_idx, verb)) = find_cte_main_verb(sql, &tokens[idx..]) {
                                return (idx + rel_idx, verb);
                            }
                        }
                        return (idx, word);
                    }
                    return (0, "EXPLAIN".to_string());
                }
            }
            _ => {}
        }
    }

    (0, "EXPLAIN".to_string())
}

/// SQLite `PRAGMA name = value` mutates session/DB state (`Write`); read-only inspection pragmas (`PRAGMA table_info(t)`) are `Read`.
fn classify_pragma(sql: &str, tokens: &[&SqlToken]) -> StatementKind {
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
    StatementKind::Read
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
