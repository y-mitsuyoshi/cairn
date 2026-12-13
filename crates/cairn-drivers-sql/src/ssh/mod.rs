//! Pure Rust asynchronous SSH port-forwarding tunnel backed by `russh >= 0.65`.
//!
//! Security properties:
//! - Zero OpenSSL dependency (`ring` crypto backend only).
//! - Mandatory SHA-256 host key verification via `HostKeyVerifier` (aborts on MITM mismatch).
//! - Credentials are received exclusively as `SecretString` (never logged or persisted).
//! - Binds strictly to loopback `127.0.0.1:0` (ephemeral local port) and tears down cleanly.

use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use cairn_core::{CairnError, CairnResult, SecretString};
use russh::client::{self, Handle};
use russh::keys::{decode_secret_key, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

/// Default network connection timeout across SQL drivers and SSH tunnels (15 seconds).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Host key verification callback injected by the caller (e.g. `cairn-store::KnownHostsRepo`).
pub trait HostKeyVerifier: Send + Sync {
    /// Return `Ok(())` to trust the server key, or `Err(CairnError::Tls(...))` to abort (e.g. MITM mismatch).
    fn verify_host_key(
        &self,
        host_port: &str,
        key_type: &str,
        sha256_fingerprint: &str,
    ) -> CairnResult<()>;
}

/// SSH authentication method. Secrets are supplied via `SecretString` (resolved via `CredentialProvider`).
#[derive(Clone)]
pub enum SshAuth {
    Password(SecretString),
    PrivateKeyPem {
        key_pem: SecretString,
        passphrase: Option<SecretString>,
    },
}

impl fmt::Debug for SshAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Password(_) => f.write_str("SshAuth::Password([REDACTED])"),
            Self::PrivateKeyPem { passphrase, .. } => f
                .debug_struct("SshAuth::PrivateKeyPem")
                .field("key_pem", &"[REDACTED]")
                .field("passphrase", &passphrase.as_ref().map(|_| "[REDACTED]"))
                .finish(),
        }
    }
}

/// Configuration for establishing an SSH local port-forwarding tunnel.
#[derive(Clone)]
pub struct SshTunnelConfig {
    pub ssh_host: String,
    pub ssh_port: u16,
    pub username: String,
    pub auth: SshAuth,
    pub target_host: String,
    pub target_port: u16,
    pub connect_timeout: Duration,
}

impl fmt::Debug for SshTunnelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshTunnelConfig")
            .field("ssh_host", &self.ssh_host)
            .field("ssh_port", &self.ssh_port)
            .field("username", &self.username)
            .field("auth", &self.auth)
            .field("target_host", &self.target_host)
            .field("target_port", &self.target_port)
            .field("connect_timeout", &self.connect_timeout)
            .finish()
    }
}

impl SshTunnelConfig {
    pub fn host_port_key(&self) -> String {
        crate::format_host_port(&self.ssh_host, self.ssh_port)
    }
}

struct TunnelClientHandler {
    host_port: String,
    verifier: Arc<dyn HostKeyVerifier>,
    last_rejection: Arc<std::sync::Mutex<Option<String>>>,
}

impl client::Handler for TunnelClientHandler {
    type Error = russh::Error;

    fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send {
        let pubkey = server_public_key.public_key();
        let key_type = pubkey.algorithm().to_string();
        let fingerprint = pubkey.fingerprint(HashAlg::Sha256).to_string();
        let host_port = self.host_port.clone();
        let verifier = Arc::clone(&self.verifier);
        let last_rejection = Arc::clone(&self.last_rejection);

        async move {
            match verifier.verify_host_key(&host_port, &key_type, &fingerprint) {
                Ok(()) => Ok(true),
                Err(err) => {
                    if let Ok(mut guard) = last_rejection.lock() {
                        *guard = Some(err.to_string());
                    }
                    Ok(false)
                }
            }
        }
    }
}

