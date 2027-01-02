//! Typed domain error hierarchy for `champ-cli-rs`.
//!
//! Distinguishes expected operational failures, user cancellation, policy denials,
//! and internal programmer bugs so retries, exit codes, and user-facing messages
//! remain consistent across CLI, TUI, RPC, and HTTP server surfaces.

use thiserror::Error;

/// High-level classification for error handling, logging, and recovery policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCategory {
    /// Expected runtime failure (network, provider rate limit, invalid user input).
    Operational,
    /// User or parent-scope cooperative cancellation.
    Cancelled,
    /// Blocked by explicit security policy, allowlist, or approval denial.
    PolicyDenied,
    /// Unexpected invariant violation or internal state corruption.
    InternalBug,
}

/// Canonical error type across Champ CLI subsystems.
#[derive(Debug, Error)]
pub enum ChampError {
    #[error("provider '{provider}' error: {message}")]
    Provider {
        provider: String,
        message: String,
        retryable: bool,
        status_code: Option<u16>,
    },

    #[error("tool '{tool}' failed: {message}")]
    Tool {
        tool: String,
        message: String,
        retryable: bool,
    },

    #[error("session error: {message}")]
    Session { message: String },

    #[error("policy denied: {message}")]
    PolicyDenied {
        rule: Option<String>,
        message: String,
    },

    #[error("mcp server '{server}' error: {message}")]
    Mcp { server: String, message: String },

    #[error("lsp server '{server}' error: {message}")]
    Lsp { server: String, message: String },

    #[error("configuration error: {message}")]
    Config { message: String },

    #[error("invalid input for '{field}': {message}")]
    Validation { field: String, message: String },

    #[error("operation cancelled")]
    Cancelled,

    #[error("operation '{operation}' timed out after {elapsed_ms}ms")]
    Timeout { operation: String, elapsed_ms: u64 },

    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },

    #[error("internal error: {message}")]
    Internal { message: String },
}

pub type ChampResult<T> = Result<T, ChampError>;

impl ChampError {
    pub fn provider(
        provider: impl Into<String>,
        message: impl Into<String>,
        retryable: bool,
        status_code: Option<u16>,
    ) -> Self {
        Self::Provider {
            provider: provider.into(),
            message: message.into(),
            retryable,
            status_code,
        }
    }

    pub fn tool(tool: impl Into<String>, message: impl Into<String>, retryable: bool) -> Self {
        Self::Tool {
            tool: tool.into(),
            message: message.into(),
            retryable,
        }
    }

    pub fn session(message: impl Into<String>) -> Self {
        Self::Session {
            message: message.into(),
        }
    }

    pub fn policy_denied(rule: Option<String>, message: impl Into<String>) -> Self {
        Self::PolicyDenied {
            rule,
            message: message.into(),
        }
    }

    pub fn mcp(server: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Mcp {
            server: server.into(),
            message: message.into(),
        }
    }

    pub fn lsp(server: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Lsp {
            server: server.into(),
            message: message.into(),
        }
    }

    pub fn config(message: impl Into<String>) -> Self {
        Self::Config {
            message: message.into(),
        }
    }

    pub fn validation(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Validation {
            field: field.into(),
            message: message.into(),
        }
    }

    /// Classify a legacy string error into the most specific [`ChampError`] variant.
    pub fn from_message(message: impl Into<String>) -> Self {
        let msg = message.into();
        let lower = msg.to_ascii_lowercase();
        if lower.contains("cancelled") || lower.contains("canceled") || lower.contains("interrupted")
        {
            return Self::Cancelled;
        }
        if lower.contains("timed out")
            || lower.contains("timeout")
            || lower.contains("wall-clock")
            || lower.contains("deadline exceeded")
        {
            return Self::Timeout {
                operation: msg,
                elapsed_ms: 0,
            };
        }
        if lower.contains("blocked by policy")
            || lower.contains("policy denied")
            || lower.contains("denied by policy")
            || lower.contains("permission denied")
            || lower.contains("read-only mode")
        {
            return Self::PolicyDenied {
                rule: None,
                message: msg,
            };
        }
        if lower.contains("invalid config")
            || lower.contains("unknown endpoint")
            || lower.contains("invalid flag")
            || lower.contains("invalid session id")
            || lower.contains("cannot be combined with")
        {
            return Self::Validation {
                field: "request".into(),
                message: msg,
            };
        }
        Self::Session { message: msg }
    }

