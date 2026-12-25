mod common;

use arc_swap::ArcSwap;
use bytes::{BufMut, BytesMut};
use futures_util::{SinkExt, StreamExt};
use mc_config::{
    ConfigurationSwitchMode, ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig,
    ServerConfig,
};
use mc_protocol::forwarding::{
    verify_modern_forwarding_data, PlayerProfile, MODERN_FORWARDING_CHANNEL,
};
use mc_protocol::{
    decode_plugin_message_payload, encode_plugin_message_payload, read_string, write_string,
    write_uuid, write_varint, ConnectionState, ConnectionType, HandshakePacket,
    LoginPluginRequestPacket, LoginPluginResponsePacket, LoginStartPacket, MinecraftCodec, ModInfo,
    NextState, PacketDirection, PacketRegistry, RawPacket, SelectKnownPacksPacket,
    FML_LEGACY_HANDSHAKE_CHANNEL, FML_LOGIN_WRAPPER_CHANNEL,
};
use mc_proxy_core::event::{EventBus, ProxyEvent};
use mc_proxy_core::mojang::MojangClient;
use mc_proxy_core::plugin::PluginManager;
use mc_proxy_core::registry::SessionRegistry;
use mc_proxy_core::router::{BackendServer, Router};
use mc_proxy_core::scheduler::Scheduler;
use mc_proxy_core::session::forge::{
    build_backend_handshake_address, run_backend_login_loop, MAX_QUEUED_LOGIN_PLUGIN_MESSAGES,
    MAX_QUEUED_LOGIN_PLUGIN_MESSAGE_BYTES,
};
use mc_proxy_core::session::status::format_local_status_json;
use mc_proxy_core::session::{BackendLoginParams, BackendLoginPhase};
use mc_proxy_core::{DynamicStream, ProxyError, SessionHandler};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_util::codec::Framed;
use uuid::Uuid;

fn build_session_handler(
    cfg: Arc<ArcSwap<ProxyConfig>>,
    event_bus: Arc<EventBus>,
) -> Arc<SessionHandler> {
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
    let rsa = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
    let mojang = Arc::new(MojangClient::default());
    Arc::new(SessionHandler::new(
        cfg, router, registry, rsa, mojang, event_bus, plugin_mgr, None,
    ))
}

fn encode_play_join_game(proto: i32, entity_id: i32, dim: i32) -> RawPacket {
    let join_id = PacketRegistry::clientbound_game_join(proto);
    let mut b = BytesMut::new();
    if proto >= 764 {
        b.put_i32(entity_id);
        b.put_u8(0); // is_hardcore
        write_varint(&mut b, 1);
        write_string(&mut b, "minecraft:overworld");
        write_varint(&mut b, 20);
        write_varint(&mut b, 10);
        write_varint(&mut b, 10);
        b.put_u8(0);
        b.put_u8(1);
        b.put_u8(0);
        if proto >= 766 {
            write_varint(&mut b, dim);
        } else {
            write_string(&mut b, "minecraft:overworld");
        }
        write_string(&mut b, "minecraft:overworld");
        b.put_i64(0);
        if proto >= 777 {
            write_varint(&mut b, 0);
            write_varint(&mut b, -1);
        } else {
            b.put_u8(0);
            b.put_i8(-1);
        }
        b.put_u8(0);
        b.put_u8(0);
        b.put_u8(0);
        write_varint(&mut b, 0);
        if proto >= 766 {
            write_varint(&mut b, 63);
        }
        if proto >= 767 {
            write_varint(&mut b, 1);
        }
        b.put_u8(0);
    } else if proto >= 108 {
        // 1.9.1 - 1.12.2 JoinGame layout (dim is i32)
        b.put_i32(entity_id);
        b.put_u8(0);
        b.put_i32(dim);
        b.put_u8(1);
        b.put_u8(20);
        write_string(&mut b, "default");
        b.put_u8(0);
    } else {
        // 1.7 - 1.8 JoinGame layout (dim is i8)
        b.put_i32(entity_id);
        b.put_u8(0);
        b.put_i8(dim as i8);
        b.put_u8(1);
        b.put_u8(20);
        write_string(&mut b, "default");
        if proto >= 47 {
            b.put_u8(0);
        }
    }
    RawPacket::new(join_id, b.freeze())
}

fn encode_legacy_fml_mod_list(proto: i32, mods: &[(&str, &str)], serverbound: bool) -> RawPacket {
    let mut data = BytesMut::new();
    data.put_u8(2); // ModList discriminator
    write_varint(&mut data, mods.len() as i32);
    for (id, ver) in mods {
        write_string(&mut data, id);
        write_string(&mut data, ver);
    }
    let payload = encode_plugin_message_payload(FML_LEGACY_HANDSHAKE_CHANNEL, &data, proto)
        .expect("encode fml mod list");
    let pkt_id = if serverbound {
        PacketRegistry::serverbound_plugin_message(proto)
    } else {
        PacketRegistry::clientbound_plugin_message(proto)
    };
    RawPacket::new(pkt_id, payload)
}

fn encode_legacy_fml_disc(proto: i32, bytes: &[u8], serverbound: bool) -> RawPacket {
    let payload = encode_plugin_message_payload(FML_LEGACY_HANDSHAKE_CHANNEL, bytes, proto)
        .expect("encode fml hs");
    let pkt_id = if serverbound {
        PacketRegistry::serverbound_plugin_message(proto)
    } else {
        PacketRegistry::clientbound_plugin_message(proto)
    };
    RawPacket::new(pkt_id, payload)
}

async fn client_complete_login(client: &mut Framed<TcpStream, MinecraftCodec>, proto: i32) {
    loop {
        let pkt = client
            .next()
            .await
            .expect("login frame")
            .expect("valid login frame");
        match pkt.id() {
            0x03 => {
                let comp = mc_protocol::SetCompressionPacket::decode(pkt.payload().clone())
                    .expect("set compression");
                if comp.threshold >= 0 {
                    client.codec_mut().set_compression(Some(comp.threshold));
                }
            }
            0x02 => {
                if proto >= 764 {
                    client
                        .send(RawPacket::new(0x03, vec![]))
                        .await
                        .expect("login ack");
                }
                break;
            }
            0x00 => panic!(
                "unexpected login disconnect: {}",
                String::from_utf8_lossy(pkt.payload())
            ),
            other => panic!("unexpected login packet id 0x{other:02X}"),
        }
    }
}

#[derive(Default)]
struct RecordingModPlugin {
    mod_events: Mutex<Vec<ModInfo>>,
    login_plugin_events: Mutex<Vec<(String, String, i32)>>,
    config_plugin_channels: Mutex<Vec<String>>,
    custom_login_reply: Option<(String, Vec<u8>)>,
}

impl RecordingModPlugin {
    fn on_event(&self, event: &mut ProxyEvent) {
        match event {
            ProxyEvent::PlayerModInfo { mod_info, .. } => {
                self.mod_events.lock().expect("lock").push(mod_info.clone());
            }
            ProxyEvent::LoginPluginMessage {
                server_name,
                channel,
                sequence_id,
                response,
                ..
            } => {
                self.login_plugin_events.lock().expect("lock").push((
                    server_name.clone(),
                    channel.clone(),
                    *sequence_id,
                ));
                if let Some((ref target_ch, ref reply)) = self.custom_login_reply {
                    if channel == target_ch {
                        *response = Some(reply.clone());
                    }
                }
            }
            ProxyEvent::PluginMessage { channel, .. } => {
                self.config_plugin_channels
                    .lock()
                    .expect("lock")
                    .push(channel.clone());
            }
            _ => {}
        }
    }
}

async fn attach_recorder(event_bus: &EventBus, recorder: Arc<RecordingModPlugin>) {
    event_bus
        .register_sync(0, move |ev| {
            recorder.on_event(ev);
        })
        .await;
}

#[test]
fn test_handshake_marker_parsing_and_forced_host_resolution() {
    let (host, kind) = ConnectionType::parse_handshake_address("forge.example.com.\0FML\0", 47);
    assert_eq!(host, "forge.example.com");
    assert_eq!(kind, ConnectionType::LegacyForge);
    assert_eq!(kind.marker(), Some("\0FML\0"));

    let (host, kind) = ConnectionType::parse_handshake_address("mod16.example.com\0FML2\0", 754);
    assert_eq!(host, "mod16.example.com");
    assert_eq!(
        kind,
        ConnectionType::ModernForge {
            marker: "\0FML2\0".into()
        }
    );

    let (host, kind) = ConnectionType::parse_handshake_address("mod20.example.com\0FML3\0", 763);
    assert_eq!(host, "mod20.example.com");
    assert_eq!(
        kind,
        ConnectionType::ModernForge {
            marker: "\0FML3\0".into()
        }
    );

    let (host, kind) = ConnectionType::parse_handshake_address("neo.example.com\0FORGE\0", 765);
    assert_eq!(host, "neo.example.com");
    assert_eq!(
        kind,
        ConnectionType::ModernForge {
            marker: "\0FORGE\0".into()
        }
    );

    let (host, kind) = ConnectionType::parse_handshake_address("neo26.example.com\0FORGE2", 777);
    assert_eq!(host, "neo26.example.com");
    assert_eq!(
        kind,
        ConnectionType::ModernForge {
            marker: "\0FORGE2".into()
        }
    );

    // Mismatched protocol versions downgrade cleanly to Vanilla
    let (_, mismatch_legacy) = ConnectionType::parse_handshake_address("play.test\0FML\0", 754);
    assert_eq!(mismatch_legacy, ConnectionType::Vanilla);
    let (_, mismatch_neo) = ConnectionType::parse_handshake_address("play.test\0FORGE\0", 763);
    assert_eq!(mismatch_neo, ConnectionType::Vanilla);

    // Forced-host router matching must ignore modded null markers & ports & trailing dot
    let mut servers = HashMap::new();
    servers.insert("lobby".into(), ServerConfig::new("127.0.0.1:25566"));
    servers.insert("modded".into(), ServerConfig::new("127.0.0.1:25567"));
    let mut forced_hosts = HashMap::new();
    forced_hosts.insert("mod.example.com".into(), "modded".into());
    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        routing: RoutingConfig {
            try_servers: vec!["lobby".into()],
            forced_hosts,
            ..Default::default()
        },
        ..Default::default()
    }));
    let router = Router::new(cfg);

    for raw in [
        "mod.example.com.\0FML\0",
        "mod.example.com\0FML2\0",
        "mod.example.com\0FML3\0",
        "mod.example.com\0FORGE\0",
    ] {
        let cands = router.resolve_candidates(raw);
        assert_eq!(cands[0].name, "modded", "forced-host failed for {raw:?}");
    }
}

