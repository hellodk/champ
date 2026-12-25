//! Multi-signal loop detector for the agent tool-calling loop.
//!
//! Detects three classes of unproductive agent loops:
//! 1. Repeated identical failing tool calls (3 consecutive times).
//! 2. Oscillation cycles (`A -> B -> A -> B`) without workspace mutation progress.
//! 3. Extended read-only spin without emitting edits or finishing.

use std::collections::{HashSet, VecDeque};

const DEFAULT_IDENTICAL_FAILURE_LIMIT: usize = 3;
const DEFAULT_INFRA_FAILURE_LIMIT: usize = 3;
const DEFAULT_OSCILLATION_WINDOW: usize = 8;
const DEFAULT_READ_ONLY_SPIN_LIMIT: usize = 64;
const DEFAULT_STAGNANT_READ_LIMIT: usize = 6;

/// Why the loop guard fired, used to produce targeted recovery guidance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopGuardTrigger {
    RepeatedFailure { tool: String, count: usize },
    RepeatedInfrastructureFailure { category: String, count: usize },
    OscillationCycle { tools: (String, String) },
    ReadOnlySpin { consecutive_reads: usize },
}

impl LoopGuardTrigger {
    pub fn guidance_message(&self) -> String {
        match self {
            Self::RepeatedFailure { tool, count } => format!(
                "Doom-loop guard triggered: tool '{tool}' failed {count} consecutive times with identical arguments. \
                 Stop repeating identical arguments, inspect the error, and try a different approach or explain the blocker."
            ),
            Self::RepeatedInfrastructureFailure { category, count } => format!(
                "Loop guard triggered: hit the same environment/infrastructure failure ('{category}') {count} consecutive times across commands. \
                 Stop probing the same unavailable resource, switch to a different strategy, or clearly report the environment constraint to the user."
            ),
            Self::OscillationCycle { tools: (a, b) } => format!(
                "Loop guard triggered: detected repeating oscillation between '{a}' and '{b}' without progress. \
                 Break the cycle by synthesizing what you already know, making a concrete edit, or asking the user."
            ),
            Self::ReadOnlySpin { consecutive_reads } => format!(
                "Loop guard triggered: {consecutive_reads} consecutive read-only tool calls without making edits or concluding. \
                 Stop searching and either apply a change or report your findings directly."
            ),
        }
    }
}

