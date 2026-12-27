//! Strictly Read-Only driver connector bridging saved `ConnectionConfig` profiles and
//! `CredentialProvider` secrets to concrete `cairn` database drivers.

use std::net::{IpAddr, Ipv6Addr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use cairn_core::{
    CairnError, CairnResult, ConnectionConfig, CredentialKind, CredentialProvider,
    DataSourceDriver, EngineId,
};
use cairn_drivers_sql::{
    ensure_rustls_ring_provider, ClickHouseConnectOptions, ClickHouseDriver, DuckDbConnectOptions,
    DuckDbDriver, LibsqlConnectOptions, LibsqlDriver, MssqlConnectOptions, MssqlDriver,
    MysqlConnectOptions, MysqlDriver, PostgresConnectOptions, PostgresDriver, SqliteDriver,
    TlsConfig,
};
use cairn_store::Store;

const MCP_DRIVER_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Trait abstracting read-only driver acquisition for an MCP-allowed connection profile.
///
/// Every driver returned by `open_read_only` MUST be opened in strict Read-Only mode
/// (`read_only = true`).
#[async_trait]
pub trait McpDriverResolver: Send + Sync {
    async fn open_read_only(
        &self,
        profile: &ConnectionConfig,
    ) -> CairnResult<Arc<dyn DataSourceDriver>>;
}

/// Default `McpDriverResolver` opening strictly read-only sessions from `ConnectionConfig`
/// metadata and `CredentialProvider` (OS Keychain / in-memory provider).
pub struct StoreDriverResolver {
    credentials: Arc<dyn CredentialProvider>,
    spill_dir: PathBuf,
    store: Option<Store>,
    air_gapped: bool,
}

impl StoreDriverResolver {
    pub fn new(credentials: Arc<dyn CredentialProvider>, spill_dir: PathBuf) -> Self {
        ensure_rustls_ring_provider();
        Self {
            credentials,
            spill_dir,
            store: None,
            air_gapped: false,
        }
    }

    /// Attach the local `cairn-store` so `StoreDriverResolver` dynamically enforces the live
    /// Air-Gapped offline policy persisted in `AppSettings`.
    pub fn with_store(mut self, store: Store) -> Self {
        self.store = Some(store);
        self
    }

    /// Explicitly force Air-Gapped mode (e.g. from enterprise policy or tests).
    pub fn with_air_gapped(mut self, air_gapped: bool) -> Self {
        self.air_gapped = air_gapped;
        self
    }

    fn effective_air_gapped(&self) -> bool {
        if self.air_gapped {
            return true;
        }
        self.store
            .as_ref()
            .and_then(|s| s.settings().get().ok())
            .is_some_and(|cfg| cfg.air_gapped)
    }
}

fn parse_extra_options(
    profile: &ConnectionConfig,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    profile
        .extra_options_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .and_then(|val| val.as_object().cloned())
}

fn extra_opt_str(
    opts: &Option<serde_json::Map<String, serde_json::Value>>,
    keys: &[&str],
) -> Option<String> {
    let map = opts.as_ref()?;
    for key in keys {
        if let Some(s) = map
            .get(*key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
    }
    None
}

fn extra_opt_bool(
    opts: &Option<serde_json::Map<String, serde_json::Value>>,
    keys: &[&str],
) -> Option<bool> {
    let map = opts.as_ref()?;
    for key in keys {
        if let Some(v) = map.get(*key) {
            if let Some(b) = v.as_bool() {
                return Some(b);
            }
            if let Some(s) = v.as_str() {
                if s.eq_ignore_ascii_case("true") || s == "1" {
                    return Some(true);
                }
                if s.eq_ignore_ascii_case("false") || s == "0" {
                    return Some(false);
                }
            }
        }
    }
    None
}

/// Build a `TlsConfig` honoring both `profile.tls_enabled` and non-secret TLS options in
/// `profile.extra_options_json` (custom CA PEM, `accept_invalid_certs`, client cert PEM).
pub fn build_profile_tls_config(profile: &ConnectionConfig) -> TlsConfig {
    let extra = parse_extra_options(profile);
    let ca_cert_pem = extra_opt_str(&extra, &["ca_cert_pem", "caCertPem", "tls_ca_cert_pem"]);
    let client_cert_pem = extra_opt_str(&extra, &["client_cert_pem", "clientCertPem"]);
    let accept_invalid_certs =
        extra_opt_bool(&extra, &["accept_invalid_certs", "acceptInvalidCerts"]).unwrap_or(false);
    TlsConfig {
        enabled: profile.tls_enabled,
        ca_cert_pem,
        client_cert_pem,
        client_key_pem: None,
        accept_invalid_certs,
    }
}

/// Extract whether SQL Server TDS 8.0 strict TLS mode is enabled in `profile.extra_options_json`.
pub fn profile_tls_strict_tds8(profile: &ConnectionConfig) -> bool {
    let extra = parse_extra_options(profile);
    extra_opt_bool(&extra, &["tls_strict_tds8", "tlsStrictTds8"]).unwrap_or(false)
}

fn build_tls_config(profile: &ConnectionConfig) -> TlsConfig {
    build_profile_tls_config(profile)
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Strictly check whether a bare host, `host:port`, or endpoint URL points exclusively to a
/// local loopback host (`localhost`, `127.0.0.0/8`, `::1`).
///
/// Rejects control characters, whitespace, embedded userinfo (`http://localhost@evil.com`),
/// and subdomain spoofing (`127.0.0.1.evil.com`).
pub fn is_loopback_host_or_endpoint(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return false;
    }

    let authority = if let Some(sep) = trimmed.find("://") {
        let after = &trimmed[sep + 3..];
        let auth_end = after.find(['/', '?', '#']).unwrap_or(after.len());
        &after[..auth_end]
    } else {
        if trimmed.contains(['/', '?', '#']) {
            return false;
        }
        trimmed
    };

    if authority.is_empty() || authority.contains('@') {
        return false;
    }

    if let Some(rest) = authority.strip_prefix('[') {
        let Some(close_idx) = rest.find(']') else {
            return false;
        };
        let ip_str = &rest[..close_idx];
        let after = &rest[close_idx + 1..];
        if !after.is_empty() {
            let Some(port_str) = after.strip_prefix(':') else {
                return false;
            };
            if port_str.parse::<u16>().is_err() {
                return false;
            }
        }
        return ip_str.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback());
    }

    let colon_count = authority.bytes().filter(|&b| b == b':').count();
    let host_part = if colon_count == 0 {
        authority
    } else if colon_count == 1 {
        let Some((h, port_str)) = authority.split_once(':') else {
            return false;
        };
        if port_str.parse::<u16>().is_err() {
            return false;
        }
        h
    } else {
        return authority
            .parse::<Ipv6Addr>()
            .is_ok_and(|ip| ip.is_loopback());
    };

    is_loopback_host(host_part)
}

fn is_http_like_endpoint(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed
        .as_bytes()
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"http://"))
        || trimmed
            .as_bytes()
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
}

