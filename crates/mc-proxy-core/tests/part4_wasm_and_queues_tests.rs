mod common;

use crate::common::run_play_bridge;
use arc_swap::ArcSwap;
use bytes::{BufMut, Bytes, BytesMut};
use futures_util::{SinkExt, StreamExt};
use mc_config::{ProxyConfig, ServerConfig};
use mc_limbo::{Dimension, Location};
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{
    extract_text_from_nbt, write_string, write_varint, HandshakePacket, LoginStartPacket,
    LoginSuccessPacket, MinecraftCodec, NextState, PacketRegistry, RawPacket, StatusResponsePacket,
};
use mc_proxy_core::command::{CommandAction, CommandEngine};
use mc_proxy_core::crypto_stream::DynamicStream;
use mc_proxy_core::event::{with_event_player_uuid, EventBus, ProxyEvent};
use mc_proxy_core::limbo::{LimboManager, MAX_LIMBO_COMMAND_QUEUE_CAPACITY};
use mc_proxy_core::mojang::MojangClient;
use mc_proxy_core::permissions::CommandSource;
use mc_proxy_core::plugin::PluginManager;
use mc_proxy_core::plugin_messaging::PluginMessageHandler;
use mc_proxy_core::registry::{
    PlayerInfo, PlayerSessionEvent, SessionRegistry, MAX_INTERNAL_QUEUE_CAPACITY,
};
use mc_proxy_core::router::{BackendServer, Router};
use mc_proxy_core::scheduler::Scheduler;
use mc_proxy_core::server::ProxyServer;
use mc_proxy_core::session::play_phase::{BridgeContext, MAX_PENDING_PROXY_PACKETS};
use mc_proxy_core::session::state_tracker::SessionStateTracker;
use mc_proxy_core::session::SessionHandler;
use mc_proxy_core::wasm_plugin::{
    LoadedWasmPlugin, WasmPluginManager, WASM_MAX_MEMORY_BYTES, WASM_MAX_MEMORY_PAGES,
    WASM_MAX_TABLE_ELEMENTS,
};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::time::{timeout, Duration};
use tokio_util::codec::Framed;
use uuid::Uuid;

