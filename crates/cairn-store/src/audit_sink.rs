//! Default OSS `AuditSink` writing redacted audit events to `cairn-store`.

use async_trait::async_trait;
use cairn_core::{AuditOutcome, AuditSink, CairnResult, RedactedAuditEvent};

use crate::Store;

#[derive(Clone)]
pub struct StoreAuditSink {
    store: Store,
}

impl StoreAuditSink {
    pub fn new(store: Store) -> Self {
        Self { store }
    }
}

#[async_trait]
impl AuditSink for StoreAuditSink {
    async fn record(&self, event: RedactedAuditEvent) -> CairnResult<()> {
        let status = match event.outcome {
            AuditOutcome::Succeeded => "succeeded",
            AuditOutcome::Denied => "denied",
            AuditOutcome::ConfirmationRequired => "confirmation_required",
            AuditOutcome::Cancelled => "cancelled",
            AuditOutcome::Failed => "failed",
        };
        let _ = self.store.history().record(
            event.profile_id,
            event.engine,
            event.environment,
            &event.redacted_command,
            status,
            event.elapsed_ms,
            event.rows_count,
        )?;
        Ok(())
    }
}
