use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arrow_array::{Array, BinaryArray, Float64Array, Int64Array, StringArray, UInt64Array};
use arrow_schema::{Field, Schema};
use cairn_core::{CairnError, CairnResult, EngineId, SecretString};
use cairn_drivers_sql::mysql::{build_mysql_batch_from_values, MysqlArrowKind};
use cairn_drivers_sql::postgres::PgArrowKind;
use cairn_drivers_sql::{
    build_mysql_ssl_opts, build_rustls_config, classify_mysql_engine_from_version,
    decode_pg_binary_to_string, ensure_rustls_ring_provider, HostKeyVerifier, SshAuth,
    SshTunnelConfig, SshTunnelHandle, TidbCapabilities, TlsConfig, MYSQL_READ_ONLY_SQL,
    POSTGRES_READ_ONLY_SQL,
};
use mysql_async::consts::ColumnType;
use mysql_async::Value;
use russh::keys::ssh_key::private::{Ed25519Keypair, KeypairData};
use russh::keys::{HashAlg, PrivateKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Server as _, Session};
use russh::Channel;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_postgres::types::Type;

#[test]
fn pure_rust_tls_builder_validates_default_roots_and_rejects_bad_pem() {
    let default_cfg = build_rustls_config(&TlsConfig {
        enabled: true,
        ..TlsConfig::default()
    });
    assert!(default_cfg.is_ok());

    let bad_ca = build_rustls_config(&TlsConfig {
        enabled: true,
        ca_cert_pem: Some("NOT A PEM CERT".to_string()),
        ..TlsConfig::default()
    });
    assert!(matches!(bad_ca, Err(CairnError::Tls(_))));

    let half_mtls = build_rustls_config(&TlsConfig {
        enabled: true,
        client_cert_pem: Some("cert-only".to_string()),
        client_key_pem: None,
        ..TlsConfig::default()
    });
    assert!(matches!(half_mtls, Err(CairnError::Tls(_))));
}

#[test]
fn tidb_and_mariadb_dialect_detection_and_read_only_sql_constants() {
    assert_eq!(
        classify_mysql_engine_from_version(EngineId::Mysql, "8.0.11-TiDB-v8.5.0"),
        EngineId::TiDb
    );
    assert_eq!(
        classify_mysql_engine_from_version(EngineId::Mysql, "11.4.2-MariaDB-ubu2404"),
        EngineId::MariaDb
    );
    assert_eq!(
        classify_mysql_engine_from_version(EngineId::Mysql, "8.4.3"),
        EngineId::Mysql
    );

    let caps = TidbCapabilities::for_engine(EngineId::TiDb).unwrap();
    assert!(caps.supports_auto_random);
    assert!(caps.supports_distributed_explain_analyze);
    assert!(TidbCapabilities::for_engine(EngineId::Mysql).is_none());

    assert!(POSTGRES_READ_ONLY_SQL.contains("READ ONLY"));
    assert!(MYSQL_READ_ONLY_SQL.contains("READ ONLY"));
    assert_eq!(PgArrowKind::from_pg_type(&Type::INT8), PgArrowKind::Int64);
    assert_eq!(PgArrowKind::from_pg_type(&Type::NUMERIC), PgArrowKind::Utf8);
    assert_eq!(PgArrowKind::from_pg_type(&Type::JSONB), PgArrowKind::Utf8);
}

#[test]
fn mysql_arrow_bridge_preserves_bigint_uint64_decimal_and_null() {
    let kinds = vec![
        MysqlArrowKind::Int64,
        MysqlArrowKind::UInt64,
        MysqlArrowKind::Float64,
        MysqlArrowKind::Utf8,
    ];
    let schema = Arc::new(Schema::new(vec![
        Field::new("signed_id", kinds[0].arrow_type(), true),
        Field::new("unsigned_id", kinds[1].arrow_type(), true),
        Field::new("ratio", kinds[2].arrow_type(), true),
        Field::new("precise_decimal", kinds[3].arrow_type(), true),
    ]));

    let rows = vec![
        vec![
            Value::Int(-9_007_199_254_740_995),
            Value::UInt(u64::MAX - 7),
            Value::Double(3.5),
            Value::Bytes(b"12345678901234567890.987654321".to_vec()),
        ],
        vec![Value::NULL, Value::NULL, Value::NULL, Value::NULL],
    ];

    let batch = build_mysql_batch_from_values(&schema, &kinds, &rows).unwrap();
    assert_eq!(batch.num_rows(), 2);

    let signed_col = batch
        .column(0)
        .as_any()
        .downcast_ref::<Int64Array>()
        .unwrap();
    let unsigned_col = batch
        .column(1)
        .as_any()
        .downcast_ref::<UInt64Array>()
        .unwrap();
    let ratio_col = batch
        .column(2)
        .as_any()
        .downcast_ref::<Float64Array>()
        .unwrap();
    let dec_col = batch
        .column(3)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();

    assert_eq!(signed_col.value(0), -9_007_199_254_740_995);
    assert_eq!(unsigned_col.value(0), u64::MAX - 7);
    assert!((ratio_col.value(0) - 3.5).abs() < 1e-9);
    assert_eq!(dec_col.value(0), "12345678901234567890.987654321");
    assert!(signed_col.is_null(1));
    assert!(unsigned_col.is_null(1));
    assert!(dec_col.is_null(1));
}

