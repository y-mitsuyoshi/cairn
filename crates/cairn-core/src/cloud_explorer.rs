//! Pure-Rust Cloud Explorer resource discovery across AWS, GCP, and Microsoft Azure.
//!
//! Discovers managed database instances, clusters, datasets, tables, and accounts using
//! `cairn-core`'s Pure-Rust `HttpClient` (`rustls` + `ring`) and emits normalized
//! `CloudDiscoveredResource` entries with one-click non-secret connection presets.
//!
//! Security invariants:
//! - Air-Gap fail-closed: rejects all non-loopback cloud API endpoints immediately with
//!   `CairnError::PolicyDenied` when `air_gapped == true`.
//! - Never embeds credentials in `CloudConnectionPreset` or `metadata`.
//! - Partial service-level authorization failures (e.g. IAM role allows RDS but not Redshift)
//!   are surfaced cleanly in `CloudDiscoveryReport::warnings` while returning all accessible
//!   resources.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::cloud_auth::{CloudAuthConfig, CloudProvider};
use crate::driver::EngineId;

#[cfg(feature = "http-tls")]
use tokio_util::sync::CancellationToken;

#[cfg(feature = "http-tls")]
use crate::cloud_auth::{
    enforce_air_gap_policy, extract_all_xml_blocks, extract_xml_tag, truncate_snippet,
    unescape_xml, AwsCredentials, AzureScope, CloudAuthMode,
};
#[cfg(feature = "http-tls")]
use crate::error::{CairnError, CairnResult};
#[cfg(feature = "http-tls")]
use crate::http_client::{
    format_amz_date_now, percent_encode_path_segment, sign_aws_sigv4, AwsSigV4Params, HttpClient,
    HttpClientConfig, HttpRequest,
};
#[cfg(feature = "http-tls")]
use crate::secret::SecretString;

#[cfg(feature = "http-tls")]
const MAX_EXPLORER_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Non-secret one-click connection preset generated for a discovered cloud resource.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudConnectionPreset {
    pub name: String,
    pub engine: EngineId,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub database: Option<String>,
    pub tls_enabled: bool,
    pub cloud_auth: CloudAuthConfig,
    #[serde(default)]
    pub extra_options: BTreeMap<String, String>,
}

/// Normalized cloud database resource discovered by AWS, GCP, or Azure Cloud Explorer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudDiscoveredResource {
    pub provider: CloudProvider,
    pub resource_kind: String,
    pub engine: EngineId,
    pub name: String,
    pub region: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub database: Option<String>,
    pub endpoint_url: Option<String>,
    pub iam_auth_supported: bool,
    pub status: Option<String>,
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
    pub one_click_preset: CloudConnectionPreset,
}

/// Aggregated discovery result returned by `discover_*_resources`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudDiscoveryReport {
    pub provider: CloudProvider,
    pub resources: Vec<CloudDiscoveredResource>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Optional endpoint overrides for AWS Cloud Explorer (useful for LocalStack / loopback tests).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsExplorerEndpoints {
    pub rds_endpoint: Option<String>,
    pub dynamodb_endpoint: Option<String>,
    pub redshift_endpoint: Option<String>,
    pub athena_endpoint: Option<String>,
}

/// Optional endpoint overrides for GCP Cloud Explorer (useful for emulators / loopback tests).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GcpExplorerEndpoints {
    pub sqladmin_endpoint: Option<String>,
    pub spanner_endpoint: Option<String>,
    pub bigquery_endpoint: Option<String>,
    pub firestore_endpoint: Option<String>,
}

/// Optional endpoint overrides for Azure Cloud Explorer (useful for sovereign clouds / loopback tests).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AzureExplorerEndpoints {
    pub arm_endpoint: Option<String>,
}

// ---------------------------------------------------------------------------
// AWS Cloud Explorer (`#[cfg(feature = "http-tls")]`)
// ---------------------------------------------------------------------------

#[cfg(feature = "http-tls")]
fn validate_explorer_id(label: &str, value: &str) -> CairnResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.bytes().any(|b| {
            b == b'/'
                || b == b'?'
                || b == b'#'
                || b == b'\\'
                || b == b'@'
                || b.is_ascii_whitespace()
                || b.is_ascii_control()
        })
    {
        return Err(CairnError::invalid_input(format!(
            "{label} must be non-empty and contain no path or control characters"
        )));
    }
    Ok(trimmed.to_string())
}

