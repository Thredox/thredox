use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::Semaphore;

/// Maximum concurrent high-frequency or non-critical WASM offloads on Tokio's blocking pool.
/// Keeping this below Tokio's default 512 blocking thread cap prevents movement/packet floods
/// from starving critical permission checks, commands, and file I/O.
pub const MAX_INFLIGHT_WASM_BLOCKING: usize = 64;

static WASM_BLOCKING_SEMAPHORE: OnceLock<Arc<Semaphore>> = OnceLock::new();
static WASM_BLOCKING_OFFLOAD_COUNT: AtomicU64 = AtomicU64::new(0);
static WASM_BLOCKING_INFLIGHT: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WasmBlockingLane {
    /// Subject to `MAX_INFLIGHT_WASM_BLOCKING` backpressure (telemetry, movement, chat, timers).
    Bounded,
    /// Critical control-plane hook (commands, permission checks, login/kick routing).
    Critical,
}

fn blocking_semaphore() -> &'static Arc<Semaphore> {
    WASM_BLOCKING_SEMAPHORE.get_or_init(|| Arc::new(Semaphore::new(MAX_INFLIGHT_WASM_BLOCKING)))
}

struct InflightGuard;

impl InflightGuard {
    fn enter() -> Self {
        WASM_BLOCKING_INFLIGHT.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        WASM_BLOCKING_INFLIGHT.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Cumulative count of `spawn_blocking` tasks launched through the bounded WASM offload gate.
pub fn wasm_blocking_offload_count() -> u64 {
    WASM_BLOCKING_OFFLOAD_COUNT.load(Ordering::Relaxed)
}

/// Current number of active bounded WASM blocking tasks executing on Tokio's blocking pool.
pub fn inflight_wasm_blocking_count() -> usize {
    WASM_BLOCKING_INFLIGHT.load(Ordering::Acquire)
}

/// Offloads high-frequency WASM hook execution behind the `MAX_INFLIGHT_WASM_BLOCKING` gate.
pub(crate) async fn spawn_wasm_blocking_bounded<F, T>(f: F) -> Result<T, tokio::task::JoinError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let permit = Arc::clone(blocking_semaphore()).acquire_owned().await.ok();
    WASM_BLOCKING_OFFLOAD_COUNT.fetch_add(1, Ordering::Relaxed);
    let span = tracing::Span::current();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let _inflight = InflightGuard::enter();
        let _entered = span.enter();
        f()
    })
    .await
}

/// Dispatches a WASM blocking task on either the bounded lane or the critical control-plane lane.
pub(crate) async fn spawn_wasm_task<F, T>(
    lane: WasmBlockingLane,
    f: F,
) -> Result<T, tokio::task::JoinError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    match lane {
        WasmBlockingLane::Bounded => spawn_wasm_blocking_bounded(f).await,
        WasmBlockingLane::Critical => {
            WASM_BLOCKING_OFFLOAD_COUNT.fetch_add(1, Ordering::Relaxed);
            let span = tracing::Span::current();
            tokio::task::spawn_blocking(move || {
                let _entered = span.enter();
                f()
            })
            .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        inflight_wasm_blocking_count, spawn_wasm_blocking_bounded, wasm_blocking_offload_count,
        MAX_INFLIGHT_WASM_BLOCKING,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn bounded_gate_caps_inflight_and_tracks_offload_count() {
        assert_eq!(MAX_INFLIGHT_WASM_BLOCKING, 64);
        let before = wasm_blocking_offload_count();
        let val = spawn_wasm_blocking_bounded(|| 42u32).await.ok();
        assert_eq!(val, Some(42u32));
        assert!(wasm_blocking_offload_count() > before);

        let peak = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::with_capacity(80);
        for _ in 0..80 {
            let p = Arc::clone(&peak);
            let a = Arc::clone(&active);
            handles.push(tokio::spawn(async move {
                let _ = spawn_wasm_blocking_bounded(move || {
                    let cur = a.fetch_add(1, Ordering::AcqRel) + 1;
                    p.fetch_max(cur, Ordering::AcqRel);
                    std::thread::sleep(Duration::from_millis(25));
                    a.fetch_sub(1, Ordering::AcqRel);
                })
                .await;
            }));
        }
        for h in handles {
            let _ = h.await;
        }
        assert!(peak.load(Ordering::Acquire) <= MAX_INFLIGHT_WASM_BLOCKING);
        assert!(inflight_wasm_blocking_count() <= MAX_INFLIGHT_WASM_BLOCKING);
    }
}
