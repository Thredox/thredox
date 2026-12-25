#[path = "common/limbo_helpers.rs"]
mod limbo_helpers;

use futures_util::StreamExt;
use limbo_helpers::{
    await_reconfig_and_enter_play, build_proxy_harness, connect_mock_client, finish_mock_config,
    read_play_spawn_summary, send_chat_or_command, send_keepalive_ack, send_move_pos_rot,
    spawn_mock_backend, start_proxy_listener,
};
use mc_config::ServerConfig;
use mc_limbo::{BlockPos, Dimension, GameMode, Location, WorldFileFormat};
use mc_protocol::nbt::{encode_nbt_compound, NbtTag};
use mc_protocol::{write_varint, PacketRegistry};
use mc_proxy_core::limbo::{LimboHookHandler, LimboManager, LimboWorldRegistry};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::time::timeout;
use uuid::Uuid;

struct ScriptedLimboHook {
    limbo: Arc<LimboManager>,
    login_world_id: AtomicI32,
    spawns: AtomicUsize,
    moves: AtomicUsize,
    disconnects: AtomicUsize,
}

impl ScriptedLimboHook {
    fn new(limbo: Arc<LimboManager>, world_id: i32) -> Arc<Self> {
        Arc::new(Self {
            limbo,
            login_world_id: AtomicI32::new(world_id),
            spawns: AtomicUsize::new(0),
            moves: AtomicUsize::new(0),
            disconnects: AtomicUsize::new(0),
        })
    }
}

impl LimboHookHandler for ScriptedLimboHook {
    fn on_login_limbo_register(&self, _uuid: Uuid, _username: &str) -> i32 {
        self.login_world_id.load(Ordering::SeqCst)
    }

    fn on_limbo_spawn(&self, uuid: Uuid, _world_id: i32) {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        if let Some(handle) = self.limbo.session(&uuid) {
            assert!(handle.send_map(36, &vec![64u8; 128 * 128 * 3]));
            assert!(handle.send_message("Entered virtual Limbo"));
            assert!(handle.teleport(Location::new(1.5, 65.0, -2.5, 90.0, 0.0)));
        }
    }

    fn on_limbo_chat(&self, uuid: Uuid, message: &str) {
        if message.trim() == "release" {
            if let Some(handle) = self.limbo.session(&uuid) {
                let _ = handle.release_to_server(Some("lobby".to_string()));
            }
        }
    }

    fn on_limbo_move(&self, _u: Uuid, _x: f64, _y: f64, _z: f64, _yw: f32, _p: f32, _g: bool) {
        self.moves.fetch_add(1, Ordering::SeqCst);
    }

    fn on_limbo_disconnect(&self, _uuid: Uuid) {
        self.disconnects.fetch_add(1, Ordering::SeqCst);
    }
}

async fn verify_login_spawn_and_release_modern(proto: i32) {
    let (backend_addr, _backend_task) = spawn_mock_backend(proto, 4242).await;
    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));
    let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);
    let worlds = harness.limbo_manager.worlds();
    let world_id = worlds
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("w");
    worlds
        .set_block(world_id, 0, 63, 0, "minecraft:stone")
        .expect("blk");

    let hook = ScriptedLimboHook::new(harness.limbo_manager.clone(), world_id);
    harness.limbo_manager.add_hook(hook.clone());

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut client, _uuid) = connect_mock_client(proxy_addr, proto, "ModernLimbo01").await;

    finish_mock_config(&mut client, proto).await;
    let limbo_spawn = read_play_spawn_summary(&mut client, proto).await;
    assert!(limbo_spawn.saw_sync_pos);
    assert!(limbo_spawn.chunk_packets >= 25);
    assert_eq!(limbo_spawn.join_entity_id, Some(1));
    assert_eq!(harness.limbo_manager.active_session_count(), 1);
    assert_eq!(hook.spawns.load(Ordering::SeqCst), 1);

    let set_slot_id = PacketRegistry::clientbound_set_slot(proto);
    let mut saw_map_slot = false;
    for _ in 0..8 {
        if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(300), client.next()).await {
            if pkt.id() == set_slot_id {
                saw_map_slot = true;
                break;
            }
        }
    }
    assert!(
        saw_map_slot,
        "client must receive FilledMap SetSlot in Limbo"
    );

    send_move_pos_rot(&mut client, proto, 2.0, 65.0, -2.0).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(hook.moves.load(Ordering::SeqCst) >= 1);

    send_chat_or_command(&mut client, proto, "release").await;

    let backend_spawn = await_reconfig_and_enter_play(&mut client, proto).await;
    assert_eq!(backend_spawn.join_entity_id, Some(4242));
    assert_eq!(harness.limbo_manager.active_session_count(), 0);
}

