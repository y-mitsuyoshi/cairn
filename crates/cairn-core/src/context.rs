//! Execution context, environment tags, and timestamp utilities.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Deployment environment classification attached to every connection profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EnvironmentTag {
    #[default]
    Development,
    Staging,
    Production,
}

impl EnvironmentTag {
    pub fn is_production(self) -> bool {
        matches!(self, Self::Production)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Development => "development",
            Self::Staging => "staging",
            Self::Production => "production",
        }
    }
}

/// Per-request execution context propagated through policy, driver, and audit boundaries.
#[derive(Debug, Clone)]
pub struct ExecutionContext {
    pub request_id: Uuid,
    pub profile_id: Uuid,
    pub environment: EnvironmentTag,
    pub read_only: bool,
    pub confirmed_dangerous: bool,
    pub cancel: CancellationToken,
}

impl ExecutionContext {
    pub fn new(profile_id: Uuid, environment: EnvironmentTag, read_only: bool) -> Self {
        Self {
            request_id: Uuid::new_v4(),
            profile_id,
            environment,
            read_only,
            confirmed_dangerous: false,
            cancel: CancellationToken::new(),
        }
    }

    pub fn with_confirmed_dangerous(mut self, confirmed: bool) -> Self {
        self.confirmed_dangerous = confirmed;
        self
    }

    pub fn with_cancellation_token(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }
}

/// Current UNIX timestamp in milliseconds (returns 0 if system clock predates epoch).
pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