fn ensure_example_wasm_path(file_name: &str) -> PathBuf {
    static BUILD_ONCE: OnceLock<Result<(), String>> = OnceLock::new();
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let pkg_names = [
        ("thredox-announcer.wasm", "thredox_announcer.wasm"),
        ("thredox-hub.wasm", "thredox_hub.wasm"),
        ("thredox-maintenance.wasm", "thredox_maintenance.wasm"),
        ("thredox-limbo-example.wasm", "thredox_limbo_example.wasm"),
    ];
    let dist_path = repo_root.join("plugins-examples/dist").join(file_name);
    if dist_path.exists() {
        return dist_path;
    }

    let cargo_file = pkg_names
        .iter()
        .find(|(d, _)| *d == file_name)
        .map(|(_, c)| *c)
        .unwrap_or(file_name);

    let res = BUILD_ONCE.get_or_init(|| {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let out = std::process::Command::new(cargo)
            .current_dir(&repo_root)
            .args([
                "build",
                "--manifest-path",
                "plugins-examples/Cargo.toml",
                "--target",
                "wasm32-unknown-unknown",
                "--release",
                "--locked",
            ])
            .output()
            .map_err(|e| format!("failed spawning cargo build for plugins-examples: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
        }
        Ok(())
    });
    if let Err(err) = res {
        panic!("failed compiling plugins-examples wasm crates: {err}");
    }

    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .map(|p| {
            if p.is_relative() {
                repo_root.join(p)
            } else {
                p
            }
        })
        .unwrap_or_else(|| repo_root.join("plugins-examples/target"));
    target_dir
        .join("wasm32-unknown-unknown/release")
        .join(cargo_file)
}

async fn send_slp_ping(addr: SocketAddr, proto: i32) -> serde_json::Value {
    let stream = timeout(Duration::from_secs(2), TcpStream::connect(addr))
        .await
        .expect("tcp connect timeout")
        .expect("tcp connect");
    let mut cf = Framed::new(stream, MinecraftCodec::new());
    cf.send(RawPacket::new(
        HandshakePacket::PACKET_ID,
        HandshakePacket {
            protocol_version: proto,
            server_address: "127.0.0.1".to_string(),
            server_port: addr.port(),
            next_state: NextState::Status,
        }
        .encode(),
    ))
    .await
    .expect("send handshake");
    cf.send(RawPacket::new(0x00, Bytes::new()))
        .await
        .expect("send status request");
    let resp = timeout(Duration::from_secs(2), cf.next())
        .await
        .expect("slp status timeout")
        .expect("slp status frame")
        .expect("slp status packet");
    let decoded = StatusResponsePacket::decode(resp.payload().clone()).expect("decode status");
    serde_json::from_str(&decoded.json_response).expect("parse status json")
}

#[test]
fn test_part4_wasm_store_limits_and_host_grow_caps() {
    assert_eq!(WASM_MAX_MEMORY_BYTES, 16 * 1024 * 1024);
    assert_eq!(WASM_MAX_MEMORY_PAGES, 256);
    assert_eq!(WASM_MAX_TABLE_ELEMENTS, 10_000);

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg));
    let registry = Arc::new(SessionRegistry::new());
    let tmp = tempfile::tempdir().expect("tempdir");

    // 1. Guest calling memory.grow(1024) (64 MiB) must be denied by StoreLimits (-1) without OOM,
    //    and progressive growth must stop at <= WASM_MAX_MEMORY_PAGES (256 = 16 MiB).
    let grow_wat = r#"
        (module
            (import "env" "thredox_cancel_event" (func $cancel))
            (memory (export "memory") 1)
            (func (export "on_load") (result i32)
                (local $i i32)
                ;; Single 1024-page (64 MiB) allocation must be rejected (-1)
                (if (i32.ne (memory.grow (i32.const 1024)) (i32.const -1))
                    (then (call $cancel))
                )
                ;; Memory size must remain 1 page after denied growth
                (if (i32.ne (memory.size) (i32.const 1))
                    (then (call $cancel))
                )
                ;; Loop 20 x 64-page allocations -> allowed up to 256 pages max, denied beyond 256
                (local.set $i (i32.const 0))
                (loop $l
                    (drop (memory.grow (i32.const 64)))
                    (local.set $i (i32.add (local.get $i) (i32.const 1)))
                    (br_if $l (i32.lt_s (local.get $i) (i32.const 20)))
                )
                ;; After exhausting cap, memory.size must never exceed 256 pages
                (if (i32.gt_s (memory.size) (i32.const 256))
                    (then (call $cancel))
                )
                ;; Any further growth once near cap must fail (-1)
                (if (i32.ne (memory.grow (i32.const 64)) (i32.const -1))
                    (then (call $cancel))
                )
                (i32.const 0)
            )
        )
    "#;
    let grow_wasm = wat::parse_str(grow_wat).expect("compile grow wat");
    let grow_plugin = LoadedWasmPlugin::from_bytes_with_plugins_dir(
        "grow-cap-tester",
        "1.0.0",
        None,
        &grow_wasm,
        tmp.path().to_path_buf(),
    )
    .expect("load grow-cap-tester");
    let assertion_failed = grow_plugin
        .call_hook("on_load", registry.clone(), router.clone())
        .expect("run grow-cap on_load");
    assert!(
        !assertion_failed,
        "StoreLimits must deny 1024-page and >256-page growth without OOM"
    );

    // 2. Module declaring >256 initial linear memory pages must fail at instantiation
    let huge_mem_wat = r#"
        (module
            (memory (export "memory") 1025)
            (func (export "on_load") (result i32) (i32.const 0))
        )
    "#;
    let huge_mem_wasm = wat::parse_str(huge_mem_wat).expect("compile huge mem wat");
    assert!(
        LoadedWasmPlugin::from_bytes_with_plugins_dir(
            "huge-init-mem",
            "1.0.0",
            None,
            &huge_mem_wasm,
            tmp.path().to_path_buf(),
        )
        .is_err(),
        "Initial memory > WASM_MAX_MEMORY_PAGES must be rejected at instantiation"
    );

    // 3. Oversized initial table (>10_000 elements) must be rejected, and table.grow past limit denied
    let huge_table_wat = r#"
        (module
            (memory (export "memory") 1)
            (table (export "t") 10001 funcref)
        )
    "#;
    let huge_table_wasm = wat::parse_str(huge_table_wat).expect("compile huge table wat");
    assert!(
        LoadedWasmPlugin::from_bytes_with_plugins_dir(
            "huge-table",
            "1.0.0",
            None,
            &huge_table_wasm,
            tmp.path().to_path_buf(),
        )
        .is_err(),
        "Table exceeding WASM_MAX_TABLE_ELEMENTS must be rejected at instantiation"
    );

    let grow_table_wat = r#"
        (module
            (import "env" "thredox_cancel_event" (func $cancel))
            (memory (export "memory") 1)
            (table $t (export "t") 1 20000 funcref)
            (func (export "on_load") (result i32)
                (if (i32.ne (table.grow $t (ref.null func) (i32.const 10000)) (i32.const -1))
                    (then (call $cancel))
                )
                (i32.const 0)
            )
        )
    "#;
    let grow_table_wasm = wat::parse_str(grow_table_wat).expect("compile grow table wat");
    let grow_table_plugin = LoadedWasmPlugin::from_bytes_with_plugins_dir(
        "grow-table-cap",
        "1.0.0",
        None,
        &grow_table_wasm,
        tmp.path().to_path_buf(),
    )
    .expect("load grow-table-cap");
    assert!(
        !grow_table_plugin
            .call_hook("on_load", registry, router)
            .expect("call table grow"),
        "table.grow beyond WASM_MAX_TABLE_ELEMENTS must return -1"
    );
}

