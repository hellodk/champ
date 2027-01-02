//! Resilient SSE event cursor, replay ring buffer, and session ownership leases
//! for the headless HTTP/SSE agent server (`server.rs`).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Single sequenced SSE frame that can be replayed via `Last-Event-ID`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequencedEvent {
    pub id: u64,
    pub event: String,
    pub data: String,
}

impl SequencedEvent {
    pub fn to_sse_frame(&self) -> String {
        format!(
            "id: {}\nevent: {}\ndata: {}\n\n",
            self.id, self.event, self.data
        )
    }
}

/// Bounded in-memory SSE replay log with monotonically increasing event IDs.
pub struct SseReplayLog {
    capacity: usize,
    next_id: AtomicU64,
    buffer: Mutex<VecDeque<SequencedEvent>>,
}

impl SseReplayLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(16),
            next_id: AtomicU64::new(1),
            buffer: Mutex::new(VecDeque::with_capacity(capacity.max(16))),
        }
    }

    /// Record a new event, assign its monotonic ID, and return the sequenced frame.
    pub fn push(&self, event: impl Into<String>, data: impl Into<String>) -> SequencedEvent {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let item = SequencedEvent {
            id,
            event: event.into(),
            data: data.into(),
        };
        if let Ok(mut guard) = self.buffer.lock() {
            if guard.len() == self.capacity {
                guard.pop_front();
            }
            guard.push_back(item.clone());
        }
        item
    }

    /// Return all buffered events strictly newer than `last_event_id`.
    pub fn replay_since(&self, last_event_id: u64) -> Vec<SequencedEvent> {
        let Ok(guard) = self.buffer.lock() else {
            return Vec::new();
        };
        guard
            .iter()
            .filter(|ev| ev.id > last_event_id)
            .cloned()
            .collect()
    }
}

/// Tracks exclusive turn-mutation leases per session so concurrent remote clients
/// receive a deterministic conflict error rather than racing on the same conversation.
#[derive(Default)]
pub struct SessionLeaseRegistry {
    active_owners: Mutex<HashMap<String, String>>,
}

impl SessionLeaseRegistry {
    /// Attempt to acquire an exclusive mutation lease for `session_id`.
    pub fn try_acquire(
        &self,
        session_id: &str,
        client_id: &str,
    ) -> Result<SessionLeaseGuard<'_>, String> {
        let mut guard = self
            .active_owners
            .lock()
            .map_err(|_| "session lease registry poisoned".to_string())?;
        if let Some(owner) = guard.get(session_id) {
            return Err(format!(
                "session '{session_id}' is currently locked by active client '{owner}'"
            ));
        }
        guard.insert(session_id.to_string(), client_id.to_string());
        Ok(SessionLeaseGuard {
            registry: self,
            session_id: session_id.to_string(),
        })
    }

    /// Attempt to acquire an owned (`'static`) exclusive mutation lease for spawned tasks.
    pub fn try_acquire_owned(
        self: &Arc<Self>,
        session_id: &str,
        client_id: &str,
    ) -> Result<OwnedSessionLeaseGuard, String> {
        let mut guard = self
            .active_owners
            .lock()
            .map_err(|_| "session lease registry poisoned".to_string())?;
        if let Some(owner) = guard.get(session_id) {
            return Err(format!(
                "session '{session_id}' is currently locked by active client '{owner}'"
            ));
        }
        guard.insert(session_id.to_string(), client_id.to_string());
        Ok(OwnedSessionLeaseGuard {
            registry: Arc::clone(self),
            session_id: session_id.to_string(),
        })
    }

    fn release(&self, session_id: &str) {
        if let Ok(mut guard) = self.active_owners.lock() {
            guard.remove(session_id);
        }
    }
}

/// Owned (`'static`) RAII guard that releases a session mutation lease on drop.
pub struct OwnedSessionLeaseGuard {
    registry: Arc<SessionLeaseRegistry>,
    session_id: String,
}

impl Drop for OwnedSessionLeaseGuard {
    fn drop(&mut self) {
        self.registry.release(&self.session_id);
    }
}

/// RAII guard that releases a session mutation lease on drop (including panics/cancellations).
pub struct SessionLeaseGuard<'a> {
    registry: &'a SessionLeaseRegistry,
    session_id: String,
}

impl Drop for SessionLeaseGuard<'_> {
    fn drop(&mut self) {
        self.registry.release(&self.session_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replays_only_events_after_last_event_id() {
        let log = SseReplayLog::new(32);
        let e1 = log.push("delta", r#"{"t":"a"}"#);
        let e2 = log.push("delta", r#"{"t":"b"}"#);
        let e3 = log.push("done", r#"{"ok":true}"#);

        assert_eq!(e1.id, 1);
        assert_eq!(e2.id, 2);
        assert_eq!(e3.id, 3);

        let replayed = log.replay_since(1);
        assert_eq!(replayed.len(), 2);
        assert_eq!(replayed[0].id, 2);
        assert_eq!(replayed[1].id, 3);
        assert!(replayed[1]
            .to_sse_frame()
            .starts_with("id: 3\nevent: done\n"));
    }

    #[test]
    fn session_lease_prevents_concurrent_mutation_and_releases_on_drop() {
        let reg = SessionLeaseRegistry::default();
        {
            let _lease = reg.try_acquire("s1", "client-a").unwrap();
            let err = reg.try_acquire("s1", "client-b").err().unwrap();
            assert!(err.contains("client-a"));
        }
        // After drop, another client can acquire the lease cleanly.
        let _lease2 = reg.try_acquire("s1", "client-b").unwrap();
    }
}
