//! OS Keychain `CredentialProvider` backed by `keyring` v3.
//!
//! Isolates database passwords, API tokens, and SSH keys/passphrases in the OS
//! secure store (macOS Keychain / Windows Credential Manager / Linux Secret Service)
//! so no secret is ever persisted in SQLite or config files.
//!
//! Windows Credential Manager imposes a 2,560-byte `CRED_MAX_CREDENTIAL_BLOB_SIZE`
//! limit (UTF-16LE encoded by `keyring` v3). Secrets exceeding the safe per-entry
//! threshold (e.g., 4096-bit RSA SSH private keys or GCP service account JSON) are
//! transparently split across `<account>:chunk:0..N` entries with a compact manifest
//! in `<account>`, and all chunks are deterministically removed on overwrite or delete.

use async_trait::async_trait;
use cairn_core::{CairnError, CairnResult, CredentialKind, CredentialProvider, SecretString};
use uuid::Uuid;
use zeroize::Zeroizing;

pub const DEFAULT_KEYRING_SERVICE: &str = "dev.cairn.desktop";

/// Maximum UTF-8 bytes stored per Windows Credential Manager chunk (1,000 ASCII/UTF-8 bytes <=
/// 2,000 UTF-16LE bytes, safely below Windows' 2,560-byte `CRED_MAX_CREDENTIAL_BLOB_SIZE`).
pub const WINDOWS_KEYRING_CHUNK_BYTES: usize = 1_000;

/// Safety cap on the maximum number of chunks per credential entry (~64 KiB).
pub const MAX_KEYRING_CHUNKS: usize = 64;

/// Cross-platform hard cap on secret byte length stored in OS Keychain (~64 KiB).
pub const MAX_KEYRING_SECRET_BYTES: usize = MAX_KEYRING_CHUNKS * WINDOWS_KEYRING_CHUNK_BYTES;

const CHUNK_MANIFEST_PREFIX: &str = "__cairn_chunked_v1__:";

/// Build the account key for chunk `index` of a chunked credential.
pub fn chunk_account_key(account: &str, index: usize) -> String {
    format!("{account}:chunk:{index}")
}

/// Split `secret` into UTF-8 char-boundary-safe chunks of at most `max_chunk_bytes` bytes each.
pub fn split_secret_utf8_chunks(secret: &str, max_chunk_bytes: usize) -> Vec<&str> {
    if secret.is_empty() {
        return vec![""];
    }
    let limit = max_chunk_bytes.max(4);
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < secret.len() {
        let mut end = (start + limit).min(secret.len());
        while end > start && !secret.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            let ch_len = secret[start..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(1);
            end = start + ch_len;
        }
        chunks.push(&secret[start..end]);
        start = end;
    }
    chunks
}

fn parse_chunk_manifest(raw: &str) -> Option<usize> {
    let count_str = raw.strip_prefix(CHUNK_MANIFEST_PREFIX)?.trim();
    let count = count_str.parse::<usize>().ok()?;
    if (1..=MAX_KEYRING_CHUNKS).contains(&count) {
        Some(count)
    } else {
        None
    }
}

/// Minimal synchronous slot-store abstraction allowing the exact chunking logic to be
/// exhaustively unit-tested cross-platform without requiring an OS keychain daemon.
pub trait KeyringSlotStore {
    fn get_slot(&self, account: &str) -> CairnResult<Option<String>>;
    fn set_slot(&mut self, account: &str, value: &str) -> CairnResult<()>;
    fn delete_slot(&mut self, account: &str) -> CairnResult<bool>;
}

struct OsKeyringBackend<'a> {
    service: &'a str,
}

impl KeyringSlotStore for OsKeyringBackend<'_> {
    fn get_slot(&self, account: &str) -> CairnResult<Option<String>> {
        let entry = keyring::Entry::new(self.service, account)
            .map_err(|e| CairnError::storage(format!("keyring entry init failed: {e}")))?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(CairnError::storage(format!("keyring lookup failed: {e}"))),
        }
    }

    fn set_slot(&mut self, account: &str, value: &str) -> CairnResult<()> {
        let entry = keyring::Entry::new(self.service, account)
            .map_err(|e| CairnError::storage(format!("keyring entry init failed: {e}")))?;
        entry
            .set_password(value)
            .map_err(|e| CairnError::storage(format!("keyring store failed: {e}")))
    }

    fn delete_slot(&mut self, account: &str) -> CairnResult<bool> {
        let entry = keyring::Entry::new(self.service, account)
            .map_err(|e| CairnError::storage(format!("keyring entry init failed: {e}")))?;
        match entry.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(e) => Err(CairnError::storage(format!("keyring delete failed: {e}"))),
        }
    }
}