#[tokio::test]
async fn test_limbo_api_login_spawn_and_release_1_20_4_and_26_3() {
    verify_login_spawn_and_release_modern(765).await;
    verify_login_spawn_and_release_modern(777).await;
}

async fn verify_login_spawn_and_release_legacy(proto: i32) {
    let (backend_addr, _backend_task) = spawn_mock_backend(proto, 3131).await;
    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));

    let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);
    let min_y = if proto < 757 { 0 } else { -64 };
    let height = if proto < 757 { 256 } else { 384 };
    let world_id = harness
        .limbo_manager
        .worlds()
        .create_world(Dimension::Overworld, min_y, height, None)
        .expect("create legacy world");
    let hook = ScriptedLimboHook::new(harness.limbo_manager.clone(), world_id);
    harness.limbo_manager.add_hook(hook.clone());

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut client, _) = connect_mock_client(proxy_addr, proto, "LegacyLimbo01").await;

    let limbo_spawn = read_play_spawn_summary(&mut client, proto).await;
    assert!(limbo_spawn.saw_sync_pos);
    assert!(limbo_spawn.chunk_packets >= 25);
    assert_eq!(harness.limbo_manager.active_session_count(), 1);
    assert_eq!(hook.spawns.load(Ordering::SeqCst), 1);

    send_move_pos_rot(&mut client, proto, 1.5, 65.0, -1.5).await;
    send_chat_or_command(&mut client, proto, "release").await;

    let join_id = PacketRegistry::clientbound_game_join(proto);
    let mut saw_backend_join = false;
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(3), client.next()).await {
        if pkt.id() == join_id {
            let p = pkt.payload();
            assert!(p.len() >= 4);
            let eid = i32::from_be_bytes([p[0], p[1], p[2], p[3]]);
            assert_eq!(eid, 3131);
            saw_backend_join = true;
            break;
        }
    }
    assert!(
        saw_backend_join,
        "legacy client must receive backend JoinGame on release"
    );
    assert_eq!(harness.limbo_manager.active_session_count(), 0);
}

#[tokio::test]
async fn test_limbo_api_login_spawn_and_release_1_16_5_and_1_8_9() {
    verify_login_spawn_and_release_legacy(754).await;
    verify_login_spawn_and_release_legacy(47).await;
}

#[tokio::test]
async fn test_limbo_api_play_to_limbo_and_back_to_backend() {
    let proto = 765;
    let (backend1_addr, _b1) = spawn_mock_backend(proto, 111).await;
    let (backend2_addr, _b2) = spawn_mock_backend(proto, 222).await;

    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend1_addr.to_string()));
    servers.insert(
        "lobby2".into(),
        ServerConfig::new(backend2_addr.to_string()),
    );

    let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);
    let world_id = harness
        .limbo_manager
        .worlds()
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("create world");

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut client, uuid) = connect_mock_client(proxy_addr, proto, "PlaySwitcher").await;

    finish_mock_config(&mut client, proto).await;
    let first_join = read_play_spawn_summary(&mut client, proto).await;
    assert_eq!(first_join.join_entity_id, Some(111));
    assert_eq!(harness.limbo_manager.active_session_count(), 0);

    let spawned = harness.limbo_manager.spawn_player(
        Some(&harness.registry),
        uuid,
        world_id,
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0),
        GameMode::Creative,
    );
    assert!(spawned, "spawn_player from Play must succeed");

    let limbo_spawn = await_reconfig_and_enter_play(&mut client, proto).await;
    assert_eq!(limbo_spawn.join_entity_id, Some(1));
    assert_eq!(harness.limbo_manager.active_session_count(), 1);
    assert_eq!(
        harness
            .registry
            .get_by_uuid(&uuid)
            .map(|i| i.current_server),
        Some("<limbo>".to_string())
    );

    let handle = harness.limbo_manager.session(&uuid).expect("active handle");
    assert!(handle.release_to_server(Some("lobby2".to_string())));

    let back_join = await_reconfig_and_enter_play(&mut client, proto).await;
    assert_eq!(back_join.join_entity_id, Some(222));
    assert_eq!(harness.limbo_manager.active_session_count(), 0);
    assert_eq!(
        harness
            .registry
            .get_by_uuid(&uuid)
            .map(|i| i.current_server),
        Some("lobby2".to_string())
    );
}

