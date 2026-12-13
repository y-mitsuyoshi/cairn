//! Lexer-safe SQL parameter extraction and dialect-aware binding (`:param` and `{{var}}`).
//!
//! Built directly on `lex_sql`, so placeholders inside single-quoted strings, dollar-quoted
//! strings, quoted identifiers, and line/block comments are NEVER touched, PostgreSQL `::`
//! type casts and `:=` assignments are ignored, and bound values are escaped through
//! `format_sql_literal` / `quote_sql_identifier` without a second substitution pass.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::driver::SqlDialect;
use crate::error::{CairnError, CairnResult};
use crate::lexer::{format_sql_literal, lex_sql, quote_sql_identifier, SqlToken, SqlTokenKind};

/// Syntax style of a discovered query parameter placeholder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamStyle {
    Colon,
    Mustache,
}

/// Metadata describing a unique parameter placeholder found in a SQL statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryParamSpec {
    pub name: String,
    pub style: ParamStyle,
    pub occurrences: usize,
}

/// Typed value bound into a SQL placeholder prior to policy evaluation and execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ParamBindValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Identifier(String),
}

struct PlaceholderSpan {
    start: usize,
    end: usize,
    name: String,
    style: ParamStyle,
}

fn find_placeholder_spans(sql: &str, dialect: SqlDialect) -> Vec<PlaceholderSpan> {
    let tokens = lex_sql(sql, dialect);
    let len = tokens.len();
    let mut spans = Vec::new();
    let mut i = 0usize;

    while i < len {
        let tok = &tokens[i];
        if tok.kind == SqlTokenKind::Other {
            let raw = &sql[tok.start..tok.end];

            // 1. `:param_name` (strictly ignoring PostgreSQL `::` cast, `:=` assignment,
            //    and array slices like `arr[1:n]` / `arr[lo:hi]` where `:` immediately follows
            //    a Word, Number, `]`, or `)`).
            if raw == ":" {
                let prev_blocks_param = if i > 0 {
                    let prev = &tokens[i - 1];
                    prev.end == tok.start
                        && (matches!(
                            prev.kind,
                            SqlTokenKind::Word | SqlTokenKind::Number | SqlTokenKind::RParen
                        ) || (prev.kind == SqlTokenKind::Other
                            && matches!(&sql[prev.start..prev.end], ":" | "]")))
                } else {
                    false
                };

                if !prev_blocks_param {
                    if let Some(next) = tokens.get(i + 1) {
                        if next.kind == SqlTokenKind::Word && next.start == tok.end {
                            spans.push(PlaceholderSpan {
                                start: tok.start,
                                end: next.end,
                                name: sql[next.start..next.end].to_string(),
                                style: ParamStyle::Colon,
                            });
                            i += 2;
                            continue;
                        }
                    }
                }
            }

            // 2. `{{var_name}}` (allowing optional spaces inside braces)
            if raw == "{" {
                if let Some((end_idx, span)) = match_mustache_placeholder(sql, &tokens, i) {
                    spans.push(span);
                    i = end_idx;
                    continue;
                }
            }
        }
        i += 1;
    }

    spans
}

fn match_mustache_placeholder(
    sql: &str,
    tokens: &[SqlToken],
    start_idx: usize,
) -> Option<(usize, PlaceholderSpan)> {
    let open1 = tokens.get(start_idx)?;
    let open2 = tokens.get(start_idx + 1)?;
    if open2.kind != SqlTokenKind::Other
        || &sql[open2.start..open2.end] != "{"
        || open2.start != open1.end
    {
        return None;
    }

    let mut scan = start_idx + 2;
    while scan < tokens.len() && tokens[scan].kind == SqlTokenKind::Whitespace {
        scan += 1;
    }
    let word = tokens.get(scan)?;
    if word.kind != SqlTokenKind::Word {
        return None;
    }
    let name = sql[word.start..word.end].to_string();
    scan += 1;

    while scan < tokens.len() && tokens[scan].kind == SqlTokenKind::Whitespace {
        scan += 1;
    }
    let close1 = tokens.get(scan)?;
    let close2 = tokens.get(scan + 1)?;
    if close1.kind != SqlTokenKind::Other
        || close2.kind != SqlTokenKind::Other
        || &sql[close1.start..close1.end] != "}"
        || &sql[close2.start..close2.end] != "}"
        || close2.start != close1.end
    {
        return None;
    }

    Some((
        scan + 2,
        PlaceholderSpan {
            start: open1.start,
            end: close2.end,
            name,
            style: ParamStyle::Mustache,
        },
    ))
}

