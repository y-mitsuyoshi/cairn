//! Strictly Read-Only driver connector bridging saved `ConnectionConfig` profiles and
//! `CredentialProvider` secrets to concrete `cairn` database drivers.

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
}

impl StoreDriverResolver {
    pub fn new(credentials: Arc<dyn CredentialProvider>, spill_dir: PathBuf) -> Self {
        ensure_rustls_ring_provider();
        Self {
            credentials,
            spill_dir,
        }
    }
}

fn build_tls_config(profile: &ConnectionConfig) -> TlsConfig {
    TlsConfig {
        enabled: profile.tls_enabled,
        ..TlsConfig::default()
    }
}

#[async_trait]
impl McpDriverResolver for StoreDriverResolver {
    async fn open_read_only(
        &self,
        profile: &ConnectionConfig,
    ) -> CairnResult<Arc<dyn DataSourceDriver>> {
        ensure_rustls_ring_provider();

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
                    air_gapped: false,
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
                    tls_strict_tds8: false,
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
