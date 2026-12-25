//! Shared runtime lifecycle contracts across CLI, TUI, RPC, HTTP server, and subagents.
//!
//! # Interface Ownership & Lifetime Matrix
//!
//! | Interface | Session Identity Ownership | Approval Ownership | Cancellation Scope | Terminal Statuses |
//! |---|---|---|---|---|
//! | **CLI** (`champ "<task>"`) | Caller `--session` flag (optional); single-turn process lifetime | Inline TTY prompt or `--yes`/policy; none in headless `--json` | Process/turn `CancelHandle` (closed on exit) | `Completed`, `Cancelled`, `Failed`, `Closed` |
//! | **TUI / REPL** (`champ --tui`, `--repl`) | Long-lived interactive session in `AgentRuntimeContext` (switchable via `/session`) | Modal/REPL prompt owned by UI loop; auto-denied on Ctrl+C/Ctrl+D/exit | Per-turn cancel on Ctrl+C; session `close()` on Ctrl+D/`/quit` | `Completed`, `Cancelled`, `Failed`, `Closed` |
//! | **RPC** (`champ --rpc`) | Long-lived NDJSON session (`--session` or generated `rust_<ms>`) | Token-scoped `HashMap<String, PendingApprovalSlot>` owned by `RuntimeLifecycle`; auto-denied on `abort`/EOF/turn end | Per-turn cancel on `abort` (session reusable); `close()` on EOF/shutdown | `Completed`, `Cancelled`, `Failed`, `Closed` |
//! | **HTTP Server** (`champ server`) | Per-session slot keyed by validated `sessionId` with LRU eviction + `SessionLeaseRegistry` | Non-interactive (policy / `--permission-profile`); no interactive prompt | Per-turn cancel on `POST /v1/sessions/:id/abort`; `close()` on `DELETE /v1/sessions/:id` or eviction | `Completed`, `Cancelled`, `Failed`, `Closed` |
//! | **Subagent** (`delegate_task`) | Intentionally isolated (`session_id = None`); never mutates parent session log | Headless/isolated; inherits `read_only` (monotonically stricter) and `auto_approve`, never shares parent approval slot | Child `CancelHandle` derived from parent turn; parent cancel/close cascades to child, child cancel never cancels parent | `Completed`, `Cancelled`, `Failed`, `Closed` |
//!
//! # Parent / Child & Close Semantics
//! - `cancel()` aborts the active turn, denies and clears any pending approval, and propagates
//!   cancellation to all live child lifecycles while keeping a reusable parent session open.
//! - `close()` permanently closes the lifecycle (`TerminalStatus::Closed`), cancels the session
//!   and active turn, denies and clears any pending approval, clears busy state, and closes all
//!   live child lifecycles. Subsequent `begin_turn()` calls fail with `LifecycleError::Closed`.
//! - Dropping a [`TurnLifecycleGuard`] without calling [`TurnLifecycleGuard::finish`] always
//!   clears `busy`, denies any stale pending approval, and records a terminal status (`Cancelled`
//!   if cancelled, otherwise `Failed`), preventing leaked busy/pending state on early return or panic.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cancel::CancelHandle;

/// Execution interface hosting an agent runtime lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceKind {
    Cli,
    Tui,
    Rpc,
    Server,
    Subagent,
}

impl InterfaceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Tui => "tui",
            Self::Rpc => "rpc",
            Self::Server => "server",
            Self::Subagent => "subagent",
        }
    }
}

/// Terminal outcome of a turn or closed runtime lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalStatus {
    Completed,
    Cancelled,
    Failed,
    Closed,
}

impl TerminalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::Closed => "closed",
        }
    }

    /// Map an agent loop status string and cancellation flag to a canonical [`TerminalStatus`].
    pub fn from_loop_status(status: &str, cancelled: bool) -> Self {
        if cancelled || status == "cancelled" {
            Self::Cancelled
        } else if status == "failed" || status == "error" {
            Self::Failed
        } else {
            Self::Completed
        }
    }
}

