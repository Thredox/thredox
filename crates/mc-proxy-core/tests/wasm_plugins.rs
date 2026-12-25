mod common;

use arc_swap::ArcSwap;
use mc_config::ProxyConfig;
use mc_proxy_core::{PlayerInfo, Router, SessionRegistry};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use uuid::Uuid;

fn ensure_dist_wasm_path(file_name: &str) -> PathBuf {
    static WASM_BUILD_ONCE: OnceLock<Result<(), String>> = OnceLock::new();

    let build_res = WASM_BUILD_ONCE.get_or_init(|| {
        let required = [
            "thredox-hub.wasm",
            "thredox-maintenance.wasm",
            "thredox-announcer.wasm",
            "thredox-limbo-example.wasm",
        ];
        if required
            .iter()
            .all(|name| common::dist_wasm_path(name).is_file())
        {
            return Ok(());
        }

        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let plugins_dir = repo_root.join("plugins-examples");
        let manifest_path = plugins_dir.join("Cargo.toml");
        let dist_dir = plugins_dir.join("dist");
        let target_dir = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .map(|p| {
                if p.is_relative() {
                    repo_root.join(p)
                } else {
                    p
                }
            })
            .unwrap_or_else(|| plugins_dir.join("target"));

        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let output = std::process::Command::new(cargo)
            .current_dir(&repo_root)
            .args(["build", "--manifest-path"])
            .arg(&manifest_path)
            .args(["--target", "wasm32-unknown-unknown", "--release"])
            .output()
            .map_err(|e| format!("failed to spawn cargo build for plugins-examples: {e}"))?;

        if !output.status.success() {
            return Err(format!(
                "cargo build for plugins-examples failed (status {}):\nstdout:\n{}\nstderr:\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ));
        }

        std::fs::create_dir_all(&dist_dir)
            .map_err(|e| format!("failed creating {}: {e}", dist_dir.display()))?;

        let release_dir = target_dir.join("wasm32-unknown-unknown").join("release");
        for (src_name, dst_name) in [
            ("thredox_hub.wasm", "thredox-hub.wasm"),
            ("thredox_maintenance.wasm", "thredox-maintenance.wasm"),
            ("thredox_announcer.wasm", "thredox-announcer.wasm"),
            ("thredox_limbo_example.wasm", "thredox-limbo-example.wasm"),
        ] {
            let src = release_dir.join(src_name);
            let dst = dist_dir.join(dst_name);
            std::fs::copy(&src, &dst).map_err(|e| {
                format!("failed copying {} -> {}: {e}", src.display(), dst.display())
            })?;
        }

        Ok(())
    });

    if let Err(err) = build_res {
        panic!("failed building example WASM plugins: {err}");
    }

    common::dist_wasm_path(file_name)
}

#[tokio::test]
async fn test_wasm_plugin_loads_runs_and_enforces_fuel_sandbox() {
    use mc_proxy_core::wasm_plugin::LoadedWasmPlugin;
    use std::sync::Arc;

    let wat_code = r#"
        (module
            (import "env" "thredox_log" (func $log (param i32 i32 i32)))
            (import "env" "thredox_get_online_count" (func $get_count (result i32)))
            (import "env" "thredox_cancel_event" (func $cancel))
            (memory (export "memory") 1)
            (data (i32.const 0) "Hello from Test WASM Plugin!")

            (func (export "on_load") (result i32)
                ;; Call thredox_log(2, 0, 28) -> Info level "Hello from Test WASM Plugin!"
                (call $log (i32.const 2) (i32.const 0) (i32.const 28))
                ;; Call thredox_get_online_count()
                (drop (call $get_count))
                (i32.const 0)
            )

            (func (export "on_pre_login") (result i32)
                ;; Call thredox_cancel_event()
                (call $cancel)
                (i32.const 1)
            )

            (func (export "infinite_loop") (result i32)
                (loop $loop
                    (br $loop)
                )
                (i32.const 0)
            )
        )
    "#;

    let wasm_bytes = wat::parse_str(wat_code).expect("compile WAT to wasm bytes");

    let plugin = LoadedWasmPlugin::from_bytes("test-wasm", "1.0.0", None, &wasm_bytes)
        .expect("instantiate plugin from bytes");

    let config = Arc::new(arc_swap::ArcSwap::from_pointee(
        mc_config::ProxyConfig::default(),
    ));
    let router = Arc::new(mc_proxy_core::router::Router::new(config));
    let registry = Arc::new(mc_proxy_core::registry::SessionRegistry::new());

    // 1. Execute on_load
    let cancelled = plugin
        .call_hook("on_load", registry.clone(), router.clone())
        .expect("call on_load");
    assert!(!cancelled, "on_load should not cancel events");

    // 2. Execute on_pre_login (verifying thredox_cancel_event works)
    let cancelled = plugin
        .call_hook("on_pre_login", registry.clone(), router.clone())
        .expect("call on_pre_login");
    assert!(
        cancelled,
        "on_pre_login must cancel event via thredox_cancel_event()"
    );

    // 3. Execute infinite_loop (verifying fuel limit aborts execution without crashing proxy)
    let loop_result = plugin.call_hook("infinite_loop", registry.clone(), router.clone());
    assert!(
        loop_result.is_err(),
        "Infinite loop must be halted by fuel sandbox limit!"
    );
    let err = loop_result.unwrap_err();
    let err_str = format!("{:?}", err);
    assert!(
        err_str.contains("Fuel") || err_str.contains("Trap") || err_str.contains("exhausted"),
        "Error must indicate fuel exhaustion: {}",
        err_str
    );
}

#[tokio::test]
async fn test_scheduler_delay_repeat_and_cancel() {
    use mc_proxy_core::scheduler::Scheduler;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    let counter = Arc::new(AtomicUsize::new(0));
    let c = counter.clone();

    let handle = Scheduler::build_task(move || {
        let cnt = c.clone();
        async move {
            cnt.fetch_add(1, Ordering::SeqCst);
        }
    })
    .delay(Duration::from_millis(50))
    .repeat(Duration::from_millis(50))
    .schedule();

    tokio::time::sleep(Duration::from_millis(180)).await;
    let val_before = counter.load(Ordering::SeqCst);
    assert!(val_before >= 2, "Task should have ticked at least twice");

    handle.cancel();
    assert!(handle.is_cancelled());

    tokio::time::sleep(Duration::from_millis(120)).await;
    let val_after = counter.load(Ordering::SeqCst);
    assert_eq!(
        val_before, val_after,
        "Task must not execute after handle is cancelled!"
    );
}

#[tokio::test]
async fn test_scheduler_wired_to_plugin_manager_and_cancels_on_shutdown() {
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::scheduler::Scheduler;
    use std::time::Duration;

    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_manager = PluginManager::new(event_bus, scheduler.clone());

    let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = counter.clone();

    let task = scheduler
        .spawn(
            Scheduler::build_task(move || {
                let c_inner = c.clone();
                async move {
                    c_inner.fetch_add(1, Ordering::SeqCst);
                }
            })
            .delay(Duration::from_millis(5))
            .repeat(Duration::from_millis(10)),
        )
        .await;

    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    while counter.load(Ordering::SeqCst) < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(counter.load(Ordering::SeqCst) >= 2);

    // Cancel all via plugin_manager scheduler
    plugin_manager.scheduler().cancel_all().await;
    assert!(task.is_cancelled());

    let stopped_count = counter.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(25)).await;
    assert_eq!(counter.load(Ordering::SeqCst), stopped_count);
}

#[tokio::test]
async fn test_wasm_scheduler_actually_invokes_exported_callback() {
    use mc_proxy_core::registry::{PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::Router;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::wasm_plugin::LoadedWasmPlugin;
    use std::sync::Arc;
    use std::time::Duration;
    use uuid::Uuid;

    let wat_code = r#"
        (module
            (import "env" "thredox_schedule_once" (func $schedule_once (param i32 i32) (result i32)))
            (import "env" "thredox_broadcast" (func $broadcast (param i32 i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "timer_fired_42")

            (func (export "on_load") (result i32)
                ;; Schedule callback_id 42 after 20ms
                (drop (call $schedule_once (i32.const 20) (i32.const 42)))
                (i32.const 0)
            )

            (func (export "on_scheduled_task") (param $id i32)
                ;; If callback id == 42, broadcast message "timer_fired_42"
                (if (i32.eq (local.get $id) (i32.const 42))
                    (then
                        (call $broadcast (i32.const 0) (i32.const 14))
                    )
                )
            )
        )
    "#;

    let wasm_bytes = wat::parse_str(wat_code).expect("compile WAT to wasm bytes");
    let plugin = LoadedWasmPlugin::from_bytes("timer-test-plugin", "1.0.0", None, &wasm_bytes)
        .expect("instantiate wasm plugin");

    let cfg = Arc::new(arc_swap::ArcSwap::from_pointee(
        mc_config::ProxyConfig::default(),
    ));
    let registry = Arc::new(SessionRegistry::new());
    let router = Arc::new(Router::new(cfg.clone()));
    let scheduler = Arc::new(Scheduler::new());

    // Register a mock player on the registry to receive broadcast
    let test_uuid = Uuid::new_v4();
    let (tx, mut rx) = tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        mc_proxy_core::registry::PlayerInfo {
            uuid: test_uuid,
            username: "TestBot".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:12345".parse().unwrap(),
            ping_ms: 10,
        },
        tx,
    );

    // Call on_load with services which triggers thredox_schedule_once(20, 42)
    plugin
        .call_hook_with_services(
            "on_load",
            registry.clone(),
            router.clone(),
            Some(scheduler.clone()),
            None,
        )
        .expect("call on_load");

    // Wait for the scheduled timer to fire in the background
    let event = tokio::time::timeout(Duration::from_millis(800), rx.recv())
        .await
        .expect("timer callback should trigger within timeout")
        .expect("receive message");

    match event {
        PlayerSessionEvent::SendMessage(msg) => {
            assert_eq!(
                msg, "timer_fired_42",
                "WASM on_scheduled_task must have run and broadcast the payload!"
            );
        }
        other => panic!("Unexpected event from broadcast: {:?}", other),
    }
}

#[tokio::test]
async fn test_wasm_extended_host_api_server_title_actionbar_kick() {
    use mc_proxy_core::registry::{PlayerInfo, PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::Router;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::wasm_plugin::LoadedWasmPlugin;

    let wat_code = r#"
        (module
            (import "env" "thredox_get_player_server" (func $get_srv (param i32 i32 i32) (result i32)))
            (import "env" "thredox_send_title" (func $send_title (param i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
            (import "env" "thredox_send_actionbar" (func $send_actionbar (param i32 i32 i32) (result i32)))
            (import "env" "thredox_kick_player" (func $kick (param i32 i32 i32) (result i32)))
            (import "env" "thredox_cancel_event" (func $cancel))
            (memory (export "memory") 1)
            ;; 0..16: Target player UUID bytes [1..=16]
            (data (i32.const 0) "\01\02\03\04\05\06\07\08\09\0a\0b\0c\0d\0e\0f\10")
            ;; 16..32: Missing player UUID bytes [99; 16]
            (data (i32.const 16) "\63\63\63\63\63\63\63\63\63\63\63\63\63\63\63\63")
            ;; 32..39: "Welcome" (7)
            (data (i32.const 32) "Welcome")
            ;; 48..56: "To Lobby" (8)
            (data (i32.const 48) "To Lobby")
            ;; 64..76: "Boost Active" (12)
            (data (i32.const 64) "Boost Active")
            ;; 80..91: "Maintenance" (11)
            (data (i32.const 80) "Maintenance")
            ;; 256..320: Scratch output buffer for server name ("skyblock" = 8 bytes)

            (func (export "on_load") (result i32)
                (local $srv_len i32)
                ;; 1. Lookup missing UUID -> must return -1
                (if (i32.ne (call $get_srv (i32.const 16) (i32.const 256) (i32.const 64)) (i32.const -1))
                    (then (call $cancel))
                )
                ;; 2. Lookup target player -> must return 8 ("skyblock")
                (local.set $srv_len (call $get_srv (i32.const 0) (i32.const 256) (i32.const 64)))
                (if (i32.ne (local.get $srv_len) (i32.const 8))
                    (then (call $cancel))
                )
                ;; Verify first byte 's' (0x73) and last byte 'k' (0x6B)
                (if (i32.ne (i32.load8_u (i32.const 256)) (i32.const 0x73))
                    (then (call $cancel))
                )
                (if (i32.ne (i32.load8_u (i32.const 263)) (i32.const 0x6B))
                    (then (call $cancel))
                )
                ;; 3. Send Title("Welcome", "To Lobby", 10, 40, 10)
                (if (i32.ne (call $send_title (i32.const 0) (i32.const 32) (i32.const 7) (i32.const 48) (i32.const 8) (i32.const 10) (i32.const 40) (i32.const 10)) (i32.const 1))
                    (then (call $cancel))
                )
                ;; 4. Send ActionBar("Boost Active")
                (if (i32.ne (call $send_actionbar (i32.const 0) (i32.const 64) (i32.const 12)) (i32.const 1))
                    (then (call $cancel))
                )
                ;; 5. Kick Player("Maintenance")
                (if (i32.ne (call $kick (i32.const 0) (i32.const 80) (i32.const 11)) (i32.const 1))
                    (then (call $cancel))
                )
                (i32.const 0)
            )
        )
    "#;

    let wasm_bytes = wat::parse_str(wat_code).expect("compile WAT");
    let plugin =
        LoadedWasmPlugin::from_bytes("ext-api-wasm", "1.0.0", None, &wasm_bytes).expect("load");

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg));
    let registry = Arc::new(SessionRegistry::new());
    let scheduler = Arc::new(Scheduler::new());

    let target_uuid = Uuid::from_bytes([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
    let (tx, mut rx) = tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: target_uuid,
            username: "WasmTarget".to_string(),
            current_server: "skyblock".to_string(),
            client_addr: "127.0.0.1:42000".parse().expect("addr"),
            ping_ms: 12,
        },
        tx,
    );

    let cancelled = plugin
        .call_hook_with_services("on_load", registry, router, Some(scheduler), None)
        .expect("call on_load");
    assert!(
        !cancelled,
        "WASM module should not cancel when all host API assertions pass"
    );

    match rx.try_recv().expect("title event") {
        PlayerSessionEvent::SendTitle {
            title,
            subtitle,
            fade_in,
            stay,
            fade_out,
        } => {
            assert_eq!(title, "Welcome");
            assert_eq!(subtitle.as_deref(), Some("To Lobby"));
            assert_eq!(fade_in, Some(10));
            assert_eq!(stay, Some(40));
            assert_eq!(fade_out, Some(10));
        }
        other => panic!("Expected SendTitle, got {other:?}"),
    }

    match rx.try_recv().expect("actionbar event") {
        PlayerSessionEvent::SendActionBar(msg) => assert_eq!(msg, "Boost Active"),
        other => panic!("Expected SendActionBar, got {other:?}"),
    }

    match rx.try_recv().expect("kick event") {
        PlayerSessionEvent::Kick(reason) => assert_eq!(reason, "Maintenance"),
        other => panic!("Expected Kick, got {other:?}"),
    }
}

#[tokio::test]
async fn test_wasm_abi_v1_metadata_and_sandbox_path_traversal_blocked() {
    use mc_proxy_core::wasm_plugin::{LoadedWasmPlugin, WASM_ABI_VERSION};

    // 1. Load real compiled thredox-hub.wasm and verify ABI v1 metadata
    let hub_wasm =
        std::fs::read(ensure_dist_wasm_path("thredox-hub.wasm")).expect("read thredox-hub.wasm");
    let tmp = tempfile::tempdir().expect("tempdir");
    let hub_plugin = LoadedWasmPlugin::from_bytes_with_plugins_dir(
        "fallback",
        "0.0.0",
        None,
        &hub_wasm,
        tmp.path().to_path_buf(),
    )
    .expect("load real thredox-hub.wasm");

    assert_eq!(hub_plugin.id, "thredox-hub");
    assert_eq!(hub_plugin.name, "Thredox Hub");
    assert_eq!(hub_plugin.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(hub_plugin.author, "Thredox Contributors");
    assert!(!hub_plugin.description.is_empty());
    assert_eq!(hub_plugin.abi_version, WASM_ABI_VERSION);

    // 2. Reject incompatible abi_version in thredox_plugin_meta
    let bad_abi_wat = r#"
        (module
            (memory (export "memory") 1)
            (data (i32.const 1024) "{\"id\":\"bad-abi\",\"name\":\"Bad\",\"version\":\"1.0.0\",\"abi_version\":99}")
            (func (export "thredox_plugin_meta") (result i64)
                ;; (1024 << 32) | 67
                (i64.or
                    (i64.shl (i64.const 1024) (i64.const 32))
                    (i64.const 67)
                )
            )
        )
    "#;
    let bad_wasm = wat::parse_str(bad_abi_wat).expect("compile bad abi wat");
    let bad_res = LoadedWasmPlugin::from_bytes("bad", "1.0.0", None, &bad_wasm);
    assert!(
        bad_res.is_err(),
        "Plugin with mismatched abi_version=99 must be rejected"
    );

    // 3. Sandbox path traversal jail tests on thredox_config_read / thredox_config_write
    let traversal_wat = r#"
        (module
            (import "env" "thredox_config_read" (func $cfg_read (param i32 i32 i32 i32) (result i32)))
            (import "env" "thredox_config_write" (func $cfg_write (param i32 i32 i32 i32) (result i32)))
            (import "env" "thredox_cancel_event" (func $cancel))
            (memory (export "memory") 1)

            (data (i32.const 0) "../proxy.toml")         ;; 13 bytes
            (data (i32.const 32) "/etc/passwd")          ;; 11 bytes
            (data (i32.const 64) "..\\secret")           ;; 9 bytes
            (data (i32.const 96) "C:\\win.ini")          ;; 10 bytes
            (data (i32.const 128) "sub/file.txt")        ;; 12 bytes
            (data (i32.const 160) "config.txt")          ;; 10 bytes
            (data (i32.const 192) "hello=world")         ;; 11 bytes

            (func (export "on_load") (result i32)
                ;; All traversal / absolute / subdir reads must return -1
                (if (i32.ne (call $cfg_read (i32.const 0) (i32.const 13) (i32.const 512) (i32.const 256)) (i32.const -1))
                    (then (call $cancel))
                )
                (if (i32.ne (call $cfg_read (i32.const 32) (i32.const 11) (i32.const 512) (i32.const 256)) (i32.const -1))
                    (then (call $cancel))
                )
                (if (i32.ne (call $cfg_read (i32.const 64) (i32.const 9) (i32.const 512) (i32.const 256)) (i32.const -1))
                    (then (call $cancel))
                )
                (if (i32.ne (call $cfg_read (i32.const 96) (i32.const 10) (i32.const 512) (i32.const 256)) (i32.const -1))
                    (then (call $cancel))
                )
                (if (i32.ne (call $cfg_read (i32.const 128) (i32.const 12) (i32.const 512) (i32.const 256)) (i32.const -1))
                    (then (call $cancel))
                )
                ;; Traversal writes must also return -1
                (if (i32.ne (call $cfg_write (i32.const 0) (i32.const 13) (i32.const 192) (i32.const 11)) (i32.const -1))
                    (then (call $cancel))
                )
                (if (i32.ne (call $cfg_write (i32.const 64) (i32.const 9) (i32.const 192) (i32.const 11)) (i32.const -1))
                    (then (call $cancel))
                )
                ;; Valid filename inside sandbox succeeds (returns 11 bytes written/read)
                (if (i32.ne (call $cfg_write (i32.const 160) (i32.const 10) (i32.const 192) (i32.const 11)) (i32.const 11))
                    (then (call $cancel))
                )
                (if (i32.ne (call $cfg_read (i32.const 160) (i32.const 10) (i32.const 512) (i32.const 256)) (i32.const 11))
                    (then (call $cancel))
                )
                (i32.const 0)
            )
        )
    "#;
    let trav_wasm = wat::parse_str(traversal_wat).expect("compile traversal wat");
    let trav_plugin = LoadedWasmPlugin::from_bytes_with_plugins_dir(
        "sandbox-tester",
        "1.0.0",
        None,
        &trav_wasm,
        tmp.path().to_path_buf(),
    )
    .expect("load traversal wat");

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg));
    let registry = Arc::new(SessionRegistry::new());
    let cancelled = trav_plugin
        .call_hook("on_load", registry, router)
        .expect("call on_load");
    assert!(
        !cancelled,
        "All path traversal attempts must return -1 while sandboxed config.txt succeeds"
    );
    assert!(
        tmp.path().join("sandbox-tester/config.txt").exists(),
        "Valid file must be isolated under plugins/<plugin_id>/config.txt"
    );
    assert!(!tmp.path().join("proxy.toml").exists());
}

#[tokio::test]
async fn test_wasm_real_hub_plugin_command_and_server_switch() {
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::PlayerSessionEvent;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::wasm_plugin::WasmPluginManager;
    use mc_proxy_core::{CommandAction, CommandEngine};

    let tmp = tempfile::tempdir().expect("tempdir");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    std::fs::copy(
        ensure_dist_wasm_path("thredox-hub.wasm"),
        plugins_dir.join("thredox-hub.wasm"),
    )
    .expect("copy thredox-hub.wasm");

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));
    let wasm_mgr = Arc::new(WasmPluginManager::new(
        plugins_dir.clone(),
        registry.clone(),
        router.clone(),
        event_bus,
        scheduler,
    ));
    wasm_mgr.hook_event_bus().await;
    plugin_mgr.set_wasm_manager(wasm_mgr.clone());
    assert_eq!(wasm_mgr.load_plugins().await, 1);

    let engine = CommandEngine::new(cfg, router, registry.clone(), plugin_mgr);
    assert!(engine.has_root("hub"));
    assert!(engine.has_root("lobby"));
    assert!(
        plugins_dir.join("thredox-hub/config.txt").exists(),
        "thredox-hub must create default config.txt in its sandboxed folder"
    );

    // /thredox plugins displays rich metadata
    match engine.execute(&CommandSource::Console, "/thredox plugins") {
        CommandAction::Reply(msg) => {
            assert!(msg.contains("Thredox Hub"));
            assert!(msg.contains("thredox-hub"));
            assert!(msg.contains(env!("CARGO_PKG_VERSION")));
            assert!(msg.contains("Thredox Contributors"));
        }
        other => panic!("Expected Reply from /thredox plugins, got {other:?}"),
    }

    // Player on "survival" runs /hub -> switches to "lobby" + title + actionbar + reply
    let p1_uuid = Uuid::new_v4();
    let (tx1, mut rx1) = tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: p1_uuid,
            username: "SurvivalPlayer".to_string(),
            current_server: "survival".to_string(),
            client_addr: "127.0.0.1:45001".parse().unwrap(),
            ping_ms: 10,
        },
        tx1,
    );
    let src1 = CommandSource::Player {
        uuid: p1_uuid,
        username: "SurvivalPlayer".to_string(),
        current_server: "survival".to_string(),
        protocol_version: 777,
    };
    match engine.execute(&src1, "/hub") {
        CommandAction::Reply(msg) => assert!(msg.contains("lobby")),
        other => panic!("Expected Reply from /hub, got {other:?}"),
    }
    let mut saw_switch = false;
    let mut saw_title = false;
    while let Ok(ev) = rx1.try_recv() {
        match ev {
            PlayerSessionEvent::SwitchServer(target) => {
                assert_eq!(target, "lobby");
                saw_switch = true;
            }
            PlayerSessionEvent::SendTitle { title, .. } => {
                assert!(title.contains("Welcome to the lobby"));
                saw_title = true;
            }
            _ => {}
        }
    }
    assert!(saw_switch, "/hub must send SwitchServer('lobby')");
    assert!(saw_title, "/hub must send welcome title");

    // Player already on "lobby" runs /lobby -> warning, NO server switch
    let p2_uuid = Uuid::new_v4();
    let (tx2, mut rx2) = tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: p2_uuid,
            username: "LobbyPlayer".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:45002".parse().unwrap(),
            ping_ms: 8,
        },
        tx2,
    );
    let src2 = CommandSource::Player {
        uuid: p2_uuid,
        username: "LobbyPlayer".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 777,
    };
    match engine.execute(&src2, "/lobby") {
        CommandAction::Reply(msg) => assert!(msg.contains("already in the lobby (lobby)")),
        other => panic!("Expected already-in-lobby reply, got {other:?}"),
    }
    let mut p2_switched = false;
    let mut p2_actionbar = false;
    while let Ok(ev) = rx2.try_recv() {
        match ev {
            PlayerSessionEvent::SwitchServer(_) => p2_switched = true,
            PlayerSessionEvent::SendActionBar(msg) if msg.contains("already in the lobby") => {
                p2_actionbar = true;
            }
            _ => {}
        }
    }
    assert!(!p2_switched, "Player already in hub must NOT switch");
    assert!(p2_actionbar, "Player already in hub must get actionbar");
}

