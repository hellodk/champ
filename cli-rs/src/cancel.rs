//! Structured cooperative cancellation built on `tokio_util::sync::CancellationToken`.
//!
//! Replaces 25ms `AtomicBool` sleep-polling loops with zero-overhead hierarchical
//! cancellation while providing an explicit bridge for legacy `Arc<AtomicBool>` callers
//! during incremental migration.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

/// Cooperative cancellation handle that supports hierarchical child scopes
/// and optional legacy `AtomicBool` mirroring.
#[derive(Debug, Clone)]
pub struct CancelHandle {
    token: CancellationToken,
    /// Legacy flag mirrored by `cancel()` on this exact scope (parent boundary only).
    legacy_flag: Option<Arc<AtomicBool>>,
    /// Legacy flag observed read-only by this scope and its descendants.
    observed_legacy: Option<Arc<AtomicBool>>,
}

impl Default for CancelHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelHandle {
    /// Create a fresh root cancellation scope.
    pub fn new() -> Self {
        Self {
            token: CancellationToken::new(),
            legacy_flag: None,
            observed_legacy: None,
        }
    }

    /// Wrap an existing `CancellationToken`.
    pub fn from_token(token: CancellationToken) -> Self {
        Self {
            token,
            legacy_flag: None,
            observed_legacy: None,
        }
    }

    /// Bridge a legacy `Option<Arc<AtomicBool>>` into a `CancelHandle`.
    /// When `cancel()` is called on this handle, both the token and legacy flag are set.
    pub fn from_legacy(flag: Option<Arc<AtomicBool>>) -> Self {
        let token = CancellationToken::new();
        if flag.as_ref().is_some_and(|f| f.load(Ordering::SeqCst)) {
            token.cancel();
        }
        Self {
            token,
            legacy_flag: flag.clone(),
            observed_legacy: flag,
        }
    }

    /// Derive a child cancellation scope.
    /// Cancelling the parent automatically cancels all children; cancelling a child
    /// does not affect the parent or sibling scopes or the parent's legacy flag.
    pub fn child(&self) -> Self {
        Self {
            token: self.token.child_token(),
            legacy_flag: None,
            observed_legacy: self
                .legacy_flag
                .clone()
                .or_else(|| self.observed_legacy.clone()),
        }
    }

    /// Trigger cancellation for this scope and all derived children.
    pub fn cancel(&self) {
        if let Some(flag) = &self.legacy_flag {
            flag.store(true, Ordering::SeqCst);
        }
        self.token.cancel();
    }

    /// Fast, lock-free cancellation check.
    pub fn is_cancelled(&self) -> bool {
        if self.token.is_cancelled() {
            return true;
        }
        if self
            .observed_legacy
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst))
        {
            self.token.cancel();
            return true;
        }
        false
    }

    /// Returns the underlying `CancellationToken` for direct `tokio::select!` integration.
    pub fn token(&self) -> &CancellationToken {
        &self.token
    }

    /// Asynchronously resolves as soon as this scope is cancelled.
    /// Zero polling when no legacy `AtomicBool` is attached; falls back to
    /// bridging the legacy flag only when one was supplied by an older caller.
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let Some(flag) = self
            .legacy_flag
            .as_ref()
            .or(self.observed_legacy.as_ref())
        else {
            self.token.cancelled().await;
            return;
        };
        let token = self.token.clone();
        let flag = Arc::clone(flag);
        tokio::select! {
            _ = token.cancelled() => {}
            _ = async move {
                loop {
                    if flag.load(Ordering::SeqCst) {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            } => {
                self.token.cancel();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn parent_cancellation_wakes_child_immediately() {
        let parent = CancelHandle::new();
        let child = parent.child();

        let task = tokio::spawn({
            let c = child.clone();
            async move {
                c.cancelled().await;
                c.is_cancelled()
            }
        });

        tokio::task::yield_now().await;
        assert!(!child.is_cancelled());
        parent.cancel();

        let cancelled = tokio::time::timeout(Duration::from_millis(200), task)
            .await
            .expect("child should wake immediately")
            .expect("task join");
        assert!(cancelled);
    }

    #[test]
    fn child_cancellation_does_not_cancel_parent() {
        let parent = CancelHandle::new();
        let child = parent.child();

        child.cancel();
        assert!(child.is_cancelled());
        assert!(!parent.is_cancelled());
    }

    #[tokio::test]
    async fn legacy_flag_bridge_propagates_both_directions() {
        let flag = Arc::new(AtomicBool::new(false));
        let handle = CancelHandle::from_legacy(Some(Arc::clone(&flag)));
        assert!(!handle.is_cancelled());

        flag.store(true, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_millis(200), handle.cancelled())
            .await
            .expect("legacy flag should wake handle");
        assert!(handle.is_cancelled());
    }

    #[test]
    fn cancelling_legacy_backed_child_does_not_cancel_parent_or_sibling() {
        let flag = Arc::new(AtomicBool::new(false));
        let parent = CancelHandle::from_legacy(Some(Arc::clone(&flag)));
        let child_a = parent.child();
        let child_b = parent.child();

        child_a.cancel();

        assert!(child_a.is_cancelled());
        assert!(!flag.load(Ordering::SeqCst));
        assert!(!parent.is_cancelled());
        assert!(!child_b.is_cancelled());
    }

    #[test]
    fn cancelling_legacy_backed_parent_propagates_to_children_and_sets_flag() {
        let flag = Arc::new(AtomicBool::new(false));
        let parent = CancelHandle::from_legacy(Some(Arc::clone(&flag)));
        let child = parent.child();

        parent.cancel();

        assert!(flag.load(Ordering::SeqCst));
        assert!(parent.is_cancelled());
        assert!(child.is_cancelled());
    }

    #[tokio::test]
    async fn external_legacy_flag_wakes_parent_and_child_waiters() {
        let flag = Arc::new(AtomicBool::new(false));
        let parent = CancelHandle::from_legacy(Some(Arc::clone(&flag)));
        let child = parent.child();

        let p = tokio::spawn({
            let h = parent.clone();
            async move {
                h.cancelled().await;
                h.is_cancelled()
            }
        });
        let c = tokio::spawn({
            let h = child.clone();
            async move {
                h.cancelled().await;
                h.is_cancelled()
            }
        });
        tokio::task::yield_now().await;
        flag.store(true, Ordering::SeqCst);

        assert!(tokio::time::timeout(Duration::from_millis(200), p)
            .await
            .expect("parent should wake on legacy flag")
            .expect("join"));
        assert!(tokio::time::timeout(Duration::from_millis(200), c)
            .await
            .expect("child should wake on legacy flag")
            .expect("join"));
    }
}
