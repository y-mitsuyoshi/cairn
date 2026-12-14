//! Deterministic, 100% offline/Air-Gapped-compatible SQLite Interactive Demo Database
//! and local SQLite path ergonomics for first-run onboarding.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cairn_core::{
    ensure_spill_dir, CairnError, CairnResult, DataSourceDriver, EngineId, EnvironmentTag,
    ExecutionContext, Paradigm, RelationalDriver, RelationalSchema,
};
use cairn_drivers_sql::SqliteDriver;
use cairn_store::SavedQuery;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::commands::{disconnect_source_impl, register_connection_pub, ConnectResponse};
use crate::state::AppState;
use crate::updater::is_symlink_or_reparse_point;

/// Filename of the deterministic demo SQLite database stored inside `app_data_dir`.
pub const DEMO_DB_FILENAME: &str = "cairn-demo-ecommerce.sqlite";
/// Filename of the user's suggested local scratch SQLite database inside `app_data_dir`.
pub const SCRATCH_DB_FILENAME: &str = "cairn-scratch.sqlite";

const DEMO_PROFILE_ID: Uuid = Uuid::from_u128(0xca12_de00_0000_4000_8000_0000_0000_0001);
const DEMO_SNIPPET_IDS: [Uuid; 5] = [
    Uuid::from_u128(0xca12_de01_0001_4000_8000_0000_0000_0001),
    Uuid::from_u128(0xca12_de01_0002_4000_8000_0000_0000_0002),
    Uuid::from_u128(0xca12_de01_0003_4000_8000_0000_0000_0003),
    Uuid::from_u128(0xca12_de01_0004_4000_8000_0000_0000_0004),
    Uuid::from_u128(0xca12_de01_0005_4000_8000_0000_0000_0005),
];

const STARTER_SQL: &str = "SELECT\n  o.id,\n  o.order_number,\n  c.full_name,\n  c.tier,\n  c.external_snowflake_id,\n  o.status,\n  o.total_amount,\n  o.shipping_json,\n  o.ordered_at\nFROM orders o\nJOIN customers c ON c.id = o.customer_id\nWHERE o.id >= 1\nORDER BY o.id DESC;";

/// Optional request payload for `connect_demo_sqlite`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectDemoSqliteRequest {
    #[serde(default)]
    pub reset: Option<bool>,
    #[serde(default)]
    pub read_only: Option<bool>,
}

/// Response returned by `connect_demo_sqlite` containing active connection, schema,
/// auto-run starter SQL, count of upserted Demo Showcase snippets, and resolved DB path.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectDemoSqliteResponse {
    pub connection: ConnectResponse,
    pub schema: RelationalSchema,
    pub starter_sql: String,
    pub seeded_query_count: usize,
    pub demo_path: String,
}

/// OS-aware local SQLite path hints returned by `get_sqlite_path_hints`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlitePathHintsResponse {
    pub data_dir: String,
    pub scratch_db_path: String,
    pub demo_db_path: String,
}

/// Resolve the OS user home directory, preferring `USERPROFILE` on Windows so Git Bash/MSYS2
/// `HOME` variables never misdirect native Windows paths.
pub fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
            .map(PathBuf::from)
    }
}

/// Normalize a user-supplied SQLite file path:
/// - Trims surrounding whitespace
/// - Strips matching outer `"..."` or `'...'` quotes (e.g. from Windows Explorer "Copy as path")
/// - Expands leading `~/` or `~\` to the user's home directory
/// - Preserves `":memory:"` and empty inputs untouched
pub fn normalize_sqlite_path(raw: &str) -> String {
    let mut trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed = trimmed[1..trimmed.len() - 1].trim();
    }

    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(":memory:") {
        return trimmed.to_string();
    }

    if trimmed == "~" {
        if let Some(home) = user_home_dir() {
            return home.to_string_lossy().into_owned();
        }
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        if let Some(home) = user_home_dir() {
            return home.join(rest).to_string_lossy().into_owned();
        }
    }

    trimmed.to_string()
}