#[test]
fn test_all_forwarding_modes_preserve_modded_tokens_and_slp_announce_forge() {
    let profile = PlayerProfile {
        id: Uuid::new_v4(),
        name: "ModdedPlayer".into(),
        properties: Vec::new(),
    };
    let srv = BackendServer::new("forge".into(), "127.0.0.1:25599".into(), false, None);
    let addr: SocketAddr = "10.20.30.40:55555".parse().expect("addr");

    let cases = [
        (47, "\0FML\0", true),
        (754, "\0FML2\0", false),
        (763, "\0FML3\0", false),
        (765, "\0FORGE\0", false),
        (777, "\0FORGE\0", false),
    ];

    for (proto, marker, expect_forge_prop) in cases {
        let hs = HandshakePacket {
            protocol_version: proto,
            server_address: format!("play.example.com{marker}"),
            server_port: 25565,
            next_state: NextState::Login,
        };
        let params = BackendLoginParams {
            handshake: &hs,
            profile: &profile,
            server: &srv,
            client_addr: addr,
            timeout_dur: Duration::from_secs(2),
            client_phase: BackendLoginPhase::InitialLogin,
            is_switch: false,
            forge_token: Some(marker.to_string()),
            client_framed: None,
        };

        for mode in [
            ForwardingMode::None,
            ForwardingMode::Modern,
            ForwardingMode::LegacyBungee,
            ForwardingMode::BungeeGuard,
        ] {
            let built = build_backend_handshake_address(
                "play.example.com",
                "10.20.30.40",
                &params,
                mode,
                "bg-secret",
            );
            assert!(
                built.starts_with("play.example.com\0")
                    || built == format!("play.example.com{marker}"),
                "mode={mode:?} proto={proto}: {built:?}"
            );
            assert!(
                built.ends_with(marker),
                "marker {marker:?} must be preserved at end for mode={mode:?}, got {built:?}"
            );
            let segs: Vec<&str> = built.split('\0').collect();
            match mode {
                ForwardingMode::None | ForwardingMode::Modern => {
                    assert_eq!(built, format!("play.example.com{marker}"));
                }
                ForwardingMode::LegacyBungee => {
                    assert_eq!(segs[0], "play.example.com");
                    assert_eq!(segs[1], "10.20.30.40");
                    if expect_forge_prop {
                        assert!(segs[3].contains("\"forgeClient\""));
                        assert!(segs[3].contains("\"true\""));
                    } else {
                        assert!(!segs[3].contains("forgeClient"));
                    }
                }
                ForwardingMode::BungeeGuard => {
                    assert_eq!(segs[0], "play.example.com");
                    assert_eq!(segs[1], "10.20.30.40");
                    assert!(segs[3].contains("bungeeguard-token"));
                    assert!(segs[3].contains("bg-secret"));
                }
            }
        }
    }

    // SLP announce_forge = true shows modinfo; announce_forge = false hides it
    let reg = SessionRegistry::new();
    let cfg_on = ProxyConfig {
        announce_forge: true,
        ..Default::default()
    };
    let json_on: serde_json::Value = serde_json::from_str(&format_local_status_json(
        &cfg_on,
        &reg,
        340,
        "Modded MOTD",
        100,
        &[],
    ))
    .expect("valid slp json");
    assert_eq!(json_on["modinfo"]["type"], "FML");
    assert!(json_on["modinfo"]["modList"].is_array());

    let mut cfg_off = cfg_on;
    cfg_off.announce_forge = false;
    let json_off: serde_json::Value = serde_json::from_str(&format_local_status_json(
        &cfg_off,
        &reg,
        340,
        "Modded MOTD",
        100,
        &[],
    ))
    .expect("valid slp json");
    assert!(json_off.get("modinfo").is_none());
}

#[tokio::test]
async fn test_legacy_fml_1_7_10_extended_short_codec() {
    // 1.7.10 (< 47) uses ExtendedForgeShort length prefix around PluginMessage payload
    let long_data = vec![0xABu8; 32_900]; // >= 0x8000 triggers 3-byte extended short
    let wire = encode_plugin_message_payload(FML_LEGACY_HANDSHAKE_CHANNEL, &long_data, 5)
        .expect("encode 1.7.10");
    let (ch, decoded) = decode_plugin_message_payload(&wire, 5).expect("decode 1.7.10");
    assert_eq!(ch, FML_LEGACY_HANDSHAKE_CHANNEL);
    assert_eq!(decoded.as_ref(), long_data.as_slice());

    // 1.8.9 (47) uses raw payload with no extended short prefix
    let wire_18 = encode_plugin_message_payload(FML_LEGACY_HANDSHAKE_CHANNEL, &[0xFE, 0x00], 47)
        .expect("encode 1.8");
    let (ch_18, dec_18) = decode_plugin_message_payload(&wire_18, 47).expect("decode 1.8");
    assert_eq!(ch_18, FML_LEGACY_HANDSHAKE_CHANNEL);
    assert_eq!(dec_18.as_ref(), &[0xFE, 0x00]);
}

#[tokio::test]
async fn test_legacy_fml_full_6_step_handshake_modlist_and_safe_switch_47_and_340() {
    for proto in [47i32, 340i32] {
        let backend_a_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a");
        let backend_a_addr = backend_a_listener.local_addr().expect("addr a");
        let backend_b_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
        let backend_b_addr = backend_b_listener.local_addr().expect("addr b");
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind p");
        let proxy_addr = proxy_listener.local_addr().expect("addr p");

        let mut servers = HashMap::new();
        servers.insert(
            "forge_a".into(),
            ServerConfig::new(backend_a_addr.to_string()),
        );
        servers.insert(
            "forge_b".into(),
            ServerConfig::new(backend_b_addr.to_string()),
        );

        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            servers,
            routing: RoutingConfig {
                try_servers: vec!["forge_a".into()],
                ..Default::default()
            },
            forwarding: ForwardingConfig {
                mode: ForwardingMode::None,
                secret: String::new(),
                secret_file: None,
            },
            online_mode: false,
            bungee_plugin_message_channel: true,
            ..Default::default()
        }));

        let event_bus = Arc::new(EventBus::new());
        let recorder = Arc::new(RecordingModPlugin::default());
        attach_recorder(&event_bus, recorder.clone()).await;

        let session = build_session_handler(cfg, event_bus);
        let session_accept = session.clone();
        tokio::spawn(async move {
            let (sock, addr) = proxy_listener.accept().await.expect("accept client");
            let _ = session_accept.handle_connection(sock, addr).await;
        });

        let player_uuid = mc_protocol::offline_player_uuid("ForgeUser");

        // Backend A: expects FML token in handshake, performs full 6-step FML|HS, sends JoinGame,
        // then later triggers BungeeCord Connect -> "forge_b".
        tokio::spawn(async move {
            let (s, _) = backend_a_listener.accept().await.expect("ba accept");
            let mut framed = Framed::new(
                s,
                MinecraftCodec::for_direction(PacketDirection::Serverbound),
            );
            let hs_raw = framed.next().await.expect("hs").expect("ok");
            let hs = HandshakePacket::decode(hs_raw.payload().clone()).expect("dec hs");
            assert!(hs.server_address.ends_with("\0FML\0"));
            let _ls = framed.next().await.expect("ls").expect("ok");

            let mut ls_ok = BytesMut::new();
            write_string(&mut ls_ok, &player_uuid.to_string());
            write_string(&mut ls_ok, "ForgeUser");
            framed
                .send(RawPacket::new(0x02, ls_ok.freeze()))
                .await
                .expect("login ok");

            // 1. ServerHello(0)
            framed
                .send(encode_legacy_fml_disc(proto, &[0x00, 0x02], false))
                .await
                .expect("server hello");

            // Wait for ClientHello(1) + ModList(2)
            let p1 = framed.next().await.expect("ch").expect("ok");
            let (_, d1) = decode_plugin_message_payload(p1.payload(), proto).expect("p1");
            assert_eq!(d1[0], 0x01);
            let p2 = framed.next().await.expect("ml").expect("ok");
            let (_, d2) = decode_plugin_message_payload(p2.payload(), proto).expect("p2");
            assert_eq!(d2[0], 0x02);

            // 2. Server ModList(2) -> Ack(0xFF)
            framed
                .send(encode_legacy_fml_mod_list(
                    proto,
                    &[("forge", "14.23")],
                    false,
                ))
                .await
                .expect("srv modlist");
            let p3 = framed.next().await.expect("ack1").expect("ok");
            assert_eq!(
                decode_plugin_message_payload(p3.payload(), proto)
                    .expect("d")
                    .1[0],
                0xFF
            );

            // 3. RegistryData(3) -> Ack(0xFF)
            framed
                .send(encode_legacy_fml_disc(proto, &[0x03, 0x00], false))
                .await
                .expect("reg");
            let p4 = framed.next().await.expect("ack2").expect("ok");
            assert_eq!(
                decode_plugin_message_payload(p4.payload(), proto)
                    .expect("d")
                    .1[0],
                0xFF
            );

            // 4. WaitingAck(0xFF) -> Ack(0xFF)
            framed
                .send(encode_legacy_fml_disc(proto, &[0xFF, 0x02], false))
                .await
                .expect("wait ack");
            let p5 = framed.next().await.expect("ack3").expect("ok");
            assert_eq!(
                decode_plugin_message_payload(p5.payload(), proto)
                    .expect("d")
                    .1[0],
                0xFF
            );

            // 5. Complete(0xFF) -> Ack(0xFF)
            framed
                .send(encode_legacy_fml_disc(proto, &[0xFF, 0x03], false))
                .await
                .expect("srv complete");
            let p6 = framed.next().await.expect("ack4").expect("ok");
            assert_eq!(
                decode_plugin_message_payload(p6.payload(), proto)
                    .expect("d")
                    .1[0],
                0xFF
            );

            // 6. Send JoinGame
            framed
                .send(encode_play_join_game(proto, 10, 0))
                .await
                .expect("join a");

            // Drain any queued/replay packets (Brand / REGISTER) briefly, then trigger Connect -> forge_b
            tokio::time::sleep(Duration::from_millis(60)).await;
            let mut bungee_data = BytesMut::new();
            mc_protocol::write_java_utf(&mut bungee_data, "Connect").expect("utf");
            mc_protocol::write_java_utf(&mut bungee_data, "forge_b").expect("utf");
            let bc_payload =
                encode_plugin_message_payload("BungeeCord", &bungee_data, proto).expect("bc");
            framed
                .send(RawPacket::new(
                    PacketRegistry::clientbound_plugin_message(proto),
                    bc_payload,
                ))
                .await
                .expect("send connect");
            tokio::time::sleep(Duration::from_millis(500)).await;
        });

        // Backend B: expects FML token, executes fresh 6-step FML|HS AFTER reset, then JoinGame
        tokio::spawn(async move {
            let (s, _) = backend_b_listener.accept().await.expect("bb accept");
            let mut framed = Framed::new(
                s,
                MinecraftCodec::for_direction(PacketDirection::Serverbound),
            );
            let hs_raw = framed.next().await.expect("hs b").expect("ok");
            let hs = HandshakePacket::decode(hs_raw.payload().clone()).expect("dec hs b");
            assert!(hs.server_address.ends_with("\0FML\0"));
            let _ls = framed.next().await.expect("ls b").expect("ok");

            let mut ls_ok = BytesMut::new();
            write_string(&mut ls_ok, &player_uuid.to_string());
            write_string(&mut ls_ok, "ForgeUser");
            framed
                .send(RawPacket::new(0x02, ls_ok.freeze()))
                .await
                .expect("login b ok");

            // Fresh 6-step FML|HS handshake during switch
            framed
                .send(encode_legacy_fml_disc(proto, &[0x00, 0x02], false))
                .await
                .expect("b hello");
            let p1 = framed.next().await.expect("b ch").expect("ok");
            assert_eq!(
                decode_plugin_message_payload(p1.payload(), proto)
                    .expect("d")
                    .1[0],
                0x01
            );
            let p2 = framed.next().await.expect("b ml").expect("ok");
            assert_eq!(
                decode_plugin_message_payload(p2.payload(), proto)
                    .expect("d")
                    .1[0],
                0x02
            );

            framed
                .send(encode_legacy_fml_mod_list(
                    proto,
                    &[("forge", "14.23")],
                    false,
                ))
                .await
                .expect("b modlist");
            let p3 = framed.next().await.expect("b ack1").expect("ok");
            assert_eq!(
                decode_plugin_message_payload(p3.payload(), proto)
                    .expect("d")
                    .1[0],
                0xFF
            );

            framed
                .send(encode_legacy_fml_disc(proto, &[0x03, 0x00], false))
                .await
                .expect("b reg");
            let p4 = framed.next().await.expect("b ack2").expect("ok");
            assert_eq!(
                decode_plugin_message_payload(p4.payload(), proto)
                    .expect("d")
                    .1[0],
                0xFF
            );

            framed
                .send(encode_legacy_fml_disc(proto, &[0xFF, 0x02], false))
                .await
                .expect("b wait");
            let p5 = framed.next().await.expect("b ack3").expect("ok");
            assert_eq!(
                decode_plugin_message_payload(p5.payload(), proto)
                    .expect("d")
                    .1[0],
                0xFF
            );

            framed
                .send(encode_legacy_fml_disc(proto, &[0xFF, 0x03], false))
                .await
                .expect("b complete");
            let p6 = framed.next().await.expect("b ack4").expect("ok");
            assert_eq!(
                decode_plugin_message_payload(p6.payload(), proto)
                    .expect("d")
                    .1[0],
                0xFF
            );

            framed
                .send(encode_play_join_game(proto, 20, 0))
                .await
                .expect("b joingame");
            tokio::time::sleep(Duration::from_millis(400)).await;
        });

        let c_sock = TcpStream::connect(proxy_addr).await.expect("connect proxy");
        let mut client = Framed::new(
            c_sock,
            MinecraftCodec::for_direction(PacketDirection::Clientbound),
        );
        let hs = HandshakePacket {
            protocol_version: proto,
            server_address: "play.example.com\0FML\0".into(),
            server_port: 25565,
            next_state: NextState::Login,
        };
        client
            .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
            .await
            .expect("send hs");
        let ls = LoginStartPacket {
            username: "ForgeUser".into(),
            player_uuid: None,
            player_key: None,
        };
        client
            .send(RawPacket::new(
                LoginStartPacket::PACKET_ID,
                ls.encode_for_protocol(proto),
            ))
            .await
            .expect("send ls");

        // Complete SetCompression (0x03) + LoginSuccess (0x02)
        client_complete_login(&mut client, proto).await;

        let pm_cb_id = PacketRegistry::clientbound_plugin_message(proto);
        let join_id = PacketRegistry::clientbound_game_join(proto);
        let respawn_id = PacketRegistry::clientbound_respawn(proto);

        // Complete initial FML|HS on Backend A
        let mut joined_a = false;
        let mut saw_reset = false;
        let mut switch_packets_after_reset = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(800), client.next()).await else {
                break;
            };
            if pkt.id() == pm_cb_id {
                if let Ok((ch, data)) = decode_plugin_message_payload(pkt.payload(), proto) {
                    if ch == FML_LEGACY_HANDSHAKE_CHANNEL && !data.is_empty() {
                        match data[0] {
                            0xFE => {
                                saw_reset = true;
                            }
                            0x00 => {
                                client
                                    .send(encode_legacy_fml_disc(proto, &[0x01, 0x02], true))
                                    .await
                                    .expect("send ch");
                                client
                                    .send(encode_legacy_fml_mod_list(
                                        proto,
                                        &[("forge", "14.23"), ("jei", "4.16")],
                                        true,
                                    ))
                                    .await
                                    .expect("send ml");
                            }
                            0x02 | 0x03 | 0xFF => {
                                client
                                    .send(encode_legacy_fml_disc(proto, &[0xFF, 0x00], true))
                                    .await
                                    .expect("send ack");
                            }
                            _ => {}
                        }
                    }
                }
            } else if pkt.id() == join_id {
                if !joined_a {
                    joined_a = true;
                } else {
                    switch_packets_after_reset.push(pkt);
                }
            } else if joined_a && pkt.id() == respawn_id {
                switch_packets_after_reset.push(pkt);
                if switch_packets_after_reset.len() == 3 {
                    break;
                }
            }
        }

        assert!(joined_a, "proto {proto}: must join Backend A first");
        assert!(
            saw_reset,
            "proto {proto}: must receive FML|HS HandshakeReset (0xFE) before Backend B handshake"
        );
        assert_eq!(
            switch_packets_after_reset.len(),
            3,
            "proto {proto}: Legacy Forge switch must emit 3-packet sequence (JoinGame + flipped Respawn + real Respawn)"
        );
        assert_eq!(switch_packets_after_reset[0].id(), join_id);
        assert_eq!(switch_packets_after_reset[1].id(), respawn_id);
        assert_eq!(switch_packets_after_reset[2].id(), respawn_id);

        let recorded_mods = recorder.mod_events.lock().expect("mods");
        assert!(
            !recorded_mods.is_empty() && recorded_mods[0].mod_list.len() == 2,
            "proto {proto}: PlayerModInfo event must capture 2 mods"
        );
    }
}