#[tokio::test]
async fn test_limbo_api_keepalive_survives_beyond_read_timeout() {
    let proto = 765;
    let (backend_addr, _backend) = spawn_mock_backend(proto, 555).await;
    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));

    let harness = build_proxy_harness(servers, vec!["lobby".into()], 2);
    let world_id = harness
        .limbo_manager
        .worlds()
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("create world");
    let hook = ScriptedLimboHook::new(harness.limbo_manager.clone(), world_id);
    harness.limbo_manager.add_hook(hook.clone());

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut client, uuid) = connect_mock_client(proxy_addr, proto, "KeepAliveTester").await;

    finish_mock_config(&mut client, proto).await;
    let _ = read_play_spawn_summary(&mut client, proto).await;

    let ka_id = PacketRegistry::clientbound_keepalive(proto);
    let mut ka_replies = 0usize;
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(3100) {
        if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(500), client.next()).await {
            if pkt.id() == ka_id {
                send_keepalive_ack(&mut client, proto, pkt.payload()).await;
                ka_replies += 1;
            }
        }
    }
    assert!(
        ka_replies >= 3,
        "expected >=3 keepalive roundtrips past 2s read_timeout, got {ka_replies}"
    );
    assert_eq!(harness.limbo_manager.active_session_count(), 1);

    let handle = harness.limbo_manager.session(&uuid).expect("still alive");
    assert!(handle.release_to_server(Some("lobby".to_string())));

    let joined = await_reconfig_and_enter_play(&mut client, proto).await;
    assert_eq!(joined.join_entity_id, Some(555));
    assert_eq!(harness.limbo_manager.active_session_count(), 0);
}

#[tokio::test]
async fn test_limbo_read_timeout_zero_disables_idle_disconnect() {
    let proto = 765;
    let (backend_addr, _backend) = spawn_mock_backend(proto, 777).await;
    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));

    let harness = build_proxy_harness(servers, vec!["lobby".into()], 0);
    let world_id = harness
        .limbo_manager
        .worlds()
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("create world");
    let hook = ScriptedLimboHook::new(harness.limbo_manager.clone(), world_id);
    harness.limbo_manager.add_hook(hook);

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut client, uuid) = connect_mock_client(proxy_addr, proto, "ZeroTimeoutLimbo").await;

    finish_mock_config(&mut client, proto).await;
    let _ = read_play_spawn_summary(&mut client, proto).await;

    // Remain completely idle for >2s without responding to KeepAlive
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert_eq!(harness.limbo_manager.active_session_count(), 1);

    let handle = harness
        .limbo_manager
        .session(&uuid)
        .expect("limbo session must survive past 2s with read_timeout=0");
    assert!(handle.release_to_server(Some("lobby".to_string())));

    let joined = await_reconfig_and_enter_play(&mut client, proto).await;
    assert_eq!(joined.join_entity_id, Some(777));
    assert_eq!(harness.limbo_manager.active_session_count(), 0);
}

#[tokio::test]
async fn test_limbo_api_wasm_example_full_lifecycle_and_reload_cleanup() {
    let limited_reg = LimboWorldRegistry::with_limits(2, 1024);
    let w1 = limited_reg
        .create_world(Dimension::Overworld, -64, 384, Some("p1"))
        .expect("w1");
    let w2 = limited_reg
        .create_world(Dimension::Overworld, -64, 384, Some("p1"))
        .expect("w2");
    assert!(limited_reg
        .create_world(Dimension::Overworld, -64, 384, Some("p1"))
        .is_err());

    let schem = build_test_sponge_schem();
    assert!(limited_reg
        .load_schematic(
            w1,
            WorldFileFormat::SpongeSchem,
            &schem,
            BlockPos::new(0, 64, 0)
        )
        .is_ok());
    assert!(limited_reg
        .load_schematic(
            w2,
            WorldFileFormat::SpongeSchem,
            &vec![0u8; 2048],
            BlockPos::new(0, 64, 0)
        )
        .is_err());

    let wasm_src = ensure_limbo_example_wasm();
    let proto = 765;
    let (b1_addr, _b1) = spawn_mock_backend(proto, 777).await;
    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(b1_addr.to_string()));
    let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);

    let wasm_dst = harness
        ._temp_dir
        .path()
        .join("plugins")
        .join("thredox-limbo-example.wasm");
    std::fs::copy(&wasm_src, &wasm_dst).expect("copy wasm");

    let count = harness.wasm_manager.load_plugins().await;
    assert_eq!(count, 1);
    assert_eq!(harness.limbo_manager.worlds().world_count(), 1);

    let cfg_path = harness
        ._temp_dir
        .path()
        .join("plugins")
        .join("thredox-limbo-example")
        .join("config.txt");
    let initial_cfg = std::fs::read_to_string(&cfg_path).expect("read config.txt");
    assert!(initial_cfg.contains("intercept_login=false"));
    std::fs::write(&cfg_path, "intercept_login=true\n").expect("enable intercept_login");

    let reloaded = harness.wasm_manager.reload_plugins().await;
    assert_eq!(reloaded, 1);
    assert_eq!(
        harness.limbo_manager.worlds().world_count(),
        1,
        "old plugin world must be destroyed before reload allocates new world"
    );

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut client, _) = connect_mock_client(proxy_addr, proto, "WasmLimboUser").await;

    finish_mock_config(&mut client, proto).await;
    let limbo_spawn = read_play_spawn_summary(&mut client, proto).await;
    assert_eq!(limbo_spawn.join_entity_id, Some(1));
    assert_eq!(harness.limbo_manager.active_session_count(), 1);

    send_chat_or_command(&mut client, proto, "/leave").await;
    let play_join = await_reconfig_and_enter_play(&mut client, proto).await;
    assert_eq!(play_join.join_entity_id, Some(777));
    assert_eq!(harness.limbo_manager.active_session_count(), 0);

    send_chat_or_command(&mut client, proto, "/limbo").await;
    let limbo_reenter = await_reconfig_and_enter_play(&mut client, proto).await;
    assert_eq!(limbo_reenter.join_entity_id, Some(1));
    assert_eq!(harness.limbo_manager.active_session_count(), 1);

    drop(client);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(harness.limbo_manager.active_session_count(), 0);
}

