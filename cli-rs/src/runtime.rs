//! Process-wide shared Tokio runtime handle.
//!
//! Consolidates CLI, TUI, REPL, RPC, HTTP server, MCP, and LSP entrypoints onto
//! a single lazily initialized multi-thread Tokio runtime rather than spawning
//! multiple independent thread pools per command or UI session.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use tokio::runtime::{Handle, Runtime, RuntimeFlavor};

static SHARED_RUNTIME: OnceLock<Runtime> = OnceLock::new();
static RUNTIME_INIT_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Return a reference to the process-wide shared multi-thread Tokio runtime.
pub fn shared_runtime() -> &'static Runtime {
    SHARED_RUNTIME.get_or_init(|| {
        RUNTIME_INIT_COUNT.fetch_add(1, Ordering::SeqCst);
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("champ-tokio")
            .build()
            .expect("failed to initialize shared Tokio runtime")
    })
}

/// Clone a `tokio::runtime::Handle` backed by the process-wide shared runtime.
pub fn shared_handle() -> Handle {
    shared_runtime().handle().clone()
}

/// Number of times the shared Tokio runtime has been initialized in this process (at most 1).
pub fn shared_runtime_init_count() -> usize {
    RUNTIME_INIT_COUNT.load(Ordering::SeqCst)
}

/// Drive a future to completion on the shared Tokio runtime without allocating a
/// new runtime.
///
/// Safe to invoke from:
/// - synchronous threads outside Tokio,
/// - multi-thread Tokio worker threads (uses `block_in_place`), and
/// - `current_thread` Tokio runtimes such as default `#[tokio::test]` tests
///   (executes on a scoped OS thread backed by the shared runtime).
pub fn block_on<F>(fut: F) -> F::Output
where
    F: Future + Send,
    F::Output: Send,
{
    match Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| handle.block_on(fut))
        }
        Ok(_) => std::thread::scope(|s| {
            s.spawn(|| shared_runtime().block_on(fut))
                .join()
                .expect("shared runtime scoped thread panicked")
        }),
        Err(_) => shared_runtime().block_on(fut),
    }
}

/// Execute a potentially blocking synchronous closure without starving a Tokio
/// multi-thread worker when called from inside an active runtime.
pub fn block_in_place_if_multi_thread<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    match Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(f)
        }
        _ => f(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_runtime_reuses_single_instance_and_runs_futures() {
        let h1 = shared_handle();
        let h2 = shared_handle();
        assert_eq!(h1.id(), h2.id());
        assert_eq!(shared_runtime_init_count(), 1);
        let value = block_on(async { 21 + 21 });
        assert_eq!(value, 42);
    }

    #[tokio::test]
    async fn block_on_works_safely_inside_current_thread_runtime() {
        let value = block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            "ok"
        });
        assert_eq!(value, "ok");
        assert_eq!(shared_runtime_init_count(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn block_on_and_block_in_place_work_inside_multi_thread_runtime() {
        let v = block_on(async { 7 * 6 });
        assert_eq!(v, 42);
        let sync_v = block_in_place_if_multi_thread(|| 99);
        assert_eq!(sync_v, 99);
    }
}
