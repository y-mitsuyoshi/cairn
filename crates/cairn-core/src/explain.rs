//! Unified structured `EXPLAIN` query plan representation and pure-Rust parsers for
//! PostgreSQL (`EXPLAIN (FORMAT JSON)`), MySQL/MariaDB/TiDB (`EXPLAIN FORMAT=JSON`),
//! SQLite (`EXPLAIN QUERY PLAN`), and Cloud Spanner (`queryPlan.planNodes`).

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::driver::{EngineId, SqlDialect};
use crate::error::{CairnError, CairnResult};

const ROW_DRIFT_RATIO_THRESHOLD: f64 = 10.0;
const ROW_DRIFT_MIN_ROWS: f64 = 100.0;
const CRITICAL_SCAN_ROWS_THRESHOLD: f64 = 10_000.0;

/// Severity level for an automated query-plan diagnostic warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExplainWarningSeverity {
    Info,
    Warning,
    Critical,
}

/// Automated performance warning surfaced from a parsed execution plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplainWarning {
    pub severity: ExplainWarningSeverity,
    pub code: String,
    pub message: String,
    pub node_id: Option<String>,
}

/// Recursive execution plan node normalized across SQL engines.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplainPlanNode {
    pub id: String,
    pub node_type: String,
    pub relation: Option<String>,
    pub index_name: Option<String>,
    pub filter: Option<String>,
    pub startup_cost: Option<f64>,
    pub total_cost: Option<f64>,
    pub plan_rows: Option<f64>,
    pub actual_rows: Option<f64>,
    pub actual_time_ms: Option<f64>,
    pub loops: Option<u64>,
    pub buffers_shared_hit: Option<u64>,
    pub buffers_shared_read: Option<u64>,
    #[serde(default)]
    pub warnings: Vec<ExplainWarning>,
    #[serde(default)]
    pub children: Vec<ExplainPlanNode>,
    #[serde(default)]
    pub extra: BTreeMap<String, String>,
}

/// Unified structured query plan result returned to the visual plan viewer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExplainPlanResult {
    pub engine: EngineId,
    pub dialect: SqlDialect,
    pub analyzed: bool,
    pub planning_time_ms: Option<f64>,
    pub execution_time_ms: Option<f64>,
    pub root_nodes: Vec<ExplainPlanNode>,
    pub warnings: Vec<ExplainWarning>,
    pub raw_plan: String,
}

fn json_f64(val: Option<&Value>) -> Option<f64> {
    match val? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn json_u64(val: Option<&Value>) -> Option<u64> {
    match val? {
        Value::Number(n) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f as u64)
        }),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn json_str(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        _ => None,
    }
}

fn collect_all_warnings(nodes: &[ExplainPlanNode], out: &mut Vec<ExplainWarning>) {
    for node in nodes {
        out.extend(node.warnings.iter().cloned());
        collect_all_warnings(&node.children, out);
    }
}

fn check_row_drift(
    node_id: &str,
    node_type: &str,
    plan_rows: Option<f64>,
    actual_rows: Option<f64>,
    warnings: &mut Vec<ExplainWarning>,
) {
    let (Some(est), Some(act)) = (plan_rows, actual_rows) else {
        return;
    };
    if est <= 0.0 && act < ROW_DRIFT_MIN_ROWS {
        return;
    }
    if est.max(act) < ROW_DRIFT_MIN_ROWS {
        return;
    }
    let ratio = if est <= 0.0 {
        f64::INFINITY
    } else if act <= 0.0 {
        est
    } else {
        (act / est).max(est / act)
    };
    if ratio > ROW_DRIFT_RATIO_THRESHOLD {
        warnings.push(ExplainWarning {
            severity: ExplainWarningSeverity::Warning,
            code: "ROW_ESTIMATE_DRIFT".to_string(),
            message: format!(
                "{node_type}: estimated {est:.0} rows vs actual {act:.0} rows (>10x drift; consider running ANALYZE)"
            ),
            node_id: Some(node_id.to_string()),
        });
    }
}

/// Parse PostgreSQL `EXPLAIN (FORMAT JSON)` / `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` output.
pub fn parse_postgres_explain_json(
    raw_json: &str,
    analyzed: bool,
) -> CairnResult<ExplainPlanResult> {
    let parsed: Value = serde_json::from_str(raw_json.trim()).map_err(|e| {
        CairnError::protocol(format!("invalid PostgreSQL EXPLAIN JSON payload: {e}"))
    })?;

    let root_obj = match &parsed {
        Value::Array(items) => items
            .first()
            .and_then(Value::as_object)
            .ok_or_else(|| CairnError::protocol("empty PostgreSQL EXPLAIN JSON array"))?,
        Value::Object(map) => map,
        _ => {
            return Err(CairnError::protocol(
                "unexpected PostgreSQL EXPLAIN JSON root type",
            ));
        }
    };

    let planning_time_ms = json_f64(root_obj.get("Planning Time"));
    let execution_time_ms = json_f64(root_obj.get("Execution Time"));
    let plan_val = root_obj
        .get("Plan")
        .ok_or_else(|| CairnError::protocol("PostgreSQL EXPLAIN JSON missing `Plan` object"))?;

    let mut next_id = 1usize;
    let root_node = parse_pg_node(plan_val, analyzed, &mut next_id)?;
    let root_nodes = vec![root_node];
    let mut warnings = Vec::new();
    collect_all_warnings(&root_nodes, &mut warnings);

    Ok(ExplainPlanResult {
        engine: EngineId::Postgres,
        dialect: SqlDialect::Postgres,
        analyzed,
        planning_time_ms,
        execution_time_ms,
        root_nodes,
        warnings,
        raw_plan: raw_json.to_string(),
    })
}