/// Group recurring environment/infrastructure failures across different shell commands.
pub fn classify_infrastructure_failure(output: &str) -> Option<&'static str> {
    let lower = output.to_ascii_lowercase();
    if lower.contains("docker.sock")
        && (lower.contains("no such file or directory") || lower.contains("cannot access"))
    {
        return Some("docker_socket_missing");
    }
    if lower.contains("cannot connect to the docker daemon")
        || lower.contains("failed to connect to the docker api")
    {
        return Some("docker_daemon_unreachable");
    }
    if lower.contains("temporary failure in name resolution")
        || lower.contains("could not resolve host")
    {
        return Some("dns_resolution_failed");
    }
    if lower.contains("pipe-to-shell blocked") {
        return Some("sandbox_blocked");
    }
    if lower.contains("command timed out after") {
        return Some("command_timed_out");
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CallSignature {
    tool: String,
    normalized_args: String,
}

/// Stateful per-turn loop detector.
#[derive(Debug, Clone)]
pub struct LoopGuard {
    identical_failure_limit: usize,
    infra_failure_limit: usize,
    read_only_spin_limit: usize,
    stagnant_read_limit: usize,
    last_failure: Option<CallSignature>,
    consecutive_failures: usize,
    last_infra_failure: Option<&'static str>,
    consecutive_infra_failures: usize,
    recent_calls: VecDeque<CallSignature>,
    seen_read_calls: HashSet<CallSignature>,
    stagnant_read_calls: usize,
    consecutive_read_only_calls: usize,
}

impl Default for LoopGuard {
    fn default() -> Self {
        Self::new(
            DEFAULT_IDENTICAL_FAILURE_LIMIT,
            DEFAULT_READ_ONLY_SPIN_LIMIT,
        )
    }
}

impl LoopGuard {
    pub fn new(identical_failure_limit: usize, read_only_spin_limit: usize) -> Self {
        Self {
            identical_failure_limit: identical_failure_limit.max(2),
            infra_failure_limit: DEFAULT_INFRA_FAILURE_LIMIT,
            read_only_spin_limit: read_only_spin_limit.max(4),
            stagnant_read_limit: DEFAULT_STAGNANT_READ_LIMIT,
            last_failure: None,
            consecutive_failures: 0,
            last_infra_failure: None,
            consecutive_infra_failures: 0,
            recent_calls: VecDeque::with_capacity(DEFAULT_OSCILLATION_WINDOW),
            seen_read_calls: HashSet::new(),
            stagnant_read_calls: 0,
            consecutive_read_only_calls: 0,
        }
    }

    /// Record a completed tool call and return a trigger if a loop condition was met.
    pub fn record_call(
        &mut self,
        tool: &str,
        args_json: &str,
        succeeded: bool,
        mutated_workspace: bool,
    ) -> Option<LoopGuardTrigger> {
        self.record_call_with_output(tool, args_json, succeeded, mutated_workspace, "")
    }

    /// Record a completed tool call including its output text so repeated infrastructure
    /// failures across different commands can be grouped and stopped.
    pub fn record_call_with_output(
        &mut self,
        tool: &str,
        args_json: &str,
        succeeded: bool,
        mutated_workspace: bool,
        output: &str,
    ) -> Option<LoopGuardTrigger> {
        let sig = CallSignature {
            tool: tool.to_string(),
            normalized_args: normalize_args(args_json),
        };

        if mutated_workspace && succeeded {
            self.reset_progress_counters();
        } else {
            self.consecutive_read_only_calls = self.consecutive_read_only_calls.saturating_add(1);
            if !self.seen_read_calls.insert(sig.clone()) {
                self.stagnant_read_calls = self.stagnant_read_calls.saturating_add(1);
            }
        }

        // 1. Repeated identical failures and grouped infrastructure failures.
        if succeeded {
            self.last_failure = None;
            self.consecutive_failures = 0;
            self.last_infra_failure = None;
            self.consecutive_infra_failures = 0;
        } else {
            if self.last_failure.as_ref() == Some(&sig) {
                self.consecutive_failures += 1;
            } else {
                self.last_failure = Some(sig.clone());
                self.consecutive_failures = 1;
            }
            if self.consecutive_failures >= self.identical_failure_limit {
                let count = self.consecutive_failures;
                self.last_failure = None;
                self.consecutive_failures = 0;
                return Some(LoopGuardTrigger::RepeatedFailure {
                    tool: tool.to_string(),
                    count,
                });
            }

            if let Some(category) = classify_infrastructure_failure(output) {
                if self.last_infra_failure == Some(category) {
                    self.consecutive_infra_failures += 1;
                } else {
                    self.last_infra_failure = Some(category);
                    self.consecutive_infra_failures = 1;
                }
                if self.consecutive_infra_failures >= self.infra_failure_limit {
                    let count = self.consecutive_infra_failures;
                    self.last_infra_failure = None;
                    self.consecutive_infra_failures = 0;
                    return Some(LoopGuardTrigger::RepeatedInfrastructureFailure {
                        category: category.to_string(),
                        count,
                    });
                }
            } else {
                self.last_infra_failure = None;
                self.consecutive_infra_failures = 0;
            }
        }

        // 2. Oscillation cycle: A, B, A, B with A != B.
        if self.recent_calls.len() == DEFAULT_OSCILLATION_WINDOW {
            self.recent_calls.pop_front();
        }
        self.recent_calls.push_back(sig);

        if let Some(tools) = self.detect_ab_oscillation() {
            self.recent_calls.clear();
            return Some(LoopGuardTrigger::OscillationCycle { tools });
        }

        // 3. Stagnant read-only spin (repeating previously executed reads) or hard ceiling.
        if self.stagnant_read_calls >= self.stagnant_read_limit
            || self.consecutive_read_only_calls >= self.read_only_spin_limit
        {
            let count = self.consecutive_read_only_calls;
            self.consecutive_read_only_calls = 0;
            self.stagnant_read_calls = 0;
            self.seen_read_calls.clear();
            return Some(LoopGuardTrigger::ReadOnlySpin {
                consecutive_reads: count,
            });
        }

        None
    }

    fn reset_progress_counters(&mut self) {
        self.consecutive_read_only_calls = 0;
        self.stagnant_read_calls = 0;
        self.seen_read_calls.clear();
        self.recent_calls.clear();
    }

    fn detect_ab_oscillation(&self) -> Option<(String, String)> {
        let len = self.recent_calls.len();
        if len < 4 {
            return None;
        }
        let a1 = &self.recent_calls[len - 4];
        let b1 = &self.recent_calls[len - 3];
        let a2 = &self.recent_calls[len - 2];
        let b2 = &self.recent_calls[len - 1];
        if a1 == a2 && b1 == b2 && a1 != b1 {
            Some((a1.tool.clone(), b1.tool.clone()))
        } else {
            None
        }
    }
}

/// Canonicalize JSON arguments so whitespace differences don't bypass loop detection.
fn normalize_args(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .map(|v| v.to_string())
        .unwrap_or_else(|_| raw.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fires_after_three_identical_failures_ignoring_json_whitespace() {
        let mut guard = LoopGuard::default();
        assert!(guard
            .record_call("run_command", r#"{"cmd":"cargo test"}"#, false, false)
            .is_none());
        assert!(guard
            .record_call("run_command", r#"{ "cmd" : "cargo test" }"#, false, false)
            .is_none());
        let trigger = guard.record_call("run_command", r#"{"cmd":"cargo test"}"#, false, false);
        assert_eq!(
            trigger,
            Some(LoopGuardTrigger::RepeatedFailure {
                tool: "run_command".into(),
                count: 3
            })
        );
    }

    #[test]
    fn detects_ab_oscillation_cycle() {
        let mut guard = LoopGuard::default();
        assert!(guard
            .record_call("read_file", r#"{"path":"a.rs"}"#, true, false)
            .is_none());
        assert!(guard
            .record_call("grep_search", r#"{"query":"foo"}"#, true, false)
            .is_none());
        assert!(guard
            .record_call("read_file", r#"{"path":"a.rs"}"#, true, false)
            .is_none());
        let trigger = guard.record_call("grep_search", r#"{"query":"foo"}"#, true, false);
        assert_eq!(
            trigger,
            Some(LoopGuardTrigger::OscillationCycle {
                tools: ("read_file".into(), "grep_search".into())
            })
        );
    }

    #[test]
    fn mutation_resets_read_only_spin_counter() {
        let mut guard = LoopGuard::new(3, 4);
        for i in 0..3 {
            assert!(guard
                .record_call(
                    "read_file",
                    &format!(r#"{{"path":"f{i}.rs"}}"#),
                    true,
                    false
                )
                .is_none());
        }
        // A successful workspace mutation resets the spin counter.
        assert!(guard
            .record_call("edit_file", r#"{"path":"f0.rs"}"#, true, true)
            .is_none());
        for i in 10..13 {
            assert!(guard
                .record_call(
                    "read_file",
                    &format!(r#"{{"path":"f{i}.rs"}}"#),
                    true,
                    false
                )
                .is_none());
        }
        let trigger = guard.record_call("read_file", r#"{"path":"f13.rs"}"#, true, false);
        assert_eq!(
            trigger,
            Some(LoopGuardTrigger::ReadOnlySpin {
                consecutive_reads: 4
            })
        );
    }

    #[test]
    fn allows_scanning_25_distinct_files_without_false_positive() {
        let mut guard = LoopGuard::default();
        assert!(guard
            .record_call("file_search", r#"{"pattern":"**/*.tf"}"#, true, false)
            .is_none());
        for i in 0..25 {
            assert!(
                guard
                    .record_call(
                        "read_file",
                        &format!(r#"{{"path":"mod{i}/main.tf"}}"#),
                        true,
                        false
                    )
                    .is_none(),
                "distinct read #{i} should not trigger loop guard"
            );
        }
    }

    #[test]
    fn detects_stagnant_repeated_reads_without_waiting_for_ceiling() {
        let mut guard = LoopGuard::default();
        // First read of main.tf is new; next 6 identical reads are stagnant.
        assert!(guard
            .record_call("read_file", r#"{"path":"main.tf"}"#, true, false)
            .is_none());
        for _ in 0..5 {
            assert!(guard
                .record_call("read_file", r#"{"path":"main.tf"}"#, true, false)
                .is_none());
        }
        let trigger = guard.record_call("read_file", r#"{"path":"main.tf"}"#, true, false);
        assert!(matches!(
            trigger,
            Some(LoopGuardTrigger::ReadOnlySpin { .. })
        ));
    }

    #[test]
    fn groups_repeated_infrastructure_failures_across_distinct_commands() {
        let mut guard = LoopGuard::default();
        assert!(guard
            .record_call_with_output(
                "run_terminal_cmd",
                r#"{"command":"ls /var/run/docker.sock"}"#,
                false,
                false,
                "ls: cannot access '/var/run/docker.sock': No such file or directory\nexit=2\n",
            )
            .is_none());
        assert!(guard
            .record_call_with_output(
                "run_terminal_cmd",
                r#"{"command":"ls /run/docker.sock"}"#,
                false,
                false,
                "ls: cannot access '/run/docker.sock': No such file or directory\nexit=2\n",
            )
            .is_none());
        let trigger = guard.record_call_with_output(
            "run_terminal_cmd",
            r#"{"command":"stat /run/docker.sock"}"#,
            false,
            false,
            "stat: cannot access '/run/docker.sock': No such file or directory\nexit=1\n",
        );
        assert_eq!(
            trigger,
            Some(LoopGuardTrigger::RepeatedInfrastructureFailure {
                category: "docker_socket_missing".into(),
                count: 3,
            })
        );
    }

    #[test]
    fn classifies_dns_and_daemon_failures() {
        assert_eq!(
            classify_infrastructure_failure(
                "stderr:\nCannot connect to the Docker daemon at tcp://127.0.0.1:2375.\nexit=1\n"
            ),
            Some("docker_daemon_unreachable")
        );
        assert_eq!(
            classify_infrastructure_failure(
                "Error: <urlopen error [Errno -3] Temporary failure in name resolution>\nexit=1\n"
            ),
            Some("dns_resolution_failed")
        );
        assert_eq!(
            classify_infrastructure_failure("unexpected exit code\nexit=6\n"),
            None
        );
        assert_eq!(
            classify_infrastructure_failure("error: pipe-to-shell blocked"),
            Some("sandbox_blocked")
        );
        assert_eq!(
            classify_infrastructure_failure(
                "command timed out after 30s and its process group was terminated"
            ),
            Some("command_timed_out")
        );
        assert_eq!(classify_infrastructure_failure("all good\nexit=0\n"), None);
    }
}
