use cairn_core::{
    format_sql, format_sql_literal, quote_sql_identifier, split_statements, SqlDialect,
    StatementKind,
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
