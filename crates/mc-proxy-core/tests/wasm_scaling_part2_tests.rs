use arc_swap::ArcSwap;
use futures_util::future::join_all;
use mc_config::ProxyConfig;
use mc_proxy_core::command::CommandRegistry;
use mc_proxy_core::event::{EventBus, ProxyEvent};
use mc_proxy_core::limbo::LimboManager;
use mc_proxy_core::permissions::{PermissionManager, PermissionProvider, PermissionTristate};
use mc_proxy_core::registry::{PlayerInfo, SessionRegistry, MAX_INTERNAL_QUEUE_CAPACITY};
use mc_proxy_core::router::Router;
use mc_proxy_core::scheduler::Scheduler;
use mc_proxy_core::wasm_plugin::{
    inflight_wasm_blocking_count, wasm_blocking_offload_count, LoadedWasmPlugin, WasmPluginManager,
    MAX_INFLIGHT_WASM_BLOCKING, MAX_WASM_PARALLEL_INSTANCES,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use uuid::Uuid;

/// Serializes tests in this file that inspect the process-global `wasm_blocking_offload_count()`.
static GLOBAL_OFFLOAD_COUNTER_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct TestHarness {
    registry: Arc<SessionRegistry>,
    event_bus: Arc<EventBus>,
    limbo_mgr: Arc<LimboManager>,
    perm_mgr: Arc<PermissionManager>,
    wasm_mgr: Arc<WasmPluginManager>,
}

fn test_harness(plugins_dir: &std::path::Path) -> TestHarness {
    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let limbo_mgr = Arc::new(LimboManager::new());
    let perm_mgr = Arc::new(PermissionManager::new());
    let cmd_registry = Arc::new(CommandRegistry::new());
    let wasm_mgr = Arc::new(WasmPluginManager::new(
        plugins_dir.to_path_buf(),
        Arc::clone(&registry),
        router,
        Arc::clone(&event_bus),
        scheduler,
    ));
    wasm_mgr.attach_host_services(cmd_registry, Arc::clone(&perm_mgr));
    wasm_mgr.set_limbo_manager(Arc::clone(&limbo_mgr));
    TestHarness {
        registry,
        event_bus,
        limbo_mgr,
        perm_mgr,
        wasm_mgr,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_unexported_hooks_fast_path_spawns_zero_blocking_tasks() {
    let _guard = GLOBAL_OFFLOAD_COUNTER_TEST_LOCK.lock().await;
    assert_eq!(MAX_INFLIGHT_WASM_BLOCKING, 64);

    let tmp = tempfile::tempdir().expect("tempdir");
    let TestHarness {
        event_bus,
        limbo_mgr,
        wasm_mgr,
        ..
    } = test_harness(tmp.path());

    // Plugin ONLY exports `on_limbo_spawn` — it deliberately does NOT export
    // `on_limbo_move`, `on_limbo_generic_packet`, `on_limbo_ground`, `on_limbo_teleport`,
    // `on_limbo_disconnect`, `on_permission_check`, `on_proxy_ping`, or `on_player_chat`.
    let wat_src = r#"
        (module
          (memory (export "memory") 1)
          (global $spawn_calls (mut i32) (i32.const 0))
          (func (export "on_limbo_spawn") (param i32 i32)
            (global.set $spawn_calls (i32.add (global.get $spawn_calls) (i32.const 1)))
          )
        )
    "#;
    let wasm = wat::parse_str(wat_src).expect("compile wat");
    let plugin = LoadedWasmPlugin::from_bytes("fastpath-only-spawn", "1.0.0", None, &wasm)
        .expect("load plugin");
    assert_eq!(plugin.instance_count(), 1);
    wasm_mgr.add_plugin(plugin);
    wasm_mgr.hook_limbo();
    wasm_mgr.hook_event_bus().await;

    let player_uuid = Uuid::new_v4();
    let before = wasm_blocking_offload_count();

    for step in 0..100 {
        limbo_mgr
            .dispatch_limbo_move_async(player_uuid, f64::from(step), 64.0, 0.0, 0.0, 0.0, true)
            .await;
        limbo_mgr
            .dispatch_limbo_generic_packet_async(player_uuid, 0x2A, &[1, 2, 3, 4])
            .await;
    }
    for tp in 0..10 {
        limbo_mgr
            .dispatch_limbo_teleport_async(player_uuid, tp)
            .await;
        limbo_mgr
            .dispatch_limbo_ground_async(player_uuid, tp % 2 == 0)
            .await;
    }
    limbo_mgr.dispatch_limbo_disconnect_async(player_uuid).await;

    let mut ping_ev = ProxyEvent::ProxyPing {
        motd: "FastPath Test".to_string(),
        max_players: 20,
        online_players: 1,
        sample_players: Vec::new(),
    };
    event_bus.post(&mut ping_ev).await;

    let mut chat_ev = ProxyEvent::PlayerChat {
        player_uuid,
        message: "hello".to_string(),
        is_signed: false,
        cancelled: false,
        modified_message: None,
    };
    event_bus.post(&mut chat_ev).await;
    let _ = wasm_mgr
        .check_async(player_uuid, "FastTester", "demo.perm")
        .await;

    assert_eq!(
        wasm_blocking_offload_count(),
        before,
        "unexported hooks must return in O(1) with zero spawn_blocking tasks"
    );
    assert_eq!(inflight_wasm_blocking_count(), 0);

    // Confirm that calling the one actually exported hook DOES offload once cleanly.
    limbo_mgr.dispatch_limbo_spawn_async(player_uuid, 1).await;
    assert_eq!(wasm_blocking_offload_count(), before + 1);
}

struct ParallelBarrierProvider {
    expected: usize,
    node_name: &'static str,
    state: Arc<(Mutex<usize>, Condvar)>,
    timed_out: Arc<AtomicBool>,
}

impl PermissionProvider for ParallelBarrierProvider {
    fn check(&self, _uuid: Uuid, _username: &str, node: &str) -> PermissionTristate {
        if node != self.node_name {
            return PermissionTristate::Undefined;
        }
        let (lock, cvar) = &*self.state;
        let mut arrived = lock.lock().unwrap_or_else(|e| e.into_inner());
        *arrived += 1;
        cvar.notify_all();
        let deadline = Instant::now() + Duration::from_secs(5);
        while *arrived < self.expected {
            let now = Instant::now();
            if now >= deadline {
                self.timed_out.store(true, Ordering::SeqCst);
                break;
            }
            let (guard, timeout_res) = cvar
                .wait_timeout(arrived, deadline.saturating_duration_since(now))
                .unwrap_or_else(|e| e.into_inner());
            arrived = guard;
            if timeout_res.timed_out() && *arrived < self.expected {
                self.timed_out.store(true, Ordering::SeqCst);
                break;
            }
        }
        PermissionTristate::Allow
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn test_parallel_instances_4_executes_concurrently_without_serialization() {
    let _guard = GLOBAL_OFFLOAD_COUNTER_TEST_LOCK.lock().await;

    let tmp = tempfile::tempdir().expect("tempdir");
    let TestHarness {
        registry,
        limbo_mgr,
        perm_mgr,
        wasm_mgr,
        ..
    } = test_harness(tmp.path());

    let barrier_state = Arc::new((Mutex::new(0usize), Condvar::new()));
    let timed_out = Arc::new(AtomicBool::new(false));
    perm_mgr.register_provider(Arc::new(ParallelBarrierProvider {
        expected: 4,
        node_name: "pool.barrier",
        state: Arc::clone(&barrier_state),
        timed_out: Arc::clone(&timed_out),
    }));

    // Node "pool.barrier" (12 bytes) placed at linear memory offset 0.
    let wat_src = r#"
        (module
          (import "env" "thredox_has_permission" (func $has_perm (param i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 0) "pool.barrier")
          (func (export "thredox_plugin_parallel_instances") (result i32)
            (i32.const 4)
          )
          (func (export "on_limbo_move")
            (param i32 f64 f64 f64 f32 f32 i32)
            (drop (call $has_perm (local.get 0) (i32.const 0) (i32.const 12)))
          )
        )
    "#;
    let wasm = wat::parse_str(wat_src).expect("compile wat");
    let plugin = LoadedWasmPlugin::from_bytes("parallel-limbo-pool", "1.0.0", None, &wasm)
        .expect("load parallel plugin");
    assert_eq!(plugin.instance_count(), 4);

    wasm_mgr.add_plugin(plugin);
    wasm_mgr.hook_limbo();

    let mut player_uuids = Vec::with_capacity(4);
    let mut rx_guards = Vec::with_capacity(4);
    for idx in 0..4usize {
        let uuid = Uuid::new_v4();
        let (tx, rx) = mpsc::channel(MAX_INTERNAL_QUEUE_CAPACITY);
        registry.register_session_with_protocol(
            PlayerInfo {
                uuid,
                username: format!("PoolTester{idx}"),
                current_server: "limbo".to_string(),
                client_addr: format!("127.0.0.1:{}", 44000 + idx).parse().expect("addr"),
                ping_ms: 0,
            },
            777,
            tx,
        );
        player_uuids.push(uuid);
        rx_guards.push(rx);
    }

    let dispatches = player_uuids.iter().enumerate().map(|(i, &uuid)| {
        let mgr = Arc::clone(&limbo_mgr);
        async move {
            mgr.dispatch_limbo_move_async(uuid, i as f64, 64.0, 0.0, 0.0, 0.0, true)
                .await;
        }
    });
    tokio::time::timeout(Duration::from_secs(6), join_all(dispatches))
        .await
        .expect("4 concurrent on_limbo_move calls must complete without mutex serialization");

    assert!(
        !timed_out.load(Ordering::SeqCst),
        "all 4 WASM calls must reach the permission barrier simultaneously across pool instances"
    );
    let arrived = *barrier_state.0.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(arrived, 4);
}

#[test]
fn test_parallel_instance_count_clamping_and_single_default() {
    let default_wat = r#"
        (module
          (memory (export "memory") 1)
          (global $counter (mut i32) (i32.const 0))
          (func (export "on_load")
            (global.set $counter (i32.add (global.get $counter) (i32.const 1)))
          )
        )
    "#;
    let p_default = LoadedWasmPlugin::from_bytes(
        "default-single",
        "1.0.0",
        None,
        &wat::parse_str(default_wat).expect("wat"),
    )
    .expect("load default");
    assert_eq!(p_default.instance_count(), 1);

    let clamped_high_wat = r#"
        (module
          (memory (export "memory") 1)
          (func (export "thredox_plugin_parallel_instances") (result i32)
            (i32.const 99)
          )
        )
    "#;
    let p_high = LoadedWasmPlugin::from_bytes(
        "clamped-high",
        "1.0.0",
        None,
        &wat::parse_str(clamped_high_wat).expect("wat"),
    )
    .expect("load high");
    assert_eq!(p_high.instance_count(), MAX_WASM_PARALLEL_INSTANCES);

    let clamped_low_wat = r#"
        (module
          (memory (export "memory") 1)
          (func (export "thredox_plugin_parallel_instances") (result i32)
            (i32.const -5)
          )
        )
    "#;
    let p_low = LoadedWasmPlugin::from_bytes(
        "clamped-low",
        "1.0.0",
        None,
        &wat::parse_str(clamped_low_wat).expect("wat"),
    )
    .expect("load low");
    assert_eq!(p_low.instance_count(), 1);
}