#[tokio::test]
async fn test_wasm_real_maintenance_plugin_mutates_motd_and_blocks_login() {
    use mc_proxy_core::event::{EventBus, ProxyEvent};
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::PlayerSessionEvent;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::wasm_plugin::WasmPluginManager;
    use mc_proxy_core::{CommandAction, CommandEngine};

    let tmp = tempfile::tempdir().expect("tempdir");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    std::fs::copy(
        ensure_dist_wasm_path("thredox-maintenance.wasm"),
        plugins_dir.join("thredox-maintenance.wasm"),
    )
    .expect("copy thredox-maintenance.wasm");

    let mut proxy_cfg = ProxyConfig::default();
    proxy_cfg.permissions.admin_users = vec!["AdminUser".to_string()];
    let cfg = Arc::new(ArcSwap::from_pointee(proxy_cfg));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));
    let wasm_mgr = Arc::new(WasmPluginManager::new(
        plugins_dir,
        registry.clone(),
        router.clone(),
        event_bus.clone(),
        scheduler,
    ));
    wasm_mgr.hook_event_bus().await;
    plugin_mgr.set_wasm_manager(wasm_mgr.clone());
    assert_eq!(wasm_mgr.load_plugins().await, 1);

    let engine = CommandEngine::new(cfg, router, registry.clone(), plugin_mgr);
    assert!(engine.has_root("maintenance"));
    assert!(!engine.has_root("bakim"));

    // Register online non-whitelisted player
    let steve_uuid = Uuid::new_v4();
    let (steve_tx, mut steve_rx) =
        tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: steve_uuid,
            username: "RandomSteve".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:46001".parse().unwrap(),
            ping_ms: 15,
        },
        steve_tx,
    );

    // Non-admin player cannot toggle maintenance
    let non_admin = CommandSource::Player {
        uuid: steve_uuid,
        username: "RandomSteve".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 777,
    };
    match engine.execute(&non_admin, "/maintenance on") {
        CommandAction::Reply(msg) => assert!(msg.contains("permission to use this command")),
        other => panic!("Expected permission denial, got {other:?}"),
    }

    // 1. Enable maintenance via console
    match engine.execute(&CommandSource::Console, "/maintenance on") {
        CommandAction::Reply(msg) => assert!(msg.contains("ENABLED")),
        other => panic!("Expected maintenance enabled reply, got {other:?}"),
    }
    match steve_rx.try_recv().expect("non-whitelisted player kick") {
        PlayerSessionEvent::Kick(reason) => assert!(reason.contains("maintenance mode")),
        other => panic!("Expected Kick event, got {other:?}"),
    }

    // 2. ProxyPing MOTD is mutated to gradient maintenance banner
    let mut ping_ev = ProxyEvent::ProxyPing {
        motd: "Normal MOTD".to_string(),
        max_players: 100,
        online_players: 0,
        sample_players: Vec::new(),
    };
    event_bus.post(&mut ping_ev).await;
    match ping_ev {
        ProxyEvent::ProxyPing { motd, .. } => {
            assert_eq!(
                motd,
                "<gradient:#ff5555:#ffaa00>Thredox Maintenance Mode Active</gradient>"
            );
        }
        _ => panic!("Expected ProxyPing"),
    }

    // 3. PreLogin blocks non-whitelisted player with custom deny_reason
    let mut login_blocked = ProxyEvent::PreLogin {
        username: "RandomSteve".to_string(),
        client_addr: "127.0.0.1:46002".parse().unwrap(),
        allowed: true,
        deny_reason: None,
    };
    event_bus.post(&mut login_blocked).await;
    match login_blocked {
        ProxyEvent::PreLogin {
            allowed,
            deny_reason,
            ..
        } => {
            assert!(!allowed);
            assert!(deny_reason
                .unwrap_or_default()
                .contains("under maintenance"));
        }
        _ => panic!("Expected PreLogin"),
    }

    // 4. Add AdminUser to whitelist -> PreLogin allowed
    match engine.execute(&CommandSource::Console, "/maintenance add AdminUser") {
        CommandAction::Reply(msg) => assert!(msg.contains("AdminUser")),
        other => panic!("Expected whitelist add reply, got {other:?}"),
    }
    let mut login_whitelisted = ProxyEvent::PreLogin {
        username: "AdminUser".to_string(),
        client_addr: "127.0.0.1:46003".parse().unwrap(),
        allowed: true,
        deny_reason: None,
    };
    event_bus.post(&mut login_whitelisted).await;
    match login_whitelisted {
        ProxyEvent::PreLogin { allowed, .. } => assert!(allowed),
        _ => panic!("Expected PreLogin"),
    }

    // 5. Turn maintenance off -> MOTD and PreLogin return to normal
    match engine.execute(&CommandSource::Console, "/maintenance off") {
        CommandAction::Reply(msg) => assert!(msg.contains("DISABLED")),
        other => panic!("Expected maintenance off reply, got {other:?}"),
    }
    let mut ping_normal = ProxyEvent::ProxyPing {
        motd: "Normal MOTD".to_string(),
        max_players: 100,
        online_players: 0,
        sample_players: Vec::new(),
    };
    event_bus.post(&mut ping_normal).await;
    match ping_normal {
        ProxyEvent::ProxyPing { motd, .. } => assert_eq!(motd, "Normal MOTD"),
        _ => panic!("Expected ProxyPing"),
    }
    let mut login_normal = ProxyEvent::PreLogin {
        username: "RandomSteve".to_string(),
        client_addr: "127.0.0.1:46004".parse().unwrap(),
        allowed: true,
        deny_reason: None,
    };
    event_bus.post(&mut login_normal).await;
    match login_normal {
        ProxyEvent::PreLogin { allowed, .. } => assert!(allowed),
        _ => panic!("Expected PreLogin"),
    }
}

