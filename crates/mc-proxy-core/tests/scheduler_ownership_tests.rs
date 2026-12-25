use mc_proxy_core::event::EventBus;
use mc_proxy_core::registry::{PlayerInfo, PlayerSessionEvent, SessionRegistry};
use mc_proxy_core::router::Router;
use mc_proxy_core::scheduler::{Scheduler, TaskOwner};
use mc_proxy_core::wasm_plugin::WasmPluginManager;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

fn build_timer_plugin_wasm(plugin_id: &str, message: &str) -> Vec<u8> {
    let meta = format!(
        "{{\"id\":\"{plugin_id}\",\"name\":\"{plugin_id}\",\"version\":\"1.0.0\",\"abi_version\":1}}"
    );
    let msg_ptr = 2048usize;
    let meta_ptr = 1024usize;
    let wat = format!(
        r#"
        (module
            (import "env" "thredox_schedule_repeating" (func $sched_rep (param i32 i32 i32) (result i32)))
            (import "env" "thredox_broadcast" (func $broadcast (param i32 i32)))
            (memory (export "memory") 1)
            (data (i32.const {meta_ptr}) "{meta_escaped}")
            (data (i32.const {msg_ptr}) "{msg}")

            (func (export "thredox_plugin_meta") (result i64)
                (i64.or
                    (i64.shl (i64.const {meta_ptr}) (i64.const 32))
                    (i64.const {meta_len})
                )
            )

            (func (export "on_load")
                (drop (call $sched_rep (i32.const 5) (i32.const 15) (i32.const 7)))
            )

            (func (export "on_scheduled_task") (param $cb i32)
                (if (i32.eq (local.get $cb) (i32.const 7))
                    (then
                        (call $broadcast (i32.const {msg_ptr}) (i32.const {msg_len}))
                    )
                )
            )
        )
        "#,
        meta_escaped = meta.replace('"', "\\\""),
        meta_len = meta.len(),
        msg = message,
        msg_len = message.len(),
    );
    wat::parse_str(&wat).expect("compile timer WAT plugin")
}

async fn count_broadcasts(
    rx: &mut tokio::sync::mpsc::Receiver<PlayerSessionEvent>,
    needle_a: &str,
    needle_b: &str,
    window: Duration,
) -> (usize, usize) {
    let mut a = 0usize;
    let mut b = 0usize;
    let deadline = tokio::time::Instant::now() + window;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(20), rx.recv()).await {
            Ok(Some(PlayerSessionEvent::SendMessage(msg))) => {
                if msg == needle_a {
                    a += 1;
                } else if msg == needle_b {
                    b += 1;
                }
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => {}
        }
    }
    (a, b)
}

