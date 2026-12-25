#[path = "common/limbo_helpers.rs"]
mod limbo_helpers;

use bytes::{BufMut, Bytes, BytesMut};
use futures_util::{SinkExt, StreamExt};
use limbo_helpers::{
    await_reconfig_and_enter_play, build_proxy_harness, connect_mock_client, finish_mock_config,
    read_play_spawn_summary, send_chat_or_command, send_keepalive_ack, send_move_pos_rot,
    spawn_mock_backend, start_proxy_listener,
};
use mc_config::ServerConfig;
use mc_limbo::{
    encode_join_game, encode_synchronize_player_position, Dimension, JoinGameConfig, Location,
    VirtualWorld, WorldVersion,
};
use mc_protocol::{
    offline_player_uuid, parse_command_graph, read_string, write_string, ConnectionState,
    LoginStartPacket, LoginSuccessPacket, MinecraftCodec, PacketRegistry, RawPacket,
};
use mc_proxy_core::limbo::{LimboHookHandler, LimboManager};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use uuid::Uuid;

struct FidelityLimboHook {
    limbo: Arc<LimboManager>,
    world_id: AtomicI32,
    disconnects: AtomicUsize,
    release_target: Option<String>,
}

impl FidelityLimboHook {
    fn new(limbo: Arc<LimboManager>, world_id: i32, release_target: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            limbo,
            world_id: AtomicI32::new(world_id),
            disconnects: AtomicUsize::new(0),
            release_target: release_target.map(ToString::to_string),
        })
    }
}

impl LimboHookHandler for FidelityLimboHook {
    fn on_login_limbo_register(&self, _uuid: Uuid, _username: &str) -> i32 {
        self.world_id.load(Ordering::SeqCst)
    }

    fn on_limbo_chat(&self, uuid: Uuid, message: &str) {
        if message.trim() == "release" {
            if let Some(target) = &self.release_target {
                if let Some(handle) = self.limbo.session(&uuid) {
                    let _ = handle.release_to_server(Some(target.clone()));
                }
            }
        }
    }

    fn on_limbo_disconnect(&self, _uuid: Uuid) {
        self.disconnects.fetch_add(1, Ordering::SeqCst);
    }
}

async fn read_server_children_in_limbo(
    client: &mut Framed<TcpStream, MinecraftCodec>,
    proto: i32,
) -> Vec<String> {
    let decl_id = PacketRegistry::clientbound_declare_commands(proto).expect("declare_commands id");
    let sync_id = PacketRegistry::clientbound_synchronize_player_position(proto);
    let mut server_children = None;

    for _ in 0..128 {
        let pkt = timeout(Duration::from_secs(3), client.next())
            .await
            .expect("packet timeout")
            .expect("stream open")
            .expect("decode");
        if pkt.id() == decl_id {
            let (nodes, root_idx) =
                parse_command_graph(pkt.payload(), proto).expect("parse DeclareCommands");
            let root = &nodes[root_idx as usize];
            for &child_idx in &root.children {
                let child = &nodes[child_idx as usize];
                if child.name.as_deref() == Some("server") {
                    let subs = child
                        .children
                        .iter()
                        .filter_map(|&idx| nodes.get(idx as usize).and_then(|n| n.name.clone()))
                        .collect::<Vec<_>>();
                    server_children = Some(subs);
                }
            }
        } else if pkt.id() == sync_id && server_children.is_some() {
            break;
        }
    }

    server_children.expect("expected /server node in Limbo DeclareCommands")
}

#[tokio::test]
async fn limbo_declare_commands_hides_restricted_servers_from_unauthorized_players() {
    let proto = 777;
    let (public_addr, public_task) = spawn_mock_backend(proto, 5555).await;
    let mut servers = HashMap::new();
    let mut public_srv = ServerConfig::new(public_addr.to_string());
    public_srv.restricted = false;
    let mut staff_srv = ServerConfig::new("127.0.0.1:25591");
    staff_srv.restricted = true;
    servers.insert("public".into(), public_srv);
    servers.insert("staff".into(), staff_srv);

    let harness = build_proxy_harness(servers, vec!["public".into()], 10);
    assert_eq!(harness.wasm_manager.load_plugins().await, 0);
    let mut cfg = (**harness.handler.config.load()).clone();
    cfg.permissions.admin_users = vec!["VipAdmin".to_string()];
    cfg.announce_proxy_commands = true;
    harness.handler.config.store(Arc::new(cfg));

    let world_id = harness
        .limbo_manager
        .worlds()
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("create world");
    harness.limbo_manager.add_hook(FidelityLimboHook::new(
        harness.limbo_manager.clone(),
        world_id,
        None,
    ));

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;

    // 1. Unauthorized player sees "public" only and NOT "staff", and can move + /server public.
    let (mut guest, _uuid) = connect_mock_client(proxy_addr, proto, "RegularGuest").await;
    finish_mock_config(&mut guest, proto).await;
    let guest_servers = read_server_children_in_limbo(&mut guest, proto).await;
    assert!(guest_servers.contains(&"public".to_string()));
    assert!(!guest_servers.contains(&"staff".to_string()));
    send_move_pos_rot(&mut guest, proto, 2.0, 64.0, -2.0).await;
    send_chat_or_command(&mut guest, proto, "/server public").await;
    let public_spawn = await_reconfig_and_enter_play(&mut guest, proto).await;
    assert_eq!(public_spawn.join_entity_id, Some(5555));
    drop(guest);
    public_task.abort();

    // 2. Authorized admin sees both "public" and "staff".
    let (mut admin, _uuid2) = connect_mock_client(proxy_addr, proto, "VipAdmin").await;
    finish_mock_config(&mut admin, proto).await;
    let admin_servers = read_server_children_in_limbo(&mut admin, proto).await;
    assert!(admin_servers.contains(&"public".to_string()));
    assert!(admin_servers.contains(&"staff".to_string()));
    drop(admin);
}