/// Resolve a secret from `store`, transparently reassembling `<account>:chunk:0..N` when chunked.
///
/// All intermediate secret buffers are wrapped in `Zeroizing<String>` so partial reads or
/// errors never leave plaintext secrets unzeroized on the heap.
pub fn resolve_secret_chunked(
    store: &impl KeyringSlotStore,
    account: &str,
) -> CairnResult<Option<SecretString>> {
    let Some(primary_raw) = store.get_slot(account)? else {
        return Ok(None);
    };
    let mut primary = Zeroizing::new(primary_raw);
    if let Some(chunk_count) = parse_chunk_manifest(&primary) {
        let mut assembled = Zeroizing::new(String::new());
        for idx in 0..chunk_count {
            let chunk_key = chunk_account_key(account, idx);
            let Some(chunk_raw) = store.get_slot(&chunk_key)? else {
                return Err(CairnError::storage(format!(
                    "keyring secret `{account}` is missing chunk {idx} of {chunk_count}"
                )));
            };
            let chunk = Zeroizing::new(chunk_raw);
            assembled.push_str(&chunk);
        }
        return Ok(Some(SecretString::new(std::mem::take(&mut *assembled))));
    }
    Ok(Some(SecretString::new(std::mem::take(&mut *primary))))
}

/// Store a secret in `store`, splitting across `<account>:chunk:0..N` whenever
/// `max_chunk_bytes` is `Some(limit)` and `secret` exceeds `limit` (or collides with the
/// internal manifest prefix). Any stale trailing chunks from a previous longer secret are deleted.
pub fn store_secret_chunked(
    store: &mut impl KeyringSlotStore,
    account: &str,
    secret: &SecretString,
    max_chunk_bytes: Option<usize>,
) -> CairnResult<()> {
    let raw = secret.expose();
    if raw.len() > MAX_KEYRING_SECRET_BYTES {
        return Err(CairnError::invalid_input(format!(
            "secret exceeds maximum supported keyring size ({} bytes > {MAX_KEYRING_SECRET_BYTES} bytes)",
            raw.len()
        )));
    }
    let prev_chunk_count = store
        .get_slot(account)
        .ok()
        .flatten()
        .map(Zeroizing::new)
        .and_then(|v| parse_chunk_manifest(&v))
        .unwrap_or(0);

    let needs_chunking = raw.starts_with(CHUNK_MANIFEST_PREFIX)
        || max_chunk_bytes.is_some_and(|limit| raw.len() > limit);

    if needs_chunking {
        let limit = max_chunk_bytes.unwrap_or(WINDOWS_KEYRING_CHUNK_BYTES);
        let chunks = split_secret_utf8_chunks(raw, limit);
        if chunks.len() > MAX_KEYRING_CHUNKS {
            return Err(CairnError::invalid_input(format!(
                "secret exceeds maximum supported keyring size ({} chunks > {MAX_KEYRING_CHUNKS})",
                chunks.len()
            )));
        }

        for (idx, chunk) in chunks.iter().enumerate() {
            let chunk_key = chunk_account_key(account, idx);
            store.set_slot(&chunk_key, chunk)?;
        }

        let manifest = format!("{CHUNK_MANIFEST_PREFIX}{}", chunks.len());
        store.set_slot(account, &manifest)?;

        for stale_idx in chunks.len()..prev_chunk_count {
            let _ = store.delete_slot(&chunk_account_key(account, stale_idx));
        }
        return Ok(());
    }

    store.set_slot(account, raw)?;
    for stale_idx in 0..prev_chunk_count {
        let _ = store.delete_slot(&chunk_account_key(account, stale_idx));
    }
    Ok(())
}