#[tokio::test]
async fn test_part4_host_memory_allocate_guest_slot_enforces_page_ceiling() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir");

    // Plugin at exact 256-page limit WITHOUT thredox_alloc: host fallback mem.grow must deny (256+1 > 256)
    let full_mem_wat = r#"
        (module
            (import "env" "thredox_cancel_event" (func $cancel))
            (memory (export "memory") 256)
            (func (export "on_player_chat") (param i32 i32 i32)
                (call $cancel)
            )
        )
    "#;
    // Control plugin at 1 page WITHOUT thredox_alloc: host fallback mem.grow succeeds (1+1 <= 256)
    let small_mem_wat = r#"
        (module
            (import "env" "thredox_cancel_event" (func $cancel))
            (memory (export "memory") 1)
            (func (export "on_player_chat") (param i32 i32 i32)
                (call $cancel)
            )
        )
    "#;

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());

    std::fs::write(
        plugins_dir.join("host_cap.wasm"),
        wat::parse_str(full_mem_wat).expect("compile full mem"),
    )
    .expect("write full mem");

    let mgr = Arc::new(WasmPluginManager::new(
        plugins_dir.clone(),
        registry.clone(),
        router.clone(),
        event_bus.clone(),
        scheduler.clone(),
    ));
    mgr.hook_event_bus().await;
    assert_eq!(mgr.load_plugins().await, 1);

    // 15 MiB fits within 16 MiB (256 pages) even when falling back from 1 initial page -> must succeed
    let within_cap_payload = "x".repeat(15 * 1024 * 1024);
    // 16 MiB + UUID/cursor > WASM_MAX_MEMORY_BYTES (16 MiB) / WASM_MAX_MEMORY_PAGES (256) -> must deny
    let over_cap_payload = "x".repeat(16 * 1024 * 1024);

    let mut ev_full = ProxyEvent::PlayerChat {
        player_uuid: Uuid::new_v4(),
        message: over_cap_payload.clone(),
        is_signed: false,
        cancelled: false,
        modified_message: None,
    };
    event_bus.post(&mut ev_full).await;
    assert!(
        matches!(
            ev_full,
            ProxyEvent::PlayerChat {
                cancelled: false,
                ..
            }
        ),
        "Host allocate_guest_slot must refuse fallback growth past WASM_MAX_MEMORY_PAGES"
    );

    // Replace with 1-page module without thredox_alloc:
    // 15 MiB grows up to <= 256 pages and succeeds; 16 MiB exceeds 256 pages and is refused cleanly.
    std::fs::write(
        plugins_dir.join("host_cap.wasm"),
        wat::parse_str(small_mem_wat).expect("compile small mem"),
    )
    .expect("write small mem");
    assert_eq!(mgr.reload_plugins().await, 1);

    let mut ev_ok = ProxyEvent::PlayerChat {
        player_uuid: Uuid::new_v4(),
        message: within_cap_payload,
        is_signed: false,
        cancelled: false,
        modified_message: None,
    };
    event_bus.post(&mut ev_ok).await;
    assert!(
        matches!(
            ev_ok,
            ProxyEvent::PlayerChat {
                cancelled: true,
                ..
            }
        ),
        "Host allocate_guest_slot must allow fallback growth within WASM_MAX_MEMORY_PAGES"
    );

    let mut ev_small = ProxyEvent::PlayerChat {
        player_uuid: Uuid::new_v4(),
        message: over_cap_payload,
        is_signed: false,
        cancelled: false,
        modified_message: None,
    };
    event_bus.post(&mut ev_small).await;
    assert!(
        matches!(
            ev_small,
            ProxyEvent::PlayerChat {
                cancelled: false,
                ..
            }
        ),
        "Host allocate_guest_slot must deny >16 MiB growth even from 1-page module"
    );
}

#[tokio::test]
async fn test_part4_all_four_example_plugins_under_memory_quota() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir");

    let files = [
        "thredox-announcer.wasm",
        "thredox-hub.wasm",
        "thredox-maintenance.wasm",
        "thredox-limbo-example.wasm",
    ];
    for name in files {
        let src = ensure_example_wasm_path(name);
        std::fs::copy(&src, plugins_dir.join(name))
            .unwrap_or_else(|e| panic!("failed copying {}: {e}", src.display()));
    }

    let cfg = common::make_test_config(HashMap::new(), Vec::new());
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let limbo_mgr = Arc::new(LimboManager::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));
    let wasm_mgr = Arc::new(WasmPluginManager::new(
        plugins_dir,
        registry.clone(),
        router.clone(),
        event_bus.clone(),
        scheduler,
    ));
    wasm_mgr.set_limbo_manager(limbo_mgr.clone());
    wasm_mgr.hook_event_bus().await;
    wasm_mgr.hook_limbo();
    plugin_mgr.set_wasm_manager(wasm_mgr.clone());

    assert_eq!(
        wasm_mgr.load_plugins().await,
        4,
        "All 4 example WASM plugins must load under 16 MiB StoreLimits quota"
    );
    assert!(
        limbo_mgr.worlds().world_count() >= 1,
        "thredox-limbo-example must create its virtual Limbo world under StoreLimits"
    );

    let p_uuid = Uuid::new_v4();
    let (tx, mut rx) = mpsc::channel(MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: p_uuid,
            username: "QuotaTester".to_string(),
            current_server: "survival".to_string(),
            client_addr: "127.0.0.1:41050".parse().expect("addr"),
            ping_ms: 10,
        },
        tx,
    );

    let engine = Arc::new(CommandEngine::new(
        cfg,
        router,
        registry,
        plugin_mgr.clone(),
    ));
    let src = CommandSource::Player {
        uuid: p_uuid,
        username: "QuotaTester".to_string(),
        current_server: "survival".to_string(),
        protocol_version: 765,
    };

    assert!(engine.has_root("hub"));
    assert!(engine.has_root("maintenance"));
    assert!(engine.has_root("announce"));

    let _ = engine.execute_async(&src, "/hub").await;
    let mut saw_switch = false;
    while let Ok(ev) = rx.try_recv() {
        if let PlayerSessionEvent::SwitchServer(target) = ev {
            if target == "lobby" {
                saw_switch = true;
            }
        }
    }
    assert!(
        saw_switch,
        "/hub must function cleanly within StoreLimits quota"
    );

    let maint_res = engine
        .execute_async(&CommandSource::Console, "/maintenance status")
        .await;
    assert!(matches!(maint_res, CommandAction::Reply(_)));

    let mut chat = ProxyEvent::PlayerChat {
        player_uuid: p_uuid,
        message: "hello quota".to_string(),
        is_signed: false,
        cancelled: false,
        modified_message: None,
    };
    event_bus.post(&mut chat).await;

    plugin_mgr.shutdown_plugins().await;
    assert!(!engine.has_root("hub"));
    assert!(!engine.has_root("maintenance"));
    assert!(!engine.has_root("announce"));
    assert_eq!(
        limbo_mgr.worlds().world_count(),
        0,
        "shutdown_plugins must invoke on_unload and destroy plugin-owned Limbo worlds"
    );
}