fn parse_pg_node(val: &Value, analyzed: bool, next_id: &mut usize) -> CairnResult<ExplainPlanNode> {
    let obj = val
        .as_object()
        .ok_or_else(|| CairnError::protocol("PostgreSQL plan node is not a JSON object"))?;
    let id = format!("pg-{}", *next_id);
    *next_id += 1;

    let node_type = json_str(obj.get("Node Type")).unwrap_or_else(|| "Unknown Node".to_string());
    let relation = json_str(obj.get("Relation Name"));
    let index_name = json_str(obj.get("Index Name"));
    let filter = json_str(obj.get("Filter"))
        .or_else(|| json_str(obj.get("Index Cond")))
        .or_else(|| json_str(obj.get("Join Filter")))
        .or_else(|| json_str(obj.get("Hash Cond")));

    let startup_cost = json_f64(obj.get("Startup Cost"));
    let total_cost = json_f64(obj.get("Total Cost"));
    let plan_rows = json_f64(obj.get("Plan Rows"));
    let actual_rows = json_f64(obj.get("Actual Rows"));
    let actual_time_ms = json_f64(obj.get("Actual Total Time"));
    let loops = json_u64(obj.get("Actual Loops"));
    let buffers_shared_hit = json_u64(obj.get("Shared Hit Blocks"));
    let buffers_shared_read = json_u64(obj.get("Shared Read Blocks"));

    let mut extra = BTreeMap::new();
    for key in [
        "Alias",
        "Join Type",
        "Strategy",
        "Sort Method",
        "Sort Space Type",
        "Sort Space Used",
        "Scan Direction",
        "Subplan Name",
    ] {
        if let Some(v) = obj.get(key) {
            let rendered = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            extra.insert(key.to_string(), rendered);
        }
    }

    let mut warnings = Vec::new();
    if node_type == "Seq Scan" {
        let rows_est = actual_rows.or(plan_rows).unwrap_or(0.0);
        let severity = if rows_est >= CRITICAL_SCAN_ROWS_THRESHOLD {
            ExplainWarningSeverity::Critical
        } else {
            ExplainWarningSeverity::Warning
        };
        let target = relation.as_deref().unwrap_or("table");
        warnings.push(ExplainWarning {
            severity,
            code: "SEQ_SCAN".to_string(),
            message: format!("Sequential scan on `{target}` (est. {rows_est:.0} rows)"),
            node_id: Some(id.clone()),
        });
    }

    if obj
        .get("Sort Space Type")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("Disk"))
    {
        warnings.push(ExplainWarning {
            severity: ExplainWarningSeverity::Warning,
            code: "EXTERNAL_SORT".to_string(),
            message: format!("External disk sort in `{node_type}`"),
            node_id: Some(id.clone()),
        });
    }

    if analyzed {
        check_row_drift(&id, &node_type, plan_rows, actual_rows, &mut warnings);
    }

    let mut children = Vec::new();
    if let Some(plans) = obj.get("Plans").and_then(Value::as_array) {
        for child_val in plans {
            children.push(parse_pg_node(child_val, analyzed, next_id)?);
        }
    }

    Ok(ExplainPlanNode {
        id,
        node_type,
        relation,
        index_name,
        filter,
        startup_cost,
        total_cost,
        plan_rows,
        actual_rows,
        actual_time_ms,
        loops,
        buffers_shared_hit,
        buffers_shared_read,
        warnings,
        children,
        extra,
    })
}

/// Parse MySQL / MariaDB / TiDB `EXPLAIN FORMAT=JSON` output.
pub fn parse_mysql_explain_json(
    raw_json: &str,
    engine: EngineId,
    analyzed: bool,
) -> CairnResult<ExplainPlanResult> {
    let parsed: Value = serde_json::from_str(raw_json.trim())
        .map_err(|e| CairnError::protocol(format!("invalid MySQL EXPLAIN JSON payload: {e}")))?;

    let mut next_id = 1usize;
    let root_node = if let Some(qb) = parsed.get("query_block") {
        parse_mysql_query_block(qb, analyzed, &mut next_id)
    } else {
        ExplainPlanNode {
            id: "mysql-1".to_string(),
            node_type: "Query Plan".to_string(),
            relation: None,
            index_name: None,
            filter: None,
            startup_cost: None,
            total_cost: None,
            plan_rows: None,
            actual_rows: None,
            actual_time_ms: None,
            loops: None,
            buffers_shared_hit: None,
            buffers_shared_read: None,
            warnings: Vec::new(),
            children: Vec::new(),
            extra: BTreeMap::new(),
        }
    };

    let root_nodes = vec![root_node];
    let mut warnings = Vec::new();
    collect_all_warnings(&root_nodes, &mut warnings);

    Ok(ExplainPlanResult {
        engine,
        dialect: SqlDialect::Mysql,
        analyzed,
        planning_time_ms: None,
        execution_time_ms: None,
        root_nodes,
        warnings,
        raw_plan: raw_json.to_string(),
    })
}

fn parse_mysql_query_block(val: &Value, analyzed: bool, next_id: &mut usize) -> ExplainPlanNode {
    let id = format!("mysql-{}", *next_id);
    *next_id += 1;

    let cost = val
        .get("cost_info")
        .and_then(|c| json_f64(c.get("query_cost")));

    let mut extra = BTreeMap::new();
    if let Some(select_id) = val.get("select_id") {
        extra.insert("select_id".to_string(), select_id.to_string());
    }

    let mut children = Vec::new();
    collect_mysql_children(val, analyzed, next_id, &mut children);

    ExplainPlanNode {
        id,
        node_type: "Query Block".to_string(),
        relation: None,
        index_name: None,
        filter: None,
        startup_cost: None,
        total_cost: cost,
        plan_rows: None,
        actual_rows: None,
        actual_time_ms: None,
        loops: None,
        buffers_shared_hit: None,
        buffers_shared_read: None,
        warnings: Vec::new(),
        children,
        extra,
    }
}

fn collect_mysql_children(
    val: &Value,
    analyzed: bool,
    next_id: &mut usize,
    out: &mut Vec<ExplainPlanNode>,
) {
    let Some(obj) = val.as_object() else {
        return;
    };

    for (wrapper_key, label) in [
        ("ordering_operation", "Sort / Ordering"),
        ("grouping_operation", "Group / Aggregate"),
        ("duplicates_removal", "Distinct / Deduplicate"),
        ("union_result", "Union Result"),
    ] {
        if let Some(sub) = obj.get(wrapper_key) {
            let id = format!("mysql-{}", *next_id);
            *next_id += 1;
            let mut warnings = Vec::new();
            let mut extra = BTreeMap::new();
            if sub
                .get("using_temporary_table")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                extra.insert("using_temporary_table".to_string(), "true".to_string());
                warnings.push(ExplainWarning {
                    severity: ExplainWarningSeverity::Warning,
                    code: "USING_TEMPORARY".to_string(),
                    message: format!("{label} creates a temporary table"),
                    node_id: Some(id.clone()),
                });
            }
            if sub
                .get("using_filesort")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                extra.insert("using_filesort".to_string(), "true".to_string());
                warnings.push(ExplainWarning {
                    severity: ExplainWarningSeverity::Warning,
                    code: "USING_FILESORT".to_string(),
                    message: format!("{label} uses filesort"),
                    node_id: Some(id.clone()),
                });
            }

            let mut sub_children = Vec::new();
            collect_mysql_children(sub, analyzed, next_id, &mut sub_children);
            if let Some(specs) = sub.get("query_specifications").and_then(Value::as_array) {
                for spec in specs {
                    if let Some(qb) = spec.get("query_block") {
                        sub_children.push(parse_mysql_query_block(qb, analyzed, next_id));
                    }
                }
            }

            out.push(ExplainPlanNode {
                id,
                node_type: label.to_string(),
                relation: None,
                index_name: None,
                filter: None,
                startup_cost: None,
                total_cost: sub
                    .get("cost_info")
                    .and_then(|c| json_f64(c.get("sort_cost"))),
                plan_rows: None,
                actual_rows: None,
                actual_time_ms: None,
                loops: None,
                buffers_shared_hit: None,
                buffers_shared_read: None,
                warnings,
                children: sub_children,
                extra,
            });
        }
    }

    if let Some(table_val) = obj.get("table") {
        out.push(parse_mysql_table_node(table_val, analyzed, next_id));
    }

    if let Some(nl) = obj.get("nested_loop").and_then(Value::as_array) {
        let id = format!("mysql-{}", *next_id);
        *next_id += 1;
        let mut join_children = Vec::new();
        for entry in nl {
            if let Some(table_val) = entry.get("table") {
                join_children.push(parse_mysql_table_node(table_val, analyzed, next_id));
            } else {
                collect_mysql_children(entry, analyzed, next_id, &mut join_children);
            }
        }
        out.push(ExplainPlanNode {
            id,
            node_type: "Nested Loop".to_string(),
            relation: None,
            index_name: None,
            filter: None,
            startup_cost: None,
            total_cost: None,
            plan_rows: None,
            actual_rows: None,
            actual_time_ms: None,
            loops: None,
            buffers_shared_hit: None,
            buffers_shared_read: None,
            warnings: Vec::new(),
            children: join_children,
            extra: BTreeMap::new(),
        });
    }

    if let Some(subs) = obj.get("attached_subqueries").and_then(Value::as_array) {
        for sub in subs {
            if let Some(qb) = sub.get("query_block") {
                out.push(parse_mysql_query_block(qb, analyzed, next_id));
            }
        }
    }
}