fn build_test_sponge_schem() -> Vec<u8> {
    let mut block_data = Vec::new();
    write_varint(&mut block_data, 1);
    write_varint(&mut block_data, 1);
    let palette = vec![
        ("minecraft:air".to_string(), NbtTag::Int(0)),
        ("minecraft:gold_block".to_string(), NbtTag::Int(1)),
    ];
    let root = vec![
        ("Version".to_string(), NbtTag::Int(2)),
        ("Width".to_string(), NbtTag::Short(2)),
        ("Height".to_string(), NbtTag::Short(1)),
        ("Length".to_string(), NbtTag::Short(1)),
        ("Palette".to_string(), NbtTag::Compound(palette)),
        ("BlockData".to_string(), NbtTag::ByteArray(block_data)),
    ];
    encode_nbt_compound(&root, true)
}

fn ensure_limbo_example_wasm() -> PathBuf {
    static BUILD_ONCE: OnceLock<Result<(), String>> = OnceLock::new();
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dist = repo_root.join("plugins-examples/dist/thredox-limbo-example.wasm");
    let res = BUILD_ONCE.get_or_init(|| {
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let out = std::process::Command::new(cargo)
            .current_dir(&repo_root)
            .args(["build", "--manifest-path"])
            .arg(repo_root.join("plugins-examples/Cargo.toml"))
            .args([
                "-p",
                "thredox-limbo-example",
                "--target",
                "wasm32-unknown-unknown",
                "--release",
            ])
            .output()
            .map_err(|e| format!("cargo build spawn error: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned());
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
        let built = target_dir.join("wasm32-unknown-unknown/release/thredox_limbo_example.wasm");
        if let Some(p) = dist.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        std::fs::copy(&built, &dist).map_err(|e| e.to_string())?;
        Ok(())
    });
    if let Err(err) = res {
        panic!("failed building thredox-limbo-example.wasm: {err}");
    }
    dist
}

#[tokio::test]
async fn test_limbo_to_backend_switch_does_not_leak_login_plugin_request_and_preserves_client_addr()
{
    use bytes::{Bytes, BytesMut};
    use futures_util::SinkExt;
    use mc_config::{ForwardingMode, ServerConfig};
    use mc_limbo::{
        encode_join_game, encode_synchronize_player_position, JoinGameConfig, VirtualWorld,
        WorldVersion,
    };
    use mc_protocol::forwarding::{verify_modern_forwarding_data, MODERN_FORWARDING_CHANNEL};
    use mc_protocol::{
        write_varint, LoginPluginRequestPacket, LoginPluginResponsePacket, LoginStartPacket,
        LoginSuccessPacket, MinecraftCodec, RawPacket,
    };
    use std::net::SocketAddr;
    use std::sync::Mutex;
    use tokio::net::TcpListener;
    use tokio_util::codec::Framed;

    let proto = 765;
    let forwarding_secret = b"limbo-switch-secret-key-01234567";
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let backend_addr = backend_listener.local_addr().expect("addr");

    let observed_client_ip = Arc::new(Mutex::new(None::<String>));
    let observed_ip_clone = Arc::clone(&observed_client_ip);

    let backend_task = tokio::spawn(async move {
        let (sock, _) = backend_listener.accept().await.expect("accept");
        let mut framed = Framed::new(sock, MinecraftCodec::new());
        let _hs = framed.next().await.expect("hs").expect("ok");
        let ls_pkt = framed.next().await.expect("ls").expect("ok");
        let ls = LoginStartPacket::decode_versioned(ls_pkt.payload().clone(), proto).expect("ls");
        let player_uuid = ls.player_uuid.unwrap_or_else(Uuid::new_v4);

        // 1. Send Modern Forwarding request to inspect the forwarded client IP (Bug 3 check)
        let mut ver_buf = BytesMut::new();
        write_varint(&mut ver_buf, 1);
        framed
            .send(RawPacket::new(
                LoginPluginRequestPacket::PACKET_ID,
                LoginPluginRequestPacket {
                    message_id: 1,
                    channel: MODERN_FORWARDING_CHANNEL.to_string(),
                    data: ver_buf.to_vec(),
                }
                .encode(),
            ))
            .await
            .expect("send fwd req");
        let fwd_resp_raw = timeout(Duration::from_secs(2), framed.next())
            .await
            .expect("fwd t")
            .expect("fwd s")
            .expect("fwd p");
        assert_eq!(fwd_resp_raw.id(), LoginPluginResponsePacket::PACKET_ID);
        let fwd_resp =
            LoginPluginResponsePacket::decode(fwd_resp_raw.payload().clone()).expect("fwd dec");
        assert!(fwd_resp.successful);
        let fwd_data =
            verify_modern_forwarding_data(forwarding_secret, &fwd_resp.data).expect("hmac");
        *observed_ip_clone.lock().expect("lock") = Some(fwd_data.client_address);

        // 2. Send an unknown LoginPluginRequestPacket (0x04) during Limbo->Backend transition
        framed
            .send(RawPacket::new(
                LoginPluginRequestPacket::PACKET_ID,
                LoginPluginRequestPacket {
                    message_id: 99,
                    channel: "custom:limbo_probe".to_string(),
                    data: b"unknown_payload".to_vec(),
                }
                .encode(),
            ))
            .await
            .expect("send unknown 0x04");
        let unknown_resp_raw = timeout(Duration::from_secs(2), framed.next())
            .await
            .expect("u t")
            .expect("u s")
            .expect("u p");
        assert_eq!(unknown_resp_raw.id(), LoginPluginResponsePacket::PACKET_ID);
        let unknown_resp =
            LoginPluginResponsePacket::decode(unknown_resp_raw.payload().clone()).expect("u dec");
        assert_eq!(unknown_resp.message_id, 99);
        assert!(!unknown_resp.successful);
        assert!(unknown_resp.data.is_empty());

        // 3. Complete backend Login + Config + JoinGame
        framed
            .send(RawPacket::new(
                LoginSuccessPacket::PACKET_ID,
                LoginSuccessPacket {
                    uuid: player_uuid,
                    username: ls.username,
                    properties: vec![],
                    strict_error_handling: true,
                    session_id: None,
                }
                .encode_for_protocol(proto),
            ))
            .await
            .expect("send login success");
        let _ack = framed.next().await.expect("ack");

        let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
        framed
            .send(RawPacket::new(finish_id, Bytes::new()))
            .await
            .expect("send finish");
        let ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
        while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(2), framed.next()).await {
            if pkt.id() == ack_id {
                break;
            }
        }
        let world = VirtualWorld::new(Dimension::Overworld, Location::default()).expect("w");
        let version = WorldVersion::from_protocol(proto).expect("v");
        let join = encode_join_game(
            &JoinGameConfig {
                entity_id: 5151,
                ..JoinGameConfig::default()
            },
            &world,
            version,
        )
        .expect("join");
        let _ = framed.send(join).await;
        let sync = encode_synchronize_player_position(
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0),
            1,
            true,
            false,
            version,
        );
        let _ = framed.send(sync).await;
        while let Some(Ok(_)) = framed.next().await {}
    });

    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));
    let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);
    let mut updated_cfg = (**harness.handler.config.load()).clone();
    updated_cfg.forwarding.mode = ForwardingMode::Modern;
    updated_cfg.forwarding.secret = String::from_utf8_lossy(forwarding_secret).to_string();
    harness.handler.config.store(Arc::new(updated_cfg));

    let world_id = harness
        .limbo_manager
        .worlds()
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("w");
    let hook = ScriptedLimboHook::new(harness.limbo_manager.clone(), world_id);
    harness.limbo_manager.add_hook(hook);

    // Track real peer address reported to ServerPreConnect / SwitchParams (Bug 3 check)
    let seen_switch_client_addr = Arc::new(Mutex::new(None::<SocketAddr>));

    // Start listener that passes a distinct non-zero client SocketAddr to handle_connection
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let proxy_addr = proxy_listener.local_addr().expect("proxy addr");
    let expected_peer: SocketAddr = "198.51.100.77:54321".parse().expect("peer");
    let handler_clone = harness.handler.clone();
    tokio::spawn(async move {
        if let Ok((stream, _real_peer)) = proxy_listener.accept().await {
            let _ = handler_clone.handle_connection(stream, expected_peer).await;
        }
    });
    let _ = seen_switch_client_addr;

    let (mut client, _uuid) = connect_mock_client(proxy_addr, proto, "LimboSwitchUser").await;
    finish_mock_config(&mut client, proto).await;
    let _limbo_spawn = read_play_spawn_summary(&mut client, proto).await;

    // Trigger release from Limbo -> backend
    send_chat_or_command(&mut client, proto, "release").await;

    // Ensure client completes reconfig + enters backend Play and NEVER receives 0x04 LoginPluginRequest
    let start_cfg_id = PacketRegistry::clientbound_start_configuration(proto).expect("start cfg");
    let ack_cfg_id =
        PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack cfg");
    let mut saw_start = false;
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(3), client.next()).await {
        if pkt.id() == LoginPluginRequestPacket::PACKET_ID {
            if let Ok(req) = LoginPluginRequestPacket::decode(pkt.payload().clone()) {
                assert_ne!(
                    req.channel, "custom:limbo_probe",
                    "LoginPluginRequest (0x04) must NEVER leak to Limbo client during release"
                );
            }
        }
        if pkt.id() == start_cfg_id {
            saw_start = true;
            break;
        }
    }
    assert!(saw_start, "client must receive StartConfiguration");
    client
        .send(RawPacket::new(ack_cfg_id, Bytes::new()))
        .await
        .expect("ack cfg");
    finish_mock_config(&mut client, proto).await;
    let backend_spawn = read_play_spawn_summary(&mut client, proto).await;
    assert_eq!(backend_spawn.join_entity_id, Some(5151));
    assert_eq!(
        observed_client_ip.lock().expect("lock").as_deref(),
        Some("198.51.100.77"),
        "Limbo -> Backend handoff must preserve real client IP instead of 127.0.0.1:0"
    );

    backend_task.abort();
}