#[test]
fn test_part4_slow_wasm_hook_does_not_block_async_worker_and_preserves_context() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("single-worker runtime");

    rt.block_on(async {
        let tmp_proxy = tempfile::tempdir().expect("tmp proxy");
        let tmp_wasm = tempfile::tempdir().expect("tmp wasm");
        let plugins_dir = tmp_wasm.path().join("plugins");
        std::fs::create_dir_all(&plugins_dir).expect("mkdir plugins");

        // Slow plugin consuming ~1.5M fuel per on_player_chat while writing progress flags.
        let slow_wat = r#"
            (module
                (import "env" "thredox_config_write" (func $cfg_write (param i32 i32 i32 i32) (result i32)))
                (import "env" "thredox_cancel_event" (func $cancel))
                (memory (export "memory") 1)

                (data (i32.const 0) "{\"id\":\"slow-hook\",\"name\":\"SlowHook\",\"version\":\"1.0.0\",\"abi_version\":1}")
                ;; 128..139: "started.txt" (11)
                (data (i32.const 128) "started.txt")
                ;; 160..167: "running" (7)
                (data (i32.const 160) "running")
                ;; 192..204: "finished.txt" (12)
                (data (i32.const 192) "finished.txt")
                ;; 224..228: "done" (4)
                (data (i32.const 224) "done")
                ;; 256..266: "pm_ctx.txt" (10)
                (data (i32.const 256) "pm_ctx.txt")
                ;; 288..298: "check_uuid" (10)
                (data (i32.const 288) "check_uuid")

                (func (export "thredox_plugin_meta") (result i64)
                    (i64.or
                        (i64.shl (i64.const 0) (i64.const 32))
                        (i64.const 70)
                    )
                )

                (func (export "on_player_chat") (param $u i32) (param $m i32) (param $ml i32)
                    (local $i i32)
                    (local $acc i32)
                    (drop (call $cfg_write (i32.const 128) (i32.const 11) (i32.const 160) (i32.const 7)))
                    (local.set $i (i32.const 0))
                    (local.set $acc (i32.const 1))
                    ;; ~220_000 iterations * ~7 instrs = ~1.54M fuel (< 2M fuel limit)
                    (loop $spin
                        (local.set $acc (i32.add (local.get $acc) (local.get $i)))
                        (local.set $i (i32.add (local.get $i) (i32.const 1)))
                        (br_if $spin (i32.lt_s (local.get $i) (i32.const 220000)))
                    )
                    (drop (call $cfg_write (i32.const 192) (i32.const 12) (i32.const 224) (i32.const 4)))
                    (call $cancel)
                )

                (func (export "on_plugin_message") (param $u i32) (param $ch i32) (param $chl i32) (param $dp i32) (param $dl i32)
                    ;; Check first byte of UUID non-zero (propagated from with_event_player_uuid across spawn_blocking)
                    ;; and data len == 10 ("check_uuid")
                    (if (i32.and
                            (i32.ne (i32.load8_u (local.get $u)) (i32.const 0))
                            (i32.eq (local.get $dl) (i32.const 10))
                        )
                        (then
                            (if (i32.eq (i32.load8_u (local.get $dp)) (i32.const 99)) ;; 'c'
                                (then
                                    (drop (call $cfg_write (i32.const 256) (i32.const 10) (i32.const 288) (i32.const 10)))
                                    (call $cancel)
                                )
                            )
                        )
                    )
                )
            )
        "#;
        std::fs::write(
            plugins_dir.join("slow_hook.wasm"),
            wat::parse_str(slow_wat).expect("compile slow wat"),
        )
        .expect("write slow wasm");

        // Start a real ProxyServer on the same 1-worker Tokio runtime to test concurrent SLP pings.
        let proxy_cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
        let proxy_router = Arc::new(Router::new(proxy_cfg.clone()));
        let proxy_registry = Arc::new(SessionRegistry::new());
        let proxy_mojang = Arc::new(MojangClient::default());
        let listener =
            ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &proxy_cfg.load())
                .expect("listener");
        let proxy_addr = listener.local_addr().expect("proxy addr");
        let proxy = ProxyServer::new_in_dir(
            proxy_cfg.clone(),
            proxy_router.clone(),
            proxy_registry.clone(),
            proxy_mojang,
            tmp_proxy.path().to_path_buf(),
        )
        .expect("proxy server");
        let (sd_tx, sd_rx) = watch::channel(false);
        let proxy_handle = tokio::spawn(async move {
            let _ = proxy.run(listener, sd_rx).await;
        });

        let event_bus = Arc::new(EventBus::new());
        let scheduler = Arc::new(Scheduler::new());
        let wasm_mgr = Arc::new(WasmPluginManager::new(
            plugins_dir.clone(),
            proxy_registry,
            proxy_router,
            event_bus.clone(),
            scheduler,
        ));
        wasm_mgr.hook_event_bus().await;
        assert_eq!(wasm_mgr.load_plugins().await, 1);

        // Fire 6 concurrent slow chat events onto the blocking pool.
        let mut chat_handles = Vec::new();
        for i in 0..6 {
            let bus = event_bus.clone();
            chat_handles.push(tokio::spawn(async move {
                let mut chat = ProxyEvent::PlayerChat {
                    player_uuid: Uuid::new_v4(),
                    message: format!("slow-msg-{i}"),
                    is_signed: false,
                    cancelled: false,
                    modified_message: None,
                };
                bus.post(&mut chat).await;
                matches!(chat, ProxyEvent::PlayerChat { cancelled: true, .. })
            }));
        }

        // Wait until WASM hook has actively entered CPU loop, then run SLP pings on the same 1 worker thread.
        let started_path = plugins_dir.join("slow-hook/started.txt");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !started_path.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert!(started_path.exists(), "slow WASM hook must start executing");

        for _ in 0..3 {
            let ping = send_slp_ping(proxy_addr, 765).await;
            assert!(ping.get("version").is_some(), "SLP ping must reply cleanly");
        }

        for h in chat_handles {
            assert!(h.await.expect("join chat task"), "slow chat event must cancel");
        }
        assert_eq!(
            std::fs::read_to_string(plugins_dir.join("slow-hook/finished.txt")).expect("read done"),
            "done"
        );

        // Verify event task-local player UUID context propagates cleanly into spawn_blocking.
        let ctx_uuid = Uuid::from_bytes([0xAB; 16]);
        let mut pm = ProxyEvent::PluginMessage {
            channel: "test:ctx".to_string(),
            data: b"check_uuid".to_vec(),
            cancelled: false,
        };
        with_event_player_uuid(ctx_uuid, event_bus.post(&mut pm)).await;
        assert!(
            matches!(pm, ProxyEvent::PluginMessage { cancelled: true, .. }),
            "with_event_player_uuid must propagate across spawn_blocking to on_plugin_message"
        );
        assert_eq!(
            std::fs::read_to_string(plugins_dir.join("slow-hook/pm_ctx.txt")).expect("read pm"),
            "check_uuid"
        );

        let _ = sd_tx.send(true);
        let _ = timeout(Duration::from_secs(3), proxy_handle).await;
    });
}