#[tokio::test]
async fn limbo_keepalive_wrong_or_unsolicited_id_disconnects_cleanly() {
    let proto = 777;
    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new("127.0.0.1:25592"));
    let harness = build_proxy_harness(servers, vec!["lobby".into()], 2);
    let world_id = harness
        .limbo_manager
        .worlds()
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("create world");
    let hook = FidelityLimboHook::new(harness.limbo_manager.clone(), world_id, None);
    harness.limbo_manager.add_hook(hook.clone());

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let disc_id = PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, proto);
    let sb_ka_id = PacketRegistry::serverbound_keepalive(proto);
    let cb_ka_id = PacketRegistry::clientbound_keepalive(proto);

    // Case A: Unsolicited KeepAlive before server sent any KeepAlive -> clean Disconnect.
    let (mut client_a, _) = connect_mock_client(proxy_addr, proto, "UnsolicitedKA").await;
    finish_mock_config(&mut client_a, proto).await;
    let _ = read_play_spawn_summary(&mut client_a, proto).await;
    let mut ka_bad = BytesMut::with_capacity(8);
    ka_bad.put_i64(999_999);
    client_a
        .send(RawPacket::new(sb_ka_id, ka_bad.freeze()))
        .await
        .expect("send unsolicited ka");
    let mut saw_disc_a = false;
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(2), client_a.next()).await {
        if pkt.id() == disc_id {
            saw_disc_a = true;
            break;
        }
    }
    assert!(
        saw_disc_a,
        "expected Play Disconnect on unsolicited KeepAlive"
    );

    // Case B: Ack first server KeepAlive cleanly, then send mismatched ID on second -> clean Disconnect.
    let (mut client_b, _) = connect_mock_client(proxy_addr, proto, "WrongKAUser").await;
    finish_mock_config(&mut client_b, proto).await;
    let _ = read_play_spawn_summary(&mut client_b, proto).await;
    let mut acked_first = false;
    let mut second_ka_id = None;
    let ka_wait_deadline = tokio::time::Instant::now() + Duration::from_secs(4);
    while tokio::time::Instant::now() < ka_wait_deadline {
        if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(500), client_b.next()).await {
            if pkt.id() == cb_ka_id && pkt.payload().len() == 8 {
                if !acked_first {
                    send_keepalive_ack(&mut client_b, proto, pkt.payload()).await;
                    assert!(!harness.registry.all_players().is_empty());
                    acked_first = true;
                } else {
                    let p = pkt.payload();
                    second_ka_id = Some(i64::from_be_bytes([
                        p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7],
                    ]));
                    break;
                }
            }
        }
    }
    let expected = second_ka_id.expect("server must emit second Play KeepAlive");
    let mut ka_mismatch = BytesMut::with_capacity(8);
    ka_mismatch.put_i64(expected.wrapping_add(42));
    client_b
        .send(RawPacket::new(sb_ka_id, ka_mismatch.freeze()))
        .await
        .expect("send mismatched ka");
    let mut saw_disc_b = false;
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(2), client_b.next()).await {
        if pkt.id() == disc_id {
            saw_disc_b = true;
            break;
        }
    }
    assert!(
        saw_disc_b,
        "expected Play Disconnect on KeepAlive ID mismatch"
    );

    for _ in 0..40 {
        if harness.limbo_manager.active_session_count() == 0
            && hook.disconnects.load(Ordering::SeqCst) >= 2
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(harness.limbo_manager.active_session_count(), 0);
    assert!(hook.disconnects.load(Ordering::SeqCst) >= 2);
}