#[tokio::test]
async fn test_wasm_real_announcer_plugin_scheduled_broadcast_and_clean_reload() {
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::PlayerSessionEvent;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::wasm_plugin::WasmPluginManager;
    use mc_proxy_core::CommandEngine;

    let tmp = tempfile::tempdir().expect("tempdir");
    let plugins_dir = tmp.path().join("plugins");
    let announcer_data_dir = plugins_dir.join("thredox-announcer");
    std::fs::create_dir_all(&announcer_data_dir).expect("mkdir announcer");
    std::fs::copy(
        ensure_dist_wasm_path("thredox-announcer.wasm"),
        plugins_dir.join("thredox-announcer.wasm"),
    )
    .expect("copy thredox-announcer.wasm");
    std::fs::write(
        announcer_data_dir.join("config.txt"),
        "interval_ms=30\nmessage=V1:{online}\n",
    )
    .expect("write initial announcer config");

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));
    let wasm_mgr = Arc::new(WasmPluginManager::new(
        plugins_dir.clone(),
        registry.clone(),
        router.clone(),
        event_bus,
        scheduler,
    ));
    wasm_mgr.hook_event_bus().await;
    plugin_mgr.set_wasm_manager(wasm_mgr.clone());

    let p_uuid = Uuid::new_v4();
    let (tx, mut rx) = tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: p_uuid,
            username: "ListenerBot".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:47001".parse().unwrap(),
            ping_ms: 5,
        },
        tx,
    );

    assert_eq!(wasm_mgr.load_plugins().await, 1);
    let engine = CommandEngine::new(cfg, router, registry, plugin_mgr);
    assert!(engine.has_root("announce"));

    // 1. Wait for V1 scheduled broadcast with {online} == 1
    let first_ev = tokio::time::timeout(Duration::from_millis(800), rx.recv())
        .await
        .expect("timed out waiting for announcer tick")
        .expect("receive broadcast");
    match first_ev {
        PlayerSessionEvent::SendMessage(msg) => {
            assert_eq!(msg, "V1:1", "Scheduled broadcast must expand {{online}}");
        }
        other => panic!("Expected SendMessage, got {other:?}"),
    }

    // 2. Update config and hot-reload -> old V1 timer must be cancelled (zero duplicates!)
    std::fs::write(
        announcer_data_dir.join("config.txt"),
        "interval_ms=50\nmessage=V2:{online}\n",
    )
    .expect("write updated announcer config");

    assert_eq!(wasm_mgr.reload_plugins().await, 1);
    while rx.try_recv().is_ok() {}

    // Wait 125ms: only V2:1 messages should arrive (1 or 2 ticks), NEVER V1:1
    tokio::time::sleep(Duration::from_millis(125)).await;
    let mut v2_messages = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let PlayerSessionEvent::SendMessage(msg) = ev {
            assert_ne!(msg, "V1:1", "Pre-reload timer must be cancelled on reload!");
            v2_messages.push(msg);
        }
    }
    assert!(
        !v2_messages.is_empty() && v2_messages.len() <= 3,
        "Expected 1-3 V2 ticks in 125ms with 50ms interval, got {:?}",
        v2_messages
    );
    assert!(v2_messages.iter().all(|m| m == "V2:1"));

    // 3. Remove plugin file and reload -> command root must be cleanly unregistered
    std::fs::remove_file(plugins_dir.join("thredox-announcer.wasm")).expect("remove wasm");
    assert_eq!(wasm_mgr.reload_plugins().await, 0);
    assert!(
        !engine.has_root("announce"),
        "Removed WASM plugin command '/announce' must be unregistered after reload"
    );
}