fn parse_mysql_table_node(val: &Value, analyzed: bool, next_id: &mut usize) -> ExplainPlanNode {
    let id = format!("mysql-{}", *next_id);
    *next_id += 1;

    let relation = json_str(val.get("table_name"));
    let access_type = json_str(val.get("access_type")).unwrap_or_else(|| "scan".to_string());
    let index_name = json_str(val.get("key"));
    let filter = json_str(val.get("attached_condition"));
    let plan_rows = json_f64(val.get("rows_examined_per_scan"))
        .or_else(|| json_f64(val.get("rows_produced_per_join")))
        .or_else(|| json_f64(val.get("rows")));
    let actual_rows = json_f64(val.get("r_rows"));
    let actual_time_ms = json_f64(val.get("r_total_time_ms"));
    let loops = json_u64(val.get("r_loops"));
    let total_cost = val.get("cost_info").and_then(|c| {
        json_f64(c.get("prefix_cost"))
            .or_else(|| json_f64(c.get("read_cost")))
            .or_else(|| json_f64(c.get("eval_cost")))
    });

    let mut extra = BTreeMap::new();
    extra.insert("access_type".to_string(), access_type.clone());
    if let Some(filtered) = json_f64(val.get("filtered")) {
        extra.insert("filtered_pct".to_string(), format!("{filtered:.1}%"));
    }

    let mut warnings = Vec::new();
    if access_type.eq_ignore_ascii_case("ALL") {
        let rows_est = plan_rows.unwrap_or(0.0);
        let severity = if rows_est >= CRITICAL_SCAN_ROWS_THRESHOLD {
            ExplainWarningSeverity::Critical
        } else {
            ExplainWarningSeverity::Warning
        };
        warnings.push(ExplainWarning {
            severity,
            code: "FULL_TABLE_SCAN".to_string(),
            message: format!(
                "Full table scan (`ALL`) on `{}` (est. {rows_est:.0} rows)",
                relation.as_deref().unwrap_or("table")
            ),
            node_id: Some(id.clone()),
        });
    }
    if val
        .get("using_temporary_table")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        warnings.push(ExplainWarning {
            severity: ExplainWarningSeverity::Warning,
            code: "USING_TEMPORARY".to_string(),
            message: "Uses temporary table".to_string(),
            node_id: Some(id.clone()),
        });
    }
    if val
        .get("using_filesort")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        warnings.push(ExplainWarning {
            severity: ExplainWarningSeverity::Warning,
            code: "USING_FILESORT".to_string(),
            message: "Uses filesort".to_string(),
            node_id: Some(id.clone()),
        });
    }

    let mut children = Vec::new();
    if let Some(mat) = val
        .get("materialized_from_subquery")
        .and_then(|m| m.get("query_block"))
    {
        children.push(parse_mysql_query_block(mat, analyzed, next_id));
    }
    if let Some(subs) = val.get("attached_subqueries").and_then(Value::as_array) {
        for sub in subs {
            if let Some(qb) = sub.get("query_block") {
                children.push(parse_mysql_query_block(qb, analyzed, next_id));
            }
        }
    }

    let node_type = if access_type.eq_ignore_ascii_case("ALL") {
        "Full Table Scan".to_string()
    } else if index_name.is_some() {
        format!("Index Scan ({access_type})")
    } else {
        format!("Table Access ({access_type})")
    };

    if analyzed {
        check_row_drift(&id, &node_type, plan_rows, actual_rows, &mut warnings);
    }

    ExplainPlanNode {
        id,
        node_type,
        relation,
        index_name,
        filter,
        startup_cost: None,
        total_cost,
        plan_rows,
        actual_rows,
        actual_time_ms,
        loops,
        buffers_shared_hit: None,
        buffers_shared_read: None,
        warnings,
        children,
        extra,
    }
}

