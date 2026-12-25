use arc_swap::ArcSwap;
use bytes::{BufMut, Bytes, BytesMut};
use futures_util::{SinkExt, StreamExt};
use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
use mc_limbo::{
    encode_join_game, encode_synchronize_player_position, Dimension, JoinGameConfig, Location,
    VirtualWorld, WorldVersion,
};
use mc_protocol::{
    offline_player_uuid, write_string, write_varint, HandshakePacket, LoginStartPacket,
    LoginSuccessPacket, MinecraftCodec, NextState, PacketRegistry, RawPacket, RsaKeyManager,
    SetCompressionPacket,
};
use mc_proxy_core::event::EventBus;
use mc_proxy_core::limbo::LimboManager;
use mc_proxy_core::mojang::MojangClient;
use mc_proxy_core::plugin::PluginManager;
use mc_proxy_core::router::Router;
use mc_proxy_core::scheduler::Scheduler;
use mc_proxy_core::session::SessionHandler;
use mc_proxy_core::wasm_plugin::WasmPluginManager;
use mc_proxy_core::SessionRegistry;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use uuid::Uuid;

pub struct ProxyHarness {
    pub handler: Arc<SessionHandler>,
    pub registry: Arc<SessionRegistry>,
    pub wasm_manager: Arc<WasmPluginManager>,
    pub limbo_manager: Arc<LimboManager>,
    pub _temp_dir: tempfile::TempDir,
}

pub fn build_proxy_harness(
    servers: HashMap<String, ServerConfig>,
    try_servers: Vec<String>,
    read_timeout_secs: u64,
) -> ProxyHarness {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let plugins_dir = temp_dir.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).expect("create plugins dir");

    let mut cfg_val = ProxyConfig {
        servers,
        routing: RoutingConfig {
            try_servers,
            fallback_enabled: false,
            ..Default::default()
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            secret: "test-secret".to_string(),
            secret_file: None,
        },
        online_mode: false,
        ..Default::default()
    };
    cfg_val.security.read_timeout_secs = read_timeout_secs;
    cfg_val.security.connection_timeout_secs = 5;
    cfg_val.security.login_timeout_secs = 5;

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

    ProxyHarness {
        handler,
        registry,
        wasm_manager,
        limbo_manager,
        _temp_dir: temp_dir,
    }
}

pub async fn start_proxy_listener(handler: Arc<SessionHandler>) -> SocketAddr {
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

pub async fn spawn_mock_backend(proto: i32, entity_id: i32) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind backend");
    let addr = listener.local_addr().expect("backend addr");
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

        let world = VirtualWorld::new(Dimension::Overworld, Location::default()).expect("world");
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
        let sync_pkt = encode_synchronize_player_position(
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0),
            1,
            true,
            false,
            version,
        );
        let _ = framed.send(sync_pkt).await;
        while let Some(Ok(_)) = framed.next().await {}
    });
    (addr, task)
}

pub async fn connect_mock_client(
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
        let pkt = timeout(Duration::from_secs(3), framed.next())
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

pub async fn finish_mock_config(framed: &mut Framed<TcpStream, MinecraftCodec>, proto: i32) {
    let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
    let mut saw_finish = false;
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(3), framed.next()).await {
        if pkt.id() == finish_id {
            saw_finish = true;
            break;
        }
    }
    assert!(saw_finish, "client did not receive FinishConfiguration");
    let ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
    framed
        .send(RawPacket::new(ack_id, Bytes::new()))
        .await
        .expect("send FinishConfigurationAck");
}

pub async fn await_reconfig_and_enter_play(
    framed: &mut Framed<TcpStream, MinecraftCodec>,
    proto: i32,
) -> PlaySpawnSummary {
    let start_cfg_id = PacketRegistry::clientbound_start_configuration(proto).expect("start cfg");
    let ack_cfg_id =
        PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack cfg");
    let mut saw_start = false;
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(3), framed.next()).await {
        if pkt.id() == start_cfg_id {
            saw_start = true;
            break;
        }
    }
    assert!(saw_start, "client must receive StartConfiguration");
    framed
        .send(RawPacket::new(ack_cfg_id, Bytes::new()))
        .await
        .expect("send config ack");
    finish_mock_config(framed, proto).await;
    read_play_spawn_summary(framed, proto).await
}

#[derive(Default)]
pub struct PlaySpawnSummary {
    pub join_entity_id: Option<i32>,
    pub chunk_packets: usize,
    pub saw_sync_pos: bool,
}

pub async fn read_play_spawn_summary(
    framed: &mut Framed<TcpStream, MinecraftCodec>,
    proto: i32,
) -> PlaySpawnSummary {
    let join_id = PacketRegistry::clientbound_game_join(proto);
    let chunk_id = PacketRegistry::clientbound_chunk_data(proto);
    let sync_id = PacketRegistry::clientbound_synchronize_player_position(proto);
    let mut summary = PlaySpawnSummary::default();
    let mut seen_ids = Vec::new();

    for _ in 0..128 {
        let pkt = match timeout(Duration::from_secs(3), framed.next()).await {
            Ok(Some(Ok(pkt))) => pkt,
            Ok(Some(Err(e))) => panic!("play spawn decode err after {seen_ids:?}: {e}"),
            Ok(None) => panic!("play spawn EOF after {seen_ids:?}"),
            Err(_) => panic!("play spawn timeout (sync_id={sync_id}) after {seen_ids:?}"),
        };
        seen_ids.push(pkt.id());
        if pkt.id() == join_id && pkt.payload().len() >= 4 {
            let p = pkt.payload();
            summary.join_entity_id = Some(i32::from_be_bytes([p[0], p[1], p[2], p[3]]));
        } else if pkt.id() == chunk_id {
            summary.chunk_packets += 1;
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
    summary
}

pub async fn send_keepalive_ack(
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

pub async fn send_move_pos_rot(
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

pub async fn send_chat_or_command(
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
