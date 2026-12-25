use arc_swap::ArcSwap;
use bytes::{BufMut, Bytes, BytesMut};
use flate2::write::GzEncoder;
use flate2::Compression;
use futures_util::{SinkExt, StreamExt};
use mc_config::schema::ForcedHostTarget;
use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
use mc_limbo::{
    encode_join_game, encode_synchronize_player_position, Dimension, GameMode, JoinGameConfig,
    Location, VirtualBlock, VirtualWorld, WorldVersion,
};
use mc_protocol::nbt::{encode_nbt_compound, NbtTag, TAG_COMPOUND, TAG_INT};
use mc_protocol::{
    offline_player_uuid, read_string, read_uuid, read_varint, write_string, write_uuid,
    write_varint, HandshakePacket, LoginStartPacket, LoginSuccessPacket, MinecraftCodec, NextState,
    PacketRegistry, RawPacket, RsaKeyManager, SetCompressionPacket,
};
use mc_proxy_core::event::EventBus;
use mc_proxy_core::limbo::{LimboManager, LimboWorldRegistry, MAX_LIMBO_WORLDS};
use mc_proxy_core::mojang::MojangClient;
use mc_proxy_core::permissions::PermissionProvider;
use mc_proxy_core::plugin::PluginManager;
use mc_proxy_core::router::Router;
use mc_proxy_core::scheduler::Scheduler;
use mc_proxy_core::session::SessionHandler;
use mc_proxy_core::wasm_plugin::{LoadedWasmPlugin, WasmPluginManager};
use mc_proxy_core::SessionRegistry;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Barrier;
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use uuid::Uuid;

struct StressHarness {
    handler: Arc<SessionHandler>,
    registry: Arc<SessionRegistry>,
    wasm_manager: Arc<WasmPluginManager>,
    limbo_manager: Arc<LimboManager>,
    temp_dir: tempfile::TempDir,
}

fn build_stress_harness(
    servers: HashMap<String, ServerConfig>,
    try_servers: Vec<String>,
    bungee_pm_channel: bool,
) -> StressHarness {
    build_stress_harness_with_routing(
        servers,
        RoutingConfig {
            try_servers,
            fallback_enabled: false,
            ..Default::default()
        },
        bungee_pm_channel,
    )
}

fn build_stress_harness_with_routing(
    servers: HashMap<String, ServerConfig>,
    routing: RoutingConfig,
    bungee_pm_channel: bool,
) -> StressHarness {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let plugins_dir = temp_dir.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("create plugins dir");

    let mut cfg_val = ProxyConfig {
        servers,
        routing,
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            secret: "stage4-test-secret".to_string(),
            secret_file: None,
        },
        online_mode: false,
        bungee_plugin_message_channel: bungee_pm_channel,
        ..Default::default()
    };
    cfg_val.security.read_timeout_secs = 120;
    cfg_val.security.connection_timeout_secs = 60;
    cfg_val.security.handshake_timeout_secs = 60;
    cfg_val.security.login_timeout_secs = 90;
    cfg_val.security.max_connections_per_ip = 2000;
    cfg_val.security.login_ratelimit_ms = 0;
    cfg_val.security.rate_limit_per_second = 10_000;
    cfg_val.security.rate_limit_burst = 10_000;

    let config = Arc::new(ArcSwap::from_pointee(cfg_val));
    let router = Arc::new(Router::new(config.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_manager = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));
    let limbo_manager = Arc::new(LimboManager::new());

    let wasm_manager = Arc::new(WasmPluginManager::new(
        plugins_dir,
        registry.clone(),
        router.clone(),
        event_bus.clone(),
        scheduler,
    ));
    wasm_manager.set_limbo_manager(limbo_manager.clone());
    wasm_manager.hook_limbo();
    plugin_manager.set_wasm_manager(wasm_manager.clone());

    let rsa = Arc::new(RsaKeyManager::generate().expect("rsa"));
    let mojang = Arc::new(MojangClient::new("http://127.0.0.1:0"));
    let handler = Arc::new(
        SessionHandler::new(
            config,
            router,
            registry.clone(),
            rsa,
            mojang,
            event_bus,
            plugin_manager,
            None,
        )
        .with_limbo_manager(limbo_manager.clone()),
    );

    StressHarness {
        handler,
        registry,
        wasm_manager,
        limbo_manager,
        temp_dir,
    }
}

async fn start_stress_proxy_listener(handler: Arc<SessionHandler>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind proxy");
    let addr = listener.local_addr().expect("proxy addr");
    tokio::spawn(async move {
        while let Ok((stream, peer)) = listener.accept().await {
            let h = handler.clone();
            tokio::spawn(async move {
                let _ = h.handle_connection(stream, peer).await;
            });
        }
    });
    addr
}

#[derive(Clone, Default)]
struct MockBackendStats {
    recorded_plugin_channels: Arc<Mutex<Vec<String>>>,
}

async fn spawn_multi_mock_backend(
    proto: i32,
    entity_id: i32,
    dimension: Dimension,
    send_state_packets: bool,
) -> (SocketAddr, MockBackendStats, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind multi backend");
    let addr = listener.local_addr().expect("backend addr");
    let stats = MockBackendStats::default();
    let stats_bg = stats.clone();

    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let conn_stats = stats_bg.clone();
            let conn_dim = dimension.clone();
            tokio::spawn(async move {
                let mut framed = Framed::new(stream, MinecraftCodec::new());
                let _hs = framed.next().await;
                let Some(Ok(login_pkt)) = framed.next().await else {
                    return;
                };
                let login_start =
                    LoginStartPacket::decode_versioned(login_pkt.payload().clone(), proto)
                        .unwrap_or(LoginStartPacket {
                            username: "Player".to_string(),
                            player_uuid: None,
                            player_key: None,
                        });
                let uuid = login_start
                    .player_uuid
                    .unwrap_or_else(|| offline_player_uuid(&login_start.username));

                let success = LoginSuccessPacket {
                    uuid,
                    username: login_start.username.clone(),
                    properties: Vec::new(),
                    strict_error_handling: true,
                    session_id: if proto >= 776 {
                        Some(Uuid::new_v4())
                    } else {
                        None
                    },
                };
                if framed
                    .send(RawPacket::new(
                        LoginSuccessPacket::PACKET_ID,
                        success.encode_for_protocol(proto),
                    ))
                    .await
                    .is_err()
                {
                    return;
                }

                if proto >= 764 {
                    let _ack = framed.next().await;
                    let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
                    if framed
                        .send(RawPacket::new(finish_id, Bytes::new()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
                    while let Ok(Some(Ok(pkt))) =
                        timeout(Duration::from_secs(10), framed.next()).await
                    {
                        if pkt.id() == ack_id {
                            break;
                        }
                    }
                }

                let world = VirtualWorld::new(conn_dim, Location::default()).expect("world");
                let version = WorldVersion::from_protocol(proto).expect("version");
                let join_pkt = encode_join_game(
                    &JoinGameConfig {
                        entity_id,
                        ..JoinGameConfig::default()
                    },
                    &world,
                    version,
                )
                .expect("encode join");
                let _ = framed.send(join_pkt).await;

                if send_state_packets {
                    let tab_uuid = Uuid::new_v4();
                    let pi_id = PacketRegistry::clientbound_player_info_update(proto);
                    let mut pi = BytesMut::new();
                    pi.put_u8(0x01);
                    write_varint(&mut pi, 1);
                    write_uuid(&mut pi, tab_uuid);
                    write_string(&mut pi, "MockTabNPC");
                    write_varint(&mut pi, 0);
                    let _ = framed.send(RawPacket::new(pi_id, pi.freeze())).await;

                    if let Some(bb_id) = PacketRegistry::clientbound_bossbar(proto) {
                        let mut bb = BytesMut::new();
                        write_uuid(&mut bb, Uuid::new_v4());
                        write_varint(&mut bb, 0);
                        write_string(&mut bb, "{\"text\":\"Stage4Boss\"}");
                        bb.put_f32(1.0);
                        write_varint(&mut bb, 0);
                        write_varint(&mut bb, 0);
                        bb.put_u8(0);
                        let _ = framed.send(RawPacket::new(bb_id, bb.freeze())).await;
                    }

                    if let Some(sb_id) = PacketRegistry::clientbound_scoreboard_objective(proto) {
                        let mut sb = BytesMut::new();
                        write_string(&mut sb, "stage4_obj");
                        sb.put_u8(0);
                        write_string(&mut sb, "{\"text\":\"Board\"}");
                        write_varint(&mut sb, 0);
                        let _ = framed.send(RawPacket::new(sb_id, sb.freeze())).await;
                    }
                }

                let sync_pkt = encode_synchronize_player_position(
                    Location::new(0.5, 64.0, 0.5, 0.0, 0.0),
                    1,
                    true,
                    false,
                    version,
                );
                let _ = framed.send(sync_pkt).await;

                let sb_pm_id = PacketRegistry::serverbound_plugin_message(proto);
                let ka_cb_id = PacketRegistry::clientbound_keepalive(proto);
                let mut ka_counter = 1i64;
                loop {
                    tokio::select! {
                        pkt_res = framed.next() => {
                            match pkt_res {
                                Some(Ok(pkt)) => {
                                    if pkt.id() == sb_pm_id {
                                        let mut s = &pkt.payload()[..];
                                        if let Ok(ch) = read_string(&mut s, 64) {
                                            conn_stats
                                                .recorded_plugin_channels
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .push(ch);
                                        }
                                    }
                                }
                                _ => break,
                            }
                        }
                        _ = tokio::time::sleep(Duration::from_millis(250)) => {
                            let _ = framed
                                .send(RawPacket::new(
                                    ka_cb_id,
                                    Bytes::copy_from_slice(&ka_counter.to_be_bytes()),
                                ))
                                .await;
                            ka_counter += 1;
                        }
                    }
                }
            });
        }
    });

    (addr, stats, handle)
}