/// Parse MySQL 8 `EXPLAIN ANALYZE` indented tree text (`-> Operator ... (cost=... rows=...) (actual time=... rows=... loops=...)`).
pub fn parse_mysql_explain_tree(
    raw_text: &str,
    engine: EngineId,
    analyzed: bool,
) -> ExplainPlanResult {
    let mut next_id = 1usize;
    let mut stack: Vec<(usize, ExplainPlanNode)> = Vec::new();
    let mut root_nodes: Vec<ExplainPlanNode> = Vec::new();

    for line in raw_text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let Some(body) = trimmed.strip_prefix("->").map(str::trim) else {
            continue;
        };
        let indent = line.len().saturating_sub(trimmed.len());
        let id = format!("mysql-tree-{next_id}");
        next_id += 1;

        let (label_part, paren_part) = split_mysql_tree_operator_and_stats(body);

        let mut startup_cost = None;
        let mut total_cost = None;
        let mut plan_rows = None;
        let mut actual_time_ms = None;
        let mut actual_rows = None;
        let mut loops = None;
        let mut never_executed = false;

        for segment in paren_part.split('(').skip(1) {
            let inside = segment.split(')').next().unwrap_or("").trim();
            if inside.eq_ignore_ascii_case("never executed") {
                never_executed = true;
            } else if inside.starts_with("actual ") {
                for tok in inside.split_whitespace() {
                    if let Some(v) = tok.strip_prefix("time=") {
                        actual_time_ms = parse_range_end_f64(v);
                    } else if let Some(v) = tok.strip_prefix("rows=") {
                        actual_rows = v.parse::<f64>().ok();
                    } else if let Some(v) = tok.strip_prefix("loops=") {
                        loops = v.parse::<u64>().ok();
                    }
                }
            } else {
                for tok in inside.split_whitespace() {
                    if let Some(v) = tok.strip_prefix("cost=") {
                        if let Some((start_s, end_s)) = v.split_once("..") {
                            startup_cost = start_s.parse::<f64>().ok();
                            total_cost = end_s.parse::<f64>().ok();
                        } else {
                            total_cost = v.parse::<f64>().ok();
                        }
                    } else if let Some(v) = tok.strip_prefix("rows=") {
                        plan_rows = v.parse::<f64>().ok();
                    }
                }
            }
        }

        let lower = label_part.to_ascii_lowercase();
        let filter = label_part
            .strip_prefix("Filter:")
            .or_else(|| label_part.strip_prefix("filter:"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let relation = label_part
            .split_once(" on ")
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .map(|s| {
                s.trim_matches(|c| matches!(c, '`' | '"' | ',' | ':'))
                    .to_string()
            })
            .filter(|s| !s.is_empty());

        let mut warnings = Vec::new();
        if lower.starts_with("table scan") {
            let rows_est = actual_rows.or(plan_rows).unwrap_or(0.0);
            let severity = if rows_est >= CRITICAL_SCAN_ROWS_THRESHOLD {
                ExplainWarningSeverity::Critical
            } else {
                ExplainWarningSeverity::Warning
            };
            warnings.push(ExplainWarning {
                severity,
                code: "FULL_TABLE_SCAN".to_string(),
                message: format!(
                    "Full table scan on `{}` (est. {rows_est:.0} rows)",
                    relation.as_deref().unwrap_or("table")
                ),
                node_id: Some(id.clone()),
            });
        }
        if lower.contains("temporary") {
            warnings.push(ExplainWarning {
                severity: ExplainWarningSeverity::Warning,
                code: "USING_TEMPORARY".to_string(),
                message: format!("{label_part} uses temporary table"),
                node_id: Some(id.clone()),
            });
        }
        if lower.starts_with("sort:") || lower.contains("filesort") {
            warnings.push(ExplainWarning {
                severity: ExplainWarningSeverity::Warning,
                code: "USING_FILESORT".to_string(),
                message: format!("{label_part} performs sort"),
                node_id: Some(id.clone()),
            });
        }
        if analyzed {
            check_row_drift(&id, label_part, plan_rows, actual_rows, &mut warnings);
        }

        let mut extra = BTreeMap::new();
        extra.insert("detail".to_string(), body.to_string());
        if never_executed {
            extra.insert("never_executed".to_string(), "true".to_string());
        }

        let node = ExplainPlanNode {
            id,
            node_type: if label_part.is_empty() {
                "Operator".to_string()
            } else {
                label_part.to_string()
            },
            relation,
            index_name: None,
            filter,
            startup_cost,
            total_cost,
            plan_rows,
            actual_rows,
            actual_time_ms,
            loops,
            buffers_shared_hit: None,
            buffers_shared_read: None,
            warnings,
            children: Vec::new(),
            extra,
        };

        while let Some((top_indent, _)) = stack.last() {
            if *top_indent >= indent {
                if let Some((_, finished)) = stack.pop() {
                    if let Some((_, parent)) = stack.last_mut() {
                        parent.children.push(finished);
                    } else {
                        root_nodes.push(finished);
                    }
                }
            } else {
                break;
            }
        }
        stack.push((indent, node));
    }

    while let Some((_, finished)) = stack.pop() {
        if let Some((_, parent)) = stack.last_mut() {
            parent.children.push(finished);
        } else {
            root_nodes.push(finished);
        }
    }

    let execution_time_ms = root_nodes.first().and_then(|n| n.actual_time_ms);
    let mut warnings = Vec::new();
    collect_all_warnings(&root_nodes, &mut warnings);

    ExplainPlanResult {
        engine,
        dialect: SqlDialect::Mysql,
        analyzed,
        planning_time_ms: None,
        execution_time_ms,
        root_nodes,
        warnings,
        raw_plan: raw_text.to_string(),
    }
}

fn split_mysql_tree_operator_and_stats(body: &str) -> (&str, &str) {
    let markers = ["(cost=", "(actual ", "(never executed)"];
    let split_pos = markers.iter().filter_map(|m| body.find(m)).min();
    match split_pos {
        Some(pos) => (body[..pos].trim(), body[pos..].trim()),
        None => (body.trim(), ""),
    }
}

fn parse_range_end_f64(raw: &str) -> Option<f64> {
    if let Some((_, end_s)) = raw.split_once("..") {
        end_s.parse::<f64>().ok()
    } else {
        raw.parse::<f64>().ok()
    }
}

/// Parse SQLite `EXPLAIN QUERY PLAN` `(id, parent, notused, detail)` rows into a normalized tree.
pub fn parse_sqlite_explain_rows(
    rows: &[(i64, i64, i64, String)],
    analyzed: bool,
) -> ExplainPlanResult {
    let mut raw_lines = Vec::with_capacity(rows.len());
    let mut nodes_by_id: HashMap<i64, ExplainPlanNode> = HashMap::new();
    let mut children_by_parent: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut order: Vec<(i64, i64)> = Vec::with_capacity(rows.len());

    for (id, parent, _notused, detail) in rows {
        raw_lines.push(format!("{id}|{parent}|{detail}"));
        let node = build_sqlite_plan_node(*id, detail);
        nodes_by_id.insert(*id, node);
        children_by_parent.entry(*parent).or_default().push(*id);
        order.push((*id, *parent));
    }

    let root_ids: Vec<i64> = order
        .iter()
        .filter(|(_, parent)| *parent == 0 || !nodes_by_id.contains_key(parent))
        .map(|(id, _)| *id)
        .collect();

    let mut root_nodes = Vec::with_capacity(root_ids.len());
    for root_id in root_ids {
        if let Some(tree) = assemble_sqlite_tree(root_id, &mut nodes_by_id, &children_by_parent) {
            root_nodes.push(tree);
        }
    }

    let mut warnings = Vec::new();
    collect_all_warnings(&root_nodes, &mut warnings);

    ExplainPlanResult {
        engine: EngineId::Sqlite,
        dialect: SqlDialect::Sqlite,
        analyzed,
        planning_time_ms: None,
        execution_time_ms: None,
        root_nodes,
        warnings,
        raw_plan: raw_lines.join("\n"),
    }
}

fn assemble_sqlite_tree(
    id: i64,
    nodes_by_id: &mut HashMap<i64, ExplainPlanNode>,
    children_by_parent: &HashMap<i64, Vec<i64>>,
) -> Option<ExplainPlanNode> {
    let mut node = nodes_by_id.remove(&id)?;
    if let Some(child_ids) = children_by_parent.get(&id) {
        for &cid in child_ids {
            if let Some(child) = assemble_sqlite_tree(cid, nodes_by_id, children_by_parent) {
                node.children.push(child);
            }
        }
    }
    Some(node)
}

fn build_sqlite_plan_node(id: i64, detail: &str) -> ExplainPlanNode {
    let node_id = format!("sqlite-{id}");
    let upper = detail.to_ascii_uppercase();
    let mut warnings = Vec::new();
    let mut extra = BTreeMap::new();
    extra.insert("detail".to_string(), detail.to_string());

    let relation = extract_sqlite_target_table(detail);
    let index_name = extract_sqlite_index_name(detail);

    let node_type = if upper.starts_with("SCAN ") {
        let uses_index = upper.contains("USING INDEX")
            || upper.contains("USING COVERING INDEX")
            || upper.contains("USING INTEGER PRIMARY KEY");
        if !uses_index {
            warnings.push(ExplainWarning {
                severity: ExplainWarningSeverity::Warning,
                code: "FULL_TABLE_SCAN".to_string(),
                message: format!(
                    "Full table scan on `{}` without index",
                    relation.as_deref().unwrap_or(detail)
                ),
                node_id: Some(node_id.clone()),
            });
            "Full Table Scan".to_string()
        } else {
            "Index Scan".to_string()
        }
    } else if upper.starts_with("SEARCH ") {
        "Index Search".to_string()
    } else if upper.contains("USE TEMP B-TREE") {
        warnings.push(ExplainWarning {
            severity: ExplainWarningSeverity::Warning,
            code: "TEMP_BTREE".to_string(),
            message: detail.to_string(),
            node_id: Some(node_id.clone()),
        });
        "Temp B-Tree".to_string()
    } else if upper.starts_with("COMPOUND ") {
        "Compound Query".to_string()
    } else if upper.starts_with("MERGE ") {
        "Merge".to_string()
    } else {
        detail.to_string()
    };

    ExplainPlanNode {
        id: node_id,
        node_type,
        relation,
        index_name,
        filter: None,
        startup_cost: None,
        total_cost: None,
        plan_rows: None,
        actual_rows: None,
        actual_time_ms: None,
        loops: None,
        buffers_shared_hit: None,
        buffers_shared_read: None,
        warnings,
        children: Vec::new(),
        extra,
    }
}

fn extract_sqlite_target_table(detail: &str) -> Option<String> {
    let mut words = detail.split_whitespace();
    let first = words.next()?;
    if !first.eq_ignore_ascii_case("SCAN") && !first.eq_ignore_ascii_case("SEARCH") {
        return None;
    }
    let next = words.next()?;
    if next.eq_ignore_ascii_case("TABLE") {
        words.next().map(str::to_string)
    } else if next.eq_ignore_ascii_case("SUBQUERY") || next.eq_ignore_ascii_case("CONSTANT") {
        None
    } else {
        Some(next.to_string())
    }
}

fn extract_sqlite_index_name(detail: &str) -> Option<String> {
    let upper = detail.to_ascii_uppercase();
    for marker in ["USING COVERING INDEX ", "USING INDEX "] {
        if let Some(pos) = upper.find(marker) {
            let tail = &detail[pos + marker.len()..];
            if let Some(name) = tail.split([' ', '(']).next().filter(|s| !s.is_empty()) {
                return Some(name.to_string());
            }
        }
    }
    if upper.contains("USING INTEGER PRIMARY KEY") {
        return Some("INTEGER PRIMARY KEY".to_string());
    }
    None
}

/// Parse Google Cloud Spanner `queryPlan` JSON (`{ "planNodes": [ ... ] }`) into a normalized tree.
pub fn parse_spanner_explain_json(
    raw_json: &str,
    dialect: SqlDialect,
    analyzed: bool,
) -> CairnResult<ExplainPlanResult> {
    let parsed: Value = serde_json::from_str(raw_json.trim())
        .map_err(|e| CairnError::protocol(format!("invalid Spanner EXPLAIN JSON payload: {e}")))?;

    let plan_nodes_arr = parsed
        .get("queryPlan")
        .and_then(|qp| qp.get("planNodes"))
        .or_else(|| parsed.get("planNodes"))
        .and_then(Value::as_array)
        .ok_or_else(|| CairnError::protocol("Spanner EXPLAIN JSON missing `planNodes` array"))?;

    let mut by_index: HashMap<u64, &Value> = HashMap::new();
    let mut referenced_children = std::collections::HashSet::new();

    for node in plan_nodes_arr {
        if let Some(idx) = json_u64(node.get("index")) {
            by_index.insert(idx, node);
            if let Some(links) = node.get("childLinks").and_then(Value::as_array) {
                for link in links {
                    if let Some(child_idx) = json_u64(link.get("childIndex")) {
                        referenced_children.insert(child_idx);
                    }
                }
            }
        }
    }

    let mut root_indices: Vec<u64> = by_index
        .keys()
        .copied()
        .filter(|idx| !referenced_children.contains(idx))
        .collect();
    root_indices.sort_unstable();

    let mut root_nodes = Vec::with_capacity(root_indices.len());
    for root_idx in root_indices {
        let mut visited = std::collections::HashSet::new();
        if let Some(node) = build_spanner_node(root_idx, &by_index, &mut visited) {
            root_nodes.push(node);
        }
    }

    let mut warnings = Vec::new();
    collect_all_warnings(&root_nodes, &mut warnings);

    let execution_time_ms = parsed
        .get("queryStats")
        .and_then(|s| json_str(s.get("elapsed_time")))
        .and_then(|s| parse_spanner_duration_ms(&s));

    Ok(ExplainPlanResult {
        engine: EngineId::CloudSpanner,
        dialect,
        analyzed,
        planning_time_ms: None,
        execution_time_ms,
        root_nodes,
        warnings,
        raw_plan: raw_json.to_string(),
    })
}

fn build_spanner_node(
    idx: u64,
    by_index: &HashMap<u64, &Value>,
    visited: &mut std::collections::HashSet<u64>,
) -> Option<ExplainPlanNode> {
    if !visited.insert(idx) {
        return None;
    }
    let val = by_index.get(&idx)?;
    let node_id = format!("spanner-{idx}");
    let display_name = json_str(val.get("displayName")).unwrap_or_else(|| "Operator".to_string());
    let metadata = val.get("metadata").and_then(Value::as_object);
    let relation = metadata.and_then(|m| json_str(m.get("scan_target")));
    let scan_type = metadata.and_then(|m| json_str(m.get("scan_type")));
    let index_name = metadata.and_then(|m| json_str(m.get("index")));

    let exec_stats = val.get("executionStats").and_then(Value::as_object);
    let actual_rows = exec_stats.and_then(|s| {
        s.get("rows")
            .and_then(|r| json_f64(r.get("total")).or_else(|| json_f64(Some(r))))
    });
    let actual_time_ms = exec_stats.and_then(|s| {
        s.get("latency")
            .and_then(|l| json_f64(l.get("total")).or_else(|| json_f64(Some(l))))
    });

    let mut extra = BTreeMap::new();
    if let Some(kind) = json_str(val.get("kind")) {
        extra.insert("kind".to_string(), kind);
    }
    if let Some(st) = &scan_type {
        extra.insert("scan_type".to_string(), st.clone());
    }

    let mut warnings = Vec::new();
    if scan_type
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("TableScan"))
        || display_name.eq_ignore_ascii_case("Table Scan")
    {
        warnings.push(ExplainWarning {
            severity: ExplainWarningSeverity::Warning,
            code: "FULL_TABLE_SCAN".to_string(),
            message: format!(
                "Spanner TableScan on `{}`",
                relation.as_deref().unwrap_or("table")
            ),
            node_id: Some(node_id.clone()),
        });
    }

    let mut children = Vec::new();
    if let Some(links) = val.get("childLinks").and_then(Value::as_array) {
        for link in links {
            if let Some(child_idx) = json_u64(link.get("childIndex")) {
                if let Some(child) = build_spanner_node(child_idx, by_index, visited) {
                    children.push(child);
                }
            }
        }
    }

    Some(ExplainPlanNode {
        id: node_id,
        node_type: display_name,
        relation,
        index_name,
        filter: None,
        startup_cost: None,
        total_cost: None,
        plan_rows: None,
        actual_rows,
        actual_time_ms,
        loops: None,
        buffers_shared_hit: None,
        buffers_shared_read: None,
        warnings,
        children,
        extra,
    })
}

