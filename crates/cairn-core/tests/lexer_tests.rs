use cairn_core::{
    format_sql, format_sql_literal, quote_sql_identifier, split_statements, statement_at_cursor,
    SqlDialect, StatementKind,
};

#[test]
fn splits_basic_statements_and_ignores_semicolons_in_strings_and_comments() {
    let sql = r#"
        -- leading comment with ; semicolon
        SELECT 'a;b''c;d' AS txt, "col;name" FROM users;
        /* outer /* nested ; comment */ still comment ; */
        SELECT 42;
        -- trailing comment only
    "#;

    let stmts = split_statements(sql, SqlDialect::Postgres);
    assert_eq!(stmts.len(), 2);
    assert_eq!(stmts[0].kind, StatementKind::Read);
    assert_eq!(stmts[0].first_keyword.as_deref(), Some("SELECT"));
    assert!(stmts[0].raw_slice.contains("'a;b''c;d'"));
    assert_eq!(stmts[1].kind, StatementKind::Read);
    assert_eq!(stmts[1].raw_slice, "SELECT 42");
}

#[test]
fn handles_postgres_dollar_quoted_functions() {
    let sql = r#"
        CREATE FUNCTION demo() RETURNS text AS $fn$
        BEGIN
            -- semicolon inside dollar quote must not split
            RETURN 'hello; world';
        END;
        $fn$ LANGUAGE plpgsql;
        SELECT $$another; -- not a comment; /* not nested */$$;
    "#;

    let stmts = split_statements(sql, SqlDialect::Postgres);
    assert_eq!(stmts.len(), 2);
    assert_eq!(stmts[0].kind, StatementKind::Ddl);
    assert_eq!(stmts[0].first_keyword.as_deref(), Some("CREATE"));
    assert!(stmts[0].raw_slice.contains("$fn$ LANGUAGE plpgsql"));
    assert_eq!(stmts[1].kind, StatementKind::Read);
    assert!(stmts[1].raw_slice.contains("/* not nested */"));
}

#[test]
fn handles_mysql_hash_comments_backticks_and_backslash_escapes() {
    let sql = r#"
        # MySQL hash comment; should not split
        SELECT 'it\'s a ; test' AS `col;1` FROM `my``table`;
        SHOW TABLES;
    "#;

    let stmts = split_statements(sql, SqlDialect::Mysql);
    assert_eq!(stmts.len(), 2);
    assert_eq!(stmts[0].kind, StatementKind::Read);
    assert!(stmts[0].raw_slice.contains("`my``table`"));
    assert_eq!(stmts[1].kind, StatementKind::Read);
    assert_eq!(stmts[1].first_keyword.as_deref(), Some("SHOW"));
}

#[test]
fn detects_cte_write_and_subquery_vs_top_level_where() {
    let cte_delete = "WITH doomed AS (SELECT id FROM logs WHERE age > 30) DELETE FROM logs";
    let stmts = split_statements(cte_delete, SqlDialect::Postgres);
    assert_eq!(stmts.len(), 1);
    assert_eq!(stmts[0].kind, StatementKind::Write);
    assert_eq!(stmts[0].first_keyword.as_deref(), Some("DELETE"));
    assert!(
        !stmts[0].has_where_clause,
        "WHERE inside CTE subquery must not count as top-level WHERE on DELETE"
    );

    let subquery_update = "UPDATE items SET price = (SELECT price FROM ref WHERE id = 1)";
    let stmts2 = split_statements(subquery_update, SqlDialect::Sqlite);
    assert_eq!(stmts2.len(), 1);
    assert_eq!(stmts2[0].kind, StatementKind::Write);
    assert!(!stmts2[0].has_where_clause);

    let safe_update = "UPDATE items SET price = 10 WHERE id = 42";
    let stmts3 = split_statements(safe_update, SqlDialect::Sqlite);
    assert_eq!(stmts3.len(), 1);
    assert!(stmts3[0].has_where_clause);
}

#[test]
fn classifies_explain_analyze_and_sqlite_pragmas_safely() {
    let sql = r#"
        EXPLAIN SELECT * FROM t;
        EXPLAIN ANALYZE DELETE FROM t;
        PRAGMA table_info(users);
        PRAGMA journal_mode = WAL;
        DROP TABLE legacy;
        TRUNCATE TABLE audit_tmp;
    "#;

    let stmts = split_statements(sql, SqlDialect::Sqlite);
    assert_eq!(stmts.len(), 6);
    assert_eq!(stmts[0].kind, StatementKind::Read);
    assert_eq!(stmts[1].kind, StatementKind::Write);
    assert_eq!(stmts[1].first_keyword.as_deref(), Some("DELETE"));
    assert!(!stmts[1].has_where_clause);
    assert_eq!(stmts[2].kind, StatementKind::Read);
    assert_eq!(stmts[3].kind, StatementKind::Write);
    assert_eq!(stmts[4].kind, StatementKind::Ddl);
    assert!(stmts[4].is_destructive_ddl);
    assert_eq!(stmts[5].kind, StatementKind::Ddl);
    assert!(stmts[5].is_destructive_ddl);
}