#[tokio::test]
async fn test_part4_cross_plugin_reentrant_permission_under_spawn_blocking() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir");

    // Plugin 1: grants "probe.allow" (1) and denies "probe.deny" (-1)
    let perm_wat = r#"
        (module
            (memory (export "memory") 1)
            (data (i32.const 0) "{\"id\":\"perm-prov\",\"name\":\"PermProv\",\"version\":\"1.0.0\",\"abi_version\":1}")
            (func (export "thredox_plugin_meta") (result i64)
                (i64.or (i64.shl (i64.const 0) (i64.const 32)) (i64.const 70))
            )
            (func (export "on_permission_check") (param $u i32) (param $np i32) (param $nl i32) (result i32)
                ;; Check byte 6 ('a' = 97 in "probe.allow", 'd' = 100 in "probe.deny")
                (if (i32.eq (local.get $nl) (i32.const 11))
                    (then
                        (if (i32.eq (i32.load8_u (i32.add (local.get $np) (i32.const 6))) (i32.const 97))
                            (then (return (i32.const 1)))
                        )
                    )
                )
                (if (i32.eq (local.get $nl) (i32.const 10))
                    (then
                        (if (i32.eq (i32.load8_u (i32.add (local.get $np) (i32.const 6))) (i32.const 100))
                            (then (return (i32.const -1)))
                        )
                    )
                )
                (i32.const 0)
            )
        )
    "#;

    // Plugin 2: registers "permprobe" command and re-entrantly calls thredox_has_permission
    let cmd_wat = r#"
        (module
            (import "env" "thredox_register_command" (func $reg_cmd (param i32 i32) (result i32)))
            (import "env" "thredox_has_permission" (func $has_perm (param i32 i32 i32) (result i32)))
            (import "env" "thredox_reply_command" (func $reply (param i32 i32)))
            (memory (export "memory") 1)

            (data (i32.const 0) "{\"id\":\"cmd-caller\",\"name\":\"CmdCaller\",\"version\":\"1.0.0\",\"abi_version\":1}")
            ;; 128..137: "permprobe" (9)
            (data (i32.const 128) "permprobe")
            ;; 160..171: "probe.allow" (11)
            (data (i32.const 160) "probe.allow")
            ;; 192..202: "probe.deny" (10)
            (data (i32.const 192) "probe.deny")
            ;; 224..226: "ok" (2)
            (data (i32.const 224) "ok")
            ;; 240..244: "fail" (4)
            (data (i32.const 240) "fail")

            (func (export "thredox_plugin_meta") (result i64)
                (i64.or (i64.shl (i64.const 0) (i64.const 32)) (i64.const 72))
            )

            (func (export "on_load")
                (drop (call $reg_cmd (i32.const 128) (i32.const 9)))
            )

            (func (export "on_command") (param $u i32) (param $con i32) (param $cp i32) (param $cl i32) (param $ap i32) (param $al i32)
                (local $a i32)
                (local $d i32)
                (local.set $a (call $has_perm (local.get $u) (i32.const 160) (i32.const 11)))
                (local.set $d (call $has_perm (local.get $u) (i32.const 192) (i32.const 10)))
                (if (i32.and (i32.eq (local.get $a) (i32.const 1)) (i32.eq (local.get $d) (i32.const 0)))
                    (then (call $reply (i32.const 224) (i32.const 2)))
                    (else (call $reply (i32.const 240) (i32.const 4)))
                )
            )
        )
    "#;

    std::fs::write(
        plugins_dir.join("perm_prov.wasm"),
        wat::parse_str(perm_wat).expect("compile perm wat"),
    )
    .expect("write perm");
    std::fs::write(
        plugins_dir.join("cmd_caller.wasm"),
        wat::parse_str(cmd_wat).expect("compile cmd wat"),
    )
    .expect("write cmd");

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg.clone()));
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
    assert_eq!(wasm_mgr.load_plugins().await, 2);

    let engine = Arc::new(CommandEngine::new(cfg, router, registry, plugin_mgr));
    assert!(engine.has_root("permprobe"));

    // Run 8 concurrent execute_async calls cross-invoking on_command -> thredox_has_permission -> on_permission_check
    let mut joins = Vec::new();
    for i in 0..8u8 {
        let eng = engine.clone();
        joins.push(tokio::spawn(async move {
            let src = CommandSource::Player {
                uuid: Uuid::from_bytes([i + 1; 16]),
                username: format!("PermUser{i}"),
                current_server: "lobby".to_string(),
                protocol_version: 765,
            };
            eng.execute_async(&src, "/permprobe").await
        }));
    }

    for j in joins {
        let action = timeout(Duration::from_secs(3), j)
            .await
            .expect("re-entrant cross-plugin permission check must not deadlock")
            .expect("join ok");
        assert!(
            matches!(action, CommandAction::Reply(ref s) if s == "ok"),
            "Expected Reply(\"ok\"), got {action:?}"
        );
    }
}

