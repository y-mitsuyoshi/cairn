//! Persistent SSH `known_hosts` repository preventing MITM host-key substitution.

use std::sync::{Arc, Mutex};

use cairn_core::{now_epoch_ms, CairnError, CairnResult};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::map_store_err;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownHostEntry {
    pub host_port: String,
    pub key_type: String,
    pub sha256_fingerprint: String,
    pub verified_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyCheckResult {
    /// Fingerprint matches previously trusted record.
    Trusted,
    /// Host was unknown and has now been pinned (TOFU).
    NewlyTrusted,
    /// Stored fingerprint differs — possible MITM attack; connection MUST abort.
    Mismatch { expected: String, actual: String },
}

pub struct KnownHostsRepo {
    conn: Arc<Mutex<Connection>>,
}

impl KnownHostsRepo {
    pub(crate) fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }

    pub fn get(&self, host_port: &str) -> CairnResult<Option<KnownHostEntry>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        let row = guard
            .query_row(
                "SELECT host_port, key_type, sha256_fingerprint, verified_at_ms
                 FROM ssh_known_hosts WHERE host_port = ?1",
                params![host_port],
                |r| {
                    Ok(KnownHostEntry {
                        host_port: r.get(0)?,
                        key_type: r.get(1)?,
                        sha256_fingerprint: r.get(2)?,
                        verified_at_ms: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                    })
                },
            )
            .optional()
            .map_err(map_store_err)?;
        Ok(row)
    }

    /// Verify a presented SSH server host key fingerprint against stored `known_hosts`.
    /// If `trust_on_first_use` is true and no entry exists yet, pins the fingerprint.
    pub fn verify_or_pin(
        &self,
        host_port: &str,
        key_type: &str,
        sha256_fingerprint: &str,
        trust_on_first_use: bool,
    ) -> CairnResult<HostKeyCheckResult> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;

        let existing: Option<String> = guard
            .query_row(
                "SELECT sha256_fingerprint FROM ssh_known_hosts WHERE host_port = ?1",
                params![host_port],
                |r| r.get(0),
            )
            .optional()
            .map_err(map_store_err)?;

        match existing {
            Some(expected) if expected == sha256_fingerprint => Ok(HostKeyCheckResult::Trusted),
            Some(expected) => Ok(HostKeyCheckResult::Mismatch {
                expected,
                actual: sha256_fingerprint.to_string(),
            }),
            None => {
                if !trust_on_first_use {
                    return Err(CairnError::tls(format!(
                        "untrusted SSH host `{host_port}` ({key_type} {sha256_fingerprint}); confirm fingerprint first"
                    )));
                }
                let now = now_epoch_ms() as i64;
                guard
                    .execute(
                        "INSERT INTO ssh_known_hosts(host_port, key_type, sha256_fingerprint, verified_at_ms)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![host_port, key_type, sha256_fingerprint, now],
                    )
                    .map_err(map_store_err)?;
                Ok(HostKeyCheckResult::NewlyTrusted)
            }
        }
    }

    /// Explicitly pin or replace a trusted SSH host fingerprint (user-confirmed).
    pub fn upsert(
        &self,
        host_port: &str,
        key_type: &str,
        sha256_fingerprint: &str,
    ) -> CairnResult<KnownHostEntry> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        let now = now_epoch_ms();
        guard
            .execute(
                "INSERT INTO ssh_known_hosts(host_port, key_type, sha256_fingerprint, verified_at_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(host_port) DO UPDATE SET
                    key_type = excluded.key_type,
                    sha256_fingerprint = excluded.sha256_fingerprint,
                    verified_at_ms = excluded.verified_at_ms",
                params![host_port, key_type, sha256_fingerprint, now as i64],
            )
            .map_err(map_store_err)?;

        Ok(KnownHostEntry {
            host_port: host_port.to_string(),
            key_type: key_type.to_string(),
            sha256_fingerprint: sha256_fingerprint.to_string(),
            verified_at_ms: now,
        })
    }

    pub fn remove(&self, host_port: &str) -> CairnResult<bool> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        let deleted = guard
            .execute(
                "DELETE FROM ssh_known_hosts WHERE host_port = ?1",
                params![host_port],
            )
            .map_err(map_store_err)?;
        Ok(deleted > 0)
    }

    pub fn list(&self) -> CairnResult<Vec<KnownHostEntry>> {
        let guard = self
            .conn
            .lock()
            .map_err(|_| CairnError::storage("store lock poisoned"))?;
        let mut stmt = guard
            .prepare(
                "SELECT host_port, key_type, sha256_fingerprint, verified_at_ms
                 FROM ssh_known_hosts ORDER BY host_port ASC",
            )
            .map_err(map_store_err)?;
        let entries = stmt
            .query_map([], |r| {
                Ok(KnownHostEntry {
                    host_port: r.get(0)?,
                    key_type: r.get(1)?,
                    sha256_fingerprint: r.get(2)?,
                    verified_at_ms: u64::try_from(r.get::<_, i64>(3)?).unwrap_or(0),
                })
            })
            .map_err(map_store_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_store_err)?;
        Ok(entries)
    }
}