#[test]
fn blocks_non_nested_block_comment_bypass_on_mysql_sqlite_and_spanner() {
    let bypass = "SELECT /* /* */ 1; DROP TABLE users; -- */";

    for dialect in [
        SqlDialect::Mysql,
        SqlDialect::Sqlite,
        SqlDialect::SpannerGoogleSql,
    ] {
        let stmts = split_statements(bypass, dialect);
        assert_eq!(
            stmts.len(),
            2,
            "non-nested dialect {dialect:?} must close block comment at first `*/`"
        );
        assert_eq!(stmts[0].kind, StatementKind::Read);
        assert_eq!(stmts[1].kind, StatementKind::Ddl);
        assert_eq!(stmts[1].first_keyword.as_deref(), Some("DROP"));
        assert!(stmts[1].is_destructive_ddl);
    }

    // PostgreSQL & ANSI genuinely support nested block comments.
    let pg_stmts = split_statements(bypass, SqlDialect::Postgres);
    assert_eq!(pg_stmts.len(), 1);
    assert_eq!(pg_stmts[0].kind, StatementKind::Read);
}

#[test]
fn lexes_mysql_conditional_comments_as_executable_sql() {
    let drop_cond = "/*!50000 DROP TABLE users */";
    let stmts = split_statements(drop_cond, SqlDialect::Mysql);
    assert_eq!(stmts.len(), 1);
    assert_eq!(stmts[0].kind, StatementKind::Ddl);
    assert_eq!(stmts[0].first_keyword.as_deref(), Some("DROP"));
    assert!(stmts[0].is_destructive_ddl);

    let piggyback = "SELECT 1 /*! ; DELETE FROM orders */";
    let stmts2 = split_statements(piggyback, SqlDialect::Mysql);
    assert_eq!(stmts2.len(), 2);
    assert_eq!(stmts2[0].kind, StatementKind::Read);
    assert_eq!(stmts2[1].kind, StatementKind::Write);
    assert_eq!(stmts2[1].first_keyword.as_deref(), Some("DELETE"));
    assert!(!stmts2[1].has_where_clause);

    let benign = "SELECT /*!50000 SQL_NO_CACHE */ id FROM orders";
    let stmts3 = split_statements(benign, SqlDialect::Mysql);
    assert_eq!(stmts3.len(), 1);
    assert_eq!(stmts3[0].kind, StatementKind::Read);
}

#[test]
fn detects_postgres_data_modifying_ctes_and_cte_column_lists() {
    let dml_cte_no_where = "WITH deleted AS (DELETE FROM users RETURNING *) SELECT * FROM deleted";
    let stmts = split_statements(dml_cte_no_where, SqlDialect::Postgres);
    assert_eq!(stmts.len(), 1);
    assert_eq!(stmts[0].kind, StatementKind::Write);
    assert_eq!(stmts[0].first_keyword.as_deref(), Some("DELETE"));
    assert!(!stmts[0].has_where_clause);

    let dml_cte_where =
        "WITH updated AS (UPDATE users SET active = false WHERE id = 7 RETURNING *) SELECT * FROM updated";
    let stmts_w = split_statements(dml_cte_where, SqlDialect::Postgres);
    assert_eq!(stmts_w.len(), 1);
    assert_eq!(stmts_w[0].kind, StatementKind::Write);
    assert_eq!(stmts_w[0].first_keyword.as_deref(), Some("UPDATE"));
    assert!(stmts_w[0].has_where_clause);

    let explain_dml_cte =
        "EXPLAIN (ANALYZE) WITH d AS (DELETE FROM audit_log RETURNING *) SELECT * FROM d";
    let stmts_ex = split_statements(explain_dml_cte, SqlDialect::Postgres);
    assert_eq!(stmts_ex.len(), 1);
    assert_eq!(stmts_ex[0].kind, StatementKind::Write);
    assert_eq!(stmts_ex[0].first_keyword.as_deref(), Some("DELETE"));

    // CTE column lists + CTE named `select` must not trick classifier into Read.
    let cte_cols = "WITH cte(a, b) AS (SELECT 1, 2), select AS (SELECT 3) DELETE FROM items";
    let stmts_cols = split_statements(cte_cols, SqlDialect::Postgres);
    assert_eq!(stmts_cols.len(), 1);
    assert_eq!(stmts_cols[0].kind, StatementKind::Write);
    assert_eq!(stmts_cols[0].first_keyword.as_deref(), Some("DELETE"));
    assert!(!stmts_cols[0].has_where_clause);
}