#[tokio::test]
async fn test_wasm_expanded_hooks_server_connected_chat_and_plugin_message() {
    use mc_proxy_core::event::{with_event_player_uuid, EventBus, ProxyEvent};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::wasm_plugin::WasmPluginManager;

    let wat_code = r#"
        (module
            (import "env" "thredox_cancel_event" (func $cancel))
            (import "env" "thredox_redirect_server" (func $redirect (param i32 i32)))
            (import "env" "thredox_log" (func $log (param i32 i32 i32)))
            (memory (export "memory") 1)
            (data (i32.const 32) "server_connected_ok")
            (data (i32.const 64) "recovery")

            ;; Tracks calls at memory[0..16]:
            ;; [0]=server_connected count, [4]=kicked count, [8]=chat count, [12]=pm count, [16]=transfer count
            (func (export "on_server_connected") (param $uuid i32) (param $srv i32) (param $srv_len i32)
                (i32.store (i32.const 0) (i32.add (i32.load (i32.const 0)) (i32.const 1)))
                ;; Verify server == "game" (len 4, first byte 'g'=0x67)
                (if (i32.and (i32.eq (local.get $srv_len) (i32.const 4))
                             (i32.eq (i32.load8_u (local.get $srv)) (i32.const 0x67)))
                    (then (call $log (i32.const 1) (i32.const 32) (i32.const 19)))
                )
            )

            (func (export "on_kicked_from_server") (param $u i32) (param $s i32) (param $sl i32) (param $r i32) (param $rl i32)
                (i32.store (i32.const 4) (i32.add (i32.load (i32.const 4)) (i32.const 1)))
                ;; Redirect fallback to "recovery" (offset 64, len 8)
                (call $redirect (i32.const 64) (i32.const 8))
            )

            (func (export "on_player_chat") (param $u i32) (param $m i32) (param $ml i32)
                (i32.store (i32.const 8) (i32.add (i32.load (i32.const 8)) (i32.const 1)))
                ;; Cancel chat if message starts with '!' (0x21)
                (if (i32.and (i32.gt_s (local.get $ml) (i32.const 0))
                             (i32.eq (i32.load8_u (local.get $m)) (i32.const 0x21)))
                    (then (call $cancel))
                )
            )

            (func (export "on_plugin_message") (param $u i32) (param $c i32) (param $cl i32) (param $d i32) (param $dl i32)
                (i32.store (i32.const 12) (i32.add (i32.load (i32.const 12)) (i32.const 1)))
                ;; Verify player UUID byte 0 == 0xAA, channel starts with 't' (0x74), and cancel if payload[0] == 'X' (0x58)
                (if (i32.and
                        (i32.eq (i32.load8_u (local.get $u)) (i32.const 0xAA))
                        (i32.and
                            (i32.and (i32.gt_s (local.get $cl) (i32.const 0)) (i32.eq (i32.load8_u (local.get $c)) (i32.const 0x74)))
                            (i32.and (i32.gt_s (local.get $dl) (i32.const 0)) (i32.eq (i32.load8_u (local.get $d)) (i32.const 0x58)))
                        )
                    )
                    (then (call $cancel))
                )
            )

            (func (export "on_pre_transfer") (param $u i32) (param $h i32) (param $hl i32) (param $port i32)
                (i32.store (i32.const 16) (i32.add (i32.load (i32.const 16)) (i32.const 1)))
                (if (i32.eq (local.get $port) (i32.const 25599))
                    (then (call $cancel))
                )
            )
        )
    "#;

    let legacy_v1_wat = r#"
        (module
            (import "env" "thredox_cancel_event" (func $cancel))
            (func (export "on_plugin_message") (call $cancel))
        )
    "#;

    let temp_dir = tempfile::tempdir().expect("tempdir");
    let plugins_dir = temp_dir.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir");
    std::fs::write(
        plugins_dir.join("expanded.wasm"),
        wat::parse_str(wat_code).expect("parse expanded wat"),
    )
    .expect("write expanded wasm");

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());

    let wasm_mgr = Arc::new(WasmPluginManager::new(
        plugins_dir.clone(),
        registry,
        router,
        event_bus.clone(),
        scheduler,
    ));
    wasm_mgr.hook_event_bus().await;
    assert_eq!(wasm_mgr.load_plugins().await, 1);

    let player_uuid = Uuid::from_bytes([0xAA; 16]);

    // 1. ServerConnected
    let mut ev_conn = ProxyEvent::ServerConnected {
        player_uuid,
        server_name: "game".to_string(),
    };
    event_bus.post(&mut ev_conn).await;

    // 2. KickedFromServer -> redirects fallback to "recovery"
    let mut ev_kick = ProxyEvent::KickedFromServer {
        player_uuid,
        server_name: "lobby".to_string(),
        kick_reason: "restarting".to_string(),
        fallback_server: None,
        limbo_world: None,
        limbo_message: None,
        cancel_fallback: false,
    };
    event_bus.post(&mut ev_kick).await;
    match ev_kick {
        ProxyEvent::KickedFromServer {
            fallback_server,
            cancel_fallback,
            ..
        } => {
            assert_eq!(fallback_server.as_deref(), Some("recovery"));
            assert!(!cancel_fallback);
        }
        _ => panic!("unexpected event variant"),
    }

    // 3. PlayerChat: "!blocked" cancelled, "hello" allowed
    let mut chat_bad = ProxyEvent::PlayerChat {
        player_uuid,
        message: "!blocked".to_string(),
        is_signed: false,
        cancelled: false,
        modified_message: None,
    };
    event_bus.post(&mut chat_bad).await;
    assert!(matches!(
        chat_bad,
        ProxyEvent::PlayerChat {
            cancelled: true,
            ..
        }
    ));
    let mut chat_ok = ProxyEvent::PlayerChat {
        player_uuid,
        message: "hello".to_string(),
        is_signed: false,
        cancelled: false,
        modified_message: None,
    };
    event_bus.post(&mut chat_ok).await;
    assert!(matches!(
        chat_ok,
        ProxyEvent::PlayerChat {
            cancelled: false,
            ..
        }
    ));

    // 4. PluginMessage with task-local player UUID + channel + payload
    let mut pm_cancel = ProxyEvent::PluginMessage {
        channel: "test:mod".to_string(),
        data: b"X-block".to_vec(),
        cancelled: false,
    };
    with_event_player_uuid(player_uuid, event_bus.post(&mut pm_cancel)).await;
    assert!(matches!(
        pm_cancel,
        ProxyEvent::PluginMessage {
            cancelled: true,
            ..
        }
    ));
    let mut pm_ok = ProxyEvent::PluginMessage {
        channel: "test:mod".to_string(),
        data: b"ok-data".to_vec(),
        cancelled: false,
    };
    with_event_player_uuid(player_uuid, event_bus.post(&mut pm_ok)).await;
    assert!(matches!(
        pm_ok,
        ProxyEvent::PluginMessage {
            cancelled: false,
            ..
        }
    ));

    // 5. PreTransfer: port 25599 denied, port 25565 allowed
    let mut pt_deny = ProxyEvent::PreTransfer {
        player_uuid,
        host: "play.example.com".to_string(),
        port: 25599,
        allowed: true,
    };
    event_bus.post(&mut pt_deny).await;
    assert!(matches!(
        pt_deny,
        ProxyEvent::PreTransfer { allowed: false, .. }
    ));
    let mut pt_allow = ProxyEvent::PreTransfer {
        player_uuid,
        host: "play.example.com".to_string(),
        port: 25565,
        allowed: true,
    };
    event_bus.post(&mut pt_allow).await;
    assert!(matches!(
        pt_allow,
        ProxyEvent::PreTransfer { allowed: true, .. }
    ));

    // 6. Legacy 0-arg on_plugin_message() ABI v1 backward compatibility
    std::fs::remove_file(plugins_dir.join("expanded.wasm")).expect("rm");
    std::fs::write(
        plugins_dir.join("legacy_v1.wasm"),
        wat::parse_str(legacy_v1_wat).expect("parse legacy wat"),
    )
    .expect("write legacy");
    assert_eq!(wasm_mgr.reload_plugins().await, 1);

    let mut pm_v1 = ProxyEvent::PluginMessage {
        channel: "any:chan".to_string(),
        data: b"payload".to_vec(),
        cancelled: false,
    };
    with_event_player_uuid(player_uuid, event_bus.post(&mut pm_v1)).await;
    assert!(matches!(
        pm_v1,
        ProxyEvent::PluginMessage {
            cancelled: true,
            ..
        }
    ));
}