fn parse_spanner_duration_ms(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if let Some(ms) = trimmed
        .strip_suffix("msecs")
        .or_else(|| trimmed.strip_suffix("msec"))
        .or_else(|| trimmed.strip_suffix("ms"))
    {
        return ms.trim().parse::<f64>().ok();
    }
    if let Some(us) = trimmed
        .strip_suffix("us")
        .or_else(|| trimmed.strip_suffix("µs"))
    {
        return us.trim().parse::<f64>().ok().map(|v| v / 1_000.0);
    }
    if let Some(ns) = trimmed.strip_suffix("ns") {
        return ns.trim().parse::<f64>().ok().map(|v| v / 1_000_000.0);
    }
    if let Some(secs) = trimmed
        .strip_suffix("secs")
        .or_else(|| trimmed.strip_suffix("sec"))
        .or_else(|| trimmed.strip_suffix('s'))
    {
        return secs.trim().parse::<f64>().ok().map(|s| s * 1_000.0);
    }
    trimmed.parse::<f64>().ok()
}

/// Parse ClickHouse `EXPLAIN json = 1, indexes = 1 <sql>` output into a normalized plan tree.
pub fn parse_clickhouse_explain_json(
    raw_json: &str,
    analyzed: bool,
) -> CairnResult<ExplainPlanResult> {
    let parsed: Value = serde_json::from_str(raw_json.trim()).map_err(|e| {
        CairnError::protocol(format!("invalid ClickHouse EXPLAIN JSON payload: {e}"))
    })?;

    let plan_val = match &parsed {
        Value::Array(items) => items
            .first()
            .and_then(|v| v.get("Plan").or(Some(v)))
            .ok_or_else(|| CairnError::protocol("empty ClickHouse EXPLAIN JSON array"))?,
        Value::Object(map) => map.get("Plan").unwrap_or(&parsed),
        _ => {
            return Err(CairnError::protocol(
                "unexpected ClickHouse EXPLAIN JSON root type",
            ));
        }
    };

    let mut next_id = 1usize;
    let root_node = parse_clickhouse_node(plan_val, &mut next_id)?;
    let root_nodes = vec![root_node];
    let mut warnings = Vec::new();
    collect_all_warnings(&root_nodes, &mut warnings);

    Ok(ExplainPlanResult {
        engine: EngineId::ClickHouse,
        dialect: SqlDialect::ClickHouse,
        analyzed,
        planning_time_ms: None,
        execution_time_ms: None,
        root_nodes,
        warnings,
        raw_plan: raw_json.to_string(),
    })
}

