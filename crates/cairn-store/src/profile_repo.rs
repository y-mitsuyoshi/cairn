//! Repository for non-secret connection profiles with strict secret-exclusion enforcement
//! and non-secret JSON export/import support.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use cairn_core::{
    now_epoch_ms, CairnError, CairnResult, CloudAuthConfig, ConnectionConfig, EngineId,
    EnvironmentTag, Redactor,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::map_store_err;

/// Maximum JSON payload size accepted by `ProfileRepo::import_profiles_json` (2 MiB).
pub const MAX_PROFILES_IMPORT_BYTES: usize = 2 * 1024 * 1024;

/// Maximum number of profiles accepted in a single `ProfileRepo::import_profiles_json` call.
pub const MAX_PROFILES_IMPORT_COUNT: usize = 500;

/// Maximum serialized byte size of `ConnectionConfig.extra_options_json` (64 KiB).
pub const MAX_PROFILE_EXTRA_OPTIONS_BYTES: usize = 64 * 1024;

const MAX_JSON_NESTING_DEPTH: usize = 16;

/// Summary returned by `ProfileRepo::import_profiles_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportProfilesResult {
    pub imported_count: usize,
    pub skipped_count: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProfilesExportBundle {
    version: u32,
    app: String,
    profiles: Vec<ConnectionConfig>,
}

/// Enforce the hard security boundary that NO secret material (URI passwords, PEM private
/// keys, authorization tokens, forbidden secret JSON keys, or prototype-pollution keys)
/// may ever be persisted in `cairn-store`'s `connection_profiles` table.
pub fn validate_profile_has_no_secrets(cfg: &ConnectionConfig) -> CairnResult<()> {
    validate_text_field_no_secrets("name", &cfg.name)?;
    if let Some(host) = cfg.host.as_deref() {
        validate_text_field_no_secrets("host", host)?;
    }
    if let Some(db) = cfg.database.as_deref() {
        validate_text_field_no_secrets("database", db)?;
    }
    if let Some(user) = cfg.username.as_deref() {
        validate_text_field_no_secrets("username", user)?;
    }
    if let Some(path) = cfg.file_path.as_deref() {
        validate_text_field_no_secrets("file_path", path)?;
    }

    if let Some(extra_raw) = cfg.extra_options_json.as_deref() {
        if extra_raw.len() > MAX_PROFILE_EXTRA_OPTIONS_BYTES {
            return Err(CairnError::invalid_input(format!(
                "profile extra_options_json exceeds {} KiB safety limit",
                MAX_PROFILE_EXTRA_OPTIONS_BYTES / 1024
            )));
        }
        let trimmed = extra_raw.trim();
        if !trimmed.is_empty() {
            let parsed: Value = serde_json::from_str(trimmed).map_err(|_| {
                CairnError::invalid_input("profile extra_options_json must be valid JSON")
            })?;
            if !parsed.is_object() {
                return Err(CairnError::invalid_input(
                    "profile extra_options_json must be a JSON object",
                ));
            }
            validate_json_value_no_secrets(&parsed, 0)?;
        }
    }

    if let Some(cloud_auth) = cfg.cloud_auth.as_ref() {
        for (field, val) in [
            ("cloud_auth.aws_profile", cloud_auth.aws_profile.as_deref()),
            ("cloud_auth.aws_region", cloud_auth.aws_region.as_deref()),
            (
                "cloud_auth.aws_role_arn",
                cloud_auth.aws_role_arn.as_deref(),
            ),
            (
                "cloud_auth.gcp_project_id",
                cloud_auth.gcp_project_id.as_deref(),
            ),
            (
                "cloud_auth.gcp_cloud_sql_instance",
                cloud_auth.gcp_cloud_sql_instance.as_deref(),
            ),
            (
                "cloud_auth.azure_tenant_id",
                cloud_auth.azure_tenant_id.as_deref(),
            ),
            (
                "cloud_auth.azure_client_id",
                cloud_auth.azure_client_id.as_deref(),
            ),
            (
                "cloud_auth.azure_subscription_id",
                cloud_auth.azure_subscription_id.as_deref(),
            ),
            ("cloud_auth.azure_scope", cloud_auth.azure_scope.as_deref()),
            (
                "cloud_auth.snowflake_account",
                cloud_auth.snowflake_account.as_deref(),
            ),
            (
                "cloud_auth.snowflake_warehouse",
                cloud_auth.snowflake_warehouse.as_deref(),
            ),
            (
                "cloud_auth.snowflake_role",
                cloud_auth.snowflake_role.as_deref(),
            ),
            (
                "cloud_auth.athena_workgroup",
                cloud_auth.athena_workgroup.as_deref(),
            ),
            (
                "cloud_auth.athena_output_location",
                cloud_auth.athena_output_location.as_deref(),
            ),
            (
                "cloud_auth.athena_catalog",
                cloud_auth.athena_catalog.as_deref(),
            ),
            (
                "cloud_auth.cosmos_database",
                cloud_auth.cosmos_database.as_deref(),
            ),
            (
                "cloud_auth.firestore_database",
                cloud_auth.firestore_database.as_deref(),
            ),
            (
                "cloud_auth.oracle_ords_schema",
                cloud_auth.oracle_ords_schema.as_deref(),
            ),
        ] {
            if let Some(v) = val {
                validate_text_field_no_secrets(field, v)?;
            }
        }
    }

    Ok(())
}

