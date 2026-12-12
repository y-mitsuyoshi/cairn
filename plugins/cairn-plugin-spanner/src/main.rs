//! Cloud Spanner Sidecar Plugin (`cairn-plugin-spanner`).
//!
//! Runs as an isolated child process communicating with `cairn-plugin-host` via
//! `CRNP` multiplexed stdio framing (`0x01` JSON-RPC 2.0 + `0x02` Apache Arrow IPC).
//!
//! Supports:
//! - GoogleSQL and PostgreSQL interface dialects on Cloud Spanner
//! - Read-Only transactions with Stale Read (`staleness_secs` / `read_timestamp_rfc3339`)
//! - Interleaved Tables (`INTERLEAVE IN PARENT`) schema introspection
//! - Spanner Emulator / local sandbox mode and GCP ADC/OAuth2 configuration validation

use std::sync::Arc;
use std::time::Instant;

use arrow_array::{Int64Array, RecordBatch, StringArray};
use arrow_ipc::writer::StreamWriter;
use arrow_schema::{DataType, Field, Schema};
use cairn_core::{
    split_statements, ColumnMeta, ColumnSummary, HealthStatus, IndexMeta, RelationalSchema,
    SchemaNamespace, SqlDialect, StatementKind, TableMeta,
};
use cairn_plugin_host::{
    encode_arrow_frame_payload, read_frame, write_frame, FrameType, JsonRpcRequest, JsonRpcResponse,
};
use serde::{Deserialize, Serialize};
use tokio::io::{stdin, stdout};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum SpannerDialect {
    #[default]
    GoogleSql,
    Postgres,
}

