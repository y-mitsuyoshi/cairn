//! Built-in pure-Rust relational, analytical & wide-column SQL drivers and SSH tunnel for `cairn`.
//!
//! Supported engines:
//! - SQLite (`rusqlite` with `bundled`)
//! - PostgreSQL / CockroachDB / Amazon Redshift (`tokio-postgres` + `tokio-postgres-rustls` + `rustls`)
//! - MySQL / MariaDB / TiDB (`mysql_async` with `default-rustls-ring`)
//! - ClickHouse (`cairn-core::http_client` HTTP/HTTPS streaming)
//! - Google BigQuery (`cairn-core::http_client` REST v2)
//! - LibSQL / Turso (`cairn-core::http_client` Hrana v2 pipeline)
//! - Apache Cassandra / ScyllaDB (pure-Rust CQL Binary Protocol v4 + `tokio-rustls`)
//! - Microsoft SQL Server / Azure SQL (pure-Rust TDS 7.4 / 8.0 + `tokio-rustls`)
//! - SSH tunneling (`russh >= 0.65`)

pub mod bigquery;
pub mod cassandra;
pub mod clickhouse;
pub mod libsql;
pub mod mssql;
pub mod mysql;
pub mod postgres;
pub mod sqlite;
pub mod ssh;
pub mod tls;

pub use bigquery::{BigQueryConnectOptions, BigQueryDriver};
pub use cassandra::{is_cql_read_only_safe, CassandraConnectOptions, CassandraDriver};
pub use clickhouse::{ClickHouseConnectOptions, ClickHouseDriver};
pub use libsql::{LibsqlConnectOptions, LibsqlDriver};
pub use mssql::{MssqlConnectOptions, MssqlDriver};
pub use mysql::{
    build_mysql_ssl_opts, classify_mysql_engine_from_version, extract_mysql_use_database,
    is_mysql_conn_broken, MysqlConnectOptions, MysqlDriver, TidbCapabilities, MYSQL_READ_ONLY_SQL,
    MYSQL_READ_WRITE_SQL,
};
pub use postgres::{
    decode_pg_binary_to_string, detect_pg_flavor, PgFlavor, PostgresConnectOptions, PostgresDriver,
    POSTGRES_READ_ONLY_SQL, POSTGRES_READ_WRITE_SQL,
};
pub use sqlite::SqliteDriver;
pub use ssh::{
    HostKeyVerifier, SshAuth, SshTunnelConfig, SshTunnelHandle, DEFAULT_CONNECT_TIMEOUT,
};
pub use tls::{
    build_rustls_config, default_rustls_config, ensure_rustls_ring_provider, parse_server_name,
    TlsConfig,
};

/// Strip any leading `EXPLAIN ...` (including `EXPLAIN QUERY PLAN`, `EXPLAIN (FORMAT JSON)`,
/// `EXPLAIN FORMAT=JSON`, `EXPLAIN ANALYZE`, and MariaDB `ANALYZE [FORMAT=JSON] SELECT/WITH`)
/// prefix from a SQL statement so drivers never double-prefix `EXPLAIN EXPLAIN ...`.
pub fn strip_leading_explain_prefix(sql: &str) -> &str {
    let trimmed = sql.trim();
    let (mut rest, from_analyze) = if let Some(after) = strip_keyword_ci(trimmed, "EXPLAIN") {
        (after.trim_start(), false)
    } else if let Some(after) = strip_keyword_ci(trimmed, "ANALYZE") {
        (after.trim_start(), true)
    } else {
        return trimmed;
    };

    loop {
        if rest.starts_with('(') {
            if let Some(close_idx) = rest.find(')') {
                rest = rest[close_idx + 1..].trim_start();
                continue;
            }
            break;
        }
        if let Some(after_qp) =
            strip_keyword_ci(rest, "QUERY").and_then(|s| strip_keyword_ci(s.trim_start(), "PLAN"))
        {
            rest = after_qp.trim_start();
            continue;
        }
        if let Some(after_fmt) = strip_keyword_ci(rest, "FORMAT") {
            let trimmed_fmt = after_fmt.trim_start();
            let after_eq = trimmed_fmt
                .strip_prefix('=')
                .map(str::trim_start)
                .unwrap_or(trimmed_fmt);
            let next_ws = after_eq
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(after_eq.len());
            rest = after_eq[next_ws..].trim_start();
            continue;
        }
        let mut matched_opt = false;
        for kw in ["ANALYZE", "ANALYSE", "VERBOSE", "EXTENDED", "PARTITIONS"] {
            if let Some(after_kw) = strip_keyword_ci(rest, kw) {
                rest = after_kw.trim_start();
                matched_opt = true;
                break;
            }
        }
        if !matched_opt {
            break;
        }
    }

    if from_analyze {
        let is_query_body = ["SELECT", "WITH", "VALUES"]
            .iter()
            .any(|kw| strip_keyword_ci(rest, kw).is_some());
        if !is_query_body {
            return trimmed;
        }
    }

    if rest.is_empty() {
        trimmed
    } else {
        rest
    }
}

fn strip_keyword_ci<'a>(input: &'a str, kw: &str) -> Option<&'a str> {
    if input.len() < kw.len() {
        return None;
    }
    let (head, tail) = input.split_at(kw.len());
    if !head.eq_ignore_ascii_case(kw) {
        return None;
    }
    match tail.chars().next() {
        None => Some(tail),
        Some(c) if c.is_ascii_whitespace() || c == '(' || c == '=' => Some(tail),
        _ => None,
    }
}