enum MockPlayTriggerAction {
    Kick(String),
    AbruptDrop,
    StayOpen,
}

async fn spawn_trigger_backend(
    proto: i32,
    entity_id: i32,
    action: MockPlayTriggerAction,
) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    use bytes::{BufMut, Bytes, BytesMut};
    use futures_util::SinkExt;
    use mc_limbo::{
        encode_join_game, encode_synchronize_player_position, JoinGameConfig, VirtualWorld,
        WorldVersion,
    };
    use mc_protocol::{
        offline_player_uuid, write_string, LoginStartPacket, LoginSuccessPacket, MinecraftCodec,
        PacketRegistry, RawPacket,
    };
    use tokio::net::TcpListener;
    use tokio_util::codec::Framed;

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind trigger backend");
    let addr = listener.local_addr().expect("trigger backend addr");
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let mut framed = Framed::new(stream, MinecraftCodec::new());
            let Some(Ok(_hs)) = framed.next().await else {
                continue;
            };
            let Some(Ok(login_pkt)) = framed.next().await else {
                return;
            };
            let login_start =
                LoginStartPacket::decode_versioned(login_pkt.payload().clone(), proto).unwrap_or(
                    LoginStartPacket {
                        username: "Player".to_string(),
                        player_uuid: None,
                        player_key: None,
                    },
                );
            let uuid = login_start
                .player_uuid
                .unwrap_or_else(|| offline_player_uuid(&login_start.username));

            let success = LoginSuccessPacket {
                uuid,
                username: login_start.username,
                properties: Vec::new(),
                strict_error_handling: true,
                session_id: if proto >= 776 {
                    Some(Uuid::new_v4())
                } else {
                    None
                },
            };
            let _ = framed
                .send(RawPacket::new(
                    LoginSuccessPacket::PACKET_ID,
                    success.encode_for_protocol(proto),
                ))
                .await;

            if proto >= 764 {
                let _ack = framed.next().await;
                let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
                let _ = framed.send(RawPacket::new(finish_id, Bytes::new())).await;
                let ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
                while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(3), framed.next()).await {
                    if pkt.id() == ack_id {
                        break;
                    }
                }
            }

            let world =
                VirtualWorld::new(Dimension::Overworld, Location::default()).expect("world");
            let version = WorldVersion::from_protocol(proto).expect("version");
            let join = encode_join_game(
                &JoinGameConfig {
                    entity_id,
                    ..JoinGameConfig::default()
                },
                &world,
                version,
            )
            .expect("join");
            let _ = framed.send(join).await;
            let sync = encode_synchronize_player_position(
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0),
                1,
                true,
                false,
                version,
            );
            let _ = framed.send(sync).await;

            let chat_id = PacketRegistry::serverbound_player_chat(proto);
            while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(5), framed.next()).await {
                if Some(pkt.id()) == chat_id {
                    match &action {
                        MockPlayTriggerAction::Kick(reason) => {
                            let disc_id = PacketRegistry::clientbound_disconnect_for_state(
                                mc_protocol::ConnectionState::Play,
                                proto,
                            );
                            let mut payload = BytesMut::new();
                            if proto >= 765 {
                                payload.put_u8(0x0A); // Anonymous NBT compound
                                payload.put_u8(0x08);
                                let key = b"text";
                                payload.put_u16(key.len() as u16);
                                payload.put_slice(key);
                                let rb = reason.as_bytes();
                                payload.put_u16(rb.len() as u16);
                                payload.put_slice(rb);
                                payload.put_u8(0x00);
                            } else {
                                let escaped = reason.replace('"', "\\\"");
                                write_string(&mut payload, &format!("{{\"text\":\"{escaped}\"}}"));
                            }
                            let _ = framed.send(RawPacket::new(disc_id, payload.freeze())).await;
                            let _ = framed.flush().await;
                            return;
                        }
                        MockPlayTriggerAction::AbruptDrop => {
                            drop(framed);
                            return;
                        }
                        MockPlayTriggerAction::StayOpen => {}
                    }
                }
            }
            return;
        }
    });
    (addr, task)
}