    /// Structured machine-readable error code for JSON-RPC and HTTP responses.
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::Provider { .. } => "PROVIDER_ERROR",
            Self::Tool { .. } => "TOOL_ERROR",
            Self::Session { .. } => "SESSION_ERROR",
            Self::PolicyDenied { .. } => "POLICY_DENIED",
            Self::Mcp { .. } => "MCP_ERROR",
            Self::Lsp { .. } => "LSP_ERROR",
            Self::Config { .. } => "CONFIG_ERROR",
            Self::Validation { .. } => "INVALID_INPUT",
            Self::Cancelled => "CANCELLED",
            Self::Timeout { .. } => "TIMEOUT",
            Self::Io { .. } => "IO_ERROR",
            Self::Internal { .. } => "INTERNAL_ERROR",
        }
    }

    pub fn timeout(operation: impl Into<String>, elapsed_ms: u64) -> Self {
        Self::Timeout {
            operation: operation.into(),
            elapsed_ms,
        }
    }

    pub fn io(context: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            source,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal {
            message: message.into(),
        }
    }

    /// Classify the error for observability, retry decisions, and UI presentation.
    pub fn category(&self) -> ErrorCategory {
        match self {
            Self::Cancelled => ErrorCategory::Cancelled,
            Self::PolicyDenied { .. } => ErrorCategory::PolicyDenied,
            Self::Internal { .. } => ErrorCategory::InternalBug,
            Self::Provider { .. }
            | Self::Tool { .. }
            | Self::Session { .. }
            | Self::Mcp { .. }
            | Self::Lsp { .. }
            | Self::Config { .. }
            | Self::Validation { .. }
            | Self::Timeout { .. }
            | Self::Io { .. } => ErrorCategory::Operational,
        }
    }

    /// Whether an automated retry or provider failover is safe to attempt.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Provider { retryable, .. } | Self::Tool { retryable, .. } => *retryable,
            Self::Timeout { .. } => true,
            Self::Io { source, .. } => matches!(
                source.kind(),
                std::io::ErrorKind::Interrupted
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::WouldBlock
            ),
            _ => false,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }

    /// Deterministic process exit code aligned with POSIX / CLI conventions.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Cancelled => 130,
            Self::Validation { .. } | Self::Config { .. } => 2,
            Self::PolicyDenied { .. } => 3,
            Self::Timeout { .. } => 124,
            _ => 1,
        }
    }

    /// User-safe error description suitable for TUI cards and HTTP responses.
    /// Internal bugs never leak raw internal details to clients.
    pub fn user_message(&self) -> String {
        match self {
            Self::Internal { .. } => {
                "An unexpected internal error occurred. Check `champ logs` for diagnostics.".into()
            }
            Self::PolicyDenied {
                rule: Some(rule),
                message,
            } => format!("Blocked by policy ({rule}): {message}"),
            other => other.to_string(),
        }
    }
}

impl From<ChampError> for String {
    fn from(err: ChampError) -> Self {
        err.to_string()
    }
}

impl From<std::io::Error> for ChampError {
    fn from(source: std::io::Error) -> Self {
        Self::Io {
            context: "I/O error".into(),
            source,
        }
    }
}

impl From<serde_json::Error> for ChampError {
    fn from(err: serde_json::Error) -> Self {
        Self::Validation {
            field: "json".into(),
            message: err.to_string(),
        }
    }
}

/// Map a runtime error message onto deterministic POSIX CLI exit codes aligned with
/// `ChampError::exit_code()`:
/// - `130`: cancelled / interrupted
/// - `124`: timed out / wall-clock budget exceeded
/// - `3`: policy denied / blocked by policy
/// - `2`: invalid usage / configuration / unknown endpoint
/// - `1`: general operational failure
pub fn exit_code_for_error_message(msg: &str) -> i32 {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("cancelled") || lower.contains("canceled") || lower.contains("interrupted") {
        return ChampError::Cancelled.exit_code();
    }
    if lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("wall-clock")
        || lower.contains("deadline exceeded")
    {
        return ChampError::timeout("", 0).exit_code();
    }
    if lower.contains("blocked by policy")
        || lower.contains("policy denied")
        || lower.contains("denied by policy")
        || lower.contains("permission denied")
        || lower.contains("read-only mode")
    {
        return ChampError::PolicyDenied {
            rule: None,
            message: String::new(),
        }
        .exit_code();
    }
    if lower.contains("invalid config")
        || lower.contains("unknown endpoint")
        || lower.contains("invalid flag")
        || lower.contains("invalid session id")
        || lower.contains("cannot be combined with")
    {
        return ChampError::Validation {
            field: String::new(),
            message: String::new(),
        }
        .exit_code();
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_categories_and_exit_codes() {
        assert_eq!(ChampError::Cancelled.category(), ErrorCategory::Cancelled);
        assert_eq!(ChampError::Cancelled.exit_code(), 130);
        assert!(ChampError::Cancelled.is_cancelled());

        let denied = ChampError::policy_denied(Some("deny-shell".into()), "shell disabled");
        assert_eq!(denied.category(), ErrorCategory::PolicyDenied);
        assert_eq!(denied.exit_code(), 3);
        assert_eq!(
            denied.user_message(),
            "Blocked by policy (deny-shell): shell disabled"
        );

        let validation = ChampError::validation("session_id", "contains path separator");
        assert_eq!(validation.category(), ErrorCategory::Operational);
        assert_eq!(validation.exit_code(), 2);

        let timeout = ChampError::timeout("llm_stream", 120_000);
        assert!(timeout.is_retryable());
        assert_eq!(timeout.exit_code(), 124);
    }

    #[test]
    fn internal_bug_hides_raw_details_from_user_message() {
        let err = ChampError::internal("invariant failed at ptr=0xdeadbeef");
        assert_eq!(err.category(), ErrorCategory::InternalBug);
        assert!(!err.is_retryable());
        let msg = err.user_message();
        assert!(!msg.contains("0xdeadbeef"));
        assert!(msg.contains("champ logs"));
    }

    #[test]
    fn provider_retryability_respects_flag() {
        let rate_limited = ChampError::provider("anthropic", "429 rate limit", true, Some(429));
        assert!(rate_limited.is_retryable());

        let bad_auth = ChampError::provider("openai", "401 invalid key", false, Some(401));
        assert!(!bad_auth.is_retryable());
    }

    #[test]
    fn exit_code_for_error_message_maps_posix_codes() {
        assert_eq!(exit_code_for_error_message("turn cancelled by user"), 130);
        assert_eq!(
            exit_code_for_error_message("command timed out after 120s"),
            124
        );
        assert_eq!(
            exit_code_for_error_message("blocked by policy: write_file"),
            3
        );
        assert_eq!(exit_code_for_error_message("unknown endpoint \"foo\""), 2);
        assert_eq!(exit_code_for_error_message("unexpected network failure"), 1);
    }
}
