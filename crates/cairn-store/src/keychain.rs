//! OS Keychain `CredentialProvider` backed by `keyring` v3.
//!
//! Isolates database passwords, API tokens, and SSH keys/passphrases in the OS
//! secure store (macOS Keychain / Windows Credential Manager / Linux Secret Service)
//! so no secret is ever persisted in SQLite or config files.

use async_trait::async_trait;
use cairn_core::{CairnError, CairnResult, CredentialKind, CredentialProvider, SecretString};
use uuid::Uuid;

pub const DEFAULT_KEYRING_SERVICE: &str = "dev.cairn.desktop";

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
        };
        format!("{profile_id}:{kind_slug}")
    }
}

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
            let entry = keyring::Entry::new(&service, &account)
                .map_err(|e| CairnError::storage(format!("keyring entry init failed: {e}")))?;
            match entry.get_password() {
                Ok(secret) => Ok(Some(SecretString::new(secret))),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(CairnError::storage(format!("keyring lookup failed: {e}"))),
            }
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
            let entry = keyring::Entry::new(&service, &account)
                .map_err(|e| CairnError::storage(format!("keyring entry init failed: {e}")))?;
            entry
                .set_password(secret.expose())
                .map_err(|e| CairnError::storage(format!("keyring store failed: {e}")))?;
            Ok(())
        })
        .await
        .map_err(|e| CairnError::internal(format!("keyring task panicked: {e}")))?
    }

    async fn delete_secret(&self, profile_id: Uuid, kind: CredentialKind) -> CairnResult<()> {
        let service = self.service.clone();
        let account = Self::account_key(profile_id, kind);

        tokio::task::spawn_blocking(move || {
            let entry = keyring::Entry::new(&service, &account)
                .map_err(|e| CairnError::storage(format!("keyring entry init failed: {e}")))?;
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(CairnError::storage(format!("keyring delete failed: {e}"))),
            }
        })
        .await
        .map_err(|e| CairnError::internal(format!("keyring task panicked: {e}")))?
    }
}