fn parse_clickhouse_node(val: &Value, next_id: &mut usize) -> CairnResult<ExplainPlanNode> {
    let obj = val
        .as_object()
        .ok_or_else(|| CairnError::protocol("ClickHouse plan node is not a JSON object"))?;
    let id = format!("ch-{}", *next_id);
    *next_id += 1;

    let node_type = json_str(obj.get("Node Type")).unwrap_or_else(|| "Operator".to_string());
    let description = json_str(obj.get("Description"));
    let relation = json_str(obj.get("Table"))
        .or_else(|| json_str(obj.get("Relation Name")))
        .or_else(|| {
            description
                .clone()
                .filter(|_| node_type.contains("ReadFrom"))
        });

    let mut index_name = None;
    let mut extra = BTreeMap::new();
    if let Some(desc) = &description {
        extra.insert("description".to_string(), desc.clone());
    }
    if let Some(read_type) = json_str(obj.get("Read Type")) {
        extra.insert("read_type".to_string(), read_type);
    }

    let mut used_primary_index = false;
    if let Some(indexes) = obj.get("Indexes").and_then(Value::as_array) {
        let mut names = Vec::new();
        for idx in indexes {
            if let Some(kind) = json_str(idx.get("Type")) {
                if (kind.eq_ignore_ascii_case("PrimaryKey") || kind.eq_ignore_ascii_case("MinMax"))
                    && json_str(idx.get("Condition")).is_some()
                {
                    used_primary_index = true;
                }
                let name = json_str(idx.get("Name")).unwrap_or(kind);
                names.push(name);
            }
        }
        if !names.is_empty() {
            index_name = Some(names.join(", "));
            extra.insert("indexes".to_string(), names.join(", "));
        }
    }

    let mut warnings = Vec::new();
    if node_type.eq_ignore_ascii_case("ReadFromMergeTree") && !used_primary_index {
        warnings.push(ExplainWarning {
            severity: ExplainWarningSeverity::Warning,
            code: "FULL_TABLE_SCAN".to_string(),
            message: format!(
                "ClickHouse ReadFromMergeTree on `{}` without primary/minmax index pruning",
                relation.as_deref().unwrap_or("table")
            ),
            node_id: Some(id.clone()),
        });
    }
    if node_type.to_ascii_lowercase().contains("sorting") {
        warnings.push(ExplainWarning {
            severity: ExplainWarningSeverity::Info,
            code: "USING_FILESORT".to_string(),
            message: format!("ClickHouse `{node_type}` operator sorts rows"),
            node_id: Some(id.clone()),
        });
    }

    let mut children = Vec::new();
    if let Some(plans) = obj.get("Plans").and_then(Value::as_array) {
        for child_val in plans {
            children.push(parse_clickhouse_node(child_val, next_id)?);
        }
    }

    Ok(ExplainPlanNode {
        id,
        node_type,
        relation,
        index_name,
        filter: json_str(obj.get("Filter")),
        startup_cost: None,
        total_cost: None,
        plan_rows: json_f64(obj.get("Rows")),
        actual_rows: None,
        actual_time_ms: None,
        loops: None,
        buffers_shared_hit: None,
        buffers_shared_read: None,
        warnings,
        children,
        extra,
    })
}

