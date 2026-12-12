//! Pure Rust TLS (`rustls` + `ring`, zero OpenSSL, zero `brotli`) builder shared across
//! PostgreSQL and MySQL/MariaDB/TiDB drivers.

use std::fmt;
use std::sync::{Arc, Once};

use cairn_core::{CairnError, CairnResult, SecretString};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::ring;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use serde::{Deserialize, Deserializer, Serialize};

static RUSTLS_PROVIDER_INIT: Once = Once::new();

/// Install the pure-Rust `ring` `CryptoProvider` as process default once so crates
/// unifying `ring` + `aws_lc_rs` features on `rustls 0.23` never panic at runtime.
pub fn ensure_rustls_ring_provider() {
    RUSTLS_PROVIDER_INIT.call_once(|| {
        #[allow(deprecated)]
        {
            let _ = ring::default_provider().install_default();
        }
    });
}

fn deserialize_opt_secret<'de, D>(deserializer: D) -> Result<Option<SecretString>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    Ok(opt.map(SecretString::new))
}

/// TLS configuration for relational network drivers.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TlsConfig {
    pub enabled: bool,
    /// Optional custom CA certificate bundle in PEM format.
    pub ca_cert_pem: Option<String>,
    /// Optional client certificate chain in PEM format (mTLS).
    pub client_cert_pem: Option<String>,
    /// Optional client private key in PEM format (mTLS; zeroized on drop, never serialized or logged).
    #[serde(default, skip_serializing, deserialize_with = "deserialize_opt_secret")]
    pub client_key_pem: Option<SecretString>,
    /// Strictly opt-in bypass for local self-signed dev environments only.
    #[serde(default)]
    pub accept_invalid_certs: bool,
}

impl fmt::Debug for TlsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsConfig")
            .field("enabled", &self.enabled)
            .field(
                "ca_cert_pem",
                &self.ca_cert_pem.as_ref().map(|_| "<PEM_PRESENT>"),
            )
            .field(
                "client_cert_pem",
                &self.client_cert_pem.as_ref().map(|_| "<PEM_PRESENT>"),
            )
            .field(
                "client_key_pem",
                &self.client_key_pem.as_ref().map(|_| "[REDACTED]"),
            )
            .field("accept_invalid_certs", &self.accept_invalid_certs)
            .finish()
    }
}

/// Build a Pure Rust `rustls::ClientConfig` backed strictly by `ring` (no OpenSSL, no `brotli`).
pub fn build_rustls_config(cfg: &TlsConfig) -> CairnResult<ClientConfig> {
    ensure_rustls_ring_provider();
    // Deliberately use pure-Rust `ring` crypto provider (avoiding C OpenSSL and aws-lc-sys).
    #[allow(deprecated)]
    let provider = Arc::new(ring::default_provider());

    let mut root_store = RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    let native_result = rustls_native_certs::load_native_certs();
    for cert in native_result.certs {
        let _ = root_store.add(cert);
    }

    if let Some(ca_pem) = cfg.ca_cert_pem.as_deref() {
        let mut parsed_any = false;
        for cert_res in CertificateDer::pem_slice_iter(ca_pem.as_bytes()) {
            let cert = cert_res
                .map_err(|e| CairnError::tls(format!("invalid CA certificate PEM: {e}")))?;
            root_store
                .add(cert)
                .map_err(|e| CairnError::tls(format!("failed to add CA certificate: {e}")))?;
            parsed_any = true;
        }
        if !parsed_any {
            return Err(CairnError::tls(
                "custom CA PEM contained no valid CERTIFICATE blocks",
            ));
        }
    }

    let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .map_err(|e| CairnError::tls(format!("rustls protocol version init failed: {e}")))?;

    let wants_client_cert = if cfg.accept_invalid_certs {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(InsecureAcceptAllVerifier::new(provider)))
    } else {
        builder.with_root_certificates(root_store)
    };

    match (
        cfg.client_cert_pem.as_deref(),
        cfg.client_key_pem.as_ref().map(SecretString::expose),
    ) {
        (Some(cert_pem), Some(key_pem)) => {
            let mut certs = Vec::new();
            for cert_res in CertificateDer::pem_slice_iter(cert_pem.as_bytes()) {
                certs.push(cert_res.map_err(|e| {
                    CairnError::tls(format!("invalid client certificate PEM: {e}"))
                })?);
            }
            if certs.is_empty() {
                return Err(CairnError::tls(
                    "client certificate PEM contained no CERTIFICATE blocks",
                ));
            }
            let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
                .map_err(|e| CairnError::tls(format!("invalid client private key PEM: {e}")))?;
            wants_client_cert
                .with_client_auth_cert(certs, key)
                .map_err(|e| CairnError::tls(format!("client mTLS auth config failed: {e}")))
        }
        (None, None) => Ok(wants_client_cert.with_no_client_auth()),
        _ => Err(CairnError::tls(
            "mTLS requires both client_cert_pem and client_key_pem",
        )),
    }
}

#[derive(Debug)]
struct InsecureAcceptAllVerifier {
    schemes: Vec<SignatureScheme>,
}

impl InsecureAcceptAllVerifier {
    fn new(provider: Arc<rustls::crypto::CryptoProvider>) -> Self {
        Self {
            schemes: provider
                .signature_verification_algorithms
                .supported_schemes(),
        }
    }
}

impl ServerCertVerifier for InsecureAcceptAllVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes.clone()
    }
}
