//! Pure Rust TLS (`rustls` + `ring`, zero OpenSSL, zero `brotli`) re-exported from
//! `cairn-core::tls` for zero-duplication sharing across all built-in drivers.

pub use cairn_core::tls::{
    build_rustls_config, default_rustls_config, ensure_rustls_ring_provider, parse_server_name,
    TlsConfig,
};