/// Lifecycle event emitted for a delegated subagent turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegatedAgentEvent {
    Started,
    Activity(String),
    Finished(TerminalStatus),
}

/// Coarse-grained lifecycle phase observable across interfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecyclePhase {
    Idle,
    Busy,
    AwaitingApproval,
    Cancelling,
    Closed,
}

/// Errors returned when starting a turn or registering lifecycle operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LifecycleError {
    Busy,
    Closed,
}

impl fmt::Display for LifecycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => write!(f, "runtime lifecycle is already busy"),
            Self::Closed => write!(f, "runtime lifecycle is closed"),
        }
    }
}

impl std::error::Error for LifecycleError {}

/// Decision applied to a pending tool approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    Approved,
    Denied,
}

/// Result of resolving a pending approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalResolution {
    pub token: String,
    pub decision: ApprovalDecision,
}

/// Errors returned when resolving (`approve` / `deny`) a pending approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalError {
    NoPendingApproval,
    TokenMismatch { expected: String, provided: String },
    Closed,
}

impl fmt::Display for ApprovalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPendingApproval => write!(f, "no approval is pending"),
            Self::TokenMismatch { .. } => write!(f, "approval token does not match"),
            Self::Closed => write!(f, "runtime lifecycle is closed"),
        }
    }
}

impl std::error::Error for ApprovalError {}

/// Explicit contract describing what state a subagent inherits from its parent
/// versus what state is intentionally isolated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubagentIsolationContract {
    pub inherited: &'static [&'static str],
    pub isolated: &'static [&'static str],
}

pub const SUBAGENT_ISOLATION_CONTRACT: SubagentIsolationContract = SubagentIsolationContract {
    inherited: &[
        "workspace",
        "endpoint_or_model_override",
        "read_only_monotonic",
        "auto_approve",
        "session_policy_rules",
        "allowed_tools",
        "allowed_write_paths",
        "ssh_target",
        "parent_cancel_propagation",
    ],
    isolated: &[
        "session_id",
        "conversation_messages",
        "pending_edits_and_checkpoints",
        "plan_items",
        "background_job_owner_id",
        "pending_approval_slot",
        "child_local_cancellation",
    ],
};

/// Read-only point-in-time view of a [`RuntimeLifecycle`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleSnapshot {
    pub interface: InterfaceKind,
    pub session_id: Option<String>,
    pub phase: LifecyclePhase,
    pub busy: bool,
    pub aborting: bool,
    pub closed: bool,
    pub pending_approval_token: Option<String>,
    pub last_terminal_status: Option<TerminalStatus>,
    pub active_turn_seq: u64,
}

struct PendingApprovalSlot {
    #[allow(dead_code)]
    tool_name: Option<String>,
    tx: mpsc::Sender<bool>,
}

fn deny_all_pending(pending: &mut HashMap<String, PendingApprovalSlot>) {
    for (_, slot) in pending.drain() {
        let _ = slot.tx.send(false);
    }
}

struct LifecycleInner {
    interface: InterfaceKind,
    session_id: Option<String>,
    busy: bool,
    closed: bool,
    last_terminal_status: Option<TerminalStatus>,
    session_cancel: CancelHandle,
    turn_cancel: CancelHandle,
    pending_approvals: HashMap<String, PendingApprovalSlot>,
    approval_seq: u64,
    turn_seq: u64,
    children: Vec<Weak<RuntimeLifecycle>>,
}

/// Ticket returned when a turn registers a pending approval request.
pub struct PendingApprovalTicket {
    pub token: String,
    rx: mpsc::Receiver<bool>,
}

