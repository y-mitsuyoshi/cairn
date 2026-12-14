#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::{Arc, RwLock};

use cairn_core::{
    ConnectionConfig, DefaultSafetyPolicy, EngineId, EnvironmentTag, MemoryCredentialProvider,
};
use cairn_mcp::{
    constant_time_eq, format_unix_secs_utc_iso8601, generate_bearer_token, is_allowed_mcp_origin,
    mask_bearer_token, run_stdio_io, start_http_server, McpAccessConfig, McpAuditStatus,
    McpHttpServerConfig, McpServer, MCP_PROTOCOL_VERSION_2024_11_05,
    MCP_PROTOCOL_VERSION_2025_03_26, MCP_SERVER_NAME, MCP_SERVER_VERSION,
};
use cairn_store::Store;
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn seed_sqlite_db(path: &Path, sql_script: &str) {
    let conn = rusqlite::Connection::open(path).expect("open rw sqlite");
    conn.execute_batch(sql_script)
        .unwrap_or_else(|e| panic!("seed SQL failed: {e}"));
}

fn sqlite_profile(id: Uuid, name: &str, env: EnvironmentTag, path: &Path) -> ConnectionConfig {
    ConnectionConfig {
        profile_id: id,
        name: name.to_string(),
        engine: EngineId::Sqlite,
        environment: env,
        read_only: false,
        host: None,
        port: None,
        database: None,
        username: None,
        file_path: Some(path.to_string_lossy().to_string()),
        tls_enabled: false,
        ssh_enabled: false,
        extra_options_json: None,
        cloud_auth: None,
    }
}

fn parse_tool_text(resp: &cairn_mcp::JsonRpcResponse) -> (bool, Value) {
    let result = resp.result.as_ref().expect("expected JSON-RPC result");
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let text = result["content"][0]["text"]
        .as_str()
        .expect("expected text content");
    let parsed: Value = serde_json::from_str(text).expect("tool text should be valid JSON");
    (is_error, parsed)
}

async fn send_raw_http(addr: std::net::SocketAddr, raw_req: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect loopback");
    stream
        .write_all(raw_req.as_bytes())
        .await
        .expect("write raw HTTP request");
    let mut resp_bytes = Vec::new();
    stream
        .read_to_end(&mut resp_bytes)
        .await
        .expect("read HTTP response");
    let resp_str = String::from_utf8(resp_bytes).expect("utf8 HTTP response");
    let (head, body) = resp_str.split_once("\r\n\r\n").expect("HTTP delimiter");
    let status_line = head.lines().next().expect("status line");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code token")
        .parse::<u16>()
        .expect("numeric status code");
    (status_code, head.to_string(), body.to_string())
}