async fn stress_connect_client(
    addr: SocketAddr,
    proto: i32,
    username: &str,
) -> (Framed<TcpStream, MinecraftCodec>, Uuid) {
    let stream = TcpStream::connect(addr).await.expect("connect proxy");
    let mut framed = Framed::new(stream, MinecraftCodec::new());
    let uuid = offline_player_uuid(username);
    let hs = HandshakePacket {
        protocol_version: proto,
        server_address: "localhost".to_string(),
        server_port: addr.port(),
        next_state: NextState::Login,
    };
    framed
        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
        .await
        .expect("send handshake");

    let login = LoginStartPacket {
        username: username.to_string(),
        player_uuid: if proto >= 764 { Some(uuid) } else { None },
        player_key: None,
    };
    framed
        .send(RawPacket::new(LoginStartPacket::PACKET_ID, login.encode()))
        .await
        .expect("send login start");

    loop {
        let pkt = timeout(Duration::from_secs(45), framed.next())
            .await
            .expect("login timeout")
            .expect("open")
            .expect("pkt");
        if pkt.id() == SetCompressionPacket::PACKET_ID {
            let sc = SetCompressionPacket::decode(pkt.payload().clone()).expect("comp");
            framed.codec_mut().set_compression(Some(sc.threshold));
        } else if pkt.id() == LoginSuccessPacket::PACKET_ID {
            break;
        }
    }
    if proto >= 764 {
        framed
            .send(RawPacket::new(0x03, Bytes::new()))
            .await
            .expect("send login ack");
    }
    (framed, uuid)
}

async fn stress_finish_config(framed: &mut Framed<TcpStream, MinecraftCodec>, proto: i32) {
    let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
    let mut last_id: Option<i32> = None;
    let stopped = loop {
        match timeout(Duration::from_secs(45), framed.next()).await {
            Err(_) => break "timed out".to_string(),
            Ok(Some(Ok(pkt))) if pkt.id() == finish_id => break String::new(),
            Ok(Some(Ok(pkt))) => last_id = Some(pkt.id()),
            Ok(Some(Err(e))) => break format!("read error: {e}"),
            Ok(None) => break "connection closed".to_string(),
        }
    };
    assert!(
        stopped.is_empty(),
        "client did not receive FinishConfiguration: {stopped} (last packet id before: {last_id:?})"
    );
    let ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
    framed
        .send(RawPacket::new(ack_id, Bytes::new()))
        .await
        .expect("send FinishConfigurationAck");
}

/// The heavy tests in this file each run a proxy and mock backends on their own runtime. They
/// take turns so that none of them starves the others on small CI runners.
static HEAVY_TEST_TURN: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

async fn heavy_test_turn() -> tokio::sync::MutexGuard<'static, ()> {
    HEAVY_TEST_TURN
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}

#[derive(Default)]
struct PlaySpawnSummary {
    join_entity_id: Option<i32>,
    chunk_packets: usize,
    saw_sync_pos: bool,
}

async fn send_keepalive_ack(
    framed: &mut Framed<TcpStream, MinecraftCodec>,
    proto: i32,
    raw_ka_payload: &[u8],
) {
    let sb_ka = PacketRegistry::serverbound_keepalive(proto);
    framed
        .send(RawPacket::new(
            sb_ka,
            Bytes::copy_from_slice(raw_ka_payload),
        ))
        .await
        .expect("send keepalive ack");
}

async fn send_move_pos_rot(
    framed: &mut Framed<TcpStream, MinecraftCodec>,
    proto: i32,
    x: f64,
    y: f64,
    z: f64,
) {
    let id = PacketRegistry::serverbound_set_player_position_and_rotation(proto);
    let mut buf = BytesMut::new();
    buf.put_f64(x);
    buf.put_f64(y);
    buf.put_f64(z);
    buf.put_f32(45.0);
    buf.put_f32(10.0);
    buf.put_u8(0x01);
    framed
        .send(RawPacket::new(id, buf.freeze()))
        .await
        .expect("send move");
}

async fn send_chat_or_command(
    framed: &mut Framed<TcpStream, MinecraftCodec>,
    proto: i32,
    text: &str,
) {
    if proto >= 759 && text.starts_with('/') {
        let cmd = text.trim_start_matches('/');
        let cmd_id = match proto {
            775.. => 0x07,
            771..=774 => 0x06,
            768..=770 => 0x05,
            _ => 0x04,
        };
        let mut buf = BytesMut::new();
        write_string(&mut buf, cmd);
        framed
            .send(RawPacket::new(cmd_id, buf.freeze()))
            .await
            .expect("send command");
    } else if let Some(chat_id) = PacketRegistry::serverbound_player_chat(proto) {
        let mut buf = BytesMut::new();
        write_string(&mut buf, text);
        framed
            .send(RawPacket::new(chat_id, buf.freeze()))
            .await
            .expect("send chat");
    }
}

async fn stress_read_play_spawn(
    framed: &mut Framed<TcpStream, MinecraftCodec>,
    proto: i32,
) -> (PlaySpawnSummary, usize) {
    let join_id = PacketRegistry::clientbound_game_join(proto);
    let chunk_id = PacketRegistry::clientbound_chunk_data(proto);
    let sync_id = PacketRegistry::clientbound_synchronize_player_position(proto);
    let ka_cb = PacketRegistry::clientbound_keepalive(proto);
    let mut summary = PlaySpawnSummary::default();
    let mut chunk_bytes = 0usize;

    for _ in 0..256 {
        let pkt = timeout(Duration::from_secs(45), framed.next())
            .await
            .expect("play spawn timeout")
            .expect("play spawn stream open")
            .expect("play spawn decode");
        if pkt.id() == ka_cb {
            send_keepalive_ack(framed, proto, pkt.payload()).await;
        } else if pkt.id() == join_id && pkt.payload().len() >= 4 {
            let p = pkt.payload();
            summary.join_entity_id = Some(i32::from_be_bytes([p[0], p[1], p[2], p[3]]));
        } else if pkt.id() == chunk_id {
            summary.chunk_packets += 1;
            chunk_bytes += pkt.payload().len();
        } else if pkt.id() == sync_id {
            summary.saw_sync_pos = true;
            if let Some(acc_id) = PacketRegistry::serverbound_accept_teleportation(proto) {
                let mut buf = BytesMut::new();
                write_varint(&mut buf, 1);
                if proto >= 777 {
                    buf.put_f64(0.5);
                    buf.put_f64(64.0);
                    buf.put_f64(0.5);
                    buf.put_f32(0.0);
                    buf.put_f32(0.0);
                }
                let _ = framed.send(RawPacket::new(acc_id, buf.freeze())).await;
            }
            break;
        }
    }
    (summary, chunk_bytes)
}

#[derive(Default)]
struct TransitionCleanupCounts {
    bossbar_removes: usize,
    scoreboard_removes: usize,
    player_removes: usize,
}

async fn stress_await_reconfig(
    framed: &mut Framed<TcpStream, MinecraftCodec>,
    proto: i32,
) -> (PlaySpawnSummary, TransitionCleanupCounts) {
    let start_cfg_id = PacketRegistry::clientbound_start_configuration(proto).expect("start cfg");
    let ack_cfg_id =
        PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack cfg");
    let bb_id = PacketRegistry::clientbound_bossbar(proto);
    let sb_id = PacketRegistry::clientbound_scoreboard_objective(proto);
    let remove_id = PacketRegistry::clientbound_player_remove(proto);

    let mut cleanups = TransitionCleanupCounts::default();
    let mut saw_start = false;

    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(45), framed.next()).await {
        if pkt.id() == start_cfg_id {
            saw_start = true;
            break;
        }
        if Some(pkt.id()) == bb_id && pkt.payload().len() >= 17 {
            let mut s = &pkt.payload()[..];
            if read_uuid(&mut s).is_ok() && read_varint(&mut s).ok() == Some(1) {
                cleanups.bossbar_removes += 1;
            }
        } else if Some(pkt.id()) == sb_id && !pkt.payload().is_empty() {
            let mut s = &pkt.payload()[..];
            if read_string(&mut s, 64).is_ok() && s.first() == Some(&1) {
                cleanups.scoreboard_removes += 1;
            }
        } else if pkt.id() == remove_id {
            cleanups.player_removes += 1;
        }
    }
    assert!(saw_start, "client must receive StartConfiguration");
    framed
        .send(RawPacket::new(ack_cfg_id, Bytes::new()))
        .await
        .expect("send config ack");
    stress_finish_config(framed, proto).await;
    let (spawn, _) = stress_read_play_spawn(framed, proto).await;
    (spawn, cleanups)
}

fn ensure_limbo_example_built_path() -> PathBuf {
    static BUILD_ONCE: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    let res = BUILD_ONCE.get_or_init(|| {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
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
        Ok(target_dir.join("wasm32-unknown-unknown/release/thredox_limbo_example.wasm"))
    });
    match res {
        Ok(p) => p.clone(),
        Err(e) => panic!("failed building thredox-limbo-example.wasm: {e}"),
    }
}