#[tokio::test]
async fn test_legacy_fml_queue_dos_protection_1024_msgs_and_4mib_cap() {
    for flood_by_bytes in [false, true] {
        let proto = 340; // 1.12.2
        let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let backend_addr = backend_listener.local_addr().expect("addr");
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind p");
        let proxy_addr = proxy_listener.local_addr().expect("addr p");

        let mut servers = HashMap::new();
        servers.insert("forge".into(), ServerConfig::new(backend_addr.to_string()));
        let mut cfg_val = ProxyConfig {
            servers,
            routing: RoutingConfig {
                try_servers: vec!["forge".into()],
                ..Default::default()
            },
            forwarding: ForwardingConfig {
                mode: ForwardingMode::None,
                secret: String::new(),
                secret_file: None,
            },
            online_mode: false,
            ..Default::default()
        };
        // Raise generic packet limiter & max packet size above 1 MiB so Forge queue cap is what trips cleanly
        cfg_val.packet_limiter.max_pps = 50_000;
        cfg_val.packet_limiter.max_bps = 64 * 1024 * 1024;
        cfg_val.packet_limiter.max_decompressed_bps = 64 * 1024 * 1024;
        cfg_val.security.max_packet_size = 8 * 1024 * 1024;
        cfg_val.security.max_decompressed_size = 8 * 1024 * 1024;

        let session = build_session_handler(
            Arc::new(ArcSwap::from_pointee(cfg_val)),
            Arc::new(EventBus::new()),
        );
        let session_accept = session.clone();
        tokio::spawn(async move {
            let (sock, addr) = proxy_listener.accept().await.expect("accept");
            let _ = session_accept.handle_connection(sock, addr).await;
        });

        let player_uuid = mc_protocol::offline_player_uuid("DosTester");
        tokio::spawn(async move {
            let (s, _) = backend_listener.accept().await.expect("ba");
            let mut framed = Framed::new(
                s,
                MinecraftCodec::for_direction(PacketDirection::Serverbound),
            );
            let _hs = framed.next().await.expect("hs").expect("ok");
            let _ls = framed.next().await.expect("ls").expect("ok");
            let mut ls_ok = BytesMut::new();
            write_string(&mut ls_ok, &player_uuid.to_string());
            write_string(&mut ls_ok, "DosTester");
            framed
                .send(RawPacket::new(0x02, ls_ok.freeze()))
                .await
                .expect("ok");
            // Keep FML handshake open at Hello so client remains pre-completion
            framed
                .send(encode_legacy_fml_disc(proto, &[0x00, 0x02], false))
                .await
                .expect("srv hello");
            tokio::time::sleep(Duration::from_secs(2)).await;
        });

        let c_sock = TcpStream::connect(proxy_addr).await.expect("c");
        let mut codec = MinecraftCodec::with_direction_and_limits(
            PacketDirection::Clientbound,
            8 * 1024 * 1024,
            8 * 1024 * 1024,
        );
        codec.set_strict_compression_threshold(false);
        let mut client = Framed::new(c_sock, codec);
        let hs = HandshakePacket {
            protocol_version: proto,
            server_address: "play.example.com\0FML\0".into(),
            server_port: 25565,
            next_state: NextState::Login,
        };
        client
            .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
            .await
            .expect("hs");
        let ls = LoginStartPacket {
            username: "DosTester".into(),
            player_uuid: None,
            player_key: None,
        };
        client
            .send(RawPacket::new(
                LoginStartPacket::PACKET_ID,
                ls.encode_for_protocol(proto),
            ))
            .await
            .expect("ls");
        client_complete_login(&mut client, proto).await;
        // Consume ServerHello(0)
        let sh = client.next().await.expect("sh").expect("ok");
        assert_eq!(sh.id(), PacketRegistry::clientbound_plugin_message(proto));

        if flood_by_bytes {
            let chunk_size = (MAX_QUEUED_LOGIN_PLUGIN_MESSAGE_BYTES / 4) + 64;
            let big = vec![0x42u8; chunk_size];
            let payload = encode_plugin_message_payload("FML|HS", &big, proto).expect("payload");
            for _ in 0..6 {
                let _ = client
                    .send(RawPacket::new(
                        PacketRegistry::serverbound_plugin_message(proto),
                        payload.clone(),
                    ))
                    .await;
            }
        } else {
            // Send 1025 unexpected `FML|HS` frames before completion -> trips 1024 cap
            let payload =
                encode_plugin_message_payload("FML|HS", &[0x99, 0x01], proto).expect("payload");
            let total = MAX_QUEUED_LOGIN_PLUGIN_MESSAGES + 5;
            for _ in 0..total {
                let _ = client
                    .send(RawPacket::new(
                        PacketRegistry::serverbound_plugin_message(proto),
                        payload.clone(),
                    ))
                    .await;
            }
        }

        let disc_id =
            PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, proto);
        let mut got_disconnect = false;
        while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(2), client.next()).await {
            if pkt.id() == disc_id {
                let mut s = &pkt.payload()[..];
                let json = read_string(&mut s, 32767).expect("json reason");
                assert!(!json.trim().is_empty());
                got_disconnect = true;
                break;
            }
        }
        assert!(
            got_disconnect,
            "flood_by_bytes={flood_by_bytes}: proxy must send clean Play Disconnect when FML queue limit is exceeded"
        );
    }
}

