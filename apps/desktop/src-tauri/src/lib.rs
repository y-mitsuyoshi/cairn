//! Tauri v2 desktop application library entrypoint for `cairn`.

pub mod commands;
pub mod state;
pub mod updater;

use std::time::Duration;

use cairn_core::{default_spill_dir, sweep_orphan_spill_files};
use cairn_store::Store;
use tauri::Manager;

use crate::state::AppState;
use crate::updater::{
    default_enterprise_policy_path, load_enterprise_policy, should_initialize_updater,
    EffectiveSecurityPolicy,
};

/// Build and run the Tauri v2 desktop application.
///
/// Air-Gapped & Key Guard invariants:
/// - When user settings OR the optional read-only enterprise policy enables
///   Air-Gapped mode (or disables updates), `tauri-plugin-updater` is intentionally
///   never registered so zero outbound network traffic occurs.
/// - When `plugins.updater.pubkey` is unset, empty, malformed, or a placeholder,
///   `tauri-plugin-updater` initialization is safely skipped without panicking.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let spill_dir = default_spill_dir();
    let _ = sweep_orphan_spill_files(&spill_dir, Duration::ZERO);

    let builder = tauri::Builder::default()
        .setup(move |app| {
            let store = match app.path().app_data_dir() {
                Ok(dir) => {
                    Store::open(dir.join("cairn.sqlite")).or_else(|_| Store::open_in_memory())?
                }
                Err(_) => Store::open_in_memory()?,
            };
            let settings = store.settings().get().unwrap_or_default();
            let enterprise = load_enterprise_policy(&default_enterprise_policy_path())
                .ok()
                .flatten();
            let effective = EffectiveSecurityPolicy::resolve(&settings, enterprise.as_ref());

            let updater_pubkey = app
                .config()
                .plugins
                .0
                .get("updater")
                .and_then(|v| v.get("pubkey"))
                .and_then(|v| v.as_str());

            if should_initialize_updater(&effective, updater_pubkey) {
                app.handle()
                    .plugin(tauri_plugin_updater::Builder::new().build())?;
            }

            let state = AppState::default_oss(store, Some(spill_dir.clone()));
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::connect_sqlite,
            commands::connect_postgres,
            commands::connect_mysql,
            commands::connect_spanner_sidecar,
            commands::disconnect_source,
            commands::introspect_schema,
            commands::introspect_sqlite,
            commands::get_cached_schema,
            commands::save_profile,
            commands::list_profiles,
            commands::delete_profile,
            commands::get_app_settings,
            commands::update_app_settings,
            commands::get_effective_security_policy,
            commands::execute_sql,
            commands::fetch_arrow_page,
            commands::cancel_query,
            commands::close_result_session,
            commands::connect_mongodb,
            commands::list_collections,
            commands::execute_document_find,
            commands::fetch_ndjson_page,
            commands::close_ndjson_session,
            commands::connect_redis,
            commands::scan_kv_keys,
            commands::get_kv_value,
            commands::execute_kv_command,
        ]);

    builder.run(tauri::generate_context!())?;
    Ok(())
}
