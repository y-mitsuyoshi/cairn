#![cfg(feature = "http-tls")]

use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use cairn_core::{
    assume_aws_sts_role, build_ddl_sql, build_gcp_service_account_jwt, detect_gcp_adc,
    diff_table_schemas, discover_aws_resources, discover_azure_resources, discover_gcp_resources,
    exchange_gcp_oauth_token, explain_sql_template, fetch_aws_sso_role_credentials,
    generate_aws_rds_iam_auth_token, list_aws_profiles, load_aws_profile_credentials,
    load_aws_sso_cached_token, load_gcp_adc, parse_duckdb_explain_json, parse_gcp_adc_json,
    parse_rfc3339_epoch_secs, parse_snowflake_explain_json, parse_text_explain_plan,
    poll_azure_device_code_token, quote_sql_identifier, refresh_azure_token,
    request_azure_client_credentials_token, sign_rs256_jwt, split_statements,
    start_azure_device_code_flow, AwsCredentials, AwsExplorerEndpoints, AzureDeviceCodePollOutcome,
    AzureExplorerEndpoints, AzureScope, CloudAuthConfig, CloudAuthMode, CloudProvider,
    CloudTokenCache, ColumnDefSpec, ColumnMeta, CreateTableSpec, CredentialKind, DdlAction,
    EngineId, GcpAdcCredentials, GcpAdcKind, GcpExplorerEndpoints, Paradigm, Redactor,
    SecretString, SqlDialect, StatementKind, TableMeta, GCP_CLOUD_SQL_LOGIN_SCOPE,
};
use ring::signature::{RsaKeyPair, UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// Mutex guarding process-wide environment variable mutations in local credential parser tests.
static ENV_MUTEX: Mutex<()> = Mutex::new(());

/// Synthetic throwaway RSA-2048 PKCS#8 key (base64 DER) generated strictly for unit tests.
const TEST_RSA_2048_PKCS8_B64: &str = concat!(
    "MIIEugIBADANBgkqhkiG9w0BAQEFAASCBKQwggSgAgEAAoIBAQC2+uziuyrul9tEmoLSl+yGOsjn1UlIm3wBC9YSL2YYUqPK",
    "GyJUwiGsROD3PS/gv7Al92KHwEVnZNk0Lc6+FYgfQW7UY3iwMMbiYQhbSwLn2TUpfDSQsivi9HC35JRapXAkygVrjiXU/VkX",
    "MSK11SAdlaFnwTgM69hdm91yQQBXo31yArT28toRgOiPqS2rrsCSM1ISMFQ82lk4sNbe2nVUMTHNew6+7c9t4xLS1GAC7Bah",
    "NBES083Nau1o3bp50t181xPM7Ibm6PYgTk1es8q21M4Ggl1GqRyIgSM5fBDxXsciFNJSBt5gbmlPDxouHGg9x/qRoE8G6fMP",
    "dIwlsSvvAgMBAAECgf8FjP9GHSuu7LOc5FaS/bhXtjGCJnjk4vhPZAvvi1+sl8WCMZYEE4SzyQxZ8IWkxNe6cIFB8AbR5mjC",
    "A/Ta5RxmNb+MN1JQCztdeloHHheBf45BJPYrOrEh11BbMVyy1GK8dyzV6kkwq2X+u0IYbGF/zui+2or+c+sVl5AXB+mQT/l0",
    "9nWMttDLyd0KL6JO/gPX1exA7LJ1D0g0XuH7E3nb0BirHtwoRaUnhHkH+eEKCsdX/d8pACoMIzfCAd1u9WOjaLpkVmiHqEj5",
    "BQ7qEIspGjFqKdN0VWc2DOwqZ9w2BY0WUgILSc5w9/OEJyrhQFKFzXb9W8kmjovETGZsKJkCgYEA5FFQXm8s5/rj+r4tKjQ/",
    "fw3xXC5M6KDJ5Sr4M8wHlzs/A448i2dPr0xxUKOOjLJSc7gzUpOZrz2mG64kzZ4SWBajWzkMsE+qj28i8cM6m8SxlVBNcpb3",
    "DrN8sdJ1yyHcpKJYTDIi1oSWNxrBu4cc9nqJkyycjiBceIbasMHq5nsCgYEAzSplHzgqjqtIvd5Msa4UxSvBNoZGTSX8SItw",
    "Fmdy3ff+3sa+MqgMlTNIUfbLF8s6WF2wjj+TFRPTJ6XewB2r0bxzp1OwVT+FCy490EnGWOjQ0HZMxK0j+YHanuqJjP9Mwr/m",
    "knG6Rz52cK3ZYh5T4/my8IRfHHsr7IWDf1E6MB0CgYB6ZzmeFx5NFA2rPM+745zzAceW8t+ai7ERolLEeirLoiCrSFMfLXjj",
    "8yiA4d6ngWaA0Yz6RVVMRNHL3zWt4oPVI/XaDyDFWUCIez2RvWerYO0PrqiGuXakNAey0bEDARloTfzmhK52sUhTLI4Wel5F",
    "qfYdp/oanDDXEP0nbB8CBwKBgEIitnI34tAWut4puMNWAHAGyMPQyPy5j/e6qykts8OF2+zoWAtwTI4T9+4kBhfndSljGjTg",
    "nYMf3uNa/tEjP23et9Fqkt8IGNUf1OE9xuiGNDneyKRlw8D8cQLlS+3dplrpDWSLsKaipf9wqzCL4jMNHPeXVCmUMvaNm3QB",
    "NSapAoGAHqtjD/ni2r5yAWz1lfpmPdgeLkKuM6t+wOrO2Vys42qsna9EPlQPiOEPKlXKM6gSzNvCUmMgV/nuELLMUgHeasPg",
    "NAxaiMg16CqF7VTb1ZQYkTbaVvDHbozWQ8RtNWDGI/ZsQjPPe7B4TOXDM1zhsrzMJnpz+462U56sDn+/E0w="
);

fn synthetic_test_rsa_pem() -> String {
    format!(
        "-----BEGIN {}-----\n{}\n-----END {}-----\n",
        "PRIVATE KEY", TEST_RSA_2048_PKCS8_B64, "PRIVATE KEY"
    )
}

#[derive(Debug, Clone)]
struct CapturedHttpRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: String,
}