#[tokio::test]
async fn test_modern_forge_754_and_763_initial_bridging_and_switch_0x04_isolation() {
    for proto in [754i32, 763i32] {
        // 1. Concurrent LoginPluginRequest (including colliding backend ID = 7 + plugin hook response)
        let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let backend_addr = backend_listener.local_addr().expect("addr");
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
        let client_addr_listen = client_listener.local_addr().expect("addr c");

        let (client_tcp, (proxy_client_tcp, _)) = tokio::join!(
            async { TcpStream::connect(client_addr_listen).await.expect("c") },
            async { client_listener.accept().await.expect("pc") }
        );
        let (proxy_backend_tcp, (backend_tcp, _)) = tokio::join!(
            async { TcpStream::connect(backend_addr).await.expect("pb") },
            async { backend_listener.accept().await.expect("ba") }
        );

        let backend_handle = tokio::spawn(async move {
            let mut framed = Framed::new(
                backend_tcp,
                MinecraftCodec::for_direction(PacketDirection::Serverbound),
            );
            let hs = HandshakePacket::decode(
                framed
                    .next()
                    .await
                    .expect("hs")
                    .expect("ok")
                    .payload()
                    .clone(),
            )
            .expect("hs dec");
            let expected_marker = if proto == 754 { "\0FML2\0" } else { "\0FML3\0" };
            assert!(hs.server_address.ends_with(expected_marker));
            let _ls = framed.next().await.expect("ls").expect("ok");

            // Send TWO concurrent `fml:loginwrapper` requests AND one `plugin:verify` intercepted by EventBus
            for (id, ch, data) in [
                (7, FML_LOGIN_WRAPPER_CHANNEL, vec![0x01, 0x0A]),
                (7, FML_LOGIN_WRAPPER_CHANNEL, vec![0x02, 0x0B]),
                (99, "plugin:verify", vec![0x55]),
            ] {
                let req = LoginPluginRequestPacket {
                    message_id: id,
                    channel: ch.to_string(),
                    data,
                };
                framed
                    .send(RawPacket::new(
                        LoginPluginRequestPacket::PACKET_ID,
                        req.encode(),
                    ))
                    .await
                    .expect("send 0x04");
            }

            // Collect 3 responses (`0x02`), verify mapped backend_ids (7, 7, 99) and payloads
            let mut got_ids = Vec::new();
            for _ in 0..3 {
                let pkt = framed.next().await.expect("resp").expect("ok");
                assert_eq!(pkt.id(), LoginPluginResponsePacket::PACKET_ID);
                let dec = LoginPluginResponsePacket::decode(pkt.payload().clone()).expect("dec");
                assert!(dec.successful);
                got_ids.push((dec.message_id, dec.data));
            }
            assert!(got_ids.contains(&(99, vec![0xAA, 0xBB])));
            assert_eq!(got_ids.iter().filter(|(id, _)| *id == 7).count(), 2);

            // Finish backend login
            let mut ls_ok = BytesMut::new();
            write_uuid(&mut ls_ok, Uuid::new_v4());
            write_string(&mut ls_ok, "ModernUser");
            if proto >= 759 {
                write_varint(&mut ls_ok, 0);
            }
            framed
                .send(RawPacket::new(0x02, ls_ok.freeze()))
                .await
                .expect("login ok");
        });

        let client_handle = tokio::spawn(async move {
            let mut client = Framed::new(
                client_tcp,
                MinecraftCodec::for_direction(PacketDirection::Clientbound),
            );
            // Must receive 2 fml:loginwrapper 0x04 packets (and NOT plugin:verify since hook answered it)
            let p1 = client.next().await.expect("c1").expect("ok");
            let r1 = LoginPluginRequestPacket::decode(p1.payload().clone()).expect("r1");
            assert_eq!(r1.channel, FML_LOGIN_WRAPPER_CHANNEL);

            let p2 = client.next().await.expect("c2").expect("ok");
            let r2 = LoginPluginRequestPacket::decode(p2.payload().clone()).expect("r2");
            assert_eq!(r2.channel, FML_LOGIN_WRAPPER_CHANNEL);
            assert_ne!(
                r1.message_id, r2.message_id,
                "colliding backend IDs must receive distinct proxy IDs"
            );

            // Answer in reverse order to prove concurrent ID-table bridging
            for (mid, val) in [(r2.message_id, vec![0x22]), (r1.message_id, vec![0x11])] {
                let resp = LoginPluginResponsePacket {
                    message_id: mid,
                    successful: true,
                    data: val,
                };
                client
                    .send(RawPacket::new(
                        LoginPluginResponsePacket::PACKET_ID,
                        resp.encode(),
                    ))
                    .await
                    .expect("send 0x02");
            }
        });

        let event_bus = Arc::new(EventBus::new());
        let recorder = Arc::new(RecordingModPlugin {
            custom_login_reply: Some(("plugin:verify".into(), vec![0xAA, 0xBB])),
            ..Default::default()
        });
        attach_recorder(&event_bus, recorder.clone()).await;

        let mut proxy_client_framed = Framed::new(
            DynamicStream::new(proxy_client_tcp),
            MinecraftCodec::for_direction(PacketDirection::Serverbound),
        );
        let mut proxy_backend_framed = Framed::new(
            proxy_backend_tcp,
            MinecraftCodec::for_direction(PacketDirection::Clientbound),
        );
        let marker = if proto == 754 { "\0FML2\0" } else { "\0FML3\0" };
        let hs = HandshakePacket {
            protocol_version: proto,
            server_address: format!("play.example.com{marker}"),
            server_port: 25565,
            next_state: NextState::Login,
        };
        let profile = PlayerProfile {
            id: Uuid::new_v4(),
            name: "ModernUser".into(),
            properties: Vec::new(),
        };
        let srv = BackendServer::new("mod_init".into(), backend_addr.to_string(), false, None);
        let params = BackendLoginParams {
            handshake: &hs,
            profile: &profile,
            server: &srv,
            client_addr: "127.0.0.1:45000".parse().expect("addr"),
            timeout_dur: Duration::from_secs(3),
            client_phase: BackendLoginPhase::InitialLogin,
            is_switch: false,
            forge_token: Some(marker.to_string()),
            client_framed: Some(&mut proxy_client_framed),
        };

        run_backend_login_loop(
            ForwardingMode::None,
            "",
            6,
            &mut proxy_backend_framed,
            params,
            None,
            Some(&event_bus),
        )
        .await
        .expect("InitialLogin modern forge bridge must succeed");

        backend_handle.await.expect("ba done");
        client_handle.await.expect("cl done");
        assert!(recorder.login_plugin_events.lock().expect("ev").len() == 3);

        // 2. Play switch to a backend sending 0x04 fml:loginwrapper must NEVER leak 0x04
        //    and must surface explicit FML2/FML3 switch rejection error instead of silent EOF.
        let switch_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind sw");
        let switch_addr = switch_listener.local_addr().expect("addr sw");
        let (proxy_sw_tcp, (sw_backend_tcp, _)) = tokio::join!(
            async { TcpStream::connect(switch_addr).await.expect("sw c") },
            async { switch_listener.accept().await.expect("sw a") }
        );

        tokio::spawn(async move {
            let mut framed = Framed::new(
                sw_backend_tcp,
                MinecraftCodec::for_direction(PacketDirection::Serverbound),
            );
            let _hs = framed.next().await.expect("hs").expect("ok");
            let _ls = framed.next().await.expect("ls").expect("ok");
            let req = LoginPluginRequestPacket {
                message_id: 55,
                channel: FML_LOGIN_WRAPPER_CHANNEL.into(),
                data: vec![0x01],
            };
            framed
                .send(RawPacket::new(
                    LoginPluginRequestPacket::PACKET_ID,
                    req.encode(),
                ))
                .await
                .expect("send 0x04");
            let resp = LoginPluginResponsePacket::decode(
                framed
                    .next()
                    .await
                    .expect("resp")
                    .expect("ok")
                    .payload()
                    .clone(),
            )
            .expect("dec");
            assert_eq!(resp.message_id, 55);
            assert!(!resp.successful, "InPlaySwitch must deny 0x04 to backend");
            // Simulate backend closing when FML login handshake is not answered
        });

        let mut proxy_sw_framed = Framed::new(
            proxy_sw_tcp,
            MinecraftCodec::for_direction(PacketDirection::Clientbound),
        );
        let sw_params = BackendLoginParams {
            handshake: &hs,
            profile: &profile,
            server: &BackendServer::new("mod_b".into(), switch_addr.to_string(), false, None),
            client_addr: "127.0.0.1:45000".parse().expect("addr"),
            timeout_dur: Duration::from_secs(2),
            client_phase: BackendLoginPhase::InPlaySwitch,
            is_switch: true,
            forge_token: Some(marker.to_string()),
            client_framed: None,
        };
        let err = run_backend_login_loop(
            ForwardingMode::None,
            "",
            6,
            &mut proxy_sw_framed,
            sw_params,
            None,
            None,
        )
        .await
        .expect_err("FML2/FML3 Play switch must reject with clear error");
        match err {
            ProxyError::BackendHandshakeFailed(msg) => {
                assert!(
                    msg.contains("FML2/FML3"),
                    "error message must explain FML2/FML3 Play-switch restriction, got: {msg}"
                );
            }
            other => panic!("unexpected error variant: {other:?}"),
        }
    }
}

