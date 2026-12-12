use std::collections::HashMap;

use cairn_core::{
    bind_query_params, detect_csv_delimiter, detect_import_format, extract_query_params,
    format_typed_sql_literal, parse_import_json_documents, parse_import_rows,
    parse_mysql_explain_json, parse_mysql_explain_tree, parse_postgres_explain_json,
    parse_spanner_explain_json, parse_sqlite_explain_rows, preview_import_text, split_statements,
    EngineId, ExplainWarningSeverity, ImportFormat, ParamBindValue, ParamStyle, SqlDialect,
    StatementKind, MAX_IMPORT_BYTES,
};

#[test]
fn query_params_extract_and_bind_safely_with_sqli_resistance() {
    let sql = r#"
        -- :comment_param {{ignored_comment}}
        /* :block_param {{block_var}} */
        SELECT id::text, ':literal_param', "{{ident_var}}", $$:dollar_param$$
        FROM {{ table_name }}
        WHERE user_id = :user_id
          AND status = :status
          AND active = :active
          AND score >= :min_score
          AND note IS NOT :empty_val
          AND owner_id = :user_id::int
    "#;

    let specs = extract_query_params(sql, SqlDialect::Postgres);
    let names: Vec<(&str, ParamStyle, usize)> = specs
        .iter()
        .map(|s| (s.name.as_str(), s.style, s.occurrences))
        .collect();
    assert_eq!(
        names,
        vec![
            ("table_name", ParamStyle::Mustache, 1),
            ("user_id", ParamStyle::Colon, 2),
            ("status", ParamStyle::Colon, 1),
            ("active", ParamStyle::Colon, 1),
            ("min_score", ParamStyle::Colon, 1),
            ("empty_val", ParamStyle::Colon, 1),
        ]
    );

    let mut values = HashMap::new();
    values.insert(
        "table_name".to_string(),
        ParamBindValue::Identifier("public.orders".to_string()),
    );
    values.insert("user_id".to_string(), ParamBindValue::Int(42));
    // Attempt SQL injection + second-pass placeholder injection inside string value:
    values.insert(
        "status".to_string(),
        ParamBindValue::String("open' OR 1=1; DROP TABLE orders; -- :user_id".to_string()),
    );
    values.insert("active".to_string(), ParamBindValue::Bool(true));
    values.insert("min_score".to_string(), ParamBindValue::Float(9.5));
    values.insert("empty_val".to_string(), ParamBindValue::Null);

    let bound = bind_query_params(sql, SqlDialect::Postgres, &values).unwrap();
    assert!(bound.contains("FROM \"public\".\"orders\""));
    assert!(bound.contains("user_id = 42"));
    assert!(bound.contains("owner_id = 42::int"));
    assert!(bound.contains("active = TRUE"));
    assert!(bound.contains("score >= 9.5"));
    assert!(bound.contains("note IS NOT NULL"));
    assert!(bound.contains("':literal_param'"));
    assert!(bound.contains("$$:dollar_param$$"));
    // Bound string must keep `:user_id` unexpanded (single-pass) and safely escaped:
    assert!(bound.contains("'open'' OR 1=1; DROP TABLE orders; -- :user_id'"));

    // Split after binding must yield strictly ONE Read statement (SQLi neutralized!).
    let stmts = split_statements(&bound, SqlDialect::Postgres);
    assert_eq!(stmts.len(), 1);
    assert_eq!(stmts[0].kind, StatementKind::Read);

    // MySQL dialect escapes backslashes and quotes identifiers with backticks:
    let mut mysql_vals = HashMap::new();
    mysql_vals.insert(
        "tbl".to_string(),
        ParamBindValue::Identifier("shop.items".to_string()),
    );
    mysql_vals.insert(
        "q".to_string(),
        ParamBindValue::String(r"a\' OR 1=1--".to_string()),
    );
    let mysql_bound = bind_query_params(
        "SELECT * FROM {{tbl}} WHERE name = :q",
        SqlDialect::Mysql,
        &mysql_vals,
    )
    .unwrap();
    assert_eq!(
        mysql_bound,
        r"SELECT * FROM `shop`.`items` WHERE name = 'a\\'' OR 1=1--'"
    );

    // Error cases: missing param, NaN float, empty identifier
    assert_eq!(
        bind_query_params("SELECT :missing", SqlDialect::Postgres, &HashMap::new())
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
    let mut nan_map = HashMap::new();
    nan_map.insert("x".to_string(), ParamBindValue::Float(f64::NAN));
    assert_eq!(
        bind_query_params("SELECT :x", SqlDialect::Postgres, &nan_map)
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
    let mut empty_ident = HashMap::new();
    empty_ident.insert(
        "t".to_string(),
        ParamBindValue::Identifier("   ".to_string()),
    );
    assert_eq!(
        bind_query_params("SELECT * FROM {{t}}", SqlDialect::Postgres, &empty_ident)
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
}

#[test]
fn explain_parsers_handle_postgres_mysql_sqlite_and_spanner_plans() {
    // 1. PostgreSQL EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)
    let pg_json = r#"[{
        "Plan": {
            "Node Type": "Sort",
            "Startup Cost": 1200.0,
            "Total Cost": 1500.5,
            "Plan Rows": 100,
            "Actual Rows": 25000,
            "Actual Total Time": 42.5,
            "Actual Loops": 1,
            "Sort Space Type": "Disk",
            "Plans": [{
                "Node Type": "Seq Scan",
                "Relation Name": "events",
                "Filter": "(status = 'open')",
                "Plan Rows": 200,
                "Actual Rows": 25000,
                "Shared Hit Blocks": 120,
                "Shared Read Blocks": 480
            }]
        },
        "Planning Time": 0.45,
        "Execution Time": 43.12
    }]"#;
    let pg_plan = parse_postgres_explain_json(pg_json, true).unwrap();
    assert_eq!(pg_plan.engine, EngineId::Postgres);
    assert!(pg_plan.analyzed);
    assert_eq!(pg_plan.planning_time_ms, Some(0.45));
    assert_eq!(pg_plan.execution_time_ms, Some(43.12));
    assert_eq!(pg_plan.root_nodes.len(), 1);
    assert_eq!(pg_plan.root_nodes[0].children.len(), 1);
    assert!(pg_plan.warnings.iter().any(|w| w.code == "EXTERNAL_SORT"));
    assert!(pg_plan
        .warnings
        .iter()
        .any(|w| w.code == "SEQ_SCAN" && w.severity == ExplainWarningSeverity::Critical));
    assert!(pg_plan
        .warnings
        .iter()
        .any(|w| w.code == "ROW_ESTIMATE_DRIFT"));

    // 2. MySQL EXPLAIN FORMAT=JSON
    let mysql_json = r#"{
        "query_block": {
            "select_id": 1,
            "cost_info": { "query_cost": "450.20" },
            "ordering_operation": {
                "using_temporary_table": true,
                "using_filesort": true,
                "nested_loop": [
                    {
                        "table": {
                            "table_name": "orders",
                            "access_type": "ALL",
                            "rows_examined_per_scan": 15000,
                            "filtered": "10.00",
                            "attached_condition": "orders.total > 50"
                        }
                    },
                    {
                        "table": {
                            "table_name": "users",
                            "access_type": "eq_ref",
                            "key": "PRIMARY",
                            "rows_examined_per_scan": 1
                        }
                    }
                ]
            }
        }
    }"#;
    let mysql_plan = parse_mysql_explain_json(mysql_json, EngineId::Mysql, false).unwrap();
    assert_eq!(mysql_plan.engine, EngineId::Mysql);
    assert!(mysql_plan
        .warnings
        .iter()
        .any(|w| w.code == "USING_TEMPORARY"));
    assert!(mysql_plan
        .warnings
        .iter()
        .any(|w| w.code == "USING_FILESORT"));
    assert!(mysql_plan
        .warnings
        .iter()
        .any(|w| w.code == "FULL_TABLE_SCAN" && w.severity == ExplainWarningSeverity::Critical));

    // 3. MySQL 8 EXPLAIN ANALYZE tree text
    let mysql_tree = "\
-> Limit: 10 row(s)  (cost=12.5 rows=10) (actual time=0.20..1.50 rows=10 loops=1)
    -> Sort: orders.created_at DESC  (cost=12.5 rows=100) (actual time=0.19..1.48 rows=10 loops=1)
        -> Table scan on orders  (cost=10.0 rows=100) (actual time=0.05..1.10 rows=5000 loops=1)";
    let tree_plan = parse_mysql_explain_tree(mysql_tree, EngineId::Mysql, true);
    assert_eq!(tree_plan.root_nodes.len(), 1);
    assert_eq!(tree_plan.execution_time_ms, Some(1.50));
    assert_eq!(tree_plan.root_nodes[0].children.len(), 1);
    assert_eq!(tree_plan.root_nodes[0].children[0].children.len(), 1);
    assert!(tree_plan
        .warnings
        .iter()
        .any(|w| w.code == "FULL_TABLE_SCAN"));
    assert!(tree_plan
        .warnings
        .iter()
        .any(|w| w.code == "USING_FILESORT"));
    assert!(tree_plan
        .warnings
        .iter()
        .any(|w| w.code == "ROW_ESTIMATE_DRIFT"));

    // 4. SQLite EXPLAIN QUERY PLAN
    let sqlite_rows = vec![
        (2, 0, 0, "SCAN orders".to_string()),
        (
            5,
            2,
            0,
            "SEARCH users USING INDEX idx_users_id (id=?)".to_string(),
        ),
        (9, 0, 0, "USE TEMP B-TREE FOR ORDER BY".to_string()),
    ];
    let sqlite_plan = parse_sqlite_explain_rows(&sqlite_rows, false);
    assert_eq!(sqlite_plan.engine, EngineId::Sqlite);
    assert_eq!(sqlite_plan.root_nodes.len(), 2);
    assert_eq!(sqlite_plan.root_nodes[0].children.len(), 1);
    assert_eq!(
        sqlite_plan.root_nodes[0].children[0].index_name.as_deref(),
        Some("idx_users_id")
    );
    assert!(sqlite_plan
        .warnings
        .iter()
        .any(|w| w.code == "FULL_TABLE_SCAN"));
    assert!(sqlite_plan.warnings.iter().any(|w| w.code == "TEMP_BTREE"));

    // 5. Cloud Spanner queryPlan JSON
    let spanner_json = r#"{
        "queryPlan": {
            "planNodes": [
                {
                    "index": 0,
                    "kind": "RELATIONAL",
                    "displayName": "Distributed Union",
                    "childLinks": [{ "childIndex": 1 }]
                },
                {
                    "index": 1,
                    "kind": "RELATIONAL",
                    "displayName": "Table Scan",
                    "metadata": { "scan_target": "Singers", "scan_type": "TableScan" },
                    "executionStats": { "rows": { "total": "250" }, "latency": { "total": "1.25" } }
                }
            ]
        },
        "queryStats": { "elapsed_time": "2.45 msecs" }
    }"#;
    let spanner_plan =
        parse_spanner_explain_json(spanner_json, SqlDialect::SpannerGoogleSql, true).unwrap();
    assert_eq!(spanner_plan.engine, EngineId::CloudSpanner);
    assert_eq!(spanner_plan.execution_time_ms, Some(2.45));
    assert_eq!(spanner_plan.root_nodes.len(), 1);
    assert_eq!(
        spanner_plan.root_nodes[0].children[0].relation.as_deref(),
        Some("Singers")
    );
    assert!(spanner_plan
        .warnings
        .iter()
        .any(|w| w.code == "FULL_TABLE_SCAN"));
}