#[test]
fn origin_validation_and_token_helpers() {
    assert!(is_allowed_mcp_origin("http://127.0.0.1"));
    assert!(is_allowed_mcp_origin("http://127.0.0.1:47321"));
    assert!(is_allowed_mcp_origin("http://localhost"));
    assert!(is_allowed_mcp_origin("http://localhost:1420"));
    assert!(is_allowed_mcp_origin("http://[::1]"));
    assert!(is_allowed_mcp_origin("http://[::1]:5173"));
    assert!(is_allowed_mcp_origin("tauri://localhost"));

    // External origins & prefix-spoofing attacks MUST be rejected.
    assert!(!is_allowed_mcp_origin("https://evil.example"));
    assert!(!is_allowed_mcp_origin("http://evil.example"));
    assert!(!is_allowed_mcp_origin("http://localhost.evil.example"));
    assert!(!is_allowed_mcp_origin("http://127.0.0.1.evil.example"));
    assert!(!is_allowed_mcp_origin("http://127.0.0.1:0"));
    assert!(!is_allowed_mcp_origin("http://localhost/path"));
    assert!(!is_allowed_mcp_origin("https://localhost:47321"));

    let tok1 = generate_bearer_token().expect("token 1");
    let tok2 = generate_bearer_token().expect("token 2");
    assert_eq!(tok1.expose().len(), 64);
    assert!(tok1.expose().bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(tok1.expose(), tok2.expose());
    assert!(constant_time_eq(
        tok1.expose().as_bytes(),
        tok1.expose().as_bytes()
    ));
    assert!(!constant_time_eq(
        tok1.expose().as_bytes(),
        tok2.expose().as_bytes()
    ));

    let masked = mask_bearer_token(&tok1);
    assert!(masked.contains("••••••••"));
    assert!(!masked.contains(tok1.expose()));

    assert_eq!(format_unix_secs_utc_iso8601(0), "1970-01-01T00:00:00Z");
}

#[tokio::test]
async fn mcp_protocol_versions_tools_resources_prompts_and_sqlite_e2e() {
    let dir = tempdir().unwrap();
    let spill = dir.path().join("spill");
    let dev_db = dir.path().join("dev.sqlite");
    let target_db = dir.path().join("target.sqlite");
    let prod_db = dir.path().join("prod.sqlite");

    seed_sqlite_db(
        &dev_db,
        "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL, role TEXT DEFAULT 'member');
         CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER NOT NULL REFERENCES users(id), total_cents INTEGER NOT NULL);
         CREATE INDEX idx_orders_user_id ON orders(user_id);
         CREATE VIEW active_users AS SELECT id, email FROM users WHERE role != 'disabled';
         CREATE TRIGGER trg_users_audit AFTER INSERT ON users BEGIN SELECT 1; END;
         INSERT INTO users (id, email, role) VALUES (1, 'alice@example.test', 'admin'), (2, 'bob@example.test', 'member');
         INSERT INTO orders (id, user_id, total_cents) VALUES (10, 1, 4200), (11, 2, 1999);",
    );

    seed_sqlite_db(
        &target_db,
        "CREATE TABLE users (id INTEGER PRIMARY KEY, email TEXT NOT NULL);
         CREATE TABLE legacy_logs (id INTEGER PRIMARY KEY, note TEXT);",
    );

    seed_sqlite_db(
        &prod_db,
        "CREATE TABLE secrets_table (id INTEGER PRIMARY KEY, label TEXT);
         INSERT INTO secrets_table (id, label) VALUES (1, 'prod-row');",
    );

    let store = Store::open_in_memory().unwrap();
    let dev_id = Uuid::new_v4();
    let target_id = Uuid::new_v4();
    let prod_id = Uuid::new_v4();

    store
        .profiles()
        .upsert(&sqlite_profile(
            dev_id,
            "Dev SQLite",
            EnvironmentTag::Development,
            &dev_db,
        ))
        .unwrap();
    store
        .profiles()
        .upsert(&sqlite_profile(
            target_id,
            "Target SQLite",
            EnvironmentTag::Staging,
            &target_db,
        ))
        .unwrap();
    store
        .profiles()
        .upsert(&sqlite_profile(
            prod_id,
            "Prod SQLite",
            EnvironmentTag::Production,
            &prod_db,
        ))
        .unwrap();

    // Production profile is placed in allowed_profile_ids, but include_production_profiles is false -> MUST remain blocked!
    let config = McpAccessConfig {
        read_only_enforced: true,
        allowed_profile_ids: vec![
            dev_id.to_string(),
            target_id.to_string(),
            prod_id.to_string(),
        ],
        allow_all_non_prod: false,
        include_production_profiles: false,
        max_rows: 100,
        query_timeout_ms: 15_000,
    };

    let server = McpServer::new(
        store,
        Arc::new(MemoryCredentialProvider::new()),
        Arc::new(DefaultSafetyPolicy::new()),
        config,
        spill,
    );

    // 1. initialize (2025-03-26 & 2024-11-05)
    let init_2025 = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": MCP_PROTOCOL_VERSION_2025_03_26 }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let res_2025 = init_2025.result.unwrap();
    assert_eq!(res_2025["protocolVersion"], MCP_PROTOCOL_VERSION_2025_03_26);
    assert_eq!(res_2025["serverInfo"]["name"], MCP_SERVER_NAME);
    assert_eq!(res_2025["serverInfo"]["version"], MCP_SERVER_VERSION);
    assert!(res_2025["capabilities"]["tools"].is_object());
    assert!(res_2025["capabilities"]["resources"].is_object());
    assert!(res_2025["capabilities"]["prompts"].is_object());

    let init_2024 = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "initialize",
                "params": { "protocolVersion": MCP_PROTOCOL_VERSION_2024_11_05 }
            })
            .to_string(),
        )
        .await
        .unwrap();
    assert_eq!(
        init_2024.result.unwrap()["protocolVersion"],
        MCP_PROTOCOL_VERSION_2024_11_05
    );

    // notifications/initialized returns None (no response)
    assert!(server
        .handle_json_str(
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string()
        )
        .await
        .is_none());

    // ping
    let ping = server
        .handle_json_str(&json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }).to_string())
        .await
        .unwrap();
    assert!(ping.error.is_none());

    // 2. tools/list -> all 7 tools present
    let tools_resp = server
        .handle_json_str(&json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }).to_string())
        .await
        .unwrap();
    let tools = tools_resp.result.unwrap()["tools"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(tools.len(), 7);
    let tool_names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in [
        "list_profiles",
        "introspect_schema",
        "list_db_objects",
        "run_read_only_query",
        "explain_query",
        "diff_schemas",
        "search_schema_objects",
    ] {
        assert!(tool_names.contains(&expected), "missing tool {expected}");
    }

    // 3. list_profiles -> excludes Production by default!
    let lp_resp = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "list_profiles", "arguments": {} }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let (is_err, lp_val) = parse_tool_text(&lp_resp);
    assert!(!is_err);
    let listed = lp_val["profiles"].as_array().unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|p| p["id"] != prod_id.to_string()));
    assert!(listed.iter().all(|p| p["readOnly"] == true));

    // Production profile direct tool access MUST be blocked when include_production_profiles == false
    let prod_blocked = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "run_read_only_query",
                    "arguments": { "profile_id": prod_id.to_string(), "sql": "SELECT * FROM secrets_table" }
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let (is_err, blocked_val) = parse_tool_text(&prod_blocked);
    assert!(is_err);
    assert_eq!(blocked_val["code"], "ACCESS_DENIED");

    // 4. introspect_schema
    let introspect = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": "introspect_schema", "arguments": { "profile_id": dev_id.to_string() } }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let (is_err, schema_val) = parse_tool_text(&introspect);
    assert!(!is_err);
    let tables = schema_val["schema"]["namespaces"][0]["tables"]
        .as_array()
        .unwrap();
    assert!(tables.iter().any(|t| t["name"] == "users"));
    assert!(tables.iter().any(|t| t["name"] == "orders"));
    let orders_tbl = tables.iter().find(|t| t["name"] == "orders").unwrap();
    assert!(!orders_tbl["foreign_keys"].as_array().unwrap().is_empty());
    assert!(!orders_tbl["indexes"].as_array().unwrap().is_empty());

    // 5. list_db_objects (views + triggers + DDL)
    let objects_resp = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": { "name": "list_db_objects", "arguments": { "profile_id": dev_id.to_string() } }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let (is_err, obj_val) = parse_tool_text(&objects_resp);
    assert!(!is_err);
    assert_eq!(obj_val["views"][0]["name"], "active_users");
    assert!(obj_val["views"][0]["definition"]
        .as_str()
        .unwrap()
        .contains("CREATE VIEW"));
    assert_eq!(obj_val["triggers"][0]["name"], "trg_users_audit");

    // 6. run_read_only_query: SELECT succeeds, INSERT / DELETE / DROP / stacked batch HARD-BLOCKED!
    let select_resp = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {
                    "name": "run_read_only_query",
                    "arguments": {
                        "profile_id": dev_id.to_string(),
                        "sql": "SELECT id, email FROM users ORDER BY id",
                        "max_rows": 1
                    }
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let (is_err, sel_val) = parse_tool_text(&select_resp);
    assert!(!is_err);
    assert_eq!(sel_val["rowCount"], 1);
    assert_eq!(sel_val["truncated"], true);
    assert_eq!(sel_val["rows"][0]["email"], "alice@example.test");

    for blocked_sql in [
        "INSERT INTO users (id, email) VALUES (99, 'mallory@example.test')",
        "DELETE FROM users WHERE id = 1",
        "DROP TABLE users",
        "UPDATE users SET role = 'superadmin' WHERE id = 1",
        "SELECT 1; DROP TABLE users;",
        "EXPLAIN ANALYZE SELECT * FROM users",
    ] {
        let write_resp = server
            .handle_json_str(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 10,
                    "method": "tools/call",
                    "params": {
                        "name": "run_read_only_query",
                        "arguments": { "profile_id": dev_id.to_string(), "sql": blocked_sql }
                    }
                })
                .to_string(),
            )
            .await
            .unwrap();
        let (is_err, val) = parse_tool_text(&write_resp);
        assert!(
            is_err,
            "expected write/DDL to be hard-blocked: {blocked_sql}"
        );
        assert_eq!(val["code"], "ACCESS_DENIED", "sql: {blocked_sql}");
    }

    // 7. explain_query succeeds for SELECT, blocks EXPLAIN ANALYZE & EXPLAIN DELETE
    let explain_ok = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "explain_query",
                    "arguments": {
                        "profile_id": dev_id.to_string(),
                        "sql": "SELECT * FROM orders WHERE user_id = 1"
                    }
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let (is_err, exp_val) = parse_tool_text(&explain_ok);
    assert!(!is_err);
    assert_eq!(exp_val["analyzed"], false);
    assert!(!exp_val["plan"]["rootNodes"].as_array().unwrap().is_empty());

    let explain_blocked = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "explain_query",
                    "arguments": {
                        "profile_id": dev_id.to_string(),
                        "sql": "EXPLAIN ANALYZE SELECT * FROM orders"
                    }
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let (is_err, exp_blk_val) = parse_tool_text(&explain_blocked);
    assert!(is_err);
    assert_eq!(exp_blk_val["code"], "ACCESS_DENIED");

    // 8. diff_schemas -> non-destructive combinedSql omits DROP TABLE legacy_logs
    let diff_resp = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 13,
                "method": "tools/call",
                "params": {
                    "name": "diff_schemas",
                    "arguments": {
                        "source_profile_id": dev_id.to_string(),
                        "target_profile_id": target_id.to_string(),
                        "dialect": "sqlite"
                    }
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let (is_err, diff_val) = parse_tool_text(&diff_resp);
    assert!(!is_err);
    assert_eq!(diff_val["includeDestructive"], false);
    assert!(
        diff_val["report"]["summary"]["destructiveCount"]
            .as_u64()
            .unwrap()
            >= 1
    );
    let combined_sql = diff_val["report"]["combinedSql"].as_str().unwrap();
    assert!(!combined_sql.to_ascii_uppercase().contains("DROP TABLE"));
    assert!(combined_sql.to_ascii_uppercase().contains("CREATE TABLE"));

    // 9. search_schema_objects
    let search_resp = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 14,
                "method": "tools/call",
                "params": {
                    "name": "search_schema_objects",
                    "arguments": { "profile_id": dev_id.to_string(), "query": "user" }
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let (is_err, search_val) = parse_tool_text(&search_resp);
    assert!(!is_err);
    assert!(search_val["totalMatches"].as_u64().unwrap() >= 3);

    // 10. resources/list & resources/read (Production blocked on resource URI too!)
    let res_list = server
        .handle_json_str(
            &json!({ "jsonrpc": "2.0", "id": 15, "method": "resources/list" }).to_string(),
        )
        .await
        .unwrap();
    let resources = res_list.result.unwrap()["resources"]
        .as_array()
        .unwrap()
        .clone();
    assert!(resources.iter().any(|r| r["uri"] == "cairn://profiles"));
    assert!(resources
        .iter()
        .any(|r| r["uri"] == format!("cairn://profile/{dev_id}/schema")));
    assert!(!resources
        .iter()
        .any(|r| r["uri"] == format!("cairn://profile/{prod_id}/schema")));

    let res_profiles = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 16,
                "method": "resources/read",
                "params": { "uri": "cairn://profiles" }
            })
            .to_string(),
        )
        .await
        .unwrap();
    assert!(res_profiles.error.is_none());
    let profiles_text = res_profiles.result.unwrap()["contents"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(profiles_text.contains(&dev_id.to_string()));
    assert!(!profiles_text.contains(&prod_id.to_string()));

    let res_prod_denied = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 17,
                "method": "resources/read",
                "params": { "uri": format!("cairn://profile/{prod_id}/schema") }
            })
            .to_string(),
        )
        .await
        .unwrap();
    assert!(res_prod_denied.error.is_some());

    // 11. Opt into Production -> now allowed (still strictly read-only!)
    let mut updated_cfg = server.config();
    updated_cfg.include_production_profiles = true;
    server.update_config(updated_cfg);

    let prod_ok = server
        .handle_json_str(
            &json!({
                "jsonrpc": "2.0",
                "id": 18,
                "method": "tools/call",
                "params": {
                    "name": "run_read_only_query",
                    "arguments": { "profile_id": prod_id.to_string(), "sql": "SELECT label FROM secrets_table" }
                }
            })
            .to_string(),
        )
        .await
        .unwrap();
    let (is_err, prod_val) = parse_tool_text(&prod_ok);
    assert!(!is_err);
    assert_eq!(prod_val["rows"][0]["label"], "prod-row");

    // 12. prompts/list & prompts/get
    let prompts_list = server
        .handle_json_str(
            &json!({ "jsonrpc": "2.0", "id": 19, "method": "prompts/list" }).to_string(),
        )
        .await
        .unwrap();
    let prompts = prompts_list.result.unwrap()["prompts"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(prompts.len(), 3);

    for (prompt_name, args) in [
        (
            "explain_schema",
            json!({ "profile_id": dev_id.to_string() }),
        ),
        (
            "optimize_query",
            json!({ "sql": "SELECT * FROM orders", "profile_id": dev_id.to_string() }),
        ),
        (
            "review_migration",
            json!({ "sql": "ALTER TABLE users ADD COLUMN bio TEXT;" }),
        ),
    ] {
        let p_resp = server
            .handle_json_str(
                &json!({
                    "jsonrpc": "2.0",
                    "id": 20,
                    "method": "prompts/get",
                    "params": { "name": prompt_name, "arguments": args }
                })
                .to_string(),
            )
            .await
            .unwrap();
        assert!(p_resp.error.is_none(), "prompt {prompt_name} failed");
        assert!(!p_resp.result.unwrap()["messages"]
            .as_array()
            .unwrap()
            .is_empty());
    }
}