#[tokio::test]
async fn test_wasm_kick_to_limbo_and_release_1_20_4_and_1_16_5() {
    for (proto, survival_entity) in [(765, 2020), (754, 1650)] {
        let (lobby_addr, lobby_task) = spawn_trigger_backend(
            proto,
            1010,
            MockPlayTriggerAction::Kick("Server Restarting".to_string()),
        )
        .await;
        let (survival_addr, survival_task) =
            spawn_trigger_backend(proto, survival_entity, MockPlayTriggerAction::StayOpen).await;

        let mut servers = HashMap::new();
        servers.insert("lobby".into(), ServerConfig::new(lobby_addr.to_string()));
        servers.insert(
            "survival".into(),
            ServerConfig::new(survival_addr.to_string()),
        );
        let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);

        let wat = r#"
            (module
                (import "env" "thredox_limbo_create_world" (func $mk_w (param i32 i32 i32) (result i32)))
                (import "env" "thredox_limbo_set_block" (func $set_blk (param i32 i32 i32 i32 i32 i32) (result i32)))
                (import "env" "thredox_redirect_limbo" (func $redir_limbo (param i32 i32 i32) (result i32)))
                (memory (export "memory") 1)
                (global $wid (mut i32) (i32.const 0))
                ;; 0..16: "minecraft:stone" (15)
                (data (i32.const 0) "minecraft:stone")
                ;; 32..64: "Moved to Limbo on kick" (22)
                (data (i32.const 32) "Moved to Limbo on kick")

                (func (export "on_load")
                    (local $w i32)
                    (local.set $w (call $mk_w (i32.const 0) (i32.const -64) (i32.const 384)))
                    (global.set $wid (local.get $w))
                    (drop (call $set_blk (local.get $w) (i32.const 0) (i32.const 63) (i32.const 0) (i32.const 0) (i32.const 15)))
                )

                (func (export "on_kicked_from_server") (param $u i32) (param $s i32) (param $sl i32) (param $r i32) (param $rl i32)
                    (drop (call $redir_limbo (global.get $wid) (i32.const 32) (i32.const 22)))
                )
            )
        "#;
        let plugins_dir = harness._temp_dir.path().join("plugins");
        std::fs::write(
            plugins_dir.join("kick_limbo.wasm"),
            wat::parse_str(wat).expect("compile wat"),
        )
        .expect("write wasm");
        assert_eq!(harness.wasm_manager.load_plugins().await, 1);

        let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
        let (mut client, uuid) = connect_mock_client(proxy_addr, proto, "KickLimboPlayer").await;
        if proto >= 764 {
            finish_mock_config(&mut client, proto).await;
        }
        let initial_spawn = read_play_spawn_summary(&mut client, proto).await;
        assert_eq!(initial_spawn.join_entity_id, Some(1010));

        // Trigger backend /kick packet
        send_chat_or_command(&mut client, proto, "trigger_kick").await;

        let limbo_spawn = if proto >= 764 {
            await_reconfig_and_enter_play(&mut client, proto).await
        } else {
            read_play_spawn_summary(&mut client, proto).await
        };
        assert!(
            limbo_spawn.chunk_packets >= 1 && limbo_spawn.saw_sync_pos,
            "Player kicked from backend must receive virtual Limbo chunks on proto {proto}"
        );
        assert_eq!(harness.limbo_manager.active_session_count(), 1);

        // Verify entry message delivered & release cleanly to healthy survival backend
        let handle = harness
            .limbo_manager
            .session(&uuid)
            .expect("active limbo session handle");
        assert!(handle.release_to_server(Some("survival".to_string())));

        let survival_spawn = if proto >= 764 {
            await_reconfig_and_enter_play(&mut client, proto).await
        } else {
            read_play_spawn_summary(&mut client, proto).await
        };
        assert_eq!(survival_spawn.join_entity_id, Some(survival_entity));
        assert_eq!(harness.limbo_manager.active_session_count(), 0);

        drop(client);
        lobby_task.abort();
        survival_task.abort();
    }
}

