use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arrow_array::{Array, Float64Array, Int64Array, StringArray, UInt64Array};
use arrow_schema::{Field, Schema};
use cairn_core::{CairnError, CairnResult, EngineId, SecretString};
use cairn_drivers_sql::mysql::{build_mysql_batch_from_values, MysqlArrowKind};
use cairn_drivers_sql::postgres::PgArrowKind;
use cairn_drivers_sql::{
    build_rustls_config, classify_mysql_engine_from_version, HostKeyVerifier, SshAuth,
    SshTunnelConfig, SshTunnelHandle, TidbCapabilities, TlsConfig, MYSQL_READ_ONLY_SQL,
    POSTGRES_READ_ONLY_SQL,
};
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
