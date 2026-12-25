use super::exports::ExportedWasmHooks;
use super::runtime::WASM_FUEL_BUDGET;
use super::runtime_lock::{ManagedRuntimeGuard, ManagedWasmRuntime};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Upper bound on parallel `wasmi::Store` instances allocated for a single plugin.
pub const MAX_WASM_PARALLEL_INSTANCES: usize = 8;

/// Pool of `1..=MAX_WASM_PARALLEL_INSTANCES` independent WASM store+instance pairs for a plugin.
///
/// Plugins that do not export `thredox_plugin_parallel_instances` keep a pool of size `1`,
/// preserving full linear-memory statefulness across hooks. Stateless or high-traffic plugins
/// can export `thredox_plugin_parallel_instances() -> i32` (`2..=8`) to run hooks concurrently
/// without serializing on a single `Mutex`.
pub(crate) struct WasmInstancePool {
    instances: Vec<Arc<ManagedWasmRuntime>>,
    next_cursor: AtomicUsize,
    exported_hooks: ExportedWasmHooks,
}

impl WasmInstancePool {
    pub(crate) fn new(
        primary: Arc<ManagedWasmRuntime>,
        mut extras: Vec<Arc<ManagedWasmRuntime>>,
        exported_hooks: ExportedWasmHooks,
    ) -> Arc<Self> {
        let mut instances = Vec::with_capacity(1 + extras.len());
        instances.push(primary);
        instances.append(&mut extras);
        Arc::new(Self {
            instances,
            next_cursor: AtomicUsize::new(0),
            exported_hooks,
        })
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.instances.len()
    }

    #[inline]
    pub(crate) fn instances(&self) -> &[Arc<ManagedWasmRuntime>] {
        &self.instances
    }

    #[inline]
    pub(crate) fn exports_hook(&self, flag: ExportedWasmHooks) -> bool {
        self.exported_hooks.contains(flag)
    }

    /// Acquires an idle runtime instance when available, falling back to round-robin waiting.
    pub(crate) fn acquire(&self) -> ManagedRuntimeGuard<'_> {
        let count = self.instances.len();
        if count <= 1 {
            return self.instances[0].lock_blocking();
        }
        let start = self.next_cursor.fetch_add(1, Ordering::Relaxed) % count;
        for offset in 0..count {
            let candidate = &self.instances[(start + offset) % count];
            if let Some(guard) = candidate.try_lock_nonblocking() {
                return guard;
            }
        }
        for offset in 0..count {
            let candidate = &self.instances[(start + offset) % count];
            if !candidate.is_held_by_current_thread() {
                return candidate.lock_blocking();
            }
        }
        self.instances[start].lock_blocking()
    }

    /// Acquires an instance for `on_permission_check`, preferring free instances and avoiding deadlocks.
    pub(crate) fn try_acquire_for_permission(&self) -> Option<ManagedRuntimeGuard<'_>> {
        let count = self.instances.len();
        if count <= 1 {
            return self.instances[0].try_lock_for_permission();
        }
        let start = self.next_cursor.fetch_add(1, Ordering::Relaxed) % count;
        for offset in 0..count {
            let candidate = &self.instances[(start + offset) % count];
            if !candidate.is_held_by_current_thread() {
                if let Some(guard) = candidate.try_lock_nonblocking() {
                    return Some(guard);
                }
            }
        }
        for offset in 0..count {
            let candidate = &self.instances[(start + offset) % count];
            if let Some(guard) = candidate.try_lock_for_permission() {
                return Some(guard);
            }
        }
        None
    }
}

/// Evaluates optional `thredox_plugin_parallel_instances() -> i32`, clamped to `1..=MAX_WASM_PARALLEL_INSTANCES`.
pub(crate) fn read_parallel_instance_count(
    runtime: &Arc<ManagedWasmRuntime>,
) -> Result<usize, wasmi::Error> {
    let mut rt = runtime.lock_blocking();
    let _ = rt.store.set_fuel(WASM_FUEL_BUDGET);
    let Ok(func) = rt
        .instance
        .get_typed_func::<(), i32>(&rt.store, "thredox_plugin_parallel_instances")
    else {
        return Ok(1);
    };
    let raw = func.call(&mut rt.store, ())?;
    Ok(raw.clamp(1, MAX_WASM_PARALLEL_INSTANCES as i32) as usize)
}