#[tokio::test]
async fn test_unexpected_backend_eof_triggers_set_on_kick_limbo_and_cleans_up() {
    let proto = 765;
    let (lobby_addr, lobby_task) =
        spawn_trigger_backend(proto, 3030, MockPlayTriggerAction::AbruptDrop).await;

    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(lobby_addr.to_string()));
    let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);
    // Explicitly ensure core auto-failover is off so ONLY plugin Kick->Limbo rule triggers.
    let mut cfg = (**harness.handler.config.load()).clone();
    cfg.failover_on_unexpected_server_disconnect = false;
    cfg.routing.fallback_enabled = false;
    harness.handler.config.store(Arc::new(cfg));

    let wat = r#"
        (module
            (import "env" "thredox_limbo_create_world" (func $mk_w (param i32 i32 i32) (result i32)))
            (import "env" "thredox_limbo_set_on_kick" (func $set_on_kick (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "Abrupt disconnect limbo")

            (func (export "on_load")
                (local $w i32)
                (local.set $w (call $mk_w (i32.const 0) (i32.const -64) (i32.const 384)))
                (drop (call $set_on_kick (i32.const 0) (local.get $w) (i32.const 0) (i32.const 23)))
            )
        )
    "#;
    let plugins_dir = harness._temp_dir.path().join("plugins");
    std::fs::write(
        plugins_dir.join("eof_kick_limbo.wasm"),
        wat::parse_str(wat).expect("compile wat"),
    )
    .expect("write wasm");
    assert_eq!(harness.wasm_manager.load_plugins().await, 1);

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut client, _uuid) = connect_mock_client(proxy_addr, proto, "EofLimboUser").await;
    finish_mock_config(&mut client, proto).await;
    let initial_spawn = read_play_spawn_summary(&mut client, proto).await;
    assert_eq!(initial_spawn.join_entity_id, Some(3030));

    // Trigger sudden TCP EOF from backend
    send_chat_or_command(&mut client, proto, "drop_now").await;
    let limbo_spawn = await_reconfig_and_enter_play(&mut client, proto).await;
    assert!(limbo_spawn.chunk_packets >= 1 && limbo_spawn.saw_sync_pos);
    assert_eq!(harness.limbo_manager.active_session_count(), 1);

    // Client disconnects from Limbo -> guard must decrement active session count back to 0.
    drop(client);
    for _ in 0..40 {
        if harness.limbo_manager.active_session_count() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(harness.limbo_manager.active_session_count(), 0);
    lobby_task.abort();
}

#[tokio::test]
async fn test_kick_to_limbo_invalid_world_falls_back_safely_without_panic() {
    let proto = 765;
    let (lobby_addr, lobby_task) = spawn_trigger_backend(
        proto,
        4040,
        MockPlayTriggerAction::Kick("Crash kick".to_string()),
    )
    .await;
    let (backup_addr, backup_task) =
        spawn_trigger_backend(proto, 5050, MockPlayTriggerAction::StayOpen).await;

    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(lobby_addr.to_string()));
    servers.insert("backup".into(), ServerConfig::new(backup_addr.to_string()));
    let harness = build_proxy_harness(servers, vec!["lobby".into(), "backup".into()], 10);
    let mut cfg = (**harness.handler.config.load()).clone();
    cfg.routing.fallback_enabled = true;
    cfg.routing.configuration_switch_mode = mc_config::ConfigurationSwitchMode::Strict;
    harness.handler.config.store(Arc::new(cfg));

    // Plugin requests nonexistent world_id=99999 -> proxy must NOT panic or enter Limbo, falling back to backup!
    let wat = r#"
        (module
            (import "env" "thredox_redirect_limbo" (func $redir_limbo (param i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (func (export "on_kicked_from_server") (param $u i32) (param $s i32) (param $sl i32) (param $r i32) (param $rl i32)
                (drop (call $redir_limbo (i32.const 99999) (i32.const 0) (i32.const 0)))
            )
        )
    "#;
    let plugins_dir = harness._temp_dir.path().join("plugins");
    std::fs::write(
        plugins_dir.join("bad_world_kick.wasm"),
        wat::parse_str(wat).expect("compile wat"),
    )
    .expect("write wasm");
    assert_eq!(harness.wasm_manager.load_plugins().await, 1);

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut client, _uuid) = connect_mock_client(proxy_addr, proto, "InvalidWorldUser").await;
    finish_mock_config(&mut client, proto).await;
    let initial_spawn = read_play_spawn_summary(&mut client, proto).await;
    assert_eq!(initial_spawn.join_entity_id, Some(4040));

    send_chat_or_command(&mut client, proto, "kick_invalid_limbo").await;
    let fallback_spawn = await_reconfig_and_enter_play(&mut client, proto).await;
    assert_eq!(fallback_spawn.join_entity_id, Some(5050));
    assert_eq!(harness.limbo_manager.active_session_count(), 0);

    drop(client);
    lobby_task.abort();
    backup_task.abort();
}