fn validate_text_field_no_secrets(field_name: &str, value: &str) -> CairnResult<()> {
    if Redactor::contains_uri_credentials(value) {
        return Err(CairnError::invalid_input(format!(
            "profile field `{field_name}` must not contain URI userinfo credentials; store secrets in OS Keychain"
        )));
    }
    if Redactor::contains_pem_private_key(value) {
        return Err(CairnError::invalid_input(format!(
            "profile field `{field_name}` must not contain a PEM private key; store keys in OS Keychain"
        )));
    }
    if looks_like_auth_header_value(value) || Redactor::contains_bare_jwt(value) {
        return Err(CairnError::invalid_input(format!(
            "profile field `{field_name}` must not contain authorization credentials"
        )));
    }
    Ok(())
}

fn looks_like_auth_header_value(raw: &str) -> bool {
    let trimmed = raw.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("bearer ")
        || lower.starts_with("basic ")
        || lower.starts_with("apikey ")
        || lower.starts_with("aws4-hmac-sha256 ")
}

fn is_prototype_pollution_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("__proto__")
        || key.eq_ignore_ascii_case("constructor")
        || key.eq_ignore_ascii_case("prototype")
}

fn validate_json_value_no_secrets(val: &Value, depth: usize) -> CairnResult<()> {
    if depth > MAX_JSON_NESTING_DEPTH {
        return Err(CairnError::invalid_input(
            "profile JSON exceeds maximum allowed nesting depth",
        ));
    }
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                if is_prototype_pollution_key(k) {
                    return Err(CairnError::invalid_input(format!(
                        "forbidden prototype-pollution key `{k}` in profile JSON"
                    )));
                }
                if Redactor::is_secret_key(k) {
                    return Err(CairnError::invalid_input(format!(
                        "forbidden secret key `{k}` in profile metadata; store secrets exclusively in OS Keychain"
                    )));
                }
                validate_json_value_no_secrets(v, depth + 1)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                validate_json_value_no_secrets(item, depth + 1)?;
            }
            Ok(())
        }
        Value::String(s) => {
            if Redactor::contains_uri_credentials(s) {
                return Err(CairnError::invalid_input(
                    "profile JSON value must not contain URI credentials",
                ));
            }
            if Redactor::contains_pem_private_key(s) {
                return Err(CairnError::invalid_input(
                    "profile JSON value must not contain a PEM private key",
                ));
            }
            if looks_like_auth_header_value(s) || Redactor::contains_bare_jwt(s) {
                return Err(CairnError::invalid_input(
                    "profile JSON value must not contain authorization header credentials",
                ));
            }
            Ok(())
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
    }
}

pub struct ProfileRepo {
    conn: Arc<Mutex<Connection>>,
}

impl ProfileRepo {
    pub(crate) fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    pub fn upsert(&self, cfg: &ConnectionConfig) -> CairnResult<()> {
        validate_profile_has_no_secrets(cfg)?;

        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        upsert_profile_locked(&guard, cfg)
    }