#[test]
fn enforces_sqlite_pragma_allowlist_and_leading_parentheses() {
    let sql = r#"
        PRAGMA main.table_info(users);
        PRAGMA foreign_key_list(orders);
        PRAGMA quick_check;
        PRAGMA query_only(0);
        PRAGMA wal_checkpoint(TRUNCATE);
        PRAGMA writable_schema(1);
        PRAGMA optimize;
        (SELECT 1) UNION (SELECT 2);
    "#;

    let stmts = split_statements(sql, SqlDialect::Sqlite);
    assert_eq!(stmts.len(), 8);
    assert_eq!(stmts[0].kind, StatementKind::Read);
    assert_eq!(stmts[1].kind, StatementKind::Read);
    assert_eq!(stmts[2].kind, StatementKind::Read);
    assert_eq!(stmts[3].kind, StatementKind::Write);
    assert_eq!(stmts[4].kind, StatementKind::Write);
    assert_eq!(stmts[5].kind, StatementKind::Write);
    assert_eq!(stmts[6].kind, StatementKind::Write);
    assert_eq!(stmts[7].kind, StatementKind::Read);
    assert_eq!(stmts[7].first_keyword.as_deref(), Some("SELECT"));
}

#[test]
fn handles_spanner_googlesql_and_postgres_escape_strings() {
    let spanner_sql = r#"
        # GoogleSQL hash comment; do not split
        SELECT 'it\'s; fine', "also\"; fine", """multi;line""" FROM `Singers`;
        SELECT '''triple;single''' FROM `Albums`;
    "#;
    let stmts = split_statements(spanner_sql, SqlDialect::SpannerGoogleSql);
    assert_eq!(stmts.len(), 2);
    assert_eq!(stmts[0].kind, StatementKind::Read);
    assert_eq!(stmts[1].kind, StatementKind::Read);

    let pg_escape = r"SELECT E'escaped\'quote; not split' AS txt; SELECT 2;";
    let pg_stmts = split_statements(pg_escape, SqlDialect::Postgres);
    assert_eq!(pg_stmts.len(), 2);
    assert_eq!(pg_stmts[0].kind, StatementKind::Read);
    assert_eq!(pg_stmts[1].raw_slice, "SELECT 2");
}

#[test]
fn quotes_identifiers_and_formats_literals_safely_per_dialect() {
    assert_eq!(
        quote_sql_identifier("public.users", SqlDialect::Postgres),
        "\"public\".\"users\""
    );
    assert_eq!(
        quote_sql_identifier("my_db.orders", SqlDialect::Mysql),
        "`my_db`.`orders`"
    );
    assert_eq!(
        quote_sql_identifier("Singers", SqlDialect::SpannerGoogleSql),
        "`Singers`"
    );
    assert_eq!(
        quote_sql_identifier("bad\"col\0name", SqlDialect::Sqlite),
        "\"bad\"\"colname\""
    );
    assert_eq!(
        quote_sql_identifier("bad`col", SqlDialect::Mysql),
        "`bad``col`"
    );

    assert_eq!(format_sql_literal(None, SqlDialect::Postgres), "NULL");
    assert_eq!(
        format_sql_literal(Some("O'Brien"), SqlDialect::Postgres),
        "'O''Brien'"
    );
    // Backslash-escape injection defense for MySQL & Spanner GoogleSQL:
    assert_eq!(
        format_sql_literal(Some(r"foo\' OR 1=1--"), SqlDialect::Mysql),
        r"'foo\\'' OR 1=1--'"
    );
    assert_eq!(
        format_sql_literal(Some("C:\\temp\\\0"), SqlDialect::SpannerGoogleSql),
        r"'C:\\temp\\'"
    );
}

#[test]
fn formats_sql_preserving_comments_literals_and_dollar_quotes() {
    let raw = "select id, name from users where active = true and score >= 10 -- keep; comment\norder by id desc;";
    let formatted = format_sql(raw, SqlDialect::Postgres);
    assert!(
        formatted.contains("SELECT id, name\nFROM users\nWHERE active = TRUE\n  AND score >= 10")
    );
    assert!(formatted.contains("-- keep; comment\nORDER BY id DESC;"));

    let pg_fn = "select $$select not_uppercased;$$, a::text from t where x != 1;";
    let fmt_pg = format_sql(pg_fn, SqlDialect::Postgres);
    assert!(fmt_pg.contains("$$select not_uppercased;$$"));
    assert!(fmt_pg.contains("a::text"));
    assert!(fmt_pg.contains("x != 1"));
}

