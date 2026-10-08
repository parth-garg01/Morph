//! What can go wrong in a use case, separated by what the caller should do.

use morph_engine::EngineError;
use morph_types::RunResult;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ServiceError {
    /// A bad request: report it, do not retry.
    #[error("{0}")]
    Invalid(String),
    /// The command could not launch at all. Never an application failure: a
    /// bad cwd would otherwise fail every trial and yield a confident verdict
    /// from zero real executions.
    #[error("{0}")]
    Setup(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Cancelled(String),
    #[error("{0}")]
    Unavailable(String),
}

impl From<EngineError> for ServiceError {
    fn from(e: EngineError) -> Self {
        match e {
            EngineError::Cancelled => ServiceError::Cancelled("cancelled".into()),
            EngineError::InvalidTrial { .. } => ServiceError::Setup(e.to_string()),
            EngineError::Input(m) => ServiceError::Invalid(m),
        }
    }
}

pub type Result<T> = std::result::Result<T, ServiceError>;

pub const SETUP_ERROR_TYPES: [&str; 3] = ["FileNotFoundError", "PermissionError", "NotADirectoryError"];

/// True when the process never ran (as opposed to ran and failed).
pub fn is_setup_error(r: &RunResult) -> bool {
    if r.passed {
        return false;
    }
    if r.invalid
        || r.error_type
            .as_deref()
            .is_some_and(|t| SETUP_ERROR_TYPES.contains(&t))
    {
        return true;
    }
    matches!(r.exit_code, 126 | 127) && (r.error_type.is_none() || r.stdout.is_empty())
}

/// `setup error: <hint> (cwd: ...): '<command>': <reason>`.
pub fn setup_error_message(r: &RunResult, command: &str, cwd: Option<&str>) -> String {
    let wherein = cwd.map(|c| format!(" (cwd: {c})")).unwrap_or_default();
    let reason = r
        .invalid_reason
        .clone()
        .or_else(|| r.error_message.clone())
        .or_else(|| Some(r.stderr.trim().to_string()).filter(|s| !s.is_empty()))
        .or_else(|| r.error_type.clone())
        .unwrap_or_else(|| "unknown reason".into());
    let hint = if r.exit_code == 127 || r.error_type.as_deref() == Some("FileNotFoundError") {
        "command or working directory not found"
    } else if r.exit_code == 126 || r.error_type.as_deref() == Some("PermissionError") {
        "command is not executable"
    } else {
        "could not launch"
    };
    format!("setup error: {hint}{wherein}: '{command}': {reason}")
}