#[tokio::test]
async fn test_neoforge_765_and_777_config_custom_payload_and_strict_switch() {
    for proto in [765i32, 777i32] {
        let ba_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a");
        let ba_addr = ba_listener.local_addr().expect("addr a");
        let bb_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
        let bb_addr = bb_listener.local_addr().expect("addr b");
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind p");
        let proxy_addr = proxy_listener.local_addr().expect("addr p");

        let mut servers = HashMap::new();
        servers.insert("neo_a".into(), ServerConfig::new(ba_addr.to_string()));
        servers.insert("neo_b".into(), ServerConfig::new(bb_addr.to_string()));

        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            servers,
            routing: RoutingConfig {
                try_servers: vec!["neo_a".into()],
                configuration_switch_mode: ConfigurationSwitchMode::Strict,
                ..Default::default()
            },
            forwarding: ForwardingConfig {
                mode: ForwardingMode::None,
                secret: String::new(),
                secret_file: None,
            },
            online_mode: false,
            bungee_plugin_message_channel: true,
            ..Default::default()
        }));

        let event_bus = Arc::new(EventBus::new());
        let recorder = Arc::new(RecordingModPlugin::default());
        attach_recorder(&event_bus, recorder.clone()).await;

        let session = build_session_handler(cfg, event_bus);
        let session_accept = session.clone();
        tokio::spawn(async move {
            let (sock, addr) = proxy_listener.accept().await.expect("accept client");
            let _ = session_accept.handle_connection(sock, addr).await;
        });

        let player_uuid = mc_protocol::offline_player_uuid("NeoUser");
        let cfg_pm_cb = PacketRegistry::clientbound_config_plugin_message(proto);
        let cfg_pm_sb = PacketRegistry::serverbound_config_plugin_message(proto);
        let reg_data_id = PacketRegistry::clientbound_registry_data(proto);
        let update_tags_id = PacketRegistry::clientbound_update_tags_config(proto);
        let select_kp_cb = PacketRegistry::clientbound_select_known_packs(proto);
        let select_kp_sb = PacketRegistry::serverbound_select_known_packs(proto);
        let finish_cb = PacketRegistry::clientbound_finish_configuration(proto);
        let finish_sb = PacketRegistry::serverbound_finish_configuration_ack(proto);

        // Backend A (Initial Config + trigger strict switch to neo_b)
        tokio::spawn(async move {
            let (s, _) = ba_listener.accept().await.expect("ba");
            let mut framed = Framed::new(
                s,
                MinecraftCodec::for_direction(PacketDirection::Serverbound),
            );
            let hs = HandshakePacket::decode(
                framed
                    .next()
                    .await
                    .expect("hs")
                    .expect("ok")
                    .payload()
                    .clone(),
            )
            .expect("hs");
            assert!(hs.server_address.ends_with("\0FORGE\0"));
            let _ls = framed.next().await.expect("ls").expect("ok");

            let mut ls_ok = BytesMut::new();
            write_uuid(&mut ls_ok, player_uuid);
            write_string(&mut ls_ok, "NeoUser");
            write_varint(&mut ls_ok, 0);
            framed
                .send(RawPacket::new(0x02, ls_ok.freeze()))
                .await
                .expect("login ok");
            assert_eq!(framed.next().await.expect("ack").expect("ok").id(), 0x03);

            // Send NeoForge Config CustomPayload + KnownPacks(777) + RegistryData + UpdateTags
            let reg_pm =
                encode_plugin_message_payload("neoforge:register", &[1, 2, 3], proto).expect("pm");
            framed
                .send(RawPacket::new(cfg_pm_cb, reg_pm))
                .await
                .expect("send neoforge:register");

            if let Some(kp_cb) = select_kp_cb {
                let kp = SelectKnownPacksPacket { packs: Vec::new() };
                framed
                    .send(RawPacket::new(kp_cb, kp.encode()))
                    .await
                    .expect("send kp");
            }
            framed
                .send(RawPacket::new(reg_data_id, vec![0x01, 0x02]))
                .await
                .expect("send regdata");
            // UpdateTags (0x0E in 777 - previously aliased with SelectKnownPacks)
            framed
                .send(RawPacket::new(update_tags_id, vec![0x00]))
                .await
                .expect("send tags");

            // Wait for client's serverbound Config CustomPayload `neoforge:client_mods` (+ optional KnownPacks)
            let mut saw_client_neo = false;
            while let Some(Ok(p)) = framed.next().await {
                if p.id() == cfg_pm_sb {
                    let (ch, d) = decode_plugin_message_payload(p.payload(), proto).expect("sb pm");
                    if ch == "neoforge:client_mods" {
                        assert_eq!(d.as_ref(), &[0xAA, 0xBB]);
                        saw_client_neo = true;
                        break;
                    }
                }
            }
            assert!(
                saw_client_neo,
                "Backend A must receive neoforge:client_mods in Config phase"
            );
            if select_kp_sb.is_some() {
                let kp_resp = framed.next().await.expect("kp resp").expect("ok");
                assert_eq!(kp_resp.id(), select_kp_sb.unwrap_or(-1));
            }

            framed
                .send(RawPacket::new(finish_cb, vec![]))
                .await
                .expect("finish cfg");
            assert_eq!(
                framed.next().await.expect("ack").expect("ok").id(),
                finish_sb
            );

            framed
                .send(encode_play_join_game(proto, 1, 0))
                .await
                .expect("join a");

            // Trigger strict_config switch to neo_b via BungeeCord Connect
            tokio::time::sleep(Duration::from_millis(60)).await;
            let mut bc = BytesMut::new();
            mc_protocol::write_java_utf(&mut bc, "Connect").expect("utf");
            mc_protocol::write_java_utf(&mut bc, "neo_b").expect("utf");
            let bc_pkt = encode_plugin_message_payload("bungeecord:main", &bc, proto).expect("bc");
            framed
                .send(RawPacket::new(
                    PacketRegistry::clientbound_plugin_message(proto),
                    bc_pkt,
                ))
                .await
                .expect("connect b");
            tokio::time::sleep(Duration::from_millis(400)).await;
        });

        // Backend B (Strict Config Switch target)
        tokio::spawn(async move {
            let (s, _) = bb_listener.accept().await.expect("bb");
            let mut framed = Framed::new(
                s,
                MinecraftCodec::for_direction(PacketDirection::Serverbound),
            );
            let hs = HandshakePacket::decode(
                framed
                    .next()
                    .await
                    .expect("hs")
                    .expect("ok")
                    .payload()
                    .clone(),
            )
            .expect("hs");
            assert!(hs.server_address.ends_with("\0FORGE\0"));
            let _ls = framed.next().await.expect("ls").expect("ok");

            let mut ls_ok = BytesMut::new();
            write_uuid(&mut ls_ok, player_uuid);
            write_string(&mut ls_ok, "NeoUser");
            write_varint(&mut ls_ok, 0);
            framed
                .send(RawPacket::new(0x02, ls_ok.freeze()))
                .await
                .expect("login ok b");
            assert_eq!(framed.next().await.expect("ack b").expect("ok").id(), 0x03);

            // Send NeoForge Config payload during strict switch
            let split_pm =
                encode_plugin_message_payload("neoforge:split", &[9, 8, 7], proto).expect("split");
            framed
                .send(RawPacket::new(cfg_pm_cb, split_pm))
                .await
                .expect("send split");
            if let Some(kp_cb) = select_kp_cb {
                let kp = SelectKnownPacksPacket { packs: Vec::new() };
                framed
                    .send(RawPacket::new(kp_cb, kp.encode()))
                    .await
                    .expect("send kp b");
            }
            framed
                .send(RawPacket::new(reg_data_id, vec![0x03]))
                .await
                .expect("send reg b");
            framed
                .send(RawPacket::new(update_tags_id, vec![0x00]))
                .await
                .expect("send tags b");

            let mut got_client_reply = false;
            let mut got_kp_reply = select_kp_sb.is_none();
            while let Some(Ok(p)) = framed.next().await {
                if p.id() == cfg_pm_sb {
                    if let Ok((ch, d)) = decode_plugin_message_payload(p.payload(), proto) {
                        if ch == "fml:config_ack" && d.as_ref() == [0xCC] {
                            got_client_reply = true;
                        }
                    }
                } else if Some(p.id()) == select_kp_sb {
                    got_kp_reply = true;
                }
                if got_client_reply && got_kp_reply {
                    break;
                }
            }
            assert!(
                got_client_reply,
                "Backend B must receive fml:config_ack in strict Config"
            );
            framed
                .send(RawPacket::new(finish_cb, vec![]))
                .await
                .expect("finish b");
            assert_eq!(
                framed.next().await.expect("ack finish b").expect("ok").id(),
                finish_sb
            );
            framed
                .send(encode_play_join_game(proto, 2, 0))
                .await
                .expect("join b");
            tokio::time::sleep(Duration::from_millis(400)).await;
        });

        let c_sock = TcpStream::connect(proxy_addr).await.expect("c");
        let mut client = Framed::new(
            c_sock,
            MinecraftCodec::for_direction(PacketDirection::Clientbound),
        );
        let hs = HandshakePacket {
            protocol_version: proto,
            server_address: "neo.example.com\0FORGE\0".into(),
            server_port: 25565,
            next_state: NextState::Login,
        };
        client
            .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
            .await
            .expect("hs");
        let ls = LoginStartPacket {
            username: "NeoUser".into(),
            player_uuid: Some(player_uuid),
            player_key: None,
        };
        client
            .send(RawPacket::new(
                LoginStartPacket::PACKET_ID,
                ls.encode_for_protocol(proto),
            ))
            .await
            .expect("ls");
        client_complete_login(&mut client, proto).await;

        // Handle Config A -> Play A -> StartConfiguration -> Config B -> JoinGame B
        let play_join_id = PacketRegistry::clientbound_game_join(proto);
        let start_cfg_id =
            PacketRegistry::clientbound_start_configuration(proto).expect("start cfg");
        let ack_cfg_id =
            PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack cfg");

        let mut in_cfg = true;
        let mut join_count_a = 0usize;
        let mut join_count_b = 0usize;
        let mut switched = false;
        let mut order_a = Vec::new();
        let mut order_b = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(800), client.next()).await else {
                break;
            };
            if in_cfg {
                let target_order = if switched { &mut order_b } else { &mut order_a };
                if pkt.id() == cfg_pm_cb {
                    let (ch, _) =
                        decode_plugin_message_payload(pkt.payload(), proto).expect("cb pm");
                    target_order.push(ch.clone());
                    if ch == "neoforge:register" {
                        let reply = encode_plugin_message_payload(
                            "neoforge:client_mods",
                            &[0xAA, 0xBB],
                            proto,
                        )
                        .expect("reply");
                        client
                            .send(RawPacket::new(cfg_pm_sb, reply))
                            .await
                            .expect("send reply");
                    } else if ch == "neoforge:split" {
                        let reply = encode_plugin_message_payload("fml:config_ack", &[0xCC], proto)
                            .expect("reply");
                        client
                            .send(RawPacket::new(cfg_pm_sb, reply))
                            .await
                            .expect("send ack");
                    }
                } else if Some(pkt.id()) == select_kp_cb {
                    target_order.push("known_packs".into());
                    let kp = SelectKnownPacksPacket { packs: Vec::new() };
                    client
                        .send(RawPacket::new(select_kp_sb.expect("kp sb"), kp.encode()))
                        .await
                        .expect("send kp sb");
                } else if pkt.id() == reg_data_id {
                    target_order.push("registry_data".into());
                } else if pkt.id() == update_tags_id {
                    target_order.push("update_tags".into());
                } else if pkt.id() == finish_cb {
                    target_order.push("finish".into());
                    client
                        .send(RawPacket::new(finish_sb, vec![]))
                        .await
                        .expect("finish ack");
                    in_cfg = false;
                }
            } else if pkt.id() == play_join_id {
                if !switched {
                    join_count_a += 1;
                } else {
                    join_count_b += 1;
                    break;
                }
            } else if pkt.id() == start_cfg_id {
                switched = true;
                in_cfg = true;
                client
                    .send(RawPacket::new(ack_cfg_id, vec![]))
                    .await
                    .expect("ack start cfg");
            }
        }

        // Wait briefly to guarantee zero extra JoinGame duplicates
        while let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(80), client.next()).await {
            if pkt.id() == play_join_id {
                join_count_b += 1;
            }
        }

        assert_eq!(
            join_count_a, 1,
            "proto {proto}: Backend A must emit exact 1x JoinGame"
        );
        assert_eq!(
            join_count_b, 1,
            "proto {proto}: Backend B strict_config must emit exact 1x JoinGame"
        );
        if proto == 777 {
            assert_eq!(
                order_a,
                vec![
                    "neoforge:register",
                    "known_packs",
                    "registry_data",
                    "update_tags",
                    "finish"
                ]
            );
            assert_eq!(
                order_b,
                vec![
                    "neoforge:split",
                    "known_packs",
                    "registry_data",
                    "update_tags",
                    "finish"
                ]
            );
        } else {
            assert_eq!(
                order_a,
                vec![
                    "neoforge:register",
                    "registry_data",
                    "update_tags",
                    "finish"
                ]
            );
            assert_eq!(
                order_b,
                vec!["neoforge:split", "registry_data", "update_tags", "finish"]
            );
        }

        let channels = recorder.config_plugin_channels.lock().expect("ch");
        assert!(channels.iter().any(|c| c == "neoforge:register"));
        assert!(channels.iter().any(|c| c == "neoforge:client_mods"));
        assert!(channels.iter().any(|c| c == "neoforge:split"));
        assert!(channels.iter().any(|c| c == "fml:config_ack"));
    }
}

#[test]
fn test_legacy_forge_vanilla_interop_reset_state_machine() {
    use mc_proxy_core::session::forge::{
        LegacyForgeHandshakeBackendPhase, LegacyForgeHandshakeClientPhase, LegacyForgeSessionState,
    };

    // 1. Forge A (6-step handshake) -> Vanilla B (reset once on depart) -> Vanilla C (no extra reset)
    let mut state = LegacyForgeSessionState::default();
    state.configure_from_connection_type(&ConnectionType::LegacyForge, 340);

    // ServerHello(0)
    assert!(!state.on_clientbound_fml_hs(&[0x00, 0x02], 340).expect("ok"));
    assert_eq!(state.backend_phase, LegacyForgeHandshakeBackendPhase::Hello);
    // ClientHello(1) + ModList(2)
    let _ = state.on_serverbound_fml_hs(RawPacket::new(0x09, vec![]), &[0x01, 0x02]);
    let _ = state.on_serverbound_fml_hs(RawPacket::new(0x09, vec![]), &[0x02, 0x00]);
    // Server ModList(2) + Ack + RegistryData(3) + Ack + WaitingAck(0xFF) + Ack + Complete(0xFF) + Ack
    let _ = state.on_clientbound_fml_hs(&[0x02, 0x00], 340).expect("ok");
    let _ = state.on_serverbound_fml_hs(RawPacket::new(0x09, vec![]), &[0xFF, 0x00]);
    let _ = state.on_clientbound_fml_hs(&[0x03, 0x00], 340).expect("ok");
    let _ = state.on_serverbound_fml_hs(RawPacket::new(0x09, vec![]), &[0xFF, 0x00]);
    let _ = state.on_clientbound_fml_hs(&[0xFF, 0x02], 340).expect("ok");
    let _ = state.on_serverbound_fml_hs(RawPacket::new(0x09, vec![]), &[0xFF, 0x00]);
    let _ = state.on_clientbound_fml_hs(&[0xFF, 0x03], 340).expect("ok");
    let _ = state.on_serverbound_fml_hs(RawPacket::new(0x09, vec![]), &[0xFF, 0x00]);
    let _ = state.on_initial_join_game();
    assert_eq!(
        state.client_phase,
        LegacyForgeHandshakeClientPhase::Complete
    );

    // Depart Forge A -> Vanilla B: must send reset & move client back to NotStarted
    assert!(state.on_depart_for_new_server(340));
    assert_eq!(
        state.client_phase,
        LegacyForgeHandshakeClientPhase::NotStarted
    );
    let _ = state.on_initial_join_game();
    assert_eq!(
        state.backend_phase,
        LegacyForgeHandshakeBackendPhase::Vanilla
    );
    assert_eq!(
        state.client_phase,
        LegacyForgeHandshakeClientPhase::NotStarted
    );

    // Depart Vanilla B -> Vanilla C: must NOT send duplicate reset
    assert!(!state.on_depart_for_new_server(340));

    // 2. Vanilla first join -> Forge B: ServerHello(0) must reset client cleanly before forwarding
    let mut vstate = LegacyForgeSessionState::default();
    vstate.configure_from_connection_type(&ConnectionType::LegacyForge, 47);
    let _ = vstate.on_initial_join_game();
    assert_eq!(
        vstate.client_phase,
        LegacyForgeHandshakeClientPhase::Complete
    );
    assert!(!vstate.on_depart_for_new_server(47)); // departing vanilla stays quiet
    assert!(vstate.on_clientbound_fml_hs(&[0x00, 0x02], 47).expect("ok"));
    assert_eq!(
        vstate.client_phase,
        LegacyForgeHandshakeClientPhase::NotStarted
    );
}