#[tokio::test]
async fn test_wasm_switch_server_api_behavior_on_restricted_server() {
    use mc_config::{ProxyConfig, ServerConfig};
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::{PlayerInfo, PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::Router;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::wasm_plugin::WasmPluginManager;
    use mc_proxy_core::CommandEngine;
    use tokio::sync::mpsc;

    // WASM plugin exposes /vipapi which calls thredox_switch_server(uuid, "vip")
    // regardless of restricted=true (documented API switch behavior), while
    // thredox_has_permission can still query "thredox.server.vip".
    let wat_code = r#"
        (module
            (import "env" "thredox_register_command" (func $reg_cmd (param i32 i32) (result i32)))
            (import "env" "thredox_switch_server" (func $switch_srv (param i32 i32 i32) (result i32)))
            (import "env" "thredox_has_permission" (func $has_perm (param i32 i32 i32) (result i32)))
            (import "env" "thredox_reply_command" (func $reply (param i32 i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "vipapi")
            (data (i32.const 16) "vip")
            (data (i32.const 32) "thredox.server.vip")
            (data (i32.const 64) "switched_perm=1")
            (data (i32.const 96) "switched_perm=0")

            (func (export "on_load")
                (drop (call $reg_cmd (i32.const 0) (i32.const 6)))
            )

            (func (export "on_command") (param $uuid i32) (param $is_console i32) (param $cmd i32) (param $cmd_len i32) (param $args i32) (param $args_len i32)
                (local $perm i32)
                (local.set $perm (call $has_perm (local.get $uuid) (i32.const 32) (i32.const 18)))
                (drop (call $switch_srv (local.get $uuid) (i32.const 16) (i32.const 3)))
                (if (local.get $perm)
                    (then (call $reply (i32.const 64) (i32.const 15)))
                    (else (call $reply (i32.const 96) (i32.const 15)))
                )
            )
        )
    "#;

    let temp_dir = tempfile::tempdir().expect("tempdir");
    let plugins_dir = temp_dir.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir");
    std::fs::write(
        plugins_dir.join("vip_api.wasm"),
        wat::parse_str(wat_code).expect("compile wat"),
    )
    .expect("write wasm");

    let mut cfg = ProxyConfig::default();
    cfg.servers.insert(
        "vip".to_string(),
        ServerConfig {
            address: "127.0.0.1:25599".to_string(),
            restricted: true,
            forwarding_mode: None,
        },
    );
    let shared_cfg = Arc::new(ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(shared_cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));
    let wasm_mgr = Arc::new(WasmPluginManager::new(
        plugins_dir,
        registry.clone(),
        router.clone(),
        event_bus,
        scheduler,
    ));
    plugin_mgr.set_wasm_manager(wasm_mgr.clone());
    assert_eq!(wasm_mgr.load_plugins().await, 1);

    let uuid = Uuid::new_v4();
    let (tx, mut rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid,
            username: "GuestApi".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:41000".parse().expect("addr"),
            ping_ms: 0,
        },
        tx,
    );

    let engine = CommandEngine::new(shared_cfg, router, registry, plugin_mgr);
    let src = CommandSource::Player {
        uuid,
        username: "GuestApi".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 765,
    };

    // 1. Direct /server vip is denied for unprivileged player
    match engine.execute(&src, "/server vip") {
        mc_proxy_core::CommandAction::Reply(msg) => assert!(msg.contains("permission")),
        other => panic!("expected /server deny, got {other:?}"),
    }

    // 2. WASM thredox_switch_server API intentionally bypasses restricted=true and reports perm=0
    match engine.execute(&src, "/vipapi") {
        mc_proxy_core::CommandAction::Reply(msg) => assert_eq!(msg, "switched_perm=0"),
        other => panic!("expected WASM reply, got {other:?}"),
    }
    assert!(matches!(
        rx.try_recv(),
        Ok(PlayerSessionEvent::SwitchServer(ref s)) if s == "vip"
    ));
}

#[tokio::test]
async fn test_wasm_cross_plugin_reentrant_and_contended_permission_checks() {
    use mc_proxy_core::command::{CommandAction, CommandEngine};
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::PlayerInfo;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::wasm_plugin::WasmPluginManager;
    use tokio::sync::mpsc;

    // Plugin A registers /permprobe AND exports on_permission_check ("self.node" -> 1).
    // Inside /permprobe it queries BOTH "other.allow", "other.deny", and "self.node".
    // Self query skips ONLY Plugin A without deadlocking; "other.*" MUST still reach Plugin B!
    let wat_a = r#"
        (module
            (import "env" "thredox_register_command" (func $reg (param i32 i32) (result i32)))
            (import "env" "thredox_has_permission" (func $has_perm (param i32 i32 i32) (result i32)))
            (import "env" "thredox_reply_command" (func $reply (param i32 i32)))
            (memory (export "memory") 1)
            ;; 0: "permprobe" (9)
            (data (i32.const 0) "permprobe")
            ;; 16: "other.allow" (11)
            (data (i32.const 16) "other.allow")
            ;; 32: "other.deny" (10)
            (data (i32.const 32) "other.deny")
            ;; 48: "self.node" (9)
            (data (i32.const 48) "self.node")
            ;; 64: "a=0,d=0,s=0" (11)
            (data (i32.const 64) "a=0,d=0,s=0")

            (func (export "on_load")
                (drop (call $reg (i32.const 0) (i32.const 9)))
            )

            (func (export "on_permission_check") (param $u i32) (param $n i32) (param $nlen i32) (result i32)
                ;; Returns 1 if length == 9 ("self.node"), else 0
                (if (result i32) (i32.eq (local.get $nlen) (i32.const 9))
                    (then (i32.const 1))
                    (else (i32.const 0))
                )
            )

            (func (export "on_command") (param $u i32) (param $con i32) (param $c i32) (param $cl i32) (param $a i32) (param $al i32)
                (local $ra i32)
                (local $rd i32)
                (local $rs i32)
                (local.set $ra (call $has_perm (local.get $u) (i32.const 16) (i32.const 11)))
                (local.set $rd (call $has_perm (local.get $u) (i32.const 32) (i32.const 10)))
                (local.set $rs (call $has_perm (local.get $u) (i32.const 48) (i32.const 9)))
                ;; Write ASCII digits into "a=X,d=Y,s=Z" at offsets 66, 70, 74
                (i32.store8 (i32.const 66) (i32.add (i32.const 48) (local.get $ra)))
                (i32.store8 (i32.const 70) (i32.add (i32.const 48) (local.get $rd)))
                (i32.store8 (i32.const 74) (i32.add (i32.const 48) (local.get $rs)))
                (call $reply (i32.const 64) (i32.const 11))
            )
        )
    "#;

    // Plugin B provides "other.allow" -> 1, "other.deny" -> -1, and holds its own lock inside on_player_chat
    // via a deterministic fuel-bounded spin loop so concurrent permission checks must wait cleanly.
    let wat_b = r#"
        (module
            (import "env" "thredox_log" (func $log (param i32 i32 i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "spinning")

            (func (export "on_permission_check") (param $u i32) (param $n i32) (param $nlen i32) (result i32)
                (if (result i32) (i32.eq (local.get $nlen) (i32.const 11))
                    (then (i32.const 1))
                    (else
                        (if (result i32) (i32.eq (local.get $nlen) (i32.const 10))
                            (then (i32.const -1))
                            (else (i32.const 0))
                        )
                    )
                )
            )

            (func (export "on_player_chat") (param $u i32) (param $m i32) (param $ml i32)
                (local $i i32)
                (call $log (i32.const 2) (i32.const 0) (i32.const 8))
                (local.set $i (i32.const 250000))
                (loop $spin
                    (local.set $i (i32.sub (local.get $i) (i32.const 1)))
                    (br_if $spin (i32.gt_s (local.get $i) (i32.const 0)))
                )
            )
        )
    "#;

    let temp_dir = tempfile::tempdir().expect("tempdir");
    let plugins_dir = temp_dir.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir");
    std::fs::write(
        plugins_dir.join("01_cmd.wasm"),
        wat::parse_str(wat_a).expect("wat_a"),
    )
    .expect("write a");
    std::fs::write(
        plugins_dir.join("02_perm.wasm"),
        wat::parse_str(wat_b).expect("wat_b"),
    )
    .expect("write b");

    let shared_cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(shared_cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));
    let wasm_mgr = Arc::new(WasmPluginManager::new(
        plugins_dir,
        registry.clone(),
        router.clone(),
        event_bus.clone(),
        scheduler,
    ));
    plugin_mgr.set_wasm_manager(wasm_mgr.clone());
    assert_eq!(wasm_mgr.load_plugins().await, 2);

    let uuid = Uuid::new_v4();
    let (tx, _rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session_with_protocol(
        PlayerInfo {
            uuid,
            username: "ReEntrantUser".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:41010".parse().expect("addr"),
            ping_ms: 0,
        },
        765,
        tx,
    );

    let engine = CommandEngine::new(shared_cfg.clone(), router, registry, plugin_mgr.clone());
    let src = CommandSource::Player {
        uuid,
        username: "ReEntrantUser".to_string(),
        current_server: "lobby".to_string(),
        protocol_version: 765,
    };

    // Re-entrant call: Plugin A inside on_command queries Plugin B (Allow/Deny) and itself (skipped -> 0).
    match engine.execute(&src, "/permprobe") {
        CommandAction::Reply(msg) => assert_eq!(
            msg, "a=1,d=0,s=0",
            "Expected cross-plugin Allow=1, Deny=0, self-reentrant skipped=0; got {msg}"
        ),
        other => panic!("expected WASM reply, got {other:?}"),
    }

    // Concurrent contention: thread 1 runs Plugin B's on_player_chat loop; thread 2 executes /permprobe.
    // Even under lock contention, cross-plugin permission check MUST wait cleanly rather than returning Undefined!
    let eb_bg = event_bus.clone();
    let chat_task = tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("rt");
        rt.block_on(async move {
            let mut ev = mc_proxy_core::event::ProxyEvent::PlayerChat {
                player_uuid: uuid,
                message: "hold lock".to_string(),
                is_signed: false,
                cancelled: false,
                modified_message: None,
            };
            eb_bg.post(&mut ev).await;
        });
    });

    for _ in 0..5 {
        match engine.execute(&src, "/permprobe") {
            CommandAction::Reply(msg) => assert_eq!(msg, "a=1,d=0,s=0"),
            other => panic!("unexpected command outcome under contention: {other:?}"),
        }
    }
    chat_task.await.expect("chat task join");
}

#[tokio::test]
async fn test_wasm_real_protocol_version_and_extended_proxy_events() {
    use mc_proxy_core::command::{CommandAction, CommandEngine};
    use mc_proxy_core::event::{with_event_disconnect_reason, EventBus, ProxyEvent};
    use mc_proxy_core::permissions::CommandSource;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::PlayerInfo;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::wasm_plugin::WasmPluginManager;
    use tokio::sync::mpsc;

    let wat_all = r#"
        (module
            (import "env" "thredox_register_command" (func $reg (param i32 i32) (result i32)))
            (import "env" "thredox_get_player_protocol" (func $get_proto (param i32) (result i32)))
            (import "env" "thredox_has_permission" (func $has_perm (param i32 i32 i32) (result i32)))
            (import "env" "thredox_reply_command" (func $reply (param i32 i32)))
            (import "env" "thredox_cancel_event" (func $cancel))
            (import "env" "thredox_deny_login" (func $deny (param i32 i32)))
            (import "env" "thredox_redirect_server" (func $redir_srv (param i32 i32)))
            (import "env" "thredox_redirect_limbo" (func $redir_limbo (param i32 i32 i32) (result i32)))
            (import "env" "thredox_set_ping_motd" (func $set_motd (param i32 i32)))
            (import "env" "thredox_set_ping_max_players" (func $set_max (param i32)))
            (import "env" "thredox_set_ping_online_players" (func $set_online (param i32)))
            (import "env" "thredox_clear_ping_sample_players" (func $clear_samples))
            (import "env" "thredox_add_ping_sample_player" (func $add_sample (param i32 i32 i32) (result i32)))
            (import "env" "thredox_get_ping_sample_players" (func $get_samples (param i32 i32) (result i32)))
            (import "env" "thredox_get_disconnect_reason" (func $get_disc (param i32 i32) (result i32)))
            (import "env" "thredox_is_current_chat_signed" (func $chat_signed (result i32)))
            (import "env" "thredox_add_tab_suggestion" (func $add_tab (param i32 i32) (result i32)))
            (import "env" "thredox_remove_tab_suggestion" (func $rem_tab (param i32 i32) (result i32)))
            (import "env" "thredox_set_cookie_key" (func $set_ckey (param i32 i32) (result i32)))
            (import "env" "thredox_set_cookie_payload" (func $set_cpl (param i32 i32 i32) (result i32)))
            (import "env" "thredox_config_write" (func $cfg_w (param i32 i32 i32 i32) (result i32)))

            (memory (export "memory") 2)
            ;; 0..16: "proto" (5)
            (data (i32.const 0) "proto")
            ;; 16..32: "754,0" (5) / "765,0" / "other"
            (data (i32.const 16) "000,p=0")
            ;; 32..64: "thredox.server.lobby" (20)
            (data (i32.const 32) "thredox.server.lobby")
            ;; 64..96: "WASM MOTD" (9)
            (data (i32.const 64) "WASM MOTD")
            ;; 96..112: "SampleBot" (9)
            (data (i32.const 96) "SampleBot")
            ;; 112..128: "survival" (8)
            (data (i32.const 112) "survival")
            ;; 128..144: "BlockedLogin" (12)
            (data (i32.const 128) "BlockedLogin")
            ;; 144..160: "secret" (6)
            (data (i32.const 144) "secret")
            ;; 160..176: "plugin_cmd" (10)
            (data (i32.const 160) "plugin_cmd")
            ;; 176..192: "mod:key" (7)
            (data (i32.const 176) "mod:key")
            ;; 192..208: "new_cookie" (10)
            (data (i32.const 192) "new_cookie")
            ;; 208..224: "ok" (2)
            (data (i32.const 208) "ok")
            ;; 224..240: "ev_init" (7), "ev_shut" (7), "ev_hs" (5), "ev_cfg" (6), "ev_rp" (5), "ev_set" (6), "ev_load" (7), "ev_disc" (7)
            (data (i32.const 224) "ev_init")
            (data (i32.const 232) "ev_shut")
            (data (i32.const 240) "ev_hs")
            (data (i32.const 248) "ev_cfg")
            (data (i32.const 256) "ev_rp")
            (data (i32.const 264) "ev_set")
            (data (i32.const 272) "ev_load")
            (data (i32.const 280) "ev_disc")
            (data (i32.const 288) "ev_post")
            ;; 304..320: "limbo_welcome" (13)
            (data (i32.const 304) "limbo_welcome")
            ;; 320..336: "ev_signed" (9)
            (data (i32.const 320) "ev_signed")
            ;; Scratch output buffer at 1024..2048
            ;; Sample UUID bytes at 512..528 (all 0x11)
            (data (i32.const 512) "\11\11\11\11\11\11\11\11\11\11\11\11\11\11\11\11")

            (func (export "on_load")
                (drop (call $reg (i32.const 0) (i32.const 5)))
            )

            (func (export "on_permission_check") (param $u i32) (param $n i32) (param $nl i32) (result i32)
                (i32.const 1)
            )

            (func (export "on_command") (param $u i32) (param $con i32) (param $c i32) (param $cl i32) (param $a i32) (param $al i32)
                (local $p i32)
                (local $perm i32)
                (local.set $p (call $get_proto (local.get $u)))
                (local.set $perm (call $has_perm (local.get $u) (i32.const 32) (i32.const 20)))
                ;; Format 3-digit decimal into 16..18
                (i32.store8 (i32.const 16) (i32.add (i32.const 48) (i32.div_s (local.get $p) (i32.const 100))))
                (i32.store8 (i32.const 17) (i32.add (i32.const 48) (i32.rem_s (i32.div_s (local.get $p) (i32.const 10)) (i32.const 10))))
                (i32.store8 (i32.const 18) (i32.add (i32.const 48) (i32.rem_s (local.get $p) (i32.const 10))))
                (i32.store8 (i32.const 22) (i32.add (i32.const 48) (local.get $perm)))
                (call $reply (i32.const 16) (i32.const 7))
            )

            (func (export "on_proxy_initialize")
                (drop (call $cfg_w (i32.const 224) (i32.const 7) (i32.const 208) (i32.const 2)))
            )

            (func (export "on_proxy_shutdown")
                (drop (call $cfg_w (i32.const 232) (i32.const 7) (i32.const 208) (i32.const 2)))
            )

            (func (export "on_connection_handshake") (param $ip i32) (param $ipl i32) (param $proto i32)
                (if (i32.eq (local.get $proto) (i32.const 765))
                    (then (drop (call $cfg_w (i32.const 240) (i32.const 5) (i32.const 208) (i32.const 2))))
                )
            )

            (func (export "on_login") (param $u i32) (param $n i32) (param $nl i32) (param $ip i32) (param $ipl i32) (param $x i32)
                ;; Deny if username length == 6 ("Denied")
                (if (i32.eq (local.get $nl) (i32.const 6))
                    (then (call $deny (i32.const 128) (i32.const 12)))
                )
            )

            (func (export "on_post_login") (param $u i32) (param $n i32) (param $nl i32) (param $ip i32) (param $ipl i32) (param $x i32)
                (if (i32.eq (local.get $x) (i32.const 1))
                    (then (drop (call $cfg_w (i32.const 288) (i32.const 7) (i32.const 208) (i32.const 2))))
                )
            )

            (func (export "on_player_configuration") (param $u i32) (param $n i32) (param $nl i32)
                (drop (call $cfg_w (i32.const 248) (i32.const 6) (local.get $n) (local.get $nl)))
            )

            (func (export "on_proxy_ping") (param $m i32) (param $ml i32) (param $on i32) (param $mx i32)
                (local $n i32)
                (local.set $n (call $get_samples (i32.const 1024) (i32.const 1024)))
                (if (i32.gt_s (local.get $n) (i32.const 10))
                    (then
                        (call $set_motd (i32.const 64) (i32.const 9))
                        (call $set_max (i32.const 250))
                        (call $set_online (i32.const 42))
                        (call $clear_samples)
                        (drop (call $add_sample (i32.const 96) (i32.const 9) (i32.const 512)))
                    )
                )
            )

            (func (export "on_server_pre_connect") (param $u i32) (param $s i32) (param $sl i32)
                ;; If target len == 5 ("lobby"), redirect to "survival"; if len == 7 ("blocked"), cancel!
                (if (i32.eq (local.get $sl) (i32.const 5))
                    (then (call $redir_srv (i32.const 112) (i32.const 8)))
                    (else
                        (if (i32.eq (local.get $sl) (i32.const 7))
                            (then (call $cancel))
                        )
                    )
                )
            )

            (func (export "on_kicked_from_server") (param $u i32) (param $s i32) (param $sl i32) (param $r i32) (param $rl i32)
                ;; If reason len == 7 ("tolimbo"), redirect to limbo world 3; if len == 8 ("badlimbo"), redirect world 9999
                (if (i32.eq (local.get $rl) (i32.const 7))
                    (then (drop (call $redir_limbo (i32.const 3) (i32.const 304) (i32.const 13))))
                    (else
                        (if (i32.eq (local.get $rl) (i32.const 8))
                            (then (drop (call $redir_limbo (i32.const 9999) (i32.const 0) (i32.const 0))))
                        )
                    )
                )
            )

            (func (export "on_disconnect") (param $u i32) (param $n i32) (param $nl i32)
                (local $dl i32)
                (local.set $dl (call $get_disc (i32.const 1024) (i32.const 512)))
                (if (i32.gt_s (local.get $dl) (i32.const 0))
                    (then (drop (call $cfg_w (i32.const 280) (i32.const 7) (i32.const 1024) (local.get $dl))))
                )
            )

            (func (export "on_player_chat") (param $u i32) (param $m i32) (param $ml i32)
                (if (call $chat_signed)
                    (then (drop (call $cfg_w (i32.const 320) (i32.const 9) (i32.const 208) (i32.const 2))))
                )
            )

            (func (export "on_command_execute") (param $u i32) (param $c i32) (param $cl i32)
                ;; Cancel "/denyme" (len == 7)
                (if (i32.eq (local.get $cl) (i32.const 7))
                    (then (call $cancel))
                )
            )

            (func (export "on_tab_complete") (param $u i32) (param $p i32) (param $pl i32)
                ;; If partial len == 7 ("/cancel"), cancel; else remove "secret" & add "plugin_cmd"
                (if (i32.eq (local.get $pl) (i32.const 7))
                    (then (call $cancel))
                    (else
                        (drop (call $rem_tab (i32.const 144) (i32.const 6)))
                        (drop (call $add_tab (i32.const 160) (i32.const 10)))
                    )
                )
            )

            (func (export "on_resource_pack_response") (param $u i32) (param $pu i32) (param $hp i32) (param $st i32)
                (if (i32.and (i32.eq (local.get $hp) (i32.const 1)) (i32.eq (local.get $st) (i32.const 3)))
                    (then (drop (call $cfg_w (i32.const 256) (i32.const 5) (i32.const 208) (i32.const 2))))
                )
            )

            (func (export "on_cookie_request") (param $u i32) (param $k i32) (param $kl i32)
                (if (i32.eq (local.get $kl) (i32.const 5))
                    (then (drop (call $set_ckey (i32.const 176) (i32.const 7))))
                    (else (call $cancel))
                )
            )

            (func (export "on_cookie_response") (param $u i32) (param $k i32) (param $kl i32) (param $hp i32) (param $pl i32) (param $pll i32)
                (drop (call $set_ckey (i32.const 176) (i32.const 7)))
                (drop (call $set_cpl (i32.const 1) (i32.const 192) (i32.const 10)))
            )

            (func (export "on_store_cookie") (param $u i32) (param $k i32) (param $kl i32) (param $pl i32) (param $pll i32)
                (if (i32.eq (local.get $kl) (i32.const 4))
                    (then (call $cancel))
                    (else (drop (call $set_cpl (i32.const 1) (i32.const 192) (i32.const 10))))
                )
            )

            (func (export "on_server_links") (param $u i32)
                (call $cancel)
            )

            (func (export "on_player_settings_changed") (param $u i32) (param $l i32) (param $ll i32) (param $vd i32) (param $cm i32) (param $cc i32) (param $sp i32) (param $mh i32)
                (if (i32.and (i32.eq (local.get $vd) (i32.const 12)) (i32.eq (local.get $mh) (i32.const 1)))
                    (then (drop (call $cfg_w (i32.const 264) (i32.const 6) (local.get $l) (local.get $ll))))
                )
            )

            (func (export "on_player_loaded") (param $u i32) (param $s i32) (param $sl i32)
                (drop (call $cfg_w (i32.const 272) (i32.const 7) (local.get $s) (local.get $sl)))
            )
        )
    "#;

    let temp_dir = tempfile::tempdir().expect("tempdir");
    let plugins_dir = temp_dir.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir");
    std::fs::write(
        plugins_dir.join("all_events.wasm"),
        wat::parse_str(wat_all).expect("wat_all"),
    )
    .expect("write wasm");
    let wat_perm = r#"
        (module
            (memory (export "memory") 1)
            (func (export "on_permission_check") (param i32 i32 i32) (result i32)
                (i32.const 1)
            )
        )
    "#;
    std::fs::write(
        plugins_dir.join("zz_perm.wasm"),
        wat::parse_str(wat_perm).expect("wat_perm"),
    )
    .expect("write perm wasm");

    let shared_cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(shared_cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));
    let wasm_mgr = Arc::new(WasmPluginManager::new(
        plugins_dir.clone(),
        registry.clone(),
        router.clone(),
        event_bus.clone(),
        scheduler,
    ));
    plugin_mgr.set_wasm_manager(wasm_mgr.clone());
    assert_eq!(wasm_mgr.load_plugins().await, 2);

    // Item 2: Verify real protocol versions 754 (1.16.5) and 765 (1.20.4) via host op & resolve_permission_source.
    let uuid_116 = Uuid::new_v4();
    let uuid_120 = Uuid::new_v4();
    let (tx1, _rx1) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    let (tx2, _rx2) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session_with_protocol(
        PlayerInfo {
            uuid: uuid_116,
            username: "Proto116".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:41020".parse().expect("addr"),
            ping_ms: 0,
        },
        754,
        tx1,
    );
    registry.register_session_with_protocol(
        PlayerInfo {
            uuid: uuid_120,
            username: "Proto120".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:41021".parse().expect("addr"),
            ping_ms: 0,
        },
        765,
        tx2,
    );
    let engine = CommandEngine::new(shared_cfg, router, registry, plugin_mgr);
    // Deliberately pass mismatched CommandSource protocol (777) while registry holds real 754 / 765!
    match engine.execute(
        &CommandSource::Player {
            uuid: uuid_116,
            username: "Proto116".to_string(),
            current_server: "lobby".to_string(),
            protocol_version: 777,
        },
        "/proto",
    ) {
        CommandAction::Reply(msg) => assert_eq!(msg, "754,p=1"),
        other => panic!("expected proto 754 reply, got {other:?}"),
    }
    match engine.execute(
        &CommandSource::Player {
            uuid: uuid_120,
            username: "Proto120".to_string(),
            current_server: "lobby".to_string(),
            protocol_version: 777,
        },
        "/proto",
    ) {
        CommandAction::Reply(msg) => assert_eq!(msg, "765,p=1"),
        other => panic!("expected proto 765 reply, got {other:?}"),
    }

    // Item 3: Fire all missing + extended ProxyEvents through EventBus!
    let data_dir = plugins_dir.join("all_events");
    let sample_uuid = Uuid::from_bytes([0x22; 16]);
    event_bus.post(&mut ProxyEvent::ProxyInitialize).await;
    event_bus.post(&mut ProxyEvent::ProxyShutdown).await;
    event_bus
        .post(&mut ProxyEvent::ConnectionHandshake {
            client_addr: "127.0.0.1:50000".parse().expect("addr"),
            protocol_version: 765,
        })
        .await;

    let mut login_deny = ProxyEvent::Login {
        player_uuid: uuid_120,
        username: "Denied".to_string(),
        client_addr: "127.0.0.1:50001".parse().expect("addr"),
        is_transferred: false,
        allowed: true,
        deny_reason: None,
    };
    event_bus.post(&mut login_deny).await;
    assert!(matches!(
        login_deny,
        ProxyEvent::Login {
            allowed: false,
            deny_reason: Some(ref r),
            ..
        } if r == "BlockedLogin"
    ));

    event_bus
        .post(&mut ProxyEvent::PostLogin {
            player_uuid: uuid_120,
            username: "AllowedUser".to_string(),
            client_addr: "127.0.0.1:50002".parse().expect("addr"),
            is_transferred: true,
        })
        .await;
    event_bus
        .post(&mut ProxyEvent::PlayerConfiguration {
            player_uuid: uuid_120,
            username: "CfgUser".to_string(),
        })
        .await;

    let mut ping_ev = ProxyEvent::ProxyPing {
        motd: "Default".to_string(),
        max_players: 100,
        online_players: 5,
        sample_players: vec![("ExistingPlayer".to_string(), sample_uuid)],
    };
    event_bus.post(&mut ping_ev).await;
    match ping_ev {
        ProxyEvent::ProxyPing {
            motd,
            max_players,
            online_players,
            sample_players,
        } => {
            assert_eq!(motd, "WASM MOTD");
            assert_eq!(max_players, 250);
            assert_eq!(online_players, 42);
            assert_eq!(sample_players.len(), 1);
            assert_eq!(sample_players[0].0, "SampleBot");
            assert_eq!(sample_players[0].1, Uuid::from_bytes([0x11; 16]));
        }
        _ => panic!("unexpected variant"),
    }

    let mut pre_conn_redir = ProxyEvent::ServerPreConnect {
        player_uuid: uuid_120,
        target_server: "lobby".to_string(),
        allowed: true,
    };
    event_bus.post(&mut pre_conn_redir).await;
    assert!(matches!(
        pre_conn_redir,
        ProxyEvent::ServerPreConnect {
            allowed: true,
            ref target_server,
            ..
        } if target_server == "survival"
    ));

    let mut pre_conn_cancel = ProxyEvent::ServerPreConnect {
        player_uuid: uuid_120,
        target_server: "blocked".to_string(),
        allowed: true,
    };
    event_bus.post(&mut pre_conn_cancel).await;
    assert!(matches!(
        pre_conn_cancel,
        ProxyEvent::ServerPreConnect { allowed: false, .. }
    ));

    let mut kick_limbo_ev = ProxyEvent::KickedFromServer {
        player_uuid: uuid_120,
        server_name: "lobby".to_string(),
        kick_reason: "tolimbo".to_string(),
        fallback_server: None,
        limbo_world: None,
        limbo_message: None,
        cancel_fallback: false,
    };
    event_bus.post(&mut kick_limbo_ev).await;
    assert!(matches!(
        kick_limbo_ev,
        ProxyEvent::KickedFromServer {
            limbo_world: Some(3),
            limbo_message: Some(ref m),
            ..
        } if m == "limbo_welcome"
    ));

    with_event_disconnect_reason(Some("Kicked for test"), async {
        event_bus
            .post(&mut ProxyEvent::Disconnect {
                player_uuid: uuid_120,
                username: "Proto120".to_string(),
            })
            .await;
    })
    .await;

    event_bus
        .post(&mut ProxyEvent::PlayerChat {
            player_uuid: uuid_120,
            message: "signed msg".to_string(),
            is_signed: true,
            cancelled: false,
            modified_message: None,
        })
        .await;

    let mut cmd_exec = ProxyEvent::CommandExecute {
        player_uuid: uuid_120,
        command: "/denyme".to_string(),
        cancelled: false,
        modified_command: None,
    };
    event_bus.post(&mut cmd_exec).await;
    assert!(matches!(
        cmd_exec,
        ProxyEvent::CommandExecute {
            cancelled: true,
            ..
        }
    ));

    let mut tab_ev = ProxyEvent::TabComplete {
        player_uuid: uuid_120,
        partial_message: "/go".to_string(),
        suggestions: vec!["keep_me".to_string(), "secret".to_string()],
        cancelled: false,
    };
    event_bus.post(&mut tab_ev).await;
    assert!(matches!(
        tab_ev,
        ProxyEvent::TabComplete {
            ref suggestions,
            cancelled: false,
            ..
        } if suggestions == &vec!["keep_me".to_string(), "plugin_cmd".to_string()]
    ));

    let mut tab_cancel = ProxyEvent::TabComplete {
        player_uuid: uuid_120,
        partial_message: "/cancel".to_string(),
        suggestions: vec!["a".to_string()],
        cancelled: false,
    };
    event_bus.post(&mut tab_cancel).await;
    assert!(matches!(
        tab_cancel,
        ProxyEvent::TabComplete {
            cancelled: true,
            ..
        }
    ));

    event_bus
        .post(&mut ProxyEvent::ResourcePackResponse {
            player_uuid: uuid_120,
            pack_id: Some(Uuid::from_bytes([0x33; 16])),
            status: 3,
        })
        .await;

    let mut cookie_req = ProxyEvent::CookieRequest {
        player_uuid: uuid_120,
        key: "k:123".to_string(),
        allowed: true,
    };
    event_bus.post(&mut cookie_req).await;
    assert!(matches!(
        cookie_req,
        ProxyEvent::CookieRequest {
            allowed: true,
            ref key,
            ..
        } if key == "mod:key"
    ));

    let mut cookie_rx = ProxyEvent::CookieReceive {
        player_uuid: uuid_120,
        key: "orig".to_string(),
        payload: Some(b"old".to_vec()),
        allowed: true,
    };
    event_bus.post(&mut cookie_rx).await;
    assert!(matches!(
        cookie_rx,
        ProxyEvent::CookieReceive {
            ref key,
            payload: Some(ref pl),
            allowed: true,
            ..
        } if key == "mod:key" && pl == b"new_cookie"
    ));

    let mut store_deny = ProxyEvent::StoreCookie {
        player_uuid: uuid_120,
        key: "deny".to_string(),
        payload: b"v".to_vec(),
        allowed: true,
    };
    event_bus.post(&mut store_deny).await;
    assert!(matches!(
        store_deny,
        ProxyEvent::StoreCookie { allowed: false, .. }
    ));

    let mut links_ev = ProxyEvent::ServerLinks {
        player_uuid: uuid_120,
        allowed: true,
    };
    event_bus.post(&mut links_ev).await;
    assert!(matches!(
        links_ev,
        ProxyEvent::ServerLinks { allowed: false, .. }
    ));

    event_bus
        .post(&mut ProxyEvent::PlayerSettingsChanged {
            player_uuid: uuid_120,
            locale: "tr_TR".to_string(),
            view_distance: 12,
            chat_mode: 0,
            chat_colors: true,
            skin_parts: 0x7F,
            main_hand: 1,
        })
        .await;
    event_bus
        .post(&mut ProxyEvent::PlayerLoaded {
            player_uuid: uuid_120,
            server_name: "survival".to_string(),
        })
        .await;

    assert_eq!(
        std::fs::read_to_string(data_dir.join("ev_init")).expect("init"),
        "ok"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("ev_shut")).expect("shut"),
        "ok"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("ev_hs")).expect("hs"),
        "ok"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("ev_post")).expect("post"),
        "ok"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("ev_cfg")).expect("cfg"),
        "CfgUser"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("ev_disc")).expect("disc"),
        "Kicked for test"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("ev_signed")).expect("signed"),
        "ok"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("ev_rp")).expect("rp"),
        "ok"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("ev_set")).expect("set"),
        "tr_TR"
    );
    assert_eq!(
        std::fs::read_to_string(data_dir.join("ev_load")).expect("load"),
        "survival"
    );
}

