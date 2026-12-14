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
//! - DuckDB (local `duckdb` CLI with `-readonly` & `-json`, plus HTTP/HTTPS endpoint mode)
//! - Snowflake (pure-Rust SQL REST API v2 with Bearer PAT/OAuth2 & RS256 Key-Pair JWT)
//! - AWS Athena (pure-Rust JSON-RPC 1.1 + SigV4)
//! - Oracle Database / Autonomous Database (pure-Rust ORDS REST-Enabled SQL)
//! - Cloud IAM native token auth (AWS RDS IAM, GCP Cloud SQL IAM/ADC, Microsoft Entra ID)
//! - SSH tunneling (`russh >= 0.65`)

pub mod athena;
pub mod bigquery;
pub mod cassandra;
pub mod clickhouse;
pub mod cloud_iam;
pub mod duckdb;
pub mod libsql;
pub mod mssql;
pub mod mysql;
pub mod oracle;
pub mod postgres;
pub mod snowflake;
pub mod sqlite;
pub mod ssh;
pub mod tls;

pub use athena::{AthenaConnectOptions, AthenaDriver};
pub use bigquery::{BigQueryConnectOptions, BigQueryDriver};
pub use cassandra::{is_cql_read_only_safe, CassandraConnectOptions, CassandraDriver};
pub use clickhouse::{ClickHouseConnectOptions, ClickHouseDriver};
pub use cloud_iam::{
    azure_cli_candidates_for_os, cache_key_for_config, infer_aws_region_from_rds_host,
    resolve_aws_credentials, resolve_sql_cloud_iam_secret, CloudIamRuntimeOptions,
    ResolvedCloudIamSecret, ResolvedCloudSecretKind,
};
pub use duckdb::{
    build_duckdb_cli_args, duckdb_json_rows_to_arrow, is_duckdb_memory_target,
    parse_duckdb_json_rows, DuckDbConnectOptions, DuckDbDriver,
};
pub use libsql::{LibsqlConnectOptions, LibsqlDriver};
pub use mssql::{is_tsql_read_only_safe, MssqlConnectOptions, MssqlDriver};
pub use mysql::{
    build_mysql_ssl_opts, classify_mysql_engine_from_version, detect_mysql_tx_transition,
    extract_mysql_use_database, is_mysql_conn_broken, MysqlConnectOptions, MysqlDriver,
    TidbCapabilities, MYSQL_READ_ONLY_SQL, MYSQL_READ_WRITE_SQL,
};
pub use oracle::{OracleAuth, OracleConnectOptions, OracleDriver};
pub use postgres::{
    decode_pg_binary_to_string, detect_pg_flavor, PgFlavor, PostgresConnectOptions, PostgresDriver,
    POSTGRES_READ_ONLY_SQL, POSTGRES_READ_WRITE_SQL,
};
pub use snowflake::{
    build_snowflake_keypair_jwt, derive_rsa_public_key_fp_sha256, normalize_snowflake_jwt_account,
    SnowflakeAuth, SnowflakeConnectOptions, SnowflakeDriver,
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

/// Strip optional surrounding IPv6 brackets (`"[::1]"` -> `"::1"`) for TCP dialing,
/// SSH `direct-tcpip`, and TLS SNI (`ServerName`).
pub fn strip_ipv6_brackets(host: &str) -> &str {
    let trimmed = host.trim();
    if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 2 {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    }
}

/// Format `host` and `port` as `host:port`, bracketing IPv6 literals (`[::1]:5432`)
/// for `known_hosts` keys and display strings.
pub fn format_host_port(host: &str, port: u16) -> String {
    let clean = strip_ipv6_brackets(host);
    if clean.contains(':') {
        format!("[{clean}]:{port}")
    } else {
        format!("{clean}:{port}")
    }
}

fn strip_keyword_ci<'a>(input: &'a str, kw: &str) -> Option<&'a str> {
    let head = input.as_bytes().get(..kw.len())?;
    if !head.eq_ignore_ascii_case(kw.as_bytes()) {
        return None;
    }
    let tail = input.get(kw.len()..)?;
    match tail.chars().next() {
        None => Some(tail),
        Some(c) if c.is_ascii_whitespace() || c == '(' || c == '=' => Some(tail),
        _ => None,
    }
}