/// Return OS-appropriate data directory and suggested local scratch/demo SQLite paths.
pub fn get_sqlite_path_hints_impl(state: &AppState) -> SqlitePathHintsResponse {
    let data_dir = state.resolve_data_dir();
    let scratch_db_path = data_dir.join(SCRATCH_DB_FILENAME);
    let demo_db_path = data_dir.join(DEMO_DB_FILENAME);
    SqlitePathHintsResponse {
        data_dir: data_dir.to_string_lossy().into_owned(),
        scratch_db_path: scratch_db_path.to_string_lossy().into_owned(),
        demo_db_path: demo_db_path.to_string_lossy().into_owned(),
    }
}

fn demo_saved_queries() -> Vec<SavedQuery> {
    vec![
        SavedQuery {
            id: DEMO_SNIPPET_IDS[0],
            title: "1. Recent Orders Overview".to_string(),
            description: Some(
                "220 orders joined with customers: showcases BigInt snowflake IDs, JSON shipping payloads, Float64 totals, and Column Stats."
                    .to_string(),
            ),
            folder: Some("Demo Showcase".to_string()),
            engine: Some(EngineId::Sqlite),
            profile_id: None,
            paradigm: Paradigm::Relational,
            query_text: STARTER_SQL.to_string(),
            tags: vec!["demo".to_string(), "orders".to_string()],
            params_schema_json: None,
            pinned: true,
            created_at_ms: 0,
            updated_at_ms: 0,
        },
        SavedQuery {
            id: DEMO_SNIPPET_IDS[1],
            title: "2. Parameterized Customer Filter (:tier & :min_total)".to_string(),
            description: Some(
                "Exercises the lexer-safe Parameterized Query modal with :tier (e.g. enterprise) and :min_total (e.g. 500)."
                    .to_string(),
            ),
            folder: Some("Demo Showcase".to_string()),
            engine: Some(EngineId::Sqlite),
            profile_id: None,
            paradigm: Paradigm::Relational,
            query_text: "SELECT\n  c.id,\n  c.full_name,\n  c.tier,\n  c.region,\n  o.order_number,\n  o.total_amount,\n  o.status\nFROM customers c\nJOIN orders o ON o.customer_id = c.id\nWHERE c.tier = :tier\n  AND o.total_amount >= :min_total\nORDER BY o.total_amount DESC;"
                .to_string(),
            tags: vec!["demo".to_string(), "params".to_string()],
            params_schema_json: None,
            pinned: true,
            created_at_ms: 0,
            updated_at_ms: 0,
        },
        SavedQuery {
            id: DEMO_SNIPPET_IDS[2],
            title: "3. EXPLAIN Multi-Table Index Plan".to_string(),
            description: Some(
                "Run Visual EXPLAIN to inspect indexed joins across customers, orders, order_items, and products."
                    .to_string(),
            ),
            folder: Some("Demo Showcase".to_string()),
            engine: Some(EngineId::Sqlite),
            profile_id: None,
            paradigm: Paradigm::Relational,
            query_text: "SELECT\n  c.region,\n  p.category,\n  COUNT(oi.id) AS line_items,\n  ROUND(SUM(oi.line_total), 2) AS gross_sales\nFROM orders o\nJOIN customers c ON c.id = o.customer_id\nJOIN order_items oi ON oi.order_id = o.id\nJOIN products p ON p.id = oi.product_id\nWHERE o.status = 'fulfilled'\n  AND c.tier = 'enterprise'\nGROUP BY c.region, p.category\nORDER BY gross_sales DESC;"
                .to_string(),
            tags: vec!["demo".to_string(), "explain".to_string()],
            params_schema_json: None,
            pinned: true,
            created_at_ms: 0,
            updated_at_ms: 0,
        },
        SavedQuery {
            id: DEMO_SNIPPET_IDS[3],
            title: "4. Browse All 480 Order Items (Editable PK & Paging)".to_string(),
            description: Some(
                "Spans 3 Arrow IPC pages at 200 rows/page for Continuous Virtual Scroll, Jump-to-Row, and Staged Diff Edit."
                    .to_string(),
            ),
            folder: Some("Demo Showcase".to_string()),
            engine: Some(EngineId::Sqlite),
            profile_id: None,
            paradigm: Paradigm::Relational,
            query_text: "SELECT\n  id,\n  order_id,\n  product_id,\n  quantity,\n  unit_price,\n  discount_pct,\n  line_total\nFROM order_items\nORDER BY id ASC;"
                .to_string(),
            tags: vec!["demo".to_string(), "paging".to_string(), "editing".to_string()],
            params_schema_json: None,
            pinned: true,
            created_at_ms: 0,
            updated_at_ms: 0,
        },
        SavedQuery {
            id: DEMO_SNIPPET_IDS[4],
            title: "5. Binary Blobs, JSON & BigInt Inspector".to_string(),
            description: Some(
                "Inspect 32-byte avatar_digest HEX dumps, nested preferences_json with ~10% NULLs, fixed decimal strings, and >2^53 snowflake IDs."
                    .to_string(),
            ),
            folder: Some("Demo Showcase".to_string()),
            engine: Some(EngineId::Sqlite),
            profile_id: None,
            paradigm: Paradigm::Relational,
            query_text: "SELECT\n  id,\n  external_snowflake_id,\n  full_name,\n  tier,\n  credit_limit,\n  preferences_json,\n  avatar_digest,\n  created_at\nFROM customers\nORDER BY id ASC;"
                .to_string(),
            tags: vec!["demo".to_string(), "binary".to_string(), "json".to_string()],
            params_schema_json: None,
            pinned: true,
            created_at_ms: 0,
            updated_at_ms: 0,
        },
    ]
}