#[test]
fn preserves_mysql_conditional_comment_closing_delimiters_on_split() {
    let s1 = split_statements("SELECT /*!50000 1 */", SqlDialect::Mysql);
    assert_eq!(s1.len(), 1);
    assert_eq!(s1[0].kind, StatementKind::Read);
    assert_eq!(s1[0].raw_slice, "SELECT /*!50000 1 */");

    let ddl = "CREATE TABLE t (id INT) /*!40100 DEFAULT CHARSET=utf8mb4 */; SELECT 2;";
    let s2 = split_statements(ddl, SqlDialect::Mysql);
    assert_eq!(s2.len(), 2);
    assert_eq!(s2[0].kind, StatementKind::Ddl);
    assert_eq!(
        s2[0].raw_slice,
        "CREATE TABLE t (id INT) /*!40100 DEFAULT CHARSET=utf8mb4 */"
    );
    assert_eq!(s2[1].raw_slice, "SELECT 2");

    let wrapped = split_statements("/*!50000 DROP TABLE users */", SqlDialect::Mysql);
    assert_eq!(wrapped.len(), 1);
    assert_eq!(wrapped[0].raw_slice, "/*!50000 DROP TABLE users */");
    assert_eq!(wrapped[0].kind, StatementKind::Ddl);
    assert!(wrapped[0].is_destructive_ddl);

    let leading_cond = split_statements("/*!50000 SELECT 1 */ FROM t", SqlDialect::Mysql);
    assert_eq!(leading_cond.len(), 1);
    assert_eq!(leading_cond[0].kind, StatementKind::Read);
    assert_eq!(leading_cond[0].raw_slice, "/*!50000 SELECT 1 */ FROM t");

    // Cross-semicolon split inside conditional comment must not leave a stray unmatched `*/`.
    let piggy = split_statements("SELECT 1 /*! ; DELETE FROM orders */", SqlDialect::Mysql);
    assert_eq!(piggy.len(), 2);
    assert_eq!(piggy[0].raw_slice, "SELECT 1");
    assert_eq!(piggy[1].raw_slice, "DELETE FROM orders");
    assert_eq!(piggy[1].kind, StatementKind::Write);
}