/// Extract unique parameter placeholders (`:param` and `{{var}}`) in first-appearance order,
/// ignoring strings, quoted identifiers, dollar-quoted strings, comments, `::` casts, and `:=`.
pub fn extract_query_params(sql: &str, dialect: SqlDialect) -> Vec<QueryParamSpec> {
    let spans = find_placeholder_spans(sql, dialect);
    let mut specs: Vec<QueryParamSpec> = Vec::new();
    let mut index_by_name: HashMap<String, usize> = HashMap::new();

    for span in spans {
        if let Some(&idx) = index_by_name.get(&span.name) {
            specs[idx].occurrences += 1;
        } else {
            let idx = specs.len();
            index_by_name.insert(span.name.clone(), idx);
            specs.push(QueryParamSpec {
                name: span.name,
                style: span.style,
                occurrences: 1,
            });
        }
    }

    specs
}

fn format_bound_value(value: &ParamBindValue, dialect: SqlDialect) -> CairnResult<String> {
    match value {
        ParamBindValue::Null => Ok("NULL".to_string()),
        ParamBindValue::Bool(b) => Ok(if dialect == SqlDialect::TSql {
            if *b {
                "1".to_string()
            } else {
                "0".to_string()
            }
        } else if *b {
            "TRUE".to_string()
        } else {
            "FALSE".to_string()
        }),
        ParamBindValue::Int(v) => Ok(v.to_string()),
        ParamBindValue::Float(v) => {
            if !v.is_finite() {
                return Err(CairnError::invalid_input(
                    "query parameter float value must be finite (not NaN or Infinity)",
                ));
            }
            Ok(v.to_string())
        }
        ParamBindValue::String(s) => Ok(format_sql_literal(Some(s), dialect)),
        ParamBindValue::Identifier(ident) => {
            let trimmed = ident.trim();
            if trimmed.is_empty() {
                return Err(CairnError::invalid_input(
                    "identifier query parameter must not be empty",
                ));
            }
            Ok(quote_sql_identifier(trimmed, dialect))
        }
    }
}

/// Bind typed parameter values into `sql` in a single non-recursive pass using dialect-safe
/// escaping (`format_sql_literal` / `quote_sql_identifier`).
///
/// Returns `CairnError::InvalidInput` if any referenced parameter is missing from `values`
/// or if a float parameter is non-finite.
pub fn bind_query_params(
    sql: &str,
    dialect: SqlDialect,
    values: &HashMap<String, ParamBindValue>,
) -> CairnResult<String> {
    let spans = find_placeholder_spans(sql, dialect);
    if spans.is_empty() {
        return Ok(sql.to_string());
    }

    let mut out = String::with_capacity(sql.len() + spans.len() * 16);
    let mut cursor = 0usize;

    for span in spans {
        let bound = values.get(&span.name).ok_or_else(|| {
            CairnError::invalid_input(format!("missing value for query parameter `{}`", span.name))
        })?;
        let rendered = format_bound_value(bound, dialect)?;
        out.push_str(&sql[cursor..span.start]);
        out.push_str(&rendered);
        cursor = span.end;
    }
    out.push_str(&sql[cursor..]);
    Ok(out)
}