#[test]
fn import_parser_handles_csv_tsv_json_ndjson_inference_and_errors() {
    // 1. Auto-detection with BOM & delimiter detection
    let csv = "\u{FEFF}id;name;active;score;note;meta\r\n1;\"Alice; \"\"A\"\"\";true;9.5;;{\"k\":1}\r\n2;\"Bob\nLine2\";false;10;\"\";[1,2]\r\n";
    assert_eq!(detect_import_format(csv), ImportFormat::Csv);
    assert_eq!(detect_csv_delimiter(csv), ';');

    let preview = preview_import_text(csv, None, 10).unwrap();
    assert_eq!(preview.detected_format, ImportFormat::Csv);
    assert_eq!(preview.delimiter, Some(';'));
    assert_eq!(preview.estimated_rows, 2);
    assert_eq!(preview.columns.len(), 6);
    assert_eq!(preview.columns[0].inferred_type, "integer");
    assert_eq!(preview.columns[1].inferred_type, "text");
    assert_eq!(preview.columns[2].inferred_type, "boolean");
    assert_eq!(preview.columns[3].inferred_type, "float");
    assert_eq!(preview.columns[4].inferred_type, "null");
    assert_eq!(preview.columns[5].inferred_type, "json");

    let batch = parse_import_rows(csv, None).unwrap();
    assert_eq!(batch.rows[0][1].as_deref(), Some("Alice; \"A\""));
    assert_eq!(batch.rows[0][4], None);
    assert_eq!(batch.rows[1][1].as_deref(), Some("Bob\nLine2"));
    assert_eq!(batch.rows[1][4].as_deref(), Some(""));

    // Non-finite float strings like "inf" / "NaN" must infer as "text", not "float"
    let inf_csv = "val\ninf\nNaN\n";
    let inf_preview = preview_import_text(inf_csv, Some(ImportFormat::Csv), 10).unwrap();
    assert_eq!(inf_preview.columns[0].inferred_type, "text");

    // 2. JSON array & NDJSON roundtrip
    let json_arr = r#"[{"_id":"a","count":10,"name":"x"},{"_id":"b","count":20,"extra":true}]"#;
    assert_eq!(detect_import_format(json_arr), ImportFormat::Json);
    let json_batch = parse_import_rows(json_arr, None).unwrap();
    assert_eq!(json_batch.columns, vec!["_id", "count", "extra", "name"]);
    assert_eq!(json_batch.rows.len(), 2);

    let ndjson = "{\"_id\":\"1\",\"v\":1}\n\n{\"_id\":\"2\",\"v\":2}\n";
    assert_eq!(detect_import_format(ndjson), ImportFormat::Ndjson);
    let docs = parse_import_json_documents(ndjson, None).unwrap();
    assert_eq!(docs.len(), 2);

    let csv_docs = parse_import_json_documents("a,b\n1,hello\n", Some(ImportFormat::Csv)).unwrap();
    assert_eq!(csv_docs.len(), 1);
    let parsed_doc: serde_json::Value = serde_json::from_str(&csv_docs[0]).unwrap();
    assert_eq!(parsed_doc["a"], "1");
    assert_eq!(parsed_doc["b"], "hello");

    // 3. Unterminated quoted CSV returns InvalidInput
    assert_eq!(
        parse_import_rows("a,b\n1,\"unterminated", Some(ImportFormat::Csv))
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
}

#[test]
fn mysql_explain_tree_preserves_operator_parens_and_spanner_parses_ms_duration() {
    let mysql_tree = "\
-> Limit: 10 row(s)  (cost=4.20 rows=10) (actual time=0.10..0.45 rows=10 loops=1)
    -> Aggregate: count(0)  (cost=3.10 rows=1) (actual time=0.08..0.40 rows=1 loops=1)
        -> Filter: ((a = 1) and (b = 2))  (cost=2.50 rows=5) (actual time=0.05..0.35 rows=5 loops=1)
            -> Table scan on users  (never executed)";

    let plan = parse_mysql_explain_tree(mysql_tree, EngineId::Mysql, true);
    assert_eq!(plan.root_nodes.len(), 1);
    let limit = &plan.root_nodes[0];
    assert_eq!(limit.node_type, "Limit: 10 row(s)");
    assert_eq!(limit.total_cost, Some(4.20));

    let agg = &limit.children[0];
    assert_eq!(agg.node_type, "Aggregate: count(0)");
    assert_eq!(agg.total_cost, Some(3.10));

    let filt = &agg.children[0];
    assert_eq!(filt.node_type, "Filter: ((a = 1) and (b = 2))");
    assert_eq!(filt.filter.as_deref(), Some("((a = 1) and (b = 2))"));
    assert_eq!(filt.actual_rows, Some(5.0));

    let scan = &filt.children[0];
    assert_eq!(scan.node_type, "Table scan on users");
    assert_eq!(scan.relation.as_deref(), Some("users"));
    assert_eq!(
        scan.extra.get("never_executed").map(String::as_str),
        Some("true")
    );

    let spanner_ms_json = r#"{
        "queryPlan": {
            "planNodes": [
                { "index": 0, "kind": "RELATIONAL", "displayName": "Distributed Union" }
            ]
        },
        "queryStats": { "elapsed_time": "1.23 ms" }
    }"#;
    let spanner_plan =
        parse_spanner_explain_json(spanner_ms_json, SqlDialect::SpannerGoogleSql, true).unwrap();
    assert_eq!(spanner_plan.execution_time_ms, Some(1.23));
}

