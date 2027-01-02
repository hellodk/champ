//! Actionable error card mapping `ChampError` to human-readable recovery hints.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::error::ChampError;
use crate::tui::theme::ThemeTokens;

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

    /// Classify a raw turn/provider error string into a structured `ErrorCardModel`.
    pub fn from_message(provider: &str, message: &str) -> Self {
        let lower = message.to_ascii_lowercase();
        let prov = if provider.trim().is_empty() {
            "provider"
        } else {
            provider
        };
        let err = if lower.contains("401")
            || lower.contains("403")
            || lower.contains("unauthorized")
            || lower.contains("invalid api key")
            || lower.contains("authentication")
        {
            ChampError::provider(prov, message, false, Some(401))
        } else if lower.contains("policy") && (lower.contains("denied") || lower.contains("blocked"))
        {
            ChampError::policy_denied(None, message)
        } else if lower.contains("timed out") || lower.contains("timeout") {
            ChampError::Timeout {
                operation: prov.to_string(),
                elapsed_ms: 0,
            }
        } else if lower.contains("429")
            || lower.contains("500")
            || lower.contains("502")
            || lower.contains("503")
            || lower.contains("529")
            || lower.contains("overloaded")
            || lower.contains("rate limit")
            || lower.contains("connection refused")
            || lower.contains("econnrefused")
            || lower.contains("connect")
        {
            ChampError::provider(prov, message, true, Some(503))
        } else {
            ChampError::provider(prov, message, false, None)
        };
        let mut card = Self::from_error(&err);
        if matches!(err, ChampError::Timeout { .. }) {
            card.summary = crate::security::scrub_secrets_unbounded(message);
        } else {
            card.summary = crate::security::scrub_secrets_unbounded(&card.summary);
        }
        card
    }

    /// Render the structured error card into styled cockpit transcript lines.
    pub fn render_lines(&self, tokens: &ThemeTokens, card_bg: Color) -> Vec<Line<'static>> {
        let mut lines = vec![
            Line::from(vec![
                Span::styled("▎ ", Style::default().fg(tokens.error).bg(card_bg)),
                Span::styled(
                    format!("✖ {}", self.title),
                    Style::default()
                        .fg(tokens.error)
                        .bg(card_bg)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::styled("▎ ", Style::default().fg(tokens.error).bg(card_bg)),
                Span::styled(
                    crate::security::scrub_secrets_unbounded(&self.summary),
                    Style::default().fg(tokens.fg_primary).bg(card_bg),
                ),
            ]),
        ];
        if !self.actions.is_empty() {
            let mut action_spans = vec![Span::styled(
                "▎ ",
                Style::default().fg(tokens.error).bg(card_bg),
            )];
            for (idx, act) in self.actions.iter().enumerate() {
                if idx > 0 {
                    action_spans.push(Span::styled("   ", Style::default().bg(card_bg)));
                }
                action_spans.push(Span::styled(
                    format!(
                        "[{}] {} ({})",
                        act.key_hint.to_ascii_uppercase(),
                        act.label,
                        act.command
                    ),
                    Style::default()
                        .fg(tokens.accent)
                        .bg(card_bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            lines.push(Line::from(action_spans));
        }
        lines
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
