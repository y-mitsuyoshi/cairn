//! Tauri v2 desktop application library entrypoint for `cairn`.

pub mod ai_commands;
pub mod cloud_commands;
pub mod commands;
pub mod demo;
pub mod mcp_commands;
pub mod state;
pub mod updater;

use std::sync::Arc;
use std::time::Duration;

use cairn_core::{default_spill_dir, pid_spill_dir, sweep_orphan_spill_files, DefaultSafetyPolicy};
use cairn_mcp::{run_stdio_server, McpServer};
use cairn_store::{KeyringCredentialProvider, Store};
use tauri::Manager;
use tokio_util::sync::CancellationToken;

use crate::mcp_commands::mcp_settings_to_access_config;
use crate::state::AppState;
pub use crate::state::{default_app_data_dir, ensure_rustls_crypto_provider};
use crate::updater::{
    load_effective_enterprise_policy_fail_closed, should_initialize_updater,
    EffectiveSecurityPolicy,
};

/// Compute a desktop-appropriate Tokio worker thread count (`2..=4`) so high-core hosts
/// (16–32+ logical CPUs) do not reserve 128–256 MiB of idle 8 MiB worker stacks.
pub fn desktop_tokio_worker_threads(available: usize) -> usize {
    available.clamp(2, 4)
}

fn build_low_memory_tokio_runtime(
    worker_threads: usize,
    max_blocking_threads: usize,
) -> std::io::Result<tokio::runtime::Runtime> {
    // Keep 8 MiB worker thread stacks (matching macOS/Linux main stacks) so large async command
    // futures never hit Windows STATUS_STACK_OVERFLOW (0xc00000fd) inside Store MSIX builds,
    // while bounding thread counts and idle keep-alive to keep resident & virtual memory lean.
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(worker_threads.max(1))
        .max_blocking_threads(max_blocking_threads.max(1))
        .thread_keep_alive(Duration::from_secs(15))
        .thread_stack_size(8 * 1024 * 1024)
        .build()
}

/// Build and run the Tauri v2 desktop application.
///
/// Security & Startup invariants:
/// - Installs Pure Rust `ring` as the process-level `rustls::CryptoProvider` immediately so
///   unified workspace TLS features (`ring` + `aws_lc_rs`) never panic at runtime.
/// - Sweeps orphaned dead-PID spill directories asynchronously after startup so cold start
///   remains `< 1.0s` and sibling running `cairn` instances are never disturbed.
/// - Loads optional IT-managed enterprise policy **fail-closed** (OS system path prioritized).
/// - Registers `tauri-plugin-updater` ONLY when runtime policy allows updates AND a valid
///   non-placeholder Ed25519 signing public key is configured.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    ensure_rustls_crypto_provider();

    let available_cpus = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(2);
    let tokio_rt = build_low_memory_tokio_runtime(desktop_tokio_worker_threads(available_cpus), 8)?;
    tauri::async_runtime::set(tokio_rt.handle().clone());

    let base_spill_dir = default_spill_dir();
    let process_spill_dir = pid_spill_dir(&base_spill_dir);

    let builder = tauri::Builder::default()
        .setup(move |app| {
            // Sweep dead-PID orphan spill files asynchronously so startup stays < 1.0s.
            let sweep_root = base_spill_dir.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let _ = sweep_orphan_spill_files(&sweep_root, Duration::ZERO);
            });

            let data_dir = app.path().app_data_dir().ok();
            let (store, store_fallback_fail_closed) = match &data_dir {
                Some(dir) => match Store::open(dir.join("cairn.sqlite")) {
                    Ok(s) => (s, false),
                    Err(_) => {
                        // Fail-closed on metadata DB open failure: never silently revert to online
                        // `air_gapped = false` or enable auto-updater with wiped settings/known_hosts.
                        let mem = Store::open_in_memory()?;
                        let _ = mem.settings().set(&cairn_store::AppSettings {
                            air_gapped: true,
                            ..cairn_store::AppSettings::default()
                        });
                        (mem, true)
                    }
                },
                None => (Store::open_in_memory()?, false),
            };
            let mut settings = store.settings().get().unwrap_or_default();
            if store_fallback_fail_closed {
                settings.air_gapped = true;
            }
            let enterprise = load_effective_enterprise_policy_fail_closed(None);
            let effective = EffectiveSecurityPolicy::resolve(&settings, enterprise.as_ref());

            let updater_pubkey = app
                .config()
                .plugins
                .0
                .get("updater")
                .and_then(|v| v.get("pubkey"))
                .and_then(|v| v.as_str());

            let mut state = AppState::default_oss(store, Some(process_spill_dir.clone()));
            if let Some(dir) = data_dir {
                state = state.with_data_dir(dir);
            }

            if should_initialize_updater(&effective, updater_pubkey) {
                app.handle()
                    .plugin(tauri_plugin_updater::Builder::new().build())?;
                state.set_updater_registered(true);
            }

            if settings.ui_zoom_percent != cairn_store::DEFAULT_UI_ZOOM_PERCENT {
                if let Some(main_win) = app.get_webview_window("main") {
                    let _ = main_win.set_zoom(f64::from(settings.ui_zoom_percent) / 100.0);
                }
            }

            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::connect_sqlite,
            commands::connect_demo_sqlite,
            commands::get_sqlite_path_hints,
            commands::connect_postgres,
            commands::connect_mysql,
            commands::connect_clickhouse,
            commands::connect_bigquery,
            commands::connect_libsql,
            commands::connect_cassandra,
            commands::connect_sql_server,
            commands::connect_spanner_sidecar,
            commands::connect_duckdb,
            commands::connect_snowflake,
            commands::connect_athena,
            commands::connect_oracle,
            commands::disconnect_source,
            commands::introspect_schema,
            commands::introspect_sqlite,
            commands::get_cached_schema,
            commands::invalidate_schema_cache,
            commands::get_table_ddl,
            commands::ping_connection,
            commands::set_connection_read_only,
            commands::save_profile,
            commands::list_profiles,
            commands::delete_profile,
            commands::get_app_settings,
            commands::update_app_settings,
            commands::set_ui_zoom,
            commands::get_effective_security_policy,
            commands::check_for_updates,
            commands::install_available_update,
            commands::relaunch_app,
            commands::format_sql_command,
            commands::extract_sql_params,
            commands::explain_sql,
            commands::explain_sql_structured,
            commands::execute_sql,
            commands::compute_column_stats,
            commands::fetch_arrow_page,
            commands::export_result_session,
            commands::export_result_to_file,
            commands::cancel_query,
            commands::close_result_session,
            commands::get_result_session_status,
            commands::list_query_history,
            commands::clear_query_history,
            commands::list_saved_queries,
            commands::save_query_snippet,
            commands::delete_query_snippet,
            commands::list_saved_query_folders,
            commands::preview_import_content,
            commands::import_data_to_table,
            commands::import_documents,
            commands::list_databases,
            commands::switch_database,
            commands::list_server_processes,
            commands::kill_server_process,
            commands::get_server_metrics,
            commands::list_known_hosts,
            commands::trust_known_host,
            commands::remove_known_host,
            commands::connect_mongodb,
            commands::connect_elasticsearch,
            commands::connect_dynamodb,
            commands::connect_couchdb,
            commands::connect_cosmosdb,
            commands::connect_firestore,
            commands::connect_memcached,
            commands::list_document_databases,
            commands::list_collections,
            commands::execute_document_find,
            commands::execute_document_aggregate,
            commands::insert_document,
            commands::replace_document,
            commands::delete_document,
            commands::fetch_ndjson_page,
            commands::export_ndjson_session,
            commands::export_ndjson_to_file,
            commands::close_ndjson_session,
            commands::connect_redis,
            commands::scan_kv_keys,
            commands::get_kv_value,
            commands::set_kv_value,
            commands::update_kv_ttl,
            commands::delete_kv_keys,
            commands::execute_kv_command,
            commands::get_table_info,
            commands::get_statement_at_cursor,
            commands::build_ddl_sql,
            commands::diff_table_schemas,
            commands::diff_schemas_ipc,
            commands::search_database_fulltext,
            commands::list_db_objects_ipc,
            commands::list_active_sessions_ipc,
            commands::export_sql_dump_to_file,
            commands::export_profiles_json,
            commands::import_profiles_json,
            commands::test_connection,
            ai_commands::get_ai_config,
            ai_commands::save_ai_config,
            ai_commands::clear_ai_credentials,
            ai_commands::test_ai_connection,
            ai_commands::ai_assist,
            cloud_commands::list_aws_profiles,
            cloud_commands::detect_gcp_adc,
            cloud_commands::start_azure_device_login,
            cloud_commands::poll_azure_device_login,
            cloud_commands::discover_cloud_resources,
            mcp_commands::get_mcp_status,
            mcp_commands::start_mcp_http_server,
            mcp_commands::stop_mcp_http_server,
            mcp_commands::regenerate_mcp_token,
            mcp_commands::update_mcp_config,
            mcp_commands::get_mcp_client_configs,
        ]);

    builder.run(tauri::generate_context!())?;
    Ok(())
}