#[allow(clippy::unwrap_used)]
async fn spawn_mock_http_server<F>(
    expected_requests: usize,
    handler: F,
) -> (
    String,
    Arc<Mutex<Vec<CapturedHttpRequest>>>,
    tokio::task::JoinHandle<()>,
)
where
    F: Fn(&CapturedHttpRequest) -> (u16, &'static str, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_bg = Arc::clone(&captured);
    let handler = Arc::new(handler);

    let join = tokio::spawn(async move {
        for _ in 0..expected_requests {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let header_end = loop {
                let n = socket.read(&mut tmp).await.unwrap_or(0);
                if n == 0 {
                    break None;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(pos);
                }
            };
            let Some(hend) = header_end else {
                continue;
            };
            let head_str = String::from_utf8_lossy(&buf[..hend]).to_string();
            let mut lines = head_str.lines();
            let req_line = lines.next().unwrap_or("");
            let mut parts = req_line.split_whitespace();
            let method = parts.next().unwrap_or("").to_string();
            let target = parts.next().unwrap_or("/").to_string();

            let mut headers = Vec::new();
            let mut content_length = 0usize;
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    let k = k.trim().to_string();
                    let v = v.trim().to_string();
                    if k.eq_ignore_ascii_case("content-length") {
                        content_length = v.parse::<usize>().unwrap_or(0);
                    }
                    headers.push((k, v));
                }
            }

            let mut body_bytes = buf[hend + 4..].to_vec();
            while body_bytes.len() < content_length {
                let n = socket.read(&mut tmp).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                body_bytes.extend_from_slice(&tmp[..n]);
            }
            body_bytes.truncate(content_length);

            let req = CapturedHttpRequest {
                method,
                target,
                headers,
                body: String::from_utf8_lossy(&body_bytes).to_string(),
            };
            let (status, content_type, resp_body) = handler(&req);
            captured_bg.lock().unwrap().push(req);

            let status_text = match status {
                200 => "OK",
                400 => "Bad Request",
                403 => "Forbidden",
                _ => "Error",
            };
            let wire = format!(
                "HTTP/1.1 {status} {status_text}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            let _ = socket.write_all(wire.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });

    (format!("http://127.0.0.1:{}", addr.port()), captured, join)
}

#[test]
fn new_engines_dialects_credentials_ddl_and_explain_templates() {
    // 1. EngineId paradigm, dialect, default_port, and snake_case serde
    assert_eq!(EngineId::DuckDb.paradigm(), Paradigm::Relational);
    assert_eq!(EngineId::DuckDb.default_dialect(), Some(SqlDialect::DuckDb));
    assert_eq!(EngineId::DuckDb.default_port(), None);
    assert_eq!(
        serde_json::to_string(&EngineId::DuckDb).unwrap(),
        "\"duck_db\""
    );

    assert_eq!(EngineId::Snowflake.paradigm(), Paradigm::Relational);
    assert_eq!(
        EngineId::Snowflake.default_dialect(),
        Some(SqlDialect::Snowflake)
    );
    assert_eq!(EngineId::Snowflake.default_port(), Some(443));

    assert_eq!(EngineId::Athena.paradigm(), Paradigm::Relational);
    assert_eq!(EngineId::Athena.default_dialect(), Some(SqlDialect::Athena));
    assert_eq!(EngineId::Athena.default_port(), Some(443));

    assert_eq!(EngineId::Oracle.paradigm(), Paradigm::Relational);
    assert_eq!(EngineId::Oracle.default_dialect(), Some(SqlDialect::Oracle));
    assert_eq!(EngineId::Oracle.default_port(), Some(443));

    assert_eq!(EngineId::CosmosDb.paradigm(), Paradigm::Document);
    assert_eq!(EngineId::CosmosDb.default_dialect(), None);
    assert_eq!(EngineId::CosmosDb.default_port(), Some(443));

    assert_eq!(EngineId::Firestore.paradigm(), Paradigm::Document);
    assert_eq!(EngineId::Firestore.default_dialect(), None);
    assert_eq!(EngineId::Firestore.default_port(), Some(443));

    // 2. Identifier quoting (`"`) across all 4 new dialects
    for dialect in [
        SqlDialect::DuckDb,
        SqlDialect::Snowflake,
        SqlDialect::Athena,
        SqlDialect::Oracle,
    ] {
        assert_eq!(
            quote_sql_identifier("my_schema.my\"table", dialect),
            "\"my_schema\".\"my\"\"table\""
        );
    }

    // 3. Dialect read-only lexer guards
    assert_eq!(
        split_statements("FROM orders SELECT id", SqlDialect::DuckDb)[0].kind,
        StatementKind::Read
    );
    assert_eq!(
        split_statements("COPY orders TO '/tmp/out.csv'", SqlDialect::DuckDb)[0].kind,
        StatementKind::Write
    );
    assert_eq!(
        split_statements("COPY INTO my_table FROM @my_stage", SqlDialect::Snowflake)[0].kind,
        StatementKind::Write
    );
    assert_eq!(
        split_statements("UNLOAD (SELECT 1) TO 's3://bucket/x'", SqlDialect::Athena)[0].kind,
        StatementKind::Write
    );
    assert_eq!(
        split_statements("BEGIN DELETE FROM users; END;", SqlDialect::Oracle)[0].kind,
        StatementKind::Write
    );
    // Oracle q-quote containing semicolon must not split statement
    let oracle_stmts = split_statements("SELECT q'[a;b]' FROM dual", SqlDialect::Oracle);
    assert_eq!(oracle_stmts.len(), 1);
    assert_eq!(oracle_stmts[0].kind, StatementKind::Read);

    // 4. DDL generation & diff across new dialects
    let create_action = DdlAction::CreateTable(CreateTableSpec {
        namespace: Some("analytics".to_string()),
        table_name: "events".to_string(),
        columns: vec![
            ColumnDefSpec {
                name: "id".to_string(),
                data_type: "BIGINT".to_string(),
                nullable: false,
                primary_key: true,
                unique: false,
                auto_increment: true,
                default_value: None,
                comment: None,
            },
            ColumnDefSpec {
                name: "payload".to_string(),
                data_type: "VARCHAR".to_string(),
                nullable: true,
                primary_key: false,
                unique: false,
                auto_increment: false,
                default_value: None,
                comment: None,
            },
        ],
        if_not_exists: true,
        comment: Some("Audit events".to_string()),
    });
    let sf_ddl = build_ddl_sql(&create_action, SqlDialect::Snowflake).unwrap();
    assert!(sf_ddl.contains("AUTOINCREMENT"));
    assert!(sf_ddl.contains("COMMENT = 'Audit events'"));

    let ora_ddl = build_ddl_sql(&create_action, SqlDialect::Oracle).unwrap();
    assert!(!ora_ddl.contains("IF NOT EXISTS"));
    assert!(ora_ddl.contains("GENERATED BY DEFAULT AS IDENTITY"));
    assert!(ora_ddl.contains("COMMENT ON TABLE \"analytics\".\"events\" IS 'Audit events';"));

    let src = TableMeta {
        name: "events".to_string(),
        kind: "table".to_string(),
        columns: vec![ColumnMeta {
            name: "id".to_string(),
            data_type: "INT".to_string(),
            nullable: false,
            is_primary_key: true,
            default_expr: None,
        }],
        indexes: vec![],
        foreign_keys: vec![],
        parent_table: None,
    };
    let mut dst = src.clone();
    dst.columns[0].data_type = "BIGINT".to_string();
    let diff = diff_table_schemas(&src, &dst, SqlDialect::Oracle).unwrap();
    assert!(diff.migration_sql.contains("MODIFY (\"id\" BIGINT)"));

    // 5. EXPLAIN templates & parsers
    assert_eq!(
        explain_sql_template(SqlDialect::DuckDb, "SELECT 1;", true),
        "EXPLAIN (ANALYZE, FORMAT JSON) SELECT 1"
    );
    assert_eq!(
        explain_sql_template(SqlDialect::Snowflake, "SELECT 1", false),
        "EXPLAIN USING JSON SELECT 1"
    );
    assert_eq!(
        explain_sql_template(SqlDialect::Athena, "SELECT 1", false),
        "EXPLAIN (FORMAT JSON) SELECT 1"
    );
    assert_eq!(
        explain_sql_template(SqlDialect::Oracle, "SELECT 1 FROM dual", false),
        "EXPLAIN PLAN FOR SELECT 1 FROM dual"
    );

    let duck_plan = parse_duckdb_explain_json(
        r#"{"operator_type":"SEQ_SCAN","operator_cardinality":25000,"operator_timing":0.042,"extra_info":{"Table":"orders","Estimated Cardinality":"100"}}"#,
        true,
    )
    .unwrap();
    assert_eq!(duck_plan.engine, EngineId::DuckDb);
    assert!(duck_plan.warnings.iter().any(|w| w.code == "SEQ_SCAN"));
    assert!(duck_plan
        .warnings
        .iter()
        .any(|w| w.code == "ROW_ESTIMATE_DRIFT"));

    let sf_plan = parse_snowflake_explain_json(
        r#"{"Operations":[[{"id":0,"operation":"Result","parentOperators":[]},{"id":1,"operation":"TableScan","objects":["DB.PUBLIC.ORDERS"],"partitionsAssigned":12,"partitionsTotal":12,"parentOperators":[0]}]]}"#,
        false,
    )
    .unwrap();
    assert_eq!(sf_plan.engine, EngineId::Snowflake);
    assert_eq!(sf_plan.root_nodes.len(), 1);
    assert_eq!(sf_plan.root_nodes[0].children.len(), 1);
    assert!(sf_plan.warnings.iter().any(|w| w.code == "FULL_TABLE_SCAN"));

    let ora_plan = parse_text_explain_plan(
        "SELECT STATEMENT\n  TABLE ACCESS FULL ORDERS",
        EngineId::Oracle,
        SqlDialect::Oracle,
        false,
    );
    assert!(ora_plan
        .warnings
        .iter()
        .any(|w| w.code == "FULL_TABLE_SCAN"));

    // 6. All 8 new CredentialKind variants round-trip
    for kind in [
        CredentialKind::AwsAccessKeyId,
        CredentialKind::AwsSecretAccessKey,
        CredentialKind::AwsSessionToken,
        CredentialKind::GcpServiceAccountJson,
        CredentialKind::AzureClientSecret,
        CredentialKind::AzureRefreshToken,
        CredentialKind::SnowflakePrivateKeyPem,
        CredentialKind::CosmosMasterKey,
    ] {
        assert!(CredentialKind::ALL.contains(&kind));
        assert_eq!(CredentialKind::parse_str(kind.as_str()).unwrap(), kind);
    }
}

#[test]
fn redactor_scrubs_aws_rds_tokens_cosmos_sig_jwts_gcp_pems_and_azure_secrets() {
    let creds = AwsCredentials {
        access_key_id: "AKIAIOSFODNN7EXAMPLE".to_string(),
        secret_access_key: SecretString::new("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"),
        session_token: Some(SecretString::new("FwoGZXIvYXdzEBYaDTestSessionSecret123")),
        expiration_epoch_secs: None,
    };
    let now = UNIX_EPOCH + Duration::from_secs(1_765_000_000);
    let rds_token = generate_aws_rds_iam_auth_token(
        "mydb.abc123.us-east-1.rds.amazonaws.com",
        5432,
        "iam_reader",
        "us-east-1",
        &creds,
        now,
    )
    .unwrap();
    let raw = rds_token.expose();

    // Must NOT include https:// scheme per official AWS RDS IAM spec
    assert!(!raw.starts_with("https://"));
    assert!(raw.starts_with("mydb.abc123.us-east-1.rds.amazonaws.com:5432/?"));
    assert!(raw.contains("Action=connect"));
    assert!(raw.contains("DBUser=iam_reader"));
    assert!(raw.contains("X-Amz-Algorithm=AWS4-HMAC-SHA256"));
    assert!(raw.contains("X-Amz-Expires=900"));
    assert!(raw.contains("X-Amz-SignedHeaders=host"));
    assert!(raw.contains("rds-db%2Faws4_request"));
    assert!(raw.contains("X-Amz-Signature="));

    let sig_val = raw.split("X-Amz-Signature=").nth(1).unwrap();
    assert_eq!(sig_val.len(), 64);

    let redacted_rds = Redactor::redact(&format!("connect failed with token {raw}"));
    assert!(!redacted_rds.contains(sig_val));
    assert!(!redacted_rds.contains("FwoGZXIvYXdzEBYaDTestSessionSecret123"));
    assert!(redacted_rds.contains("X-Amz-Signature=[REDACTED]"));
    assert!(redacted_rds.contains("X-Amz-Security-Token=[REDACTED]"));

    // Cosmos DB master key & SAS signatures (plain and URL-encoded)
    let cosmos_err = "request failed: type=master&ver=1.0&sig=SuperSecretCosmosHmac== and type%3Dmaster%26ver%3D1.0%26sig%3DEncodedCosmosSig99%3D%3D cosmos_master_key=RawMasterKeyXYZ";
    let redacted_cosmos = Redactor::redact(cosmos_err);
    assert!(!redacted_cosmos.contains("SuperSecretCosmosHmac"));
    assert!(!redacted_cosmos.contains("EncodedCosmosSig99"));
    assert!(!redacted_cosmos.contains("RawMasterKeyXYZ"));
    assert!(redacted_cosmos.contains("sig=[REDACTED]"));
    assert!(redacted_cosmos.contains("sig%3D[REDACTED]"));

    // Bearer JWT and bare JWT
    let sample_jwt = "eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9.eyJpc3MiOiJzYUBwcm9qZWN0LmlhbS5nc2VydmljZWFjY291bnQuY29tIn0.SignatureBytesHere123456";
    assert!(Redactor::contains_bare_jwt(sample_jwt));
    let redacted_jwt = Redactor::redact(&format!(
        "Authorization: Bearer {sample_jwt} raw={sample_jwt}"
    ));
    assert!(!redacted_jwt.contains("SignatureBytesHere123456"));
    assert!(!redacted_jwt.contains("eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCJ9"));

    // GCP PEM private key (both raw and JSON-escaped)
    let gcp_pem = synthetic_test_rsa_pem();
    let redacted_pem = Redactor::redact(&format!("failed parsing {gcp_pem}"));
    assert!(!redacted_pem.contains("MIIEugIBADAN"));
    assert!(redacted_pem.contains("[REDACTED]"));

    // Azure client secret in JSON and form body
    let azure_err =
        r#"{"client_secret":"AzSecret!998877","azure_refresh_token":"0.AXIA_RefreshTokenValue"}"#;
    let redacted_azure = Redactor::redact(azure_err);
    assert!(!redacted_azure.contains("AzSecret!998877"));
    assert!(!redacted_azure.contains("0.AXIA_RefreshTokenValue"));
}

#[test]
fn aws_ini_and_sso_cache_parsers_and_gcp_adc_loader() {
    let _guard = ENV_MUTEX.lock().unwrap();
    let dir = tempdir().unwrap();

    let cfg_path = dir.path().join("config");
    let creds_path = dir.path().join("credentials");
    let sso_dir = dir.path().join("sso-cache");
    std::fs::create_dir_all(&sso_dir).unwrap();

    std::fs::write(
        &cfg_path,
        r#"
# AWS config test fixture
[default]
region = us-west-2

[sso-session corp]
sso_start_url = https://corp.awsapps.com/start
sso_region = us-east-1

[profile prod-sso]
sso_session = corp
sso_account_id = 123456789012
sso_role_name = ReadOnlyDB
region = ap-northeast-1

[profile assume-analytics]
role_arn = arn:aws:iam::123456789012:role/AnalyticsReader
source_profile = default
region = eu-west-1
"#,
    )
    .unwrap();

    std::fs::write(
        &creds_path,
        r#"
[default]
aws_access_key_id = AKIATESTDEFAULT00001
aws_secret_access_key = DefaultTestSecretKeyValue123456
aws_session_token = DefaultSessionTok
"#,
    )
    .unwrap();

    std::fs::write(
        sso_dir.join("older.json"),
        r#"{"startUrl":"https://corp.awsapps.com/start","region":"us-east-1","accessToken":"old-sso-tok","expiresAt":"2026-01-01T00:00:00Z"}"#,
    )
    .unwrap();
    std::fs::write(
        sso_dir.join("newer.json"),
        r#"{"startUrl":"https://corp.awsapps.com/start/","region":"us-east-1","accessToken":"fresh-sso-tok","expiresAt":"2027-06-15T12:30:00Z"}"#,
    )
    .unwrap();

    let prev_cfg = std::env::var_os("AWS_CONFIG_FILE");
    let prev_creds = std::env::var_os("AWS_SHARED_CREDENTIALS_FILE");
    let prev_sso = std::env::var_os("AWS_SSO_CACHE_DIR");

    std::env::set_var("AWS_CONFIG_FILE", &cfg_path);
    std::env::set_var("AWS_SHARED_CREDENTIALS_FILE", &creds_path);
    std::env::set_var("AWS_SSO_CACHE_DIR", &sso_dir);

    let profiles = list_aws_profiles().unwrap();
    let prod_sso = profiles.iter().find(|p| p.name == "prod-sso").unwrap();
    assert_eq!(
        prod_sso.sso_start_url.as_deref(),
        Some("https://corp.awsapps.com/start")
    );
    assert_eq!(prod_sso.sso_account_id.as_deref(), Some("123456789012"));
    assert_eq!(prod_sso.sso_role_name.as_deref(), Some("ReadOnlyDB"));
    assert_eq!(prod_sso.region.as_deref(), Some("ap-northeast-1"));

    let assume_prof = profiles
        .iter()
        .find(|p| p.name == "assume-analytics")
        .unwrap();
    assert_eq!(
        assume_prof.role_arn.as_deref(),
        Some("arn:aws:iam::123456789012:role/AnalyticsReader")
    );
    assert_eq!(assume_prof.source_profile.as_deref(), Some("default"));

    let loaded_creds = load_aws_profile_credentials("default").unwrap();
    assert_eq!(loaded_creds.access_key_id, "AKIATESTDEFAULT00001");
    assert_eq!(
        loaded_creds.secret_access_key.expose(),
        "DefaultTestSecretKeyValue123456"
    );
    assert_eq!(
        loaded_creds
            .session_token
            .as_ref()
            .map(SecretString::expose),
        Some("DefaultSessionTok")
    );

    let sso_tok = load_aws_sso_cached_token("https://corp.awsapps.com/start")
        .unwrap()
        .unwrap();
    assert_eq!(sso_tok.access_token.expose(), "fresh-sso-tok");
    assert_eq!(
        sso_tok.expires_at_epoch_secs,
        parse_rfc3339_epoch_secs("2027-06-15T12:30:00Z").unwrap()
    );

    // Restore AWS env vars
    match prev_cfg {
        Some(v) => std::env::set_var("AWS_CONFIG_FILE", v),
        None => std::env::remove_var("AWS_CONFIG_FILE"),
    }
    match prev_creds {
        Some(v) => std::env::set_var("AWS_SHARED_CREDENTIALS_FILE", v),
        None => std::env::remove_var("AWS_SHARED_CREDENTIALS_FILE"),
    }
    match prev_sso {
        Some(v) => std::env::set_var("AWS_SSO_CACHE_DIR", v),
        None => std::env::remove_var("AWS_SSO_CACHE_DIR"),
    }

    // GCP ADC detection & loading (both authorized_user file and explicit service_account JSON)
    let adc_path = dir.path().join("adc.json");
    std::fs::write(
        &adc_path,
        r#"{"type":"authorized_user","client_id":"123.apps.googleusercontent.com","client_secret":"gcp-cs-test","refresh_token":"1//0gTestRefresh","quota_project_id":"my-gcp-proj"}"#,
    )
    .unwrap();
    let prev_gac = std::env::var_os("GOOGLE_APPLICATION_CREDENTIALS");
    std::env::set_var("GOOGLE_APPLICATION_CREDENTIALS", &adc_path);

    let detected = detect_gcp_adc();
    assert!(detected.found);
    assert_eq!(detected.kind, Some(GcpAdcKind::AuthorizedUser));
    assert_eq!(detected.project_id.as_deref(), Some("my-gcp-proj"));

    let loaded_adc = load_gcp_adc(None).unwrap();
    assert!(matches!(
        loaded_adc,
        GcpAdcCredentials::AuthorizedUser { .. }
    ));

    match prev_gac {
        Some(v) => std::env::set_var("GOOGLE_APPLICATION_CREDENTIALS", v),
        None => std::env::remove_var("GOOGLE_APPLICATION_CREDENTIALS"),
    }

    // Explicit Service Account JSON (as stored in OS Keychain)
    let sa_json = serde_json::json!({
        "type": "service_account",
        "project_id": "prod-proj-1",
        "private_key_id": "key-id-99",
        "private_key": synthetic_test_rsa_pem(),
        "client_email": "cairn-sa@prod-proj-1.iam.gserviceaccount.com",
        "token_uri": "https://oauth2.googleapis.com/token"
    })
    .to_string();
    let sa = parse_gcp_adc_json(&sa_json).unwrap();
    assert!(matches!(sa, GcpAdcCredentials::ServiceAccount { .. }));

    // CloudTokenCache TTL + 60s refresh margin
    let cache = CloudTokenCache::new();
    cache.insert("gcp:sql", SecretString::new("tok-1"), 1_000);
    assert_eq!(
        cache.get_valid_at("gcp:sql", 900).unwrap().expose(),
        "tok-1"
    );
    // Within 60s margin -> treated as stale so caller refreshes
    assert!(cache.get_valid_at("gcp:sql", 940).is_none());
    assert!(cache.get_valid_at("gcp:sql", 950).is_none());
}

#[test]
fn gcp_service_account_rs256_jwt_cryptographically_verifies_with_ring() {
    let pem = SecretString::new(synthetic_test_rsa_pem());
    let jwt = build_gcp_service_account_jwt(
        "cairn-sa@demo.iam.gserviceaccount.com",
        &pem,
        Some("kid-1"),
        "https://oauth2.googleapis.com/token",
        &[GCP_CLOUD_SQL_LOGIN_SCOPE],
        1_765_000_000,
    )
    .unwrap();

    let parts: Vec<&str> = jwt.expose().split('.').collect();
    assert_eq!(parts.len(), 3);

    let b64url = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header: serde_json::Value =
        serde_json::from_slice(&b64url.decode(parts[0]).unwrap()).unwrap();
    assert_eq!(header["alg"], "RS256");
    assert_eq!(header["kid"], "kid-1");

    let claims: serde_json::Value =
        serde_json::from_slice(&b64url.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(claims["iss"], "cairn-sa@demo.iam.gserviceaccount.com");
    assert_eq!(claims["scope"], GCP_CLOUD_SQL_LOGIN_SCOPE);
    assert_eq!(claims["iat"], 1_765_000_000);
    assert_eq!(claims["exp"], 1_765_003_600);

    // Cryptographically verify RS256 signature with the public key derived from the test RSA key
    let der = base64::engine::general_purpose::STANDARD
        .decode(TEST_RSA_2048_PKCS8_B64)
        .unwrap();
    let kp = RsaKeyPair::from_pkcs8(&der).unwrap();
    let pub_key = UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, kp.public().as_ref());
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let sig_bytes = b64url.decode(parts[2]).unwrap();
    pub_key
        .verify(signing_input.as_bytes(), &sig_bytes)
        .expect("RS256 JWT signature must verify cryptographically");

    // Also verify reusable `sign_rs256_jwt` for Snowflake key-pair auth
    let sf_jwt = sign_rs256_jwt(
        r#"{"alg":"RS256","typ":"JWT"}"#,
        r#"{"iss":"ORG-ACC.USER.SHA256:abc","sub":"ORG-ACC.USER","iat":100,"exp":200}"#,
        &pem,
    )
    .unwrap();
    let sf_parts: Vec<&str> = sf_jwt.expose().split('.').collect();
    let sf_sig = b64url.decode(sf_parts[2]).unwrap();
    pub_key
        .verify(
            format!("{}.{}", sf_parts[0], sf_parts[1]).as_bytes(),
            &sf_sig,
        )
        .expect("reusable RS256 JWT must verify cryptographically");
}

#[tokio::test]
async fn aws_sso_sts_gcp_oauth_and_azure_entra_flows_work_against_mock_servers() {
    let cancel = CancellationToken::new();

    // 1. AWS SSO GetRoleCredentials + STS AssumeRole
    let (aws_base, aws_reqs, aws_join) = spawn_mock_http_server(2, |req| {
        if req.target.starts_with("/federation/credentials") {
            (
                200,
                "application/json",
                r#"{"roleCredentials":{"accessKeyId":"ASIASSO123","secretAccessKey":"sso-sec","sessionToken":"sso-tok","expiration":1765003600000}}"#.to_string(),
            )
        } else {
            (
                200,
                "text/xml",
                r#"<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIASTS999</AccessKeyId><SecretAccessKey>sts-sec</SecretAccessKey><SessionToken>sts-tok</SessionToken><Expiration>2027-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>"#.to_string(),
            )
        }
    })
    .await;

    let sso_creds = fetch_aws_sso_role_credentials(
        "us-east-1",
        "123456789012",
        "ReadOnlyDB",
        &SecretString::new("sso-bearer-secret"),
        Some(&aws_base),
        false,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(sso_creds.access_key_id, "ASIASSO123");
    assert_eq!(sso_creds.expiration_epoch_secs, Some(1_765_003_600));

    let sts_creds = assume_aws_sts_role(
        &sso_creds,
        "us-east-1",
        "arn:aws:iam::123456789012:role/DBAdmin",
        "cairn-session",
        Some("ext-42"),
        Some(900),
        Some(&aws_base),
        false,
        &cancel,
    )
    .await
    .unwrap();
    aws_join.await.unwrap();
    assert_eq!(sts_creds.access_key_id, "ASIASTS999");
    assert_eq!(
        sts_creds.session_token.as_ref().map(SecretString::expose),
        Some("sts-tok")
    );
    {
        let reqs = aws_reqs.lock().unwrap();
        assert_eq!(reqs[0].method, "GET");
        assert_eq!(reqs[1].method, "POST");
        assert!(reqs[0]
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-amz-sso_bearer_token")
                && v == "sso-bearer-secret"));
        assert!(reqs[1]
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("authorization")
                && v.starts_with("AWS4-HMAC-SHA256")));
    }

    // 2. GCP OAuth2 (both authorized_user and service_account JWT-bearer)
    let (gcp_base, gcp_reqs, gcp_join) = spawn_mock_http_server(2, |_req| {
        (
            200,
            "application/json",
            r#"{"access_token":"ya29.mock_gcp_token","expires_in":3600,"token_type":"Bearer"}"#
                .to_string(),
        )
    })
    .await;

    let gcp_user = GcpAdcCredentials::AuthorizedUser {
        client_id: "cid".to_string(),
        client_secret: SecretString::new("csec"),
        refresh_token: SecretString::new("rtok"),
        quota_project_id: None,
        token_uri: format!("{gcp_base}/token"),
    };
    let tok1 = exchange_gcp_oauth_token(&gcp_user, &[], None, false, &cancel)
        .await
        .unwrap();
    assert_eq!(tok1.token.expose(), "ya29.mock_gcp_token");

    let gcp_sa = GcpAdcCredentials::ServiceAccount {
        project_id: Some("demo".to_string()),
        client_email: "sa@demo.iam.gserviceaccount.com".to_string(),
        private_key_pem: SecretString::new(synthetic_test_rsa_pem()),
        private_key_id: Some("k1".to_string()),
        token_uri: format!("{gcp_base}/token"),
    };
    let tok2 =
        exchange_gcp_oauth_token(&gcp_sa, &[GCP_CLOUD_SQL_LOGIN_SCOPE], None, false, &cancel)
            .await
            .unwrap();
    gcp_join.await.unwrap();
    assert_eq!(tok2.token.expose(), "ya29.mock_gcp_token");
    {
        let greqs = gcp_reqs.lock().unwrap();
        assert!(greqs[0].body.contains("grant_type=refresh_token"));
        assert!(greqs[1].body.contains("jwt-bearer") && greqs[1].body.contains("assertion=eyJ"));
    }

    // 3. Azure Entra ID (Client Credentials + Device Code start/pending/slow_down/issued + Refresh)
    let poll_attempt = Arc::new(Mutex::new(0u32));
    let poll_attempt_bg = Arc::clone(&poll_attempt);
    let (az_base, _az_reqs, az_join) = spawn_mock_http_server(6, move |req| {
        if req.target.ends_with("/devicecode") {
            (
                200,
                "application/json",
                r#"{"device_code":"dev-code-secret","user_code":"ABCD-1234","verification_uri":"https://microsoft.com/devicelogin","expires_in":900,"interval":5,"message":"Enter ABCD-1234"}"#.to_string(),
            )
        } else if req.body.contains("device_code=") {
            let mut n = poll_attempt_bg.lock().unwrap();
            *n += 1;
            match *n {
                1 => (400, "application/json", r#"{"error":"authorization_pending"}"#.to_string()),
                2 => (400, "application/json", r#"{"error":"slow_down","interval":10}"#.to_string()),
                _ => (200, "application/json", r#"{"access_token":"az-dev-tok","refresh_token":"az-ref-1","expires_in":3600,"token_type":"Bearer"}"#.to_string()),
            }
        } else {
            (
                200,
                "application/json",
                r#"{"access_token":"az-cc-tok","expires_in":3599,"token_type":"Bearer"}"#.to_string(),
            )
        }
    })
    .await;

    let cc_tok = request_azure_client_credentials_token(
        "tenant-1",
        "client-1",
        &SecretString::new("az-secret"),
        AzureScope::OssRdbms.as_str(),
        Some(&az_base),
        false,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(cc_tok.access_token.expose(), "az-cc-tok");

    let challenge = start_azure_device_code_flow(
        "tenant-1",
        "client-1",
        AzureScope::AzureSql.as_str(),
        Some(&az_base),
        false,
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(challenge.user_code, "ABCD-1234");

    assert_eq!(
        poll_azure_device_code_token(
            "tenant-1",
            "client-1",
            &challenge.device_code,
            Some(&az_base),
            false,
            &cancel
        )
        .await
        .unwrap(),
        AzureDeviceCodePollOutcome::Pending
    );
    assert_eq!(
        poll_azure_device_code_token(
            "tenant-1",
            "client-1",
            &challenge.device_code,
            Some(&az_base),
            false,
            &cancel
        )
        .await
        .unwrap(),
        AzureDeviceCodePollOutcome::SlowDown {
            suggested_interval_secs: Some(10)
        }
    );
    let issued = poll_azure_device_code_token(
        "tenant-1",
        "client-1",
        &challenge.device_code,
        Some(&az_base),
        false,
        &cancel,
    )
    .await
    .unwrap();
    let AzureDeviceCodePollOutcome::Issued(dev_tok) = issued else {
        panic!("expected Issued outcome");
    };
    assert_eq!(dev_tok.access_token.expose(), "az-dev-tok");

    let refreshed = refresh_azure_token(
        "tenant-1",
        "client-1",
        dev_tok.refresh_token.as_ref().unwrap(),
        AzureScope::CosmosDb.as_str(),
        Some(&az_base),
        false,
        &cancel,
    )
    .await
    .unwrap();
    az_join.await.unwrap();
    assert_eq!(refreshed.access_token.expose(), "az-cc-tok");
}

#[tokio::test]
async fn cloud_explorers_discover_aws_gcp_and_azure_resources_and_enforce_air_gap() {
    let cancel = CancellationToken::new();
    let aws_creds = AwsCredentials {
        access_key_id: "AKIAEXPLORER0001".to_string(),
        secret_access_key: SecretString::new("ExplorerSecretKeyValue123456"),
        session_token: None,
        expiration_epoch_secs: None,
    };

    // Air-Gap rejection MUST fail immediately with POLICY_DENIED on every cloud network method
    assert_eq!(
        discover_aws_resources(&aws_creds, "us-east-1", None, true, &cancel)
            .await
            .unwrap_err()
            .code(),
        "POLICY_DENIED"
    );
    assert_eq!(
        discover_gcp_resources(&SecretString::new("tok"), "demo-proj", None, true, &cancel)
            .await
            .unwrap_err()
            .code(),
        "POLICY_DENIED"
    );
    assert_eq!(
        discover_azure_resources(&SecretString::new("tok"), "sub-1", None, true, &cancel)
            .await
            .unwrap_err()
            .code(),
        "POLICY_DENIED"
    );
    assert_eq!(
        request_azure_client_credentials_token(
            "tenant-1",
            "client-1",
            &SecretString::new("sec"),
            AzureScope::Management.as_str(),
            None,
            true,
            &cancel
        )
        .await
        .unwrap_err()
        .code(),
        "POLICY_DENIED"
    );

    // 1. AWS Cloud Explorer (RDS PG + Oracle + DynamoDB + Redshift + Athena)
    let (aws_mock, _aws_reqs, aws_join) = spawn_mock_http_server(4, |req| {
        if req.body.contains("DescribeDBInstances") {
            (
                200,
                "text/xml",
                r#"<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances>
                    <DBInstance>
                        <DBInstanceIdentifier>prod-pg-1</DBInstanceIdentifier>
                        <Engine>aurora-postgresql</Engine>
                        <DBInstanceStatus>available</DBInstanceStatus>
                        <DBName>orders</DBName>
                        <IAMDatabaseAuthenticationEnabled>true</IAMDatabaseAuthenticationEnabled>
                        <Endpoint><Address>prod-pg-1.xyz.us-east-1.rds.amazonaws.com</Address><Port>5432</Port></Endpoint>
                    </DBInstance>
                    <DBInstance>
                        <DBInstanceIdentifier>erp-ora-1</DBInstanceIdentifier>
                        <Engine>oracle-ee</Engine>
                        <DBInstanceStatus>available</DBInstanceStatus>
                        <Endpoint><Address>erp-ora-1.xyz.us-east-1.rds.amazonaws.com</Address><Port>1521</Port></Endpoint>
                    </DBInstance>
                </DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>"#.to_string(),
            )
        } else if req.headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("x-amz-target") && v.contains("DynamoDB")) {
            (200, "application/x-amz-json-1.0", r#"{"TableNames":["sessions","audit_events"]}"#.to_string())
        } else if req.body.contains("DescribeClusters") {
            (
                200,
                "text/xml",
                r#"<DescribeClustersResponse><DescribeClustersResult><Clusters><Cluster>
                    <ClusterIdentifier>dw-prod</ClusterIdentifier>
                    <ClusterStatus>available</ClusterStatus>
                    <DBName>analytics</DBName>
                    <Endpoint><Address>dw-prod.abc.us-east-1.redshift.amazonaws.com</Address><Port>5439</Port></Endpoint>
                </Cluster></Clusters></DescribeClustersResult></DescribeClustersResponse>"#.to_string(),
            )
        } else {
            (200, "application/x-amz-json-1.1", r#"{"WorkGroups":[{"Name":"primary","State":"ENABLED","Description":"Default WG"}]}"#.to_string())
        }
    })
    .await;

    let aws_eps = AwsExplorerEndpoints {
        rds_endpoint: Some(aws_mock.clone()),
        dynamodb_endpoint: Some(aws_mock.clone()),
        redshift_endpoint: Some(aws_mock.clone()),
        athena_endpoint: Some(aws_mock.clone()),
    };
    let aws_report = discover_aws_resources(&aws_creds, "us-east-1", Some(&aws_eps), true, &cancel)
        .await
        .unwrap(); // Air-Gap permits loopback mock!
    aws_join.await.unwrap();
    assert!(aws_report.warnings.is_empty());
    assert_eq!(aws_report.resources.len(), 6);
    let pg = aws_report
        .resources
        .iter()
        .find(|r| r.name == "prod-pg-1")
        .unwrap();
    assert_eq!(pg.engine, EngineId::Postgres);
    assert!(pg.iam_auth_supported);
    assert_eq!(
        pg.one_click_preset.cloud_auth.auth_mode,
        CloudAuthMode::AwsRdsIam
    );
    assert!(aws_report
        .resources
        .iter()
        .any(|r| r.name == "erp-ora-1" && r.engine == EngineId::Oracle));
    assert!(aws_report
        .resources
        .iter()
        .any(|r| r.name == "sessions" && r.engine == EngineId::DynamoDb));
    assert!(aws_report
        .resources
        .iter()
        .any(|r| r.name == "dw-prod" && r.engine == EngineId::Redshift));
    assert!(aws_report
        .resources
        .iter()
        .any(|r| r.name == "primary" && r.engine == EngineId::Athena));

    // 2. GCP Cloud Explorer (Cloud SQL + Spanner + BigQuery + Firestore)
    let (gcp_mock, _gcp_reqs, gcp_join) = spawn_mock_http_server(4, |req| {
        if req.target.contains("/sql/") || req.target.ends_with("/instances") && req.target.starts_with("/sqladmin") {
            (
                200,
                "application/json",
                r#"{"items":[{"name":"pg-main","databaseVersion":"POSTGRES_16","region":"us-central1","state":"RUNNABLE","connectionName":"demo:us-central1:pg-main","ipAddresses":[{"type":"PRIMARY","ipAddress":"34.10.20.30"}]}]}"#.to_string(),
            )
        } else if req.target.starts_with("/spanner") {
            (
                200,
                "application/json",
                r#"{"instances":[{"name":"projects/demo/instances/sp-prod","config":"projects/demo/instanceConfigs/regional-us-central1","state":"READY"}]}"#.to_string(),
            )
        } else if req.target.contains("/datasets") {
            (
                200,
                "application/json",
                r#"{"datasets":[{"datasetReference":{"datasetId":"warehouse"},"location":"US"}]}"#.to_string(),
            )
        } else {
            (
                200,
                "application/json",
                r#"{"databases":[{"name":"projects/demo/databases/(default)","locationId":"nam5","type":"FIRESTORE_NATIVE"}]}"#.to_string(),
            )
        }
    })
    .await;

    let gcp_eps = GcpExplorerEndpoints {
        sqladmin_endpoint: Some(format!("{gcp_mock}/sqladmin")),
        spanner_endpoint: Some(format!("{gcp_mock}/spanner")),
        bigquery_endpoint: Some(format!("{gcp_mock}/bq")),
        firestore_endpoint: Some(format!("{gcp_mock}/fs")),
    };
    let gcp_report = discover_gcp_resources(
        &SecretString::new("ya29.test"),
        "demo",
        Some(&gcp_eps),
        false,
        &cancel,
    )
    .await
    .unwrap();
    gcp_join.await.unwrap();
    assert!(gcp_report.warnings.is_empty());
    assert_eq!(gcp_report.resources.len(), 4);
    assert!(gcp_report
        .resources
        .iter()
        .any(|r| r.engine == EngineId::Postgres
            && r.host.as_deref() == Some("34.10.20.30")
            && r.one_click_preset
                .cloud_auth
                .gcp_cloud_sql_instance
                .as_deref()
                == Some("demo:us-central1:pg-main")));
    assert!(gcp_report
        .resources
        .iter()
        .any(|r| r.engine == EngineId::CloudSpanner && r.name == "sp-prod"));
    assert!(gcp_report
        .resources
        .iter()
        .any(|r| r.engine == EngineId::BigQuery && r.name == "warehouse"));
    assert!(gcp_report
        .resources
        .iter()
        .any(|r| r.engine == EngineId::Firestore && r.name == "(default)"));

    // 3. Azure Cloud Explorer (SQL + PG Flex + MySQL Flex + Cosmos DB)
    let (az_mock, _az_reqs, az_join) = spawn_mock_http_server(4, |req| {
        if req.target.contains("Microsoft.Sql") {
            (
                200,
                "application/json",
                r#"{"value":[{"name":"azsql-prod","location":"eastus","properties":{"fullyQualifiedDomainName":"azsql-prod.database.windows.net","state":"Ready"}}]}"#.to_string(),
            )
        } else if req.target.contains("Microsoft.DBforPostgreSQL") {
            (
                200,
                "application/json",
                r#"{"value":[{"name":"azpg-flex","location":"eastus","properties":{"fullyQualifiedDomainName":"azpg-flex.postgres.database.azure.com","state":"Ready"}}]}"#.to_string(),
            )
        } else if req.target.contains("Microsoft.DBforMySQL") {
            (
                200,
                "application/json",
                r#"{"value":[{"name":"azmy-flex","location":"westus","properties":{"fullyQualifiedDomainName":"azmy-flex.mysql.database.azure.com","state":"Ready"}}]}"#.to_string(),
            )
        } else {
            (
                200,
                "application/json",
                r#"{"value":[{"name":"azcosmos-prod","location":"eastus","properties":{"documentEndpoint":"https://azcosmos-prod.documents.azure.com:443/","provisioningState":"Succeeded"}}]}"#.to_string(),
            )
        }
    })
    .await;

    let az_eps = AzureExplorerEndpoints {
        arm_endpoint: Some(az_mock),
    };
    let az_report = discover_azure_resources(
        &SecretString::new("az-arm-tok"),
        "00000000-0000-0000-0000-000000000001",
        Some(&az_eps),
        false,
        &cancel,
    )
    .await
    .unwrap();
    az_join.await.unwrap();
    assert!(az_report.warnings.is_empty());
    assert_eq!(az_report.resources.len(), 4);
    assert!(az_report
        .resources
        .iter()
        .any(|r| r.engine == EngineId::SqlServer && r.port == Some(1433)));
    assert!(az_report
        .resources
        .iter()
        .any(|r| r.engine == EngineId::Postgres && r.port == Some(5432)));
    assert!(az_report
        .resources
        .iter()
        .any(|r| r.engine == EngineId::Mysql && r.port == Some(3306)));
    assert!(az_report
        .resources
        .iter()
        .any(|r| r.engine == EngineId::CosmosDb
            && r.endpoint_url.as_deref()
                == Some("https://azcosmos-prod.documents.azure.com:443/")));

    // Verify CloudAuthConfig default serde round-trip
    let cfg: CloudAuthConfig = serde_json::from_str("{}").unwrap();
    assert!(cfg.is_empty());
    assert_eq!(cfg.provider, None);
    assert_eq!(cfg.auth_mode, CloudAuthMode::None);
    let _ = CloudProvider::Aws;
}