async fn poll_until_zero(limbo: &LimboManager, registry: &SessionRegistry) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if limbo.active_session_count() == 0 && registry.online_count() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        limbo.active_session_count(),
        0,
        "limbo active_session_count must return to 0"
    );
    assert_eq!(
        registry.online_count(),
        0,
        "registry online_count must return to 0"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_stage4_200_active_limbo_10x_wasm_hot_reload() {
    let _turn = heavy_test_turn().await;
    let wasm_built = ensure_limbo_example_built_path();
    let proto = 765;
    let (backend_addr, _stats, _backend_task) =
        spawn_multi_mock_backend(proto, 8888, Dimension::Overworld, false).await;

    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));
    let harness = build_stress_harness(servers, vec!["lobby".into()], false);

    let wasm_dst = harness
        .temp_dir
        .path()
        .join("plugins")
        .join("thredox-limbo-example.wasm");
    std::fs::copy(&wasm_built, &wasm_dst).expect("copy wasm plugin");
    let cfg_dir = harness
        .temp_dir
        .path()
        .join("plugins")
        .join("thredox-limbo-example");
    std::fs::create_dir_all(&cfg_dir).expect("cfg dir");
    std::fs::write(cfg_dir.join("config.txt"), "intercept_login=true\n").expect("write cfg");

    assert_eq!(harness.wasm_manager.load_plugins().await, 1);
    assert_eq!(harness.limbo_manager.worlds().world_count(), 1);

    let proxy_addr = start_stress_proxy_listener(harness.handler.clone()).await;
    let total_clients = 200usize;
    let in_limbo_barrier = Arc::new(Barrier::new(total_clients + 1));
    let release_signal = Arc::new(tokio::sync::Notify::new());
    let release_flag = Arc::new(AtomicBool::new(false));
    let entered_limbo = Arc::new(AtomicUsize::new(0));
    let released_ok = Arc::new(AtomicUsize::new(0));

    let mut client_tasks = Vec::with_capacity(total_clients);
    for idx in 0..total_clients {
        let barrier = in_limbo_barrier.clone();
        let notify = release_signal.clone();
        let flag = release_flag.clone();
        let entered = entered_limbo.clone();
        let rel_ok = released_ok.clone();

        client_tasks.push(tokio::spawn(async move {
            let name = format!("ReloadBot_{idx:03}");
            let (mut framed, _) = stress_connect_client(proxy_addr, proto, &name).await;
            stress_finish_config(&mut framed, proto).await;
            let (spawn, _) = stress_read_play_spawn(&mut framed, proto).await;
            assert_eq!(spawn.join_entity_id, Some(1));
            entered.fetch_add(1, Ordering::SeqCst);

            barrier.wait().await;

            let ka_cb = PacketRegistry::clientbound_keepalive(proto);
            let mut tick_iv = tokio::time::interval(Duration::from_millis(120));
            while !flag.load(Ordering::Acquire) {
                tokio::select! {
                    _ = notify.notified() => break,
                    _ = tick_iv.tick() => {
                        send_move_pos_rot(&mut framed, proto, 0.5, 65.0, 0.5).await;
                    }
                    pkt_res = framed.next() => {
                        match pkt_res {
                            Some(Ok(pkt)) if pkt.id() == ka_cb => {
                                send_keepalive_ack(&mut framed, proto, pkt.payload()).await;
                            }
                            Some(Ok(_)) => {}
                            _ => panic!("unexpected Limbo disconnect during reload for {name}"),
                        }
                    }
                }
            }

            if idx % 2 == 0 {
                send_chat_or_command(&mut framed, proto, "/leave").await;
                let (back_join, _) = stress_await_reconfig(&mut framed, proto).await;
                assert_eq!(back_join.join_entity_id, Some(8888));
                rel_ok.fetch_add(1, Ordering::SeqCst);
            }
            drop(framed);
        }));
    }

    timeout(Duration::from_secs(120), in_limbo_barrier.wait())
        .await
        .expect("all 200 clients must reach Limbo");
    assert_eq!(entered_limbo.load(Ordering::SeqCst), total_clients);
    assert_eq!(harness.limbo_manager.active_session_count(), total_clients);

    // Hammer concurrent lock-free permission checks alongside 10 consecutive hot-reloads.
    let perm_stop = Arc::new(AtomicBool::new(false));
    let perm_stop_bg = perm_stop.clone();
    let wasm_perm = harness.wasm_manager.clone();
    let perm_task = tokio::spawn(async move {
        let mut checks = 0usize;
        while !perm_stop_bg.load(Ordering::Relaxed) {
            let _ = wasm_perm.check(Uuid::new_v4(), "Any", "thredox.limbo.use");
            checks += 1;
            if checks.is_multiple_of(64) {
                tokio::task::yield_now().await;
            }
        }
        checks
    });

    for round in 0..10 {
        let loaded = timeout(
            Duration::from_secs(10),
            harness.wasm_manager.reload_plugins(),
        )
        .await
        .unwrap_or_else(|_| panic!("reload round {round} deadlocked"));
        assert_eq!(loaded, 1);
        assert_eq!(
            harness.limbo_manager.worlds().world_count(),
            1,
            "old world must be reclaimed on reload round {round}"
        );
    }

    perm_stop.store(true, Ordering::Relaxed);
    // The hammer competes with 200 live sessions for the plugin runtime, so on a loaded
    // CI runner it can take a while to observe the stop flag.
    let perm_checks = timeout(Duration::from_secs(30), perm_task)
        .await
        .expect("perm task finish")
        .expect("perm join");
    assert!(perm_checks > 0);
    assert_eq!(harness.limbo_manager.active_session_count(), total_clients);

    release_flag.store(true, Ordering::Release);
    release_signal.notify_waiters();

    for t in client_tasks {
        timeout(Duration::from_secs(30), t)
            .await
            .expect("client exit timeout")
            .expect("client task panic");
    }

    assert_eq!(released_ok.load(Ordering::SeqCst), total_clients / 2);
    poll_until_zero(&harness.limbo_manager, &harness.registry).await;
    assert_eq!(harness.limbo_manager.worlds().world_count(), 1);
}

struct StormHook {
    world_id: i32,
    limbo: Arc<LimboManager>,
}

impl mc_proxy_core::LimboHookHandler for StormHook {
    fn on_login_limbo_register(&self, _uuid: Uuid, _username: &str) -> i32 {
        self.world_id
    }
    fn on_limbo_spawn(&self, _uuid: Uuid, _world_id: i32) {}
    fn on_limbo_chat(&self, uuid: Uuid, message: &str) {
        if message.trim() == "release" {
            if let Some(handle) = self.limbo.session(&uuid) {
                let _ = handle.release_to_server(Some("lobby".to_string()));
            }
        }
    }
    fn on_limbo_move(&self, _u: Uuid, _x: f64, _y: f64, _z: f64, _yw: f32, _p: f32, _g: bool) {}
    fn on_limbo_disconnect(&self, _uuid: Uuid) {}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_stage4_250_limbo_storm_abrupt_rst_and_concurrent_release() {
    let _turn = heavy_test_turn().await;
    let proto = 765;
    let (backend_addr, _stats, _backend) =
        spawn_multi_mock_backend(proto, 5555, Dimension::Overworld, false).await;

    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));
    let harness = build_stress_harness(servers, vec!["lobby".into()], false);

    let world_id = harness
        .limbo_manager
        .worlds()
        .create_world(Dimension::Overworld, -64, 384, None)
        .expect("create storm world");
    harness.limbo_manager.add_hook(Arc::new(StormHook {
        world_id,
        limbo: harness.limbo_manager.clone(),
    }));

    let proxy_addr = start_stress_proxy_listener(harness.handler.clone()).await;
    let total = 250usize;
    let barrier = Arc::new(Barrier::new(total));
    let release_count = Arc::new(AtomicUsize::new(0));
    let rst_count = Arc::new(AtomicUsize::new(0));

    let mut tasks = Vec::with_capacity(total);
    for idx in 0..total {
        let start_barrier = barrier.clone();
        let rel_cnt = release_count.clone();
        let rst_cnt = rst_count.clone();

        tasks.push(tokio::spawn(async move {
            let name = format!("StormBot_{idx:03}");
            let stream = TcpStream::connect(proxy_addr).await.expect("connect");
            let mut framed = Framed::new(stream, MinecraftCodec::new());
            let uuid = offline_player_uuid(&name);

            start_barrier.wait().await;

            let hs = HandshakePacket {
                protocol_version: proto,
                server_address: "localhost".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Login,
            };
            framed
                .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
                .await
                .expect("hs");

            if idx < 125 && idx % 4 == 0 {
                // Case 0: Abrupt drop right inside Handshake / Login before LoginSuccess completes.
                let partial_login = LoginStartPacket {
                    username: name,
                    player_uuid: Some(uuid),
                    player_key: None,
                };
                let _ = framed
                    .send(RawPacket::new(
                        LoginStartPacket::PACKET_ID,
                        partial_login.encode(),
                    ))
                    .await;
                rst_cnt.fetch_add(1, Ordering::SeqCst);
                drop(framed);
                return;
            }

            let login = LoginStartPacket {
                username: name.clone(),
                player_uuid: Some(uuid),
                player_key: None,
            };
            framed
                .send(RawPacket::new(LoginStartPacket::PACKET_ID, login.encode()))
                .await
                .expect("login");

            loop {
                let pkt = timeout(Duration::from_secs(45), framed.next())
                    .await
                    .expect("login wait")
                    .expect("open")
                    .expect("pkt");
                if pkt.id() == SetCompressionPacket::PACKET_ID {
                    let sc = SetCompressionPacket::decode(pkt.payload().clone()).expect("sc");
                    framed.codec_mut().set_compression(Some(sc.threshold));
                } else if pkt.id() == LoginSuccessPacket::PACKET_ID {
                    break;
                }
            }
            framed
                .send(RawPacket::new(0x03, Bytes::new()))
                .await
                .expect("login ack");

            if idx < 125 && idx % 4 == 1 {
                // Case 1: Drop mid-Configuration.
                rst_cnt.fetch_add(1, Ordering::SeqCst);
                drop(framed);
                return;
            }

            stress_finish_config(&mut framed, proto).await;

            if idx < 125 && idx % 4 == 2 {
                // Case 2: Drop mid-Chunk streaming (while kernel buffer still has chunk packets).
                let _ = timeout(Duration::from_secs(10), framed.next()).await;
                let _ = timeout(Duration::from_secs(10), framed.next()).await;
                rst_cnt.fetch_add(1, Ordering::SeqCst);
                drop(framed);
                return;
            }

            let (limbo_spawn, _) = stress_read_play_spawn(&mut framed, proto).await;
            assert_eq!(limbo_spawn.join_entity_id, Some(1));

            if idx < 125 {
                // Case 3: Drop while in Limbo Play.
                send_move_pos_rot(&mut framed, proto, 1.0, 65.0, 1.0).await;
                rst_cnt.fetch_add(1, Ordering::SeqCst);
                drop(framed);
                return;
            }

            // Remaining 125 release concurrently to backend.
            send_chat_or_command(&mut framed, proto, "release").await;
            let (backend_join, _) = stress_await_reconfig(&mut framed, proto).await;
            assert_eq!(backend_join.join_entity_id, Some(5555));
            rel_cnt.fetch_add(1, Ordering::SeqCst);
            drop(framed);
        }));
    }

    for t in tasks {
        timeout(Duration::from_secs(120), t)
            .await
            .expect("storm task hung")
            .expect("storm task panicked");
    }

    assert_eq!(rst_count.load(Ordering::SeqCst), 125);
    assert_eq!(release_count.load(Ordering::SeqCst), 125);
    poll_until_zero(&harness.limbo_manager, &harness.registry).await;
}

fn build_large_schem_v2_gz() -> Vec<u8> {
    let (w, h, l) = (40usize, 32usize, 40usize); // 51,200 blocks
    let mut block_data = Vec::with_capacity(w * h * l);
    for y in 0..h {
        for z in 0..l {
            for x in 0..w {
                let idx = if x == 2 && y == 2 && z == 2 {
                    5 // chest
                } else if y == 0 {
                    1 // stone floor
                } else if y == 1 && (x == 0 || z == 0) {
                    2 // glass border
                } else if y == 1 && x == 5 && z == 5 {
                    3 // oak_planks
                } else if y == 1 && x == 6 && z == 6 {
                    4 // glowstone
                } else {
                    0 // air
                };
                write_varint(&mut block_data, idx);
            }
        }
    }

    let palette = vec![
        ("minecraft:air".to_string(), NbtTag::Int(0)),
        ("minecraft:stone".to_string(), NbtTag::Int(1)),
        ("minecraft:glass".to_string(), NbtTag::Int(2)),
        ("minecraft:oak_planks".to_string(), NbtTag::Int(3)),
        ("minecraft:glowstone".to_string(), NbtTag::Int(4)),
        ("minecraft:chest[facing=north]".to_string(), NbtTag::Int(5)),
    ];
    let block_entities = NbtTag::List(
        TAG_COMPOUND,
        vec![NbtTag::Compound(vec![
            ("Pos".to_string(), NbtTag::IntArray(vec![2, 2, 2])),
            (
                "Id".to_string(),
                NbtTag::String("minecraft:chest".to_string()),
            ),
            (
                "CustomName".to_string(),
                NbtTag::String("{\"text\":\"SchemV2Chest\"}".to_string()),
            ),
        ])],
    );
    let root = vec![
        ("Version".to_string(), NbtTag::Int(2)),
        ("Width".to_string(), NbtTag::Short(w as i16)),
        ("Height".to_string(), NbtTag::Short(h as i16)),
        ("Length".to_string(), NbtTag::Short(l as i16)),
        ("Palette".to_string(), NbtTag::Compound(palette)),
        ("BlockData".to_string(), NbtTag::ByteArray(block_data)),
        ("BlockEntities".to_string(), block_entities),
    ];
    encode_nbt_compound(&root, true)
}