/// Active SSH local port-forwarding tunnel bound to `127.0.0.1:<ephemeral_port>`.
///
/// Dropping this handle cancels the forwarding loop and releases the local port.
pub struct SshTunnelHandle {
    local_addr: SocketAddr,
    cancel: CancellationToken,
    session: Arc<RwLock<Option<Handle<TunnelClientHandler>>>>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl SshTunnelHandle {
    /// Connect to the SSH bastion, authenticate, verify the host key fingerprint, and start
    /// forwarding connections from `127.0.0.1:0` to `target_host:target_port` via `direct-tcpip`.
    pub async fn open(
        cfg: SshTunnelConfig,
        verifier: Arc<dyn HostKeyVerifier>,
    ) -> CairnResult<Self> {
        let host_port = cfg.host_port_key();
        let last_rejection = Arc::new(std::sync::Mutex::new(None));

        let client_cfg = Arc::new(client::Config {
            inactivity_timeout: Some(Duration::from_secs(600)),
            keepalive_interval: Some(Duration::from_secs(30)),
            ..client::Config::default()
        });

        let handler = TunnelClientHandler {
            host_port: host_port.clone(),
            verifier,
            last_rejection: Arc::clone(&last_rejection),
        };

        let dial_timeout = if cfg.connect_timeout.is_zero() {
            DEFAULT_CONNECT_TIMEOUT
        } else {
            cfg.connect_timeout
        };

        let dial_host = crate::strip_ipv6_brackets(&cfg.ssh_host).to_string();

        let mut handle = tokio::time::timeout(
            dial_timeout,
            client::connect(client_cfg, (dial_host.as_str(), cfg.ssh_port), handler),
        )
        .await
        .map_err(|_| CairnError::timeout(format!("SSH handshake to {host_port} timed out")))?
        .map_err(|err| {
            if let Ok(guard) = last_rejection.lock() {
                if let Some(reason) = guard.as_ref() {
                    return CairnError::tls(reason);
                }
            }
            CairnError::network(format!("SSH connection to {host_port} failed: {err}"))
        })?;

        let auth_res = match &cfg.auth {
            SshAuth::Password(password) => {
                let pw_copy = Zeroizing::new(password.expose().to_string());
                tokio::time::timeout(
                    dial_timeout,
                    handle.authenticate_password(cfg.username.clone(), pw_copy.as_str()),
                )
                .await
                .map_err(|_| {
                    CairnError::timeout(format!(
                        "SSH password authentication to {host_port} timed out"
                    ))
                })?
                .map_err(|e| CairnError::auth_failed(format!("SSH password auth failed: {e}")))?
            }
            SshAuth::PrivateKeyPem {
                key_pem,
                passphrase,
            } => {
                let private_key = decode_secret_key(
                    key_pem.expose(),
                    passphrase.as_ref().map(SecretString::expose),
                )
                .map_err(|e| CairnError::auth_failed(format!("invalid SSH private key: {e}")))?;

                let negotiated_hash =
                    tokio::time::timeout(dial_timeout, handle.best_supported_rsa_hash())
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .flatten()
                        .flatten();
                let is_rsa = private_key
                    .algorithm()
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("rsa");
                let hash_alg = if is_rsa {
                    negotiated_hash.or(Some(HashAlg::Sha256))
                } else {
                    None
                };

                tokio::time::timeout(
                    dial_timeout,
                    handle.authenticate_publickey(
                        cfg.username.clone(),
                        PrivateKeyWithHashAlg::new(Arc::new(private_key), hash_alg),
                    ),
                )
                .await
                .map_err(|_| {
                    CairnError::timeout(format!(
                        "SSH publickey authentication to {host_port} timed out"
                    ))
                })?
                .map_err(|e| CairnError::auth_failed(format!("SSH publickey auth failed: {e}")))?
            }
        };

        if !auth_res.success() {
            return Err(CairnError::auth_failed(format!(
                "SSH server rejected authentication for user `{}`",
                cfg.username
            )));
        }

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let local_addr = listener.local_addr()?;

        let cancel = CancellationToken::new();
        let cancel_loop = cancel.clone();
        let session = Arc::new(RwLock::new(Some(handle)));
        let session_loop = Arc::clone(&session);
        let target_host = crate::strip_ipv6_brackets(&cfg.target_host).to_string();
        let target_port = u32::from(cfg.target_port);

        let accept_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = cancel_loop.cancelled() => {
                        break;
                    }
                    accepted = listener.accept() => {
                        let Ok((mut inbound, peer)) = accepted else {
                            break;
                        };
                        let session_ref = Arc::clone(&session_loop);
                        let target_host = target_host.clone();
                        let conn_cancel = cancel_loop.clone();
                        tokio::spawn(async move {
                            let channel_res = {
                                let guard = session_ref.read().await;
                                match guard.as_ref() {
                                    Some(h) => {
                                        tokio::select! {
                                            () = conn_cancel.cancelled() => return,
                                            res = tokio::time::timeout(
                                                dial_timeout,
                                                h.channel_open_direct_tcpip(
                                                    target_host,
                                                    target_port,
                                                    peer.ip().to_string(),
                                                    u32::from(peer.port()),
                                                ),
                                            ) => match res {
                                                Ok(r) => r,
                                                Err(_) => return,
                                            }
                                        }
                                    }
                                    None => return,
                                }
                            };
                            let Ok(channel) = channel_res else {
                                return;
                            };
                            let mut stream = channel.into_stream();
                            tokio::select! {
                                () = conn_cancel.cancelled() => {}
                                _ = tokio::io::copy_bidirectional(&mut inbound, &mut stream) => {}
                            }
                        });
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            cancel,
            session,
            accept_task,
        })
    }

    /// Loopback address (`127.0.0.1:<port>`) to which the DB driver should connect.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Explicitly shut down the forwarding loop and disconnect the SSH session cleanly.
    pub async fn close(self) {
        self.cancel.cancel();
        let mut guard = self.session.write().await;
        if let Some(handle) = guard.take() {
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                handle.disconnect(
                    russh::Disconnect::ByApplication,
                    "cairn tunnel closed",
                    "en",
                ),
            )
            .await;
        }
        drop(guard);
        self.accept_task.abort();
    }
}

impl Drop for SshTunnelHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.accept_task.abort();
    }
}
