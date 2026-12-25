use super::runtime::WasmPluginRuntime;
use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};

const MAX_WAIT_GRAPH_HOPS: usize = 64;

static NEXT_THREAD_UID: AtomicU64 = AtomicU64::new(1);
static WAIT_GRAPH: OnceLock<Mutex<HashMap<u64, Arc<AtomicU64>>>> = OnceLock::new();

thread_local! {
    static THREAD_UID: u64 = NEXT_THREAD_UID.fetch_add(1, Ordering::Relaxed);
}

fn current_thread_uid() -> u64 {
    THREAD_UID.with(|&id| id)
}

fn wait_graph() -> &'static Mutex<HashMap<u64, Arc<AtomicU64>>> {
    WAIT_GRAPH.get_or_init(|| Mutex::new(HashMap::new()))
}

struct ClearOwnerOnDrop<'a>(&'a AtomicU64);

impl Drop for ClearOwnerOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(0, Ordering::SeqCst);
    }
}

struct WaitEntryGuard(u64);

impl Drop for WaitEntryGuard {
    fn drop(&mut self) {
        let mut graph = wait_graph().lock().unwrap_or_else(|e| e.into_inner());
        graph.remove(&self.0);
    }
}

/// RAII guard for [`ManagedWasmRuntime`] that clears the owning thread ID before releasing the mutex.
pub(crate) struct ManagedRuntimeGuard<'a> {
    // Field declaration order guarantees `ClearOwnerOnDrop` drops before `MutexGuard`.
    _clear_owner: ClearOwnerOnDrop<'a>,
    guard: MutexGuard<'a, WasmPluginRuntime>,
}

impl Deref for ManagedRuntimeGuard<'_> {
    type Target = WasmPluginRuntime;

    fn deref(&self) -> &Self::Target {
        &self.guard
    }
}

impl DerefMut for ManagedRuntimeGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.guard
    }
}

/// Per-plugin WASM runtime lock with same-thread re-entrancy detection and AB-BA cycle avoidance.
pub struct ManagedWasmRuntime {
    inner: Mutex<WasmPluginRuntime>,
    owner_tid: Arc<AtomicU64>,
}

impl ManagedWasmRuntime {
    pub(crate) fn new(runtime: WasmPluginRuntime) -> Self {
        Self {
            inner: Mutex::new(runtime),
            owner_tid: Arc::new(AtomicU64::new(0)),
        }
    }

    fn make_guard<'a>(
        &'a self,
        guard: MutexGuard<'a, WasmPluginRuntime>,
        tid: u64,
    ) -> ManagedRuntimeGuard<'a> {
        self.owner_tid.store(tid, Ordering::SeqCst);
        ManagedRuntimeGuard {
            _clear_owner: ClearOwnerOnDrop(&self.owner_tid),
            guard,
        }
    }

    pub(crate) fn is_held_by_current_thread(&self) -> bool {
        self.owner_tid.load(Ordering::SeqCst) == current_thread_uid()
    }

    /// Acquires the plugin runtime lock, blocking if another thread holds it.
    pub(crate) fn lock_blocking(&self) -> ManagedRuntimeGuard<'_> {
        let tid = current_thread_uid();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.make_guard(guard, tid)
    }

    /// Attempts to acquire the plugin runtime lock without waiting.
    pub(crate) fn try_lock_nonblocking(&self) -> Option<ManagedRuntimeGuard<'_>> {
        let tid = current_thread_uid();
        match self.inner.try_lock() {
            Ok(guard) => Some(self.make_guard(guard, tid)),
            Err(TryLockError::Poisoned(poisoned)) => {
                Some(self.make_guard(poisoned.into_inner(), tid))
            }
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Acquires the plugin runtime lock for `on_permission_check`.
    ///
    /// Wait-free skips **only** if the current thread already holds this exact plugin runtime
    /// (same-thread re-entrancy) or if waiting would form an AB-BA cycle across threads.
    /// Otherwise waits cleanly for any other thread to finish its hook so permission queries
    /// between separate plugins do not spuriously fall back to `Undefined`.
    pub(crate) fn try_lock_for_permission(&self) -> Option<ManagedRuntimeGuard<'_>> {
        let tid = current_thread_uid();
        loop {
            if self.owner_tid.load(Ordering::SeqCst) == tid {
                return None;
            }

            if let Some(guard) = self.try_lock_nonblocking() {
                return Some(guard);
            }

            let holder_tid = self.owner_tid.load(Ordering::SeqCst);
            if holder_tid == 0 {
                // Holder just acquired the mutex and is about to write `owner_tid`.
                std::thread::yield_now();
                continue;
            }
            if holder_tid == tid {
                return None;
            }

            let _wait_guard = {
                let mut graph = wait_graph().lock().unwrap_or_else(|e| e.into_inner());
                if would_cycle(&graph, tid, holder_tid) {
                    return None;
                }
                graph.insert(tid, Arc::clone(&self.owner_tid));
                WaitEntryGuard(tid)
            };

            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.owner_tid.store(tid, Ordering::SeqCst);
            return Some(ManagedRuntimeGuard {
                _clear_owner: ClearOwnerOnDrop(&self.owner_tid),
                guard,
            });
        }
    }
}

fn would_cycle(graph: &HashMap<u64, Arc<AtomicU64>>, self_tid: u64, initial_holder: u64) -> bool {
    let mut cursor = initial_holder;
    for _ in 0..MAX_WAIT_GRAPH_HOPS {
        if cursor == 0 {
            return false;
        }
        if cursor == self_tid {
            return true;
        }
        match graph.get(&cursor) {
            Some(next_owner) => {
                cursor = next_owner.load(Ordering::SeqCst);
            }
            None => return false,
        }
    }
    true
}
