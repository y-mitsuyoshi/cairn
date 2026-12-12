//! Structured error types with built-in credential redaction.

use thiserror::Error;

use crate::secret::Redactor;

/// Convenient result alias for all `cairn` operations.
pub type CairnResult<T> = Result<T, CairnError>;

/// Structured, redacted error hierarchy for `cairn`.
#[derive(Debug, Error)]
pub enum CairnError {
    #[error("authentication failed: {0}")]
    AuthFailed(String),

    #[error("execution denied by policy: {0}")]
    PolicyDenied(String),

    #[error("explicit confirmation required: {0}")]
    ConfirmationRequired(String),

    #[error("read-only mode violation: {0}")]
    ReadOnlyViolation(String),

    #[error("operation cancelled")]
    Cancelled,

    #[error("operation timed out: {0}")]
    Timeout(String),

    #[error("network error: {0}")]
    Network(String),

    #[error("TLS error: {0}")]
    Tls(String),

    #[error("protocol error: {0}")]
    Protocol(String),

    #[error("sidecar plugin crashed: {0}")]
    SidecarCrashed(String),

    #[error("resource not found: {0}")]
    NotFound(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("local storage error: {0}")]
    Storage(String),

    #[error("unsupported operation: {0}")]
    Unsupported(String),

    #[error("I/O error: {0}")]
    Io(String),

    #[error("internal error: {0}")]
    Internal(String),
}

impl CairnError {
    pub fn auth_failed(msg: impl AsRef<str>) -> Self {
        Self::AuthFailed(Redactor::redact(msg.as_ref()))
    }

    pub fn policy_denied(msg: impl AsRef<str>) -> Self {
        Self::PolicyDenied(Redactor::redact(msg.as_ref()))
    }

    pub fn confirmation_required(msg: impl AsRef<str>) -> Self {
        Self::ConfirmationRequired(Redactor::redact(msg.as_ref()))
    }

    pub fn read_only_violation(msg: impl AsRef<str>) -> Self {
        Self::ReadOnlyViolation(Redactor::redact(msg.as_ref()))
    }

    pub fn timeout(msg: impl AsRef<str>) -> Self {
        Self::Timeout(Redactor::redact(msg.as_ref()))
    }

    pub fn network(msg: impl AsRef<str>) -> Self {
        Self::Network(Redactor::redact(msg.as_ref()))
    }

    pub fn tls(msg: impl AsRef<str>) -> Self {
        Self::Tls(Redactor::redact(msg.as_ref()))
    }

    pub fn protocol(msg: impl AsRef<str>) -> Self {
        Self::Protocol(Redactor::redact(msg.as_ref()))
    }

    pub fn sidecar_crashed(msg: impl AsRef<str>) -> Self {
        Self::SidecarCrashed(Redactor::redact(msg.as_ref()))
    }

    pub fn not_found(msg: impl AsRef<str>) -> Self {
        Self::NotFound(Redactor::redact(msg.as_ref()))
    }

    pub fn invalid_input(msg: impl AsRef<str>) -> Self {
        Self::InvalidInput(Redactor::redact(msg.as_ref()))
    }

    pub fn storage(msg: impl AsRef<str>) -> Self {
        Self::Storage(Redactor::redact(msg.as_ref()))
    }

    pub fn unsupported(msg: impl AsRef<str>) -> Self {
        Self::Unsupported(Redactor::redact(msg.as_ref()))
    }

    pub fn io(err: std::io::Error) -> Self {
        Self::Io(Redactor::redact(&err.to_string()))
    }

    pub fn internal(msg: impl AsRef<str>) -> Self {
        Self::Internal(Redactor::redact(msg.as_ref()))
    }

    /// Stable machine-readable error code for IPC and UI handling.
    pub fn code(&self) -> &'static str {
        match self {
            Self::AuthFailed(_) => "AUTH_FAILED",
            Self::PolicyDenied(_) => "POLICY_DENIED",
            Self::ConfirmationRequired(_) => "CONFIRMATION_REQUIRED",
            Self::ReadOnlyViolation(_) => "READ_ONLY_VIOLATION",
            Self::Cancelled => "CANCELLED",
            Self::Timeout(_) => "TIMEOUT",
            Self::Network(_) => "NETWORK",
            Self::Tls(_) => "TLS",
            Self::Protocol(_) => "PROTOCOL",
            Self::SidecarCrashed(_) => "SIDECAR_CRASHED",
            Self::NotFound(_) => "NOT_FOUND",
            Self::InvalidInput(_) => "INVALID_INPUT",
            Self::Storage(_) => "STORAGE",
            Self::Unsupported(_) => "UNSUPPORTED",
            Self::Io(_) => "IO",
            Self::Internal(_) => "INTERNAL",
        }
    }
}

impl From<std::io::Error> for CairnError {
    fn from(value: std::io::Error) -> Self {
        Self::io(value)
    }
}

impl From<arrow_schema::ArrowError> for CairnError {
    fn from(value: arrow_schema::ArrowError) -> Self {
        Self::internal(format!("arrow error: {value}"))
    }
}

impl From<serde_json::Error> for CairnError {
    fn from(value: serde_json::Error) -> Self {
        Self::protocol(format!("json serialization error: {value}"))
    }
}
