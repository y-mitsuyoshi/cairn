use cairn_core::{CairnError, Redactor, SecretString};
use cairn_desktop_lib::updater::{
    load_enterprise_policy, EffectiveSecurityPolicy, EnterprisePolicy,
};
use cairn_store::{AppSettings, Store};
use serde_json::Value;
use tempfile::tempdir;

#[test]
fn tauri_conf_enforces_strict_csp_and_signed_updater_version_pinning() {
    let raw = include_str!("../tauri.conf.json");
    let conf: Value = serde_json::from_str(raw).unwrap();

    // 1. Strict CSP verification
    let csp = conf["app"]["security"]["csp"].as_str().unwrap();
    assert!(csp.contains("default-src 'self'"));
    assert!(csp.contains("script-src 'self';"));
    assert!(
        !csp.contains("script-src 'self' 'unsafe-inline'") && !csp.contains("'unsafe-eval'"),
        "CSP must never allow inline scripts or eval: {csp}"
    );
    assert!(csp.contains("object-src 'none'"));
    assert!(csp.contains("base-uri 'none'"));
    assert!(csp.contains("frame-ancestors 'none'"));
    assert!(csp.contains("connect-src 'self' ipc: http://ipc.localhost;"));

    // 2. Signed updater with downgrade protection (requireSignedVersion = true, allowDowngrades = false)
    let updater = &conf["plugins"]["updater"];
    assert_eq!(updater["requireSignedVersion"].as_bool(), Some(true));
    assert_eq!(updater["allowDowngrades"].as_bool(), Some(false));
    assert!(updater["pubkey"].as_str().is_some_and(|k| !k.is_empty()));
}

#[test]
fn capabilities_default_is_strictly_least_privilege() {
    let raw = include_str!("../capabilities/default.json");
    let cap: Value = serde_json::from_str(raw).unwrap();

    let perms = cap["permissions"].as_array().unwrap();
    assert_eq!(perms.len(), 1);
    assert_eq!(perms[0].as_str(), Some("core:default"));
    assert!(
        !raw.contains("shell:allow-execute")
            && !raw.contains("fs:allow-write")
            && !raw.contains("http:default"),
        "Default capabilities must not grant arbitrary shell, FS, or wildcard HTTP permissions"
    );
}

#[test]
fn air_gapped_and_enterprise_policy_completely_disable_updater_and_telemetry() {
    let dir = tempdir().unwrap();
    let policy_path = dir.path().join("policy.json");

    // 1. User settings Air-Gapped = false, no enterprise policy -> updater enabled, telemetry false
    let user_online = AppSettings {
        air_gapped: false,
        ..AppSettings::default()
    };
    let eff_online = EffectiveSecurityPolicy::resolve(&user_online, None);
    assert!(!eff_online.air_gapped);
    assert!(eff_online.updater_enabled);
    assert!(eff_online.require_signed_version);
    assert!(!eff_online.telemetry_enabled);

    // 2. User sets Air-Gapped = true -> updater disabled immediately
    let user_airgapped = AppSettings {
        air_gapped: true,
        ..AppSettings::default()
    };
    let eff_user_ag = EffectiveSecurityPolicy::resolve(&user_airgapped, None);
    assert!(eff_user_ag.air_gapped);
    assert!(!eff_user_ag.updater_enabled);
    assert!(!eff_user_ag.telemetry_enabled);

    // 3. Enterprise read-only policy overrides user online setting!
    let ent_policy = EnterprisePolicy {
        force_air_gapped: true,
        disable_updater: true,
        enforce_read_only_production: true,
        require_signed_version: true,
    };
    std::fs::write(&policy_path, serde_json::to_string(&ent_policy).unwrap()).unwrap();
    let loaded = load_enterprise_policy(&policy_path).unwrap().unwrap();
    let eff_managed = EffectiveSecurityPolicy::resolve(&user_online, Some(&loaded));

    assert!(eff_managed.managed_by_enterprise_policy);
    assert!(eff_managed.air_gapped);
    assert!(!eff_managed.updater_enabled);
    assert!(eff_managed.enforce_read_only_production);
    assert!(eff_managed.require_signed_version);
    assert!(!eff_managed.telemetry_enabled);
}

#[test]
fn redaction_and_zero_plaintext_secret_audit_across_errors_and_store() {
    let secret = SecretString::new("p@ssw0rd_ULTRA_SECRET");
    assert!(!format!("{secret}").contains("ULTRA_SECRET"));
    assert!(!format!("{secret:?}").contains("ULTRA_SECRET"));

    let uri_err = CairnError::network(
        "dial tcp failed for mongodb+srv://svc:p@ssw0rd_ULTRA_SECRET@cluster0.example.net/prod",
    );
    assert!(!uri_err.to_string().contains("ULTRA_SECRET"));
    assert!(uri_err.to_string().contains("[REDACTED]"));

    let store = Store::open_in_memory().unwrap();
    let entry = store
        .history()
        .record(
            uuid::Uuid::new_v4(),
            cairn_core::EngineId::Postgres,
            cairn_core::EnvironmentTag::Production,
            "SELECT 1; -- Authorization: Bearer secret_jwt_token_999 api_key=AKIA_FAKE_KEY",
            "succeeded",
            1,
            Some(1),
        )
        .unwrap();
    assert!(!entry.redacted_sql.contains("secret_jwt_token_999"));
    assert!(!entry.redacted_sql.contains("AKIA_FAKE_KEY"));
    assert_eq!(Redactor::redact("clean query"), "clean query");
}