#[test]
fn blocks_round2_policy_bypasses_in_explain_nested_cte_spanner_raw_and_select_into() {
    // 1. EXPLAIN ANALYZE with unrecognized or non-read inner verbs fails closed (never Read)
    let pg_exec = split_statements(
        "EXPLAIN ANALYZE EXECUTE my_write_plan",
        SqlDialect::Postgres,
    );
    assert_eq!(pg_exec.len(), 1);
    assert_eq!(pg_exec[0].kind, StatementKind::Unknown);

    let pg_opts_exec = split_statements(
        "EXPLAIN (ANALYZE, BUFFERS) EXECUTE my_write_plan",
        SqlDialect::Postgres,
    );
    assert_eq!(pg_opts_exec.len(), 1);
    assert_eq!(pg_opts_exec[0].kind, StatementKind::Unknown);

    let mysql_replace = split_statements(
        "EXPLAIN ANALYZE REPLACE INTO users VALUES (1, 'a')",
        SqlDialect::Mysql,
    );
    assert_eq!(mysql_replace.len(), 1);
    assert_eq!(mysql_replace[0].kind, StatementKind::Write);

    let explain_call = split_statements("EXPLAIN ANALYZE CALL wipe_data()", SqlDialect::Mysql);
    assert_eq!(explain_call.len(), 1);
    assert_eq!(explain_call[0].kind, StatementKind::Write);

    // 2. Deeply nested data-modifying CTEs cannot bypass Read-Only or missing-WHERE guards
    let nested_del =
        "WITH a AS (WITH b AS (DELETE FROM t RETURNING *) SELECT * FROM b) SELECT * FROM a";
    let stmts_del = split_statements(nested_del, SqlDialect::Postgres);
    assert_eq!(stmts_del.len(), 1);
    assert_eq!(stmts_del[0].kind, StatementKind::Write);
    assert_eq!(stmts_del[0].first_keyword.as_deref(), Some("DELETE"));
    assert!(!stmts_del[0].has_where_clause);

    let nested_upd =
        "WITH a AS (WITH b AS (SELECT 1) UPDATE t SET v = 2 WHERE id = 9 RETURNING *) SELECT * FROM a";
    let stmts_upd = split_statements(nested_upd, SqlDialect::Postgres);
    assert_eq!(stmts_upd.len(), 1);
    assert_eq!(stmts_upd[0].kind, StatementKind::Write);
    assert_eq!(stmts_upd[0].first_keyword.as_deref(), Some("UPDATE"));
    assert!(stmts_upd[0].has_where_clause);

    // 3. Spanner GoogleSQL raw strings do NOT escape closing quote via trailing backslash
    for raw_sql in [
        r"SELECT r'C:\'; DROP TABLE t;",
        r#"SELECT R"C:\"; DROP TABLE t;"#,
        r"SELECT r'''C:\'''; DROP TABLE t;",
        r#"SELECT rb'C:\', br"D:\"; DROP TABLE t;"#,
    ] {
        let stmts = split_statements(raw_sql, SqlDialect::SpannerGoogleSql);
        assert_eq!(
            stmts.len(),
            2,
            "Spanner raw string must not swallow `; DROP TABLE t;` in `{raw_sql}`"
        );
        assert_eq!(stmts[0].kind, StatementKind::Read);
        assert_eq!(stmts[1].kind, StatementKind::Ddl);
        assert!(stmts[1].is_destructive_ddl);
    }

    // 4. PostgreSQL `SELECT ... INTO <tbl> FROM ...` classifies as Write
    let sel_into = split_statements(
        "SELECT * INTO new_tbl FROM src WHERE active = true",
        SqlDialect::Postgres,
    );
    assert_eq!(sel_into.len(), 1);
    assert_eq!(sel_into[0].kind, StatementKind::Write);

    let normal_sel = split_statements("SELECT id, 'into' AS label FROM src", SqlDialect::Postgres);
    assert_eq!(normal_sel.len(), 1);
    assert_eq!(normal_sel[0].kind, StatementKind::Read);
}

#[test]
fn format_sql_preserves_params_numbers_prefixed_literals_table_star_and_left_right_funcs() {
    let param_sql = "select :id, :id::int, a::text, @v := 1 from users where id = :user_id";
    let fmt_param = format_sql(param_sql, SqlDialect::Postgres);
    assert!(
        fmt_param.contains("SELECT :id, :id::int, a::text"),
        "{fmt_param}"
    );
    assert!(fmt_param.contains(":= 1"), "{fmt_param}");
    assert!(fmt_param.contains("WHERE id = :user_id"), "{fmt_param}");

    let num_sql = "select 0x1A, 0b1010, 1.5e-3, 1e-5, .25 from metrics";
    let fmt_num = format_sql(num_sql, SqlDialect::Mysql);
    assert!(
        fmt_num.contains("SELECT 0x1A, 0b1010, 1.5e-3, 1e-5, .25"),
        "{fmt_num}"
    );

    let lit_sql = "select X'1A', B'01', N'txt', E'a\\'b', r'raw', U&'uni' from dual";
    let fmt_lit = format_sql(lit_sql, SqlDialect::Postgres);
    assert!(fmt_lit.contains("X'1A'"), "{fmt_lit}");
    assert!(fmt_lit.contains("B'01'"), "{fmt_lit}");
    assert!(fmt_lit.contains("N'txt'"), "{fmt_lit}");
    assert!(fmt_lit.contains(r"E'a\'b'"), "{fmt_lit}");
    assert!(fmt_lit.contains("r'raw'"), "{fmt_lit}");
    assert!(fmt_lit.contains("U&'uni'"), "{fmt_lit}");

    let star_and_fn =
        "select t.*, left(a, 2), right(b, 3) from t left join u on t.id = u.id right outer join v on u.id = v.id";
    let fmt_sf = format_sql(star_and_fn, SqlDialect::Postgres);
    assert!(
        fmt_sf.contains("SELECT t.*, LEFT(a, 2), RIGHT(b, 3)"),
        "{fmt_sf}"
    );
    assert!(fmt_sf.contains("\nLEFT JOIN u"), "{fmt_sf}");
    assert!(fmt_sf.contains("\nRIGHT OUTER JOIN v"), "{fmt_sf}");
}