#[cfg(feature = "http-tls")]
#[allow(clippy::too_many_arguments)]
async fn send_aws_signed_post(
    endpoint_url: &str,
    region: &str,
    service: &str,
    creds: &AwsCredentials,
    content_type: &str,
    amz_target: Option<&str>,
    body: &str,
    cancel: &CancellationToken,
) -> CairnResult<String> {
    let (mut cfg, base_path) = HttpClientConfig::from_url(endpoint_url)?;
    cfg.max_response_bytes = MAX_EXPLORER_RESPONSE_BYTES;
    let host_header = cfg.host_header_value();
    let client = HttpClient::new(cfg)?;
    let path = if base_path.is_empty() {
        "/".to_string()
    } else {
        base_path
    };

    let amz_date = format_amz_date_now();
    let mut extra_headers: Vec<(&str, &str)> = vec![("content-type", content_type)];
    if let Some(target) = amz_target {
        extra_headers.push(("x-amz-target", target));
    }

    let sig_headers = sign_aws_sigv4(&AwsSigV4Params {
        method: "POST",
        host: &host_header,
        path: &path,
        query: "",
        region,
        service,
        access_key_id: &creds.access_key_id,
        secret_access_key: &creds.secret_access_key,
        session_token: creds.session_token.as_ref(),
        amz_date: &amz_date,
        extra_headers: &extra_headers,
        payload: body.as_bytes(),
        include_payload_sha256_header: true,
    })?;

    let mut req = HttpRequest::post(path)
        .header("Content-Type", content_type)
        .headers(sig_headers)
        .body(body.as_bytes().to_vec());
    if let Some(target) = amz_target {
        req = req.header("X-Amz-Target", target);
    }

    let resp = client.send(&req, cancel).await?;
    let text = resp.body_string_lossy();
    if !resp.is_success() {
        return Err(CairnError::protocol(format!(
            "AWS {service} returned HTTP {}: {}",
            resp.status,
            truncate_snippet(&text, 256)
        )));
    }
    Ok(text)
}

/// Discover AWS database resources across RDS/Aurora, DynamoDB, Redshift, and Athena.
#[cfg(feature = "http-tls")]
pub async fn discover_aws_resources(
    creds: &AwsCredentials,
    region: &str,
    endpoint_overrides: Option<&AwsExplorerEndpoints>,
    air_gapped: bool,
    cancel: &CancellationToken,
) -> CairnResult<CloudDiscoveryReport> {
    let clean_region = validate_explorer_id("AWS region", region)?;

    let rds_url = endpoint_overrides
        .and_then(|e| e.rds_endpoint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://rds.{clean_region}.amazonaws.com"));
    let dynamo_url = endpoint_overrides
        .and_then(|e| e.dynamodb_endpoint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://dynamodb.{clean_region}.amazonaws.com"));
    let redshift_url = endpoint_overrides
        .and_then(|e| e.redshift_endpoint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://redshift.{clean_region}.amazonaws.com"));
    let athena_url = endpoint_overrides
        .and_then(|e| e.athena_endpoint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("https://athena.{clean_region}.amazonaws.com"));

    // Fail-closed Air-Gap check across all target endpoints BEFORE issuing any I/O.
    for url in [&rds_url, &dynamo_url, &redshift_url, &athena_url] {
        enforce_air_gap_policy(air_gapped, url)?;
    }

    let mut resources = Vec::new();
    let mut warnings = Vec::new();

    // 1. RDS / Aurora
    match send_aws_signed_post(
        &rds_url,
        &clean_region,
        "rds",
        creds,
        "application/x-www-form-urlencoded",
        None,
        "Action=DescribeDBInstances&Version=2014-10-31",
        cancel,
    )
    .await
    {
        Ok(xml) => resources.extend(parse_aws_rds_instances_xml(&xml, &clean_region)),
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("AWS RDS discovery skipped: {err}")),
    }

    // 2. DynamoDB
    match send_aws_signed_post(
        &dynamo_url,
        &clean_region,
        "dynamodb",
        creds,
        "application/x-amz-json-1.0",
        Some("DynamoDB_20120810.ListTables"),
        "{}",
        cancel,
    )
    .await
    {
        Ok(json) => match parse_aws_dynamodb_tables_json(&json, &clean_region, &dynamo_url) {
            Ok(items) => resources.extend(items),
            Err(err) => warnings.push(format!("AWS DynamoDB response parse warning: {err}")),
        },
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("AWS DynamoDB discovery skipped: {err}")),
    }

    // 3. Redshift
    match send_aws_signed_post(
        &redshift_url,
        &clean_region,
        "redshift",
        creds,
        "application/x-www-form-urlencoded",
        None,
        "Action=DescribeClusters&Version=2012-12-01",
        cancel,
    )
    .await
    {
        Ok(xml) => resources.extend(parse_aws_redshift_clusters_xml(&xml, &clean_region)),
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("AWS Redshift discovery skipped: {err}")),
    }

    // 4. Athena
    match send_aws_signed_post(
        &athena_url,
        &clean_region,
        "athena",
        creds,
        "application/x-amz-json-1.1",
        Some("AmazonAthena.ListWorkGroups"),
        "{}",
        cancel,
    )
    .await
    {
        Ok(json) => match parse_aws_athena_workgroups_json(&json, &clean_region, &athena_url) {
            Ok(items) => resources.extend(items),
            Err(err) => warnings.push(format!("AWS Athena response parse warning: {err}")),
        },
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("AWS Athena discovery skipped: {err}")),
    }

    Ok(CloudDiscoveryReport {
        provider: CloudProvider::Aws,
        resources,
        warnings,
    })
}