    pub fn get(&self, profile_id: Uuid) -> CairnResult<Option<ConnectionConfig>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let row_opt = guard
            .query_row(
                "SELECT profile_id, name, engine, environment, read_only,
                        host, port, database_name, username, file_path,
                        tls_enabled, ssh_enabled, extra_options_json, cloud_auth_json
                 FROM connection_profiles WHERE profile_id = ?1",
                params![profile_id.to_string()],
                row_to_raw_profile,
            )
            .optional()
            .map_err(map_store_err)?;

        row_opt.map(parse_raw_profile).transpose()
    }

    pub fn list(&self) -> CairnResult<Vec<ConnectionConfig>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let mut stmt = guard
            .prepare(
                "SELECT profile_id, name, engine, environment, read_only,
                        host, port, database_name, username, file_path,
                        tls_enabled, ssh_enabled, extra_options_json, cloud_auth_json
                 FROM connection_profiles ORDER BY updated_at_ms DESC",
            )
            .map_err(map_store_err)?;

        let raw_rows = stmt
            .query_map([], row_to_raw_profile)
            .map_err(map_store_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_store_err)?;

        raw_rows.into_iter().map(parse_raw_profile).collect()
    }

    pub fn delete(&self, profile_id: Uuid) -> CairnResult<bool> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        let rows = guard
            .execute(
                "DELETE FROM connection_profiles WHERE profile_id = ?1",
                params![profile_id.to_string()],
            )
            .map_err(map_store_err)?;
        Ok(rows > 0)
    }

    /// Export all saved connection profiles as strictly non-secret JSON.
    ///
    /// Never accesses OS Keychain / `CredentialProvider` and validates every profile with
    /// `validate_profile_has_no_secrets` before emitting output.
    pub fn export_profiles_json(&self) -> CairnResult<String> {
        let profiles = self.list()?;
        for profile in &profiles {
            validate_profile_has_no_secrets(profile)?;
        }
        let bundle = ProfilesExportBundle {
            version: 1,
            app: "cairn".to_string(),
            profiles,
        };
        Ok(serde_json::to_string_pretty(&bundle)?)
    }

    /// Import non-secret connection profiles from JSON with strict size/count caps, secret &
    /// prototype-pollution rejection, allowlisted `extra_options_json` metadata sanitization,
    /// stripping of insecure TLS/SSH bypass flags, and safe UUID conflict regeneration.
    pub fn import_profiles_json(&self, raw_json: &str) -> CairnResult<ImportProfilesResult> {
        if raw_json.len() > MAX_PROFILES_IMPORT_BYTES {
            return Err(CairnError::invalid_input(format!(
                "profiles import payload exceeds {} MiB limit",
                MAX_PROFILES_IMPORT_BYTES / (1024 * 1024)
            )));
        }

        // Pre-validate raw JSON tree BEFORE typed deserialization so injected unknown keys
        // (e.g., `__proto__`, `password`, `apiKey`, URI secrets) can never be silently ignored.
        let raw_value: Value = serde_json::from_str(raw_json)
            .map_err(|e| CairnError::invalid_input(format!("invalid profiles JSON: {e}")))?;
        validate_json_value_no_secrets(&raw_value, 0)?;

        let incoming: Vec<ConnectionConfig> = match raw_value {
            Value::Object(_) => {
                let bundle: ProfilesExportBundle =
                    serde_json::from_value(raw_value).map_err(|e| {
                        CairnError::invalid_input(format!("invalid profiles bundle schema: {e}"))
                    })?;
                if bundle.version != 1 {
                    return Err(CairnError::invalid_input(format!(
                        "unsupported profiles export version `{}` (expected 1)",
                        bundle.version
                    )));
                }
                bundle.profiles
            }
            Value::Array(_) => serde_json::from_value(raw_value).map_err(|e| {
                CairnError::invalid_input(format!("invalid profiles array schema: {e}"))
            })?,
            _ => {
                return Err(CairnError::invalid_input(
                    "profiles JSON must be an export bundle object or profile array",
                ));
            }
        };

        if incoming.len() > MAX_PROFILES_IMPORT_COUNT {
            return Err(CairnError::invalid_input(format!(
                "profiles import exceeds maximum allowed count ({} > {MAX_PROFILES_IMPORT_COUNT})",
                incoming.len()
            )));
        }

        let mut prepared = Vec::with_capacity(incoming.len());
        let mut skipped_count = 0usize;
        let mut warnings = Vec::new();

        for mut profile in incoming {
            let trimmed_name = profile.name.trim();
            if trimmed_name.is_empty() || trimmed_name.len() > 256 {
                skipped_count += 1;
                warnings.push("Skipped profile with empty or overlong name.".to_string());
                continue;
            }
            profile.name = trimmed_name.to_string();

            validate_profile_has_no_secrets(&profile)?;
            profile.extra_options_json = sanitize_imported_extra_options(
                &profile.name,
                profile.extra_options_json.as_deref(),
                &mut warnings,
            )?;
            validate_profile_has_no_secrets(&profile)?;
            prepared.push(profile);
        }

        // Persist all sanitized profiles atomically in a single SQLite write transaction.
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        guard
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(map_store_err)?;

        let tx_result = (|| -> CairnResult<usize> {
            let mut existing_ids: HashSet<Uuid> = {
                let mut stmt = guard
                    .prepare("SELECT profile_id FROM connection_profiles")
                    .map_err(map_store_err)?;
                let rows = stmt
                    .query_map([], |row| row.get::<_, String>(0))
                    .map_err(map_store_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(map_store_err)?;
                rows.into_iter()
                    .filter_map(|raw_id| Uuid::parse_str(&raw_id).ok())
                    .collect()
            };

            let mut imported_count = 0usize;
            for mut profile in prepared {
                if profile.profile_id.is_nil() || existing_ids.contains(&profile.profile_id) {
                    let new_id = Uuid::new_v4();
                    warnings.push(format!(
                        "Profile `{}` conflicted with an existing or nil ID; assigned new ID {new_id}.",
                        profile.name
                    ));
                    profile.profile_id = new_id;
                }
                existing_ids.insert(profile.profile_id);
                upsert_profile_locked(&guard, &profile)?;
                imported_count += 1;
            }
            Ok(imported_count)
        })();

        match tx_result {
            Ok(imported_count) => {
                guard.execute_batch("COMMIT").map_err(map_store_err)?;
                Ok(ImportProfilesResult {
                    imported_count,
                    skipped_count,
                    warnings,
                })
            }
            Err(err) => {
                let _ = guard.execute_batch("ROLLBACK");
                Err(err)
            }
        }
    }
}