#[derive(Clone)]
struct MockBastionServer {
    expected_user: String,
    expected_password: String,
}

impl server::Server for MockBastionServer {
    type Handler = Self;

    fn new_client(&mut self, _peer_addr: Option<SocketAddr>) -> Self::Handler {
        self.clone()
    }
}

impl server::Handler for MockBastionServer {
    type Error = russh::Error;

    fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> impl Future<Output = Result<Auth, Self::Error>> + Send {
        let ok = user == self.expected_user && password == self.expected_password;
        async move {
            if ok {
                Ok(Auth::Accept)
            } else {
                Ok(Auth::Reject {
                    proceed_with_methods: None,
                    partial_success: false,
                })
            }
        }
    }

    fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send {
        let addr = format!("{host_to_connect}:{port_to_connect}");
        async move {
            let Ok(mut upstream) = TcpStream::connect(&addr).await else {
                return Ok(());
            };
            reply.accept().await;
            tokio::spawn(async move {
                let mut ssh_stream = channel.into_stream();
                let _ = tokio::io::copy_bidirectional(&mut ssh_stream, &mut upstream).await;
            });
            Ok(())
        }
    }
}

struct RecordingHostKeyVerifier {
    expected_fp: String,
    seen: Mutex<Vec<String>>,
}

impl HostKeyVerifier for RecordingHostKeyVerifier {
    fn verify_host_key(
        &self,
        _host_port: &str,
        _key_type: &str,
        sha256_fingerprint: &str,
    ) -> CairnResult<()> {
        if let Ok(mut guard) = self.seen.lock() {
            guard.push(sha256_fingerprint.to_string());
        }
        if sha256_fingerprint == self.expected_fp {
            Ok(())
        } else {
            Err(CairnError::tls(format!(
                "MITM host key mismatch: expected {}, got {sha256_fingerprint}",
                self.expected_fp
            )))
        }
    }
}

#[tokio::test]
async fn russh_tunnel_forwards_tcp_and_blocks_mitm_host_key_mismatch() {
    // 1. Start a local TCP echo target simulating a private DB behind a bastion
    let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_port = target_listener.local_addr().unwrap().port();
    let echo_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = target_listener.accept().await {
            let mut buf = [0u8; 64];
            if let Ok(n) = sock.read(&mut buf).await {
                let _ = sock.write_all(&buf[..n]).await;
            }
        }
    });

    // 2. Start an in-process russh SSH server with a deterministic Ed25519 host key
    let host_key = PrivateKey::new(
        KeypairData::Ed25519(Ed25519Keypair::from_seed(&[42u8; 32])),
        "cairn-test-bastion",
    )
    .unwrap();
    let real_fingerprint = host_key
        .public_key()
        .fingerprint(HashAlg::Sha256)
        .to_string();

    let server_cfg = Arc::new(server::Config {
        keys: vec![host_key],
        ..server::Config::default()
    });
    let ssh_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ssh_port = ssh_listener.local_addr().unwrap().port();

    let server_task = tokio::spawn(async move {
        let mut srv = MockBastionServer {
            expected_user: "cairn".to_string(),
            expected_password: "tunnel-secret".to_string(),
        };
        let _ = srv.run_on_socket(server_cfg, &ssh_listener).await;
    });

    // 3. Mismatched host key fingerprint MUST fail with CairnError::Tls (MITM defense)
    let mitm_verifier = Arc::new(RecordingHostKeyVerifier {
        expected_fp: "SHA256:WRONG_FINGERPRINT".to_string(),
        seen: Mutex::new(Vec::new()),
    });
    let mitm_cfg = SshTunnelConfig {
        ssh_host: "127.0.0.1".to_string(),
        ssh_port,
        username: "cairn".to_string(),
        auth: SshAuth::Password(SecretString::new("tunnel-secret")),
        target_host: "127.0.0.1".to_string(),
        target_port,
        connect_timeout: Duration::from_secs(5),
    };
    let mitm_res = SshTunnelHandle::open(mitm_cfg.clone(), mitm_verifier).await;
    assert!(
        matches!(mitm_res, Err(CairnError::Tls(_))),
        "expected MITM host key rejection as CairnError::Tls"
    );

    // 4. Matching host key fingerprint opens tunnel and forwards TCP bytes end-to-end
    let ok_verifier = Arc::new(RecordingHostKeyVerifier {
        expected_fp: real_fingerprint.clone(),
        seen: Mutex::new(Vec::new()),
    });
    let tunnel = SshTunnelHandle::open(
        mitm_cfg,
        Arc::clone(&ok_verifier) as Arc<dyn HostKeyVerifier>,
    )
    .await
    .unwrap();

    let mut client_sock = TcpStream::connect(tunnel.local_addr()).await.unwrap();
    client_sock.write_all(b"PING_CAIRN_SSH").await.unwrap();
    let mut reply = [0u8; 14];
    client_sock.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"PING_CAIRN_SSH");
    assert_eq!(
        ok_verifier.seen.lock().unwrap().as_slice(),
        &[real_fingerprint]
    );

    tunnel.close().await;
    server_task.abort();
    echo_task.abort();
}