#[tokio::test]
async fn test_part4_proxy_server_clean_shutdown_calls_on_unload() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("mkdir");

    let shutdown_wat = r#"
        (module
            (import "env" "thredox_config_write" (func $cfg_write (param i32 i32 i32 i32) (result i32)))
            (import "env" "thredox_limbo_create_world" (func $mk_world (param i32 i32 i32) (result i32)))
            (memory (export "memory") 1)

            (data (i32.const 0) "{\"id\":\"shutdown-probe\",\"name\":\"ShutdownProbe\",\"version\":\"1.0.0\",\"abi_version\":1}")
            ;; 128..138: "loaded.txt" (10)
            (data (i32.const 128) "loaded.txt")
            ;; 144..150: "loaded" (6)
            (data (i32.const 144) "loaded")
            ;; 160..176: "unload_proof.txt" (16)
            (data (i32.const 160) "unload_proof.txt")
            ;; 192..208: "unloaded_cleanly" (16)
            (data (i32.const 192) "unloaded_cleanly")

            (func (export "thredox_plugin_meta") (result i64)
                (i64.or (i64.shl (i64.const 0) (i64.const 32)) (i64.const 80))
            )

            (func (export "on_load")
                (drop (call $mk_world (i32.const 0) (i32.const -64) (i32.const 384)))
                (drop (call $cfg_write (i32.const 128) (i32.const 10) (i32.const 144) (i32.const 6)))
            )

            (func (export "on_unload")
                (drop (call $cfg_write (i32.const 160) (i32.const 16) (i32.const 192) (i32.const 16)))
            )
        )
    "#;
    std::fs::write(
        plugins_dir.join("shutdown_probe.wasm"),
        wat::parse_str(shutdown_wat).expect("compile shutdown probe"),
    )
    .expect("write shutdown probe");

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let listener = ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &cfg.load())
        .expect("bind listener");
    let proxy_addr = listener.local_addr().expect("proxy addr");

    let proxy = ProxyServer::new_in_dir(cfg, router, registry, mojang, tmp.path().to_path_buf())
        .expect("create ProxyServer");
    let (sd_tx, sd_rx) = watch::channel(false);
    let proxy_handle = tokio::spawn(async move { proxy.run(listener, sd_rx).await });

    let loaded_path = plugins_dir.join("shutdown-probe/loaded.txt");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !loaded_path.exists() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        loaded_path.exists(),
        "ProxyServer must load WASM plugins on startup"
    );

    // Confirm proxy accepts traffic cleanly before shutting down
    let ping = send_slp_ping(proxy_addr, 765).await;
    assert!(ping.get("version").is_some());

    let unload_path = plugins_dir.join("shutdown-probe/unload_proof.txt");
    assert!(
        !unload_path.exists(),
        "unload_proof.txt must not exist before clean shutdown"
    );

    sd_tx.send(true).expect("signal shutdown");
    let run_res = timeout(Duration::from_secs(5), proxy_handle)
        .await
        .expect("proxy shutdown timeout")
        .expect("proxy task join");
    assert!(run_res.is_ok(), "ProxyServer::run must exit cleanly");

    let proof = std::fs::read_to_string(&unload_path)
        .expect("on_unload must write unload_proof.txt during ProxyServer shutdown");
    assert_eq!(proof, "unloaded_cleanly");
}

#[test]
fn test_part4_session_registry_bounded_channel_rejects_overflow_without_panic() {
    assert_eq!(MAX_INTERNAL_QUEUE_CAPACITY, 4096);
    let registry = SessionRegistry::new();
    let uuid = Uuid::new_v4();
    let (tx, mut rx) = mpsc::channel(2);
    registry.register_session(
        PlayerInfo {
            uuid,
            username: "BoundedBot".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:41500".parse().expect("addr"),
            ping_ms: 5,
        },
        tx,
    );

    assert!(registry.send_to_player(&uuid, PlayerSessionEvent::SendMessage("m1".into())));
    assert!(registry.send_to_player(&uuid, PlayerSessionEvent::SendMessage("m2".into())));
    // Queue is full (capacity = 2): extra sends and broadcasts must drop cleanly with false / 0, never panic.
    assert!(!registry.send_to_player(&uuid, PlayerSessionEvent::SendMessage("m3".into())));
    registry.broadcast(PlayerSessionEvent::SendMessage("broadcast-overflow".into()));

    let m1 = rx.try_recv().expect("m1");
    let m2 = rx.try_recv().expect("m2");
    assert!(matches!(m1, PlayerSessionEvent::SendMessage(ref s) if s == "m1"));
    assert!(matches!(m2, PlayerSessionEvent::SendMessage(ref s) if s == "m2"));
    assert!(
        rx.try_recv().is_err(),
        "overflow packets must not enter bounded queue"
    );
}