impl PendingApprovalTicket {
    /// Block until approved, denied, cancelled, or closed.
    /// Guarantees that cancellation or channel disconnect always resolves to `false`
    /// and clears any stale pending approval slot on the lifecycle.
    pub fn wait_blocking(self, lifecycle: &RuntimeLifecycle, poll_interval: Duration) -> bool {
        let interval = poll_interval.max(Duration::from_millis(5));
        loop {
            if lifecycle.is_cancelled() || lifecycle.is_closed() {
                lifecycle.clear_pending_approval_if_matches(&self.token);
                return false;
            }
            match self.rx.recv_timeout(interval) {
                Ok(approved) => return approved,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    lifecycle.clear_pending_approval_if_matches(&self.token);
                    return false;
                }
            }
        }
    }
}

/// Shared lifecycle coordinator for session identity, turn busyness, pending approval
/// ownership/cleanup, and hierarchical parent→child cancellation propagation.
pub struct RuntimeLifecycle {
    inner: Mutex<LifecycleInner>,
    abort_flag: Arc<AtomicBool>,
}

impl RuntimeLifecycle {
    /// Create a new root lifecycle for the given interface and optional session identity.
    pub fn new(interface: InterfaceKind, session_id: Option<String>) -> Arc<Self> {
        Self::with_parent_cancel(
            interface,
            session_id,
            None,
            Arc::new(AtomicBool::new(false)),
        )
    }

    /// Create a new lifecycle bridged to an existing legacy `Arc<AtomicBool>` abort flag.
    pub fn with_legacy_abort(
        interface: InterfaceKind,
        session_id: Option<String>,
        abort_flag: Arc<AtomicBool>,
    ) -> Arc<Self> {
        Self::with_parent_cancel(interface, session_id, None, abort_flag)
    }

    /// Create an isolated subagent lifecycle whose cancellation scope is derived from an
    /// optional parent [`CancelHandle`]. Subagents intentionally do not inherit `session_id`.
    pub fn for_subagent(parent_cancel: Option<CancelHandle>) -> Arc<Self> {
        Self::with_parent_cancel(
            InterfaceKind::Subagent,
            None,
            parent_cancel,
            Arc::new(AtomicBool::new(false)),
        )
    }

    fn with_parent_cancel(
        interface: InterfaceKind,
        session_id: Option<String>,
        parent_cancel: Option<CancelHandle>,
        abort_flag: Arc<AtomicBool>,
    ) -> Arc<Self> {
        let session_cancel = match parent_cancel {
            Some(parent) => parent.child(),
            None => CancelHandle::new(),
        };
        let turn_cancel = session_cancel.child();
        if session_cancel.is_cancelled() {
            abort_flag.store(true, Ordering::SeqCst);
        }
        Arc::new(Self {
            inner: Mutex::new(LifecycleInner {
                interface,
                session_id,
                busy: false,
                closed: false,
                last_terminal_status: None,
                session_cancel,
                turn_cancel,
                pending_approvals: HashMap::new(),
                approval_seq: 0,
                turn_seq: 0,
                children: Vec::new(),
            }),
            abort_flag,
        })
    }

    /// Spawn a child lifecycle bound to this parent's active turn (if busy) or session scope.
    /// Cancelling the parent immediately cancels the child and denies its pending approvals;
    /// closing the parent closes the child; cancelling the child never affects the parent.
    pub fn spawn_child(
        self: &Arc<Self>,
        interface: InterfaceKind,
        session_id: Option<String>,
    ) -> Arc<Self> {
        let (parent_cancel, parent_closed, parent_cancelled) = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let base = if inner.busy {
                inner.turn_cancel.clone()
            } else {
                inner.session_cancel.clone()
            };
            let cancelled = base.is_cancelled() || self.abort_flag.load(Ordering::SeqCst);
            (base, inner.closed, cancelled)
        };

