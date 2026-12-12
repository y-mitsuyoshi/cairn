use cairn_core::{split_statements, SqlDialect, StatementKind};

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