fn upsert_profile_locked(conn: &Connection, cfg: &ConnectionConfig) -> CairnResult<()> {
    let engine_json = serde_json::to_string(&cfg.engine)?;
    let env_json = serde_json::to_string(&cfg.environment)?;
    let cloud_auth_json = cfg
        .cloud_auth
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let now = now_epoch_ms() as i64;

    conn.execute(
        "INSERT INTO connection_profiles (
            profile_id, name, engine, environment, read_only,
            host, port, database_name, username, file_path,
            tls_enabled, ssh_enabled, extra_options_json, cloud_auth_json, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
         ON CONFLICT(profile_id) DO UPDATE SET
            name = excluded.name,
            engine = excluded.engine,
            environment = excluded.environment,
            read_only = excluded.read_only,
            host = excluded.host,
            port = excluded.port,
            database_name = excluded.database_name,
            username = excluded.username,
            file_path = excluded.file_path,
            tls_enabled = excluded.tls_enabled,
            ssh_enabled = excluded.ssh_enabled,
            extra_options_json = excluded.extra_options_json,
            cloud_auth_json = excluded.cloud_auth_json,
            updated_at_ms = excluded.updated_at_ms",
        params![
            cfg.profile_id.to_string(),
            cfg.name,
            engine_json,
            env_json,
            i64::from(cfg.read_only),
            cfg.host,
            cfg.port.map(i64::from),
            cfg.database,
            cfg.username,
            cfg.file_path,
            i64::from(cfg.tls_enabled),
            i64::from(cfg.ssh_enabled),
            cfg.extra_options_json,
            cloud_auth_json,
            now,
        ],
    )
    .map_err(map_store_err)?;

    Ok(())
}