/// Delete a secret and ALL associated `<account>:chunk:0..N` slots from `store`.
pub fn delete_secret_chunked(store: &mut impl KeyringSlotStore, account: &str) -> CairnResult<()> {
    let manifest_chunks = store
        .get_slot(account)
        .ok()
        .flatten()
        .map(Zeroizing::new)
        .and_then(|v| parse_chunk_manifest(&v))
        .unwrap_or(0);

    for idx in 0..manifest_chunks {
        store.delete_slot(&chunk_account_key(account, idx))?;
    }

    // Also probe sequential trailing chunks in case a prior write left orphaned chunks.
    for idx in manifest_chunks..MAX_KEYRING_CHUNKS {
        let removed = store.delete_slot(&chunk_account_key(account, idx))?;
        if !removed {
            break;
        }
    }

    let _ = store.delete_slot(account)?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct KeyringCredentialProvider {
    service: String,
}

impl Default for KeyringCredentialProvider {
    fn default() -> Self {
        Self::new(DEFAULT_KEYRING_SERVICE)
    }
}

impl KeyringCredentialProvider {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    pub fn account_key(profile_id: Uuid, kind: CredentialKind) -> String {
        let kind_slug = match kind {
            CredentialKind::DatabasePassword => "db_password",
            CredentialKind::ApiToken => "api_token",
            CredentialKind::SshPassword => "ssh_password",
            CredentialKind::SshPrivateKey => "ssh_private_key",
            CredentialKind::SshPassphrase => "ssh_passphrase",
            CredentialKind::CloudCredential => "cloud_credential",
            CredentialKind::AiApiKey => "ai_api_key",
            CredentialKind::AiAwsSecretKey => "ai_aws_secret_key",
            CredentialKind::AiAwsSessionToken => "ai_aws_session_token",
            CredentialKind::AwsAccessKeyId => "aws_access_key_id",
            CredentialKind::AwsSecretAccessKey => "aws_secret_access_key",
            CredentialKind::AwsSessionToken => "aws_session_token",
            CredentialKind::GcpServiceAccountJson => "gcp_service_account_json",
            CredentialKind::AzureClientSecret => "azure_client_secret",
            CredentialKind::AzureRefreshToken => "azure_refresh_token",
            CredentialKind::SnowflakePrivateKeyPem => "snowflake_private_key_pem",
            CredentialKind::CosmosMasterKey => "cosmos_master_key",
        };
        format!("{profile_id}:{kind_slug}")
    }
}

#[cfg(windows)]
const PLATFORM_MAX_CHUNK_BYTES: Option<usize> = Some(WINDOWS_KEYRING_CHUNK_BYTES);

#[cfg(not(windows))]
const PLATFORM_MAX_CHUNK_BYTES: Option<usize> = None;

#[async_trait]
impl CredentialProvider for KeyringCredentialProvider {
    async fn resolve_secret(
        &self,
        profile_id: Uuid,
        kind: CredentialKind,
    ) -> CairnResult<Option<SecretString>> {
        let service = self.service.clone();
        let account = Self::account_key(profile_id, kind);

        tokio::task::spawn_blocking(move || {
            let backend = OsKeyringBackend { service: &service };
            resolve_secret_chunked(&backend, &account)
        })
        .await
        .map_err(|e| CairnError::internal(format!("keyring task panicked: {e}")))?
    }

    async fn store_secret(
        &self,
        profile_id: Uuid,
        kind: CredentialKind,
        secret: SecretString,
    ) -> CairnResult<()> {
        let service = self.service.clone();
        let account = Self::account_key(profile_id, kind);

        tokio::task::spawn_blocking(move || {
            let mut backend = OsKeyringBackend { service: &service };
            store_secret_chunked(&mut backend, &account, &secret, PLATFORM_MAX_CHUNK_BYTES)
        })
        .await
        .map_err(|e| CairnError::internal(format!("keyring task panicked: {e}")))?
    }

    async fn delete_secret(&self, profile_id: Uuid, kind: CredentialKind) -> CairnResult<()> {
        let service = self.service.clone();
        let account = Self::account_key(profile_id, kind);

        tokio::task::spawn_blocking(move || {
            let mut backend = OsKeyringBackend { service: &service };
            delete_secret_chunked(&mut backend, &account)
        })
        .await
        .map_err(|e| CairnError::internal(format!("keyring task panicked: {e}")))?
    }
}