/// Parse AWS RDS `DescribeDBInstances` XML response into normalized `CloudDiscoveredResource` entries.
#[cfg(feature = "http-tls")]
pub fn parse_aws_rds_instances_xml(xml: &str, region: &str) -> Vec<CloudDiscoveredResource> {
    let mut out = Vec::new();
    for block in extract_all_xml_blocks(xml, "DBInstance") {
        let Some(name) = extract_xml_tag(block, "DBInstanceIdentifier")
            .map(unescape_xml)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let raw_engine = extract_xml_tag(block, "Engine")
            .map(unescape_xml)
            .unwrap_or_default();
        let Some(engine) = map_aws_rds_engine(&raw_engine) else {
            continue;
        };

        let endpoint_block = extract_xml_tag(block, "Endpoint").unwrap_or("");
        let host = extract_xml_tag(endpoint_block, "Address")
            .map(unescape_xml)
            .filter(|s| !s.is_empty());
        let port = extract_xml_tag(endpoint_block, "Port")
            .and_then(|p| p.parse::<u16>().ok())
            .or_else(|| engine.default_port());
        let database = extract_xml_tag(block, "DBName")
            .map(unescape_xml)
            .filter(|s| !s.is_empty());
        let status = extract_xml_tag(block, "DBInstanceStatus")
            .map(unescape_xml)
            .filter(|s| !s.is_empty());
        let iam_auth_supported = extract_xml_tag(block, "IAMDatabaseAuthenticationEnabled")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"));

        let mut metadata = BTreeMap::new();
        metadata.insert("awsEngine".to_string(), raw_engine);
        if let Some(ver) = extract_xml_tag(block, "EngineVersion")
            .map(unescape_xml)
            .filter(|s| !s.is_empty())
        {
            metadata.insert("engineVersion".to_string(), ver);
        }
        if let Some(cls) = extract_xml_tag(block, "DBInstanceClass")
            .map(unescape_xml)
            .filter(|s| !s.is_empty())
        {
            metadata.insert("instanceClass".to_string(), cls);
        }

        let cloud_auth = CloudAuthConfig {
            provider: Some(CloudProvider::Aws),
            auth_mode: if iam_auth_supported {
                CloudAuthMode::AwsRdsIam
            } else {
                CloudAuthMode::AwsProfile
            },
            aws_region: Some(region.to_string()),
            ..CloudAuthConfig::default()
        };

        out.push(CloudDiscoveredResource {
            provider: CloudProvider::Aws,
            resource_kind: "rds_instance".to_string(),
            engine,
            name: name.clone(),
            region: Some(region.to_string()),
            host: host.clone(),
            port,
            database: database.clone(),
            endpoint_url: None,
            iam_auth_supported,
            status,
            metadata,
            one_click_preset: CloudConnectionPreset {
                name: format!("AWS RDS · {name}"),
                engine,
                host,
                port,
                database,
                tls_enabled: true,
                cloud_auth,
                extra_options: BTreeMap::new(),
            },
        });
    }
    out
}

#[cfg(feature = "http-tls")]
fn map_aws_rds_engine(raw: &str) -> Option<EngineId> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower == "postgres" || lower == "aurora-postgresql" || lower.starts_with("custom-postgres") {
        Some(EngineId::Postgres)
    } else if lower == "mysql" || lower == "aurora-mysql" || lower == "aurora" {
        Some(EngineId::Mysql)
    } else if lower == "mariadb" {
        Some(EngineId::MariaDb)
    } else if lower.starts_with("sqlserver") {
        Some(EngineId::SqlServer)
    } else if lower.starts_with("oracle") {
        Some(EngineId::Oracle)
    } else {
        None
    }
}

/// Parse AWS DynamoDB `ListTables` JSON response.
#[cfg(feature = "http-tls")]
pub fn parse_aws_dynamodb_tables_json(
    raw_json: &str,
    region: &str,
    endpoint_url: &str,
) -> CairnResult<Vec<CloudDiscoveredResource>> {
    let val: serde_json::Value = serde_json::from_str(raw_json.trim())
        .map_err(|e| CairnError::protocol(format!("invalid DynamoDB ListTables JSON: {e}")))?;
    let tables = val
        .get("TableNames")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::new();
    for item in tables {
        let Some(table_name) = item.as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let mut extra = BTreeMap::new();
        extra.insert("region".to_string(), region.to_string());
        extra.insert("endpointUrl".to_string(), endpoint_url.to_string());

        let cloud_auth = CloudAuthConfig {
            provider: Some(CloudProvider::Aws),
            auth_mode: CloudAuthMode::AwsProfile,
            aws_region: Some(region.to_string()),
            ..CloudAuthConfig::default()
        };

        out.push(CloudDiscoveredResource {
            provider: CloudProvider::Aws,
            resource_kind: "dynamodb_table".to_string(),
            engine: EngineId::DynamoDb,
            name: table_name.to_string(),
            region: Some(region.to_string()),
            host: None,
            port: Some(443),
            database: Some(table_name.to_string()),
            endpoint_url: Some(endpoint_url.to_string()),
            iam_auth_supported: true,
            status: Some("ACTIVE".to_string()),
            metadata: BTreeMap::new(),
            one_click_preset: CloudConnectionPreset {
                name: format!("AWS DynamoDB · {table_name}"),
                engine: EngineId::DynamoDb,
                host: None,
                port: Some(443),
                database: Some(table_name.to_string()),
                tls_enabled: true,
                cloud_auth,
                extra_options: extra,
            },
        });
    }
    Ok(out)
}

