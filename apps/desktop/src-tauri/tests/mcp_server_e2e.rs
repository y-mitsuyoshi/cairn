#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;

use cairn_core::{ConnectionConfig, EngineId, EnvironmentTag, ExecutionContext, RelationalDriver};
use cairn_desktop_lib::mcp_commands::{
    get_mcp_client_configs_impl, get_mcp_status_impl, regenerate_mcp_token_impl,
    start_mcp_http_server_impl, stop_mcp_http_server_impl, update_mcp_config_impl,
    McpConfigUpdateRequest,
};
use cairn_desktop_lib::state::AppState;
use cairn_drivers_sql::SqliteDriver;
use serde_json::{json, Value};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use uuid::Uuid;

async fn http_call(addr: SocketAddr, raw: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect 127.0.0.1");
    stream.write_all(raw.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let code = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();
    (code, head.to_string(), body.to_string())
}

#[tokio::test]
async fn tauri_mcp_lifecycle_ipc_http_security_and_non_secret_persistence() {
    let dir = tempdir().unwrap();
    let spill = dir.path().join("spill");
    let state = AppState::in_memory_for_test(spill.clone()).unwrap();

    // Seed a real SQLite DB and register dev + prod profiles in cairn-store.
    let db_path = dir.path().join("sample.sqlite");
    {
        let rw = SqliteDriver::open_file(&db_path, false, Some(spill.clone())).unwrap();
        let ctx = ExecutionContext::new(Uuid::new_v4(), EnvironmentTag::Development, false);
        rw.execute_query(
            &ctx,
            "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL)",
        )
        .await
        .unwrap();
        rw.execute_query(
            &ctx,
            "INSERT INTO items (id, name) VALUES (1, 'alpha'), (2, 'beta')",
        )
        .await
        .unwrap();
    }

    let dev_id = Uuid::new_v4();
    let prod_id = Uuid::new_v4();
    for (id, name, env) in [
        (dev_id, "Local Dev SQLite", EnvironmentTag::Development),
        (prod_id, "Prod SQLite", EnvironmentTag::Production),
    ] {
        state
            .store
            .profiles()
            .upsert(&ConnectionConfig {
                profile_id: id,
                name: name.to_string(),
                engine: EngineId::Sqlite,
                environment: env,
                read_only: false,
                host: None,
                port: None,
                database: None,
                username: None,
                file_path: Some(db_path.to_string_lossy().to_string()),
                tls_enabled: false,
                ssh_enabled: false,
                extra_options_json: None,
                cloud_auth: None,
            })
            .unwrap();
    }

    // 1. Default status: stopped, readOnlyEnforced=true, no token, prod excluded.
    let initial = get_mcp_status_impl(&state).await.unwrap();
    assert!(!initial.running);
    assert!(initial.read_only_enforced);
    assert!(!initial.has_token);
    assert!(initial.token_masked.is_none());
    assert!(!initial.include_production_profiles);
    assert_eq!(initial.port, 47321);
    assert_eq!(initial.max_rows, 100);

    // 2. Persist non-secret config via update_mcp_config_impl.
    let updated = update_mcp_config_impl(
        &state,
        McpConfigUpdateRequest {
            port: Some(47399),
            allowed_profile_ids: Some(vec![dev_id.to_string(), prod_id.to_string()]),
            include_production_profiles: Some(false),
            max_rows: Some(50),
        },
    )
    .await
    .unwrap();
    assert_eq!(updated.port, 47399);
    assert_eq!(updated.max_rows, 50);
    assert_eq!(updated.allowed_profile_ids.len(), 2);
    assert!(!updated.include_production_profiles);

    // 3. Start Streamable HTTP server on ephemeral loopback port 0.
    let started = start_mcp_http_server_impl(
        &state,
        Some(McpConfigUpdateRequest {
            port: Some(0),
            allowed_profile_ids: None,
            include_production_profiles: None,
            max_rows: None,
        }),
    )
    .await
    .unwrap();
    assert!(started.status.running);
    assert!(started.status.has_token);
    assert!(started.status.token_masked.is_some());
    assert_eq!(started.bearer_token.len(), 64);
    assert!(started.status.port > 0);
    assert_eq!(
        started.status.endpoint_url,
        format!("http://127.0.0.1:{}/mcp", started.status.port)
    );

    // Verify Bearer token is NEVER persisted in cairn-store app_settings.
    let stored_settings_json =
        serde_json::to_string(&state.store.settings().get().unwrap()).unwrap();
    assert!(!stored_settings_json.contains(&started.bearer_token));

    let addr: SocketAddr = format!("127.0.0.1:{}", started.status.port)
        .parse()
        .unwrap();

    // 4. Execute live read-only query over HTTP with valid Bearer token.
    let query_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "run_read_only_query",
            "arguments": {
                "profile_id": dev_id.to_string(),
                "sql": "SELECT id, name FROM items ORDER BY id"
            }
        }
    })
    .to_string();
    let (code, _head, body) = http_call(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            started.bearer_token,
            query_req.len(),
            query_req
        ),
    )
    .await;
    assert_eq!(code, 200);
    let resp_json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(resp_json["result"]["isError"], false);
    let inner: Value =
        serde_json::from_str(resp_json["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(inner["rowCount"], 2);
    assert_eq!(inner["rows"][0]["name"], "alpha");

    // 5. DELETE statement is hard-blocked before touching DB.
    let delete_req = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "run_read_only_query",
            "arguments": {
                "profile_id": dev_id.to_string(),
                "sql": "DELETE FROM items WHERE id = 1"
            }
        }
    })
    .to_string();
    let (code, _head, body) = http_call(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            started.bearer_token,
            delete_req.len(),
            delete_req
        ),
    )
    .await;
    assert_eq!(code, 200);
    let del_json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(del_json["result"]["isError"], true);

    // 6. Rotate token live -> old token gets 401, new token gets 200!
    let rotated = regenerate_mcp_token_impl(&state).await.unwrap();
    assert_ne!(rotated.bearer_token, started.bearer_token);
    assert!(rotated.status.running);
    assert!(rotated.status.has_token);

    let ping_req = json!({"jsonrpc": "2.0", "id": 3, "method": "ping"}).to_string();
    let (old_code, _, _) = http_call(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            started.bearer_token,
            ping_req.len(),
            ping_req
        ),
    )
    .await;
    assert_eq!(old_code, 401);

    let (new_code, _, _) = http_call(
        addr,
        &format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            rotated.bearer_token,
            ping_req.len(),
            ping_req
        ),
    )
    .await;
    assert_eq!(new_code, 200);

    // 7. Client config snippets are vendor-agnostic and never embed the raw secret token.
    let snippets = get_mcp_client_configs_impl(&state).await.unwrap();
    assert!(!snippets.binary_path.is_empty());
    assert!(snippets.standard_json_config.contains("\"mcpServers\""));
    assert!(snippets.standard_json_config.contains("--mcp-stdio"));
    assert!(snippets.cli_command.contains("--mcp-stdio"));
    assert!(snippets
        .streamable_http_config
        .contains(&format!("http://127.0.0.1:{}/mcp", started.status.port)));
    assert!(!snippets
        .streamable_http_config
        .contains(&rotated.bearer_token));

    // 8. Stop server -> running == false, token zeroized/cleared, audit log retained.
    let stopped = stop_mcp_http_server_impl(&state).await.unwrap();
    assert!(!stopped.running);
    assert!(!stopped.has_token);
    assert!(stopped.token_masked.is_none());
    assert!(!stopped.audit_log.is_empty());
}