        let effective_session_id = if interface == InterfaceKind::Subagent {
            None
        } else {
            session_id
        };
        let child = Self::with_parent_cancel(
            interface,
            effective_session_id,
            Some(parent_cancel),
            Arc::new(AtomicBool::new(parent_cancelled)),
        );
        if parent_closed {
            child.close();
            return child;
        }
        if parent_cancelled {
            child.cancel();
        }

        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.children.retain(|w| w.strong_count() > 0);
        inner.children.push(Arc::downgrade(&child));
        child
    }

    pub fn interface(&self) -> InterfaceKind {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .interface
    }

    pub fn session_id(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_id
            .clone()
    }

    pub fn set_session_id(&self, session_id: Option<String>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.interface != InterfaceKind::Subagent {
            inner.session_id = session_id;
        }
    }

    /// Shared legacy abort flag kept in sync with [`Self::cancel`] and [`Self::close`].
    pub fn abort_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.abort_flag)
    }

    /// Returns the active turn [`CancelHandle`] if a turn is running, otherwise the session scope.
    pub fn cancel_handle(&self) -> CancelHandle {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.busy {
            inner.turn_cancel.clone()
        } else {
            inner.session_cancel.clone()
        }
    }

    pub fn is_busy(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).busy
    }

    pub fn is_closed(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).closed
    }

    pub fn is_cancelled(&self) -> bool {
        if self.abort_flag.load(Ordering::SeqCst) {
            return true;
        }
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.turn_cancel.is_cancelled() || inner.session_cancel.is_cancelled()
    }

    pub fn last_terminal_status(&self) -> Option<TerminalStatus> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_terminal_status
    }

    pub fn has_pending_approval(&self) -> bool {
        !self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending_approvals
            .is_empty()
    }

    pub fn snapshot(&self) -> LifecycleSnapshot {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let aborting = self.abort_flag.load(Ordering::SeqCst)
            || inner.turn_cancel.is_cancelled()
            || inner.session_cancel.is_cancelled();
        let phase = if inner.closed {
            LifecyclePhase::Closed
        } else if inner.busy && aborting {
            LifecyclePhase::Cancelling
        } else if !inner.pending_approvals.is_empty() {
            LifecyclePhase::AwaitingApproval
        } else if inner.busy {
            LifecyclePhase::Busy
        } else {
            LifecyclePhase::Idle
        };
        LifecycleSnapshot {
            interface: inner.interface,
            session_id: inner.session_id.clone(),
            phase,
            busy: inner.busy,
            aborting,
            closed: inner.closed,
            pending_approval_token: inner.pending_approvals.keys().min().cloned(),
            last_terminal_status: inner.last_terminal_status,
            active_turn_seq: inner.turn_seq,
        }
    }

    /// Begin a new turn, returning an RAII [`TurnLifecycleGuard`] that guarantees cleanup.
    pub fn begin_turn(self: &Arc<Self>) -> Result<TurnLifecycleGuard, LifecycleError> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return Err(LifecycleError::Closed);
        }
        if inner.busy {
            return Err(LifecycleError::Busy);
        }
        deny_all_pending(&mut inner.pending_approvals);
        inner.busy = true;
        inner.turn_seq = inner.turn_seq.saturating_add(1);
        inner.turn_cancel = inner.session_cancel.child();
        let inherited_cancelled = inner.turn_cancel.is_cancelled();
        self.abort_flag.store(inherited_cancelled, Ordering::SeqCst);
        let turn_seq = inner.turn_seq;
        Ok(TurnLifecycleGuard {
            lifecycle: Arc::clone(self),
            turn_seq,
            finished: false,
        })
    }

    /// Register a pending approval for the current turn, keyed by a unique token.
    /// Multiple pending approvals coexist and are resolved independently by token;
    /// cancel/close/turn-end denies every remaining token.
    pub fn register_approval(
        &self,
        tool_name: Option<&str>,
    ) -> Result<PendingApprovalTicket, LifecycleError> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return Err(LifecycleError::Closed);
        }
        inner.approval_seq = inner.approval_seq.saturating_add(1);
        let token = format!("approval-{}", inner.approval_seq);
        let (tx, rx) = mpsc::channel();
        let cancelled = inner.turn_cancel.is_cancelled()
            || inner.session_cancel.is_cancelled()
            || self.abort_flag.load(Ordering::SeqCst);
        if cancelled {
            let _ = tx.send(false);
            return Ok(PendingApprovalTicket { token, rx });
        }
        inner.pending_approvals.insert(
            token.clone(),
            PendingApprovalSlot {
                tool_name: tool_name.map(str::to_string),
                tx,
            },
        );
        Ok(PendingApprovalTicket { token, rx })
    }

    /// Approve the currently pending approval (optionally validating `token`).
    pub fn approve(&self, token: Option<&str>) -> Result<ApprovalResolution, ApprovalError> {
        self.resolve_approval(token, true)
    }

    /// Deny the currently pending approval (optionally validating `token`).
    pub fn deny(&self, token: Option<&str>) -> Result<ApprovalResolution, ApprovalError> {
        self.resolve_approval(token, false)
    }

    /// Resolve the currently pending approval with an explicit boolean decision.
    pub fn resolve_approval(
        &self,
        token: Option<&str>,
        approved: bool,
    ) -> Result<ApprovalResolution, ApprovalError> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return Err(ApprovalError::Closed);
        }
        let resolved_token = match token {
            Some(provided) => {
                let Some(pending) = inner.pending_approvals.remove(provided) else {
                    if let Some(expected) = inner.pending_approvals.keys().min().cloned() {
                        return Err(ApprovalError::TokenMismatch {
                            expected,
                            provided: provided.to_string(),
                        });
                    }
                    return Err(ApprovalError::NoPendingApproval);
                };
                let _ = pending.tx.send(approved);
                provided.to_string()
            }
            None => {
                let Some(resolved_token) = inner.pending_approvals.keys().min().cloned() else {
                    return Err(ApprovalError::NoPendingApproval);
                };
                if let Some(pending) = inner.pending_approvals.remove(&resolved_token) {
                    let _ = pending.tx.send(approved);
                }
                resolved_token
            }
        };
        Ok(ApprovalResolution {
            token: resolved_token,
            decision: if approved {
                ApprovalDecision::Approved
            } else {
                ApprovalDecision::Denied
            },
        })
    }

    /// Cancel the active turn, deny/clear any pending approval, and propagate cancellation
    /// to all live child lifecycles. Returns `true` if a turn was busy when cancelled.
    pub fn cancel(&self) -> bool {
        self.abort_flag.store(true, Ordering::SeqCst);
        let (was_busy, children) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let was_busy = inner.busy;
            inner.turn_cancel.cancel();
            deny_all_pending(&mut inner.pending_approvals);
            let live: Vec<Arc<RuntimeLifecycle>> =
                inner.children.iter().filter_map(Weak::upgrade).collect();
            inner.children.retain(|w| w.strong_count() > 0);
            (was_busy, live)
        };
        for child in children {
            child.cancel();
        }
        was_busy
    }

    /// Permanently close this lifecycle, cancelling the session and active turn,
    /// denying/clearing any pending approval, clearing busy state, and closing all children.
    pub fn close(&self) {
        self.abort_flag.store(true, Ordering::SeqCst);
        let children = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.closed = true;
            inner.busy = false;
            inner.last_terminal_status = Some(TerminalStatus::Closed);
            inner.session_cancel.cancel();
            inner.turn_cancel.cancel();
            deny_all_pending(&mut inner.pending_approvals);
            let live: Vec<Arc<RuntimeLifecycle>> =
                inner.children.iter().filter_map(Weak::upgrade).collect();
            inner.children.clear();
            live
        };
        for child in children {
            child.close();
        }
    }

    fn clear_pending_approval_if_matches(&self, token: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pending) = inner.pending_approvals.remove(token) {
            let _ = pending.tx.send(false);
        }
    }

    fn finish_turn(&self, turn_seq: u64, status: TerminalStatus) -> TerminalStatus {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.turn_seq != turn_seq {
            return inner.last_terminal_status.unwrap_or(status);
        }
        deny_all_pending(&mut inner.pending_approvals);
        inner.busy = false;
        inner.children.retain(|w| w.strong_count() > 0);
        if inner.closed {
            inner.last_terminal_status = Some(TerminalStatus::Closed);
            TerminalStatus::Closed
        } else {
            let effective = if status == TerminalStatus::Closed {
                TerminalStatus::Closed
            } else if inner.turn_cancel.is_cancelled() || self.abort_flag.load(Ordering::SeqCst) {
                TerminalStatus::Cancelled
            } else {
                status
            };
            inner.last_terminal_status = Some(effective);
            inner.turn_cancel = inner.session_cancel.child();
            self.abort_flag
                .store(inner.turn_cancel.is_cancelled(), Ordering::SeqCst);
            effective
        }
    }
}

