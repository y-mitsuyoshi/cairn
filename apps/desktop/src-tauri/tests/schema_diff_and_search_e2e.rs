#![allow(clippy::unwrap_used, clippy::expect_used)]

use cairn_core::{CairnError, EnvironmentTag, SchemaDiffObjectKind, SqlDialect};
use cairn_desktop_lib::commands::{
    connect_sqlite_impl, diff_schemas_ipc_impl, execute_sql_impl, introspect_schema_impl,
    search_database_fulltext_impl, set_connection_read_only_impl, ConnectSqliteRequest,
    DatabaseSearchMatchKind, DatabaseSearchRequest, DatabaseSearchScope, DiffSchemasIpcRequest,
    ExecuteSqlRequest,
};
use cairn_desktop_lib::state::AppState;
use tempfile::tempdir;

#[tokio::test]
async fn diff_schemas_ipc_live_sqlite_added_modified_dropped_and_destructive_toggle() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    // Connect two live in-memory SQLite databases: source (desired) and target (to migrate).
    let source_conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: None,
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();

    let target_conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: None,
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();

    // Seed desired schema on `source_conn`.
    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: source_conn.connection_id,
            sql: "CREATE TABLE users (\
                    id INTEGER PRIMARY KEY, \
                    email TEXT NOT NULL, \
                    role TEXT NOT NULL DEFAULT 'member'\
                  ); \
                  CREATE UNIQUE INDEX idx_users_email ON users (email); \
                  CREATE TABLE projects (\
                    id INTEGER PRIMARY KEY, \
                    owner_id INTEGER NOT NULL, \
                    title TEXT NOT NULL\
                  );"
            .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    // Seed older schema on `target_conn` (different email type/nullability, missing role,
    // extra legacy_code column + idx_users_legacy index, missing projects table, extra obsolete_logs).
    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: target_conn.connection_id,
            sql: "CREATE TABLE users (\
                    id INTEGER PRIMARY KEY, \
                    email VARCHAR(64), \
                    legacy_code TEXT\
                  ); \
                  CREATE INDEX idx_users_legacy ON users (legacy_code); \
                  CREATE TABLE obsolete_logs (\
                    id INTEGER PRIMARY KEY, \
                    msg TEXT\
                  );"
            .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    // Put both connections in Read-Only mode to prove diff_schemas_ipc works cleanly in Read-Only.
    set_connection_read_only_impl(&state, source_conn.connection_id, true)
        .await
        .unwrap();
    set_connection_read_only_impl(&state, target_conn.connection_id, true)
        .await
        .unwrap();

    // 1. Default safe mode (`include_destructive: false`).
    let safe_report = diff_schemas_ipc_impl(
        &state,
        DiffSchemasIpcRequest {
            source_connection_id: Some(source_conn.connection_id),
            target_connection_id: Some(target_conn.connection_id),
            source_snapshot: None,
            target_snapshot: None,
            dialect: None,
            include_destructive: Some(false),
        },
    )
    .await
    .unwrap();

    assert_eq!(safe_report.dialect, SqlDialect::Sqlite);
    assert_eq!(safe_report.summary.tables_added, 1);
    assert_eq!(safe_report.summary.tables_removed, 1);
    assert_eq!(safe_report.summary.tables_modified, 1);
    assert_eq!(safe_report.summary.columns_added, 1);
    assert_eq!(safe_report.summary.columns_removed, 1);
    assert_eq!(safe_report.summary.columns_modified, 1);
    assert_eq!(safe_report.summary.indexes_changed, 2);
    assert_eq!(safe_report.summary.destructive_count, 3);

    // Non-destructive DDL is in combined_sql.
    assert!(safe_report
        .combined_sql
        .contains("CREATE TABLE \"projects\""));
    assert!(safe_report
        .combined_sql
        .contains("ALTER TABLE \"users\" ADD COLUMN \"role\" TEXT NOT NULL DEFAULT 'member';"));
    assert!(safe_report
        .combined_sql
        .contains("-- SQLite requires table rebuild to alter column \"email\""));
    assert!(safe_report
        .combined_sql
        .contains("CREATE UNIQUE INDEX \"idx_users_email\" ON \"users\" (\"email\");"));

    // Destructive DDL is reported in `items` with `destructive == true` but OMITTED from `combined_sql`.
    assert!(!safe_report.combined_sql.contains("DROP TABLE"));
    assert!(!safe_report.combined_sql.contains("DROP COLUMN"));
    assert!(!safe_report.combined_sql.contains("DROP INDEX"));
    assert!(safe_report.items.iter().any(|i| {
        i.destructive
            && i.object_kind == SchemaDiffObjectKind::Table
            && i.migration_sql
                .contains("DROP TABLE IF EXISTS \"obsolete_logs\";")
    }));
    assert!(safe_report.items.iter().any(|i| {
        i.destructive
            && i.object_kind == SchemaDiffObjectKind::Column
            && i.migration_sql
                .contains("ALTER TABLE \"users\" DROP COLUMN \"legacy_code\";")
    }));
    assert!(safe_report.items.iter().any(|i| {
        i.destructive
            && i.object_kind == SchemaDiffObjectKind::Index
            && i.migration_sql
                .contains("DROP INDEX IF EXISTS \"idx_users_legacy\";")
    }));

    // 2. Destructive enabled (`include_destructive: true`).
    let full_report = diff_schemas_ipc_impl(
        &state,
        DiffSchemasIpcRequest {
            source_connection_id: Some(source_conn.connection_id),
            target_connection_id: Some(target_conn.connection_id),
            source_snapshot: None,
            target_snapshot: None,
            dialect: None,
            include_destructive: Some(true),
        },
    )
    .await
    .unwrap();

    assert!(full_report
        .combined_sql
        .contains("DROP TABLE IF EXISTS \"obsolete_logs\";"));
    assert!(full_report
        .combined_sql
        .contains("ALTER TABLE \"users\" DROP COLUMN \"legacy_code\";"));
    assert!(full_report
        .combined_sql
        .contains("DROP INDEX IF EXISTS \"idx_users_legacy\";"));

    // 3. Snapshot-only diff with dialect override (`postgres`) works without live connections.
    let src_snap = introspect_schema_impl(&state, source_conn.connection_id)
        .await
        .unwrap();
    let tgt_snap = introspect_schema_impl(&state, target_conn.connection_id)
        .await
        .unwrap();
    let pg_report = diff_schemas_ipc_impl(
        &state,
        DiffSchemasIpcRequest {
            source_connection_id: None,
            target_connection_id: None,
            source_snapshot: Some(src_snap.clone()),
            target_snapshot: Some(tgt_snap),
            dialect: Some("postgres".to_string()),
            include_destructive: Some(false),
        },
    )
    .await
    .unwrap();
    assert_eq!(pg_report.dialect, SqlDialect::Postgres);
    assert!(pg_report
        .combined_sql
        .contains("ALTER TABLE \"main\".\"users\" ALTER COLUMN \"email\" TYPE TEXT;"));

    // 4. Identical snapshot produces zero diff.
    let zero_report = diff_schemas_ipc_impl(
        &state,
        DiffSchemasIpcRequest {
            source_connection_id: None,
            target_connection_id: None,
            source_snapshot: Some(src_snap.clone()),
            target_snapshot: Some(src_snap),
            dialect: Some("sqlite".to_string()),
            include_destructive: Some(false),
        },
    )
    .await
    .unwrap();
    assert!(zero_report.items.is_empty());
    assert!(zero_report.combined_sql.is_empty());

    // 5. Missing source returns InvalidInput.
    let err = diff_schemas_ipc_impl(
        &state,
        DiffSchemasIpcRequest {
            source_connection_id: None,
            target_connection_id: Some(target_conn.connection_id),
            source_snapshot: None,
            target_snapshot: None,
            dialect: None,
            include_destructive: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, CairnError::InvalidInput(_)));
}