#[test]
fn tls_config_redacts_client_private_key_and_installs_ring_provider() {
    ensure_rustls_ring_provider();
    ensure_rustls_ring_provider();

    let cfg = TlsConfig {
        enabled: true,
        ca_cert_pem: None,
        client_cert_pem: Some("-----BEGIN CERTIFICATE-----\nPUB\n-----END CERTIFICATE-----".into()),
        client_key_pem: Some(SecretString::new(
            "-----BEGIN PRIVATE KEY-----\nTOP_SECRET_KEY_MATERIAL\n-----END PRIVATE KEY-----",
        )),
        accept_invalid_certs: false,
    };
    let debug_str = format!("{cfg:?}");
    assert!(debug_str.contains("[REDACTED]"));
    assert!(!debug_str.contains("TOP_SECRET_KEY_MATERIAL"));

    // MySQL SSL opts validate half-mTLS and custom CA PEM, and accept SSH tunnel mode cleanly
    let half_mtls = TlsConfig {
        enabled: true,
        client_cert_pem: Some("cert-only".to_string()),
        client_key_pem: None,
        ..TlsConfig::default()
    };
    assert!(matches!(
        build_mysql_ssl_opts(&half_mtls, false),
        Err(CairnError::Tls(_))
    ));
    let bad_ca = TlsConfig {
        enabled: true,
        ca_cert_pem: Some("not-a-cert".to_string()),
        ..TlsConfig::default()
    };
    assert!(matches!(
        build_mysql_ssl_opts(&bad_ca, false),
        Err(CairnError::Tls(_))
    ));
    assert!(build_mysql_ssl_opts(
        &TlsConfig {
            enabled: true,
            ..TlsConfig::default()
        },
        true
    )
    .is_ok());
}

