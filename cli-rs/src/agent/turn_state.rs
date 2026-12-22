//! Explicit agent turn state machine and per-tool execution records.
//!
//! Replaces ad-hoc boolean flags with deterministic phase transitions so
//! interrupted turns can be persisted, inspected, and safely recovered.

use serde::{Deserialize, Serialize};

/// Discrete lifecycle phase of a single agent turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnPhase {
    PreparingContext,
    StreamingModel { attempt: u8 },
    ValidatingToolCalls,
    AwaitingApproval { pending_ids: Vec<String> },
    ExecutingTools { batch_id: String },
    CompactingContext,
    Completed,
    Cancelled,
    Failed { reason: String },
}

impl TurnPhase {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Cancelled | Self::Failed { .. }
        )
    }

    pub fn as_status_label(&self) -> &'static str {
        match self {
            Self::PreparingContext => "preparing",
            Self::StreamingModel { .. } => "streaming",
            Self::ValidatingToolCalls => "validating",
            Self::AwaitingApproval { .. } => "awaiting_approval",
            Self::ExecutingTools { .. } => "executing_tools",
            Self::CompactingContext => "compacting",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed { .. } => "failed",
        }
    }
}

/// Execution status for a single tool call within a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl ToolCallStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

/// Persistent audit/recovery snapshot for an individual tool invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecutionRecord {
    pub call_id: String,
    pub turn_id: String,
    pub tool_name: String,
    pub args_json: String,
    pub status: ToolCallStatus,
    pub output_summary: Option<String>,
    pub duration_ms: Option<u64>,
}

/// Tracks the current phase of an active turn and enforces valid transitions.
#[derive(Debug, Clone)]
pub struct TurnStateMachine {
    turn_id: String,
    phase: TurnPhase,
    iteration: u32,
}

impl TurnStateMachine {
    pub fn new(turn_id: impl Into<String>) -> Self {
        Self {
            turn_id: turn_id.into(),
            phase: TurnPhase::PreparingContext,
            iteration: 0,
        }
    }

    pub fn turn_id(&self) -> &str {
        &self.turn_id
    }

    pub fn phase(&self) -> &TurnPhase {
        &self.phase
    }

    pub fn iteration(&self) -> u32 {
        self.iteration
    }

    /// Returns whether transitioning from the current phase to `next` is permitted
    /// by the turn lifecycle state machine.
    pub fn can_transition_to(&self, next: &TurnPhase) -> bool {
        if self.phase.is_terminal() {
            return false;
        }
        if matches!(next, TurnPhase::Cancelled | TurnPhase::Failed { .. }) {
            return true;
        }
        matches!(
            (&self.phase, next),
            (
                TurnPhase::PreparingContext,
                TurnPhase::CompactingContext | TurnPhase::StreamingModel { .. },
            ) | (
                TurnPhase::CompactingContext,
                TurnPhase::StreamingModel { .. } | TurnPhase::CompactingContext,
            ) | (
                TurnPhase::StreamingModel { .. },
                TurnPhase::ValidatingToolCalls
                    | TurnPhase::ExecutingTools { .. }
                    | TurnPhase::CompactingContext
                    | TurnPhase::StreamingModel { .. }
                    | TurnPhase::Completed,
            ) | (
                TurnPhase::ValidatingToolCalls,
                TurnPhase::AwaitingApproval { .. }
                    | TurnPhase::ExecutingTools { .. }
                    | TurnPhase::CompactingContext
                    | TurnPhase::StreamingModel { .. },
            ) | (
                TurnPhase::AwaitingApproval { .. },
                TurnPhase::ExecutingTools { .. } | TurnPhase::CompactingContext,
            ) | (
                TurnPhase::ExecutingTools { .. },
                TurnPhase::CompactingContext
                    | TurnPhase::StreamingModel { .. }
                    | TurnPhase::Completed,
            )
        )
    }

    /// Advance to the next phase. Enforces valid lifecycle transitions and
    /// prevents leaving terminal states.
    pub fn transition(&mut self, next: TurnPhase) -> Result<(), String> {
        if self.phase.is_terminal() {
            return Err(format!(
                "cannot transition turn '{}' from terminal phase '{}'",
                self.turn_id,
                self.phase.as_status_label()
            ));
        }
        if !self.can_transition_to(&next) {
            return Err(format!(
                "invalid transition for turn '{}' from '{}' to '{}'",
                self.turn_id,
                self.phase.as_status_label(),
                next.as_status_label()
            ));
        }
        if matches!(next, TurnPhase::StreamingModel { .. }) {
            self.iteration = self.iteration.saturating_add(1);
        }
        self.phase = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_terminal_phase_immutability() {
        let mut sm = TurnStateMachine::new("turn-1");
        assert_eq!(sm.phase(), &TurnPhase::PreparingContext);

        sm.transition(TurnPhase::StreamingModel { attempt: 1 })
            .unwrap();
        assert_eq!(sm.iteration(), 1);

        sm.transition(TurnPhase::ExecutingTools {
            batch_id: "b1".into(),
        })
        .unwrap();
        sm.transition(TurnPhase::Completed).unwrap();
        assert!(sm.phase().is_terminal());

        let err = sm
            .transition(TurnPhase::StreamingModel { attempt: 2 })
            .unwrap_err();
        assert!(err.contains("terminal phase"));
    }

    #[test]
    fn tool_call_status_distinguishes_terminal_states() {
        assert!(!ToolCallStatus::Pending.is_terminal());
        assert!(!ToolCallStatus::Running.is_terminal());
        assert!(ToolCallStatus::Succeeded.is_terminal());
        assert!(ToolCallStatus::Failed.is_terminal());
        assert!(ToolCallStatus::Cancelled.is_terminal());
    }

    #[test]
    fn enforces_valid_lifecycle_transitions_and_rejects_invalid_jumps() {
        let mut sm = TurnStateMachine::new("turn-2");
        assert!(sm.transition(TurnPhase::Completed).is_err());
        assert!(sm
            .transition(TurnPhase::ExecutingTools {
                batch_id: "b0".into()
            })
            .is_err());

        sm.transition(TurnPhase::CompactingContext).unwrap();
        sm.transition(TurnPhase::StreamingModel { attempt: 1 })
            .unwrap();
        sm.transition(TurnPhase::ValidatingToolCalls).unwrap();
        assert!(sm.transition(TurnPhase::Completed).is_err());

        sm.transition(TurnPhase::AwaitingApproval {
            pending_ids: vec!["call_1".into()],
        })
        .unwrap();
        sm.transition(TurnPhase::ExecutingTools {
            batch_id: "iter-0".into(),
        })
        .unwrap();
        sm.transition(TurnPhase::CompactingContext).unwrap();
        sm.transition(TurnPhase::StreamingModel { attempt: 1 })
            .unwrap();
        sm.transition(TurnPhase::Completed).unwrap();
        assert_eq!(sm.iteration(), 2);
        assert!(sm.phase().is_terminal());
    }
}