#[tokio::test]
async fn search_database_fulltext_live_sqlite_objects_data_wildcards_and_sqli_safety() {
    let dir = tempdir().unwrap();
    let state = AppState::in_memory_for_test(dir.path().join("spill")).unwrap();

    let conn = connect_sqlite_impl(
        &state,
        ConnectSqliteRequest {
            file_path: Some(":memory:".to_string()),
            profile_id: None,
            environment: Some(EnvironmentTag::Development),
            read_only: Some(false),
        },
    )
    .await
    .unwrap();

    execute_sql_impl(
        &state,
        ExecuteSqlRequest {
            connection_id: conn.connection_id,
            sql: "CREATE TABLE customers (\
                    id INTEGER PRIMARY KEY, \
                    full_name TEXT NOT NULL, \
                    email TEXT NOT NULL, \
                    notes TEXT\
                  ); \
                  INSERT INTO customers(id, full_name, email, notes) VALUES \
                    (1, 'Alice Smith', 'alice@example.com', '100% discount_vip ''quoted'' \\backslash'), \
                    (2, 'Bob Jones', 'bob@example.com', '1000 discountXvip regular'), \
                    (3, 'CaseMixed', 'mixed@example.com', 'SecretTagAlpha'); \
                  CREATE TABLE orders (\
                    id INTEGER PRIMARY KEY, \
                    customer_id INTEGER NOT NULL REFERENCES customers(id), \
                    promo_code TEXT, \
                    status TEXT\
                  ); \
                  CREATE INDEX idx_orders_promo ON orders (promo_code); \
                  INSERT INTO orders(id, customer_id, promo_code, status) VALUES \
                    (10, 1, 'ALICE-2026', 'shipped'), \
                    (11, 2, 'WINTER-50', 'pending'); \
                  CREATE VIEW active_vip_customers AS \
                    SELECT id, full_name FROM customers WHERE notes LIKE '%vip%';"
                .to_string(),
            confirmed_dangerous: Some(false),
            request_id: None,
            params: None,
        },
    )
    .await
    .unwrap();

    // Enable Read-Only mode and verify fulltext search works cleanly in Read-Only mode.
    set_connection_read_only_impl(&state, conn.connection_id, true)
        .await
        .unwrap();

    // 1. Multi-table data search ("alice") finds matches in both `customers` and `orders`.
    let alice_res = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "alice".to_string(),
            scope: Some(DatabaseSearchScope::All),
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(alice_res.tables_scanned, 2);
    assert!(alice_res.matches.iter().any(|m| {
        m.kind == DatabaseSearchMatchKind::Data
            && m.table == "customers"
            && m.row_key_column.as_deref() == Some("id")
            && m.row_key_value.as_deref() == Some("1")
    }));
    assert!(alice_res.matches.iter().any(|m| {
        m.kind == DatabaseSearchMatchKind::Data
            && m.table == "orders"
            && m.column.as_deref() == Some("promo_code")
            && m.row_key_column.as_deref() == Some("id")
            && m.row_key_value.as_deref() == Some("10")
    }));

    // Verify camelCase JSON DTO contract for frontend.
    let json = serde_json::to_value(&alice_res).unwrap();
    assert!(json.get("tablesScanned").is_some());
    assert!(json.get("elapsedMs").is_some());
    let first_data = json["matches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["kind"] == "data")
        .unwrap();
    assert!(first_data.get("rowKeyColumn").is_some());
    assert!(first_data.get("rowKeyValue").is_some());
    assert!(first_data.get("matchedText").is_some());

    // 2. Object-only search finds columns, indexes, and view DDL without scanning data.
    let obj_promo = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "promo".to_string(),
            scope: Some(DatabaseSearchScope::Objects),
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(obj_promo.tables_scanned, 0);
    assert!(obj_promo
        .matches
        .iter()
        .all(|m| m.kind == DatabaseSearchMatchKind::Object));
    assert!(obj_promo
        .matches
        .iter()
        .any(|m| m.object_type.as_deref() == Some("column")
            && m.column.as_deref() == Some("promo_code")));
    assert!(
        obj_promo
            .matches
            .iter()
            .any(|m| m.object_type.as_deref() == Some("index")
                && m.matched_text == "idx_orders_promo")
    );

    let view_ddl_hit = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "LIKE '%vip%'".to_string(),
            scope: Some(DatabaseSearchScope::Objects),
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert!(view_ddl_hit.matches.iter().any(|m| {
        m.kind == DatabaseSearchMatchKind::Object
            && m.table == "active_vip_customers"
            && m.object_type.as_deref() == Some("view_ddl")
    }));

    // 3. LIKE wildcard escaping (`%`, `_`, `\`) — must NOT act as SQL LIKE wildcards!
    let pct_res = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "100%".to_string(),
            scope: Some(DatabaseSearchScope::Data),
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(pct_res.matches.len(), 1);
    assert_eq!(pct_res.matches[0].row_key_value.as_deref(), Some("1"));

    let underscore_res = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "discount_vip".to_string(),
            scope: Some(DatabaseSearchScope::Data),
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(underscore_res.matches.len(), 1);
    assert_eq!(
        underscore_res.matches[0].row_key_value.as_deref(),
        Some("1")
    );

    let backslash_res = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "\\backslash".to_string(),
            scope: Some(DatabaseSearchScope::Data),
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(backslash_res.matches.len(), 1);
    assert_eq!(backslash_res.matches[0].row_key_value.as_deref(), Some("1"));

    // 4. SQL injection safety: single-quote OR injection & stacked DROP TABLE must never execute.
    let sqli_or = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "' OR 1=1 --".to_string(),
            scope: Some(DatabaseSearchScope::Data),
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert!(sqli_or.matches.is_empty());
    assert!(sqli_or.warnings.is_empty());

    let sqli_drop = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "'; DROP TABLE customers; --".to_string(),
            scope: Some(DatabaseSearchScope::Data),
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert!(sqli_drop.matches.is_empty());

    // Confirm `customers` table is completely intact after SQLi attempt.
    let intact = introspect_schema_impl(&state, conn.connection_id)
        .await
        .unwrap();
    assert!(intact.namespaces[0]
        .tables
        .iter()
        .any(|t| t.name == "customers"));

    // 5. Case-sensitive vs case-insensitive matching.
    let cs_miss = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "secrettagalpha".to_string(),
            scope: Some(DatabaseSearchScope::Data),
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: Some(true),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert!(cs_miss.matches.is_empty());

    let cs_hit = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "SecretTagAlpha".to_string(),
            scope: Some(DatabaseSearchScope::Data),
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: Some(true),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(cs_hit.matches.len(), 1);
    assert_eq!(cs_hit.matches[0].row_key_value.as_deref(), Some("3"));

    // 6. Strict input validation & truncation clamping.
    let empty_err = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "   ".to_string(),
            scope: None,
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: None,
            request_id: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(empty_err, CairnError::InvalidInput(_)));

    let too_long_err = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "a".repeat(257),
            scope: None,
            max_tables: None,
            max_matches_per_table: None,
            max_total_matches: None,
            case_sensitive: None,
            request_id: None,
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(too_long_err, CairnError::InvalidInput(_)));

    let capped = search_database_fulltext_impl(
        &state,
        DatabaseSearchRequest {
            connection_id: conn.connection_id,
            query: "a".to_string(),
            scope: Some(DatabaseSearchScope::Data),
            max_tables: Some(9999),
            max_matches_per_table: Some(9999),
            max_total_matches: Some(1),
            case_sensitive: Some(false),
            request_id: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(capped.matches.len(), 1);
    assert!(capped.truncated);
}