/// Enforce Air-Gapped offline policy across ALL engines resolved by MCP:
/// - Local file / `:memory:` SQLite and local file / `:memory:` DuckDB are allowed.
/// - Remote / network drivers are allowed ONLY when targeting an explicit loopback host
///   (`127.0.0.1`, `::1`, `localhost`).
pub fn enforce_mcp_air_gap(air_gapped: bool, profile: &ConnectionConfig) -> CairnResult<()> {
    if !air_gapped {
        return Ok(());
    }

    match profile.engine {
        EngineId::Sqlite => Ok(()),
        EngineId::DuckDb => {
            let explicit_host = profile
                .host
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let file_as_http = profile
                .file_path
                .as_deref()
                .map(str::trim)
                .filter(|s| is_http_like_endpoint(s));
            if let Some(endpoint) = explicit_host.or(file_as_http) {
                if !is_loopback_host_or_endpoint(endpoint) {
                    return Err(CairnError::policy_denied(format!(
                        "Air-Gapped mode blocks remote DuckDB MCP connection to `{endpoint}`"
                    )));
                }
            }
            Ok(())
        }
        other => {
            let host = profile
                .host
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match host {
                Some(h) if is_loopback_host_or_endpoint(h) => Ok(()),
                Some(h) => Err(CairnError::policy_denied(format!(
                    "Air-Gapped mode blocks remote MCP `{other:?}` connection to `{h}` (only loopback endpoints are allowed)"
                ))),
                None => Err(CairnError::policy_denied(format!(
                    "Air-Gapped mode blocks remote MCP `{other:?}` connection without an explicit loopback endpoint"
                ))),
            }
        }
    }
}