#[tokio::test]
async fn test_wasm_chat_and_command_rewrite_across_legacy_1_20_4_and_26_3() {
    use bytes::{BufMut, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, RoutingConfig, ServerConfig};
    use mc_protocol::forwarding::PlayerProfile;
    use mc_protocol::{
        read_string, read_varint, write_string, write_varint, MinecraftCodec, PacketRegistry,
        RawPacket, RsaKeyManager,
    };
    use mc_proxy_core::command::CommandEngine;
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::plugin_messaging::PluginMessageHandler;
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::wasm_plugin::WasmPluginManager;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let tmp = tempfile::tempdir().expect("tempdir");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");

    // Rewrites any chat matching "rewrite me" -> "cleaned chat" (even if signed, so SignedChatGuard can be tested),
    // and rewrites command matching "/oldcmd arg" -> "/newcmd ok".
    let wat = r#"
        (module
            (import "env" "thredox_set_chat_message" (func $set_chat (param i32 i32) (result i32)))
            (import "env" "thredox_set_command" (func $set_cmd (param i32 i32) (result i32)))
            (memory (export "memory") 1)
            ;; 0..12: "cleaned chat" (12)
            (data (i32.const 0) "cleaned chat")
            ;; 32..42: "/newcmd ok" (10)
            (data (i32.const 32) "/newcmd ok")
            (func (export "thredox_alloc") (param $len i32) (result i32)
                (i32.const 256)
            )
            (func (export "thredox_dealloc") (param i32 i32))
            (func (export "on_player_chat") (param $u i32) (param $m i32) (param $ml i32)
                ;; Trigger rewrite on any chat >= 7 bytes containing 'r' or 't' at index 0
                (if (i32.ge_u (local.get $ml) (i32.const 7))
                    (then
                        (drop (call $set_chat (i32.const 0) (i32.const 12)))
                    )
                )
            )
            (func (export "on_command_execute") (param $u i32) (param $c i32) (param $cl i32)
                ;; Trigger command rewrite when command starts with "/oldcmd" ('/'=47,'o'=111)
                (if (i32.and
                        (i32.ge_u (local.get $cl) (i32.const 7))
                        (i32.eq (i32.load8_u (i32.add (local.get $c) (i32.const 1))) (i32.const 111))
                    )
                    (then
                        (drop (call $set_cmd (i32.const 32) (i32.const 10)))
                    )
                )
            )
        )
    "#;
    std::fs::write(
        plugins_dir.join("rewriter.wasm"),
        wat::parse_str(wat).expect("compile wat"),
    )
    .expect("write wasm");

    async fn setup_bridge_harness(
        proto: i32,
        plugins_dir: std::path::PathBuf,
    ) -> (
        Framed<TcpStream, MinecraftCodec>,
        Framed<TcpStream, MinecraftCodec>,
        Arc<SessionStateTracker>,
        tokio::sync::mpsc::Sender<mc_proxy_core::registry::PlayerSessionEvent>,
        tokio::task::JoinHandle<()>,
    ) {
        let b_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
        let b_addr = b_listener.local_addr().expect("b addr");
        let c_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
        let c_addr = c_listener.local_addr().expect("c addr");

        let (c_res, pc_res) = tokio::join!(TcpStream::connect(c_addr), c_listener.accept());
        let client_stream = c_res.expect("c");
        let (proxy_client_stream, _) = pc_res.expect("pc");
        let (pb_res, ba_res) = tokio::join!(TcpStream::connect(b_addr), b_listener.accept());
        let proxy_ba_stream = pb_res.expect("pb");
        let (ba_stream, _) = ba_res.expect("ba");

        let mut servers = HashMap::new();
        servers.insert("lobby".to_string(), ServerConfig::new(b_addr.to_string()));
        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            servers,
            routing: RoutingConfig {
                try_servers: vec!["lobby".to_string()],
                ..Default::default()
            },
            forwarding: ForwardingConfig {
                mode: ForwardingMode::None,
                ..Default::default()
            },
            online_mode: false,
            ..Default::default()
        }));
        let router = Arc::new(Router::new(cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let event_bus = Arc::new(EventBus::new());
        let scheduler = Arc::new(Scheduler::new());
        let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));
        let wasm_mgr = Arc::new(WasmPluginManager::new(
            plugins_dir,
            registry.clone(),
            router.clone(),
            event_bus.clone(),
            scheduler,
        ));
        wasm_mgr.hook_event_bus().await;
        assert_eq!(wasm_mgr.load_plugins().await, 1);
        plugin_mgr.set_wasm_manager(wasm_mgr);

        let cmd_engine = Arc::new(CommandEngine::new(
            cfg.clone(),
            router.clone(),
            registry.clone(),
            plugin_mgr.clone(),
        ));
        let pm_handler = Arc::new(PluginMessageHandler::new(router.clone(), registry.clone()));
        let rsa = Arc::new(RsaKeyManager::generate().expect("rsa"));
        let mojang = Arc::new(MojangClient::default());
        let tracker = Arc::new(SessionStateTracker::new());
        tracker.set_already_in_play(true);
        let tracker_c = tracker.clone();
        let (tx, rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
        let profile = PlayerProfile {
            id: Uuid::new_v4(),
            name: "RewriterPlayer".to_string(),
            properties: vec![],
        };

        let task = tokio::spawn(async move {
            let mut srv = BackendServer::new("lobby".into(), b_addr.to_string(), false, None);
            let mut c_framed = Framed::new(
                DynamicStream::new(proxy_client_stream),
                MinecraftCodec::new(),
            );
            let mut b_framed = Framed::new(proxy_ba_stream, MinecraftCodec::new());
            let ctx = BridgeContext {
                current_server: &mut srv,
                profile: &profile,
                client_addr: "127.0.0.1:42000".parse().expect("addr"),
                protocol_version: proto,
                is_switching: Arc::new(AtomicBool::new(false)),
                tracker: &tracker_c,
                forge_token: None,
            };
            let _ = crate::common::run_play_bridge(
                cfg,
                router,
                registry,
                event_bus,
                cmd_engine,
                pm_handler,
                plugin_mgr,
                None,
                rsa,
                mojang,
                &mut c_framed,
                &mut b_framed,
                ctx,
                rx,
            )
            .await;
        });

        (
            Framed::new(client_stream, MinecraftCodec::new()),
            Framed::new(ba_stream, MinecraftCodec::new()),
            tracker,
            tx,
            task,
        )
    }

    // 1. Legacy 1.18.2 (758, < 1.19.3) chat rewrite -> backend receives "cleaned chat"
    {
        let (mut c, mut b, _tracker, _tx, task) =
            setup_bridge_harness(758, plugins_dir.clone()).await;
        let chat_id = PacketRegistry::serverbound_player_chat(758).expect("chat 758");
        let mut buf = BytesMut::new();
        write_string(&mut buf, "rewrite me");
        c.send(RawPacket::new(chat_id, buf.freeze()))
            .await
            .expect("send 758 chat");
        let got = timeout(Duration::from_secs(2), b.next())
            .await
            .expect("t 758")
            .expect("s 758")
            .expect("p 758");
        assert_eq!(got.id(), chat_id);
        let mut s = &got.payload()[..];
        assert_eq!(read_string(&mut s, 256).expect("str 758"), "cleaned chat");
        task.abort();
    }

    // 2. 1.20.4 (765) unsigned chat rewrite -> signed chat tamper guard ack -> command rewrite
    {
        let (mut c, mut b, tracker, _tx, task) =
            setup_bridge_harness(765, plugins_dir.clone()).await;
        let chat_id = PacketRegistry::serverbound_player_chat(765).expect("chat 765");
        let ack_id = PacketRegistry::serverbound_chat_acknowledgement(765).expect("ack 765");

        // 2a. Unsigned chat -> forwarded with rewritten message "cleaned chat"
        let mut buf = BytesMut::new();
        write_string(&mut buf, "rewrite me");
        buf.put_i64(1_700_000_000_000);
        buf.put_i64(0);
        buf.put_u8(0); // is_signed = false
        write_varint(&mut buf, 1);
        buf.put_slice(&[0u8; 3]);
        c.send(RawPacket::new(chat_id, buf.freeze()))
            .await
            .expect("send unsigned 765");
        let got_unsigned = timeout(Duration::from_secs(2), b.next())
            .await
            .expect("t u765")
            .expect("s u765")
            .expect("p u765");
        assert_eq!(got_unsigned.id(), chat_id);
        let mut s = &got_unsigned.payload()[..];
        assert_eq!(read_string(&mut s, 256).expect("msg u765"), "cleaned chat");

        // 2b. Signed chat with offset=4 -> must NOT forward corrupted signature, only ChatAcknowledgement(4)
        let mut sbuf = BytesMut::new();
        write_string(&mut sbuf, "tamper signed msg");
        sbuf.put_i64(1_700_000_000_001);
        sbuf.put_i64(999);
        sbuf.put_u8(1); // is_signed = true
        sbuf.put_slice(&[0x5Au8; 256]);
        write_varint(&mut sbuf, 4);
        sbuf.put_slice(&[0u8; 3]);
        c.send(RawPacket::new(chat_id, sbuf.freeze()))
            .await
            .expect("send signed 765");
        let got_ack = timeout(Duration::from_secs(2), b.next())
            .await
            .expect("t ack765")
            .expect("s ack765")
            .expect("p ack765");
        assert_eq!(got_ack.id(), ack_id);
        let mut ack_s = &got_ack.payload()[..];
        assert_eq!(read_varint(&mut ack_s).expect("ack offset"), 4);
        assert_eq!(tracker.chat_tracker.total_ack_offset(), 4);

        // 2c. CommandExecute rewrite on 1.20.4 (SessionPlayerCommand 0x04 with offset=2 -> ack(2) + rewritten 0x04 "newcmd ok")
        let mut cbuf = BytesMut::new();
        write_string(&mut cbuf, "oldcmd arg");
        cbuf.put_i64(1_700_000_000_002);
        cbuf.put_i64(0);
        write_varint(&mut cbuf, 0);
        write_varint(&mut cbuf, 2);
        cbuf.put_slice(&[0u8; 3]);
        c.send(RawPacket::new(0x04, cbuf.freeze()))
            .await
            .expect("send cmd 765");
        let cmd_ack = timeout(Duration::from_secs(2), b.next())
            .await
            .expect("t cack")
            .expect("s cack")
            .expect("p cack");
        assert_eq!(cmd_ack.id(), ack_id);
        let mut cack_s = &cmd_ack.payload()[..];
        assert_eq!(read_varint(&mut cack_s).expect("cmd ack offset"), 2);

        let rewritten_cmd = timeout(Duration::from_secs(2), b.next())
            .await
            .expect("t rcmd")
            .expect("s rcmd")
            .expect("p rcmd");
        assert_eq!(rewritten_cmd.id(), 0x04);
        let mut rcmd_s = &rewritten_cmd.payload()[..];
        assert_eq!(
            read_string(&mut rcmd_s, 32767).expect("rewritten 765"),
            "newcmd ok"
        );
        task.abort();
    }

    // 3. 26.3 (777) CommandExecute rewrite via UnsignedPlayerCommand (0x07)
    {
        let (mut c, mut b, _tracker, _tx, task) =
            setup_bridge_harness(777, plugins_dir.clone()).await;
        let mut cbuf = BytesMut::new();
        write_string(&mut cbuf, "oldcmd modern");
        c.send(RawPacket::new(0x07, cbuf.freeze()))
            .await
            .expect("send cmd 777");
        let got_cmd = timeout(Duration::from_secs(2), b.next())
            .await
            .expect("t cmd777")
            .expect("s cmd777")
            .expect("p cmd777");
        assert_eq!(
            got_cmd.id(),
            PacketRegistry::serverbound_unsigned_player_command(777).expect("ucmd 777")
        );
        let mut s = &got_cmd.payload()[..];
        assert_eq!(read_string(&mut s, 32767).expect("cmd 777"), "newcmd ok");
        task.abort();
    }
}