#[tokio::test]
async fn streamable_http_security_auth_origin_sse_delete_health_and_audit() {
    let dir = tempdir().unwrap();
    let store = Store::open_in_memory().unwrap();
    let server = Arc::new(McpServer::new(
        store,
        Arc::new(MemoryCredentialProvider::new()),
        Arc::new(DefaultSafetyPolicy::new()),
        McpAccessConfig::default(),
        dir.path().join("spill"),
    ));

    let token = generate_bearer_token().unwrap();
    let raw_token = token.expose().to_string();
    let token_slot = Arc::new(RwLock::new(Some(token)));

    let handle = start_http_server(
        Arc::clone(&server),
        McpHttpServerConfig {
            port: 0,
            bearer_token: Arc::clone(&token_slot),
        },
    )
    .await
    .expect("start http server on 127.0.0.1:0");

    assert_eq!(
        handle.bound_addr.ip(),
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    );

    // 1. GET /health -> 200 OK with zero secrets
    let (code, _head, body) = send_raw_http(
        handle.bound_addr,
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(
        body,
        "{\"status\":\"ok\",\"transport\":\"streamable-http\"}"
    );
    assert!(!body.contains(&raw_token));

    // 2. Missing Bearer token -> 401 Unauthorized
    let init_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-03-26" }
    })
    .to_string();
    let (code, _head, _body) = send_raw_http(
        handle.bound_addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            init_body.len(),
            init_body
        ),
    )
    .await;
    assert_eq!(code, 401);

    // 3. Wrong Bearer token -> 401 Unauthorized
    let (code, _head, _body) = send_raw_http(
        handle.bound_addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer deadbeef\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            init_body.len(),
            init_body
        ),
    )
    .await;
    assert_eq!(code, 401);

    // 4. External Origin -> 403 Forbidden (even with valid Bearer!)
    let (code, _head, _body) = send_raw_http(
        handle.bound_addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {raw_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            init_body.len(),
            init_body
        ),
    )
    .await;
    assert_eq!(code, 403);

    // 5. Valid Bearer + loopback Origin -> 200 OK + Mcp-Session-Id
    let (code, head, body) = send_raw_http(
        handle.bound_addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: http://localhost:1420\r\nAuthorization: Bearer {raw_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            init_body.len(),
            init_body
        ),
    )
    .await;
    assert_eq!(code, 200);
    let session_id = head
        .lines()
        .find_map(|l| l.strip_prefix("Mcp-Session-Id: "))
        .expect("Mcp-Session-Id header present")
        .trim()
        .to_string();
    assert!(!session_id.is_empty());
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["result"]["serverInfo"]["name"], "cairn");

    // 6. GET /mcp SSE stream with valid Bearer -> 200 text/event-stream
    {
        let mut sse_stream = TcpStream::connect(handle.bound_addr).await.unwrap();
        let req = format!(
            "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {raw_token}\r\nMcp-Session-Id: {session_id}\r\n\r\n"
        );
        sse_stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = vec![0u8; 512];
        let n = tokio::time::timeout(std::time::Duration::from_secs(2), sse_stream.read(&mut buf))
            .await
            .expect("SSE initial frame timeout")
            .unwrap();
        let chunk = String::from_utf8_lossy(&buf[..n]);
        assert!(chunk.contains("200 OK"));
        assert!(chunk.contains("text/event-stream"));
        assert!(chunk.contains("event: endpoint"));
    }

    // 7. DELETE /mcp with valid Bearer -> 204 No Content
    let (code, _head, _body) = send_raw_http(
        handle.bound_addr,
        &format!(
            "DELETE /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {raw_token}\r\nMcp-Session-Id: {session_id}\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(code, 204);

    // 8. Audit log populated and contains denied + ok entries with zero raw secret tokens
    let audit = server.audit_log().snapshot();
    assert!(audit.iter().any(|e| e.status == McpAuditStatus::Denied));
    assert!(audit
        .iter()
        .any(|e| e.method == "initialize" && e.status == McpAuditStatus::Ok));
    assert!(audit.iter().all(|e| !e.summary.contains(&raw_token)));

    handle.shutdown().await;
}

#[tokio::test]
async fn stdio_newline_delimited_jsonrpc_framing() {
    let dir = tempdir().unwrap();
    let store = Store::open_in_memory().unwrap();
    let server = Arc::new(McpServer::new(
        store,
        Arc::new(MemoryCredentialProvider::new()),
        Arc::new(DefaultSafetyPolicy::new()),
        McpAccessConfig::default(),
        dir.path().join("spill"),
    ));

    let input = format!(
        "{}\n{}\n{}\n{}\n",
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
    );

    let reader = BufReader::new(input.as_bytes());
    let mut output: Vec<u8> = Vec::new();
    let cancel = CancellationToken::new();

    run_stdio_io(server, reader, &mut output, cancel)
        .await
        .expect("stdio loop succeeds");

    let out_str = String::from_utf8(output).expect("valid utf8 stdout");
    let lines: Vec<&str> = out_str.lines().collect();
    // 3 responses (notifications/initialized produces zero output lines!)
    assert_eq!(lines.len(), 3);

    let r1: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(r1["id"], 1);
    assert_eq!(r1["result"]["protocolVersion"], "2025-03-26");

    let r2: Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(r2["id"], 2);
    assert_eq!(r2["result"], json!({}));

    let r3: Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(r3["id"], 3);
    assert_eq!(r3["result"]["tools"].as_array().unwrap().len(), 7);
}

#[tokio::test]
async fn store_driver_resolver_enforces_air_gap_and_parses_tls_extra_options() {
    use cairn_core::CairnError;
    use cairn_mcp::{
        build_profile_tls_config, profile_tls_strict_tds8, McpDriverResolver, StoreDriverResolver,
    };
    use cairn_store::AppSettings;

    let dir = tempdir().unwrap();
    let store = Store::open_in_memory().unwrap();
    let settings = AppSettings {
        air_gapped: true,
        ..AppSettings::default()
    };
    store.settings().set(&settings).unwrap();

    let resolver = StoreDriverResolver::new(
        Arc::new(MemoryCredentialProvider::new()),
        dir.path().join("spill"),
    )
    .with_store(store);

    // DuckDB external HTTP profile MUST be blocked when store air_gapped == true
    let duckdb_profile = ConnectionConfig {
        profile_id: Uuid::new_v4(),
        name: "External DuckDB".to_string(),
        engine: EngineId::DuckDb,
        environment: EnvironmentTag::Development,
        read_only: true,
        host: Some("https://duckdb.example.com/sql".to_string()),
        port: None,
        database: None,
        username: None,
        file_path: None,
        tls_enabled: true,
        ssh_enabled: false,
        extra_options_json: None,
        cloud_auth: None,
    };
    let err = resolver
        .open_read_only(&duckdb_profile)
        .await
        .err()
        .expect("air-gapped mode must block external DuckDB HTTP endpoint");
    assert!(matches!(err, CairnError::PolicyDenied(_)), "got: {err}");

    // TLS extra options (custom CA PEM + tls_strict_tds8) are preserved cleanly
    let tls_profile = ConnectionConfig {
        profile_id: Uuid::new_v4(),
        name: "MSSQL Strict".to_string(),
        engine: EngineId::SqlServer,
        environment: EnvironmentTag::Development,
        read_only: true,
        host: Some("sql.internal".to_string()),
        port: Some(1433),
        database: Some("app".to_string()),
        username: Some("reader".to_string()),
        file_path: None,
        tls_enabled: true,
        ssh_enabled: false,
        extra_options_json: Some(
            serde_json::json!({
                "caCertPem": "-----BEGIN CERTIFICATE-----\nTEST\n-----END CERTIFICATE-----",
                "tlsStrictTds8": true
            })
            .to_string(),
        ),
        cloud_auth: None,
    };
    let tls_cfg = build_profile_tls_config(&tls_profile);
    assert!(tls_cfg.enabled);
    assert!(tls_cfg
        .ca_cert_pem
        .as_deref()
        .unwrap()
        .contains("BEGIN CERTIFICATE"));
    assert!(profile_tls_strict_tds8(&tls_profile));
}

#[tokio::test]
async fn streamable_http_enforces_concurrent_connection_cap() {
    use cairn_mcp::MAX_MCP_HTTP_CONCURRENT_CONNECTIONS;

    let dir = tempdir().unwrap();
    let store = Store::open_in_memory().unwrap();
    let server = Arc::new(McpServer::new(
        store,
        Arc::new(MemoryCredentialProvider::new()),
        Arc::new(DefaultSafetyPolicy::new()),
        McpAccessConfig::default(),
        dir.path().join("spill"),
    ));
    let token = generate_bearer_token().unwrap();
    let token_slot = Arc::new(std::sync::RwLock::new(Some(token)));
    let handle = start_http_server(
        server,
        McpHttpServerConfig {
            port: 0,
            bearer_token: token_slot,
        },
    )
    .await
    .unwrap();

    // Hold MAX_MCP_HTTP_CONCURRENT_CONNECTIONS idle TCP sockets open (not sending headers yet)
    let mut held_sockets = Vec::with_capacity(MAX_MCP_HTTP_CONCURRENT_CONNECTIONS);
    for _ in 0..MAX_MCP_HTTP_CONCURRENT_CONNECTIONS {
        let s = TcpStream::connect(handle.bound_addr).await.unwrap();
        held_sockets.push(s);
    }
    // Give the accept loop a moment to acquire all permits
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    // One additional connection must receive 503 Service Unavailable immediately
    let (status, _head, body) = send_raw_http(
        handle.bound_addr,
        "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert_eq!(
        status, 503,
        "expected 503 when semaphore saturated, body={body}"
    );

    drop(held_sockets);
    handle.shutdown().await;
}