#[test]
fn classifies_mariadb_analyze_queries_as_read_and_table_analyze_as_ddl() {
    for read_sql in [
        "ANALYZE SELECT * FROM orders",
        "ANALYZE WITH recent AS (SELECT id FROM orders) SELECT * FROM recent",
        "ANALYZE FORMAT=JSON SELECT * FROM orders WHERE id = 1",
        "ANALYZE FORMAT = JSON WITH c AS (SELECT 1) SELECT * FROM c",
    ] {
        let stmts = split_statements(read_sql, SqlDialect::Mysql);
        assert_eq!(stmts.len(), 1, "expected 1 stmt for `{read_sql}`");
        assert_eq!(
            stmts[0].kind,
            StatementKind::Read,
            "MariaDB query-plan ANALYZE must be Read: `{read_sql}`"
        );
    }

    // Mutating inner queries under ANALYZE must still fail closed as Write.
    let mut_cte = split_statements(
        "ANALYZE WITH d AS (DELETE FROM orders RETURNING *) SELECT * FROM d",
        SqlDialect::Postgres,
    );
    assert_eq!(mut_cte[0].kind, StatementKind::Write);

    let sel_into = split_statements(
        "ANALYZE SELECT * INTO orders_bak FROM orders",
        SqlDialect::Postgres,
    );
    assert_eq!(sel_into[0].kind, StatementKind::Write);

    // Table statistics ANALYZE remains DDL across MySQL/Postgres/SQLite.
    for ddl_sql in [
        "ANALYZE TABLE orders",
        "ANALYZE LOCAL TABLE orders",
        "ANALYZE orders",
        "ANALYZE VERBOSE orders",
        "ANALYZE",
    ] {
        let stmts = split_statements(ddl_sql, SqlDialect::Mysql);
        assert_eq!(stmts.len(), 1, "expected 1 stmt for `{ddl_sql}`");
        assert_eq!(
            stmts[0].kind,
            StatementKind::Ddl,
            "table-stats ANALYZE must remain DDL: `{ddl_sql}`"
        );
    }
}

#[test]
fn round4_h2_mariadb_executable_conditional_comments_cannot_bypass_policy() {
    let drop_stmt = split_statements("/*M! DROP TABLE users */", SqlDialect::Mysql);
    assert_eq!(drop_stmt.len(), 1);
    assert_eq!(drop_stmt[0].kind, StatementKind::Ddl);
    assert!(drop_stmt[0].is_destructive_ddl);
    assert_eq!(drop_stmt[0].first_keyword.as_deref(), Some("DROP"));

    let versioned_del = split_statements("/*M!100001 DELETE FROM audit_logs */", SqlDialect::Mysql);
    assert_eq!(versioned_del.len(), 1);
    assert_eq!(versioned_del[0].kind, StatementKind::Write);
    assert_eq!(versioned_del[0].first_keyword.as_deref(), Some("DELETE"));
    assert!(!versioned_del[0].has_where_clause);

    let multi = split_statements(
        "SELECT 1; /*M!100500 INSERT INTO stealth VALUES (1) */",
        SqlDialect::Mysql,
    );
    assert_eq!(multi.len(), 2);
    assert_eq!(multi[0].kind, StatementKind::Read);
    assert_eq!(multi[1].kind, StatementKind::Write);
    assert_eq!(multi[1].first_keyword.as_deref(), Some("INSERT"));
}

#[test]
fn round4_m3_multi_cte_risk_escalation_and_mariadb_analyze_dml() {
    // Second CTE has unguarded DELETE while first CTE is only INSERT -> must escalate to DELETE without WHERE
    let multi_cte = "WITH a AS (INSERT INTO audit VALUES (1) RETURNING id), \
        b AS (DELETE FROM users RETURNING *) SELECT * FROM a";
    let stmts = split_statements(multi_cte, SqlDialect::Postgres);
    assert_eq!(stmts.len(), 1);
    assert_eq!(stmts[0].kind, StatementKind::Write);
    assert_eq!(stmts[0].first_keyword.as_deref(), Some("DELETE"));
    assert!(!stmts[0].has_where_clause);

    // Outer INSERT must not mask an inner CTE's unguarded UPDATE without WHERE
    let masked = "WITH u AS (UPDATE accounts SET balance = 0 RETURNING id) \
        INSERT INTO log SELECT id FROM u";
    let stmts2 = split_statements(masked, SqlDialect::Postgres);
    assert_eq!(stmts2.len(), 1);
    assert_eq!(stmts2[0].kind, StatementKind::Write);
    assert_eq!(stmts2[0].first_keyword.as_deref(), Some("UPDATE"));
    assert!(!stmts2[0].has_where_clause);

    // MariaDB `ANALYZE DELETE/UPDATE/INSERT/REPLACE` executes inner DML and must classify as Write
    for (sql, expected_kw, expect_where) in [
        ("ANALYZE DELETE FROM users", "DELETE", false),
        ("ANALYZE UPDATE users SET active = 0", "UPDATE", false),
        (
            "ANALYZE UPDATE users SET active = 0 WHERE id = 1",
            "UPDATE",
            true,
        ),
        (
            "ANALYZE INSERT INTO users(name) VALUES ('a')",
            "INSERT",
            false,
        ),
        (
            "ANALYZE REPLACE INTO users(id) VALUES (1)",
            "REPLACE",
            false,
        ),
    ] {
        let res = split_statements(sql, SqlDialect::Mysql);
        assert_eq!(res.len(), 1, "expected 1 stmt for `{sql}`");
        assert_eq!(
            res[0].kind,
            StatementKind::Write,
            "expected Write for `{sql}`"
        );
        assert_eq!(res[0].first_keyword.as_deref(), Some(expected_kw));
        assert_eq!(res[0].has_where_clause, expect_where);
    }
}