#[test]
fn postgres_binary_wire_decoder_handles_all_standard_types_and_arrays() {
    // UUID (16 raw bytes)
    let uuid_bytes: [u8; 16] = [
        0x55, 0x0e, 0x84, 0x00, 0xe2, 0x9b, 0x41, 0xd4, 0xa7, 0x16, 0x44, 0x66, 0x55, 0x44, 0x00,
        0x00,
    ];
    assert_eq!(
        decode_pg_binary_to_string(&Type::UUID, &uuid_bytes).unwrap(),
        "550e8400-e29b-41d4-a716-446655440000"
    );

    // OID
    assert_eq!(
        decode_pg_binary_to_string(&Type::OID, &16_384u32.to_be_bytes()).unwrap(),
        "16384"
    );

    // DATE (days since 2000-01-01)
    assert_eq!(
        decode_pg_binary_to_string(&Type::DATE, &0i32.to_be_bytes()).unwrap(),
        "2000-01-01"
    );
    assert_eq!(
        decode_pg_binary_to_string(&Type::DATE, &59i32.to_be_bytes()).unwrap(),
        "2000-02-29"
    );
    assert_eq!(
        decode_pg_binary_to_string(&Type::DATE, &(-10_957i32).to_be_bytes()).unwrap(),
        "1970-01-01"
    );
    assert_eq!(
        decode_pg_binary_to_string(&Type::DATE, &i32::MAX.to_be_bytes()).unwrap(),
        "infinity"
    );
    assert_eq!(
        decode_pg_binary_to_string(&Type::DATE, &i32::MIN.to_be_bytes()).unwrap(),
        "-infinity"
    );

    // TIME (microseconds since midnight)
    let time_us: i64 = (13 * 3600 + 45 * 60 + 9) * 1_000_000 + 250_000;
    assert_eq!(
        decode_pg_binary_to_string(&Type::TIME, &time_us.to_be_bytes()).unwrap(),
        "13:45:09.25"
    );

    // TIMESTAMP & TIMESTAMPTZ (positive & pre-2000 negative microseconds)
    let ts_2000_us: i64 = 3600 * 1_000_000 + 123_456;
    assert_eq!(
        decode_pg_binary_to_string(&Type::TIMESTAMP, &ts_2000_us.to_be_bytes()).unwrap(),
        "2000-01-01T01:00:00.123456"
    );
    assert_eq!(
        decode_pg_binary_to_string(&Type::TIMESTAMPTZ, &(-1_000_000i64).to_be_bytes()).unwrap(),
        "1999-12-31T23:59:59Z"
    );

    // NUMERIC: 123.45 (ndigits=2, weight=0, sign=0x0000, dscale=2, digits=[123, 4500])
    let mut num_pos = Vec::new();
    num_pos.extend_from_slice(&2u16.to_be_bytes());
    num_pos.extend_from_slice(&0i16.to_be_bytes());
    num_pos.extend_from_slice(&0x0000u16.to_be_bytes());
    num_pos.extend_from_slice(&2u16.to_be_bytes());
    num_pos.extend_from_slice(&123u16.to_be_bytes());
    num_pos.extend_from_slice(&4500u16.to_be_bytes());
    assert_eq!(
        decode_pg_binary_to_string(&Type::NUMERIC, &num_pos).unwrap(),
        "123.45"
    );

    // NUMERIC: -0.00005 (ndigits=1, weight=-2, sign=0x4000, dscale=5, digits=[5000])
    let mut num_neg = Vec::new();
    num_neg.extend_from_slice(&1u16.to_be_bytes());
    num_neg.extend_from_slice(&(-2i16).to_be_bytes());
    num_neg.extend_from_slice(&0x4000u16.to_be_bytes());
    num_neg.extend_from_slice(&5u16.to_be_bytes());
    num_neg.extend_from_slice(&5000u16.to_be_bytes());
    assert_eq!(
        decode_pg_binary_to_string(&Type::NUMERIC, &num_neg).unwrap(),
        "-0.00005"
    );

    // NUMERIC: NaN, Infinity, -Infinity
    for (sign, expected) in [
        (0xC000u16, "NaN"),
        (0xD000, "Infinity"),
        (0xF000, "-Infinity"),
    ] {
        let mut special = Vec::new();
        special.extend_from_slice(&0u16.to_be_bytes());
        special.extend_from_slice(&0i16.to_be_bytes());
        special.extend_from_slice(&sign.to_be_bytes());
        special.extend_from_slice(&0u16.to_be_bytes());
        assert_eq!(
            decode_pg_binary_to_string(&Type::NUMERIC, &special).unwrap(),
            expected
        );
    }

    // INET (IPv4 host & CIDR subnet, IPv6)
    let inet_v4 = [2u8, 32, 0, 4, 192, 168, 1, 10];
    assert_eq!(
        decode_pg_binary_to_string(&Type::INET, &inet_v4).unwrap(),
        "192.168.1.10"
    );
    let cidr_v4 = [2u8, 24, 1, 4, 10, 20, 30, 0];
    assert_eq!(
        decode_pg_binary_to_string(&Type::CIDR, &cidr_v4).unwrap(),
        "10.20.30.0/24"
    );
    let inet_v6 = [
        3u8, 64, 0, 16, 0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,
    ];
    assert_eq!(
        decode_pg_binary_to_string(&Type::INET, &inet_v6).unwrap(),
        "2001:db8::1/64"
    );

    // JSONB (version 1 + UTF-8 JSON)
    let mut jsonb = vec![1u8];
    jsonb.extend_from_slice(br#"{"ok":true}"#);
    assert_eq!(
        decode_pg_binary_to_string(&Type::JSONB, &jsonb).unwrap(),
        r#"{"ok":true}"#
    );

    // Binary 1D INT4[] array: {1, NULL, 42}
    let mut int4_arr = Vec::new();
    int4_arr.extend_from_slice(&1i32.to_be_bytes()); // ndim
    int4_arr.extend_from_slice(&1i32.to_be_bytes()); // has_null
    int4_arr.extend_from_slice(&Type::INT4.oid().to_be_bytes()); // elem oid
    int4_arr.extend_from_slice(&3i32.to_be_bytes()); // len=3
    int4_arr.extend_from_slice(&1i32.to_be_bytes()); // lbound=1
    int4_arr.extend_from_slice(&4i32.to_be_bytes());
    int4_arr.extend_from_slice(&1i32.to_be_bytes());
    int4_arr.extend_from_slice(&(-1i32).to_be_bytes()); // NULL
    int4_arr.extend_from_slice(&4i32.to_be_bytes());
    int4_arr.extend_from_slice(&42i32.to_be_bytes());
    assert_eq!(
        decode_pg_binary_to_string(&Type::INT4_ARRAY, &int4_arr).unwrap(),
        "{1,NULL,42}"
    );

    // Binary 1D TEXT[] array with quoting & NULL: {"hello, world","a\"b",NULL}
    let mut text_arr = Vec::new();
    text_arr.extend_from_slice(&1i32.to_be_bytes());
    text_arr.extend_from_slice(&1i32.to_be_bytes());
    text_arr.extend_from_slice(&Type::TEXT.oid().to_be_bytes());
    text_arr.extend_from_slice(&3i32.to_be_bytes());
    text_arr.extend_from_slice(&1i32.to_be_bytes());
    let s1 = b"hello, world";
    text_arr.extend_from_slice(&(s1.len() as i32).to_be_bytes());
    text_arr.extend_from_slice(s1);
    let s2 = br#"a"b"#;
    text_arr.extend_from_slice(&(s2.len() as i32).to_be_bytes());
    text_arr.extend_from_slice(s2);
    text_arr.extend_from_slice(&(-1i32).to_be_bytes());
    assert_eq!(
        decode_pg_binary_to_string(&Type::TEXT_ARRAY, &text_arr).unwrap(),
        r#"{"hello, world","a\"b",NULL}"#
    );

    // Truncated UUID MUST return Err (never silently emit empty/NULL)
    assert!(decode_pg_binary_to_string(&Type::UUID, &[1, 2, 3]).is_err());
}

#[test]
fn mysql_binary_flag_maps_varbinary_to_binary_and_rejects_corrupt_ints() {
    assert_eq!(
        MysqlArrowKind::from_mysql_col(ColumnType::MYSQL_TYPE_VAR_STRING, false, true),
        MysqlArrowKind::Binary
    );
    assert_eq!(
        MysqlArrowKind::from_mysql_col(ColumnType::MYSQL_TYPE_STRING, false, true),
        MysqlArrowKind::Binary
    );
    assert_eq!(
        MysqlArrowKind::from_mysql_col(ColumnType::MYSQL_TYPE_VAR_STRING, false, false),
        MysqlArrowKind::Utf8
    );

    // Raw binary UUID (non-UTF8 bytes) preserved losslessly in Binary column
    let uuid_raw = vec![0xde, 0xad, 0xbe, 0xef, 0xff, 0x00, 0x11, 0x22];
    let bin_schema = Arc::new(Schema::new(vec![Field::new(
        "bin_id",
        MysqlArrowKind::Binary.arrow_type(),
        true,
    )]));
    let bin_batch = build_mysql_batch_from_values(
        &bin_schema,
        &[MysqlArrowKind::Binary],
        &[vec![Value::Bytes(uuid_raw.clone())]],
    )
    .unwrap();
    let bin_col = bin_batch
        .column(0)
        .as_any()
        .downcast_ref::<BinaryArray>()
        .unwrap();
    assert_eq!(bin_col.value(0), uuid_raw.as_slice());

    // Unparseable non-NULL bytes in Int64 column MUST error (not silently become NULL)
    let int_schema = Arc::new(Schema::new(vec![Field::new(
        "id",
        MysqlArrowKind::Int64.arrow_type(),
        true,
    )]));
    let bad = build_mysql_batch_from_values(
        &int_schema,
        &[MysqlArrowKind::Int64],
        &[vec![Value::Bytes(b"not-a-number".to_vec())]],
    );
    assert!(matches!(bad, Err(CairnError::Protocol(_))));
}