#[tokio::test]
async fn test_wasm_reload_and_shutdown_cancel_plugin_tasks_but_preserve_core_tasks() {
    let temp = tempfile::tempdir().expect("tempdir");
    let plugins_dir = temp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("create plugins dir");
    std::fs::write(
        plugins_dir.join("test_a.wasm"),
        build_timer_plugin_wasm("test-a", "tick-a"),
    )
    .expect("write test_a.wasm");

    let cfg = Arc::new(arc_swap::ArcSwap::from_pointee(
        mc_config::ProxyConfig::default(),
    ));
    let registry = Arc::new(SessionRegistry::new());
    let router = Arc::new(Router::new(cfg));
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());

    let (tx, mut rx) = tokio::sync::mpsc::channel(256);
    registry.register_session(
        PlayerInfo {
            uuid: Uuid::new_v4(),
            username: "SchedObserver".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:25565".parse().expect("addr"),
            ping_ms: 5,
        },
        tx,
    );

    let core_ticks = Arc::new(AtomicUsize::new(0));
    let core_ticks_ref = Arc::clone(&core_ticks);
    let core_handle = scheduler.schedule_repeating(
        Duration::from_millis(5),
        Duration::from_millis(15),
        move || {
            let ctr = Arc::clone(&core_ticks_ref);
            async move {
                ctr.fetch_add(1, Ordering::SeqCst);
            }
        },
    );
    assert_eq!(core_handle.owner(), &TaskOwner::Core);

    let wasm_manager = Arc::new(WasmPluginManager::new(
        plugins_dir.clone(),
        Arc::clone(&registry),
        router,
        event_bus,
        Arc::clone(&scheduler),
    ));
    assert_eq!(wasm_manager.load_plugins().await, 1);

    // Wait for both Core task and WASM Plugin("test-a") task to fire repeatedly.
    let mut plugin_ticks = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline
        && (core_ticks.load(Ordering::SeqCst) < 3 || plugin_ticks < 2)
    {
        let (a, _) = count_broadcasts(&mut rx, "tick-a", "", Duration::from_millis(30)).await;
        plugin_ticks += a;
    }
    assert!(core_ticks.load(Ordering::SeqCst) >= 3);
    assert!(plugin_ticks >= 2);
    assert_eq!(scheduler.active_count_for_owner(&TaskOwner::Core), 1);
    assert_eq!(
        scheduler.active_count_for_owner(&TaskOwner::Plugin("test-a".to_string())),
        1
    );

    // Remove test_a.wasm and hot-reload -> plugin task stops, Core task keeps running.
    std::fs::remove_file(plugins_dir.join("test_a.wasm")).expect("remove test_a.wasm");
    assert_eq!(wasm_manager.reload_plugins().await, 0);
    assert!(!core_handle.is_cancelled());
    assert_eq!(
        scheduler.active_count_for_owner(&TaskOwner::Plugin("test-a".to_string())),
        0
    );
    assert_eq!(scheduler.active_count_for_owner(&TaskOwner::Core), 1);

    let core_before = core_ticks.load(Ordering::SeqCst);
    let _ = count_broadcasts(&mut rx, "tick-a", "", Duration::from_millis(40)).await;
    while rx.try_recv().is_ok() {}
    let (after_a, _) = count_broadcasts(&mut rx, "tick-a", "", Duration::from_millis(90)).await;
    let core_after = core_ticks.load(Ordering::SeqCst);
    assert_eq!(after_a, 0, "reloaded-out plugin task must not keep firing");
    assert!(
        core_after > core_before + 2,
        "Core scheduler task must keep running across WASM reload ({core_before} -> {core_after})"
    );

    // Reload plugin back in, then call shutdown_plugins() -> Core task STILL survives shutdown_plugins().
    std::fs::write(
        plugins_dir.join("test_a.wasm"),
        build_timer_plugin_wasm("test-a", "tick-a"),
    )
    .expect("re-write test_a.wasm");
    assert_eq!(wasm_manager.reload_plugins().await, 1);
    wasm_manager.shutdown_plugins().await;
    assert!(!core_handle.is_cancelled());
    let core_pre_sd = core_ticks.load(Ordering::SeqCst);
    while rx.try_recv().is_ok() {}
    let (post_sd_a, _) = count_broadcasts(&mut rx, "tick-a", "", Duration::from_millis(90)).await;
    assert_eq!(post_sd_a, 0, "shutdown_plugins must cancel plugin task");
    assert!(
        core_ticks.load(Ordering::SeqCst) > core_pre_sd + 2,
        "shutdown_plugins must preserve Core scheduler tasks"
    );

    scheduler.cancel_all().await;
    assert!(core_handle.is_cancelled());
}