fn deterministic_hex_blob(seed: usize, byte_len: usize) -> String {
    let mut hex = String::with_capacity(byte_len * 2);
    let mut acc = (seed as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0xca12_cafe_1234_5678;
    for idx in 0..byte_len {
        acc = acc
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add((idx as u64).wrapping_mul(1_442_695_040_888_963_407) | 1);
        let byte = ((acc >> 33) & 0xff) as u8;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn build_customers_insert_sql() -> String {
    const FIRST_NAMES: [&str; 10] = [
        "Aiko", "Liam", "Maya", "Noah", "Sora", "Elena", "Kenji", "Chloe", "Mateo", "Hana",
    ];
    const LAST_NAMES: [&str; 8] = [
        "Tanaka",
        "Patel",
        "Nakamura",
        "Chen",
        "Silva",
        "Kowalski",
        "Okafor",
        "Lindqvist",
    ];
    const TIERS: [&str; 4] = ["enterprise", "pro", "starter", "free"];
    const REGIONS: [&str; 4] = ["us-west", "us-east", "eu-central", "ap-northeast"];
    const CREDITS: [&str; 4] = ["25000.00", "10000.00", "2500.00", "500.00"];

    let mut sql = String::with_capacity(20_480);
    sql.push_str(
        "INSERT INTO customers (\
            id, external_snowflake_id, email, full_name, tier, region, \
            lifetime_value_cents, credit_limit, is_active, preferences_json, \
            avatar_digest, created_at\
         ) VALUES ",
    );

    for i in 1usize..=80 {
        if i > 1 {
            sql.push_str(", ");
        }
        let first = FIRST_NAMES[(i - 1) % FIRST_NAMES.len()];
        let last = LAST_NAMES[((i - 1) / 2 + (i - 1)) % LAST_NAMES.len()];
        let tier_idx = (i - 1) % TIERS.len();
        let tier = TIERS[tier_idx];
        let region = REGIONS[(i * 3) % REGIONS.len()];
        let credit = CREDITS[tier_idx];
        let snowflake_id: i64 = 9_007_199_254_740_993_i64 + (i as i64) * 104_729_i64;
        let ltv_cents = match tier_idx {
            0 => 450_000 + (i as i64) * 12_350,
            1 => 140_000 + (i as i64) * 4_200,
            2 => 38_000 + (i as i64) * 1_150,
            _ => 4_500 + (i as i64) * 250,
        };
        let is_active = if i % 11 == 0 { 0 } else { 1 };
        let prefs_sql = if i % 10 == 0 {
            "NULL".to_string()
        } else {
            let theme = if i % 2 == 0 { "dark" } else { "light" };
            let slack = if tier_idx <= 1 { "true" } else { "false" };
            format!(
                "'{{\"theme\":\"{theme}\",\"alerts\":{{\"email\":true,\"slack\":{slack}}},\"region\":\"{region}\"}}'"
            )
        };
        let digest = deterministic_hex_blob(i, 32);
        let month = ((i - 1) % 12) + 1;
        let day = ((i * 5) % 28) + 1;
        let hour = (i * 3) % 24;
        let _ = write!(
            sql,
            "({i}, {snowflake_id}, '{first_l}.{last_l}.{i}@demo.cairn.dev', '{first} {last}', \
             '{tier}', '{region}', {ltv_cents}, '{credit}', {is_active}, {prefs_sql}, \
             X'{digest}', '2025-{month:02}-{day:02}T{hour:02}:15:00Z')",
            first_l = first.to_ascii_lowercase(),
            last_l = last.to_ascii_lowercase(),
        );
    }

    sql
}

fn build_products_insert_sql() -> String {
    const CATEGORIES: [&str; 5] = [
        "compute",
        "storage",
        "networking",
        "security",
        "observability",
    ];
    const ADJECTIVES: [&str; 9] = [
        "Aurora", "Basalt", "Cinder", "Delta", "Echo", "Fjord", "Granite", "Helios", "Ion",
    ];
    const NOUNS: [&str; 5] = ["Node", "Vault", "Mesh", "Shield", "Pulse"];

    let mut sql = String::with_capacity(10_240);
    sql.push_str(
        "INSERT INTO products (\
            id, sku, name, category, unit_price, stock_qty, metadata_json, checksum_blob, updated_at\
         ) VALUES ",
    );

    for i in 1usize..=45 {
        if i > 1 {
            sql.push_str(", ");
        }
        let cat_idx = (i - 1) % CATEGORIES.len();
        let category = CATEGORIES[cat_idx];
        let adj = ADJECTIVES[(i - 1) % ADJECTIVES.len()];
        let noun = NOUNS[cat_idx];
        let unit_price = 19.0 + ((i * 37) % 480) as f64 + ((i % 4) as f64) * 0.25;
        let stock_qty = 15 + ((i * 29) % 450);
        let checksum = deterministic_hex_blob(1_000 + i, 24);
        let month = ((i - 1) % 12) + 1;
        let day = ((i * 3) % 28) + 1;
        let _ = write!(
            sql,
            "({i}, 'CRN-{cat_code}-{i:03}', '{adj} {noun} {i}', '{category}', {unit_price:.2}, \
             {stock_qty}, '{{\"sla\":\"99.99%\",\"tier\":\"v{}\",\"tags\":[\"{category}\",\"cloud\"]}}', \
             X'{checksum}', '2026-{month:02}-{day:02}T12:00:00Z')",
            (i % 3) + 1,
            cat_code = category[..3].to_ascii_uppercase(),
        );
    }

    sql
}

fn build_orders_and_items_insert_sql() -> (String, String) {
    const STATUSES: [&str; 5] = ["fulfilled", "processing", "shipped", "pending", "refunded"];
    const CURRENCIES: [&str; 3] = ["USD", "EUR", "JPY"];
    const CARRIERS: [&str; 4] = ["DHL", "FedEx", "UPS", "Yamato"];

    let mut orders_sql = String::with_capacity(32_768);
    orders_sql.push_str(
        "INSERT INTO orders (\
            id, order_number, customer_id, status, currency, subtotal, tax_amount, \
            total_amount, shipping_json, ordered_at\
         ) VALUES ",
    );

    let mut items_sql = String::with_capacity(32_768);
    items_sql.push_str(
        "INSERT INTO order_items (\
            id, order_id, product_id, quantity, unit_price, discount_pct, line_total\
         ) VALUES ",
    );

    let mut item_id = 0usize;
    for order_id in 1usize..=220 {
        let items_for_order = if order_id <= 40 { 3 } else { 2 };
        let mut subtotal = 0.0_f64;

        for slot in 0..items_for_order {
            item_id += 1;
            if item_id > 1 {
                items_sql.push_str(", ");
            }
            let product_id = ((order_id * 7 + slot * 11) % 45) + 1;
            let qty = ((order_id + slot) % 5) + 1;
            let unit_price =
                19.0 + ((product_id * 37) % 480) as f64 + ((product_id % 4) as f64) * 0.25;
            let discount_pct = match (order_id + slot) % 4 {
                0 => 0.0,
                1 => 5.0,
                2 => 10.0,
                _ => 15.0,
            };
            let raw_line = (qty as f64) * unit_price * (1.0 - discount_pct / 100.0);
            let line_total = (raw_line * 100.0).round() / 100.0;
            subtotal += line_total;

            let _ = write!(
                items_sql,
                "({item_id}, {order_id}, {product_id}, {qty}, {unit_price:.2}, {discount_pct:.1}, {line_total:.2})"
            );
        }

        let subtotal = (subtotal * 100.0).round() / 100.0;
        let tax_amount = (subtotal * 0.085 * 100.0).round() / 100.0;
        let total_amount = ((subtotal + tax_amount) * 100.0).round() / 100.0;

        if order_id > 1 {
            orders_sql.push_str(", ");
        }
        let customer_id = ((order_id * 13) % 80) + 1;
        let status = STATUSES[(order_id - 1) % STATUSES.len()];
        let currency = CURRENCIES[(order_id - 1) % CURRENCIES.len()];
        let shipping_sql = if order_id % 8 == 0 {
            "NULL".to_string()
        } else {
            let carrier = CARRIERS[order_id % CARRIERS.len()];
            let priority = if order_id % 3 == 0 {
                "express"
            } else {
                "standard"
            };
            format!(
                "'{{\"carrier\":\"{carrier}\",\"priority\":\"{priority}\",\"tracking\":\"TRK-{order_id:06}\"}}'"
            )
        };
        let month = ((order_id - 1) % 12) + 1;
        let day = ((order_id * 7) % 28) + 1;
        let hour = (order_id * 5) % 24;
        let minute = (order_id * 11) % 60;
        let _ = write!(
            orders_sql,
            "({order_id}, 'ORD-2026-{order_id:04}', {customer_id}, '{status}', '{currency}', \
             {subtotal:.2}, {tax_amount:.2}, {total_amount:.2}, {shipping_sql}, \
             '2026-{month:02}-{day:02}T{hour:02}:{minute:02}:00Z')"
        );
    }

    (orders_sql, items_sql)
}

async fn seed_demo_schema_and_data(driver: &SqliteDriver) -> CairnResult<()> {
    let ctx = ExecutionContext::new(DEMO_PROFILE_ID, EnvironmentTag::Development, false)
        .with_confirmed_dangerous(true);

    let ddl_statements: [&str; 12] = [
        "CREATE TABLE IF NOT EXISTS customers (\
            id INTEGER PRIMARY KEY, \
            external_snowflake_id INTEGER NOT NULL UNIQUE, \
            email TEXT NOT NULL UNIQUE, \
            full_name TEXT NOT NULL, \
            tier TEXT NOT NULL, \
            region TEXT NOT NULL, \
            lifetime_value_cents INTEGER NOT NULL, \
            credit_limit TEXT NOT NULL, \
            is_active INTEGER NOT NULL, \
            preferences_json TEXT, \
            avatar_digest BLOB NOT NULL, \
            created_at TEXT NOT NULL\
        )",
        "CREATE INDEX IF NOT EXISTS idx_customers_tier_region ON customers(tier, region)",
        "CREATE INDEX IF NOT EXISTS idx_customers_created_at ON customers(created_at)",
        "CREATE TABLE IF NOT EXISTS products (\
            id INTEGER PRIMARY KEY, \
            sku TEXT NOT NULL UNIQUE, \
            name TEXT NOT NULL, \
            category TEXT NOT NULL, \
            unit_price REAL NOT NULL, \
            stock_qty INTEGER NOT NULL, \
            metadata_json TEXT NOT NULL, \
            checksum_blob BLOB NOT NULL, \
            updated_at TEXT NOT NULL\
        )",
        "CREATE INDEX IF NOT EXISTS idx_products_category ON products(category)",
        "CREATE TABLE IF NOT EXISTS orders (\
            id INTEGER PRIMARY KEY, \
            order_number TEXT NOT NULL UNIQUE, \
            customer_id INTEGER NOT NULL REFERENCES customers(id), \
            status TEXT NOT NULL, \
            currency TEXT NOT NULL, \
            subtotal REAL NOT NULL, \
            tax_amount REAL NOT NULL, \
            total_amount REAL NOT NULL, \
            shipping_json TEXT, \
            ordered_at TEXT NOT NULL\
        )",
        "CREATE INDEX IF NOT EXISTS idx_orders_customer_id ON orders(customer_id)",
        "CREATE INDEX IF NOT EXISTS idx_orders_status_date ON orders(status, ordered_at)",
        "CREATE TABLE IF NOT EXISTS order_items (\
            id INTEGER PRIMARY KEY, \
            order_id INTEGER NOT NULL REFERENCES orders(id) ON DELETE CASCADE, \
            product_id INTEGER NOT NULL REFERENCES products(id), \
            quantity INTEGER NOT NULL, \
            unit_price REAL NOT NULL, \
            discount_pct REAL NOT NULL, \
            line_total REAL NOT NULL\
        )",
        "CREATE INDEX IF NOT EXISTS idx_order_items_order_id ON order_items(order_id)",
        "CREATE INDEX IF NOT EXISTS idx_order_items_product_id ON order_items(product_id)",
        "CREATE VIEW IF NOT EXISTS v_customer_revenue AS \
         SELECT c.id AS customer_id, c.full_name, c.tier, c.region, \
                COUNT(o.id) AS order_count, \
                ROUND(COALESCE(SUM(o.total_amount), 0.0), 2) AS total_revenue \
         FROM customers c \
         LEFT JOIN orders o ON o.customer_id = c.id \
         GROUP BY c.id, c.full_name, c.tier, c.region",
    ];

    let customers_sql = build_customers_insert_sql();
    let products_sql = build_products_insert_sql();
    let (orders_sql, order_items_sql) = build_orders_and_items_insert_sql();

    driver.execute_query(&ctx, "BEGIN").await?;
    let tx_res: CairnResult<()> = async {
        for ddl in ddl_statements {
            driver.execute_query(&ctx, ddl).await?;
        }
        driver.execute_query(&ctx, &customers_sql).await?;
        driver.execute_query(&ctx, &products_sql).await?;
        driver.execute_query(&ctx, &orders_sql).await?;
        driver.execute_query(&ctx, &order_items_sql).await?;
        driver.execute_query(&ctx, "ANALYZE").await?;
        driver.execute_query(&ctx, "COMMIT").await?;
        Ok(())
    }
    .await;

    if let Err(err) = tx_res {
        let _ = driver.execute_query(&ctx, "ROLLBACK").await;
        return Err(err);
    }

    Ok(())
}

fn schema_has_demo_tables(schema: &RelationalSchema) -> bool {
    let required = ["customers", "products", "orders", "order_items"];
    let table_names: Vec<&str> = schema
        .namespaces
        .iter()
        .flat_map(|ns| ns.tables.iter().map(|t| t.name.as_str()))
        .collect();
    required.iter().all(|name| table_names.contains(name))
}

fn sqlite_sidecar_paths(path: &Path) -> [PathBuf; 3] {
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let mut shm = path.as_os_str().to_os_string();
    shm.push("-shm");
    [path.to_path_buf(), PathBuf::from(wal), PathBuf::from(shm)]
}

fn reject_symlink_or_reparse(path: &Path) -> CairnResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse_point(&meta) {
                return Err(CairnError::policy_denied(format!(
                    "refusing to access symlink or reparse point `{}`",
                    path.display()
                )));
            }
            if !meta.file_type().is_file() {
                return Err(CairnError::invalid_input(format!(
                    "demo SQLite path `{}` must be a regular file",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(CairnError::io(err)),
    }
}

fn reject_sqlite_and_sidecar_symlinks(path: &Path) -> CairnResult<()> {
    for candidate in sqlite_sidecar_paths(path) {
        reject_symlink_or_reparse(&candidate)?;
    }
    Ok(())
}

/// Remove the demo SQLite file and its `-wal`/`-shm` sidecars after rejecting symlinks/reparse points.
/// Returns `Ok(true)` if all files were removed or absent, or `Ok(false)` if an external lock
/// prevented deletion (allowing transactional in-place DROP + re-seed fallback).
fn remove_sqlite_file_and_sidecars(path: &Path) -> CairnResult<bool> {
    reject_sqlite_and_sidecar_symlinks(path)?;
    let mut all_removed = true;
    for candidate in sqlite_sidecar_paths(path) {
        match fs::remove_file(&candidate) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => {
                all_removed = false;
            }
        }
    }
    Ok(all_removed)
}

fn tighten_demo_file_permissions(path: &Path) -> CairnResult<()> {
    reject_sqlite_and_sidecar_symlinks(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o600);
        for candidate in sqlite_sidecar_paths(path) {
            if let Ok(meta) = fs::symlink_metadata(&candidate) {
                if !is_symlink_or_reparse_point(&meta) && meta.file_type().is_file() {
                    let _ = fs::set_permissions(&candidate, perms.clone());
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

async fn open_sqlite_file_blocking(
    path: &Path,
    read_only: bool,
    spill_dir: PathBuf,
) -> CairnResult<SqliteDriver> {
    let owned = path.to_path_buf();
    tokio::task::spawn_blocking(move || SqliteDriver::open_file(&owned, read_only, Some(spill_dir)))
        .await
        .map_err(|e| CairnError::internal(format!("SQLite open worker task failed: {e}")))?
}

async fn drop_demo_schema_objects(driver: &SqliteDriver) -> CairnResult<()> {
    let ctx = ExecutionContext::new(DEMO_PROFILE_ID, EnvironmentTag::Development, false);
    let drops = [
        "DROP VIEW IF EXISTS v_customer_revenue",
        "DROP TABLE IF EXISTS order_items",
        "DROP TABLE IF EXISTS orders",
        "DROP TABLE IF EXISTS products",
        "DROP TABLE IF EXISTS customers",
    ];
    driver.execute_query(&ctx, "BEGIN").await?;
    let tx_res: CairnResult<()> = async {
        for stmt in drops {
            driver.execute_query(&ctx, stmt).await?;
        }
        driver.execute_query(&ctx, "COMMIT").await?;
        Ok(())
    }
    .await;
    if let Err(err) = tx_res {
        let _ = driver.execute_query(&ctx, "ROLLBACK").await;
        return Err(err);
    }
    Ok(())
}

async fn close_active_demo_connections(state: &AppState) {
    let demo_conn_ids: Vec<Uuid> = {
        let conns = state.connections.read().await;
        conns
            .iter()
            .filter(|(_, conn)| conn.profile_id == DEMO_PROFILE_ID)
            .map(|(id, _)| *id)
            .collect()
    };
    for conn_id in demo_conn_ids {
        let _ = disconnect_source_impl(state, conn_id).await;
    }
}

async fn open_or_seed_file_demo(
    demo_path: &Path,
    reset: bool,
    read_only: bool,
    spill_dir: PathBuf,
) -> CairnResult<(SqliteDriver, RelationalSchema)> {
    let prep_path = demo_path.to_path_buf();
    let is_regular = tokio::task::spawn_blocking(move || -> CairnResult<bool> {
        if let Some(parent) = prep_path.parent() {
            ensure_spill_dir(parent)?;
        }
        reject_sqlite_and_sidecar_symlinks(&prep_path)?;
        let regular = fs::symlink_metadata(&prep_path)
            .map(|m| !is_symlink_or_reparse_point(&m) && m.file_type().is_file())
            .unwrap_or(false);
        Ok(regular)
    })
    .await
    .map_err(|e| CairnError::internal(format!("demo directory prep task failed: {e}")))??;

    let inspect_ctx = ExecutionContext::new(DEMO_PROFILE_ID, EnvironmentTag::Development, true);

    if !reset && is_regular {
        if let Ok(existing) =
            open_sqlite_file_blocking(demo_path, read_only, spill_dir.clone()).await
        {
            if let Ok(schema) = existing.introspect_schema(&inspect_ctx).await {
                if schema_has_demo_tables(&schema) {
                    let perm_path = demo_path.to_path_buf();
                    tokio::task::spawn_blocking(move || tighten_demo_file_permissions(&perm_path))
                        .await
                        .map_err(|e| {
                            CairnError::internal(format!("demo chmod task failed: {e}"))
                        })??;
                    return Ok((existing, schema));
                }
            }
            let _ = existing.disconnect().await;
        }
    }

    let rm_path = demo_path.to_path_buf();
    let removed = tokio::task::spawn_blocking(move || remove_sqlite_file_and_sidecars(&rm_path))
        .await
        .map_err(|e| CairnError::internal(format!("demo reset remove task failed: {e}")))??;
    let rw_driver = open_sqlite_file_blocking(demo_path, false, spill_dir.clone()).await?;
    if !removed {
        // Transactional in-place DROP + re-seed fallback when an external lock kept the file handle.
        drop_demo_schema_objects(&rw_driver).await?;
    }
    seed_demo_schema_and_data(&rw_driver).await?;
    let perm_path = demo_path.to_path_buf();
    tokio::task::spawn_blocking(move || tighten_demo_file_permissions(&perm_path))
        .await
        .map_err(|e| CairnError::internal(format!("demo chmod task failed: {e}")))??;

    if read_only {
        let _ = rw_driver.disconnect().await;
        let ro_driver = open_sqlite_file_blocking(demo_path, true, spill_dir).await?;
        let schema = ro_driver.introspect_schema(&inspect_ctx).await?;
        return Ok((ro_driver, schema));
    }

    let schema = rw_driver.introspect_schema(&inspect_ctx).await?;
    Ok((rw_driver, schema))
}

/// Launch (and idempotently seed) the deterministic e-commerce analytics SQLite demo database
/// plus 5 `"Demo Showcase"` saved queries.
pub async fn connect_demo_sqlite_impl(
    state: &AppState,
    req: ConnectDemoSqliteRequest,
) -> CairnResult<ConnectDemoSqliteResponse> {
    let reset = req.reset.unwrap_or(false);
    let read_only = req.read_only.unwrap_or(false);
    let data_dir = state.resolve_data_dir();
    let candidate_path = data_dir.join(DEMO_DB_FILENAME);

    if reset {
        // Release active demo SQLite handles across tabs first so Windows file reset succeeds cleanly.
        close_active_demo_connections(state).await;
    }

    let (driver, schema) =
        open_or_seed_file_demo(&candidate_path, reset, read_only, state.spill_dir.clone()).await?;
    let demo_path = candidate_path.to_string_lossy().into_owned();

    let connection = register_connection_pub(
        state,
        DEMO_PROFILE_ID,
        EnvironmentTag::Development,
        read_only,
        Arc::new(driver),
    )
    .await?;

    let snippets = demo_saved_queries();
    let seeded_query_count = snippets.len();
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || -> CairnResult<()> {
        let repo = store.saved_queries();
        let existing_ids: HashSet<Uuid> = if reset {
            HashSet::new()
        } else {
            repo.list_filtered(None, None, None, None, 1_000)?
                .into_iter()
                .map(|q| q.id)
                .collect()
        };
        for snippet in snippets {
            if reset || !existing_ids.contains(&snippet.id) {
                let _ = repo.upsert(&snippet)?;
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| CairnError::internal(format!("demo snippet seed task failed: {e}")))??;

    Ok(ConnectDemoSqliteResponse {
        connection,
        schema,
        starter_sql: STARTER_SQL.to_string(),
        seeded_query_count,
        demo_path,
    })
}
