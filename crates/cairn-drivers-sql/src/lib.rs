//! Built-in pure-Rust relational SQL drivers and SSH port-forwarding tunnel for `cairn`.
//!
//! Supported engines:
//! - SQLite (`rusqlite` with `bundled`)
//! - PostgreSQL (`tokio-postgres` + `tokio-postgres-rustls` + `rustls`)
//! - MySQL / MariaDB / TiDB (`mysql_async` with `default-rustls-ring`)
//! - SSH tunneling (`russh >= 0.65`)

pub mod mysql;
pub mod postgres;
pub mod sqlite;
pub mod ssh;
pub mod tls;

pub use mysql::{
    classify_mysql_engine_from_version, MysqlConnectOptions, MysqlDriver, TidbCapabilities,
    MYSQL_READ_ONLY_SQL,
};
pub use postgres::{PostgresConnectOptions, PostgresDriver, POSTGRES_READ_ONLY_SQL};
pub use sqlite::SqliteDriver;
pub use ssh::{HostKeyVerifier, SshAuth, SshTunnelConfig, SshTunnelHandle};
pub use tls::{build_rustls_config, TlsConfig};