/// Parse AWS Redshift `DescribeClusters` XML response.
#[cfg(feature = "http-tls")]
pub fn parse_aws_redshift_clusters_xml(xml: &str, region: &str) -> Vec<CloudDiscoveredResource> {
    let mut out = Vec::new();
    for block in extract_all_xml_blocks(xml, "Cluster") {
        let Some(name) = extract_xml_tag(block, "ClusterIdentifier")
            .map(unescape_xml)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let endpoint_block = extract_xml_tag(block, "Endpoint").unwrap_or("");
        let host = extract_xml_tag(endpoint_block, "Address")
            .map(unescape_xml)
            .filter(|s| !s.is_empty());
        let port = extract_xml_tag(endpoint_block, "Port")
            .and_then(|p| p.parse::<u16>().ok())
            .or(Some(5439));
        let database = extract_xml_tag(block, "DBName")
            .map(unescape_xml)
            .filter(|s| !s.is_empty());
        let status = extract_xml_tag(block, "ClusterStatus")
            .map(unescape_xml)
            .filter(|s| !s.is_empty());

        let mut metadata = BTreeMap::new();
        if let Some(node_type) = extract_xml_tag(block, "NodeType")
            .map(unescape_xml)
            .filter(|s| !s.is_empty())
        {
            metadata.insert("nodeType".to_string(), node_type);
        }

        let cloud_auth = CloudAuthConfig {
            provider: Some(CloudProvider::Aws),
            auth_mode: CloudAuthMode::AwsProfile,
            aws_region: Some(region.to_string()),
            ..CloudAuthConfig::default()
        };

        out.push(CloudDiscoveredResource {
            provider: CloudProvider::Aws,
            resource_kind: "redshift_cluster".to_string(),
            engine: EngineId::Redshift,
            name: name.clone(),
            region: Some(region.to_string()),
            host: host.clone(),
            port,
            database: database.clone(),
            endpoint_url: None,
            iam_auth_supported: true,
            status,
            metadata,
            one_click_preset: CloudConnectionPreset {
                name: format!("AWS Redshift · {name}"),
                engine: EngineId::Redshift,
                host,
                port,
                database,
                tls_enabled: true,
                cloud_auth,
                extra_options: BTreeMap::new(),
            },
        });
    }
    out
}

