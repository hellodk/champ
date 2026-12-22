//! Actionable error card mapping `ChampError` to human-readable recovery hints.

use crate::error::ChampError;

/// Single 1-keystroke recovery hint shown alongside an error in the TUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryAction {
    pub key_hint: &'static str,
    pub label: &'static str,
    pub command: &'static str,
}

/// Structured error presentation for TUI cards and CLI diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorCardModel {
    pub title: String,
    pub summary: String,
    pub actions: Vec<RecoveryAction>,
}

impl ErrorCardModel {
    pub fn from_error(err: &ChampError) -> Self {
        match err {
            ChampError::Provider {
                provider,
                status_code: Some(401 | 403),
                ..
            } => Self {
                title: format!("Authentication failed ({provider})"),
                summary: err.user_message(),
                actions: vec![
                    RecoveryAction {
                        key_hint: "e",
                        label: "Configure Endpoint",
                        command: "/endpoints",
                    },
                    RecoveryAction {
                        key_hint: "m",
                        label: "Switch Model",
                        command: "/model",
                    },
                ],
            },
            ChampError::Provider {
                provider,
                retryable: true,
                ..
            } => Self {
                title: format!("Temporary provider issue ({provider})"),
                summary: err.user_message(),
                actions: vec![
                    RecoveryAction {
                        key_hint: "r",
                        label: "Retry Turn",
                        command: "/retry",
                    },
                    RecoveryAction {
                        key_hint: "m",
                        label: "Switch Model",
                        command: "/model",
                    },
                ],
            },
            ChampError::PolicyDenied { .. } => Self {
                title: "Action blocked by policy".into(),
                summary: err.user_message(),
                actions: vec![RecoveryAction {
                    key_hint: "p",
                    label: "Inspect Policy",
                    command: "/policy",
                }],
            },
            ChampError::Timeout { .. } => Self {
                title: "Operation timed out".into(),
                summary: err.user_message(),
                actions: vec![
                    RecoveryAction {
                        key_hint: "r",
                        label: "Retry",
                        command: "/retry",
                    },
                    RecoveryAction {
                        key_hint: "d",
                        label: "Run Doctor",
                        command: "/doctor",
                    },
                ],
            },
            _ => Self {
                title: "Error".into(),
                summary: err.user_message(),
                actions: vec![RecoveryAction {
                    key_hint: "d",
                    label: "Run Doctor",
                    command: "/doctor",
                }],
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_auth_and_policy_errors_to_targeted_recovery_actions() {
        let auth = ChampError::provider("anthropic", "invalid api key", false, Some(401));
        let card = ErrorCardModel::from_error(&auth);
        assert!(card.title.contains("Authentication failed"));
        assert_eq!(card.actions[0].command, "/endpoints");

        let denied = ChampError::policy_denied(Some("no-shell".into()), "shell blocked");
        let pcard = ErrorCardModel::from_error(&denied);
        assert_eq!(pcard.actions[0].command, "/policy");
    }
}