fn build_large_schem_v3_gz() -> Vec<u8> {
    let (w, h, l) = (40usize, 32usize, 40usize); // 51,200 blocks
    let mut data = Vec::with_capacity(w * h * l);
    for y in 0..h {
        for z in 0..l {
            for x in 0..w {
                let idx = if x == 3 && y == 3 && z == 3 {
                    4
                } else if y == 0 {
                    1
                } else if y == 1 && (x + z) % 7 == 0 {
                    2
                } else if y == 2 && x == 10 && z == 10 {
                    3
                } else {
                    0
                };
                write_varint(&mut data, idx);
            }
        }
    }

    let palette = vec![
        ("minecraft:air".to_string(), NbtTag::Int(0)),
        ("minecraft:stone".to_string(), NbtTag::Int(1)),
        ("minecraft:glowstone".to_string(), NbtTag::Int(2)),
        (
            "minecraft:oak_stairs[facing=south,half=bottom]".to_string(),
            NbtTag::Int(3),
        ),
        ("minecraft:oak_sign[rotation=0]".to_string(), NbtTag::Int(4)),
    ];
    let block_entities = NbtTag::List(
        TAG_COMPOUND,
        vec![NbtTag::Compound(vec![
            ("Pos".to_string(), NbtTag::IntArray(vec![3, 3, 3])),
            (
                "Id".to_string(),
                NbtTag::String("minecraft:sign".to_string()),
            ),
            (
                "Data".to_string(),
                NbtTag::Compound(vec![(
                    "id".to_string(),
                    NbtTag::String("minecraft:sign".to_string()),
                )]),
            ),
        ])],
    );
    let blocks = vec![
        ("Palette".to_string(), NbtTag::Compound(palette)),
        ("Data".to_string(), NbtTag::ByteArray(data)),
        ("BlockEntities".to_string(), block_entities),
    ];
    let schematic = vec![
        ("Version".to_string(), NbtTag::Int(3)),
        ("Width".to_string(), NbtTag::Short(w as i16)),
        ("Height".to_string(), NbtTag::Short(h as i16)),
        ("Length".to_string(), NbtTag::Short(l as i16)),
        ("Blocks".to_string(), NbtTag::Compound(blocks)),
    ];
    encode_nbt_compound(
        &[("Schematic".to_string(), NbtTag::Compound(schematic))],
        true,
    )
}

fn build_large_structure_nbt_gz() -> Vec<u8> {
    let palette = NbtTag::List(
        TAG_COMPOUND,
        vec![
            NbtTag::Compound(vec![(
                "Name".to_string(),
                NbtTag::String("minecraft:stone".to_string()),
            )]),
            NbtTag::Compound(vec![(
                "Name".to_string(),
                NbtTag::String("minecraft:glass".to_string()),
            )]),
            NbtTag::Compound(vec![(
                "Name".to_string(),
                NbtTag::String("minecraft:glowstone".to_string()),
            )]),
            NbtTag::Compound(vec![
                (
                    "Name".to_string(),
                    NbtTag::String("minecraft:chest".to_string()),
                ),
                (
                    "Properties".to_string(),
                    NbtTag::Compound(vec![(
                        "facing".to_string(),
                        NbtTag::String("east".to_string()),
                    )]),
                ),
            ]),
        ],
    );

    let mut blocks = Vec::new();
    for x in 0..40i32 {
        for z in 0..40i32 {
            let state = if (x + z) % 10 == 0 {
                2
            } else if x == 0 || z == 0 {
                1
            } else {
                0
            };
            blocks.push(NbtTag::Compound(vec![
                (
                    "pos".to_string(),
                    NbtTag::List(
                        TAG_INT,
                        vec![NbtTag::Int(x), NbtTag::Int(0), NbtTag::Int(z)],
                    ),
                ),
                ("state".to_string(), NbtTag::Int(state)),
            ]));
        }
    }
    blocks.push(NbtTag::Compound(vec![
        (
            "pos".to_string(),
            NbtTag::List(
                TAG_INT,
                vec![NbtTag::Int(4), NbtTag::Int(2), NbtTag::Int(4)],
            ),
        ),
        ("state".to_string(), NbtTag::Int(3)),
        (
            "nbt".to_string(),
            NbtTag::Compound(vec![
                (
                    "id".to_string(),
                    NbtTag::String("minecraft:chest".to_string()),
                ),
                ("Lock".to_string(), NbtTag::String("".to_string())),
            ]),
        ),
    ]));

    let root = vec![
        (
            "size".to_string(),
            NbtTag::List(
                TAG_INT,
                vec![NbtTag::Int(40), NbtTag::Int(32), NbtTag::Int(40)],
            ),
        ),
        ("palette".to_string(), palette),
        ("blocks".to_string(), NbtTag::List(TAG_COMPOUND, blocks)),
    ];
    encode_nbt_compound(&root, true)
}

fn build_gzip_bomb_gz() -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::best());
    let zeros = vec![0u8; 1024 * 1024];
    for _ in 0..34 {
        enc.write_all(&zeros).expect("compress zeros");
    }
    enc.finish().expect("finish gzip bomb")
}