fn sanitize_imported_extra_options(
    profile_name: &str,
    raw_opt: Option<&str>,
    warnings: &mut Vec<String>,
) -> CairnResult<Option<String>> {
    let Some(raw) = raw_opt.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let parsed: Value = serde_json::from_str(raw).map_err(|_| {
        CairnError::invalid_input(format!(
            "profile `{profile_name}` extra_options_json must be valid JSON"
        ))
    })?;
    let Value::Object(map) = parsed else {
        return Err(CairnError::invalid_input(format!(
            "profile `{profile_name}` extra_options_json must be a JSON object"
        )));
    };

    let mut sanitized = Map::new();
    for (key, value) in map {
        let canonical = canonicalize_extra_key(&key);

        // Strip security-weakening TLS/SSH bypass flags unconditionally on import.
        if matches!(
            canonical.as_str(),
            "tlsacceptinvalidcerts"
                | "acceptinvalidcerts"
                | "trustservercertificate"
                | "sshtrustonfirstuse"
                | "trustonfirstuse"
        ) {
            if value == Value::Bool(true) {
                warnings.push(format!(
                    "Profile `{profile_name}`: stripped insecure TLS/SSH bypass flag `{key}`."
                ));
            }
            continue;
        }

        // Strip custom CA / client certificate PEM bundles on import so shared profile JSON
        // cannot silently inject a rogue root CA into TLS trust stores.
        if matches!(
            canonical.as_str(),
            "cacertpem" | "tlscacertpem" | "clientcertpem" | "tlsclientcertpem"
        ) {
            warnings.push(format!(
                "Profile `{profile_name}`: stripped custom TLS certificate field `{key}` on import; configure custom CAs manually."
            ));
            continue;
        }

        match canonical.as_str() {
            "color" => {
                let Some(color_str) = value.as_str() else {
                    return Err(CairnError::invalid_input(format!(
                        "profile `{profile_name}` extra_options_json.color must be a string"
                    )));
                };
                if !is_valid_profile_color(color_str) {
                    return Err(CairnError::invalid_input(format!(
                        "profile `{profile_name}` extra_options_json.color `{color_str}` is invalid"
                    )));
                }
                sanitized.insert("color".to_string(), Value::String(color_str.to_string()));
            }
            "folder" => {
                let Some(folder_str) = value.as_str() else {
                    return Err(CairnError::invalid_input(format!(
                        "profile `{profile_name}` extra_options_json.folder must be a string"
                    )));
                };
                if folder_str.len() > 128
                    || folder_str
                        .bytes()
                        .any(|b| b == b'\0' || b == b'\r' || b == b'\n' || b.is_ascii_control())
                {
                    return Err(CairnError::invalid_input(format!(
                        "profile `{profile_name}` extra_options_json.folder contains invalid characters or exceeds 128 bytes"
                    )));
                }
                sanitized.insert(
                    "folder".to_string(),
                    Value::String(folder_str.trim().to_string()),
                );
            }
            "favorite" => {
                let Some(fav) = value.as_bool() else {
                    return Err(CairnError::invalid_input(format!(
                        "profile `{profile_name}` extra_options_json.favorite must be a boolean"
                    )));
                };
                sanitized.insert("favorite".to_string(), Value::Bool(fav));
            }
            "notes" => {
                let Some(notes_str) = value.as_str() else {
                    return Err(CairnError::invalid_input(format!(
                        "profile `{profile_name}` extra_options_json.notes must be a string"
                    )));
                };
                if notes_str.len() > 512 || notes_str.contains('\0') {
                    return Err(CairnError::invalid_input(format!(
                        "profile `{profile_name}` extra_options_json.notes is invalid or exceeds 512 bytes"
                    )));
                }
                sanitized.insert("notes".to_string(), Value::String(notes_str.to_string()));
            }
            k if is_allowed_non_secret_engine_option(k) => {
                sanitized.insert(key, value);
            }
            _ => {
                warnings.push(format!(
                    "Profile `{profile_name}`: stripped unrecognized extra_options_json key `{key}`."
                ));
            }
        }
    }

    if sanitized.is_empty() {
        Ok(None)
    } else {
        Ok(Some(serde_json::to_string(&Value::Object(sanitized))?))
    }
}