/// RAII guard for an active turn on a [`RuntimeLifecycle`].
/// Guarantees busy reset, pending approval cleanup, and terminal status recording.
pub struct TurnLifecycleGuard {
    lifecycle: Arc<RuntimeLifecycle>,
    turn_seq: u64,
    finished: bool,
}

impl TurnLifecycleGuard {
    pub fn cancel_handle(&self) -> CancelHandle {
        self.lifecycle.cancel_handle()
    }

    pub fn abort_flag(&self) -> Arc<AtomicBool> {
        self.lifecycle.abort_flag()
    }

    pub fn is_cancelled(&self) -> bool {
        self.lifecycle.is_cancelled()
    }

    /// Explicitly complete this turn with the given [`TerminalStatus`].
    pub fn finish(mut self, status: TerminalStatus) -> TerminalStatus {
        self.finished = true;
        self.lifecycle.finish_turn(self.turn_seq, status)
    }
}

impl Drop for TurnLifecycleGuard {
    fn drop(&mut self) {
        if !self.finished {
            let inferred = if self.lifecycle.is_closed() {
                TerminalStatus::Closed
            } else if self.lifecycle.is_cancelled() {
                TerminalStatus::Cancelled
            } else {
                TerminalStatus::Failed
            };
            let _ = self.lifecycle.finish_turn(self.turn_seq, inferred);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approve_deny_cancel_close_contract_across_all_interfaces() {
        for interface in [
            InterfaceKind::Cli,
            InterfaceKind::Tui,
            InterfaceKind::Rpc,
            InterfaceKind::Server,
            InterfaceKind::Subagent,
        ] {
            let lc = RuntimeLifecycle::new(interface, Some("sess-1".into()));

            // 1. Approve sequence
            let turn = lc.begin_turn().expect("begin turn 1");
            assert!(lc.is_busy());
            let ticket = lc.register_approval(Some("edit_file")).unwrap();
            let token = ticket.token.clone();
            assert!(lc.has_pending_approval());
            assert_eq!(lc.snapshot().phase, LifecyclePhase::AwaitingApproval);

            // Wrong token must fail and preserve pending approval
            let mismatch = lc.approve(Some("wrong-token")).unwrap_err();
            assert!(matches!(mismatch, ApprovalError::TokenMismatch { .. }));
            assert!(lc.has_pending_approval());

            let res = lc.approve(Some(&token)).unwrap();
            assert_eq!(res.decision, ApprovalDecision::Approved);
            assert!(ticket.wait_blocking(&lc, Duration::from_millis(5)));
            assert!(!lc.has_pending_approval());
            assert_eq!(
                turn.finish(TerminalStatus::Completed),
                TerminalStatus::Completed
            );
            assert!(!lc.is_busy());
            assert_eq!(lc.last_terminal_status(), Some(TerminalStatus::Completed));

            // 2. Deny sequence
            let turn = lc.begin_turn().expect("begin turn 2");
            let ticket = lc.register_approval(Some("run_terminal_cmd")).unwrap();
            let res = lc.deny(Some(&ticket.token)).unwrap();
            assert_eq!(res.decision, ApprovalDecision::Denied);
            assert!(!ticket.wait_blocking(&lc, Duration::from_millis(5)));
            assert_eq!(
                turn.finish(TerminalStatus::Completed),
                TerminalStatus::Completed
            );
            assert!(!lc.is_busy());
            assert!(!lc.has_pending_approval());

            // 3. Cancel sequence clears pending approval and keeps reusable session open
            let turn = lc.begin_turn().expect("begin turn 3");
            let ticket = lc.register_approval(Some("write_file")).unwrap();
            assert!(lc.cancel());
            assert!(turn.is_cancelled());
            assert!(!lc.has_pending_approval());
            assert!(!ticket.wait_blocking(&lc, Duration::from_millis(5)));
            assert_eq!(
                turn.finish(TerminalStatus::Completed),
                TerminalStatus::Cancelled
            );
            assert!(!lc.is_busy());
            assert!(!lc.is_cancelled(), "abort flag resets after turn completes");
            assert_eq!(lc.last_terminal_status(), Some(TerminalStatus::Cancelled));

            // 4. Close sequence permanently closes lifecycle and rejects new turns
            let turn = lc.begin_turn().expect("begin turn 4");
            let ticket = lc.register_approval(Some("write_file")).unwrap();
            lc.close();
            assert!(lc.is_closed());
            assert!(!lc.is_busy());
            assert!(!lc.has_pending_approval());
            assert!(!ticket.wait_blocking(&lc, Duration::from_millis(5)));
            assert_eq!(
                turn.finish(TerminalStatus::Completed),
                TerminalStatus::Closed
            );
            assert_eq!(lc.last_terminal_status(), Some(TerminalStatus::Closed));
            assert_eq!(lc.begin_turn().err(), Some(LifecycleError::Closed));
            assert_eq!(lc.approve(None).err(), Some(ApprovalError::Closed));
        }
    }

    #[test]
    fn multiple_pending_approvals_are_resolved_independently_by_token() {
        let lc = RuntimeLifecycle::new(InterfaceKind::Rpc, Some("s-multi".into()));
        let _turn = lc.begin_turn().unwrap();
        let first = lc.register_approval(Some("edit_file")).unwrap();
        let first_token = first.token.clone();
        let second = lc.register_approval(Some("write_file")).unwrap();
        let second_token = second.token.clone();
        assert_ne!(first_token, second_token);

        assert!(matches!(
            lc.approve(Some(&first_token)).unwrap().decision,
            ApprovalDecision::Approved
        ));
        assert!(lc.has_pending_approval());
        assert!(first.wait_blocking(&lc, Duration::from_millis(5)));
        assert_eq!(lc.snapshot().pending_approval_token.as_deref(), Some(second_token.as_str()));

        assert!(matches!(
            lc.approve(Some(&second_token)).unwrap().decision,
            ApprovalDecision::Approved
        ));
        assert!(second.wait_blocking(&lc, Duration::from_millis(5)));
        assert!(!lc.has_pending_approval());
        assert!(matches!(
            lc.approve(Some(&first_token)).unwrap_err(),
            ApprovalError::NoPendingApproval
        ));

        // Cancel must deny every remaining token-scoped approval.
        let a = lc.register_approval(Some("edit_file")).unwrap();
        let b = lc.register_approval(Some("delete_file")).unwrap();
        lc.cancel();
        assert!(!a.wait_blocking(&lc, Duration::from_millis(5)));
        assert!(!b.wait_blocking(&lc, Duration::from_millis(5)));
        assert!(!lc.has_pending_approval());
    }

    #[test]
    fn turn_guard_drop_cleans_up_busy_and_pending_approval_on_early_exit() {
        let lc = RuntimeLifecycle::new(InterfaceKind::Rpc, Some("s-drop".into()));
        let ticket = {
            let _turn = lc.begin_turn().unwrap();
            assert!(lc.is_busy());
            lc.register_approval(Some("edit_file")).unwrap()
        };
        assert!(!lc.is_busy(), "drop must clear busy");
        assert!(
            !lc.has_pending_approval(),
            "drop must clear pending approval"
        );
        assert!(!ticket.wait_blocking(&lc, Duration::from_millis(5)));
        assert_eq!(lc.last_terminal_status(), Some(TerminalStatus::Failed));
    }

    #[test]
    fn parent_cancellation_propagates_to_child_but_child_cancellation_is_isolated() {
        let parent = RuntimeLifecycle::new(InterfaceKind::Rpc, Some("parent-sess".into()));
        let parent_turn = parent.begin_turn().unwrap();
        let child_a = parent.spawn_child(InterfaceKind::Subagent, Some("ignored".into()));
        let child_b = parent.spawn_child(InterfaceKind::Subagent, None);

        // Subagents intentionally isolate session_id
        assert_eq!(child_a.session_id(), None);
        assert_eq!(parent.session_id().as_deref(), Some("parent-sess"));

        let turn_a = child_a.begin_turn().unwrap();
        let turn_b = child_b.begin_turn().unwrap();

        // Cancelling child_a does not affect parent or sibling child_b
        assert!(child_a.cancel());
        assert!(child_a.is_cancelled());
        assert!(!parent.is_cancelled());
        assert!(!child_b.is_cancelled());
        assert_eq!(
            turn_a.finish(TerminalStatus::Completed),
            TerminalStatus::Cancelled
        );

        // Cancelling parent cascades immediately to child_b and denies child_b's pending approval
        let ticket_b = child_b.register_approval(Some("write_file")).unwrap();
        assert!(parent.cancel());
        assert!(child_b.is_cancelled());
        assert!(!child_b.has_pending_approval());
        assert!(!ticket_b.wait_blocking(&child_b, Duration::from_millis(5)));
        assert_eq!(
            turn_b.finish(TerminalStatus::Completed),
            TerminalStatus::Cancelled
        );
        assert_eq!(
            parent_turn.finish(TerminalStatus::Completed),
            TerminalStatus::Cancelled
        );

        // Closing parent closes any remaining child
        let child_c = parent.spawn_child(InterfaceKind::Subagent, None);
        parent.close();
        assert!(child_c.is_closed());
        assert_eq!(child_c.last_terminal_status(), Some(TerminalStatus::Closed));
    }

    #[test]
    fn concurrent_begin_turn_is_rejected_while_busy() {
        let lc = RuntimeLifecycle::new(InterfaceKind::Server, Some("http-1".into()));
        let turn = lc.begin_turn().unwrap();
        assert_eq!(lc.begin_turn().err(), Some(LifecycleError::Busy));
        assert_eq!(
            turn.finish(TerminalStatus::Completed),
            TerminalStatus::Completed
        );
        assert!(lc.begin_turn().is_ok());
    }

    #[test]
    fn lifecycle_recovers_cleanly_from_poisoned_mutex() {
        let lc = RuntimeLifecycle::new(InterfaceKind::Rpc, Some("s-poison".into()));
        let _turn = lc.begin_turn().unwrap();
        let lc_clone = Arc::clone(&lc);
        let _ = std::thread::spawn(move || {
            let _g = lc_clone.inner.lock().unwrap();
            panic!("poison lifecycle mutex");
        })
        .join();
        assert!(lc.inner.is_poisoned());
        assert!(lc.cancel());
        drop(_turn);
        assert!(!lc.is_busy());
        assert!(!lc.has_pending_approval());
        assert_eq!(lc.last_terminal_status(), Some(TerminalStatus::Cancelled));
    }
}