/// Parse AWS Athena `ListWorkGroups` JSON response.
#[cfg(feature = "http-tls")]
pub fn parse_aws_athena_workgroups_json(
    raw_json: &str,
    region: &str,
    endpoint_url: &str,
) -> CairnResult<Vec<CloudDiscoveredResource>> {
    let val: serde_json::Value = serde_json::from_str(raw_json.trim())
        .map_err(|e| CairnError::protocol(format!("invalid Athena ListWorkGroups JSON: {e}")))?;
    let wgs = val
        .get("WorkGroups")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::new();
    for item in wgs {
        let Some(name) = item
            .get("Name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let status = item
            .get("State")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let mut metadata = BTreeMap::new();
        if let Some(desc) = item
            .get("Description")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            metadata.insert("description".to_string(), desc.to_string());
        }

        let cloud_auth = CloudAuthConfig {
            provider: Some(CloudProvider::Aws),
            auth_mode: CloudAuthMode::AwsProfile,
            aws_region: Some(region.to_string()),
            athena_workgroup: Some(name.to_string()),
            athena_catalog: Some("AwsDataCatalog".to_string()),
            ..CloudAuthConfig::default()
        };

        out.push(CloudDiscoveredResource {
            provider: CloudProvider::Aws,
            resource_kind: "athena_workgroup".to_string(),
            engine: EngineId::Athena,
            name: name.to_string(),
            region: Some(region.to_string()),
            host: None,
            port: Some(443),
            database: Some("default".to_string()),
            endpoint_url: Some(endpoint_url.to_string()),
            iam_auth_supported: true,
            status,
            metadata,
            one_click_preset: CloudConnectionPreset {
                name: format!("AWS Athena · {name}"),
                engine: EngineId::Athena,
                host: None,
                port: Some(443),
                database: Some("default".to_string()),
                tls_enabled: true,
                cloud_auth,
                extra_options: BTreeMap::new(),
            },
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// GCP Cloud Explorer (`#[cfg(feature = "http-tls")]`)
// ---------------------------------------------------------------------------

#[cfg(feature = "http-tls")]
async fn send_bearer_get(
    base_url: &str,
    suffix_path: &str,
    access_token: &SecretString,
    cancel: &CancellationToken,
) -> CairnResult<serde_json::Value> {
    let (mut cfg, base_path) = HttpClientConfig::from_url(base_url)?;
    cfg.max_response_bytes = MAX_EXPLORER_RESPONSE_BYTES;
    let client = HttpClient::new(cfg)?;
    let full_path = format!("{base_path}{suffix_path}");
    let req = HttpRequest::get(full_path)
        .header("Authorization", format!("Bearer {}", access_token.expose()))
        .header("Accept", "application/json");
    let resp = client.send(&req, cancel).await?;
    if !resp.is_success() {
        return Err(CairnError::protocol(format!(
            "cloud API returned HTTP {}: {}",
            resp.status,
            truncate_snippet(&resp.body_string_lossy(), 256)
        )));
    }
    serde_json::from_slice(&resp.body)
        .map_err(|e| CairnError::protocol(format!("invalid JSON response from cloud API: {e}")))
}

/// Discover GCP database resources across Cloud SQL, Cloud Spanner, BigQuery, and Firestore.
#[cfg(feature = "http-tls")]
pub async fn discover_gcp_resources(
    access_token: &SecretString,
    project_id: &str,
    endpoint_overrides: Option<&GcpExplorerEndpoints>,
    air_gapped: bool,
    cancel: &CancellationToken,
) -> CairnResult<CloudDiscoveryReport> {
    if access_token.is_empty() {
        return Err(CairnError::invalid_input(
            "GCP access_token must not be empty",
        ));
    }
    let clean_project = validate_explorer_id("GCP project_id", project_id)?;
    let enc_project = percent_encode_path_segment(&clean_project);

    let sqladmin_url = endpoint_overrides
        .and_then(|e| e.sqladmin_endpoint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://sqladmin.googleapis.com");
    let spanner_url = endpoint_overrides
        .and_then(|e| e.spanner_endpoint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://spanner.googleapis.com");
    let bigquery_url = endpoint_overrides
        .and_then(|e| e.bigquery_endpoint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://bigquery.googleapis.com");
    let firestore_url = endpoint_overrides
        .and_then(|e| e.firestore_endpoint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://firestore.googleapis.com");

    for url in [sqladmin_url, spanner_url, bigquery_url, firestore_url] {
        enforce_air_gap_policy(air_gapped, url)?;
    }

    let mut resources = Vec::new();
    let mut warnings = Vec::new();

    // 1. Cloud SQL
    match send_bearer_get(
        sqladmin_url,
        &format!("/v1/projects/{enc_project}/instances"),
        access_token,
        cancel,
    )
    .await
    {
        Ok(val) => resources.extend(parse_gcp_cloud_sql_json(&val, &clean_project)),
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("GCP Cloud SQL discovery skipped: {err}")),
    }

    // 2. Cloud Spanner
    match send_bearer_get(
        spanner_url,
        &format!("/v1/projects/{enc_project}/instances"),
        access_token,
        cancel,
    )
    .await
    {
        Ok(val) => resources.extend(parse_gcp_spanner_json(&val, &clean_project)),
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("GCP Cloud Spanner discovery skipped: {err}")),
    }

    // 3. BigQuery
    match send_bearer_get(
        bigquery_url,
        &format!("/bigquery/v2/projects/{enc_project}/datasets"),
        access_token,
        cancel,
    )
    .await
    {
        Ok(val) => resources.extend(parse_gcp_bigquery_json(&val, &clean_project)),
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("GCP BigQuery discovery skipped: {err}")),
    }

    // 4. Firestore
    match send_bearer_get(
        firestore_url,
        &format!("/v1/projects/{enc_project}/databases"),
        access_token,
        cancel,
    )
    .await
    {
        Ok(val) => resources.extend(parse_gcp_firestore_json(&val, &clean_project)),
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("GCP Firestore discovery skipped: {err}")),
    }

    Ok(CloudDiscoveryReport {
        provider: CloudProvider::Gcp,
        resources,
        warnings,
    })
}

#[cfg(feature = "http-tls")]
fn parse_gcp_cloud_sql_json(
    val: &serde_json::Value,
    project_id: &str,
) -> Vec<CloudDiscoveredResource> {
    let mut out = Vec::new();
    let Some(items) = val.get("items").and_then(|v| v.as_array()) else {
        return out;
    };

    for item in items {
        let Some(name) = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let db_ver = item
            .get("databaseVersion")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let upper = db_ver.to_ascii_uppercase();
        let engine = if upper.starts_with("POSTGRES") {
            EngineId::Postgres
        } else if upper.starts_with("MYSQL") {
            EngineId::Mysql
        } else if upper.starts_with("SQLSERVER") {
            EngineId::SqlServer
        } else {
            continue;
        };

        let host = item
            .get("ipAddresses")
            .and_then(|v| v.as_array())
            .and_then(|addrs| {
                addrs
                    .iter()
                    .find(|a| {
                        a.get("type")
                            .and_then(|t| t.as_str())
                            .is_some_and(|t| t.eq_ignore_ascii_case("PRIMARY"))
                    })
                    .or_else(|| addrs.first())
                    .and_then(|a| a.get("ipAddress"))
                    .and_then(|ip| ip.as_str())
            })
            .map(str::to_string);
        let region = item
            .get("region")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let connection_name = item
            .get("connectionName")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let status = item
            .get("state")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let iam_auth_supported = matches!(engine, EngineId::Postgres | EngineId::Mysql);
        let port = engine.default_port();

        let mut metadata = BTreeMap::new();
        metadata.insert("databaseVersion".to_string(), db_ver.to_string());
        if let Some(conn) = &connection_name {
            metadata.insert("connectionName".to_string(), conn.clone());
        }

        let cloud_auth = CloudAuthConfig {
            provider: Some(CloudProvider::Gcp),
            auth_mode: if iam_auth_supported {
                CloudAuthMode::GcpCloudSqlIam
            } else {
                CloudAuthMode::GcpAdc
            },
            gcp_project_id: Some(project_id.to_string()),
            gcp_cloud_sql_instance: connection_name,
            ..CloudAuthConfig::default()
        };

        out.push(CloudDiscoveredResource {
            provider: CloudProvider::Gcp,
            resource_kind: "cloud_sql_instance".to_string(),
            engine,
            name: name.to_string(),
            region,
            host: host.clone(),
            port,
            database: None,
            endpoint_url: None,
            iam_auth_supported,
            status,
            metadata,
            one_click_preset: CloudConnectionPreset {
                name: format!("GCP Cloud SQL · {name}"),
                engine,
                host,
                port,
                database: None,
                tls_enabled: true,
                cloud_auth,
                extra_options: BTreeMap::new(),
            },
        });
    }
    out
}

#[cfg(feature = "http-tls")]
fn parse_gcp_spanner_json(
    val: &serde_json::Value,
    project_id: &str,
) -> Vec<CloudDiscoveredResource> {
    let mut out = Vec::new();
    let Some(items) = val.get("instances").and_then(|v| v.as_array()) else {
        return out;
    };

    for item in items {
        let Some(full_name) = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let short_name = full_name
            .rsplit('/')
            .next()
            .unwrap_or(full_name)
            .to_string();
        let region = item
            .get("config")
            .and_then(|v| v.as_str())
            .and_then(|c| c.rsplit('/').next())
            .map(str::to_string);
        let status = item
            .get("state")
            .and_then(|v| v.as_str())
            .map(str::to_string);

        let mut extra = BTreeMap::new();
        extra.insert("projectId".to_string(), project_id.to_string());
        extra.insert("instanceId".to_string(), short_name.clone());

        let cloud_auth = CloudAuthConfig {
            provider: Some(CloudProvider::Gcp),
            auth_mode: CloudAuthMode::GcpAdc,
            gcp_project_id: Some(project_id.to_string()),
            ..CloudAuthConfig::default()
        };

        out.push(CloudDiscoveredResource {
            provider: CloudProvider::Gcp,
            resource_kind: "spanner_instance".to_string(),
            engine: EngineId::CloudSpanner,
            name: short_name.clone(),
            region,
            host: Some("spanner.googleapis.com".to_string()),
            port: Some(443),
            database: None,
            endpoint_url: Some("https://spanner.googleapis.com".to_string()),
            iam_auth_supported: true,
            status,
            metadata: BTreeMap::new(),
            one_click_preset: CloudConnectionPreset {
                name: format!("GCP Spanner · {short_name}"),
                engine: EngineId::CloudSpanner,
                host: Some("spanner.googleapis.com".to_string()),
                port: Some(443),
                database: None,
                tls_enabled: true,
                cloud_auth,
                extra_options: extra,
            },
        });
    }
    out
}

#[cfg(feature = "http-tls")]
fn parse_gcp_bigquery_json(
    val: &serde_json::Value,
    project_id: &str,
) -> Vec<CloudDiscoveredResource> {
    let mut out = Vec::new();
    let Some(items) = val.get("datasets").and_then(|v| v.as_array()) else {
        return out;
    };

    for item in items {
        let Some(dataset_id) = item
            .get("datasetReference")
            .and_then(|r| r.get("datasetId"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let region = item
            .get("location")
            .and_then(|v| v.as_str())
            .map(str::to_string);

        let mut extra = BTreeMap::new();
        extra.insert("projectId".to_string(), project_id.to_string());

        let cloud_auth = CloudAuthConfig {
            provider: Some(CloudProvider::Gcp),
            auth_mode: CloudAuthMode::GcpAdc,
            gcp_project_id: Some(project_id.to_string()),
            ..CloudAuthConfig::default()
        };

        out.push(CloudDiscoveredResource {
            provider: CloudProvider::Gcp,
            resource_kind: "bigquery_dataset".to_string(),
            engine: EngineId::BigQuery,
            name: dataset_id.to_string(),
            region,
            host: Some("bigquery.googleapis.com".to_string()),
            port: Some(443),
            database: Some(dataset_id.to_string()),
            endpoint_url: Some("https://bigquery.googleapis.com".to_string()),
            iam_auth_supported: true,
            status: Some("ACTIVE".to_string()),
            metadata: BTreeMap::new(),
            one_click_preset: CloudConnectionPreset {
                name: format!("GCP BigQuery · {dataset_id}"),
                engine: EngineId::BigQuery,
                host: Some("bigquery.googleapis.com".to_string()),
                port: Some(443),
                database: Some(dataset_id.to_string()),
                tls_enabled: true,
                cloud_auth,
                extra_options: extra,
            },
        });
    }
    out
}

#[cfg(feature = "http-tls")]
fn parse_gcp_firestore_json(
    val: &serde_json::Value,
    project_id: &str,
) -> Vec<CloudDiscoveredResource> {
    let mut out = Vec::new();
    let Some(items) = val.get("databases").and_then(|v| v.as_array()) else {
        return out;
    };

    for item in items {
        let Some(full_name) = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let db_id = full_name
            .rsplit('/')
            .next()
            .unwrap_or("(default)")
            .to_string();
        let region = item
            .get("locationId")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let db_type = item
            .get("type")
            .and_then(|v| v.as_str())
            .map(str::to_string);

        let mut metadata = BTreeMap::new();
        if let Some(t) = db_type {
            metadata.insert("firestoreType".to_string(), t);
        }

        let cloud_auth = CloudAuthConfig {
            provider: Some(CloudProvider::Gcp),
            auth_mode: CloudAuthMode::GcpAdc,
            gcp_project_id: Some(project_id.to_string()),
            firestore_database: Some(db_id.clone()),
            ..CloudAuthConfig::default()
        };

        out.push(CloudDiscoveredResource {
            provider: CloudProvider::Gcp,
            resource_kind: "firestore_database".to_string(),
            engine: EngineId::Firestore,
            name: db_id.clone(),
            region,
            host: Some("firestore.googleapis.com".to_string()),
            port: Some(443),
            database: Some(db_id.clone()),
            endpoint_url: Some("https://firestore.googleapis.com".to_string()),
            iam_auth_supported: true,
            status: Some("ACTIVE".to_string()),
            metadata,
            one_click_preset: CloudConnectionPreset {
                name: format!("GCP Firestore · {project_id}/{db_id}"),
                engine: EngineId::Firestore,
                host: Some("firestore.googleapis.com".to_string()),
                port: Some(443),
                database: Some(db_id),
                tls_enabled: true,
                cloud_auth,
                extra_options: BTreeMap::new(),
            },
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Microsoft Azure Cloud Explorer (`#[cfg(feature = "http-tls")]`)
// ---------------------------------------------------------------------------

/// Discover Microsoft Azure database resources across Azure SQL Servers, PostgreSQL Flexible
/// Servers, MySQL Flexible Servers, and Azure Cosmos DB Accounts via ARM REST APIs.
#[cfg(feature = "http-tls")]
pub async fn discover_azure_resources(
    access_token: &SecretString,
    subscription_id: &str,
    endpoint_overrides: Option<&AzureExplorerEndpoints>,
    air_gapped: bool,
    cancel: &CancellationToken,
) -> CairnResult<CloudDiscoveryReport> {
    if access_token.is_empty() {
        return Err(CairnError::invalid_input(
            "Azure access_token must not be empty",
        ));
    }
    let clean_sub = validate_explorer_id("Azure subscription_id", subscription_id)?;
    let enc_sub = percent_encode_path_segment(&clean_sub);

    let arm_url = endpoint_overrides
        .and_then(|e| e.arm_endpoint.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://management.azure.com");
    enforce_air_gap_policy(air_gapped, arm_url)?;

    let mut resources = Vec::new();
    let mut warnings = Vec::new();

    // 1. Azure SQL Servers
    match send_bearer_get(
        arm_url,
        &format!("/subscriptions/{enc_sub}/providers/Microsoft.Sql/servers?api-version=2021-11-01"),
        access_token,
        cancel,
    )
    .await
    {
        Ok(val) => resources.extend(parse_azure_arm_servers(
            &val,
            &clean_sub,
            "azure_sql_server",
            "Azure SQL",
            EngineId::SqlServer,
            1433,
            AzureScope::AzureSql.as_str(),
        )),
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("Azure SQL discovery skipped: {err}")),
    }

    // 2. Azure PostgreSQL Flexible Servers
    match send_bearer_get(
        arm_url,
        &format!(
            "/subscriptions/{enc_sub}/providers/Microsoft.DBforPostgreSQL/flexibleServers?api-version=2022-12-01"
        ),
        access_token,
        cancel,
    )
    .await
    {
        Ok(val) => resources.extend(parse_azure_arm_servers(
            &val,
            &clean_sub,
            "azure_postgres_flexible",
            "Azure PostgreSQL",
            EngineId::Postgres,
            5432,
            AzureScope::OssRdbms.as_str(),
        )),
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("Azure PostgreSQL discovery skipped: {err}")),
    }

    // 3. Azure MySQL Flexible Servers
    match send_bearer_get(
        arm_url,
        &format!(
            "/subscriptions/{enc_sub}/providers/Microsoft.DBforMySQL/flexibleServers?api-version=2021-05-01"
        ),
        access_token,
        cancel,
    )
    .await
    {
        Ok(val) => resources.extend(parse_azure_arm_servers(
            &val,
            &clean_sub,
            "azure_mysql_flexible",
            "Azure MySQL",
            EngineId::Mysql,
            3306,
            AzureScope::OssRdbms.as_str(),
        )),
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("Azure MySQL discovery skipped: {err}")),
    }

    // 4. Azure Cosmos DB Accounts
    match send_bearer_get(
        arm_url,
        &format!(
            "/subscriptions/{enc_sub}/providers/Microsoft.DocumentDB/databaseAccounts?api-version=2023-04-15"
        ),
        access_token,
        cancel,
    )
    .await
    {
        Ok(val) => resources.extend(parse_azure_cosmos_accounts(&val, &clean_sub)),
        Err(CairnError::Cancelled) => return Err(CairnError::Cancelled),
        Err(err) => warnings.push(format!("Azure Cosmos DB discovery skipped: {err}")),
    }

    Ok(CloudDiscoveryReport {
        provider: CloudProvider::Azure,
        resources,
        warnings,
    })
}

#[cfg(feature = "http-tls")]
fn parse_azure_arm_servers(
    val: &serde_json::Value,
    subscription_id: &str,
    resource_kind: &str,
    label_prefix: &str,
    engine: EngineId,
    default_port: u16,
    scope: &str,
) -> Vec<CloudDiscoveredResource> {
    let mut out = Vec::new();
    let Some(items) = val.get("value").and_then(|v| v.as_array()) else {
        return out;
    };

    for item in items {
        let Some(name) = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let props = item.get("properties");
        let fqdn = props
            .and_then(|p| p.get("fullyQualifiedDomainName"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let region = item
            .get("location")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let status = props
            .and_then(|p| p.get("state").or_else(|| p.get("provisioningState")))
            .and_then(|v| v.as_str())
            .map(str::to_string);

        let mut metadata = BTreeMap::new();
        if let Some(ver) = props
            .and_then(|p| p.get("version"))
            .and_then(|v| v.as_str())
        {
            metadata.insert("version".to_string(), ver.to_string());
        }

        let cloud_auth = CloudAuthConfig {
            provider: Some(CloudProvider::Azure),
            auth_mode: CloudAuthMode::AzureEntraDeviceCode,
            azure_subscription_id: Some(subscription_id.to_string()),
            azure_scope: Some(scope.to_string()),
            ..CloudAuthConfig::default()
        };

        out.push(CloudDiscoveredResource {
            provider: CloudProvider::Azure,
            resource_kind: resource_kind.to_string(),
            engine,
            name: name.to_string(),
            region,
            host: fqdn.clone(),
            port: Some(default_port),
            database: None,
            endpoint_url: None,
            iam_auth_supported: true,
            status,
            metadata,
            one_click_preset: CloudConnectionPreset {
                name: format!("{label_prefix} · {name}"),
                engine,
                host: fqdn,
                port: Some(default_port),
                database: None,
                tls_enabled: true,
                cloud_auth,
                extra_options: BTreeMap::new(),
            },
        });
    }
    out
}

#[cfg(feature = "http-tls")]
fn parse_azure_cosmos_accounts(
    val: &serde_json::Value,
    subscription_id: &str,
) -> Vec<CloudDiscoveredResource> {
    let mut out = Vec::new();
    let Some(items) = val.get("value").and_then(|v| v.as_array()) else {
        return out;
    };

    for item in items {
        let Some(name) = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let props = item.get("properties");
        let doc_endpoint = props
            .and_then(|p| p.get("documentEndpoint"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let host = doc_endpoint
            .as_deref()
            .and_then(|ep| HttpClientConfig::from_url(ep).ok().map(|(cfg, _)| cfg.host));
        let region = item
            .get("location")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let status = props
            .and_then(|p| p.get("provisioningState"))
            .and_then(|v| v.as_str())
            .map(str::to_string);

        let mut extra = BTreeMap::new();
        if let Some(ep) = &doc_endpoint {
            extra.insert("endpointUrl".to_string(), ep.clone());
        }

        let cloud_auth = CloudAuthConfig {
            provider: Some(CloudProvider::Azure),
            auth_mode: CloudAuthMode::AzureEntraDeviceCode,
            azure_subscription_id: Some(subscription_id.to_string()),
            azure_scope: Some(AzureScope::CosmosDb.as_str().to_string()),
            ..CloudAuthConfig::default()
        };

        out.push(CloudDiscoveredResource {
            provider: CloudProvider::Azure,
            resource_kind: "azure_cosmos_account".to_string(),
            engine: EngineId::CosmosDb,
            name: name.to_string(),
            region,
            host: host.clone(),
            port: Some(443),
            database: None,
            endpoint_url: doc_endpoint,
            iam_auth_supported: true,
            status,
            metadata: BTreeMap::new(),
            one_click_preset: CloudConnectionPreset {
                name: format!("Azure Cosmos DB · {name}"),
                engine: EngineId::CosmosDb,
                host,
                port: Some(443),
                database: None,
                tls_enabled: true,
                cloud_auth,
                extra_options: extra,
            },
        });
    }
    out
}