#[tokio::test]
async fn test_stage4_large_schematics_and_host_abi_abuse() {
    let _turn = heavy_test_turn().await;
    let harness = build_stress_harness(HashMap::new(), Vec::new(), false);
    let plugin_id = "abi-schem-tester";
    let sandbox_dir = harness.temp_dir.path().join("plugins").join(plugin_id);
    std::fs::create_dir_all(&sandbox_dir).expect("sandbox dir");

    let schem_v2 = build_large_schem_v2_gz();
    let schem_v3 = build_large_schem_v3_gz();
    let struct_nbt = build_large_structure_nbt_gz();
    let truncated = schem_v2[..schem_v2.len() / 2].to_vec();
    let gzip_bomb = build_gzip_bomb_gz();

    assert!(schem_v2.len() < 128 * 1024);
    assert!(schem_v3.len() < 128 * 1024);
    assert!(struct_nbt.len() < 128 * 1024);
    assert!(gzip_bomb.len() < 128 * 1024);

    std::fs::write(sandbox_dir.join("v2.schem"), &schem_v2).expect("write v2");
    std::fs::write(sandbox_dir.join("v3.schem"), &schem_v3).expect("write v3");
    std::fs::write(sandbox_dir.join("st.nbt"), &struct_nbt).expect("write nbt");
    std::fs::write(sandbox_dir.join("trunc.schem"), &truncated).expect("write trunc");
    std::fs::write(sandbox_dir.join("bomb.gz"), &gzip_bomb).expect("write bomb");

    // Memory map in WAT (4 pages = 256 KiB):
    // 0..1024    : key/string constants & report array (16 * i32 = 64 bytes at offset 768)
    // 8192..     : schematic scratch buffer (131072 bytes = 128 KiB)
    let wat_src = r#"
    (module
      (import "env" "thredox_limbo_create_world" (func $create_world (param i32 i32 i32) (result i32)))
      (import "env" "thredox_limbo_load_schematic" (func $load_schem (param i32 i32 i32 i32 i32 i32 i32) (result i32)))
      (import "env" "thredox_limbo_set_block" (func $set_block (param i32 i32 i32 i32 i32 i32) (result i32)))
      (import "env" "thredox_limbo_destroy_world" (func $destroy_world (param i32) (result i32)))
      (import "env" "thredox_limbo_spawn_player" (func $spawn_player (param i32 i32 f64 f64 f64 f32 f32 i32) (result i32)))
      (import "env" "thredox_limbo_release_to_server" (func $release_srv (param i32 i32 i32) (result i32)))
      (import "env" "thredox_limbo_teleport" (func $teleport (param i32 f64 f64 f64 f32 f32) (result i32)))
      (import "env" "thredox_limbo_send_map" (func $send_map (param i32 i32 i32 i32) (result i32)))
      (import "env" "thredox_config_read" (func $cfg_read (param i32 i32 i32 i32) (result i32)))
      (import "env" "thredox_config_write" (func $cfg_write (param i32 i32 i32 i32) (result i32)))
      (memory (export "memory") 4)

      (data (i32.const 0) "v2.schem")          ;; ptr 0, len 8
      (data (i32.const 16) "v3.schem")         ;; ptr 16, len 8
      (data (i32.const 32) "st.nbt")           ;; ptr 32, len 6
      (data (i32.const 48) "trunc.schem")      ;; ptr 48, len 11
      (data (i32.const 64) "bomb.gz")          ;; ptr 64, len 7
      (data (i32.const 80) "minecraft:stone")  ;; ptr 80, len 15
      (data (i32.const 112) "abi_report.bin")  ;; ptr 112, len 14

      (func $rec (param $idx i32) (param $val i32)
        (i32.store (i32.add (i32.const 768) (i32.mul (local.get $idx) (i32.const 4))) (local.get $val))
      )

      (func (export "on_load")
        (local $w_legacy i32)
        (local $w_v2 i32)
        (local $w_v3 i32)
        (local $w_nbt i32)
        (local $len i32)
        (local $i i32)
        (local $tmp i32)

        ;; Create 4 valid worlds: 1.16.5 (min_y=0, h=256) + 3 modern (min_y=-64, h=384)
        (local.set $w_legacy (call $create_world (i32.const 0) (i32.const 0) (i32.const 256)))
        (local.set $w_v2 (call $create_world (i32.const 0) (i32.const -64) (i32.const 384)))
        (local.set $w_v3 (call $create_world (i32.const 0) (i32.const -64) (i32.const 384)))
        (local.set $w_nbt (call $create_world (i32.const 0) (i32.const -64) (i32.const 384)))

        ;; [0..=2] valid schematic loads into w_legacy(v2), w_v2(v2), w_v3(v3), w_nbt(nbt)
        (local.set $len (call $cfg_read (i32.const 0) (i32.const 8) (i32.const 8192) (i32.const 131072)))
        (call $rec (i32.const 0) (call $load_schem (local.get $w_v2) (i32.const 0) (i32.const 8192) (local.get $len) (i32.const -20) (i32.const 64) (i32.const -20)))
        (call $rec (i32.const 1) (call $load_schem (local.get $w_legacy) (i32.const 0) (i32.const 8192) (local.get $len) (i32.const -20) (i32.const 64) (i32.const -20)))

        (local.set $len (call $cfg_read (i32.const 16) (i32.const 8) (i32.const 8192) (i32.const 131072)))
        (call $rec (i32.const 2) (call $load_schem (local.get $w_v3) (i32.const 0) (i32.const 8192) (local.get $len) (i32.const -20) (i32.const 64) (i32.const -20)))

        (local.set $len (call $cfg_read (i32.const 32) (i32.const 6) (i32.const 8192) (i32.const 131072)))
        (call $rec (i32.const 3) (call $load_schem (local.get $w_nbt) (i32.const 2) (i32.const 8192) (local.get $len) (i32.const -20) (i32.const 64) (i32.const -20)))

        ;; [4] gzip bomb -> must return < 0
        (local.set $len (call $cfg_read (i32.const 64) (i32.const 7) (i32.const 8192) (i32.const 131072)))
        (call $rec (i32.const 4) (call $load_schem (local.get $w_v2) (i32.const 0) (i32.const 8192) (local.get $len) (i32.const 0) (i32.const 64) (i32.const 0)))

        ;; [5] truncated schematic -> must return < 0
        (local.set $len (call $cfg_read (i32.const 48) (i32.const 11) (i32.const 8192) (i32.const 131072)))
        (call $rec (i32.const 5) (call $load_schem (local.get $w_v2) (i32.const 0) (i32.const 8192) (local.get $len) (i32.const 0) (i32.const 64) (i32.const 0)))

        ;; [6..=9] invalid world_id (-1, 999999)
        (call $rec (i32.const 6) (call $load_schem (i32.const 999999) (i32.const 0) (i32.const 8192) (local.get $len) (i32.const 0) (i32.const 64) (i32.const 0)))
        (call $rec (i32.const 7) (call $set_block (i32.const -1) (i32.const 0) (i32.const 64) (i32.const 0) (i32.const 80) (i32.const 15)))
        (call $rec (i32.const 8) (call $destroy_world (i32.const 999999)))
        (call $rec (i32.const 9) (call $spawn_player (i32.const 0) (i32.const -1) (f64.const 0.0) (f64.const 64.0) (f64.const 0.0) (f32.const 0.0) (f32.const 0.0) (i32.const 0)))

        ;; [10..=15] negative / overflowing guest pointers & lengths across all limbo calls
        (call $rec (i32.const 10) (call $load_schem (local.get $w_v2) (i32.const 0) (i32.const -1) (i32.const 10) (i32.const 0) (i32.const 64) (i32.const 0)))
        (call $rec (i32.const 11) (call $set_block (local.get $w_v2) (i32.const 0) (i32.const 64) (i32.const 0) (i32.const 2147483640) (i32.const 20)))
        (call $rec (i32.const 12) (call $spawn_player (i32.const -16) (local.get $w_v2) (f64.const 0.0) (f64.const 64.0) (f64.const 0.0) (f32.const 0.0) (f32.const 0.0) (i32.const 0)))
        (call $rec (i32.const 13) (call $release_srv (i32.const 0) (i32.const 0) (i32.const -5)))
        (call $rec (i32.const 14) (call $teleport (i32.const 2147483640) (f64.const 0.0) (f64.const 64.0) (f64.const 0.0) (f32.const 0.0) (f32.const 0.0)))
        (call $rec (i32.const 15) (call $send_map (i32.const 0) (i32.const 36) (i32.const -1) (i32.const 2147483647)))

        ;; [16] create_world quota exceeded (> MAX_LIMBO_WORLDS=64), then clean up temporary worlds
        (local.set $i (i32.const 0))
        (loop $fill
          (local.set $tmp (call $create_world (i32.const 0) (i32.const -64) (i32.const 384)))
          (if (i32.lt_s (local.get $tmp) (i32.const 0))
            (then
              (call $rec (i32.const 16) (local.get $tmp))
            )
            (else
              (local.set $i (i32.add (local.get $i) (i32.const 1)))
              (br_if $fill (i32.lt_s (local.get $i) (i32.const 80)))
            )
          )
        )
        ;; Destroy the temporary worlds created above ID w_nbt
        (local.set $tmp (i32.add (local.get $w_nbt) (i32.const 1)))
        (loop $clean
          (drop (call $destroy_world (local.get $tmp)))
          (local.set $tmp (i32.add (local.get $tmp) (i32.const 1)))
          (br_if $clean (i32.lt_s (local.get $tmp) (i32.const 90)))
        )

        ;; Save world IDs in [17..=20]
        (call $rec (i32.const 17) (local.get $w_legacy))
        (call $rec (i32.const 18) (local.get $w_v2))
        (call $rec (i32.const 19) (local.get $w_v3))
        (call $rec (i32.const 20) (local.get $w_nbt))

        (drop (call $cfg_write (i32.const 112) (i32.const 14) (i32.const 768) (i32.const 84)))
      )
    )
    "#;

    let wasm_bytes = wat::parse_str(wat_src).expect("parse WAT");
    let plugin = LoadedWasmPlugin::from_bytes_with_plugins_dir(
        plugin_id,
        "1.0.0",
        None,
        &wasm_bytes,
        harness.temp_dir.path().join("plugins"),
    )
    .expect("load WAT plugin");
    harness.wasm_manager.add_plugin(plugin);

    let report_bytes = std::fs::read(sandbox_dir.join("abi_report.bin")).expect("read abi_report");
    assert_eq!(report_bytes.len(), 84);
    let results: Vec<i32> = report_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| i32::from_le_bytes(*c))
        .collect();

    assert_eq!(results[0], 1, "schem v2 load must succeed");
    assert_eq!(results[1], 1, "schem v2 legacy world load must succeed");
    assert_eq!(results[2], 1, "schem v3 load must succeed");
    assert_eq!(results[3], 1, "vanilla structure nbt load must succeed");
    for (idx, val) in results[4..=16].iter().enumerate() {
        assert!(
            *val < 0,
            "Host ABI abuse check idx={} expected < 0, got {}",
            idx + 4,
            val
        );
    }

    let (w_legacy, w_v2, w_v3, w_nbt) = (results[17], results[18], results[19], results[20]);
    for (wid, expected_block, expected_pos) in [
        (w_v2, "minecraft:chest[facing=north]", (-18, 66, -18)),
        (w_v3, "minecraft:oak_sign[rotation=0]", (-17, 67, -17)),
        (w_nbt, "minecraft:chest[facing=east]", (-16, 66, -16)),
    ] {
        let world = harness
            .limbo_manager
            .worlds()
            .get_world(wid)
            .expect("world exists");
        let got = world
            .get_block(expected_pos.0, expected_pos.1, expected_pos.2)
            .expect("get_block");
        assert_eq!(got, VirtualBlock::from_blockstate_str(expected_block));
        let be_count: usize = world
            .snapshot_all_chunks()
            .expect("snapshots")
            .iter()
            .map(|s| s.block_entities().len())
            .sum();
        assert!(be_count >= 1, "world {wid} must retain BlockEntity");
    }

    // Verify 1.16.5 (754), 1.20.4 (765), and 26.3 (777) clients stream these large schematic worlds cleanly.
    struct FixedWorldHook {
        target: Mutex<i32>,
    }
    impl mc_proxy_core::LimboHookHandler for FixedWorldHook {
        fn on_login_limbo_register(&self, _u: Uuid, _n: &str) -> i32 {
            *self.target.lock().unwrap_or_else(|e| e.into_inner())
        }
        fn on_limbo_spawn(&self, _u: Uuid, _w: i32) {}
        fn on_limbo_chat(&self, _u: Uuid, _m: &str) {}
        fn on_limbo_move(&self, _u: Uuid, _x: f64, _y: f64, _z: f64, _yw: f32, _p: f32, _g: bool) {}
        fn on_limbo_disconnect(&self, _u: Uuid) {}
    }

    let hook = Arc::new(FixedWorldHook {
        target: Mutex::new(w_legacy),
    });
    harness.limbo_manager.add_hook(hook.clone());
    let proxy_addr = start_stress_proxy_listener(harness.handler.clone()).await;

    for (proto, wid, name) in [
        (754, w_legacy, "Schem1165"),
        (765, w_v2, "Schem1204"),
        (777, w_v3, "Schem263"),
    ] {
        *hook.target.lock().unwrap_or_else(|e| e.into_inner()) = wid;
        let (mut client, uuid) = stress_connect_client(proxy_addr, proto, name).await;
        if proto >= 764 {
            stress_finish_config(&mut client, proto).await;
        }
        let (spawn, chunk_bytes) = stress_read_play_spawn(&mut client, proto).await;
        assert!(spawn.saw_sync_pos, "proto {proto} must receive SyncPos");
        assert!(
            spawn.chunk_packets >= 25 && chunk_bytes > 8192,
            "proto {proto} streamed {} chunks ({} bytes)",
            spawn.chunk_packets,
            chunk_bytes
        );

        let handle = harness.limbo_manager.session(&uuid).expect("handle");
        assert!(handle.send_map(36, &vec![42u8; 128 * 128 * 3]));
        let set_slot_id = PacketRegistry::clientbound_set_slot(proto);
        let mut saw_map = false;
        for _ in 0..8 {
            if let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(500), client.next()).await {
                if pkt.id() == set_slot_id {
                    saw_map = true;
                    break;
                }
            }
        }
        assert!(saw_map, "proto {proto} must receive FilledMap in Limbo");
        drop(client);
    }

    poll_until_zero(&harness.limbo_manager, &harness.registry).await;

    // Concurrent multi-thread world quota race check on isolated LimboWorldRegistry.
    let race_reg = Arc::new(LimboWorldRegistry::new());
    let mut threads = Vec::new();
    for _ in 0..8 {
        let reg = race_reg.clone();
        threads.push(std::thread::spawn(move || {
            for _ in 0..20 {
                let _ = reg.create_world(Dimension::Overworld, -64, 384, Some("race"));
            }
        }));
    }
    for th in threads {
        th.join().expect("join quota thread");
    }
    assert_eq!(race_reg.world_count(), MAX_LIMBO_WORLDS);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_stage4_20x_uninterrupted_ping_pong_switches() {
    let _turn = heavy_test_turn().await;
    for proto in [765, 777] {
        let (b1_addr, _, _b1) =
            spawn_multi_mock_backend(proto, 1001, Dimension::Overworld, true).await;
        let (b2_addr, _, _b2) =
            spawn_multi_mock_backend(proto, 2002, Dimension::Nether, true).await;

        let mut servers = HashMap::new();
        servers.insert("lobby1".into(), ServerConfig::new(b1_addr.to_string()));
        servers.insert("lobby2".into(), ServerConfig::new(b2_addr.to_string()));
        let harness = build_stress_harness(servers, vec!["lobby1".into()], false);

        let w_end = harness
            .limbo_manager
            .worlds()
            .create_world(Dimension::TheEnd, 0, 256, None)
            .expect("limbo end");
        let w_over = harness
            .limbo_manager
            .worlds()
            .create_world(Dimension::Overworld, -64, 384, None)
            .expect("limbo over");

        let proxy_addr = start_stress_proxy_listener(harness.handler.clone()).await;
        let name = format!("PingPong_{proto}");
        let (mut client, uuid) = stress_connect_client(proxy_addr, proto, &name).await;
        stress_finish_config(&mut client, proto).await;

        let (initial, _) = stress_read_play_spawn(&mut client, proto).await;
        assert_eq!(initial.join_entity_id, Some(1001));

        for round in 0..20usize {
            let limbo_wid = if round % 2 == 0 { w_end } else { w_over };
            assert!(harness.limbo_manager.spawn_player(
                Some(&harness.registry),
                uuid,
                limbo_wid,
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0),
                GameMode::Adventure,
            ));

            let (limbo_join, cleanups) = stress_await_reconfig(&mut client, proto).await;
            assert_eq!(limbo_join.join_entity_id, Some(1));
            assert!(
                cleanups.bossbar_removes >= 1
                    && cleanups.scoreboard_removes >= 1
                    && cleanups.player_removes >= 1,
                "round {round} proto {proto} missing cleanup packets: bb={} sb={} tab={}",
                cleanups.bossbar_removes,
                cleanups.scoreboard_removes,
                cleanups.player_removes
            );
            assert_eq!(harness.limbo_manager.active_session_count(), 1);

            let (target_srv, expected_eid) = if round % 2 == 0 {
                ("lobby2", 2002)
            } else {
                ("lobby1", 1001)
            };
            let handle = harness.limbo_manager.session(&uuid).expect("handle");
            assert!(handle.release_to_server(Some(target_srv.to_string())));

            let (back_join, _) = stress_await_reconfig(&mut client, proto).await;
            assert_eq!(back_join.join_entity_id, Some(expected_eid));
            assert_eq!(harness.limbo_manager.active_session_count(), 0);
            assert_eq!(
                harness
                    .registry
                    .get_by_uuid(&uuid)
                    .map(|p| p.current_server),
                Some(target_srv.to_string())
            );
        }

        drop(client);
        poll_until_zero(&harness.limbo_manager, &harness.registry).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_stage4_malicious_packet_and_spoof_bombardment() {
    let _turn = heavy_test_turn().await;
    let proto = 765;
    let (backend_addr, stats, _backend) =
        spawn_multi_mock_backend(proto, 3030, Dimension::Overworld, false).await;

    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new(backend_addr.to_string()));
    let harness = build_stress_harness(servers, vec!["lobby".into()], true);
    let proxy_addr = start_stress_proxy_listener(harness.handler.clone()).await;

    let (mut legit, _uuid) = stress_connect_client(proxy_addr, proto, "LegitSurvivor").await;
    stress_finish_config(&mut legit, proto).await;
    let (spawn, _) = stress_read_play_spawn(&mut legit, proto).await;
    assert_eq!(spawn.join_entity_id, Some(3030));

    // Attacker A: authenticates cleanly then spams bungeecord:main spoofs, commands & tab-complete.
    let (mut spoofer, _) = stress_connect_client(proxy_addr, proto, "SpoofSpammer").await;
    stress_finish_config(&mut spoofer, proto).await;
    let _ = stress_read_play_spawn(&mut spoofer, proto).await;

    let sb_pm_id = PacketRegistry::serverbound_plugin_message(proto);
    for ch in ["bungeecord:main", "BungeeCord", "BUNGEECORD:MAIN"] {
        let mut buf = BytesMut::new();
        write_string(&mut buf, ch);
        buf.put_slice(b"\x00\x07Forward\x00\x03ALL\x00\x05Hack!");
        spoofer
            .send(RawPacket::new(sb_pm_id, buf.freeze()))
            .await
            .expect("send spoof");
    }
    let tc_id = PacketRegistry::serverbound_tab_complete_request(proto);
    for i in 0..80 {
        let mut tc = BytesMut::new();
        write_varint(&mut tc, i);
        write_string(&mut tc, "/ser");
        let _ = spoofer.send(RawPacket::new(tc_id, tc.freeze())).await;
        send_chat_or_command(&mut spoofer, proto, "/nonexistent_spam_cmd").await;
    }

    // Bombard proxy listener concurrently with raw corrupt framing attacks.
    let mut attack_tasks = Vec::new();
    for attack_id in 0..64usize {
        attack_tasks.push(tokio::spawn(async move {
            let Ok(mut sock) = TcpStream::connect(proxy_addr).await else {
                return;
            };
            match attack_id % 4 {
                0 => {
                    // Fake VarInt length 0x7FFFFFFF followed by junk
                    let _ = sock
                        .write_all(&[0xFF, 0xFF, 0xFF, 0xFF, 0x07, 0x00, 0xDE, 0xAD])
                        .await;
                }
                1 => {
                    // Valid handshake then oversized string length VarInt (0x1FFFFFFF)
                    let hs = HandshakePacket {
                        protocol_version: proto,
                        server_address: "localhost".into(),
                        server_port: proxy_addr.port(),
                        next_state: NextState::Login,
                    };
                    let mut framed = Framed::new(sock, MinecraftCodec::new());
                    let _ = framed
                        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
                        .await;
                    let bad_login = [0xFF, 0xFF, 0xFF, 0xFF, 0x01, b'A', b'B', b'C'];
                    let _ = framed
                        .send(RawPacket::new(
                            LoginStartPacket::PACKET_ID,
                            Bytes::copy_from_slice(&bad_login),
                        ))
                        .await;
                    return;
                }
                2 => {
                    // Corrupt zlib compressed frame sent after enabling compression handshake
                    let hs = HandshakePacket {
                        protocol_version: proto,
                        server_address: "localhost".into(),
                        server_port: proxy_addr.port(),
                        next_state: NextState::Login,
                    };
                    let mut framed = Framed::new(sock, MinecraftCodec::new());
                    let _ = framed
                        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
                        .await;
                    let login = LoginStartPacket {
                        username: format!("ZlibBad_{attack_id}"),
                        player_uuid: Some(offline_player_uuid("ZlibBad")),
                        player_key: None,
                    };
                    let _ = framed
                        .send(RawPacket::new(LoginStartPacket::PACKET_ID, login.encode()))
                        .await;
                    while let Ok(Some(Ok(p))) = timeout(Duration::from_secs(3), framed.next()).await
                    {
                        if p.id() == SetCompressionPacket::PACKET_ID {
                            let mut stream = framed.into_inner();
                            // Write garbage compressed frame: packet_len=6, data_len=500, corrupted zlib bytes
                            let _ = stream
                                .write_all(&[0x06, 0xF4, 0x03, 0x78, 0x9C, 0xFF, 0x00])
                                .await;
                            let mut sink = [0u8; 64];
                            let _ =
                                timeout(Duration::from_millis(250), stream.read(&mut sink)).await;
                            return;
                        }
                    }
                    return;
                }
                _ => {
                    // Wrong-state packet (Play Chat/KeepAlive ID immediately after Handshake NextState=Login)
                    let hs = HandshakePacket {
                        protocol_version: proto,
                        server_address: "localhost".into(),
                        server_port: proxy_addr.port(),
                        next_state: NextState::Login,
                    };
                    let mut framed = Framed::new(sock, MinecraftCodec::new());
                    let _ = framed
                        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
                        .await;
                    let wrong_state_pkt =
                        RawPacket::new(0x06, Bytes::from_static(&[0x04, b'/', b'o', b'p']));
                    let _ = framed.send(wrong_state_pkt).await;
                    return;
                }
            }
            let mut drain = [0u8; 64];
            let _ = timeout(Duration::from_millis(250), sock.read(&mut drain)).await;
        }));
    }

    for t in attack_tasks {
        timeout(Duration::from_secs(15), t)
            .await
            .expect("attack task timeout")
            .expect("attack task panic");
    }

    tokio::time::sleep(Duration::from_millis(250)).await;

    // Verify backend received ZERO spoofed BungeeCord plugin messages.
    let forwarded_channels = stats
        .recorded_plugin_channels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let forbidden: HashSet<&str> = ["bungeecord:main", "bungeecord", "BungeeCord"].into();
    for ch in &forwarded_channels {
        assert!(
            !forbidden.contains(ch.as_str()) && !ch.eq_ignore_ascii_case("bungeecord:main"),
            "spoofed channel {ch} must never reach backend"
        );
    }

    // Verify LegitSurvivor is completely unharmed and continues exchanging keepalives.
    let ka_cb = PacketRegistry::clientbound_keepalive(proto);
    let mut ka_seen = false;
    for _ in 0..32 {
        if let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(2), legit.next()).await {
            if pkt.id() == ka_cb {
                send_keepalive_ack(&mut legit, proto, pkt.payload()).await;
                ka_seen = true;
                break;
            }
        }
    }
    assert!(ka_seen, "LegitSurvivor must stay alive during bombardment");

    drop(spoofer);
    drop(legit);
    poll_until_zero(&harness.limbo_manager, &harness.registry).await;
}