async fn spawn_brand_capturing_backend(
    proto: i32,
    entity_id: i32,
    captured_brand: Arc<Mutex<Option<String>>>,
) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind brand backend");
    let addr = listener.local_addr().expect("addr");
    let task = tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let mut framed = Framed::new(stream, MinecraftCodec::new());
        let _hs = framed.next().await;
        let Some(Ok(login_pkt)) = framed.next().await else {
            return;
        };
        let login_start = LoginStartPacket::decode_versioned(login_pkt.payload().clone(), proto)
            .unwrap_or(LoginStartPacket {
                username: "BrandUser".to_string(),
                player_uuid: None,
                player_key: None,
            });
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

        let _login_ack = framed.next().await;
        let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
        let _ = framed.send(RawPacket::new(finish_id, Bytes::new())).await;

        let cfg_pm_id = PacketRegistry::serverbound_config_plugin_message(proto);
        let ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
        while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(3), framed.next()).await {
            if pkt.id() == cfg_pm_id {
                let mut cur: &[u8] = pkt.payload().as_ref();
                if let Ok(ch) = read_string(&mut cur, 128) {
                    if ch == "minecraft:brand" {
                        if let Ok(brand) = read_string(&mut cur, 256) {
                            *captured_brand.lock().unwrap() = Some(brand);
                        }
                    }
                }
            } else if pkt.id() == ack_id {
                break;
            }
        }

        let world = VirtualWorld::new(Dimension::Overworld, Location::default()).expect("w");
        let version = WorldVersion::from_protocol(proto).expect("v");
        let join_pkt = encode_join_game(
            &JoinGameConfig {
                entity_id,
                ..JoinGameConfig::default()
            },
            &world,
            version,
        )
        .expect("join");
        let _ = framed.send(join_pkt).await;
        let _ = framed
            .send(encode_synchronize_player_position(
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0),
                1,
                true,
                false,
                version,
            ))
            .await;
        while let Some(Ok(_)) = framed.next().await {}
    });
    (addr, task)
}

#[tokio::test]
async fn login_limbo_backend_preserves_virtual_config_brand() {
    let proto = 777;
    let captured_brand = Arc::new(Mutex::new(None));
    let (backend_addr, backend_task) =
        spawn_brand_capturing_backend(proto, 6161, captured_brand.clone()).await;

    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));
    let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);
    let world_id = harness
        .limbo_manager
        .worlds()
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("create world");
    harness.limbo_manager.add_hook(FidelityLimboHook::new(
        harness.limbo_manager.clone(),
        world_id,
        Some("lobby"),
    ));

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut client, _uuid) = connect_mock_client(proxy_addr, proto, "BrandCarrier").await;

    // Wait for FinishConfiguration in Limbo virtual Config phase, send minecraft:brand before Ack.
    let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
    let mut saw_finish = false;
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(3), client.next()).await {
        if pkt.id() == finish_id {
            saw_finish = true;
            break;
        }
    }
    assert!(saw_finish);

    let cfg_pm_id = PacketRegistry::serverbound_config_plugin_message(proto);
    let mut brand_payload = BytesMut::new();
    write_string(&mut brand_payload, "minecraft:brand");
    write_string(&mut brand_payload, "ThredoxTestClient/26.3");
    client
        .send(RawPacket::new(cfg_pm_id, brand_payload.freeze()))
        .await
        .expect("send virtual config brand");

    let ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
    client
        .send(RawPacket::new(ack_id, Bytes::new()))
        .await
        .expect("send FinishConfigurationAck");

    let limbo_spawn = read_play_spawn_summary(&mut client, proto).await;
    assert!(limbo_spawn.saw_sync_pos);

    // Release from Limbo -> backend; backend must receive captured minecraft:brand.
    send_chat_or_command(&mut client, proto, "release").await;
    let backend_spawn = await_reconfig_and_enter_play(&mut client, proto).await;
    assert_eq!(backend_spawn.join_entity_id, Some(6161));
    assert_eq!(
        captured_brand.lock().unwrap().as_deref(),
        Some("ThredoxTestClient/26.3")
    );

    drop(client);
    backend_task.abort();
}

#[tokio::test]
async fn limbo_command_rate_limit_enforced_with_kick_threshold() {
    let proto = 777;
    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new("127.0.0.1:25593"));
    let harness = build_proxy_harness(servers, vec!["lobby".into()], 10);
    let mut cfg = (**harness.handler.config.load()).clone();
    cfg.commands.command_rate_limit_ms = 5_000;
    cfg.commands.kick_after_rate_limited_commands = 2;
    cfg.log_command_executions = true;
    harness.handler.config.store(Arc::new(cfg));

    let world_id = harness
        .limbo_manager
        .worlds()
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("create world");
    harness.limbo_manager.add_hook(FidelityLimboHook::new(
        harness.limbo_manager.clone(),
        world_id,
        None,
    ));

    let proxy_addr = start_proxy_listener(harness.handler.clone()).await;
    let (mut client, _) = connect_mock_client(proxy_addr, proto, "CmdSpammer").await;
    finish_mock_config(&mut client, proto).await;
    let _ = read_play_spawn_summary(&mut client, proto).await;

    // First command executes cleanly; next two within window exceed limit and disconnect.
    send_chat_or_command(&mut client, proto, "/glist").await;
    send_chat_or_command(&mut client, proto, "/glist").await;
    send_chat_or_command(&mut client, proto, "/glist").await;

    let disc_id = PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, proto);
    let mut saw_disc = false;
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(2), client.next()).await {
        if pkt.id() == disc_id {
            saw_disc = true;
            break;
        }
    }
    assert!(
        saw_disc,
        "expected Play Disconnect after exceeding Limbo command rate limit"
    );
}