#[tokio::test]
async fn test_part4_limbo_command_queue_bounded_rejects_overflow_without_panic() {
    assert_eq!(MAX_LIMBO_COMMAND_QUEUE_CAPACITY, 4096);
    let proto = 765;

    // Minimal mock backend accepting post-Limbo release
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let backend_addr = backend_listener.local_addr().expect("addr");
    let _backend_task = tokio::spawn(async move {
        if let Ok((sock, _)) = backend_listener.accept().await {
            let mut f = Framed::new(sock, MinecraftCodec::new());
            let _ = f.next().await; // HS
            let _ = f.next().await; // LS
            let _ = f
                .send(RawPacket::new(
                    LoginSuccessPacket::PACKET_ID,
                    LoginSuccessPacket {
                        uuid: Uuid::new_v4(),
                        username: "BoundedLimbo".to_string(),
                        properties: vec![],
                        strict_error_handling: true,
                        session_id: None,
                    }
                    .encode_for_protocol(proto),
                ))
                .await;
            let _ = f.next().await; // LoginAck
            let _ = f
                .send(RawPacket::new(
                    PacketRegistry::clientbound_finish_configuration(proto),
                    Bytes::new(),
                ))
                .await;
            let _ = f.next().await; // FinishCfgAck
            let mut join_buf = BytesMut::new();
            join_buf.put_i32(42);
            join_buf.put_u8(0);
            write_varint(&mut join_buf, 1);
            write_string(&mut join_buf, "minecraft:overworld");
            write_varint(&mut join_buf, 20);
            write_varint(&mut join_buf, 10);
            write_varint(&mut join_buf, 10);
            join_buf.put_u8(0);
            join_buf.put_u8(1);
            join_buf.put_u8(0);
            join_buf.put_u8(0);
            join_buf.put_u8(0);
            write_varint(&mut join_buf, 0);
            let _ = f
                .send(RawPacket::new(
                    PacketRegistry::clientbound_game_join(proto),
                    join_buf.freeze(),
                ))
                .await;
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });

    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));
    let cfg = common::make_test_config(servers, vec!["lobby".into()]);
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
    let limbo_mgr = Arc::new(LimboManager::new());
    let world_id = limbo_mgr
        .worlds()
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("create limbo world");

    struct AlwaysLimboHook(i32);
    impl mc_proxy_core::LimboHookHandler for AlwaysLimboHook {
        fn on_login_limbo_register(&self, _u: Uuid, _n: &str) -> i32 {
            self.0
        }
        fn on_limbo_spawn(&self, _u: Uuid, _w: i32) {}
        fn on_limbo_chat(&self, _u: Uuid, _m: &str) {}
        fn on_limbo_move(&self, _u: Uuid, _x: f64, _y: f64, _z: f64, _yw: f32, _p: f32, _g: bool) {}
        fn on_limbo_disconnect(&self, _u: Uuid) {}
    }
    limbo_mgr.add_hook(Arc::new(AlwaysLimboHook(world_id)));

    let rsa = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
    let mojang = Arc::new(MojangClient::default());
    let handler = Arc::new(
        SessionHandler::new(
            cfg, router, registry, rsa, mojang, event_bus, plugin_mgr, None,
        )
        .with_limbo_manager(limbo_mgr.clone()),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let proxy_addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        if let Ok((s, peer)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = handler.handle_connection(s, peer).await;
            });
        }
    });

    let c_sock = TcpStream::connect(proxy_addr).await.expect("connect");
    let mut client = Framed::new(c_sock, MinecraftCodec::new());
    client
        .send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: proto,
                server_address: "127.0.0.1".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Login,
            }
            .encode(),
        ))
        .await
        .expect("hs");
    let uuid = Uuid::new_v4();
    let mut ls_buf = BytesMut::new();
    write_string(&mut ls_buf, "LimboQueueBot");
    ls_buf.put_slice(uuid.as_bytes());
    client
        .send(RawPacket::new(LoginStartPacket::PACKET_ID, ls_buf.freeze()))
        .await
        .expect("ls");

    let mut resp = timeout(Duration::from_secs(2), client.next())
        .await
        .expect("t1")
        .expect("s1")
        .expect("ok1");
    if resp.id() == 0x03 {
        let comp = mc_protocol::SetCompressionPacket::decode(resp.payload().clone()).expect("comp");
        client.codec_mut().set_compression(Some(comp.threshold));
        resp = timeout(Duration::from_secs(2), client.next())
            .await
            .expect("t2")
            .expect("s2")
            .expect("ok2");
    }
    assert_eq!(resp.id(), LoginSuccessPacket::PACKET_ID);
    let login_ok = LoginSuccessPacket::decode(resp.payload().clone()).expect("decode login ok");
    let session_uuid = login_ok.uuid;
    client
        .send(RawPacket::new(0x03, Bytes::new()))
        .await
        .expect("login ack");

    // Finish Configuration -> enter Limbo Play
    let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
    loop {
        let pkt = timeout(Duration::from_secs(2), client.next())
            .await
            .expect("cfg t")
            .expect("cfg s")
            .expect("cfg p");
        if pkt.id() == finish_cfg_id {
            break;
        }
    }
    client
        .send(RawPacket::new(
            PacketRegistry::serverbound_finish_configuration_ack(proto),
            Bytes::new(),
        ))
        .await
        .expect("fin ack");

    let join_id = PacketRegistry::clientbound_game_join(proto);
    loop {
        let pkt = timeout(Duration::from_secs(2), client.next())
            .await
            .expect("play t")
            .expect("play s")
            .expect("play p");
        if pkt.id() == join_id {
            break;
        }
    }

    let handle = limbo_mgr
        .session(&session_uuid)
        .expect("active limbo session");
    // On this single-threaded current_thread runtime, synchronous loop fills the 4096 channel
    // before the Limbo select loop polls cmd_rx, testing exact bounded saturation without panic.
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    for i in 0..(MAX_LIMBO_COMMAND_QUEUE_CAPACITY + 64) {
        if handle.teleport(Location::new(i as f64 * 0.01, 64.0, 0.5, 0.0, 0.0)) {
            accepted += 1;
        } else {
            rejected += 1;
        }
    }
    assert_eq!(accepted, MAX_LIMBO_COMMAND_QUEUE_CAPACITY);
    assert_eq!(rejected, 64);

    // Drain teleports cleanly and verify session remains alive for release
    let drain_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < drain_deadline {
        if timeout(Duration::from_millis(20), client.next())
            .await
            .is_err()
        {
            break;
        }
    }
    assert!(handle.release_to_server(Some("lobby".to_string())));
}