/// Run `cairn` headlessly as an open-standard MCP `stdio` server (`--mcp-stdio`).
///
/// Loads non-secret saved profiles and MCP allowlist settings from `cairn-store`,
/// resolves credentials exclusively via OS Keychain (`KeyringCredentialProvider`),
/// enforces strict Read-Only mode, and serves newline-delimited JSON-RPC 2.0 over
/// `stdin`/`stdout` (diagnostics strictly to `stderr`).
pub fn run_mcp_stdio() -> Result<(), Box<dyn std::error::Error>> {
    ensure_rustls_crypto_provider();

    let base_spill_dir = default_spill_dir();
    let process_spill_dir = pid_spill_dir(&base_spill_dir);
    let data_dir = default_app_data_dir();

    let store = match Store::open(data_dir.join("cairn.sqlite")) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("cairn --mcp-stdio: failed to open store, falling back to empty in-memory store: {err}");
            Store::open_in_memory()?
        }
    };

    let mcp_settings = store.settings().get().map(|s| s.mcp).unwrap_or_default();
    let access_config = mcp_settings_to_access_config(&mcp_settings);
    let credentials = Arc::new(KeyringCredentialProvider::default());
    let policy = Arc::new(DefaultSafetyPolicy::new());
    let server = Arc::new(McpServer::new(
        store,
        credentials,
        policy,
        access_config,
        process_spill_dir,
    ));

    let rt = build_low_memory_tokio_runtime(2, 8)?;
    let cancel = CancellationToken::new();
    rt.block_on(run_stdio_server(server, cancel))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::desktop_tokio_worker_threads;

    #[test]
    fn desktop_tokio_worker_threads_bounds_low_and_high_core_hosts() {
        assert_eq!(desktop_tokio_worker_threads(1), 2);
        assert_eq!(desktop_tokio_worker_threads(2), 2);
        assert_eq!(desktop_tokio_worker_threads(3), 3);
        assert_eq!(desktop_tokio_worker_threads(4), 4);
        assert_eq!(desktop_tokio_worker_threads(16), 4);
        assert_eq!(desktop_tokio_worker_threads(32), 4);
    }
}