#[tokio::test]
async fn test_selective_cancel_by_owner_leaves_other_plugin_and_core_intact() {
    let temp = tempfile::tempdir().expect("tempdir");
    let plugins_dir = temp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("create plugins dir");
    std::fs::write(
        plugins_dir.join("plugin_a.wasm"),
        build_timer_plugin_wasm("plugin-a", "tick-a"),
    )
    .expect("write plugin_a.wasm");
    std::fs::write(
        plugins_dir.join("plugin_b.wasm"),
        build_timer_plugin_wasm("plugin-b", "tick-b"),
    )
    .expect("write plugin_b.wasm");

    let cfg = Arc::new(arc_swap::ArcSwap::from_pointee(
        mc_config::ProxyConfig::default(),
    ));
    let registry = Arc::new(SessionRegistry::new());
    let router = Arc::new(Router::new(cfg));
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());

    let (tx, mut rx) = tokio::sync::mpsc::channel(512);
    registry.register_session(
        PlayerInfo {
            uuid: Uuid::new_v4(),
            username: "MultiOwnerObs".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:25566".parse().expect("addr"),
            ping_ms: 5,
        },
        tx,
    );

    let core_ticks = Arc::new(AtomicUsize::new(0));
    let core_ref = Arc::clone(&core_ticks);
    let core_handle = scheduler.schedule_repeating(
        Duration::from_millis(5),
        Duration::from_millis(15),
        move || {
            let ctr = Arc::clone(&core_ref);
            async move {
                ctr.fetch_add(1, Ordering::SeqCst);
            }
        },
    );

    let direct_a_ticks = Arc::new(AtomicUsize::new(0));
    let da_ref = Arc::clone(&direct_a_ticks);
    let direct_a_oneshot =
        scheduler.schedule_for_owner("plugin-a", Duration::from_secs(30), move || {
            let ctr = Arc::clone(&da_ref);
            async move {
                ctr.fetch_add(1, Ordering::SeqCst);
            }
        });

    let direct_b_ticks = Arc::new(AtomicUsize::new(0));
    let db_ref = Arc::clone(&direct_b_ticks);
    let direct_b_handle = scheduler.schedule_repeating_for_owner(
        "plugin-b",
        Duration::from_millis(5),
        Duration::from_millis(15),
        move || {
            let ctr = Arc::clone(&db_ref);
            async move {
                ctr.fetch_add(1, Ordering::SeqCst);
            }
        },
    );

    let wasm_manager = Arc::new(WasmPluginManager::new(
        plugins_dir,
        Arc::clone(&registry),
        router,
        event_bus,
        Arc::clone(&scheduler),
    ));
    assert_eq!(wasm_manager.load_plugins().await, 2);

    let mut seen_a = 0usize;
    let mut seen_b = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline
        && (seen_a < 2 || seen_b < 2 || core_ticks.load(Ordering::SeqCst) < 3)
    {
        let (a, b) = count_broadcasts(&mut rx, "tick-a", "tick-b", Duration::from_millis(30)).await;
        seen_a += a;
        seen_b += b;
    }
    assert!(seen_a >= 2 && seen_b >= 2 && core_ticks.load(Ordering::SeqCst) >= 3);

    // Unload only plugin-a -> both WASM & direct "plugin-a" tasks stop; plugin-b + Core run uninterrupted!
    assert!(wasm_manager.unload_plugin("plugin-a").await);
    assert!(direct_a_oneshot.is_cancelled());
    assert_eq!(direct_a_ticks.load(Ordering::SeqCst), 0);
    assert!(!core_handle.is_cancelled());
    assert!(!direct_b_handle.is_cancelled());

    let core_before = core_ticks.load(Ordering::SeqCst);
    let direct_b_before = direct_b_ticks.load(Ordering::SeqCst);
    while rx.try_recv().is_ok() {}
    let (after_a, after_b) =
        count_broadcasts(&mut rx, "tick-a", "tick-b", Duration::from_millis(100)).await;
    assert_eq!(after_a, 0, "unloaded plugin-a timer must stop");
    assert!(
        after_b >= 2,
        "plugin-b WASM timer must keep running after plugin-a unload (got {after_b})"
    );
    assert!(
        direct_b_ticks.load(Ordering::SeqCst) > direct_b_before + 2,
        "plugin-b direct owner task must keep running"
    );
    assert!(
        core_ticks.load(Ordering::SeqCst) > core_before + 2,
        "Core task must keep running after plugin-a unload"
    );

    // Direct cancel_by_owner("plugin-b") stops only plugin-b while Core stays running.
    let cancelled_b = scheduler.cancel_by_owner("plugin-b").await;
    assert!(cancelled_b >= 2);
    assert!(direct_b_handle.is_cancelled());
    assert!(!core_handle.is_cancelled());

    let core_final_before = core_ticks.load(Ordering::SeqCst);
    while rx.try_recv().is_ok() {}
    let (_, final_b) =
        count_broadcasts(&mut rx, "tick-a", "tick-b", Duration::from_millis(90)).await;
    assert_eq!(final_b, 0, "cancelled plugin-b timer must stop");
    assert!(
        core_ticks.load(Ordering::SeqCst) > core_final_before + 2,
        "Core task must remain active after cancel_by_owner(\"plugin-b\")"
    );

    // cancel_all_plugin_tasks() cancels plugin-c while keeping Core repeating & one-shot alive.
    let core_oneshot_fired = Arc::new(AtomicUsize::new(0));
    let co_ref = Arc::clone(&core_oneshot_fired);
    let core_oneshot = scheduler.schedule(Duration::from_millis(40), move || {
        let ctr = Arc::clone(&co_ref);
        async move {
            ctr.fetch_add(1, Ordering::SeqCst);
        }
    });
    let plugin_c_handle =
        scheduler.schedule_for_owner("plugin-c", Duration::from_secs(30), || async {});
    assert_eq!(scheduler.cancel_all_plugin_tasks().await, 1);
    assert!(plugin_c_handle.is_cancelled());
    assert!(!core_handle.is_cancelled());
    assert!(!core_oneshot.is_cancelled());
    tokio::time::sleep(Duration::from_millis(70)).await;
    assert_eq!(core_oneshot_fired.load(Ordering::SeqCst), 1);

    scheduler.cancel_all().await;
}