#[test]
fn test_player_info_update_modern_desync_and_unbounded_loops() {
    use mc_protocol::{json_to_anonymous_nbt, PacketRegistry, RawPacket};
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::track_clientbound_play_packet;

    // 1. 26.3 (777) batched multi-entry PlayerInfoUpdate with ALL 8 action bits (0xFF):
    //    AddPlayer(0x01) + InitChat(0x02) + GameMode(0x04) + Listed(0x08)
    //    + Latency(0x10) + NBT DisplayName(0x20) + ListOrder(0x40) + Hat(0x80)
    let proto_26_3 = 777;
    let pkt_id_26_3 = PacketRegistry::clientbound_player_info_update(proto_26_3);
    let remove_id_26_3 = PacketRegistry::clientbound_player_remove(proto_26_3);

    let u1 = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_0001);
    let u2 = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_0002);
    let u3 = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_0003);

    let nbt_compound = json_to_anonymous_nbt(
        &serde_json::json!({"text": "AdminTag", "color": "gold"}),
        proto_26_3,
    );
    let mut nbt_str = BytesMut::new();
    nbt_str.put_u8(mc_protocol::nbt::TAG_STRING);
    let txt = b"PlainDisplay";
    nbt_str.put_u16(txt.len() as u16);
    nbt_str.put_slice(txt);

    let mut payload = BytesMut::new();
    payload.put_u8(0xFF); // all 8 actions
    write_varint(&mut payload, 3); // 3 batched entries

    // Entry 1: properties + signed chat + latency + compound NBT display name + list_order + hat
    write_uuid(&mut payload, u1);
    write_string(&mut payload, "PlayerOne");
    write_varint(&mut payload, 1); // 1 property
    write_string(&mut payload, "textures");
    write_string(&mut payload, "abc123value");
    payload.put_u8(1); // signed
    write_string(&mut payload, "sigbytes");
    payload.put_u8(1); // 0x02 InitChat: has_sig = true
    write_uuid(&mut payload, Uuid::from_u128(0xAA));
    payload.put_i64(1_700_000_000_000);
    write_varint(&mut payload, 4);
    payload.put_slice(&[1, 2, 3, 4]);
    write_varint(&mut payload, 4);
    payload.put_slice(&[5, 6, 7, 8]);
    write_varint(&mut payload, 1); // 0x04 gamemode
    payload.put_u8(1); // 0x08 listed
    write_varint(&mut payload, 12); // 0x10 latency
    payload.put_u8(1); // 0x20 has_display_name = true
    payload.put_slice(&nbt_compound);
    write_varint(&mut payload, 5); // 0x40 list_order
    payload.put_u8(1); // 0x80 hat

    // Entry 2: unsigned chat + latency + TAG_String NBT display name
    write_uuid(&mut payload, u2);
    write_string(&mut payload, "PlayerTwo");
    write_varint(&mut payload, 0);
    payload.put_u8(0); // 0x02 InitChat: has_sig = false
    write_varint(&mut payload, 0); // 0x04 gamemode
    payload.put_u8(1); // 0x08 listed
    write_varint(&mut payload, 25); // 0x10 latency
    payload.put_u8(1); // 0x20 has_display_name = true
    payload.put_slice(&nbt_str);
    write_varint(&mut payload, 10); // 0x40 list_order
    payload.put_u8(0); // 0x80 hat

    // Entry 3: no display name
    write_uuid(&mut payload, u3);
    write_string(&mut payload, "PlayerThree");
    write_varint(&mut payload, 0);
    payload.put_u8(0);
    write_varint(&mut payload, 2);
    payload.put_u8(1);
    write_varint(&mut payload, 40); // 0x10 latency
    payload.put_u8(0); // 0x20 no display name
    write_varint(&mut payload, 0); // 0x40 list_order
    payload.put_u8(1); // 0x80 hat

    let tracker = SessionStateTracker::new();
    track_clientbound_play_packet(
        &tracker,
        &RawPacket::new(pkt_id_26_3, payload.freeze()),
        proto_26_3,
    );
    {
        let guard = tracker
            .tracked_players
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert_eq!(guard.len(), 3, "all 3 batched 26.3 players must be tracked");
        assert!(guard.contains(&u1));
        assert!(guard.contains(&u2));
        assert!(guard.contains(&u3));
    }

    let mut rem_payload = BytesMut::new();
    write_varint(&mut rem_payload, 1);
    write_uuid(&mut rem_payload, u2);
    track_clientbound_play_packet(
        &tracker,
        &RawPacket::new(remove_id_26_3, rem_payload.freeze()),
        proto_26_3,
    );
    {
        let guard = tracker
            .tracked_players
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert_eq!(guard.len(), 2);
        assert!(!guard.contains(&u2));
    }

    // 2. Malicious / unbounded VarInt count & prop_count must complete instantly (<100ms).
    let start = Instant::now();
    let mut evil_update = BytesMut::new();
    evil_update.put_u8(0x01);
    write_varint(&mut evil_update, i32::MAX);
    track_clientbound_play_packet(
        &tracker,
        &RawPacket::new(pkt_id_26_3, evil_update.freeze()),
        proto_26_3,
    );

    let mut evil_props = BytesMut::new();
    evil_props.put_u8(0x01);
    write_varint(&mut evil_props, 1);
    write_uuid(&mut evil_props, u1);
    write_string(&mut evil_props, "Evil");
    write_varint(&mut evil_props, i32::MAX);
    track_clientbound_play_packet(
        &tracker,
        &RawPacket::new(pkt_id_26_3, evil_props.freeze()),
        proto_26_3,
    );

    let mut evil_remove = BytesMut::new();
    write_varint(&mut evil_remove, i32::MAX);
    track_clientbound_play_packet(
        &tracker,
        &RawPacket::new(remove_id_26_3, evil_remove.freeze()),
        proto_26_3,
    );

    let mut evil_legacy = BytesMut::new();
    write_varint(&mut evil_legacy, 0);
    write_varint(&mut evil_legacy, i32::MAX);
    track_clientbound_play_packet(
        &tracker,
        &RawPacket::new(
            PacketRegistry::clientbound_player_remove(754),
            evil_legacy.freeze(),
        ),
        754,
    );
    assert!(
        start.elapsed() < Duration::from_millis(100),
        "adversarial PlayerInfo tracking must be O(payload) without spinning"
    );
}