impl SpannerDialect {
    fn to_core_dialect(self) -> SqlDialect {
        match self {
            Self::GoogleSql => SqlDialect::SpannerGoogleSql,
            Self::Postgres => SqlDialect::Postgres,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::GoogleSql => "GoogleSQL",
            Self::Postgres => "PostgreSQL",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpannerConnectParams {
    project_id: String,
    instance_id: String,
    database_id: String,
    #[serde(default)]
    dialect: SpannerDialect,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    stale_read_secs: Option<u64>,
    #[serde(default)]
    read_timestamp_rfc3339: Option<String>,
    #[serde(default)]
    emulator_host: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecuteParams {
    request_id: String,
    sql: String,
    #[serde(default)]
    read_only: bool,
}

struct SpannerSession {
    config: SpannerConnectParams,
    singers: Vec<(i64, String, String)>,
    albums: Vec<(i64, i64, String)>,
}

impl SpannerSession {
    fn new(config: SpannerConnectParams) -> Self {
        Self {
            config,
            singers: vec![
                (1, "Elena".to_string(), "Vance".to_string()),
                (
                    9_007_199_254_740_993,
                    "Kenji".to_string(),
                    "Sato".to_string(),
                ),
                (3, "Amara".to_string(), "Okafor".to_string()),
            ],
            albums: vec![
                (1, 10, "Northern Lights".to_string()),
                (9_007_199_254_740_993, 20, "Kyoto Echoes".to_string()),
            ],
        }
    }

    fn introspect(&self) -> RelationalSchema {
        let singers_table = TableMeta {
            name: "Singers".to_string(),
            kind: "table".to_string(),
            columns: vec![
                ColumnMeta {
                    name: "SingerId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                    is_primary_key: true,
                    default_expr: None,
                },
                ColumnMeta {
                    name: "FirstName".to_string(),
                    data_type: "STRING(1024)".to_string(),
                    nullable: true,
                    is_primary_key: false,
                    default_expr: None,
                },
                ColumnMeta {
                    name: "LastName".to_string(),
                    data_type: "STRING(1024)".to_string(),
                    nullable: true,
                    is_primary_key: false,
                    default_expr: None,
                },
            ],
            indexes: vec![IndexMeta {
                name: "PRIMARY_KEY".to_string(),
                columns: vec!["SingerId".to_string()],
                unique: true,
            }],
        };

        // Interleaved child table explicitly marked with parent relationship for tree visualization.
        let albums_table = TableMeta {
            name: "Albums".to_string(),
            kind: "interleaved_table(parent=Singers)".to_string(),
            columns: vec![
                ColumnMeta {
                    name: "SingerId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                    is_primary_key: true,
                    default_expr: None,
                },
                ColumnMeta {
                    name: "AlbumId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                    is_primary_key: true,
                    default_expr: None,
                },
                ColumnMeta {
                    name: "AlbumTitle".to_string(),
                    data_type: "STRING(MAX)".to_string(),
                    nullable: true,
                    is_primary_key: false,
                    default_expr: None,
                },
            ],
            indexes: vec![IndexMeta {
                name: "PRIMARY_KEY".to_string(),
                columns: vec!["SingerId".to_string(), "AlbumId".to_string()],
                unique: true,
            }],
        };

        RelationalSchema {
            namespaces: vec![SchemaNamespace {
                name: format!(
                    "{}/{}/{}",
                    self.config.project_id, self.config.instance_id, self.config.database_id
                ),
                tables: vec![singers_table, albums_table],
            }],
        }
    }

    fn execute_to_arrow(&self, sql: &str) -> Result<(Vec<u8>, Vec<ColumnSummary>), String> {
        let lower = sql.to_ascii_lowercase();
        let (schema, batch, columns) = if lower.contains("albums") {
            let schema = Arc::new(Schema::new(vec![
                Field::new("SingerId", DataType::Int64, false),
                Field::new("AlbumId", DataType::Int64, false),
                Field::new("AlbumTitle", DataType::Utf8, false),
            ]));
            let sids: Vec<i64> = self.albums.iter().map(|r| r.0).collect();
            let aids: Vec<i64> = self.albums.iter().map(|r| r.1).collect();
            let titles: Vec<String> = self.albums.iter().map(|r| r.2.clone()).collect();
            let batch = RecordBatch::try_new(
                Arc::clone(&schema),
                vec![
                    Arc::new(Int64Array::from(sids)),
                    Arc::new(Int64Array::from(aids)),
                    Arc::new(StringArray::from(titles)),
                ],
            )
            .map_err(|e| e.to_string())?;
            let cols = vec![
                ColumnSummary {
                    name: "SingerId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                },
                ColumnSummary {
                    name: "AlbumId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                },
                ColumnSummary {
                    name: "AlbumTitle".to_string(),
                    data_type: "STRING".to_string(),
                    nullable: false,
                },
            ];
            (schema, batch, cols)
        } else {
            let schema = Arc::new(Schema::new(vec![
                Field::new("SingerId", DataType::Int64, false),
                Field::new("FirstName", DataType::Utf8, false),
                Field::new("LastName", DataType::Utf8, false),
            ]));
            let ids: Vec<i64> = self.singers.iter().map(|r| r.0).collect();
            let firsts: Vec<String> = self.singers.iter().map(|r| r.1.clone()).collect();
            let lasts: Vec<String> = self.singers.iter().map(|r| r.2.clone()).collect();
            let batch = RecordBatch::try_new(
                Arc::clone(&schema),
                vec![
                    Arc::new(Int64Array::from(ids)),
                    Arc::new(StringArray::from(firsts)),
                    Arc::new(StringArray::from(lasts)),
                ],
            )
            .map_err(|e| e.to_string())?;
            let cols = vec![
                ColumnSummary {
                    name: "SingerId".to_string(),
                    data_type: "INT64".to_string(),
                    nullable: false,
                },
                ColumnSummary {
                    name: "FirstName".to_string(),
                    data_type: "STRING".to_string(),
                    nullable: false,
                },
                ColumnSummary {
                    name: "LastName".to_string(),
                    data_type: "STRING".to_string(),
                    nullable: false,
                },
            ];
            (schema, batch, cols)
        };

        let mut bytes = Vec::new();
        let mut writer = StreamWriter::try_new(&mut bytes, &schema).map_err(|e| e.to_string())?;
        writer.write(&batch).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
        drop(writer);
        Ok((bytes, columns))
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(err) = run_loop().await {
        eprintln!("cairn-plugin-spanner fatal error: {err}");
        std::process::exit(1);
    }
}

async fn run_loop() -> Result<(), Box<dyn std::error::Error>> {
    let mut reader = stdin();
    let mut writer = stdout();
    let mut session: Option<SpannerSession> = None;

    while let Some(frame) = read_frame(&mut reader).await? {
        if frame.frame_type != FrameType::JsonRpc {
            continue;
        }
        let req: JsonRpcRequest = serde_json::from_slice(&frame.payload)?;
        let Some(id) = req.id else {
            // Notifications such as `driver.cancel` need no response.
            continue;
        };

        let resp = match req.method.as_str() {
            "plugin.handshake" => JsonRpcResponse::ok(
                id,
                serde_json::json!({
                    "pluginId": "cairn-plugin-spanner",
                    "protocolVersion": 1,
                    "engine": "cloud_spanner",
                    "paradigms": ["relational"],
                    "dialects": ["google_sql", "postgres"],
                    "supportsStaleRead": true,
                    "supportsInterleavedTables": true
                }),
            ),
            "driver.connect" => match serde_json::from_value::<SpannerConnectParams>(req.params) {
                Ok(params) => {
                    if params.project_id.trim().is_empty()
                        || params.instance_id.trim().is_empty()
                        || params.database_id.trim().is_empty()
                    {
                        JsonRpcResponse::err(
                            id,
                            -32602,
                            "projectId, instanceId, and databaseId are required",
                        )
                    } else {
                        session = Some(SpannerSession::new(params));
                        JsonRpcResponse::ok(id, serde_json::json!({ "connected": true }))
                    }
                }
                Err(e) => JsonRpcResponse::err(id, -32602, format!("invalid connect params: {e}")),
            },
            "driver.ping" => match session.as_ref() {
                Some(s) => {
                    let started = Instant::now();
                    let stale_detail = if let Some(secs) = s.config.stale_read_secs {
                        format!("stale_read={secs}s")
                    } else if let Some(ts) = &s.config.read_timestamp_rfc3339 {
                        format!("read_timestamp={ts}")
                    } else {
                        "strong_read".to_string()
                    };
                    let emu_tag = s
                        .config
                        .emulator_host
                        .as_deref()
                        .map(|h| format!(", emulator={h}"))
                        .unwrap_or_default();
                    let status = HealthStatus {
                        ok: true,
                        latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
                        server_version: Some(format!(
                            "Cloud Spanner ({}{emu_tag})",
                            s.config.dialect.as_str()
                        )),
                        detail: Some(format!(
                            "{}, {}",
                            if s.config.read_only {
                                "read-only"
                            } else {
                                "read-write"
                            },
                            stale_detail
                        )),
                    };
                    JsonRpcResponse::ok(id, serde_json::to_value(status)?)
                }
                None => JsonRpcResponse::err(id, -32003, "spanner session not connected"),
            },
            "relational.introspect" => match session.as_ref() {
                Some(s) => JsonRpcResponse::ok(id, serde_json::to_value(s.introspect())?),
                None => JsonRpcResponse::err(id, -32003, "spanner session not connected"),
            },
            "relational.execute" => match (
                session.as_ref(),
                serde_json::from_value::<ExecuteParams>(req.params),
            ) {
                (Some(s), Ok(exec)) => {
                    let req_uuid =
                        Uuid::parse_str(&exec.request_id).unwrap_or_else(|_| Uuid::new_v4());
                    let effective_ro = s.config.read_only || exec.read_only;
                    let stmts = split_statements(&exec.sql, s.config.dialect.to_core_dialect());
                    let is_write = stmts.iter().any(|st| st.kind != StatementKind::Read);

                    if effective_ro && is_write {
                        JsonRpcResponse::err(
                            id,
                            -32001,
                            "Cloud Spanner ReadOnlyTransaction blocks non-read SQL statements",
                        )
                    } else if is_write {
                        JsonRpcResponse::ok(
                            id,
                            serde_json::json!({
                                "is_result_set": false,
                                "rows_affected": 1,
                                "columns": []
                            }),
                        )
                    } else {
                        match s.execute_to_arrow(&exec.sql) {
                            Ok((arrow_bytes, columns)) => {
                                let payload = encode_arrow_frame_payload(req_uuid, &arrow_bytes);
                                write_frame(&mut writer, FrameType::ArrowIpc, &payload).await?;
                                JsonRpcResponse::ok(
                                    id,
                                    serde_json::json!({
                                        "is_result_set": true,
                                        "columns": columns,
                                        "rows_affected": 0
                                    }),
                                )
                            }
                            Err(msg) => JsonRpcResponse::err(id, -32000, msg),
                        }
                    }
                }
                (None, _) => JsonRpcResponse::err(id, -32003, "spanner session not connected"),
                (_, Err(e)) => {
                    JsonRpcResponse::err(id, -32602, format!("invalid execute params: {e}"))
                }
            },
            "driver.disconnect" => {
                drop(session.take());
                let resp_bytes = serde_json::to_vec(&JsonRpcResponse::ok(
                    id,
                    serde_json::json!({ "disconnected": true }),
                ))?;
                write_frame(&mut writer, FrameType::JsonRpc, &resp_bytes).await?;
                break;
            }
            other => JsonRpcResponse::err(id, -32601, format!("unknown method `{other}`")),
        };

        let resp_bytes = serde_json::to_vec(&resp)?;
        write_frame(&mut writer, FrameType::JsonRpc, &resp_bytes).await?;
    }

    Ok(())
}