#[test]
fn round4_new_dialects_quoting_comments_and_write_classification() {
    // ClickHouse: backticks, backslash escape, OPTIMIZE/SYSTEM/KILL as Write
    assert_eq!(
        quote_sql_identifier("analytics.events", SqlDialect::ClickHouse),
        "`analytics`.`events`"
    );
    assert_eq!(
        format_sql_literal(Some(r"a\b'c"), SqlDialect::ClickHouse),
        r"'a\\b''c'"
    );
    for ch_write in [
        "OPTIMIZE TABLE events FINAL",
        "SYSTEM FLUSH LOGS",
        "KILL QUERY WHERE query_id = 'abc' SYNC",
    ] {
        let s = split_statements(ch_write, SqlDialect::ClickHouse);
        assert_eq!(s[0].kind, StatementKind::Write, "{ch_write}");
    }

    // BigQuery: `#` comments, raw strings, backticks, EXPORT/LOAD as Write
    assert_eq!(
        quote_sql_identifier("proj.dataset.tbl", SqlDialect::BigQuery),
        "`proj`.`dataset`.`tbl`"
    );
    let bq = split_statements(
        "# comment ; ignored\nSELECT r'C:\\'; DROP TABLE t;",
        SqlDialect::BigQuery,
    );
    assert_eq!(bq.len(), 2);
    assert_eq!(bq[0].kind, StatementKind::Read);
    assert_eq!(bq[1].kind, StatementKind::Ddl);
    assert_eq!(
        split_statements(
            "EXPORT DATA OPTIONS(uri='gs://b/*') AS SELECT 1",
            SqlDialect::BigQuery
        )[0]
        .kind,
        StatementKind::Write
    );

    // CQL: `//` comments, `$$...$$` dollar quotes, double-quotes, `BEGIN BATCH` = Write
    assert_eq!(
        quote_sql_identifier("ks.events", SqlDialect::Cql),
        "\"ks\".\"events\""
    );
    let cql = split_statements(
        "// cql comment ; ignored\nSELECT $$a;b$$ FROM ks.tbl; BEGIN BATCH INSERT INTO ks.tbl (id) VALUES (1) APPLY BATCH;",
        SqlDialect::Cql,
    );
    assert_eq!(cql.len(), 2);
    assert_eq!(cql[0].kind, StatementKind::Read);
    assert_eq!(cql[1].kind, StatementKind::Write);
    assert_eq!(cql[1].first_keyword.as_deref(), Some("BEGIN"));

    // T-SQL: `[bracket]` idents with `]]` escape, nested block comments, EXEC/DBCC/BACKUP
    assert_eq!(
        quote_sql_identifier("dbo.my]table", SqlDialect::TSql),
        "[dbo].[my]]table]"
    );
    let tsql = split_statements(
        "/* outer /* inner ; */ still */ SELECT [a;b] FROM [dbo].[my]]table]; EXEC dbo.sp_wipe; BACKUP DATABASE app TO DISK = 'x';",
        SqlDialect::TSql,
    );
    assert_eq!(tsql.len(), 3);
    assert_eq!(tsql[0].kind, StatementKind::Read);
    assert_eq!(tsql[1].kind, StatementKind::Write);
    assert_eq!(tsql[2].kind, StatementKind::Ddl);
}