#[tokio::test]
async fn test_modern_forwarding_v4_preserves_neoforge_marker_over_tcp() {
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let backend_addr = backend_listener.local_addr().expect("addr");
    let secret = "neo-modern-secret".to_string();
    let secret_srv = secret.clone();

    let (proxy_tcp, (backend_tcp, _)) = tokio::join!(
        async { TcpStream::connect(backend_addr).await.expect("c") },
        async { backend_listener.accept().await.expect("a") }
    );

    let srv_handle = tokio::spawn(async move {
        let mut framed = Framed::new(
            backend_tcp,
            MinecraftCodec::for_direction(PacketDirection::Serverbound),
        );
        let hs = HandshakePacket::decode(
            framed
                .next()
                .await
                .expect("hs")
                .expect("ok")
                .payload()
                .clone(),
        )
        .expect("dec hs");
        assert_eq!(hs.server_address, "play.neo.net\0FORGE\0");
        let _ls = framed.next().await.expect("ls").expect("ok");

        let mut req_payload = BytesMut::new();
        write_varint(&mut req_payload, 4);
        let req = LoginPluginRequestPacket {
            message_id: 1,
            channel: MODERN_FORWARDING_CHANNEL.to_string(),
            data: req_payload.to_vec(),
        };
        framed
            .send(RawPacket::new(
                LoginPluginRequestPacket::PACKET_ID,
                req.encode(),
            ))
            .await
            .expect("send 0x04");

        let resp = LoginPluginResponsePacket::decode(
            framed
                .next()
                .await
                .expect("resp")
                .expect("ok")
                .payload()
                .clone(),
        )
        .expect("dec resp");
        assert!(resp.successful);
        let fwd =
            verify_modern_forwarding_data(secret_srv.as_bytes(), &resp.data).expect("valid hmac");
        assert_eq!(fwd.version, 4);
        assert_eq!(fwd.client_address, "10.0.0.5");
        assert_eq!(fwd.profile.name, "ModernNeoUser");

        let mut ls_ok = BytesMut::new();
        write_uuid(&mut ls_ok, fwd.profile.id);
        write_string(&mut ls_ok, &fwd.profile.name);
        write_varint(&mut ls_ok, 0);
        framed
            .send(RawPacket::new(0x02, ls_ok.freeze()))
            .await
            .expect("login ok");
        assert_eq!(framed.next().await.expect("ack").expect("ok").id(), 0x03);
    });

    let mut proxy_backend_framed = Framed::new(
        proxy_tcp,
        MinecraftCodec::for_direction(PacketDirection::Clientbound),
    );
    let hs = HandshakePacket {
        protocol_version: 777,
        server_address: "play.neo.net\0FORGE\0".into(),
        server_port: 25565,
        next_state: NextState::Login,
    };
    let profile = PlayerProfile {
        id: Uuid::new_v4(),
        name: "ModernNeoUser".into(),
        properties: Vec::new(),
    };
    let srv = BackendServer::new("neo".into(), backend_addr.to_string(), false, None);
    let params = BackendLoginParams {
        handshake: &hs,
        profile: &profile,
        server: &srv,
        client_addr: "10.0.0.5:41111".parse().expect("addr"),
        timeout_dur: Duration::from_secs(2),
        client_phase: BackendLoginPhase::InitialLogin,
        is_switch: false,
        forge_token: Some("\0FORGE\0".into()),
        client_framed: None,
    };
    run_backend_login_loop(
        ForwardingMode::Modern,
        &secret,
        6,
        &mut proxy_backend_framed,
        params,
        None,
        None,
    )
    .await
    .expect("modern forwarding v4 must succeed");

    srv_handle.await.expect("server check");
}

mod part7_regression_tests {
    use crate::common::run_play_bridge;
    use arc_swap::ArcSwap;
    use bytes::{BufMut, Bytes, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_limbo::{
        encode_join_game, Dimension, GameMode, JoinGameConfig, Location, VirtualWorld, WorldVersion,
    };
    use mc_protocol::forwarding::{create_legacy_forwarding_address, PlayerProfile};
    use mc_protocol::{
        decode_plugin_message_payload, encode_plugin_message_payload, offline_player_uuid,
        write_string, write_varint, ConnectionType, CookieRequestPacket, CookieResponsePacket,
        HandshakePacket, LoginStartPacket, LoginSuccessPacket, MinecraftCodec, NextState,
        PacketRegistry, RawPacket, RsaKeyManager, SetCompressionPacket,
        FML_LEGACY_HANDSHAKE_CHANNEL,
    };
    use mc_proxy_core::command::CommandEngine;
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::{EventBus, ProxyEvent};
    use mc_proxy_core::limbo::LimboManager;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::plugin_messaging::PluginMessageHandler;
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::forge::do_safe_legacy_forge_switch;
    use mc_proxy_core::session::forge::legacy_phase::{
        build_post_fml_keepalive, read_keepalive_id, LegacyForgeHandshakeBackendPhase,
        LegacyForgeHandshakeClientPhase, LegacyForgeSessionState, ServerboundFmlAction,
    };
    use mc_proxy_core::session::forge::login_bridge::build_backend_handshake_address;
    use mc_proxy_core::session::login::backend_connect::{BackendLoginParams, BackendLoginPhase};
    use mc_proxy_core::session::packet_builders::encode_serverbound_client_settings;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::session::switch::SwitchParams;
    use mc_proxy_core::session::SessionHandler;
    use mc_proxy_core::SessionRegistry;
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::mpsc;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;
    use uuid::Uuid;

    fn test_profile(name: &str) -> PlayerProfile {
        PlayerProfile {
            id: Uuid::new_v4(),
            name: name.to_string(),
            properties: Vec::new(),
        }
    }

    fn make_legacy_pm(proto: i32, channel: &str, data: &[u8], clientbound: bool) -> RawPacket {
        let id = if clientbound {
            PacketRegistry::clientbound_plugin_message(proto)
        } else {
            PacketRegistry::serverbound_plugin_message(proto)
        };
        let payload = encode_plugin_message_payload(channel, data, proto).expect("encode pm");
        RawPacket::new(id, payload)
    }

    fn encode_legacy_join_game(proto: i32, entity_id: i32) -> RawPacket {
        let world = VirtualWorld::new(Dimension::Overworld, Location::default()).expect("world");
        let cfg = JoinGameConfig {
            entity_id,
            ..JoinGameConfig::default()
        };
        let ver = WorldVersion::from_protocol(proto).expect("world version");
        encode_join_game(&cfg, &world, ver).expect("encode join game")
    }

    fn encode_legacy_mod_list(mods: &[(&str, &str)]) -> Vec<u8> {
        let mut buf = BytesMut::new();
        buf.put_u8(2);
        write_varint(&mut buf, mods.len() as i32);
        for (id, ver) in mods {
            write_string(&mut buf, id);
            write_string(&mut buf, ver);
        }
        buf.to_vec()
    }

    #[test]
    fn test_legacy_keepalive_wire_format_across_1_7_1_8_and_1_12_2() {
        // 1.7.10 (protocol 5): 4-byte signed big-endian i32
        let ka_17 = build_post_fml_keepalive(5, 0x1234_5678);
        assert_eq!(ka_17.id(), PacketRegistry::clientbound_keepalive(5));
        assert_eq!(ka_17.payload().as_ref(), &[0x12, 0x34, 0x56, 0x78]);
        assert_eq!(read_keepalive_id(ka_17.payload(), 5), 0x1234_5678);
        assert_eq!(read_keepalive_id(&(-42_i32).to_be_bytes(), 5), -42);

        // 1.8.9 (protocol 47) & 1.12.1 (protocol 338): VarInt
        let ka_18 = build_post_fml_keepalive(47, 300);
        assert_eq!(ka_18.id(), PacketRegistry::clientbound_keepalive(47));
        assert_eq!(ka_18.payload().as_ref(), &[0xAC, 0x02]);
        assert_eq!(read_keepalive_id(ka_18.payload(), 47), 300);

        let ka_1121 = build_post_fml_keepalive(338, 42);
        assert_eq!(ka_1121.payload().as_ref(), &[0x2A]);
        assert_eq!(read_keepalive_id(ka_1121.payload(), 338), 42);

        // 1.12.2 (protocol 340): 8-byte big-endian i64 (NOT VarLong)
        let ka_1122 = build_post_fml_keepalive(340, 0x0102_0304_0506_0708);
        assert_eq!(ka_1122.id(), PacketRegistry::clientbound_keepalive(340));
        assert_eq!(
            ka_1122.payload().as_ref(),
            &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]
        );
        assert_eq!(
            read_keepalive_id(ka_1122.payload(), 340),
            0x0102_0304_0506_0708
        );
    }

    #[test]
    fn test_spoofed_null_suffix_and_mismatched_marker_stripped_across_forwarding_modes() {
        let profile = test_profile("MarkerCheck");

        // Valid Forge/FML markers preserved by create_legacy_forwarding_address
        for marker in [
            "\0FML\0",
            "\0FML2\0",
            "\0FML3\0",
            "\0FORGE",
            "\0FORGE\0",
            "\0FORGE47\0",
        ] {
            let addr = format!("play.example.com{marker}");
            let encoded = create_legacy_forwarding_address(&addr, "10.0.0.5", &profile);
            assert!(
                encoded.ends_with(marker),
                "expected valid marker {marker:?} to be preserved in {encoded:?}"
            );
            assert!(encoded.starts_with("play.example.com\x0010.0.0.5\0"));
        }

        // Arbitrary spoofed null tails must never pass through create_legacy_forwarding_address
        for malicious in [
            "play.example.com\x001.2.3.4\0fakeuuid\0[]",
            "play.example.com\0FML\0evil_bungee_tail",
            "play.example.com\x001.2.3.4\0FML\0",
            "play.example.com\0FORGE\0evil",
        ] {
            let encoded = create_legacy_forwarding_address(malicious, "10.0.0.5", &profile);
            assert!(encoded.starts_with("play.example.com\x0010.0.0.5\0"));
            assert!(
                !encoded.contains("1.2.3.4")
                    && !encoded.contains("fakeuuid")
                    && !encoded.contains("evil")
                    && !encoded.contains("FML")
                    && !encoded.contains("FORGE"),
                "spoofed null tail leaked into legacy address: {encoded:?}"
            );
        }

        // build_backend_handshake_address strips mismatched tokens and arbitrary null suffixes
        let srv = BackendServer::new("lobby".into(), "127.0.0.1:25565".into(), false, None);
        let client_addr: SocketAddr = "127.0.0.1:45000".parse().expect("addr");

        let mismatched_hs = HandshakePacket {
            protocol_version: 765,
            server_address: "play.example.com\0FML\0".to_string(),
            server_port: 25565,
            next_state: NextState::Login,
        };
        let mismatched_params = BackendLoginParams {
            handshake: &mismatched_hs,
            profile: &profile,
            server: &srv,
            client_addr,
            timeout_dur: Duration::from_secs(5),
            client_phase: BackendLoginPhase::InitialLogin,
            is_switch: false,
            forge_token: Some("\0FML\0".to_string()),
            client_framed: None,
        };
        assert_eq!(
            build_backend_handshake_address(
                "play.example.com",
                "127.0.0.1",
                &mismatched_params,
                ForwardingMode::None,
                "",
            ),
            "play.example.com"
        );

        let spoof_hs = HandshakePacket {
            protocol_version: 765,
            server_address: "play.example.com\x001.2.3.4\0fakeuuid\0[]".to_string(),
            server_port: 25565,
            next_state: NextState::Login,
        };
        let spoof_params = BackendLoginParams {
            handshake: &spoof_hs,
            profile: &profile,
            server: &srv,
            client_addr,
            timeout_dur: Duration::from_secs(5),
            client_phase: BackendLoginPhase::InitialLogin,
            is_switch: false,
            forge_token: Some("\x001.2.3.4\0fakeuuid\0[]".to_string()),
            client_framed: None,
        };
        assert_eq!(
            build_backend_handshake_address(
                "play.example.com",
                "192.0.2.9",
                &spoof_params,
                ForwardingMode::None,
                "",
            ),
            "play.example.com"
        );
        let bungee = build_backend_handshake_address(
            "play.example.com",
            "192.0.2.9",
            &spoof_params,
            ForwardingMode::LegacyBungee,
            "",
        );
        assert!(bungee.starts_with("play.example.com\x00192.0.2.9\0"));
        assert!(!bungee.contains("1.2.3.4"));
        assert!(!bungee.contains("fakeuuid"));
    }

    #[test]
    fn test_legacy_fml_queue_clears_on_depart_and_never_leaks_on_vanilla() {
        let mut state = LegacyForgeSessionState::default();
        state.configure_from_connection_type(&ConnectionType::LegacyForge, 340);

        let dummy_pm = make_legacy_pm(340, FML_LEGACY_HANDSHAKE_CHANNEL, &[1, 2], false);
        assert!(matches!(
            state.on_serverbound_fml_hs(dummy_pm.clone(), &[1, 2]),
            ServerboundFmlAction::Queued
        ));
        assert!(matches!(
            state.on_serverbound_fml_hs(dummy_pm.clone(), &[2, 0]),
            ServerboundFmlAction::Queued
        ));

        // Departing mid-handshake clears the pending queue so old frames never leak.
        let need_reset = state.on_depart_for_new_server(340);
        assert!(need_reset);
        assert!(state.on_initial_join_game().is_empty());

        // Now backend_phase is Vanilla and client_phase is Complete; FML|HS must forward instead of queuing.
        assert_eq!(
            state.backend_phase,
            LegacyForgeHandshakeBackendPhase::Vanilla
        );
        assert_eq!(
            state.client_phase,
            LegacyForgeHandshakeClientPhase::Complete
        );
        let after_vanilla = state.on_serverbound_fml_hs(dummy_pm, &[2, 0]);
        assert!(matches!(
            after_vanilla,
            ServerboundFmlAction::Forward {
                parsed_mods: None,
                just_completed: false
            }
        ));
        assert!(!state.on_depart_for_new_server(340));
        assert!(state.on_initial_join_game().is_empty());
    }