/// Parse text-formatted `EXPLAIN` plans (CockroachDB `EXPLAIN (VERBOSE)`, Amazon Redshift
/// `EXPLAIN`, BigQuery `dryRun` summary, SQL Server text plans) into a normalized node tree.
pub fn parse_text_explain_plan(
    raw_text: &str,
    engine: EngineId,
    dialect: SqlDialect,
    analyzed: bool,
) -> ExplainPlanResult {
    let mut next_id = 1usize;
    let mut stack: Vec<(usize, ExplainPlanNode)> = Vec::new();
    let mut root_nodes: Vec<ExplainPlanNode> = Vec::new();

    for line in raw_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Compute logical indentation across spaces, box-drawing chars, and bullets.
        let indent = line
            .chars()
            .take_while(|c| matches!(c, ' ' | '\t' | '│' | '├' | '└' | '─' | '•'))
            .count();
        let strip_prefix_chars = ['│', '├', '└', '─', '•', ' '];
        let cleaned = trimmed
            .trim_start_matches(strip_prefix_chars)
            .strip_prefix("->")
            .unwrap_or_else(|| trimmed.trim_start_matches(strip_prefix_chars))
            .trim();
        if cleaned.is_empty() {
            continue;
        }

        let id = format!("plan-{}", next_id);
        next_id += 1;

        let lower = cleaned.to_ascii_lowercase();
        let mut warnings = Vec::new();
        if lower.contains("seq scan")
            || lower.contains("full scan")
            || lower.contains("table scan")
            || lower.contains("xn seq scan")
            || lower.contains("table access full")
        {
            warnings.push(ExplainWarning {
                severity: ExplainWarningSeverity::Warning,
                code: "FULL_TABLE_SCAN".to_string(),
                message: format!("Full table scan detected: `{cleaned}`"),
                node_id: Some(id.clone()),
            });
        }
        if lower.contains("ds_bcast_inner") {
            warnings.push(ExplainWarning {
                severity: ExplainWarningSeverity::Warning,
                code: "NETWORK_BROADCAST".to_string(),
                message: format!(
                    "Redshift broadcast redistribution (`DS_BCAST_INNER`): `{cleaned}`"
                ),
                node_id: Some(id.clone()),
            });
        }

        let mut extra = BTreeMap::new();
        extra.insert("detail".to_string(), cleaned.to_string());

        let node = ExplainPlanNode {
            id,
            node_type: cleaned.to_string(),
            relation: None,
            index_name: None,
            filter: None,
            startup_cost: None,
            total_cost: None,
            plan_rows: None,
            actual_rows: None,
            actual_time_ms: None,
            loops: None,
            buffers_shared_hit: None,
            buffers_shared_read: None,
            warnings,
            children: Vec::new(),
            extra,
        };

        while let Some((top_indent, _)) = stack.last() {
            if *top_indent >= indent {
                if let Some((_, finished)) = stack.pop() {
                    if let Some((_, parent)) = stack.last_mut() {
                        parent.children.push(finished);
                    } else {
                        root_nodes.push(finished);
                    }
                }
            } else {
                break;
            }
        }
        stack.push((indent, node));
    }

    while let Some((_, finished)) = stack.pop() {
        if let Some((_, parent)) = stack.last_mut() {
            parent.children.push(finished);
        } else {
            root_nodes.push(finished);
        }
    }

    let mut warnings = Vec::new();
    collect_all_warnings(&root_nodes, &mut warnings);

    ExplainPlanResult {
        engine,
        dialect,
        analyzed,
        planning_time_ms: None,
        execution_time_ms: None,
        root_nodes,
        warnings,
        raw_plan: raw_text.to_string(),
    }
}

/// Build the canonical `EXPLAIN` SQL wrapper statement for `dialect`.
pub fn explain_sql_template(dialect: SqlDialect, sql: &str, analyze: bool) -> String {
    let trimmed = sql.trim().trim_end_matches(';').trim();
    match dialect {
        SqlDialect::Postgres | SqlDialect::Ansi => {
            if analyze {
                format!("EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {trimmed}")
            } else {
                format!("EXPLAIN (FORMAT JSON) {trimmed}")
            }
        }
        SqlDialect::Mysql => {
            if analyze {
                format!("EXPLAIN ANALYZE {trimmed}")
            } else {
                format!("EXPLAIN FORMAT=JSON {trimmed}")
            }
        }
        SqlDialect::Sqlite => format!("EXPLAIN QUERY PLAN {trimmed}"),
        SqlDialect::ClickHouse => format!("EXPLAIN json = 1, indexes = 1 {trimmed}"),
        SqlDialect::DuckDb => {
            if analyze {
                format!("EXPLAIN (ANALYZE, FORMAT JSON) {trimmed}")
            } else {
                format!("EXPLAIN (FORMAT JSON) {trimmed}")
            }
        }
        SqlDialect::Snowflake => format!("EXPLAIN USING JSON {trimmed}"),
        SqlDialect::Athena => {
            if analyze {
                format!("EXPLAIN ANALYZE {trimmed}")
            } else {
                format!("EXPLAIN (FORMAT JSON) {trimmed}")
            }
        }
        SqlDialect::Oracle => format!("EXPLAIN PLAN FOR {trimmed}"),
        SqlDialect::TSql => format!("SET SHOWPLAN_TEXT ON;\n{trimmed}"),
        SqlDialect::BigQuery | SqlDialect::SpannerGoogleSql | SqlDialect::Cql => {
            format!("EXPLAIN {trimmed}")
        }
    }
}

/// Parse DuckDB `EXPLAIN (FORMAT JSON)` / `EXPLAIN (ANALYZE, FORMAT JSON)` output into a normalized plan tree.
pub fn parse_duckdb_explain_json(raw_json: &str, analyzed: bool) -> CairnResult<ExplainPlanResult> {
    let parsed: Value = serde_json::from_str(raw_json.trim())
        .map_err(|e| CairnError::protocol(format!("invalid DuckDB EXPLAIN JSON payload: {e}")))?;

    let mut next_id = 1usize;
    let mut root_nodes = Vec::new();
    match &parsed {
        Value::Array(items) => {
            for item in items {
                root_nodes.push(parse_duckdb_node(item, analyzed, &mut next_id)?);
            }
        }
        Value::Object(_) => {
            root_nodes.push(parse_duckdb_node(&parsed, analyzed, &mut next_id)?);
        }
        _ => {
            return Err(CairnError::protocol(
                "unexpected DuckDB EXPLAIN JSON root type",
            ));
        }
    }

    let execution_time_ms = parsed
        .as_object()
        .and_then(|obj| json_f64(obj.get("latency")))
        .map(|s| s * 1_000.0);
    let mut warnings = Vec::new();
    collect_all_warnings(&root_nodes, &mut warnings);

    Ok(ExplainPlanResult {
        engine: EngineId::DuckDb,
        dialect: SqlDialect::DuckDb,
        analyzed,
        planning_time_ms: None,
        execution_time_ms,
        root_nodes,
        warnings,
        raw_plan: raw_json.to_string(),
    })
}

