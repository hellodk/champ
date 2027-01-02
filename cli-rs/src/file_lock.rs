//! Shared cross-process and in-process advisory file locking.
//!
//! Serializes concurrent read-modify-write state updates across multiple `champ`
//! terminals (e.g., `.champ/reviews.json`, index manifests, and file checkpoints)
//! without risking lost updates or corrupt JSON.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

fn process_locks() -> &'static Mutex<HashMap<PathBuf, Arc<Mutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_key(lock_path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(lock_path) {
        return canon;
    }
    if let Some(parent) = lock_path.parent() {
        if let (Ok(canon_parent), Some(name)) = (fs::canonicalize(parent), lock_path.file_name()) {
            return canon_parent.join(name);
        }
    }
    lock_path.to_path_buf()
}

fn per_path_mutex(lock_path: &Path) -> Arc<Mutex<()>> {
    let key = lock_key(lock_path);
    let mut map = process_locks().lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

/// RAII guard holding both an in-process mutex (for same-process threads) and an
/// OS advisory file lock (for concurrent processes).
pub struct AdvisoryFileLock {
    file: File,
    // Kept alive until after `file.unlock()` in `Drop`.
    _thread_guard: Option<std::sync::MutexGuard<'static, ()>>,
    _mutex_arc: Arc<Mutex<()>>,
}

impl AdvisoryFileLock {
    /// Acquire a lock file confined beneath `root` (rejects symlinks in parent or target).
    pub fn acquire_under(root: &Path, lock_path: &Path, exclusive: bool) -> Result<Self, String> {
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create lock dir {}: {e}", parent.display()))?;
        }
        let mutex_arc = per_path_mutex(lock_path);
        // SAFETY: We hold `mutex_arc` inside `Self` and drop `_thread_guard` before `_mutex_arc`.
        let static_ref: &'static Mutex<()> = unsafe { &*(Arc::as_ptr(&mutex_arc)) };
        let thread_guard = static_ref.lock().unwrap_or_else(|e| e.into_inner());
        let file = crate::security::open_no_symlink_rw_under(root, lock_path)?;
        let res = if exclusive {
            file.lock()
        } else {
            file.lock_shared()
        };
        if let Err(err) = res {
            drop(thread_guard);
            return Err(format!("lock {}: {err}", lock_path.display()));
        }
        Ok(Self {
            file,
            _thread_guard: Some(thread_guard),
            _mutex_arc: mutex_arc,
        })
    }

    /// Acquire a lock file at an arbitrary user-owned path (e.g., `~/.champ/index/*.lock`).
    pub fn acquire_path(lock_path: &Path, exclusive: bool) -> Result<Self, String> {
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create lock dir {}: {e}", parent.display()))?;
        }
        if let Ok(meta) = fs::symlink_metadata(lock_path) {
            if meta.file_type().is_symlink() {
                return Err(format!("refusing symlink lock file: {}", lock_path.display()));
            }
        }
        let mutex_arc = per_path_mutex(lock_path);
        // SAFETY: We hold `mutex_arc` inside `Self` and drop `_thread_guard` before `_mutex_arc`.
        let static_ref: &'static Mutex<()> = unsafe { &*(Arc::as_ptr(&mutex_arc)) };
        let thread_guard = static_ref.lock().unwrap_or_else(|e| e.into_inner());
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)
            .map_err(|e| format!("open lock {}: {e}", lock_path.display()))?;
        let res = if exclusive {
            file.lock()
        } else {
            file.lock_shared()
        };
        if let Err(err) = res {
            drop(thread_guard);
            return Err(format!("lock {}: {err}", lock_path.display()));
        }
        Ok(Self {
            file,
            _thread_guard: Some(thread_guard),
            _mutex_arc: mutex_arc,
        })
    }
}

impl Drop for AdvisoryFileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
        // Explicitly release the thread guard while `_mutex_arc` is still alive.
        self._thread_guard.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn advisory_file_lock_serializes_concurrent_threads() {
        let dir = std::env::temp_dir().join(format!("champ-filelock-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let lock_path = dir.join(".champ").join(".state.lock");
        let counter_path = dir.join("counter.txt");
        fs::write(&counter_path, "0").unwrap();
        let active = Arc::new(AtomicUsize::new(0));
        let overlap = Arc::new(AtomicUsize::new(0));

        std::thread::scope(|scope| {
            for _ in 0..6 {
                let dir = &dir;
                let lock_path = &lock_path;
                let counter_path = &counter_path;
                let active = Arc::clone(&active);
                let overlap = Arc::clone(&overlap);
                scope.spawn(move || {
                    for _ in 0..10 {
                        let _guard =
                            AdvisoryFileLock::acquire_under(dir, lock_path, true).expect("lock");
                        if active.fetch_add(1, Ordering::SeqCst) > 0 {
                            overlap.fetch_add(1, Ordering::SeqCst);
                        }
                        let val: usize = fs::read_to_string(counter_path)
                            .unwrap()
                            .trim()
                            .parse()
                            .unwrap();
                        fs::write(counter_path, (val + 1).to_string()).unwrap();
                        active.fetch_sub(1, Ordering::SeqCst);
                    }
                });
            }
        });

        assert_eq!(overlap.load(Ordering::SeqCst), 0);
        let final_val: usize = fs::read_to_string(&counter_path)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(final_val, 60);
        let _ = fs::remove_dir_all(&dir);
    }
}