#[async_trait]
impl McpDriverResolver for StoreDriverResolver {
    async fn open_read_only(
        &self,
        profile: &ConnectionConfig,
    ) -> CairnResult<Arc<dyn DataSourceDriver>> {
        ensure_rustls_ring_provider();

        let air_gapped = self.effective_air_gapped();
        enforce_mcp_air_gap(air_gapped, profile)?;

        if profile.ssh_enabled {
            return Err(CairnError::unsupported(
                "MCP headless profile connection does not support SSH-tunneled profiles yet; connect via direct network or local file profile",
            ));
        }

        match profile.engine {
            EngineId::Sqlite => {
                let raw_path = profile
                    .file_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let driver = match raw_path {
                    None | Some(":memory:") => {
                        SqliteDriver::open_in_memory(true, Some(self.spill_dir.clone()))?
                    }
                    Some(path) => {
                        SqliteDriver::open_file(path, true, Some(self.spill_dir.clone()))?
                    }
                };
                Ok(Arc::new(driver))
            }
            EngineId::Postgres | EngineId::CockroachDb | EngineId::Redshift => {
                let host = profile
                    .host
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input("PostgreSQL profile is missing host")
                    })?;
                let port = profile
                    .port
                    .or_else(|| profile.engine.default_port())
                    .unwrap_or(5432);
                let database = profile
                    .database
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("postgres");
                let username = profile
                    .username
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input("PostgreSQL profile is missing username")
                    })?;
                let password = self
                    .credentials
                    .resolve_secret(profile.profile_id, CredentialKind::DatabasePassword)
                    .await?;
                let opts = PostgresConnectOptions {
                    engine: profile.engine,
                    host: host.to_string(),
                    port,
                    database: database.to_string(),
                    username: username.to_string(),
                    password,
                    read_only: true,
                    tls: build_tls_config(profile),
                    spill_dir: Some(self.spill_dir.clone()),
                    connect_timeout: Some(MCP_DRIVER_CONNECT_TIMEOUT),
                };
                let driver = PostgresDriver::connect(opts, None).await?;
                Ok(Arc::new(driver))
            }
            EngineId::Mysql | EngineId::MariaDb | EngineId::TiDb => {
                let host = profile
                    .host
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| CairnError::invalid_input("MySQL profile is missing host"))?;
                let port = profile
                    .port
                    .or_else(|| profile.engine.default_port())
                    .unwrap_or(3306);
                let username = profile
                    .username
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input("MySQL profile is missing username")
                    })?;
                let password = self
                    .credentials
                    .resolve_secret(profile.profile_id, CredentialKind::DatabasePassword)
                    .await?;
                let opts = MysqlConnectOptions {
                    engine: profile.engine,
                    host: host.to_string(),
                    port,
                    database: profile.database.clone(),
                    username: username.to_string(),
                    password,
                    read_only: true,
                    tls: build_tls_config(profile),
                    spill_dir: Some(self.spill_dir.clone()),
                    connect_timeout: Some(MCP_DRIVER_CONNECT_TIMEOUT),
                };
                let driver = MysqlDriver::connect(opts, None).await?;
                Ok(Arc::new(driver))
            }
            EngineId::ClickHouse => {
                let host = profile
                    .host
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input("ClickHouse profile is missing host")
                    })?;
                let port = profile.port.unwrap_or(8123);
                let password = self
                    .credentials
                    .resolve_secret(profile.profile_id, CredentialKind::DatabasePassword)
                    .await?;
                let opts = ClickHouseConnectOptions {
                    host: host.to_string(),
                    port,
                    database: profile.database.clone(),
                    username: profile
                        .username
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "default".to_string()),
                    password,
                    read_only: true,
                    tls: build_tls_config(profile),
                    spill_dir: Some(self.spill_dir.clone()),
                    connect_timeout: Some(MCP_DRIVER_CONNECT_TIMEOUT),
                    io_timeout: Some(Duration::from_secs(15)),
                };
                let driver = ClickHouseDriver::connect(opts, None).await?;
                Ok(Arc::new(driver))
            }
            EngineId::Libsql => {
                let url = profile
                    .host
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input("LibSQL profile is missing endpoint URL")
                    })?;
                let auth_token = self
                    .credentials
                    .resolve_secret(profile.profile_id, CredentialKind::ApiToken)
                    .await?;
                let opts = LibsqlConnectOptions {
                    url: url.to_string(),
                    auth_token,
                    read_only: true,
                    tls: build_tls_config(profile),
                    spill_dir: Some(self.spill_dir.clone()),
                    connect_timeout: Some(MCP_DRIVER_CONNECT_TIMEOUT),
                    io_timeout: Some(Duration::from_secs(15)),
                };
                let driver = LibsqlDriver::connect(opts).await?;
                Ok(Arc::new(driver))
            }
            EngineId::DuckDb => {
                let opts = DuckDbConnectOptions {
                    file_path: profile.file_path.clone(),
                    endpoint_url: profile.host.clone(),
                    auth_token: self
                        .credentials
                        .resolve_secret(profile.profile_id, CredentialKind::ApiToken)
                        .await?,
                    cli_path: None,
                    read_only: true,
                    air_gapped: self.effective_air_gapped(),
                    tls: build_tls_config(profile),
                    spill_dir: Some(self.spill_dir.clone()),
                    connect_timeout: Some(MCP_DRIVER_CONNECT_TIMEOUT),
                    io_timeout: Some(Duration::from_secs(15)),
                };
                let driver = DuckDbDriver::connect(opts).await?;
                Ok(Arc::new(driver))
            }
            EngineId::SqlServer => {
                let host = profile
                    .host
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input("SQL Server profile is missing host")
                    })?;
                let port = profile.port.unwrap_or(1433);
                let username = profile
                    .username
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        CairnError::invalid_input("SQL Server profile is missing username")
                    })?;
                let password = self
                    .credentials
                    .resolve_secret(profile.profile_id, CredentialKind::DatabasePassword)
                    .await?;
                let opts = MssqlConnectOptions {
                    host: host.to_string(),
                    port,
                    database: profile
                        .database
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "master".to_string()),
                    username: username.to_string(),
                    password,
                    access_token: None,
                    read_only: true,
                    tls: build_tls_config(profile),
                    tls_strict_tds8: profile_tls_strict_tds8(profile),
                    spill_dir: Some(self.spill_dir.clone()),
                    connect_timeout: Some(MCP_DRIVER_CONNECT_TIMEOUT),
                };
                let driver = MssqlDriver::connect(opts, None).await?;
                Ok(Arc::new(driver))
            }
            other => Err(CairnError::unsupported(format!(
                "MCP read-only SQL engine `{other:?}` is not yet supported for direct profile sessions"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairn_core::{EnvironmentTag, MemoryCredentialProvider};
    use uuid::Uuid;

    fn sample_profile(
        engine: EngineId,
        host: Option<&str>,
        file_path: Option<&str>,
    ) -> ConnectionConfig {
        ConnectionConfig {
            profile_id: Uuid::new_v4(),
            name: format!("test-{engine:?}"),
            engine,
            environment: EnvironmentTag::Development,
            read_only: true,
            host: host.map(str::to_string),
            port: engine.default_port(),
            database: Some("app".to_string()),
            username: Some("reader".to_string()),
            file_path: file_path.map(str::to_string),
            tls_enabled: false,
            ssh_enabled: false,
            extra_options_json: None,
            cloud_auth: None,
        }
    }

    #[tokio::test]
    async fn air_gapped_mcp_blocks_all_remote_engines_and_spoofed_urls() {
        let spill_dir = std::env::temp_dir().join(format!("cairn-mcp-ag-{}", Uuid::new_v4()));
        let resolver =
            StoreDriverResolver::new(Arc::new(MemoryCredentialProvider::new()), spill_dir)
                .with_air_gapped(true);

        let blocked_cases: &[(EngineId, Option<&str>, Option<&str>)] = &[
            (EngineId::Postgres, Some("db.prod.example.com"), None),
            (EngineId::CockroachDb, Some("roach.internal:26257"), None),
            (
                EngineId::Redshift,
                Some("cluster.redshift.amazonaws.com"),
                None,
            ),
            (EngineId::Mysql, Some("mysql.example.com"), None),
            (EngineId::MariaDb, Some("10.0.0.5"), None),
            (EngineId::TiDb, Some("tidb.cloud.example.com"), None),
            (EngineId::ClickHouse, Some("clickhouse.example.com"), None),
            (EngineId::Libsql, Some("libsql://my-db.turso.io"), None),
            (EngineId::SqlServer, Some("sql.database.windows.net"), None),
            (
                EngineId::DuckDb,
                Some("https://duckdb.example.com/sql"),
                None,
            ),
            (
                EngineId::DuckDb,
                None,
                Some("https://duckdb.example.com/sql"),
            ),
            (
                EngineId::MongoDb,
                Some("mongodb+srv://cluster.example.net"),
                None,
            ),
            (EngineId::Redis, Some("redis.example.com"), None),
            // Spoofing / missing host attempts
            (
                EngineId::Libsql,
                Some("https://localhost@evil.example.com"),
                None,
            ),
            (EngineId::Postgres, Some("127.0.0.1.evil.com"), None),
            (EngineId::Mysql, Some("localhost.evil.com"), None),
            (EngineId::Postgres, None, None),
        ];

        for &(engine, host, file_path) in blocked_cases {
            let profile = sample_profile(engine, host, file_path);
            let err = resolver
                .open_read_only(&profile)
                .await
                .err()
                .unwrap_or_else(|| {
                    panic!("expected PolicyDenied for {engine:?} host={host:?} file={file_path:?}")
                });
            assert!(
                matches!(err, CairnError::PolicyDenied(_)),
                "expected PolicyDenied for {engine:?} host={host:?}, got: {err}"
            );
        }
    }

    #[tokio::test]
    async fn air_gapped_mcp_allows_local_sqlite_local_duckdb_and_loopback_hosts() {
        let spill_dir = std::env::temp_dir().join(format!("cairn-mcp-ok-{}", Uuid::new_v4()));
        let resolver =
            StoreDriverResolver::new(Arc::new(MemoryCredentialProvider::new()), spill_dir)
                .with_air_gapped(true);

        // Local in-memory SQLite succeeds even under Air-Gap
        let sqlite_mem = sample_profile(EngineId::Sqlite, None, Some(":memory:"));
        assert!(resolver.open_read_only(&sqlite_mem).await.is_ok());

        // Local file DuckDB passes Air-Gap policy check
        let duckdb_local = sample_profile(EngineId::DuckDb, None, Some("/tmp/local.duckdb"));
        assert!(enforce_mcp_air_gap(true, &duckdb_local).is_ok());

        // Explicit loopback endpoints pass Air-Gap policy check
        for (engine, host) in [
            (EngineId::Postgres, "127.0.0.1"),
            (EngineId::Mysql, "localhost"),
            (EngineId::ClickHouse, "::1"),
            (EngineId::SqlServer, "[::1]:1433"),
            (EngineId::Libsql, "http://127.0.0.1:8080"),
            (EngineId::Libsql, "libsql://localhost:8080/db"),
            (EngineId::DuckDb, "http://[::1]:9000/sql"),
        ] {
            let profile = sample_profile(engine, Some(host), None);
            assert!(
                enforce_mcp_air_gap(true, &profile).is_ok(),
                "expected loopback {engine:?} `{host}` to be allowed under air-gap"
            );
        }
    }
}