fn canonicalize_extra_key(key: &str) -> String {
    key.chars()
        .filter(|c| *c != '_' && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn is_valid_profile_color(color: &str) -> bool {
    let trimmed = color.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        return matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    (1..=32).contains(&trimmed.len())
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_allowed_non_secret_engine_option(canonical_key: &str) -> bool {
    matches!(
        canonical_key,
        "sshhost"
            | "sshport"
            | "sshusername"
            | "topology"
            | "sentinelmastername"
            | "db"
            | "keyspace"
            | "region"
            | "endpointurl"
            | "projectid"
            | "instanceid"
            | "databaseid"
            | "emulatorhost"
            | "rolearn"
            | "catalog"
            | "warehouse"
            | "authmode"
            | "sslmode"
            | "tlsservername"
            | "connecttimeoutsecs"
            | "readonlyintent"
            | "usehttps"
            | "clusternodes"
            | "sentinelnodes"
            | "replicaset"
            | "authsource"
            | "engineflavor"
            | "cloudprovider"
            | "cloudauthmode"
            | "awsprofile"
            | "awsregion"
            | "awsrolearn"
            | "gcpprojectid"
            | "gcpcloudsqlinstance"
            | "azuretenantid"
            | "azureclientid"
            | "azuresubscriptionid"
            | "azurescope"
            | "snowflakeaccount"
            | "snowflakewarehouse"
            | "snowflakerole"
            | "athenaworkgroup"
            | "athenaoutputlocation"
            | "athenacatalog"
            | "cosmosdatabase"
            | "firestoredatabase"
            | "oracleordsschema"
            | "ordsbasepath"
    )
}

struct RawProfileRow {
    profile_id: String,
    name: String,
    engine: String,
    environment: String,
    read_only: i64,
    host: Option<String>,
    port: Option<i64>,
    database_name: Option<String>,
    username: Option<String>,
    file_path: Option<String>,
    tls_enabled: i64,
    ssh_enabled: i64,
    extra_options_json: Option<String>,
    cloud_auth_json: Option<String>,
}

fn row_to_raw_profile(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawProfileRow> {
    Ok(RawProfileRow {
        profile_id: row.get(0)?,
        name: row.get(1)?,
        engine: row.get(2)?,
        environment: row.get(3)?,
        read_only: row.get(4)?,
        host: row.get(5)?,
        port: row.get(6)?,
        database_name: row.get(7)?,
        username: row.get(8)?,
        file_path: row.get(9)?,
        tls_enabled: row.get(10)?,
        ssh_enabled: row.get(11)?,
        extra_options_json: row.get(12)?,
        cloud_auth_json: row.get(13)?,
    })
}

fn parse_raw_profile(raw: RawProfileRow) -> CairnResult<ConnectionConfig> {
    let profile_id = Uuid::parse_str(&raw.profile_id)
        .map_err(|e| CairnError::storage(format!("invalid profile_id uuid: {e}")))?;
    let engine: EngineId = serde_json::from_str(&raw.engine)?;
    let environment: EnvironmentTag = serde_json::from_str(&raw.environment)?;
    let port = raw
        .port
        .map(|p| u16::try_from(p).map_err(|_| CairnError::storage("port out of range")))
        .transpose()?;
    let cloud_auth: Option<CloudAuthConfig> = raw
        .cloud_auth_json
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(serde_json::from_str)
        .transpose()?;

    Ok(ConnectionConfig {
        profile_id,
        name: raw.name,
        engine,
        environment,
        read_only: raw.read_only != 0,
        host: raw.host,
        port,
        database: raw.database_name,
        username: raw.username,
        file_path: raw.file_path,
        tls_enabled: raw.tls_enabled != 0,
        ssh_enabled: raw.ssh_enabled != 0,
        extra_options_json: raw.extra_options_json,
        cloud_auth,
    })
}