fn parse_duckdb_node(
    val: &Value,
    analyzed: bool,
    next_id: &mut usize,
) -> CairnResult<ExplainPlanNode> {
    let obj = val
        .as_object()
        .ok_or_else(|| CairnError::protocol("DuckDB plan node is not a JSON object"))?;
    let id = format!("duckdb-{}", *next_id);
    *next_id += 1;

    let node_type = json_str(obj.get("operator_type"))
        .or_else(|| json_str(obj.get("operator_name")))
        .or_else(|| json_str(obj.get("name")))
        .unwrap_or_else(|| "Operator".to_string());

    let extra_info = obj.get("extra_info");
    let relation = extra_info
        .and_then(|e| json_str(e.get("Table")))
        .or_else(|| json_str(obj.get("table")));
    let filter = extra_info
        .and_then(|e| json_str(e.get("Filters")))
        .or_else(|| json_str(obj.get("filter")));
    let plan_rows = extra_info
        .and_then(|e| json_f64(e.get("Estimated Cardinality")))
        .or_else(|| json_f64(obj.get("estimated_cardinality")));
    let actual_rows =
        json_f64(obj.get("operator_cardinality")).or_else(|| json_f64(obj.get("cardinality")));
    let actual_time_ms = json_f64(obj.get("operator_timing"))
        .or_else(|| json_f64(obj.get("timing")))
        .map(|secs| secs * 1_000.0);

    let mut extra = BTreeMap::new();
    if let Some(info_obj) = extra_info.and_then(Value::as_object) {
        for (k, v) in info_obj {
            let rendered = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            extra.insert(k.clone(), rendered);
        }
    }

    let mut warnings = Vec::new();
    if node_type.eq_ignore_ascii_case("SEQ_SCAN") || node_type.eq_ignore_ascii_case("TABLE_SCAN") {
        let rows_est = actual_rows.or(plan_rows).unwrap_or(0.0);
        let severity = if rows_est >= CRITICAL_SCAN_ROWS_THRESHOLD {
            ExplainWarningSeverity::Critical
        } else {
            ExplainWarningSeverity::Warning
        };
        warnings.push(ExplainWarning {
            severity,
            code: "SEQ_SCAN".to_string(),
            message: format!(
                "DuckDB sequential scan on `{}` (est. {rows_est:.0} rows)",
                relation.as_deref().unwrap_or("table")
            ),
            node_id: Some(id.clone()),
        });
    }
    if analyzed {
        check_row_drift(&id, &node_type, plan_rows, actual_rows, &mut warnings);
    }

    let mut children = Vec::new();
    if let Some(child_arr) = obj.get("children").and_then(Value::as_array) {
        for child in child_arr {
            children.push(parse_duckdb_node(child, analyzed, next_id)?);
        }
    }

    Ok(ExplainPlanNode {
        id,
        node_type,
        relation,
        index_name: None,
        filter,
        startup_cost: None,
        total_cost: None,
        plan_rows,
        actual_rows,
        actual_time_ms,
        loops: None,
        buffers_shared_hit: None,
        buffers_shared_read: None,
        warnings,
        children,
        extra,
    })
}

/// Parse Snowflake `EXPLAIN USING JSON <sql>` output into a normalized plan tree.
pub fn parse_snowflake_explain_json(
    raw_json: &str,
    analyzed: bool,
) -> CairnResult<ExplainPlanResult> {
    let parsed: Value = serde_json::from_str(raw_json.trim()).map_err(|e| {
        CairnError::protocol(format!("invalid Snowflake EXPLAIN JSON payload: {e}"))
    })?;

    let ops = parsed
        .get("Operations")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_array)
        .ok_or_else(|| CairnError::protocol("Snowflake EXPLAIN JSON missing `Operations` array"))?;

    let mut nodes_by_id: HashMap<i64, ExplainPlanNode> = HashMap::new();
    let mut parent_links: Vec<(i64, Vec<i64>)> = Vec::new();
    let mut order: Vec<i64> = Vec::new();

    for (idx, op) in ops.iter().enumerate() {
        let Some(obj) = op.as_object() else {
            continue;
        };
        let op_id = obj.get("id").and_then(Value::as_i64).unwrap_or(idx as i64);
        let id = format!("sf-{op_id}");
        let node_type = json_str(obj.get("operation")).unwrap_or_else(|| "Operator".to_string());
        let relation = obj
            .get("objects")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .filter(|s| !s.is_empty());
        let filter = obj
            .get("expressions")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|s| !s.is_empty());

        let mut extra = BTreeMap::new();
        if let Some(parts_assigned) = json_u64(obj.get("partitionsAssigned")) {
            extra.insert("partitionsAssigned".to_string(), parts_assigned.to_string());
        }
        if let Some(parts_total) = json_u64(obj.get("partitionsTotal")) {
            extra.insert("partitionsTotal".to_string(), parts_total.to_string());
        }
        if let Some(bytes_assigned) = json_u64(obj.get("bytesAssigned")) {
            extra.insert("bytesAssigned".to_string(), bytes_assigned.to_string());
        }

        let mut warnings = Vec::new();
        if node_type.eq_ignore_ascii_case("TableScan") {
            let assigned = json_u64(obj.get("partitionsAssigned")).unwrap_or(0);
            let total = json_u64(obj.get("partitionsTotal")).unwrap_or(0);
            if total > 0 && assigned == total {
                warnings.push(ExplainWarning {
                    severity: ExplainWarningSeverity::Warning,
                    code: "FULL_TABLE_SCAN".to_string(),
                    message: format!(
                        "Snowflake TableScan reads all {total} micro-partitions on `{}`",
                        relation.as_deref().unwrap_or("table")
                    ),
                    node_id: Some(id.clone()),
                });
            }
        }

        let parents: Vec<i64> = obj
            .get("parentOperators")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        parent_links.push((op_id, parents));
        order.push(op_id);

        nodes_by_id.insert(
            op_id,
            ExplainPlanNode {
                id,
                node_type,
                relation,
                index_name: None,
                filter,
                startup_cost: None,
                total_cost: None,
                plan_rows: None,
                actual_rows: None,
                actual_time_ms: None,
                loops: None,
                buffers_shared_hit: None,
                buffers_shared_read: None,
                warnings,
                children: Vec::new(),
                extra,
            },
        );
    }

    let mut children_map: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut root_ids = Vec::new();
    for (op_id, parents) in &parent_links {
        if parents.is_empty() {
            root_ids.push(*op_id);
        } else {
            for &p in parents {
                children_map.entry(p).or_default().push(*op_id);
            }
        }
    }
    if root_ids.is_empty() {
        if let Some(&first_id) = order.first() {
            root_ids.push(first_id);
        }
    }

    fn build_sf_tree(
        id: i64,
        nodes: &HashMap<i64, ExplainPlanNode>,
        children_map: &HashMap<i64, Vec<i64>>,
        depth: usize,
    ) -> Option<ExplainPlanNode> {
        if depth > 64 {
            return None;
        }
        let mut node = nodes.get(&id)?.clone();
        if let Some(child_ids) = children_map.get(&id) {
            for &cid in child_ids {
                if let Some(child) = build_sf_tree(cid, nodes, children_map, depth + 1) {
                    node.children.push(child);
                }
            }
        }
        Some(node)
    }

    let root_nodes: Vec<ExplainPlanNode> = root_ids
        .into_iter()
        .filter_map(|id| build_sf_tree(id, &nodes_by_id, &children_map, 0))
        .collect();
    let mut warnings = Vec::new();
    collect_all_warnings(&root_nodes, &mut warnings);

    Ok(ExplainPlanResult {
        engine: EngineId::Snowflake,
        dialect: SqlDialect::Snowflake,
        analyzed,
        planning_time_ms: None,
        execution_time_ms: None,
        root_nodes,
        warnings,
        raw_plan: raw_json.to_string(),
    })
}