    #[tokio::test]
    async fn test_legacy_forge_limbo_play_handoff_and_release_resets_fml() {
        let proto = 340; // 1.12.2 Legacy Forge

        async fn run_mock_forge_1122(listener: TcpListener, proto: i32, entity_id: i32) {
            let (sock, _) = listener.accept().await.expect("accept backend");
            let mut framed = Framed::new(sock, MinecraftCodec::new());
            // Handshake + LoginStart
            let hs = framed.next().await.expect("hs").expect("ok");
            assert_eq!(hs.id(), HandshakePacket::PACKET_ID);
            let _ls = framed.next().await.expect("ls").expect("ok");
            let ls_ok = LoginSuccessPacket {
                uuid: offline_player_uuid("LimboForge"),
                username: "LimboForge".to_string(),
                properties: Vec::new(),
                strict_error_handling: true,
                session_id: None,
            };
            framed
                .send(RawPacket::new(
                    LoginSuccessPacket::PACKET_ID,
                    ls_ok.encode_for_protocol(proto),
                ))
                .await
                .expect("send login success");

            // 6-step FML|HS handshake before JoinGame
            framed
                .send(make_legacy_pm(
                    proto,
                    FML_LEGACY_HANDSHAKE_CHANNEL,
                    &[0, 2],
                    true,
                ))
                .await
                .expect("server hello");
            // Wait for ClientHello + ModList
            let mut saw_modlist = false;
            while let Some(Ok(pkt)) = framed.next().await {
                if pkt.id() == PacketRegistry::serverbound_plugin_message(proto) {
                    if let Ok((ch, data)) = decode_plugin_message_payload(pkt.payload(), proto) {
                        if ch == FML_LEGACY_HANDSHAKE_CHANNEL && data.first() == Some(&2) {
                            saw_modlist = true;
                            break;
                        }
                    }
                }
            }
            assert!(saw_modlist, "backend must receive client FML|HS ModList");

            framed
                .send(make_legacy_pm(
                    proto,
                    FML_LEGACY_HANDSHAKE_CHANNEL,
                    &encode_legacy_mod_list(&[]),
                    true,
                ))
                .await
                .expect("server modlist");

            // Expect ACK(2) -> send RegistryData(3) -> expect ACK(3) -> send ACK(2) -> expect ACK(4) -> send ACK(3) -> expect ACK(5)
            for outbound in [&[3u8, 0][..], &[0xFF, 2], &[0xFF, 3]] {
                while let Some(Ok(pkt)) = framed.next().await {
                    if pkt.id() == PacketRegistry::serverbound_plugin_message(proto) {
                        if let Ok((ch, data)) = decode_plugin_message_payload(pkt.payload(), proto)
                        {
                            if ch == FML_LEGACY_HANDSHAKE_CHANNEL && data.first() == Some(&0xFF) {
                                break;
                            }
                        }
                    }
                }
                framed
                    .send(make_legacy_pm(
                        proto,
                        FML_LEGACY_HANDSHAKE_CHANNEL,
                        outbound,
                        true,
                    ))
                    .await
                    .expect("send fml step");
            }
            while let Some(Ok(pkt)) = framed.next().await {
                if pkt.id() == PacketRegistry::serverbound_plugin_message(proto) {
                    if let Ok((ch, data)) = decode_plugin_message_payload(pkt.payload(), proto) {
                        if ch == FML_LEGACY_HANDSHAKE_CHANNEL && data.first() == Some(&0xFF) {
                            break;
                        }
                    }
                }
            }

            framed
                .send(encode_legacy_join_game(proto, entity_id))
                .await
                .expect("join game");
            while let Some(Ok(_)) = framed.next().await {}
        }

        let b1_listener = TcpListener::bind("127.0.0.1:0").await.expect("b1 bind");
        let b1_addr = b1_listener.local_addr().expect("b1 addr");
        let b2_listener = TcpListener::bind("127.0.0.1:0").await.expect("b2 bind");
        let b2_addr = b2_listener.local_addr().expect("b2 addr");
        tokio::spawn(run_mock_forge_1122(b1_listener, proto, 111));
        tokio::spawn(run_mock_forge_1122(b2_listener, proto, 222));

        let mut servers = HashMap::new();
        servers.insert("forge1".into(), ServerConfig::new(b1_addr.to_string()));
        servers.insert("forge2".into(), ServerConfig::new(b2_addr.to_string()));

        let mut cfg = ProxyConfig {
            servers,
            routing: RoutingConfig {
                try_servers: vec!["forge1".to_string()],
                fallback_enabled: false,
                ..Default::default()
            },
            forwarding: ForwardingConfig {
                mode: ForwardingMode::None,
                secret: "test".to_string(),
                secret_file: None,
            },
            online_mode: false,
            ..Default::default()
        };
        cfg.security.read_timeout_secs = 10;
        cfg.security.login_timeout_secs = 5;
        cfg.security.connection_timeout_secs = 5;

        let shared_cfg = Arc::new(ArcSwap::from_pointee(cfg));
        let router = Arc::new(Router::new(shared_cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let event_bus = Arc::new(EventBus::new());
        let scheduler = Arc::new(Scheduler::new());
        let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
        let limbo_mgr = Arc::new(LimboManager::new());
        let world_id = limbo_mgr
            .worlds()
            .create_world(Dimension::Overworld, 0, 256, None)
            .expect("limbo world");
        let rsa = Arc::new(RsaKeyManager::generate().expect("rsa"));
        let mojang = Arc::new(MojangClient::new("http://127.0.0.1:0"));
        let handler = Arc::new(
            SessionHandler::new(
                shared_cfg,
                router,
                registry.clone(),
                rsa,
                mojang,
                event_bus,
                plugin_mgr,
                None,
            )
            .with_limbo_manager(limbo_mgr.clone()),
        );

        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.expect("p bind");
        let proxy_addr = proxy_listener.local_addr().expect("p addr");
        let h_srv = handler.clone();
        tokio::spawn(async move {
            if let Ok((sock, peer)) = proxy_listener.accept().await {
                let _ = h_srv.handle_connection(sock, peer).await;
            }
        });

        let stream = TcpStream::connect(proxy_addr).await.expect("connect proxy");
        let mut client = Framed::new(stream, MinecraftCodec::new());
        let hs = HandshakePacket {
            protocol_version: proto,
            server_address: "forge1.test\0FML\0".to_string(),
            server_port: proxy_addr.port(),
            next_state: NextState::Login,
        };
        client
            .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
            .await
            .expect("send hs");
        let ls = LoginStartPacket {
            username: "LimboForge".to_string(),
            player_uuid: None,
            player_key: None,
        };
        client
            .send(RawPacket::new(LoginStartPacket::PACKET_ID, ls.encode()))
            .await
            .expect("send ls");
        loop {
            let pkt = timeout(Duration::from_secs(2), client.next())
                .await
                .expect("t succ")
                .expect("s succ")
                .expect("ok succ");
            if pkt.id() == SetCompressionPacket::PACKET_ID {
                let sc = SetCompressionPacket::decode(pkt.payload().clone()).expect("comp");
                client.codec_mut().set_compression(Some(sc.threshold));
            } else if pkt.id() == LoginSuccessPacket::PACKET_ID {
                break;
            }
        }

        async fn complete_client_fml(
            client: &mut Framed<TcpStream, MinecraftCodec>,
            proto: i32,
        ) -> (bool, i32) {
            let mut saw_reset = false;
            let pm_cb = PacketRegistry::clientbound_plugin_message(proto);
            let join_id = PacketRegistry::clientbound_game_join(proto);
            while let Some(Ok(pkt)) = timeout(Duration::from_secs(3), client.next())
                .await
                .expect("fml step timeout")
            {
                if pkt.id() == join_id {
                    let s = &pkt.payload()[..];
                    let eid = i32::from_be_bytes([s[0], s[1], s[2], s[3]]);
                    return (saw_reset, eid);
                }
                if pkt.id() == pm_cb {
                    if let Ok((ch, data)) = decode_plugin_message_payload(pkt.payload(), proto) {
                        if ch == FML_LEGACY_HANDSHAKE_CHANNEL {
                            match data.first().copied() {
                                Some(0xFE) => saw_reset = true,
                                Some(0) => {
                                    client
                                        .send(make_legacy_pm(
                                            proto,
                                            FML_LEGACY_HANDSHAKE_CHANNEL,
                                            &[1, 2],
                                            false,
                                        ))
                                        .await
                                        .expect("client hello");
                                    client
                                        .send(make_legacy_pm(
                                            proto,
                                            FML_LEGACY_HANDSHAKE_CHANNEL,
                                            &encode_legacy_mod_list(&[("examplemod", "1.0")]),
                                            false,
                                        ))
                                        .await
                                        .expect("client modlist");
                                }
                                Some(2) => {
                                    client
                                        .send(make_legacy_pm(
                                            proto,
                                            FML_LEGACY_HANDSHAKE_CHANNEL,
                                            &[0xFF, 2],
                                            false,
                                        ))
                                        .await
                                        .expect("ack 2");
                                }
                                Some(3) => {
                                    client
                                        .send(make_legacy_pm(
                                            proto,
                                            FML_LEGACY_HANDSHAKE_CHANNEL,
                                            &[0xFF, 3],
                                            false,
                                        ))
                                        .await
                                        .expect("ack 3");
                                }
                                Some(0xFF) if data.get(1) == Some(&2) => {
                                    client
                                        .send(make_legacy_pm(
                                            proto,
                                            FML_LEGACY_HANDSHAKE_CHANNEL,
                                            &[0xFF, 4],
                                            false,
                                        ))
                                        .await
                                        .expect("ack 4");
                                }
                                Some(0xFF) if data.get(1) == Some(&3) => {
                                    client
                                        .send(make_legacy_pm(
                                            proto,
                                            FML_LEGACY_HANDSHAKE_CHANNEL,
                                            &[0xFF, 5],
                                            false,
                                        ))
                                        .await
                                        .expect("ack 5");
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            panic!("stream closed before JoinGame");
        }

        // Complete initial FML|HS with forge1
        let (_reset1, eid1) = complete_client_fml(&mut client, proto).await;
        assert_eq!(eid1, 111);
        let player_uuid = registry.get_by_username("LimboForge").expect("player").uuid;

        // Transfer Forge 1.12.2 player from Play -> Limbo and check HandshakeReset + 3-packet switch
        assert!(limbo_mgr.spawn_player(
            Some(&registry),
            player_uuid,
            world_id,
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0),
            GameMode::Adventure,
        ));

        let pm_cb = PacketRegistry::clientbound_plugin_message(proto);
        let join_id = PacketRegistry::clientbound_game_join(proto);
        let respawn_id = PacketRegistry::clientbound_respawn(proto);
        let mut saw_limbo_reset = false;
        let mut limbo_seq = Vec::new();
        while let Some(Ok(pkt)) = timeout(Duration::from_secs(3), client.next())
            .await
            .expect("limbo pkt timeout")
        {
            if pkt.id() == pm_cb {
                if let Ok((ch, data)) = decode_plugin_message_payload(pkt.payload(), proto) {
                    if ch == FML_LEGACY_HANDSHAKE_CHANNEL && data.first() == Some(&0xFE) {
                        saw_limbo_reset = true;
                    }
                }
            } else if pkt.id() == join_id || pkt.id() == respawn_id {
                limbo_seq.push(pkt.id());
                if limbo_seq.len() == 3 {
                    break;
                }
            }
        }
        assert!(
            saw_limbo_reset,
            "Play -> Limbo must send FML|HS HandshakeReset (0xFE)"
        );
        assert_eq!(
            limbo_seq,
            vec![join_id, respawn_id, respawn_id],
            "Forge -> Limbo must emit 3-packet [JoinGame, Respawn, Respawn]"
        );

        // Release from Play Limbo -> forge2 and confirm fresh 6-step FML|HS completes cleanly
        // (client already received HandshakeReset on departing forge1 into Limbo).
        tokio::time::sleep(Duration::from_millis(50)).await;
        let handle = limbo_mgr.session(&player_uuid).expect("limbo session");
        assert!(handle.release_to_server(Some("forge2".to_string())));

        let (reset2, eid2) = complete_client_fml(&mut client, proto).await;
        assert!(
            !reset2,
            "No redundant reset needed when client was already reset entering Limbo"
        );
        assert_eq!(eid2, 222);

        // Verify Login Limbo (first_join -> Vanilla) marks client Complete so release to Forge emits HandshakeReset
        let mut login_limbo_state = LegacyForgeSessionState::default();
        login_limbo_state.configure_from_connection_type(&ConnectionType::LegacyForge, proto);
        assert!(login_limbo_state.on_initial_join_game().is_empty());
        assert!(!login_limbo_state.on_depart_for_new_server(proto));
        assert!(login_limbo_state
            .on_clientbound_fml_hs(&[0x00, 0x02], proto)
            .expect("server hello after login limbo"));
    }

    #[tokio::test]
    async fn test_initial_config_isolates_packets_and_dispatches_cookie_and_rp_events() {
        let proto = 766; // 1.20.5 (Config state supports ClientSettings, CustomPayload, CookieResponse, ResourcePackResponse)
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
        let client_addr = client_listener.local_addr().expect("c addr");
        let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
        let backend_addr = backend_listener.local_addr().expect("b addr");

        let (client_end, client_acc, backend_end, backend_acc) = tokio::join!(
            TcpStream::connect(client_addr),
            client_listener.accept(),
            TcpStream::connect(backend_addr),
            backend_listener.accept(),
        );
        let mut client_stream = Framed::new(client_end.expect("c"), MinecraftCodec::new());
        let (proxy_client_raw, _) = client_acc.expect("pc");
        let mut proxy_client_framed =
            Framed::new(DynamicStream::new(proxy_client_raw), MinecraftCodec::new());
        let mut proxy_backend_framed = Framed::new(backend_end.expect("pb"), MinecraftCodec::new());
        let (backend_raw, _) = backend_acc.expect("b");
        let mut backend_stream = Framed::new(backend_raw, MinecraftCodec::new());

        let shared_cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig::default()));
        let router = Arc::new(Router::new(shared_cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let event_bus = Arc::new(EventBus::new());
        let scheduler = Arc::new(Scheduler::new());
        let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
        let cmd_engine = Arc::new(CommandEngine::new(
            shared_cfg.clone(),
            router.clone(),
            registry.clone(),
            plugin_mgr.clone(),
        ));
        let pm_handler = Arc::new(PluginMessageHandler::new(router.clone(), registry.clone()));
        let rsa_key = Arc::new(RsaKeyManager::generate().expect("rsa"));
        let mojang = Arc::new(MojangClient::default());

        let cookie_events = Arc::new(AtomicUsize::new(0));
        let rp_events = Arc::new(AtomicUsize::new(0));
        let ce = cookie_events.clone();
        let re = rp_events.clone();
        event_bus
            .register_sync(0, move |ev| match ev {
                ProxyEvent::CookieReceive { key, .. } if key == "test:cookie" => {
                    ce.fetch_add(1, Ordering::SeqCst);
                }
                ProxyEvent::ResourcePackResponse { status, .. } if *status == 3 => {
                    re.fetch_add(1, Ordering::SeqCst);
                }
                _ => {}
            })
            .await;

        let tracker = SessionStateTracker::new();
        tracker.set_already_in_play(false);
        let mut srv = BackendServer::new("neoforge".into(), backend_addr.to_string(), false, None);
        let profile = test_profile("ConfigIsoBot");
        let (_session_tx, session_rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

        let bridge = tokio::spawn(async move {
            let ctx = BridgeContext {
                current_server: &mut srv,
                profile: &profile,
                client_addr,
                protocol_version: proto,
                is_switching: Arc::new(AtomicBool::new(false)),
                tracker: &tracker,
                forge_token: Some("\0FORGE\0".to_string()),
            };
            let _ = run_play_bridge(
                shared_cfg,
                router,
                registry,
                event_bus,
                cmd_engine,
                pm_handler,
                plugin_mgr,
                None,
                rsa_key,
                mojang,
                &mut proxy_client_framed,
                &mut proxy_backend_framed,
                ctx,
                session_rx,
            )
            .await;
        });

        // 1. Before backend sends any Config packet (`saw_backend_config == false`), client sends
        // Config ClientInformation and Config CustomPayload ("neoforge:client_hello").
        let settings_pkt = encode_serverbound_client_settings("en_us", 10, proto, true);
        let nf_payload = encode_plugin_message_payload("neoforge:client_hello", b"nf-init", proto)
            .expect("encode nf");
        let nf_pkt = RawPacket::new(
            PacketRegistry::serverbound_config_plugin_message(proto),
            nf_payload,
        );
        client_stream
            .send(settings_pkt)
            .await
            .expect("send settings");
        client_stream.send(nf_pkt).await.expect("send nf");

        let b1 = timeout(Duration::from_secs(2), backend_stream.next())
            .await
            .expect("b1 t")
            .expect("b1 s")
            .expect("b1 ok");
        assert_eq!(
            b1.id(),
            PacketRegistry::serverbound_config_client_settings(proto)
        );
        let b2 = timeout(Duration::from_secs(2), backend_stream.next())
            .await
            .expect("b2 t")
            .expect("b2 s")
            .expect("b2 ok");
        assert_eq!(
            b2.id(),
            PacketRegistry::serverbound_config_plugin_message(proto)
        );

        // 2. Backend sends a Config CustomPayload + CookieRequest -> sets `saw_backend_config = true`.
        let cb_pm = RawPacket::new(
            PacketRegistry::clientbound_config_plugin_message(proto),
            encode_plugin_message_payload("neoforge:server_hello", b"srv-ok", proto).expect("enc"),
        );
        backend_stream.send(cb_pm).await.expect("send cb pm");
        let _c1 = timeout(Duration::from_secs(2), client_stream.next())
            .await
            .expect("c1 t")
            .expect("c1 s")
            .expect("c1 ok");

        let cookie_req_id = PacketRegistry::clientbound_cookie_request(proto, true).expect("creq");
        backend_stream
            .send(RawPacket::new(
                cookie_req_id,
                CookieRequestPacket {
                    key: "test:cookie".to_string(),
                }
                .encode(),
            ))
            .await
            .expect("send cookie req");
        let _c2 = timeout(Duration::from_secs(2), client_stream.next())
            .await
            .expect("c2 t")
            .expect("c2 s")
            .expect("c2 ok");

        // 3. Client sends Config CookieResponse and Config ResourcePackResponse -> events fire & packets forward!
        let cookie_resp_id =
            PacketRegistry::serverbound_cookie_response(proto, true).expect("crsp");
        client_stream
            .send(RawPacket::new(
                cookie_resp_id,
                CookieResponsePacket {
                    key: "test:cookie".to_string(),
                    payload: Some(vec![1, 2, 3]),
                }
                .encode(),
            ))
            .await
            .expect("send cookie resp");

        let rp_resp_id =
            PacketRegistry::serverbound_resource_pack_response(proto, true).expect("rprsp");
        let mut rp_buf = BytesMut::new();
        rp_buf.extend_from_slice(Uuid::new_v4().as_bytes());
        write_varint(&mut rp_buf, 3);
        client_stream
            .send(RawPacket::new(rp_resp_id, rp_buf.freeze()))
            .await
            .expect("send rp resp");

        let b3 = timeout(Duration::from_secs(2), backend_stream.next())
            .await
            .expect("b3 t")
            .expect("b3 s")
            .expect("b3 ok");
        assert_eq!(b3.id(), cookie_resp_id);
        let b4 = timeout(Duration::from_secs(2), backend_stream.next())
            .await
            .expect("b4 t")
            .expect("b4 s")
            .expect("b4 ok");
        assert_eq!(b4.id(), rp_resp_id);

        assert_eq!(cookie_events.load(Ordering::SeqCst), 1);
        assert_eq!(rp_events.load(Ordering::SeqCst), 1);

        // 4. Finish configuration -> exits initial config cleanly
        let ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
        client_stream
            .send(RawPacket::new(ack_id, Bytes::new()))
            .await
            .expect("send ack");
        let b5 = timeout(Duration::from_secs(2), backend_stream.next())
            .await
            .expect("b5 t")
            .expect("b5 s")
            .expect("b5 ok");
        assert_eq!(b5.id(), ack_id);

        drop(client_stream);
        drop(backend_stream);
        let _ = bridge.await;
    }

    #[tokio::test]
    async fn test_switch_bridge_preserves_custom_pm_and_rewrites_brand() {
        let proto = 340; // 1.12.2
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
        let client_addr = client_listener.local_addr().expect("c addr");
        let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
        let backend_addr = backend_listener.local_addr().expect("b addr");

        let (client_end, client_acc, backend_end, backend_acc) = tokio::join!(
            TcpStream::connect(client_addr),
            client_listener.accept(),
            TcpStream::connect(backend_addr),
            backend_listener.accept(),
        );
        let mut client_stream = Framed::new(client_end.expect("c"), MinecraftCodec::new());
        let (proxy_client_raw, _) = client_acc.expect("pc");
        let mut proxy_client_framed =
            Framed::new(DynamicStream::new(proxy_client_raw), MinecraftCodec::new());
        let mut proxy_backend_framed = Framed::new(backend_end.expect("pb"), MinecraftCodec::new());
        let (backend_raw, _) = backend_acc.expect("b");
        let mut backend_stream = Framed::new(backend_raw, MinecraftCodec::new());

        let mut brand_payload = BytesMut::new();
        write_string(&mut brand_payload, "Paper");
        backend_stream
            .send(make_legacy_pm(proto, "MC|Brand", &brand_payload, true))
            .await
            .expect("send brand");
        backend_stream
            .send(make_legacy_pm(proto, "mod:sync", b"custom-data", true))
            .await
            .expect("send mod");
        backend_stream
            .send(make_legacy_pm(proto, "BungeeCord", b"spoof", true))
            .await
            .expect("send bungee");
        backend_stream
            .send(encode_legacy_join_game(proto, 77))
            .await
            .expect("send join");

        let tracker = SessionStateTracker::new();
        tracker.set_already_in_play(true);
        let mut srv = BackendServer::new("old".into(), "127.0.0.1:1".into(), false, None);
        let profile = test_profile("SwitchPmBot");
        let params = SwitchParams {
            current_server: &mut srv,
            profile: &profile,
            client_addr,
            protocol_version: proto,
            target_name: "new",
            is_switching: Arc::new(AtomicBool::new(true)),
            tracker: &tracker,
            forge_token: None,
        };

        do_safe_legacy_forge_switch(
            &mut proxy_client_framed,
            None,
            &mut proxy_backend_framed,
            &params,
            None,
        )
        .await
        .expect("switch succeeds");

        let mut channels = Vec::new();
        let mut saw_join = false;
        let mut saw_respawn = false;
        let pm_id = PacketRegistry::clientbound_plugin_message(proto);
        let join_id = PacketRegistry::clientbound_game_join(proto);
        let respawn_id = PacketRegistry::clientbound_respawn(proto);
        while !(saw_join && saw_respawn) {
            let pkt = timeout(Duration::from_secs(2), client_stream.next())
                .await
                .expect("read t")
                .expect("stream")
                .expect("ok");
            if pkt.id() == pm_id {
                let (ch, data) = decode_plugin_message_payload(pkt.payload(), proto).expect("dec");
                channels.push((ch, data));
            } else if pkt.id() == join_id {
                saw_join = true;
            } else if pkt.id() == respawn_id {
                saw_respawn = true;
            }
        }
        assert!(saw_join && saw_respawn);
        assert_eq!(
            channels.len(),
            2,
            "BungeeCord must be dropped while Brand + mod:sync remain"
        );
        assert_eq!(channels[0].0, "MC|Brand");
        let mut brand_slice = &channels[0].1[..];
        let rewritten_brand = mc_protocol::read_string(&mut brand_slice, 128).expect("brand str");
        assert_eq!(rewritten_brand, "Thredox <- Paper");
        assert_eq!(channels[1].0, "mod:sync");
        assert_eq!(channels[1].1.as_ref(), b"custom-data");
    }
}
