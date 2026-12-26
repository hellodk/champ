//! Explicit run budgets, remaining-budget propagation for nested runs, and
//! unambiguous stop-reason reporting across parent and delegated agent executions.

use std::fmt;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::wall_clock;

/// Which budget dimension was exhausted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetLimitKind {
    Turns,
    ToolCalls,
    ElapsedTime,
    Tokens,
}

impl BudgetLimitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Turns => "turns",
            Self::ToolCalls => "tool_calls",
            Self::ElapsedTime => "elapsed_time",
            Self::Tokens => "tokens",
        }
    }
}

/// Canonical reason an agent turn or delegated run stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum StopReason {
    Completed,
    UserCancelled,
    PolicyDenied {
        detail: String,
    },
    Timeout {
        elapsed_secs: u64,
        limit_secs: u64,
    },
    BudgetExhausted {
        limit_kind: BudgetLimitKind,
        used: u64,
        limit: u64,
    },
    ProviderFailure {
        detail: String,
    },
    Failed {
        detail: String,
    },
}

impl StopReason {
    /// Short machine-readable status label compatible with existing loop statuses.
    pub fn as_status_str(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::UserCancelled => "cancelled",
            Self::PolicyDenied { .. } => "policy_denied",
            Self::Timeout { .. } => "timeout",
            Self::BudgetExhausted { .. } => "budget_exhausted",
            Self::ProviderFailure { .. } => "provider_failure",
            Self::Failed { .. } => "failed",
        }
    }

    pub fn is_success(&self) -> bool {
        matches!(self, Self::Completed)
    }

    /// Human-readable label suitable for TUI status bars and structured logs.
    pub fn display_label(&self) -> String {
        match self {
            Self::Completed => "completed".to_string(),
            Self::UserCancelled => "cancelled by user".to_string(),
            Self::PolicyDenied { detail } => format!("policy denied: {detail}"),
            Self::Timeout {
                elapsed_secs,
                limit_secs,
            } => format!("timeout ({elapsed_secs}s / {limit_secs}s limit)"),
            Self::BudgetExhausted {
                limit_kind,
                used,
                limit,
            } => format!(
                "budget exhausted ({}: {used}/{limit})",
                limit_kind.as_str()
            ),
            Self::ProviderFailure { detail } => format!("provider failure: {detail}"),
            Self::Failed { detail } => format!("failed: {detail}"),
        }
    }

    /// Map a legacy loop status string and cancellation flag into a [`StopReason`].
    pub fn from_loop_status(status: &str, cancelled: bool, detail: Option<&str>) -> Self {
        if cancelled || status == "cancelled" {
            return Self::UserCancelled;
        }
        match status {
            "completed" | "done" | "ok" => Self::Completed,
            "budget_exhausted" => Self::BudgetExhausted {
                limit_kind: BudgetLimitKind::ElapsedTime,
                used: 0,
                limit: 0,
            },
            "timeout" | "timed_out" => Self::Timeout {
                elapsed_secs: 0,
                limit_secs: 0,
            },
            "policy_denied" => Self::PolicyDenied {
                detail: detail.unwrap_or("denied by policy").to_string(),
            },
            "provider_failure" => Self::ProviderFailure {
                detail: detail.unwrap_or("provider error").to_string(),
            },
            "failed" | "error" => Self::Failed {
                detail: detail.unwrap_or("execution failed").to_string(),
            },
            other => Self::Failed {
                detail: detail.unwrap_or(other).to_string(),
            },
        }
    }
}

impl fmt::Display for StopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display_label())
    }
}

/// Configurable execution limits applied consistently to parent and delegated runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunBudget {
    pub max_turns: Option<u32>,
    pub max_tool_calls: Option<u32>,
    pub max_elapsed_secs: Option<u64>,
    pub max_tokens: Option<u64>,
}

impl Default for RunBudget {
    fn default() -> Self {
        Self::from_env()
    }
}

impl RunBudget {
    /// Budget with no explicit caps (useful only for tests where one dimension is isolated).
    pub fn unlimited() -> Self {
        Self {
            max_turns: None,
            max_tool_calls: None,
            max_elapsed_secs: None,
            max_tokens: None,
        }
    }