#[tokio::test]
async fn test_wasm_passthrough_and_swallowed_signed_commands_chat_ack_1_20_4_and_26_3() {
    use bytes::{BufMut, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::forwarding::PlayerProfile;
    use mc_protocol::{
        read_string, read_varint, write_string, write_varint, MinecraftCodec, PacketRegistry,
        RawPacket, RsaKeyManager,
    };
    use mc_proxy_core::command::{CommandAction, CommandEngine};
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::plugin_messaging::PluginMessageHandler;
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::wasm_plugin::WasmPluginManager;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let tmp = tempfile::tempdir().expect("tempdir");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");

    // WASM plugin 1: registers "passthru", "cancelcmd", and "oldproxy" roots without exporting `on_command`
    // so `passthru` resolves to CommandAction::PassThrough, while `on_command_execute` leaves `passthru`
    // untouched, cancels `cancelcmd`, and rewrites `oldproxy` -> `/newbackend ok`.
    let wat = r#"
        (module
            (import "env" "thredox_register_command" (func $reg_cmd (param i32 i32) (result i32)))
            (import "env" "thredox_cancel_event" (func $cancel))
            (import "env" "thredox_set_command" (func $set_cmd (param i32 i32) (result i32)))
            (memory (export "memory") 1)
            ;; 0..8: "passthru" (8)
            (data (i32.const 0) "passthru")
            ;; 16..25: "cancelcmd" (9)
            (data (i32.const 16) "cancelcmd")
            ;; 32..40: "oldproxy" (8)
            (data (i32.const 32) "oldproxy")
            ;; 48..62: "/newbackend ok" (14)
            (data (i32.const 48) "/newbackend ok")

            (func (export "on_load") (result i32)
                (drop (call $reg_cmd (i32.const 0) (i32.const 8)))
                (drop (call $reg_cmd (i32.const 16) (i32.const 9)))
                (drop (call $reg_cmd (i32.const 32) (i32.const 8)))
                (i32.const 0)
            )

            (func (export "on_command_execute") (param $u i32) (param $c i32) (param $cl i32)
                ;; "/cancelcmd" -> byte[1] == 'c' (99)
                (if (i32.and
                        (i32.ge_u (local.get $cl) (i32.const 10))
                        (i32.eq (i32.load8_u (i32.add (local.get $c) (i32.const 1))) (i32.const 99))
                    )
                    (then
                        (call $cancel)
                    )
                )
                ;; "/oldproxy" -> byte[1] == 'o' (111)
                (if (i32.and
                        (i32.ge_u (local.get $cl) (i32.const 9))
                        (i32.eq (i32.load8_u (i32.add (local.get $c) (i32.const 1))) (i32.const 111))
                    )
                    (then
                        (drop (call $set_cmd (i32.const 48) (i32.const 14)))
                    )
                )
            )
        )
    "#;
    std::fs::write(
        plugins_dir.join("cmd_passthrough_test.wasm"),
        wat::parse_str(wat).expect("compile wat"),
    )
    .expect("write wasm");

    fn build_signed_session_command(proto: i32, command: &str, offset: i32) -> RawPacket {
        let pkt_id = if proto >= 775 { 0x08 } else { 0x04 };
        let mut payload = BytesMut::new();
        write_string(&mut payload, command);
        payload.put_i64(1_700_000_000_123);
        payload.put_i64(987_654_321);
        write_varint(&mut payload, 1); // 1 signed argument
        write_string(&mut payload, "arg");
        payload.put_slice(&[0x33u8; 256]);
        write_varint(&mut payload, offset);
        payload.put_slice(&[0x01, 0x00, 0x00]); // FixedBitSet(20)
        if proto >= 770 {
            payload.put_u8(0x2A); // checksum byte on 1.21.5+
        }
        RawPacket::new(pkt_id, payload.freeze())
    }

    for proto in [765, 777] {
        let b_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
        let b_addr = b_listener.local_addr().expect("b addr");
        let c_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
        let c_addr = c_listener.local_addr().expect("c addr");

        let (c_res, pc_res) = tokio::join!(TcpStream::connect(c_addr), c_listener.accept());
        let mut client_framed = Framed::new(c_res.expect("c"), MinecraftCodec::new());
        let (proxy_client_stream, _) = pc_res.expect("pc");
        let (pb_res, ba_res) = tokio::join!(TcpStream::connect(b_addr), b_listener.accept());
        let proxy_ba_stream = pb_res.expect("pb");
        let mut backend_framed = Framed::new(ba_res.expect("ba").0, MinecraftCodec::new());

        let mut servers = HashMap::new();
        servers.insert("lobby".to_string(), ServerConfig::new(b_addr.to_string()));
        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            servers,
            routing: RoutingConfig {
                try_servers: vec!["lobby".to_string()],
                ..Default::default()
            },
            forwarding: ForwardingConfig {
                mode: ForwardingMode::None,
                ..Default::default()
            },
            online_mode: false,
            ..Default::default()
        }));
        let router = Arc::new(Router::new(cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let event_bus = Arc::new(EventBus::new());
        let scheduler = Arc::new(Scheduler::new());
        let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));
        let wasm_mgr = Arc::new(WasmPluginManager::new(
            plugins_dir.clone(),
            registry.clone(),
            router.clone(),
            event_bus.clone(),
            scheduler,
        ));
        wasm_mgr.hook_event_bus().await;
        assert_eq!(wasm_mgr.load_plugins().await, 1);
        plugin_mgr.set_wasm_manager(wasm_mgr);

        let cmd_engine = Arc::new(CommandEngine::new(
            cfg.clone(),
            router.clone(),
            registry.clone(),
            plugin_mgr.clone(),
        ));
        // Also verify a custom handler explicitly returning CommandAction::PassThrough
        cmd_engine.register_command(
            "rustpass",
            Some(Arc::new(|_, _| CommandAction::PassThrough)),
        );
        assert!(cmd_engine.has_root("passthru"));
        assert!(cmd_engine.has_root("rustpass"));

        let pm_handler = Arc::new(PluginMessageHandler::new(router.clone(), registry.clone()));
        let rsa = Arc::new(RsaKeyManager::generate().expect("rsa"));
        let mojang = Arc::new(MojangClient::default());
        let tracker = Arc::new(SessionStateTracker::new());
        tracker.set_already_in_play(true);
        let tracker_c = tracker.clone();
        let (_tx, rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
        let profile = PlayerProfile {
            id: Uuid::new_v4(),
            name: "SignedCmdTester".to_string(),
            properties: vec![],
        };

        let bridge_task = tokio::spawn(async move {
            let mut srv = BackendServer::new("lobby".into(), b_addr.to_string(), false, None);
            let mut c_framed = Framed::new(
                DynamicStream::new(proxy_client_stream),
                MinecraftCodec::new(),
            );
            let mut b_framed = Framed::new(proxy_ba_stream, MinecraftCodec::new());
            let ctx = BridgeContext {
                current_server: &mut srv,
                profile: &profile,
                client_addr: "127.0.0.1:42001".parse().expect("addr"),
                protocol_version: proto,
                is_switching: Arc::new(AtomicBool::new(false)),
                tracker: &tracker_c,
                forge_token: None,
            };
            let _ = crate::common::run_play_bridge(
                cfg,
                router,
                registry,
                event_bus,
                cmd_engine,
                pm_handler,
                plugin_mgr,
                None,
                rsa,
                mojang,
                &mut c_framed,
                &mut b_framed,
                ctx,
                rx,
            )
            .await;
        });

        let ack_id = PacketRegistry::serverbound_chat_acknowledgement(proto).expect("ack id");

        // 1a. WASM-registered "passthru" command -> PassThrough:
        // Backend MUST receive 0 ChatAcknowledgement packets and 1 exact original signed packet.
        let wasm_pt_pkt = build_signed_session_command(proto, "passthru arg", 5);
        client_framed
            .send(wasm_pt_pkt.clone())
            .await
            .expect("send wasm passthru");
        let got_wasm_pt = timeout(Duration::from_secs(2), backend_framed.next())
            .await
            .expect("timeout wasm pt")
            .expect("stream wasm pt")
            .expect("pkt wasm pt");
        assert_ne!(
            got_wasm_pt.id(),
            ack_id,
            "PassThrough signed command must NOT emit ChatAcknowledgement on proto {proto}"
        );
        assert_eq!(got_wasm_pt.id(), wasm_pt_pkt.id());
        assert_eq!(got_wasm_pt.payload(), wasm_pt_pkt.payload());
        assert!(
            timeout(Duration::from_millis(80), backend_framed.next())
                .await
                .is_err(),
            "Backend must receive exactly 1 packet for WASM PassThrough on proto {proto}"
        );
        assert_eq!(tracker.chat_tracker.acks_emitted(), 0);
        assert_eq!(tracker.chat_tracker.total_ack_offset(), 0);

        // 1b. Explicit custom CommandAction::PassThrough -> 0 ChatAcknowledgement, 1 original packet
        let rust_pt_pkt = build_signed_session_command(proto, "rustpass arg", 7);
        client_framed
            .send(rust_pt_pkt.clone())
            .await
            .expect("send rust passthru");
        let got_rust_pt = timeout(Duration::from_secs(2), backend_framed.next())
            .await
            .expect("timeout rust pt")
            .expect("stream rust pt")
            .expect("pkt rust pt");
        assert_eq!(got_rust_pt.id(), rust_pt_pkt.id());
        assert_eq!(got_rust_pt.payload(), rust_pt_pkt.payload());
        assert!(
            timeout(Duration::from_millis(80), backend_framed.next())
                .await
                .is_err(),
            "Backend must receive exactly 1 packet for custom PassThrough on proto {proto}"
        );
        assert_eq!(tracker.chat_tracker.acks_emitted(), 0);

        // 2a. Proxy-swallowed built-in command (/glist, offset=3) -> exactly 1 ChatAcknowledgement(3)
        let glist_pkt = build_signed_session_command(proto, "glist", 3);
        client_framed.send(glist_pkt).await.expect("send glist");
        let got_glist_ack = timeout(Duration::from_secs(2), backend_framed.next())
            .await
            .expect("timeout glist ack")
            .expect("stream glist ack")
            .expect("pkt glist ack");
        assert_eq!(got_glist_ack.id(), ack_id);
        let mut ack_slice = &got_glist_ack.payload()[..];
        assert_eq!(read_varint(&mut ack_slice).expect("glist offset"), 3);
        assert!(
            timeout(Duration::from_millis(80), backend_framed.next())
                .await
                .is_err(),
            "Swallowed /glist must NOT forward the command packet"
        );
        let client_reply = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("timeout glist reply")
            .expect("stream glist reply")
            .expect("pkt glist reply");
        assert_eq!(
            client_reply.id(),
            PacketRegistry::clientbound_system_chat(proto)
        );
        assert_eq!(tracker.chat_tracker.acks_emitted(), 1);
        assert_eq!(tracker.chat_tracker.total_ack_offset(), 3);

        // 2b. Plugin-cancelled registered command (/cancelcmd, offset=4) -> exactly 1 ChatAcknowledgement(4)
        let cancel_pkt = build_signed_session_command(proto, "cancelcmd", 4);
        client_framed
            .send(cancel_pkt)
            .await
            .expect("send cancelcmd");
        let got_cancel_ack = timeout(Duration::from_secs(2), backend_framed.next())
            .await
            .expect("timeout cancel ack")
            .expect("stream cancel ack")
            .expect("pkt cancel ack");
        assert_eq!(got_cancel_ack.id(), ack_id);
        let mut cancel_ack_slice = &got_cancel_ack.payload()[..];
        assert_eq!(
            read_varint(&mut cancel_ack_slice).expect("cancel offset"),
            4
        );
        assert!(
            timeout(Duration::from_millis(80), backend_framed.next())
                .await
                .is_err(),
            "Cancelled signed command must NOT forward command packet"
        );
        assert_eq!(tracker.chat_tracker.acks_emitted(), 2);
        assert_eq!(tracker.chat_tracker.total_ack_offset(), 7);

        // 2c. Rewritten registered command (oldproxy -> /newbackend ok, offset=6) ->
        // exactly 1 ChatAcknowledgement(6) + 1 unsigned rewritten command
        let rewrite_pkt = build_signed_session_command(proto, "oldproxy arg", 6);
        client_framed
            .send(rewrite_pkt)
            .await
            .expect("send oldproxy");
        let got_rewrite_ack = timeout(Duration::from_secs(2), backend_framed.next())
            .await
            .expect("timeout rewrite ack")
            .expect("stream rewrite ack")
            .expect("pkt rewrite ack");
        assert_eq!(got_rewrite_ack.id(), ack_id);
        let mut rw_ack_slice = &got_rewrite_ack.payload()[..];
        assert_eq!(read_varint(&mut rw_ack_slice).expect("rewrite offset"), 6);

        let got_rewritten = timeout(Duration::from_secs(2), backend_framed.next())
            .await
            .expect("timeout rewritten cmd")
            .expect("stream rewritten cmd")
            .expect("pkt rewritten cmd");
        let expected_unsigned_id = if proto >= 766 {
            PacketRegistry::serverbound_unsigned_player_command(proto).expect("ucmd")
        } else {
            0x04
        };
        assert_eq!(got_rewritten.id(), expected_unsigned_id);
        let mut rw_cmd_slice = &got_rewritten.payload()[..];
        assert_eq!(
            read_string(&mut rw_cmd_slice, 32767).expect("rewritten cmd"),
            "newbackend ok"
        );
        assert!(
            timeout(Duration::from_millis(80), backend_framed.next())
                .await
                .is_err(),
            "Rewritten command must emit only 1 ChatAcknowledgement"
        );
        assert_eq!(tracker.chat_tracker.acks_emitted(), 3);
        assert_eq!(tracker.chat_tracker.total_ack_offset(), 13);

        bridge_task.abort();
    }
}