#[test]
fn query_params_ignore_postgres_array_slices() {
    let sql = "SELECT arr[1:n], arr[lo:hi], arr[a[0]:hi], arr[(1+1):end_idx] FROM t WHERE id = :user_id AND cap = :limit";
    let specs = extract_query_params(sql, SqlDialect::Postgres);
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["user_id", "limit"]);

    let mut values = HashMap::new();
    values.insert("user_id".to_string(), ParamBindValue::Int(7));
    values.insert("limit".to_string(), ParamBindValue::Int(20));
    let bound = bind_query_params(sql, SqlDialect::Postgres, &values).unwrap();
    assert!(bound.contains("arr[1:n], arr[lo:hi], arr[a[0]:hi], arr[(1+1):end_idx]"));
    assert!(bound.contains("WHERE id = 7 AND cap = 20"));
}

#[test]
fn import_enforces_16mib_cap_bounded_preview_and_csv_wide_row_warnings() {
    // 1. 16 MiB cap enforced across preview, tabular parse, and document parse
    let oversized = "a".repeat(MAX_IMPORT_BYTES + 1);
    assert_eq!(
        preview_import_text(&oversized, Some(ImportFormat::Csv), 5)
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
    assert_eq!(
        parse_import_rows(&oversized, Some(ImportFormat::Csv))
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );
    assert_eq!(
        parse_import_json_documents(&oversized, Some(ImportFormat::Csv))
            .unwrap_err()
            .code(),
        "INVALID_INPUT"
    );

    // 2. Bounded CSV preview still counts all rows & detects extra columns past sample limit
    let csv = "id,name\n1,Alice\n2,Bob\n3,Carol,extra1\n4,Dave,extra1,extra2\n";
    let preview = preview_import_text(csv, Some(ImportFormat::Csv), 2).unwrap();
    assert_eq!(preview.sample_rows.len(), 2);
    assert_eq!(preview.estimated_rows, 4);
    assert_eq!(preview.warnings.len(), 1);
    assert!(preview.warnings[0].contains("2 CSV row(s)"));
    assert!(preview.warnings[0].contains("expected 2, max 4"));

    // 3. Bounded JSON array and NDJSON preview sample only N rows while counting all
    let json_arr = r#"[{"a":1},{"a":2},{"a":3},{"a":4},{"a":5}]"#;
    let json_prev = preview_import_text(json_arr, Some(ImportFormat::Json), 2).unwrap();
    assert_eq!(json_prev.sample_rows.len(), 2);
    assert_eq!(json_prev.estimated_rows, 5);
    assert!(json_prev.warnings.is_empty());

    let ndjson = "{\"a\":1}\n{\"a\":2}\n{\"a\":3}\n{\"a\":4}\n";
    let nd_prev = preview_import_text(ndjson, Some(ImportFormat::Ndjson), 2).unwrap();
    assert_eq!(nd_prev.sample_rows.len(), 2);
    assert_eq!(nd_prev.estimated_rows, 4);
}

#[test]
fn format_typed_sql_literal_handles_strict_types_empty_nulls_and_sqli_fallback() {
    // Integers
    assert_eq!(
        format_typed_sql_literal(Some("42"), Some("INT64"), SqlDialect::SpannerGoogleSql),
        "42"
    );
    assert_eq!(
        format_typed_sql_literal(
            Some("9007199254740993"),
            Some("BIGINT"),
            SqlDialect::Postgres
        ),
        "9007199254740993"
    );
    assert_eq!(
        format_typed_sql_literal(Some(""), Some("INTEGER"), SqlDialect::Sqlite),
        "NULL"
    );
    assert_eq!(
        format_typed_sql_literal(Some("1; DROP TABLE t"), Some("INT"), SqlDialect::Postgres),
        "'1; DROP TABLE t'"
    );

    // Floats & Decimals
    assert_eq!(
        format_typed_sql_literal(Some("3.14"), Some("REAL"), SqlDialect::Sqlite),
        "3.14"
    );
    assert_eq!(
        format_typed_sql_literal(
            Some("25000.00"),
            Some("NUMERIC(10, 2)"),
            SqlDialect::Postgres
        ),
        "25000.00"
    );
    assert_eq!(
        format_typed_sql_literal(Some("NaN"), Some("FLOAT64"), SqlDialect::SpannerGoogleSql),
        "'NaN'"
    );
    assert_eq!(
        format_typed_sql_literal(Some(""), Some("DOUBLE PRECISION"), SqlDialect::Mysql),
        "NULL"
    );

    // Booleans across SQLite (1/0) vs Postgres/MySQL/Spanner (TRUE/FALSE)
    assert_eq!(
        format_typed_sql_literal(Some("true"), Some("BOOLEAN"), SqlDialect::Sqlite),
        "1"
    );
    assert_eq!(
        format_typed_sql_literal(Some("false"), Some("BOOL"), SqlDialect::Sqlite),
        "0"
    );
    assert_eq!(
        format_typed_sql_literal(Some("true"), Some("TINYINT(1)"), SqlDialect::Mysql),
        "TRUE"
    );
    assert_eq!(
        format_typed_sql_literal(Some("false"), Some("BOOL"), SqlDialect::SpannerGoogleSql),
        "FALSE"
    );
    assert_eq!(
        format_typed_sql_literal(Some(""), Some("BOOLEAN"), SqlDialect::Postgres),
        "NULL"
    );
    assert_eq!(
        format_typed_sql_literal(Some("true OR 1=1"), Some("BOOL"), SqlDialect::Postgres),
        "'true OR 1=1'"
    );

    // Strings keep empty string as '' and escape properly
    assert_eq!(
        format_typed_sql_literal(Some(""), Some("TEXT"), SqlDialect::Postgres),
        "''"
    );
    assert_eq!(
        format_typed_sql_literal(None, Some("TEXT"), SqlDialect::Postgres),
        "NULL"
    );
}