    /// Build a budget from environment variables with safe defaults matching `wall_clock.rs`.
    pub fn from_env() -> Self {
        let max_turns = std::env::var("CHAMP_MAX_TURNS")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&n| n > 0);
        let max_tool_calls = std::env::var("CHAMP_MAX_TOOL_CALLS")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&n| n > 0);
        let max_tokens = std::env::var("CHAMP_MAX_TOKENS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|&n| n > 0);
        let max_elapsed_secs = Some(wall_clock::turn_wall_clock_budget().as_secs());
        Self {
            max_turns,
            max_tool_calls,
            max_elapsed_secs,
            max_tokens,
        }
    }

    /// Compute the effective budget for a turn with an explicit `max_iter` cap.
    pub fn clamped_to_turns(&self, max_iter: u32) -> Self {
        let max_turns = Some(match self.max_turns {
            Some(existing) => existing.min(max_iter),
            None => max_iter,
        });
        Self {
            max_turns,
            ..self.clone()
        }
    }

    /// Derive a child budget that can NEVER exceed the parent's remaining budget.
    pub fn child_budget(&self, parent_used: &BudgetUsage, requested: &RunBudget) -> RunBudget {
        fn clamp_u32(
            parent_limit: Option<u32>,
            used: u32,
            child_req: Option<u32>,
        ) -> Option<u32> {
            let parent_rem = parent_limit.map(|lim| lim.saturating_sub(used));
            match (parent_rem, child_req) {
                (Some(rem), Some(req)) => Some(rem.min(req)),
                (Some(rem), None) => Some(rem),
                (None, req) => req,
            }
        }
        fn clamp_u64(
            parent_limit: Option<u64>,
            used: u64,
            child_req: Option<u64>,
        ) -> Option<u64> {
            let parent_rem = parent_limit.map(|lim| lim.saturating_sub(used));
            match (parent_rem, child_req) {
                (Some(rem), Some(req)) => Some(rem.min(req)),
                (Some(rem), None) => Some(rem),
                (None, req) => req,
            }
        }

        let elapsed_secs = parent_used.elapsed_ms / 1000;
        let used_tokens = parent_used.tokens.unwrap_or(0);
        Self {
            max_turns: clamp_u32(self.max_turns, parent_used.turns, requested.max_turns),
            max_tool_calls: clamp_u32(
                self.max_tool_calls,
                parent_used.tool_calls,
                requested.max_tool_calls,
            ),
            max_elapsed_secs: clamp_u64(
                self.max_elapsed_secs,
                elapsed_secs,
                requested.max_elapsed_secs,
            ),
            max_tokens: clamp_u64(self.max_tokens, used_tokens, requested.max_tokens),
        }
    }

    pub fn max_elapsed(&self) -> Option<Duration> {
        self.max_elapsed_secs.map(Duration::from_secs)
    }
}

/// Snapshot of budget consumption recorded for a run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetUsage {
    pub turns: u32,
    pub tool_calls: u32,
    pub elapsed_ms: u64,
    pub tokens: Option<u64>,
}

/// Runtime tracker enforcing [`RunBudget`] limits for a single turn or delegated run.
#[derive(Debug, Clone)]
pub struct BudgetTracker {
    budget: RunBudget,
    started_at: Instant,
    turns: u32,
    tool_calls: u32,
    tokens: Option<u64>,
}

impl BudgetTracker {
    pub fn new(budget: RunBudget) -> Self {
        Self {
            budget,
            started_at: Instant::now(),
            turns: 0,
            tool_calls: 0,
            tokens: None,
        }
    }

    #[cfg(test)]
    pub fn with_started_at(budget: RunBudget, started_at: Instant) -> Self {
        Self {
            budget,
            started_at,
            turns: 0,
            tool_calls: 0,
            tokens: None,
        }
    }

    pub fn budget(&self) -> &RunBudget {
        &self.budget
    }

    pub fn record_turn(&mut self) {
        self.turns = self.turns.saturating_add(1);
    }