#[test]
fn round4_statement_at_cursor_locates_exact_statement_across_boundaries() {
    assert!(statement_at_cursor("   -- only comment\n", 5, SqlDialect::Postgres).is_none());

    let script = "-- header\nSELECT 1;\nSELECT '日本語';\nDELETE FROM t WHERE id = 2;";
    let s1_start = script.find("SELECT 1").unwrap();
    let s1_semi_after = s1_start + "SELECT 1;".len();
    let s2_start = script.find("SELECT '日本語'").unwrap();
    let s3_start = script.find("DELETE FROM").unwrap();

    // Leading comment -> statement 0
    let (idx, stmt) = statement_at_cursor(script, 0, SqlDialect::Postgres).unwrap();
    assert_eq!(idx, 0);
    assert_eq!(stmt.raw_slice, "SELECT 1");

    // Immediately after `;` on same line -> still statement 0
    let (idx, stmt) = statement_at_cursor(script, s1_semi_after, SqlDialect::Postgres).unwrap();
    assert_eq!(idx, 0);
    assert_eq!(stmt.raw_slice, "SELECT 1");

    // Inside UTF-8 statement 1 (including mid-character byte offset clamping)
    let jp_offset = script.find('日').unwrap() + 1; // intentionally mid-UTF8 byte
    let (idx, stmt) = statement_at_cursor(script, jp_offset, SqlDialect::Postgres).unwrap();
    assert_eq!(idx, 1);
    assert_eq!(stmt.raw_slice, "SELECT '日本語'");

    // Inside statement 2 and past EOF
    let (idx, stmt) = statement_at_cursor(script, s2_start, SqlDialect::Postgres).unwrap();
    assert_eq!(idx, 1);
    assert_eq!(stmt.kind, StatementKind::Read);

    let (idx, stmt) = statement_at_cursor(script, s3_start + 5, SqlDialect::Postgres).unwrap();
    assert_eq!(idx, 2);
    assert_eq!(stmt.kind, StatementKind::Write);

    let (idx, stmt) = statement_at_cursor(script, script.len() + 99, SqlDialect::Postgres).unwrap();
    assert_eq!(idx, 2);
    assert_eq!(stmt.raw_slice, "DELETE FROM t WHERE id = 2");

    // Semicolon on its own line stays with preceding statement, line after moves to next
    let multiline_semi = "SELECT 1\n;\n  SELECT 2;";
    let semi_pos = multiline_semi.find(';').unwrap();
    assert_eq!(
        statement_at_cursor(multiline_semi, semi_pos, SqlDialect::Postgres)
            .unwrap()
            .0,
        0
    );
    assert_eq!(
        statement_at_cursor(multiline_semi, semi_pos + 2, SqlDialect::Postgres)
            .unwrap()
            .0,
        1
    );
}

#[test]
fn round5_p0_mysql_n_prefixed_escape_and_sqlite_attach_vacuum_into() {
    // MySQL `N'\''` must honor backslash escape so trailing `INTO OUTFILE` or `; DROP TABLE` cannot hide
    let n_outfile = split_statements(
        r"SELECT N'\'' INTO OUTFILE '/tmp/pwn' -- '",
        SqlDialect::Mysql,
    );
    assert_eq!(n_outfile.len(), 1);
    assert_eq!(n_outfile[0].kind, StatementKind::Write);

    let n_drop = split_statements(r"SELECT N'\''; DROP TABLE users; -- '", SqlDialect::Mysql);
    assert_eq!(n_drop.len(), 2);
    assert_eq!(n_drop[0].kind, StatementKind::Read);
    assert_eq!(n_drop[1].kind, StatementKind::Ddl);
    assert!(n_drop[1].is_destructive_ddl);

    // SQLite ATTACH / DETACH / VACUUM INTO must be Write + destructive
    let attach = split_statements(
        "ATTACH DATABASE '/tmp/cairn.sqlite' AS s",
        SqlDialect::Sqlite,
    );
    assert_eq!(attach.len(), 1);
    assert_eq!(attach[0].kind, StatementKind::Write);
    assert!(attach[0].is_destructive_ddl);

    let detach = split_statements("DETACH DATABASE s", SqlDialect::Sqlite);
    assert_eq!(detach.len(), 1);
    assert_eq!(detach[0].kind, StatementKind::Write);
    assert!(detach[0].is_destructive_ddl);

    let vacuum_into = split_statements("VACUUM INTO '/tmp/overwrite.db'", SqlDialect::Sqlite);
    assert_eq!(vacuum_into.len(), 1);
    assert_eq!(vacuum_into[0].kind, StatementKind::Write);
    assert!(vacuum_into[0].is_destructive_ddl);

    let plain_vacuum = split_statements("VACUUM", SqlDialect::Sqlite);
    assert_eq!(plain_vacuum.len(), 1);
    assert_eq!(plain_vacuum[0].kind, StatementKind::Ddl);
    assert!(!plain_vacuum[0].is_destructive_ddl);
}