#[tokio::test]
async fn test_part4_play_phase_pending_proxy_packets_capped_without_panic() {
    assert_eq!(MAX_PENDING_PROXY_PACKETS, 256);
    let proto = 765;

    let c_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
    let c_addr = c_listener.local_addr().expect("c addr");
    let b_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
    let b_addr = b_listener.local_addr().expect("b addr");

    let (c_end, c_acc, b_end, b_acc) = tokio::join!(
        TcpStream::connect(c_addr),
        c_listener.accept(),
        TcpStream::connect(b_addr),
        b_listener.accept(),
    );
    let client_stream = c_end.expect("c");
    let (proxy_client_stream, _) = c_acc.expect("c_acc");
    let backend_stream = b_end.expect("b");
    let (proxy_backend_stream, _) = b_acc.expect("b_acc");

    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(b_addr.to_string()));
    let cfg = common::make_test_config(servers, vec!["lobby".into()]);
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let player_uuid = Uuid::new_v4();
    let (session_tx, session_rx) = mpsc::channel(MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: player_uuid,
            username: "BundleCapBot".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:41900".parse().expect("addr"),
            ping_ms: 5,
        },
        session_tx.clone(),
    );
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
    let cmd_engine = Arc::new(CommandEngine::new(
        cfg.clone(),
        router.clone(),
        registry.clone(),
        plugin_mgr.clone(),
    ));
    let pm_handler = Arc::new(PluginMessageHandler::new(router.clone(), registry.clone()));
    let rsa = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
    let mojang = Arc::new(MojangClient::default());

    let tracker = SessionStateTracker::new();
    tracker.set_already_in_play(true);
    let profile = PlayerProfile {
        id: player_uuid,
        name: "BundleCapBot".to_string(),
        properties: vec![],
    };

    let bridge_task = tokio::spawn(async move {
        let mut srv = BackendServer::new("lobby".into(), b_addr.to_string(), false, None);
        let mut c_framed = Framed::new(
            DynamicStream::new(proxy_client_stream),
            MinecraftCodec::new(),
        );
        let mut b_framed = Framed::new(proxy_backend_stream, MinecraftCodec::new());
        let ctx = BridgeContext {
            current_server: &mut srv,
            profile: &profile,
            client_addr: "127.0.0.1:41900".parse().expect("addr"),
            protocol_version: proto,
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker,
            forge_token: None,
        };
        let _ = run_play_bridge(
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
            session_rx,
        )
        .await;
    });

    let mut client_framed = Framed::new(client_stream, MinecraftCodec::new());
    let mut backend_framed = Framed::new(backend_stream, MinecraftCodec::new());

    let bundle_id = PacketRegistry::clientbound_bundle_delimiter(proto).expect("bundle id");
    let sys_chat_id = PacketRegistry::clientbound_system_chat(proto);

    // 1. Backend opens a bundle -> bridge buffers proxy packets instead of interleaving inside bundle
    backend_framed
        .send(RawPacket::new(bundle_id, Bytes::new()))
        .await
        .expect("open bundle");
    let open_pkt = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("t open")
        .expect("s open")
        .expect("p open");
    assert_eq!(open_pkt.id(), bundle_id);

    // 2. Push MAX_PENDING_PROXY_PACKETS + 64 messages through session channel while bundled
    let total_sent = MAX_PENDING_PROXY_PACKETS + 64;
    for i in 0..total_sent {
        session_tx
            .try_send(PlayerSessionEvent::SendMessage(format!("msg-{i}")))
            .expect("session_tx try_send");
    }

    // Wait until run_play_bridge drains all items from session_rx into BundleState
    let drain_wait = tokio::time::Instant::now() + Duration::from_secs(2);
    while session_tx.capacity() < MAX_INTERNAL_QUEUE_CAPACITY
        && tokio::time::Instant::now() < drain_wait
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(30)).await;

    // 3. Backend closes bundle -> client receives closing delimiter followed by capped 256 messages
    backend_framed
        .send(RawPacket::new(bundle_id, Bytes::new()))
        .await
        .expect("close bundle");
    let close_pkt = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("t close")
        .expect("s close")
        .expect("p close");
    assert_eq!(close_pkt.id(), bundle_id);

    let mut flushed = Vec::new();
    for _ in 0..MAX_PENDING_PROXY_PACKETS {
        let pkt = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("t msg")
            .expect("s msg")
            .expect("p msg");
        assert_eq!(pkt.id(), sys_chat_id);
        flushed.push(extract_text_from_nbt(pkt.payload()).expect("chat nbt"));
    }
    assert_eq!(flushed.len(), MAX_PENDING_PROXY_PACKETS);
    assert_eq!(flushed[0], "msg-0");
    assert_eq!(
        flushed[MAX_PENDING_PROXY_PACKETS - 1],
        format!("msg-{}", MAX_PENDING_PROXY_PACKETS - 1)
    );
    assert!(
        timeout(Duration::from_millis(80), client_framed.next())
            .await
            .is_err(),
        "Excess messages beyond MAX_PENDING_PROXY_PACKETS must be dropped cleanly"
    );

    // 4. Connection stays healthy after hitting the cap: post-bundle SendMessage delivers normally
    session_tx
        .try_send(PlayerSessionEvent::SendMessage("after-bundle-cap".into()))
        .expect("send after cap");
    let post_pkt = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("t post")
        .expect("s post")
        .expect("p post");
    assert_eq!(post_pkt.id(), sys_chat_id);
    assert_eq!(
        extract_text_from_nbt(post_pkt.payload()).expect("post nbt"),
        "after-bundle-cap"
    );

    bridge_task.abort();
}