    pub fn record_tool_call(&mut self) {
        self.tool_calls = self.tool_calls.saturating_add(1);
    }

    pub fn record_tokens(&mut self, delta: u64) {
        self.tokens = Some(self.tokens.unwrap_or(0).saturating_add(delta));
    }

    pub fn merge_child_usage(&mut self, child: &BudgetUsage) {
        self.tool_calls = self.tool_calls.saturating_add(child.tool_calls);
        if let Some(child_tokens) = child.tokens {
            self.tokens = Some(self.tokens.unwrap_or(0).saturating_add(child_tokens));
        }
    }

    pub fn usage(&self) -> BudgetUsage {
        BudgetUsage {
            turns: self.turns,
            tool_calls: self.tool_calls,
            elapsed_ms: self.started_at.elapsed().as_millis() as u64,
            tokens: self.tokens,
        }
    }

    /// Derive a [`BudgetTracker`] for a child run capped to the remaining parent budget.
    pub fn child_tracker(&self, requested: &RunBudget) -> BudgetTracker {
        let child_budget = self.budget.child_budget(&self.usage(), requested);
        BudgetTracker::new(child_budget)
    }

    /// Return a [`StopReason`] if any configured limit has been reached or exceeded.
    /// Exact-limit (`used >= limit`) stops execution deterministically.
    pub fn check(&self) -> Option<StopReason> {
        if let Some(limit) = self.budget.max_elapsed_secs {
            let elapsed = self.started_at.elapsed().as_secs();
            if elapsed >= limit {
                return Some(StopReason::Timeout {
                    elapsed_secs: elapsed,
                    limit_secs: limit,
                });
            }
        }
        if let Some(limit) = self.budget.max_turns {
            if self.turns >= limit {
                return Some(StopReason::BudgetExhausted {
                    limit_kind: BudgetLimitKind::Turns,
                    used: u64::from(self.turns),
                    limit: u64::from(limit),
                });
            }
        }
        if let Some(limit) = self.budget.max_tool_calls {
            if self.tool_calls >= limit {
                return Some(StopReason::BudgetExhausted {
                    limit_kind: BudgetLimitKind::ToolCalls,
                    used: u64::from(self.tool_calls),
                    limit: u64::from(limit),
                });
            }
        }
        if let Some(limit) = self.budget.max_tokens {
            if let Some(used) = self.tokens {
                if used >= limit {
                    return Some(StopReason::BudgetExhausted {
                        limit_kind: BudgetLimitKind::Tokens,
                        used,
                        limit,
                    });
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_budget_boundary_just_below_exact_and_over() {
        let budget = RunBudget {
            max_turns: Some(3),
            max_tool_calls: None,
            max_elapsed_secs: None,
            max_tokens: None,
        };
        let mut tracker = BudgetTracker::new(budget);
        tracker.record_turn();
        tracker.record_turn();
        assert_eq!(tracker.check(), None, "just below limit must continue");

        tracker.record_turn();
        assert_eq!(
            tracker.check(),
            Some(StopReason::BudgetExhausted {
                limit_kind: BudgetLimitKind::Turns,
                used: 3,
                limit: 3,
            }),
            "exact limit must stop"
        );

        tracker.record_turn();
        assert_eq!(
            tracker.check(),
            Some(StopReason::BudgetExhausted {
                limit_kind: BudgetLimitKind::Turns,
                used: 4,
                limit: 3,
            }),
            "over limit must stop"
        );
    }

    #[test]
    fn tool_call_and_token_boundaries_stop_at_exact_limit() {
        let budget = RunBudget {
            max_turns: None,
            max_tool_calls: Some(2),
            max_elapsed_secs: None,
            max_tokens: Some(100),
        };
        let mut tracker = BudgetTracker::new(budget);
        tracker.record_tool_call();
        tracker.record_tokens(99);
        assert_eq!(tracker.check(), None);

        tracker.record_tokens(1);
        assert_eq!(
            tracker.check(),
            Some(StopReason::BudgetExhausted {
                limit_kind: BudgetLimitKind::Tokens,
                used: 100,
                limit: 100,
            })
        );

        let mut tool_tracker = BudgetTracker::new(RunBudget {
            max_turns: None,
            max_tool_calls: Some(2),
            max_elapsed_secs: None,
            max_tokens: None,
        });
        tool_tracker.record_tool_call();
        assert_eq!(tool_tracker.check(), None);
        tool_tracker.record_tool_call();
        assert_eq!(
            tool_tracker.check(),
            Some(StopReason::BudgetExhausted {
                limit_kind: BudgetLimitKind::ToolCalls,
                used: 2,
                limit: 2,
            })
        );
    }

    #[test]
    fn elapsed_timeout_boundary_distinguishes_timeout_from_budget_exhausted() {
        let budget = RunBudget {
            max_turns: None,
            max_tool_calls: None,
            max_elapsed_secs: Some(10),
            max_tokens: None,
        };
        let just_below = BudgetTracker::with_started_at(
            budget.clone(),
            Instant::now() - Duration::from_secs(9),
        );
        assert_eq!(just_below.check(), None);

        let at_limit =
            BudgetTracker::with_started_at(budget, Instant::now() - Duration::from_secs(10));
        match at_limit.check() {
            Some(StopReason::Timeout {
                elapsed_secs,
                limit_secs,
            }) => {
                assert!(elapsed_secs >= 10);
                assert_eq!(limit_secs, 10);
            }
            other => panic!("expected Timeout, got {other:?}"),
        }
    }

    #[test]
    fn child_budget_cannot_exceed_remaining_parent_budget() {
        let parent = RunBudget {
            max_turns: Some(5),
            max_tool_calls: Some(10),
            max_elapsed_secs: Some(60),
            max_tokens: Some(1000),
        };
        let used = BudgetUsage {
            turns: 3,
            tool_calls: 8,
            elapsed_ms: 45_000,
            tokens: Some(900),
        };
        let child_requested = RunBudget {
            max_turns: Some(10),
            max_tool_calls: Some(5),
            max_elapsed_secs: Some(120),
            max_tokens: Some(500),
        };
        let effective = parent.child_budget(&used, &child_requested);
        assert_eq!(effective.max_turns, Some(2));
        assert_eq!(effective.max_tool_calls, Some(2));
        assert_eq!(effective.max_elapsed_secs, Some(15));
        assert_eq!(effective.max_tokens, Some(100));
    }

    #[test]
    fn child_budget_respects_tighter_child_request() {
        let parent = RunBudget {
            max_turns: Some(20),
            max_tool_calls: Some(50),
            max_elapsed_secs: Some(300),
            max_tokens: Some(5000),
        };
        let used = BudgetUsage {
            turns: 2,
            tool_calls: 3,
            elapsed_ms: 10_000,
            tokens: Some(200),
        };
        let child_requested = RunBudget {
            max_turns: Some(4),
            max_tool_calls: Some(6),
            max_elapsed_secs: Some(30),
            max_tokens: Some(400),
        };
        let effective = parent.child_budget(&used, &child_requested);
        assert_eq!(effective.max_turns, Some(4));
        assert_eq!(effective.max_tool_calls, Some(6));
        assert_eq!(effective.max_elapsed_secs, Some(30));
        assert_eq!(effective.max_tokens, Some(400));
    }

    #[test]
    fn stop_reason_distinguishes_all_outcomes() {
        assert_eq!(StopReason::Completed.as_status_str(), "completed");
        assert!(StopReason::Completed.is_success());
        assert_eq!(StopReason::UserCancelled.as_status_str(), "cancelled");
        assert!(!StopReason::UserCancelled.is_success());
        assert_eq!(
            StopReason::PolicyDenied {
                detail: "blocked".into()
            }
            .as_status_str(),
            "policy_denied"
        );
        assert_eq!(
            StopReason::ProviderFailure {
                detail: "503".into()
            }
            .as_status_str(),
            "provider_failure"
        );
        assert_eq!(
            StopReason::Failed {
                detail: "boom".into()
            }
            .as_status_str(),
            "failed"
        );
    }
}
