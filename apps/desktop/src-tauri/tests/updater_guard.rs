use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use cairn_desktop_lib::updater::{
    is_valid_updater_pubkey, should_initialize_updater, EffectiveSecurityPolicy, EnterprisePolicy,
};
use cairn_store::AppSettings;
use serde_json::Value;

fn build_valid_minisign_pubkey(comment: &str, key_id: [u8; 8], public_key: [u8; 32]) -> String {
    let mut raw = [0u8; 42];
    raw[0..2].copy_from_slice(b"Ed");
    raw[2..10].copy_from_slice(&key_id);
    raw[10..42].copy_from_slice(&public_key);
    let line1 = STANDARD.encode(raw);
    let payload = format!("untrusted comment: {comment}\n{line1}\n");
    STANDARD.encode(payload.as_bytes())
}

#[test]
fn is_valid_updater_pubkey_rejects_unset_placeholder_and_malformed_inputs() {
    assert!(!is_valid_updater_pubkey(None));
    assert!(!is_valid_updater_pubkey(Some("")));
    assert!(!is_valid_updater_pubkey(Some("   \r\n  ")));
    assert!(!is_valid_updater_pubkey(Some("placeholder")));
    assert!(!is_valid_updater_pubkey(Some("my_PLACEHOLDER_key")));
    assert!(!is_valid_updater_pubkey(Some("changeme")));
    assert!(!is_valid_updater_pubkey(Some("replace_me")));
    assert!(!is_valid_updater_pubkey(Some("todo")));
    assert!(!is_valid_updater_pubkey(Some("dummy")));

    // Exact placeholder currently in apps/desktop/src-tauri/tauri.conf.json
    let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let conf_pubkey = conf["plugins"]["updater"]["pubkey"].as_str().unwrap();
    assert!(!is_valid_updater_pubkey(Some(conf_pubkey)));

    // Malformed base64
    assert!(!is_valid_updater_pubkey(Some("%%%not-base64%%%")));

    // Non-UTF-8 decoded payload
    assert!(!is_valid_updater_pubkey(Some(
        &STANDARD.encode([0xFF, 0xFE, 0x00])
    )));

    // Missing `untrusted comment:` header
    let missing_comment = STANDARD.encode(format!(
        "signed comment: test\n{}\n",
        STANDARD.encode([b'E', b'd', 1, 2, 3, 4, 5, 6, 7, 8, 9, 10])
    ));
    assert!(!is_valid_updater_pubkey(Some(&missing_comment)));

    // Missing RW prefix on line 1 / wrong key header bytes
    let mut bad_header = [0u8; 42];
    bad_header[0..2].copy_from_slice(b"XX");
    bad_header[10..42].fill(0x55);
    let wrong_algo = STANDARD.encode(format!(
        "untrusted comment: wrong algo\n{}\n",
        STANDARD.encode(bad_header)
    ));
    assert!(!is_valid_updater_pubkey(Some(&wrong_algo)));

    // Wrong decoded key byte length
    let short_key = STANDARD.encode(format!(
        "untrusted comment: short key\n{}\n",
        STANDARD.encode([b'E', b'd', 1, 2, 3, 4])
    ));
    assert!(!is_valid_updater_pubkey(Some(&short_key)));

    // Valid prefix & length, but all-zero 32-byte Ed25519 key material
    let all_zero =
        build_valid_minisign_pubkey("all-zero test key", [1, 2, 3, 4, 5, 6, 7, 8], [0u8; 32]);
    assert!(!is_valid_updater_pubkey(Some(&all_zero)));
}

#[test]
fn is_valid_updater_pubkey_accepts_syntactically_valid_nonzero_minisign_key() {
    let valid = build_valid_minisign_pubkey(
        "cairn production release key",
        [0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6, 0x07, 0x18],
        [0x42; 32],
    );
    assert!(is_valid_updater_pubkey(Some(&valid)));

    // Valid random key material whose base64 encoding happens to contain "ToDo" must NOT false-positive
    let mut key_with_todo_b64 = [0x42u8; 32];
    key_with_todo_b64[2..5].copy_from_slice(&[0x4E, 0x80, 0xE8]);
    let with_todo = build_valid_minisign_pubkey(
        "cairn production release key",
        [0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6, 0x07, 0x18],
        key_with_todo_b64,
    );
    assert!(is_valid_updater_pubkey(Some(&with_todo)));

    // Decoded comment containing placeholder markers MUST still be rejected
    for marker in ["placeholder", "changeme", "replace_me", "TODO", "dummy"] {
        let bad = build_valid_minisign_pubkey(
            &format!("cairn {marker} key"),
            [0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6, 0x07, 0x18],
            [0x42; 32],
        );
        assert!(
            !is_valid_updater_pubkey(Some(&bad)),
            "decoded comment containing `{marker}` must be rejected"
        );
    }
}

#[test]
fn should_initialize_updater_requires_online_policy_and_valid_pubkey() {
    let valid_key = build_valid_minisign_pubkey(
        "cairn production release key",
        [0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80],
        [0x7F; 32],
    );
    let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
    let conf_pubkey = conf["plugins"]["updater"]["pubkey"].as_str();

    let online_policy = EffectiveSecurityPolicy::resolve(
        &AppSettings {
            air_gapped: false,
            ..AppSettings::default()
        },
        None,
    );
    assert!(online_policy.updater_enabled);

    // Online + placeholder/unset -> false (prevents startup crash)
    assert!(!should_initialize_updater(&online_policy, None));
    assert!(!should_initialize_updater(&online_policy, Some("")));
    assert!(!should_initialize_updater(&online_policy, conf_pubkey));

    // Online + valid key -> true
    assert!(should_initialize_updater(&online_policy, Some(&valid_key)));

    // Air-Gapped + valid key -> false
    let air_gapped_policy = EffectiveSecurityPolicy::resolve(
        &AppSettings {
            air_gapped: true,
            ..AppSettings::default()
        },
        None,
    );
    assert!(!should_initialize_updater(
        &air_gapped_policy,
        Some(&valid_key)
    ));

    // Enterprise disable_updater + valid key -> false
    let enterprise_disabled = EffectiveSecurityPolicy::resolve(
        &AppSettings {
            air_gapped: false,
            ..AppSettings::default()
        },
        Some(&EnterprisePolicy {
            force_air_gapped: false,
            disable_updater: true,
            enforce_read_only_production: false,
            forbid_invalid_tls_certs: false,
            require_signed_version: true,
        }),
    );
    assert!(!should_initialize_updater(
        &enterprise_disabled,
        Some(&valid_key)
    ));
}