#[tokio::test]
async fn test_1_19_3_and_26_3_player_info_update_bitmask_4_players_and_switch_cleanup() {
    use mc_protocol::{
        json_to_anonymous_nbt, read_uuid, read_varint, PacketRegistry, ProtocolError, RawPacket,
    };
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::track_clientbound_play_packet;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::sync::mpsc;

    struct VecSink(mpsc::UnboundedSender<RawPacket>);
    impl futures_util::Sink<RawPacket> for VecSink {
        type Error = ProtocolError;
        fn poll_ready(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
        fn start_send(self: Pin<&mut Self>, item: RawPacket) -> Result<(), Self::Error> {
            self.0
                .send(item)
                .map_err(|_| ProtocolError::Custom("sink closed".into()))
        }
        fn poll_flush(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
        fn poll_close(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    let uuids = [
        Uuid::from_u128(0xAA01),
        Uuid::from_u128(0xAA02),
        Uuid::from_u128(0xAA03),
        Uuid::from_u128(0xAA04),
    ];

    for proto in [761, 777] {
        let tracker = SessionStateTracker::new();
        let actions: u8 = if proto >= 770 {
            // AddPlayer(0x01) | GameMode(0x04) | Listed(0x08) | Latency(0x10)
            // | DisplayName(0x20) | ListOrder(0x40) | Hat(0x80)
            0x01 | 0x04 | 0x08 | 0x10 | 0x20 | 0x40 | 0x80
        } else {
            // 1.19.3 (761): AddPlayer(0x01) | GameMode(0x04) | Listed(0x08) | Latency(0x10) | DisplayName(0x20)
            0x01 | 0x04 | 0x08 | 0x10 | 0x20
        };

        let mut payload = BytesMut::new();
        payload.put_u8(actions);
        write_varint(&mut payload, 4);

        for (idx, u) in uuids.iter().enumerate() {
            write_uuid(&mut payload, *u);
            write_string(&mut payload, &format!("TabP{idx}"));
            write_varint(&mut payload, 0); // 0 properties
            write_varint(&mut payload, 0); // gamemode 0
            payload.put_u8(1); // listed = true
            write_varint(&mut payload, 42); // 0x10 UPDATE_LATENCY = 42 (>= 1 to trigger old bitmask inversion bug!)
            if idx % 2 == 0 {
                payload.put_u8(1); // 0x20 UPDATE_DISPLAY_NAME: present
                let comp_json = serde_json::json!({ "text": format!("Display{idx}") });
                if proto >= 765 {
                    payload.put_slice(&json_to_anonymous_nbt(&comp_json, proto));
                } else {
                    write_string(&mut payload, &comp_json.to_string());
                }
            } else {
                payload.put_u8(0); // 0x20 UPDATE_DISPLAY_NAME: absent
            }
            if proto >= 768 {
                write_varint(&mut payload, idx as i32); // 0x40 UPDATE_LIST_ORDER
            }
            if proto >= 769 {
                payload.put_u8(1); // 0x80 UPDATE_HAT
            }
        }

        let pkt_id = PacketRegistry::clientbound_player_info_update(proto);
        track_clientbound_play_packet(&tracker, &RawPacket::new(pkt_id, payload.freeze()), proto);

        {
            let guard = tracker
                .tracked_players
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                guard.len(),
                4,
                "All 4 batched players must be tracked for proto {proto}"
            );
            for u in &uuids {
                assert!(guard.contains(u), "Missing UUID {u} for proto {proto}");
            }
        }

        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut sink = VecSink(tx);
        tracker
            .cleanup_tablist(&mut sink, proto, uuids[0])
            .await
            .expect("cleanup_tablist");

        let remove_pkt = rx
            .try_recv()
            .expect("PlayerInfoRemove packet must be emitted");
        assert_eq!(
            remove_pkt.id(),
            PacketRegistry::clientbound_player_remove(proto)
        );
        let mut rem_slice = &remove_pkt.payload()[..];
        let rem_count = read_varint(&mut rem_slice).expect("remove count");
        assert_eq!(rem_count, 4);
        let mut removed = Vec::new();
        for _ in 0..rem_count {
            removed.push(read_uuid(&mut rem_slice).expect("remove uuid"));
        }
        assert!(rem_slice.is_empty());
        for u in &uuids {
            assert!(
                removed.contains(u),
                "PlayerInfoRemove on switch must include {u} for proto {proto}"
            );
        }
        assert!(tracker
            .tracked_players
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty());
    }
}

#[test]
fn test_malicious_varint_count_allocations_and_nbt_tag_end_list_bounded() {
    use mc_protocol::nbt::TAG_LIST;
    use mc_protocol::{
        inject_proxy_commands_into_declare_commands_versioned, parse_command_graph,
        parse_nbt_compound, skip_nbt_payload, ProxyCommandTree, SelectKnownPacksPacket,
        ServerLinksPacket,
    };
    use mc_proxy_core::create_respawn_from_join_game;

    let start = Instant::now();

    // ServerLinksPacket / SelectKnownPacksPacket unbounded count
    let mut bad_links = BytesMut::new();
    write_varint(&mut bad_links, i32::MAX);
    assert!(ServerLinksPacket::decode(bad_links.freeze()).is_err());

    let mut bad_neg_links = BytesMut::new();
    write_varint(&mut bad_neg_links, -1);
    assert!(ServerLinksPacket::decode(bad_neg_links.freeze()).is_err());

    let mut bad_packs = BytesMut::new();
    write_varint(&mut bad_packs, i32::MAX);
    assert!(SelectKnownPacksPacket::decode(bad_packs.freeze()).is_err());

    // TAG_LIST(TAG_END, i32::MAX) zero-byte spin attack
    let mut bad_list = Vec::new();
    bad_list.push(0x00u8); // TAG_END element type
    bad_list.extend_from_slice(&i32::MAX.to_be_bytes());
    let mut slice = bad_list.as_slice();
    assert!(skip_nbt_payload(&mut slice, TAG_LIST).is_err());

    let mut bad_compound = vec![TAG_COMPOUND, TAG_LIST, 0x00, 0x01, b'x', 0x00];
    bad_compound.extend_from_slice(&i32::MAX.to_be_bytes());
    bad_compound.push(0x00);
    assert!(parse_nbt_compound(&bad_compound).is_err());

    // Deeply nested TAG_COMPOUND must cleanly error without stack overflow
    let mut deep_nbt = vec![TAG_COMPOUND];
    for _ in 0..600 {
        deep_nbt.extend_from_slice(&[TAG_COMPOUND, 0x00, 0x01, b'a']);
    }
    deep_nbt.extend(std::iter::repeat_n(0x00u8, 601));
    assert!(parse_nbt_compound(&deep_nbt).is_err());

    // Brigadier count bounds
    let mut bad_cmd = BytesMut::new();
    write_varint(&mut bad_cmd, i32::MAX);
    assert!(parse_command_graph(&bad_cmd, 765).is_err());
    let mut bad_root = BytesMut::new();
    write_varint(&mut bad_root, 1);
    bad_root.put_u8(0x00);
    write_varint(&mut bad_root, i32::MAX);
    let trees = vec![ProxyCommandTree {
        name: "server",
        children: vec![],
    }];
    assert!(inject_proxy_commands_into_declare_commands_versioned(&bad_root, &trees, 765).is_ok());

    // Respawn world_count bounds
    let mut bad_join = BytesMut::new();
    bad_join.put_i32(1);
    bad_join.put_u8(0);
    write_varint(&mut bad_join, i32::MAX);
    let respawn = create_respawn_from_join_game(&bad_join, 777);
    assert!(!respawn.payload().is_empty());

    assert!(
        start.elapsed() < Duration::from_millis(100),
        "malicious decoder guards must fail fast"
    );
}

#[tokio::test]
async fn test_transfer_reject_delivers_login_disconnect_without_rst() {
    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig {
            address: "127.0.0.1:9".to_string(),
            restricted: false,
            forwarding_mode: None,
        },
    );
    let harness = build_stress_harness(servers, vec!["lobby".to_string()], false);
    let proxy_addr = start_stress_proxy_listener(harness.handler.clone()).await;

    for i in 0..20 {
        let stream = TcpStream::connect(proxy_addr).await.expect("connect proxy");
        let _ = stream.set_nodelay(true);
        let mut framed = Framed::new(stream, MinecraftCodec::new());

        let hs = HandshakePacket {
            protocol_version: 766,
            server_address: "localhost".to_string(),
            server_port: proxy_addr.port(),
            next_state: NextState::Transfer,
        };
        let login = LoginStartPacket {
            username: format!("TxReject_{i}"),
            player_uuid: Some(offline_player_uuid(&format!("TxReject_{i}"))),
            player_key: None,
        };
        // Feed both Handshake(Transfer) and LoginStart in a single flush (pipelined client behavior).
        framed
            .feed(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
            .await
            .expect("feed hs");
        framed
            .send(RawPacket::new(LoginStartPacket::PACKET_ID, login.encode()))
            .await
            .expect("send pipelined login start");

        let resp = timeout(Duration::from_secs(2), framed.next())
            .await
            .expect("disconnect response timeout")
            .expect("must not drop with RST/EOF before sending Login Disconnect")
            .expect("must decode valid Login Disconnect frame");
        assert_eq!(
            resp.id(),
            0x00,
            "attempt {i} expected Login Disconnect 0x00"
        );
    }
}

#[tokio::test]
async fn test_backend_write_failure_during_serverbound_triggers_failover() {
    let proto = 766;
    let (backup_addr, _backup_stats, backup_handle) =
        spawn_multi_mock_backend(proto, 202, Dimension::Nether, false).await;

    let primary_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind primary backend");
    let primary_addr = primary_listener.local_addr().expect("primary addr");
    let (kill_tx, mut kill_rx) = tokio::sync::watch::channel(false);

    let primary_accept = tokio::spawn(async move {
        let mut conns = Vec::new();
        loop {
            if *kill_rx.borrow() {
                break;
            }
            tokio::select! {
                _ = kill_rx.changed() => {
                    if *kill_rx.borrow() {
                        break;
                    }
                }
                res = primary_listener.accept() => {
                    let Ok((stream, _)) = res else { break; };
                    let mut conn_kill = kill_rx.clone();
                    conns.push(tokio::spawn(async move {
                        let mut framed = Framed::new(stream, MinecraftCodec::new());
                        let _hs = framed.next().await;
                        let Some(Ok(login_pkt)) = framed.next().await else {
                            return;
                        };
                        let login_start =
                            LoginStartPacket::decode_versioned(login_pkt.payload().clone(), proto)
                                .unwrap_or(LoginStartPacket {
                                    username: "Player".to_string(),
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
                            session_id: None,
                        };
                        if framed
                            .send(RawPacket::new(
                                LoginSuccessPacket::PACKET_ID,
                                success.encode_for_protocol(proto),
                            ))
                            .await
                            .is_err()
                        {
                            return;
                        }
                        let _ack = framed.next().await;
                        let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
                        if framed.send(RawPacket::new(finish_id, Bytes::new())).await.is_err() {
                            return;
                        }
                        let ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
                        while let Ok(Some(Ok(pkt))) =
                            timeout(Duration::from_secs(10), framed.next()).await
                        {
                            if pkt.id() == ack_id {
                                break;
                            }
                        }
                        let world = VirtualWorld::new(Dimension::Overworld, Location::default()).expect("world");
                        let version = WorldVersion::from_protocol(proto).expect("version");
                        let join_pkt = encode_join_game(
                            &JoinGameConfig {
                                entity_id: 101,
                                ..JoinGameConfig::default()
                            },
                            &world,
                            version,
                        )
                        .expect("encode join");
                        let _ = framed.send(join_pkt).await;
                        let sync_pkt = encode_synchronize_player_position(
                            Location::new(0.5, 64.0, 0.5, 0.0, 0.0),
                            1,
                            true,
                            false,
                            version,
                        );
                        let _ = framed.send(sync_pkt).await;

                        loop {
                            if *conn_kill.borrow() {
                                break;
                            }
                            tokio::select! {
                                _ = conn_kill.changed() => {
                                    if *conn_kill.borrow() {
                                        break;
                                    }
                                }
                                pkt = framed.next() => {
                                    if !matches!(pkt, Some(Ok(_))) {
                                        break;
                                    }
                                }
                            }
                        }
                    }));
                }
            }
        }
        drop(primary_listener);
        for c in conns {
            c.abort();
        }
    });

    let mut servers = HashMap::new();
    servers.insert(
        "primary".to_string(),
        ServerConfig {
            address: primary_addr.to_string(),
            restricted: false,
            forwarding_mode: None,
        },
    );
    servers.insert(
        "backup".to_string(),
        ServerConfig {
            address: backup_addr.to_string(),
            restricted: false,
            forwarding_mode: None,
        },
    );

    let mut forced_hosts = HashMap::new();
    forced_hosts.insert(
        "localhost".to_string(),
        ForcedHostTarget::Single("primary".to_string()),
    );
    let harness = build_stress_harness_with_routing(
        servers,
        RoutingConfig {
            try_servers: vec!["backup".to_string()],
            forced_hosts,
            fallback_enabled: true,
            ..Default::default()
        },
        false,
    );
    let proxy_addr = start_stress_proxy_listener(harness.handler.clone()).await;

    let count = 12usize;
    let ready_barrier = Arc::new(Barrier::new(count + 1));
    let killed_flag = Arc::new(AtomicBool::new(false));
    let mut handles = Vec::with_capacity(count);

    for i in 0..count {
        let barrier = ready_barrier.clone();
        let killed = killed_flag.clone();
        handles.push(tokio::spawn(async move {
            let (mut framed, _) =
                stress_connect_client(proxy_addr, proto, &format!("FailBot_{i}")).await;
            stress_finish_config(&mut framed, proto).await;
            let (spawn, _) = stress_read_play_spawn(&mut framed, proto).await;
            assert_eq!(spawn.join_entity_id, Some(101));

            if timeout(Duration::from_secs(15), barrier.wait())
                .await
                .is_err()
            {
                panic!("client {i} timed out at ready_barrier");
            }
            while !killed.load(Ordering::Acquire) {
                let _ = framed.flush().await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // Blast serverbound Play packets (moves + passthrough command) right as primary drops
            // so serverbound send_backend_or_disconnect is exercised and must still failover cleanly.
            for step in 0..20 {
                send_move_pos_rot(&mut framed, proto, step as f64, 64.0, 0.5).await;
                if step == 5 {
                    send_chat_or_command(&mut framed, proto, "/pingcheck").await;
                }
            }

            let (backup_spawn, _) = stress_await_reconfig(&mut framed, proto).await;
            assert_eq!(
                backup_spawn.join_entity_id,
                Some(202),
                "client {i} must seamlessly failover to backup (entity 202)"
            );
        }));
    }

    timeout(Duration::from_secs(15), ready_barrier.wait())
        .await
        .expect("coordinator timed out at ready_barrier");
    let _ = kill_tx.send(true);
    killed_flag.store(true, Ordering::Release);
    timeout(Duration::from_secs(10), primary_accept)
        .await
        .expect("primary_accept timed out")
        .expect("primary_accept panicked");

    for h in handles {
        timeout(Duration::from_secs(20), h)
            .await
            .expect("failover client task timed out")
            .expect("failover client task panicked");
    }

    poll_until_zero(&harness.limbo_manager, &harness.registry).await;
    backup_handle.abort();
}
