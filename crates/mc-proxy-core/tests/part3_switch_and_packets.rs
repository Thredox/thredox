use arc_swap::ArcSwap;
use bytes::{BufMut, Bytes, BytesMut};
use futures_util::sink::Sink;
use futures_util::{SinkExt, StreamExt};
use mc_config::{
    ConfigurationSwitchMode, ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig,
    ServerConfig,
};
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{
    json_to_anonymous_nbt, read_string, write_string, write_varint, ChatCompletionAction,
    ClientboundPostEffectsPacket, ClientboundSoundEntityPacket, ClientboundStopSoundPacket,
    ConnectionState, CookieRequestPacket, CookieResponsePacket, DialogClearPacket,
    DialogShowPacket, MinecraftCodec, PacketRegistry, PingIdentifyPacket,
    PlayerChatCompletionPacket, RawPacket, ServerDataDescription, ServerDataIcon, ServerDataPacket,
    ServerboundPlayerLoadedPacket, SoundReference,
};
use mc_proxy_core::crypto_stream::DynamicStream;
use mc_proxy_core::error::ProxyError;
use mc_proxy_core::event::EventBus;
use mc_proxy_core::plugin::PluginManager;
use mc_proxy_core::registry::SessionRegistry;
use mc_proxy_core::router::{BackendServer, Router};
use mc_proxy_core::scheduler::Scheduler;
use mc_proxy_core::session::play_phase::{run_play_bridge_with_handler, BridgeContext};
use mc_proxy_core::session::state_tracker::SessionStateTracker;
use mc_proxy_core::session::switch::{try_switch_server, SwitchParams};
use mc_proxy_core::session::{
    bridge_server_data_packet, encode_serverbound_client_settings, track_clientbound_play_packet,
    SessionHandler,
};
use serde_json::json;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::{timeout, Duration};
use tokio_util::codec::Framed;
use uuid::Uuid;

#[derive(Default)]
struct CollectSink {
    packets: Vec<RawPacket>,
}

impl Sink<RawPacket> for CollectSink {
    type Error = mc_protocol::ProtocolError;

    fn poll_ready(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn start_send(mut self: Pin<&mut Self>, item: RawPacket) -> Result<(), Self::Error> {
        self.packets.push(item);
        Ok(())
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }
}

fn build_test_session_and_cfg(
    old_addr: std::net::SocketAddr,
    target_addr: std::net::SocketAddr,
    switch_mode: ConfigurationSwitchMode,
) -> (Arc<SessionHandler>, Arc<EventBus>) {
    let mut servers = HashMap::new();
    servers.insert("hub".to_string(), ServerConfig::new(old_addr.to_string()));
    servers.insert(
        "game".to_string(),
        ServerConfig::new(target_addr.to_string()),
    );
    let cfg = ProxyConfig {
        servers,
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            ..Default::default()
        },
        routing: RoutingConfig {
            try_servers: vec!["hub".to_string(), "game".to_string()],
            configuration_switch_mode: switch_mode,
            ..Default::default()
        },
        ..Default::default()
    };
    let shared_cfg = Arc::new(ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(shared_cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_manager = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
    let rsa_key = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
    let mojang = Arc::new(mc_proxy_core::mojang::MojangClient::default());
    let session = Arc::new(SessionHandler::new(
        shared_cfg,
        router,
        registry,
        rsa_key,
        mojang,
        event_bus.clone(),
        plugin_manager,
        None,
    ));
    (session, event_bus)
}

fn minimal_join_game_payload(proto: i32) -> Bytes {
    let mut jg = BytesMut::new();
    jg.put_i32(77); // entity id
    jg.put_u8(0); // hardcore
    if proto < 764 {
        jg.put_u8(0); // gamemode
        jg.put_i8(-1); // prev gamemode
    }
    write_varint(&mut jg, 1);
    write_string(&mut jg, "minecraft:overworld");
    if proto < 764 {
        jg.put_slice(&[0x0A, 0x00]); // registry codec for 1.16-1.20.1
        write_string(&mut jg, "minecraft:overworld");
        write_string(&mut jg, "minecraft:overworld");
        jg.put_i64(0);
        write_varint(&mut jg, 20);
        write_varint(&mut jg, 10);
        write_varint(&mut jg, 10);
        jg.put_u8(0);
        jg.put_u8(1);
        jg.put_u8(0);
        jg.put_u8(0);
    } else {
        write_varint(&mut jg, 20);
        write_varint(&mut jg, 10);
        write_varint(&mut jg, 10);
        jg.put_u8(0);
        jg.put_u8(1);
        jg.put_u8(0);
        if proto >= 766 {
            jg.put_u8(0); // doLimitedCrafting
            write_varint(&mut jg, 0); // dimension type id
        } else {
            write_string(&mut jg, "minecraft:overworld");
        }
        write_string(&mut jg, "minecraft:overworld");
        jg.put_i64(0);
        jg.put_u8(0);
        jg.put_i8(-1);
        jg.put_u8(0);
        jg.put_u8(0);
        jg.put_u8(0);
        write_varint(&mut jg, 0);
        if proto >= 765 {
            jg.put_u8(1); // enforcesSecureChat
        }
    }
    jg.freeze()
}

#[tokio::test]
async fn test_strict_config_switch_1_20_4_and_26_3_single_joingame_cleanup_and_replay() {
    for proto in [765, 777] {
        let target_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind target");
        let target_addr = target_listener.local_addr().expect("target addr");
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind client");
        let client_addr = client_listener.local_addr().expect("client addr");
        let old_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind old");
        let old_addr = old_listener.local_addr().expect("old addr");

        let (client_end, client_acc, old_end, _old_acc) = tokio::join!(
            TcpStream::connect(client_addr),
            client_listener.accept(),
            TcpStream::connect(old_addr),
            old_listener.accept(),
        );
        let mut client_stream = Framed::new(client_end.expect("c"), MinecraftCodec::new());
        let (proxy_client_raw, _) = client_acc.expect("pc");
        let mut proxy_client_framed =
            Framed::new(DynamicStream::new(proxy_client_raw), MinecraftCodec::new());
        let mut old_backend_framed = Framed::new(old_end.expect("ob"), MinecraftCodec::new());

        let uuid = Uuid::new_v4();
        let captured_config_packets = Arc::new(Mutex::new(Vec::<RawPacket>::new()));
        let captured_clone = captured_config_packets.clone();

        let mock_target = tokio::spawn(async move {
            let (sock, _) = target_listener.accept().await.expect("accept target");
            let mut framed = Framed::new(sock, MinecraftCodec::new());
            let _hs = framed.next().await.expect("hs").expect("ok");
            let _ls = framed.next().await.expect("ls").expect("ok");

            let mut ls_buf = BytesMut::new();
            mc_protocol::write_uuid(&mut ls_buf, uuid);
            write_string(&mut ls_buf, "StrictTester");
            write_varint(&mut ls_buf, 0);
            let ls_id = 0x02;
            framed
                .send(RawPacket::new(ls_id, ls_buf.freeze()))
                .await
                .expect("ls");
            let _ack = framed.next().await.expect("login ack").expect("ok");

            // Send SelectKnownPacks on >= 766 before FinishConfiguration
            if let Some(kp_id) = PacketRegistry::clientbound_select_known_packs(proto) {
                let mut kp = BytesMut::new();
                write_varint(&mut kp, 0);
                framed
                    .send(RawPacket::new(kp_id, kp.freeze()))
                    .await
                    .expect("kp");
            }

            let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
            framed
                .send(RawPacket::new(finish_cfg_id, Bytes::new()))
                .await
                .expect("send finish");

            let finish_ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
            loop {
                let pkt = timeout(Duration::from_secs(2), framed.next())
                    .await
                    .expect("backend wait")
                    .expect("some")
                    .expect("ok");
                let pid = pkt.id();
                captured_clone.lock().expect("lock").push(pkt);
                if pid == finish_ack_id {
                    break;
                }
            }

            // Send ONE authentic JoinGame in Play state
            let join_id = PacketRegistry::clientbound_game_join(proto);
            framed
                .send(RawPacket::new(join_id, minimal_join_game_payload(proto)))
                .await
                .expect("send join");
            tokio::time::sleep(Duration::from_millis(100)).await;
        });

        let start_cfg_id =
            PacketRegistry::clientbound_start_configuration(proto).expect("start cfg");
        let ack_cfg_id =
            PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack cfg");
        let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
        let finish_ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
        let join_id = PacketRegistry::clientbound_game_join(proto);
        let respawn_id = PacketRegistry::clientbound_respawn(proto);
        let bossbar_id = PacketRegistry::clientbound_bossbar(proto).expect("bb");
        let title_clear_id = PacketRegistry::clientbound_title_clear(proto).expect("tc");
        let actionbar_id = PacketRegistry::clientbound_actionbar(proto).expect("ab");
        let obj_id = PacketRegistry::clientbound_scoreboard_objective(proto).expect("obj");
        let tab_rm_id = PacketRegistry::clientbound_player_remove(proto);

        let client_task = tokio::spawn(async move {
            let mut packets = Vec::new();
            while let Ok(Some(Ok(pkt))) =
                timeout(Duration::from_secs(3), client_stream.next()).await
            {
                let pid = pkt.id();
                packets.push(pkt);
                if pid == start_cfg_id {
                    client_stream
                        .send(RawPacket::new(ack_cfg_id, Bytes::new()))
                        .await
                        .expect("send ack cfg");
                } else if Some(pid) == PacketRegistry::clientbound_select_known_packs(proto) {
                    if let Some(sb_kp) = PacketRegistry::serverbound_select_known_packs(proto) {
                        let mut b = BytesMut::new();
                        write_varint(&mut b, 0);
                        client_stream
                            .send(RawPacket::new(sb_kp, b.freeze()))
                            .await
                            .expect("send sb kp");
                    }
                } else if pid == finish_cfg_id {
                    client_stream
                        .send(RawPacket::new(finish_ack_id, Bytes::new()))
                        .await
                        .expect("send finish ack");
                } else if pid == join_id {
                    // Drain final SystemChat and exit cleanly
                    while let Ok(Some(Ok(extra))) =
                        timeout(Duration::from_millis(150), client_stream.next()).await
                    {
                        packets.push(extra);
                    }
                    break;
                }
            }
            packets
        });

        let (session, _bus) =
            build_test_session_and_cfg(old_addr, target_addr, ConfigurationSwitchMode::Strict);
        let tracker = SessionStateTracker::new();
        tracker.bossbars.lock().expect("bb").push(Uuid::new_v4());
        tracker.track_player(Uuid::new_v4());
        tracker.track_scoreboard_objective("old_obj".to_string());
        tracker
            .clientside_channels
            .lock()
            .expect("ch")
            .insert("custom:ui".to_string());
        tracker
            .clientside_channels
            .lock()
            .expect("ch")
            .insert("proxy:sync".to_string());
        tracker.set_client_brand("minecraft:brand".to_string(), "fabric".to_string());
        let settings = encode_serverbound_client_settings("tr_TR", 12, proto, true);
        tracker.set_client_settings(settings.payload().clone());

        let mut current_server =
            BackendServer::new("hub".to_string(), old_addr.to_string(), false, None);
        let profile = PlayerProfile {
            id: uuid,
            name: "StrictTester".to_string(),
            properties: vec![],
        };
        let params = SwitchParams {
            current_server: &mut current_server,
            profile: &profile,
            client_addr,
            protocol_version: proto,
            target_name: "game",
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker,
            forge_token: None,
        };

        try_switch_server(
            &session,
            &mut proxy_client_framed,
            &mut old_backend_framed,
            params,
        )
        .await
        .expect("strict switch ok");
        drop(proxy_client_framed);

        let client_pkts = client_task.await.expect("client task");
        let _ = mock_target.await;

        let join_count = client_pkts.iter().filter(|p| p.id() == join_id).count();
        let respawn_count = client_pkts.iter().filter(|p| p.id() == respawn_id).count();
        assert_eq!(
            join_count, 1,
            "strict_config (proto {proto}) must deliver exact 1 JoinGame"
        );
        assert_eq!(
            respawn_count, 0,
            "strict_config (proto {proto}) must NOT inject Respawn"
        );
        assert!(
            client_pkts.iter().any(|p| p.id() == bossbar_id),
            "must clear old BossBar"
        );
        assert!(
            client_pkts.iter().any(|p| p.id() == title_clear_id),
            "must clear Title"
        );
        assert!(
            client_pkts.iter().any(|p| p.id() == actionbar_id),
            "must clear ActionBar"
        );
        assert!(
            client_pkts.iter().any(|p| p.id() == tab_rm_id),
            "must clear TabList"
        );
        assert!(
            client_pkts.iter().any(|p| p.id() == obj_id),
            "must clear Scoreboard"
        );

        let backend_pkts = captured_config_packets.lock().expect("lock");
        let cfg_pm_id = PacketRegistry::serverbound_config_plugin_message(proto);
        let cfg_cs_id = PacketRegistry::serverbound_config_client_settings(proto);

        let mut got_channels = false;
        let mut got_brand = false;
        let mut got_settings = false;
        for pkt in backend_pkts.iter() {
            if pkt.id() == cfg_pm_id {
                let mut s = &pkt.payload()[..];
                if let Ok(ch) = read_string(&mut s, 64) {
                    if ch == "minecraft:register" {
                        let list = String::from_utf8_lossy(s);
                        if list.contains("custom:ui") && list.contains("proxy:sync") {
                            got_channels = true;
                        }
                    } else if ch == "minecraft:brand"
                        && read_string(&mut s, 64).ok().as_deref() == Some("fabric")
                    {
                        got_brand = true;
                    }
                }
            } else if pkt.id() == cfg_cs_id {
                got_settings = true;
            }
        }
        assert!(
            got_channels,
            "new backend must receive replayed channels on proto {proto}"
        );
        assert!(
            got_brand,
            "new backend must receive replayed client_brand on proto {proto}"
        );
        assert!(
            got_settings,
            "new backend must receive replayed ClientSettings on proto {proto}"
        );
    }
}

#[tokio::test]
async fn test_legacy_inplay_disconnect_bridging_and_channel_brand_replay() {
    // Part A: Backend Config Disconnect in 26.3 InPlay mode returns clean BackendHandshakeFailed + reason
    {
        let proto = 777;
        let target_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind target");
        let target_addr = target_listener.local_addr().expect("target addr");
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind client");
        let client_addr = client_listener.local_addr().expect("client addr");
        let old_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind old");
        let old_addr = old_listener.local_addr().expect("old addr");

        let (_c, client_acc, old_end, _oa) = tokio::join!(
            TcpStream::connect(client_addr),
            client_listener.accept(),
            TcpStream::connect(old_addr),
            old_listener.accept(),
        );
        let mut proxy_client_framed = Framed::new(
            DynamicStream::new(client_acc.expect("pc").0),
            MinecraftCodec::new(),
        );
        let mut old_backend_framed = Framed::new(old_end.expect("ob"), MinecraftCodec::new());
        let uuid = Uuid::new_v4();

        tokio::spawn(async move {
            let (sock, _) = target_listener.accept().await.expect("accept");
            let mut framed = Framed::new(sock, MinecraftCodec::new());
            let _hs = framed.next().await;
            let _ls = framed.next().await;
            let mut ls_buf = BytesMut::new();
            mc_protocol::write_uuid(&mut ls_buf, uuid);
            write_string(&mut ls_buf, "DropTest");
            write_varint(&mut ls_buf, 0);
            framed
                .send(RawPacket::new(0x02, ls_buf.freeze()))
                .await
                .expect("ls");
            let _ack = framed.next().await;
            let disc_id = PacketRegistry::clientbound_disconnect_for_state(
                ConnectionState::Configuration,
                proto,
            );
            let nbt = json_to_anonymous_nbt(&json!({ "text": "Server full for VIPs" }), proto);
            framed
                .send(RawPacket::new(disc_id, nbt))
                .await
                .expect("disc");
        });

        let (session, _bus) =
            build_test_session_and_cfg(old_addr, target_addr, ConfigurationSwitchMode::InPlay);
        let tracker = SessionStateTracker::new();
        let mut current_server =
            BackendServer::new("hub".to_string(), old_addr.to_string(), false, None);
        let profile = PlayerProfile {
            id: uuid,
            name: "DropTest".to_string(),
            properties: vec![],
        };
        let params = SwitchParams {
            current_server: &mut current_server,
            profile: &profile,
            client_addr,
            protocol_version: proto,
            target_name: "game",
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker,
            forge_token: None,
        };
        let err = try_switch_server(
            &session,
            &mut proxy_client_framed,
            &mut old_backend_framed,
            params,
        )
        .await
        .expect_err("must return clean disconnect error");
        match err {
            ProxyError::BackendHandshakeFailed(reason) => {
                assert!(
                    reason.contains("Server full for VIPs"),
                    "unexpected kick reason: {reason}"
                );
            }
            other => panic!("expected BackendHandshakeFailed, got {other:?}"),
        }
    }

    // Part B: 26.3 InPlay switch bridges ResourcePackPush, CookieRequest/CookieResponse,
    // consumes RegistryData safely without raw leak, and replays channels + brand in Play!
    {
        let proto = 777;
        let target_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind target");
        let target_addr = target_listener.local_addr().expect("target addr");
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind client");
        let client_addr = client_listener.local_addr().expect("client addr");
        let old_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind old");
        let old_addr = old_listener.local_addr().expect("old addr");

        let (client_end, client_acc, old_end, _oa) = tokio::join!(
            TcpStream::connect(client_addr),
            client_listener.accept(),
            TcpStream::connect(old_addr),
            old_listener.accept(),
        );
        let mut client_stream = Framed::new(client_end.expect("c"), MinecraftCodec::new());
        let mut proxy_client_framed = Framed::new(
            DynamicStream::new(client_acc.expect("pc").0),
            MinecraftCodec::new(),
        );
        let mut old_backend_framed = Framed::new(old_end.expect("ob"), MinecraftCodec::new());
        let uuid = Uuid::new_v4();

        let backend_received_cookie_resp = Arc::new(AtomicBool::new(false));
        let backend_received_rp_resp = Arc::new(AtomicBool::new(false));
        let backend_play_replay = Arc::new(Mutex::new(Vec::<RawPacket>::new()));
        let cr_flag = backend_received_cookie_resp.clone();
        let rp_flag = backend_received_rp_resp.clone();
        let play_replay_clone = backend_play_replay.clone();

        let mock_target = tokio::spawn(async move {
            let (sock, _) = target_listener.accept().await.expect("accept");
            let mut framed = Framed::new(sock, MinecraftCodec::new());
            let _hs = framed.next().await.expect("hs").expect("ok");
            let _ls = framed.next().await.expect("ls").expect("ok");

            let mut ls_buf = BytesMut::new();
            mc_protocol::write_uuid(&mut ls_buf, uuid);
            write_string(&mut ls_buf, "InPlayBridge");
            write_varint(&mut ls_buf, 0);
            framed
                .send(RawPacket::new(0x02, ls_buf.freeze()))
                .await
                .expect("ls");
            let _ack = framed.next().await.expect("ack").expect("ok");

            // Send RegistryData in Config (must NOT corrupt Play client!)
            let mut reg_buf = BytesMut::new();
            write_string(&mut reg_buf, "minecraft:dimension_type");
            write_varint(&mut reg_buf, 0);
            framed
                .send(RawPacket::new(
                    PacketRegistry::clientbound_registry_data(proto),
                    reg_buf.freeze(),
                ))
                .await
                .expect("reg data");

            // Send Config Ping and expect Pong
            framed
                .send(RawPacket::new(
                    PacketRegistry::clientbound_config_ping(proto),
                    PingIdentifyPacket { id: 9001 }.encode(),
                ))
                .await
                .expect("cfg ping");
            let pong = framed.next().await.expect("pong").expect("ok");
            assert_eq!(pong.id(), PacketRegistry::serverbound_config_ping(proto));

            // Send Config CookieRequest and expect Config CookieResponse
            let ck_req = CookieRequestPacket {
                key: "thredox:token".to_string(),
            };
            framed
                .send(RawPacket::new(
                    PacketRegistry::clientbound_cookie_request(proto, true).expect("cr"),
                    ck_req.encode(),
                ))
                .await
                .expect("send ck req");
            let ck_resp = timeout(Duration::from_secs(2), framed.next())
                .await
                .expect("wait ck resp")
                .expect("some")
                .expect("ok");
            if ck_resp.id() == PacketRegistry::serverbound_cookie_response(proto, true).expect("cr")
            {
                cr_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }

            // Send Config ResourcePackPush and expect Config ResourcePackResponse
            let rp_id = Uuid::new_v4();
            let mut rp_buf = BytesMut::new();
            mc_protocol::write_uuid(&mut rp_buf, rp_id);
            write_string(&mut rp_buf, "https://example.invalid/pack.zip");
            write_string(&mut rp_buf, "0123456789abcdef");
            rp_buf.put_u8(0); // not forced
            rp_buf.put_u8(0); // no prompt
            framed
                .send(RawPacket::new(
                    PacketRegistry::clientbound_resource_pack_push(proto, true).expect("rp"),
                    rp_buf.freeze(),
                ))
                .await
                .expect("send rp push");
            let rp_resp = timeout(Duration::from_secs(2), framed.next())
                .await
                .expect("wait rp resp")
                .expect("some")
                .expect("ok");
            if rp_resp.id()
                == PacketRegistry::serverbound_resource_pack_response(proto, true).expect("rpr")
            {
                rp_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }

            framed
                .send(RawPacket::new(
                    PacketRegistry::clientbound_finish_configuration(proto),
                    Bytes::new(),
                ))
                .await
                .expect("finish");
            let finish_ack = framed.next().await.expect("finish ack").expect("ok");
            assert_eq!(
                finish_ack.id(),
                PacketRegistry::serverbound_finish_configuration_ack(proto)
            );

            framed
                .send(RawPacket::new(
                    PacketRegistry::clientbound_game_join(proto),
                    minimal_join_game_payload(proto),
                ))
                .await
                .expect("join");

            while let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(250), framed.next()).await {
                play_replay_clone.lock().expect("lock").push(pkt);
            }
        });

        let play_ck_req_id =
            PacketRegistry::clientbound_cookie_request(proto, false).expect("p ck req");
        let play_ck_resp_id =
            PacketRegistry::serverbound_cookie_response(proto, false).expect("p ck resp");
        let play_rp_push_id =
            PacketRegistry::clientbound_resource_pack_push(proto, false).expect("p rp");
        let play_rp_resp_id =
            PacketRegistry::serverbound_resource_pack_response(proto, false).expect("p rpr");
        let join_id = PacketRegistry::clientbound_game_join(proto);

        let client_task = tokio::spawn(async move {
            let mut received_ids = Vec::new();
            while let Ok(Some(Ok(pkt))) =
                timeout(Duration::from_secs(3), client_stream.next()).await
            {
                let pid = pkt.id();
                received_ids.push(pid);
                if pid == play_ck_req_id {
                    let req = CookieRequestPacket::decode(pkt.payload().clone()).expect("ck dec");
                    let resp = CookieResponsePacket {
                        key: req.key,
                        payload: Some(b"ok".to_vec()),
                    };
                    client_stream
                        .send(RawPacket::new(play_ck_resp_id, resp.encode()))
                        .await
                        .expect("send p ck resp");
                } else if pid == play_rp_push_id {
                    let mut s = &pkt.payload()[..];
                    let rp_id = mc_protocol::read_uuid(&mut s).expect("uuid");
                    let mut rb = BytesMut::new();
                    mc_protocol::write_uuid(&mut rb, rp_id);
                    write_varint(&mut rb, 3);
                    client_stream
                        .send(RawPacket::new(play_rp_resp_id, rb.freeze()))
                        .await
                        .expect("send p rp resp");
                } else if pid == join_id {
                    while let Ok(Some(Ok(more))) =
                        timeout(Duration::from_millis(120), client_stream.next()).await
                    {
                        received_ids.push(more.id());
                    }
                    break;
                }
            }
            received_ids
        });

        let (session, _bus) =
            build_test_session_and_cfg(old_addr, target_addr, ConfigurationSwitchMode::InPlay);
        let tracker = SessionStateTracker::new();
        tracker
            .clientside_channels
            .lock()
            .expect("ch")
            .insert("mod:sync".to_string());
        tracker.set_client_brand("minecraft:brand".to_string(), "lunar".to_string());
        let cs = encode_serverbound_client_settings("en_US", 10, proto, false);
        tracker.set_client_settings(cs.payload().clone());

        let mut current_server =
            BackendServer::new("hub".to_string(), old_addr.to_string(), false, None);
        let profile = PlayerProfile {
            id: uuid,
            name: "InPlayBridge".to_string(),
            properties: vec![],
        };
        let params = SwitchParams {
            current_server: &mut current_server,
            profile: &profile,
            client_addr,
            protocol_version: proto,
            target_name: "game",
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker,
            forge_token: None,
        };

        try_switch_server(
            &session,
            &mut proxy_client_framed,
            &mut old_backend_framed,
            params,
        )
        .await
        .expect("inplay switch ok");
        drop(proxy_client_framed);

        let received_ids = client_task.await.expect("client task");
        let _ = mock_target.await;

        assert!(backend_received_cookie_resp.load(std::sync::atomic::Ordering::SeqCst));
        assert!(backend_received_rp_resp.load(std::sync::atomic::Ordering::SeqCst));
        assert!(
            received_ids.contains(&play_ck_req_id),
            "CookieRequest must arrive on Play ID"
        );
        assert!(
            received_ids.contains(&play_rp_push_id),
            "ResourcePackPush must arrive on Play ID"
        );
        assert!(received_ids.contains(&join_id));
        assert!(
            !received_ids.contains(&PacketRegistry::clientbound_registry_data(proto)),
            "Config RegistryData packet ID (0x07) must NOT leak to Play client"
        );

        let replayed = backend_play_replay.lock().expect("lock");
        let play_pm = PacketRegistry::serverbound_plugin_message(proto);
        let mut got_ch = false;
        let mut got_brand = false;
        for pkt in replayed.iter() {
            if pkt.id() == play_pm {
                let mut s = &pkt.payload()[..];
                if let Ok(ch) = read_string(&mut s, 64) {
                    if ch == "minecraft:register" && String::from_utf8_lossy(s) == "mod:sync" {
                        got_ch = true;
                    } else if ch == "minecraft:brand"
                        && read_string(&mut s, 64).ok().as_deref() == Some("lunar")
                    {
                        got_brand = true;
                    }
                }
            }
        }
        assert!(got_ch, "InPlay switch must replay clientside_channels");
        assert!(got_brand, "InPlay switch must replay client_brand");
    }
}

#[tokio::test]
async fn test_1_7_x_scoreboard_objective_tracking_and_cleanup_wire_format() {
    for proto in [4, 5] {
        let tracker = SessionStateTracker::new();
        let obj_id = PacketRegistry::clientbound_scoreboard_objective(proto).expect("1.7 obj id");
        assert_eq!(obj_id, 0x3B);

        // Construct 1.7.x wire layout: name(String), value(String), action(i8)
        // Use a value starting with byte 0x01 ("\\u0001Stats") to verify pre-1.8 parser skips `value` instead of reading `value[0]` as action=REMOVE.
        let mut create = BytesMut::new();
        write_string(&mut create, "sidebar_17");
        write_string(&mut create, "\x01Stats");
        create.put_u8(0); // CREATE
        track_clientbound_play_packet(&tracker, &RawPacket::new(obj_id, create.freeze()), proto);
        assert!(
            tracker
                .scoreboard_objectives
                .lock()
                .expect("lock")
                .contains("sidebar_17"),
            "1.7 ScoreboardObjective CREATE must be tracked for proto {proto}"
        );

        let mut update = BytesMut::new();
        write_string(&mut update, "sidebar_17");
        write_string(&mut update, "\x01UpdatedStats");
        update.put_u8(2); // UPDATE
        track_clientbound_play_packet(&tracker, &RawPacket::new(obj_id, update.freeze()), proto);
        assert!(
            tracker
                .scoreboard_objectives
                .lock()
                .expect("lock")
                .contains("sidebar_17"),
            "1.7 ScoreboardObjective UPDATE must preserve tracking"
        );

        let mut sink = CollectSink::default();
        tracker
            .cleanup_scoreboard(&mut sink, proto)
            .await
            .expect("cleanup");
        assert_eq!(sink.packets.len(), 1);
        let rm_pkt = &sink.packets[0];
        assert_eq!(rm_pkt.id(), obj_id);

        // Verify 1.7 remove wire format: name -> "" (0x00) -> action(1)
        let mut s = &rm_pkt.payload()[..];
        assert_eq!(read_string(&mut s, 64).expect("name"), "sidebar_17");
        assert_eq!(read_string(&mut s, 64).expect("empty value"), "");
        assert_eq!(s, &[1u8]);

        // Also verify REMOVE tracking works cleanly
        let mut remove = BytesMut::new();
        write_string(&mut remove, "temp_obj");
        write_string(&mut remove, "Temp");
        remove.put_u8(0);
        track_clientbound_play_packet(&tracker, &RawPacket::new(obj_id, remove.freeze()), proto);
        let mut rm_wire = BytesMut::new();
        write_string(&mut rm_wire, "temp_obj");
        write_string(&mut rm_wire, "Temp");
        rm_wire.put_u8(1);
        track_clientbound_play_packet(&tracker, &RawPacket::new(obj_id, rm_wire.freeze()), proto);
        assert!(!tracker
            .scoreboard_objectives
            .lock()
            .expect("lock")
            .contains("temp_obj"));
    }
}

#[tokio::test]
async fn test_proxy_handles_server_data_and_player_loaded_live() {
    // 1. Verify ServerDataPacket bridging honors MOTD/favicon policy and preserves enforce_secure_chat
    for proto in [759, 760, 762, 765, 777] {
        let mut cfg = ProxyConfig::default();
        cfg.status.motd = "ProxyBanner".to_string();
        cfg.status.favicon = Some("data:image/png;base64,iVBORw==".to_string());

        let backend_pkt = ServerDataPacket {
            description: Some(if proto >= 765 {
                ServerDataDescription::AnonymousNbt(Bytes::from(json_to_anonymous_nbt(
                    &json!({ "text": "BackendSecretMotd" }),
                    proto,
                )))
            } else {
                ServerDataDescription::Json("{\"text\":\"BackendSecretMotd\"}".to_string())
            }),
            icon: Some(ServerDataIcon::DataUrl(
                "data:image/png;base64,AAAA".to_string(),
            )),
            previews_chat: proto < 761,
            enforce_secure_chat: (760..=765).contains(&proto),
        };
        let raw_id = PacketRegistry::clientbound_server_data(proto).expect("sd id");
        let raw = RawPacket::new(raw_id, backend_pkt.encode(proto));
        let bridged = bridge_server_data_packet(&raw, &cfg, proto).expect("bridged");
        let dec = ServerDataPacket::decode(bridged.payload().clone(), proto).expect("dec");
        assert_eq!(dec.enforce_secure_chat, backend_pkt.enforce_secure_chat);
        assert_eq!(dec.previews_chat, backend_pkt.previews_chat);
        let desc_text = match dec.description.expect("desc") {
            ServerDataDescription::Json(j) => j,
            ServerDataDescription::AnonymousNbt(nbt) => {
                mc_protocol::extract_text_from_nbt(&nbt).expect("text")
            }
        };
        assert!(desc_text.contains("ProxyBanner"));
    }

    // 2. Verify ServerboundPlayerLoadedPacket & ServerDataPacket live through run_play_bridge_with_handler
    let proto = 777;
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let client_addr = client_listener.local_addr().expect("addr");
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let backend_addr = backend_listener.local_addr().expect("addr");

    let (client_raw, server_acc) =
        tokio::join!(TcpStream::connect(client_addr), client_listener.accept());
    let (proxy_backend_raw, backend_acc) =
        tokio::join!(TcpStream::connect(backend_addr), backend_listener.accept());

    let mut client_framed = Framed::new(client_raw.expect("c"), MinecraftCodec::new());
    let mut proxy_client_framed = Framed::new(
        DynamicStream::new(server_acc.expect("pc").0),
        MinecraftCodec::new(),
    );
    let mut proxy_backend_framed =
        Framed::new(proxy_backend_raw.expect("pb"), MinecraftCodec::new());
    let mut backend_framed = Framed::new(backend_acc.expect("b").0, MinecraftCodec::new());

    let (session, _bus) =
        build_test_session_and_cfg(backend_addr, backend_addr, ConfigurationSwitchMode::Strict);
    let mut current_server =
        BackendServer::new("hub".to_string(), backend_addr.to_string(), false, None);
    let profile = PlayerProfile {
        id: Uuid::new_v4(),
        name: "LiveTester".to_string(),
        properties: vec![],
    };
    let tracker = SessionStateTracker::new();
    tracker.set_already_in_play(true);
    let (_tx, rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

    let tracker_clone = tracker.clone();
    let bridge_handle = tokio::spawn(async move {
        let ctx = BridgeContext {
            current_server: &mut current_server,
            profile: &profile,
            client_addr,
            protocol_version: proto,
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker_clone,
            forge_token: None,
        };
        let _ = run_play_bridge_with_handler(
            session,
            &mut proxy_client_framed,
            &mut proxy_backend_framed,
            ctx,
            rx,
        )
        .await;
    });

    // Backend sends ServerDataPacket -> client receives bridged MOTD
    let sd_id = PacketRegistry::clientbound_server_data(proto).expect("sd");
    let sd_pkt = ServerDataPacket {
        description: Some(ServerDataDescription::AnonymousNbt(Bytes::from(
            json_to_anonymous_nbt(&json!({ "text": "RawBackend" }), proto),
        ))),
        icon: None,
        previews_chat: false,
        enforce_secure_chat: false,
    };
    backend_framed
        .send(RawPacket::new(sd_id, sd_pkt.encode(proto)))
        .await
        .expect("send sd");
    let client_sd = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("wait sd")
        .expect("some")
        .expect("ok");
    assert_eq!(client_sd.id(), sd_id);
    let decoded_sd = ServerDataPacket::decode(client_sd.payload().clone(), proto).expect("dec sd");
    let text = match decoded_sd.description.expect("desc") {
        ServerDataDescription::AnonymousNbt(nbt) => {
            mc_protocol::extract_text_from_nbt(&nbt).expect("txt")
        }
        ServerDataDescription::Json(s) => s,
    };
    assert!(
        text.contains("Thredox"),
        "ServerData must apply proxy MOTD: {text}"
    );

    // Client sends ServerboundPlayerLoadedPacket -> proxy sets tracker flag & forwards to backend
    let pl_id = PacketRegistry::serverbound_player_loaded(proto).expect("pl");
    client_framed
        .send(RawPacket::new(
            pl_id,
            ServerboundPlayerLoadedPacket.encode(),
        ))
        .await
        .expect("send loaded");
    let backend_pl = timeout(Duration::from_secs(2), backend_framed.next())
        .await
        .expect("wait loaded")
        .expect("some")
        .expect("ok");
    assert_eq!(backend_pl.id(), pl_id);
    assert!(
        tracker.is_player_loaded(),
        "tracker must record ServerboundPlayerLoaded"
    );

    bridge_handle.abort();
}

#[tokio::test]
async fn test_pre_1_20_2_legacy_inplay_disconnect_resource_pack_and_brand_channel_replay() {
    // 1. Pre-1.20.2 (proto 754) backend Disconnect returns BackendHandshakeFailed with reason
    {
        let proto = 754;
        let target_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind target");
        let target_addr = target_listener.local_addr().expect("target addr");
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind client");
        let client_addr = client_listener.local_addr().expect("client addr");
        let old_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind old");
        let old_addr = old_listener.local_addr().expect("old addr");

        let (client_end, client_acc, old_end, _oa) = tokio::join!(
            TcpStream::connect(client_addr),
            client_listener.accept(),
            TcpStream::connect(old_addr),
            old_listener.accept(),
        );
        let mut client_stream = Framed::new(client_end.expect("c"), MinecraftCodec::new());
        let mut proxy_client_framed = Framed::new(
            DynamicStream::new(client_acc.expect("pc").0),
            MinecraftCodec::new(),
        );
        let mut old_backend_framed = Framed::new(old_end.expect("ob"), MinecraftCodec::new());
        let uuid = Uuid::new_v4();

        tokio::spawn(async move {
            let (sock, _) = target_listener.accept().await.expect("accept");
            let mut framed = Framed::new(sock, MinecraftCodec::new());
            let _hs = framed.next().await;
            let _ls = framed.next().await;
            let mut ls_buf = BytesMut::new();
            mc_protocol::write_uuid(&mut ls_buf, uuid);
            write_string(&mut ls_buf, "Pre120Tester");
            framed
                .send(RawPacket::new(0x02, ls_buf.freeze()))
                .await
                .expect("ls");
            let disc_id =
                PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, proto);
            let mut db = BytesMut::new();
            write_string(&mut db, "{\"text\":\"Legacy backend kick\"}");
            framed
                .send(RawPacket::new(disc_id, db.freeze()))
                .await
                .expect("disc");
        });

        let drain_task = tokio::spawn(async move {
            while let Ok(Some(Ok(_))) =
                timeout(Duration::from_millis(100), client_stream.next()).await
            {}
        });

        let (session, _bus) =
            build_test_session_and_cfg(old_addr, target_addr, ConfigurationSwitchMode::InPlay);
        let tracker = SessionStateTracker::new();
        let mut current_server =
            BackendServer::new("hub".to_string(), old_addr.to_string(), false, None);
        let profile = PlayerProfile {
            id: uuid,
            name: "Pre120Tester".to_string(),
            properties: vec![],
        };
        let params = SwitchParams {
            current_server: &mut current_server,
            profile: &profile,
            client_addr,
            protocol_version: proto,
            target_name: "game",
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker,
            forge_token: None,
        };
        let err = try_switch_server(
            &session,
            &mut proxy_client_framed,
            &mut old_backend_framed,
            params,
        )
        .await
        .expect_err("pre-1.20.2 disconnect must return error");
        match err {
            ProxyError::BackendHandshakeFailed(r) => {
                assert!(r.contains("Legacy backend kick"), "unexpected reason: {r}");
            }
            other => panic!("expected BackendHandshakeFailed, got {other:?}"),
        }
        let _ = drain_task.await;
    }

    // 2. Pre-1.20.2 (proto 754) forwards ResourcePackPush before JoinGame and replays channels + brand
    {
        let proto = 754;
        let target_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind target");
        let target_addr = target_listener.local_addr().expect("target addr");
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind client");
        let client_addr = client_listener.local_addr().expect("client addr");
        let old_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind old");
        let old_addr = old_listener.local_addr().expect("old addr");

        let (client_end, client_acc, old_end, _oa) = tokio::join!(
            TcpStream::connect(client_addr),
            client_listener.accept(),
            TcpStream::connect(old_addr),
            old_listener.accept(),
        );
        let mut client_stream = Framed::new(client_end.expect("c"), MinecraftCodec::new());
        let mut proxy_client_framed = Framed::new(
            DynamicStream::new(client_acc.expect("pc").0),
            MinecraftCodec::new(),
        );
        let mut old_backend_framed = Framed::new(old_end.expect("ob"), MinecraftCodec::new());
        let uuid = Uuid::new_v4();

        let captured = Arc::new(Mutex::new(Vec::<RawPacket>::new()));
        let captured_clone = captured.clone();

        let mock_target = tokio::spawn(async move {
            let (sock, _) = target_listener.accept().await.expect("accept");
            let mut framed = Framed::new(sock, MinecraftCodec::new());
            let _hs = framed.next().await;
            let _ls = framed.next().await;
            let mut ls_buf = BytesMut::new();
            mc_protocol::write_uuid(&mut ls_buf, uuid);
            write_string(&mut ls_buf, "Pre120Replay");
            framed
                .send(RawPacket::new(0x02, ls_buf.freeze()))
                .await
                .expect("ls");

            // Send ResourcePackPush before JoinGame (must not be dropped!)
            let push_id = PacketRegistry::clientbound_resource_pack_push(proto, false).expect("rp");
            let mut rp = BytesMut::new();
            write_string(&mut rp, "https://example.invalid/legacy.zip");
            write_string(&mut rp, "deadbeef");
            framed
                .send(RawPacket::new(push_id, rp.freeze()))
                .await
                .expect("send rp");
            let rp_resp = timeout(Duration::from_secs(2), framed.next())
                .await
                .expect("wait rp resp")
                .expect("some")
                .expect("ok");
            assert_eq!(
                rp_resp.id(),
                PacketRegistry::serverbound_resource_pack_response(proto, false).expect("rpr")
            );

            framed
                .send(RawPacket::new(
                    PacketRegistry::clientbound_game_join(proto),
                    minimal_join_game_payload(proto),
                ))
                .await
                .expect("join");

            while let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(250), framed.next()).await {
                captured_clone.lock().expect("lock").push(pkt);
            }
        });

        let push_id = PacketRegistry::clientbound_resource_pack_push(proto, false).expect("rp");
        let resp_id =
            PacketRegistry::serverbound_resource_pack_response(proto, false).expect("rpr");
        let join_id = PacketRegistry::clientbound_game_join(proto);
        let client_task = tokio::spawn(async move {
            let mut got_rp = false;
            let mut got_join = false;
            while let Ok(Some(Ok(pkt))) =
                timeout(Duration::from_secs(3), client_stream.next()).await
            {
                if pkt.id() == push_id {
                    got_rp = true;
                    let mut rb = BytesMut::new();
                    write_varint(&mut rb, 3);
                    client_stream
                        .send(RawPacket::new(resp_id, rb.freeze()))
                        .await
                        .expect("rpr");
                } else if pkt.id() == join_id {
                    got_join = true;
                }
            }
            (got_rp, got_join)
        });

        let (session, _bus) =
            build_test_session_and_cfg(old_addr, target_addr, ConfigurationSwitchMode::InPlay);
        let tracker = SessionStateTracker::new();
        tracker
            .clientside_channels
            .lock()
            .expect("ch")
            .insert("legacy:chan".to_string());
        tracker.set_client_brand("minecraft:brand".to_string(), "forge".to_string());
        let mut current_server =
            BackendServer::new("hub".to_string(), old_addr.to_string(), false, None);
        let profile = PlayerProfile {
            id: uuid,
            name: "Pre120Replay".to_string(),
            properties: vec![],
        };
        let params = SwitchParams {
            current_server: &mut current_server,
            profile: &profile,
            client_addr,
            protocol_version: proto,
            target_name: "game",
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker,
            forge_token: None,
        };
        try_switch_server(
            &session,
            &mut proxy_client_framed,
            &mut old_backend_framed,
            params,
        )
        .await
        .expect("pre-1.20.2 switch ok");
        drop(proxy_client_framed);

        let (got_rp, got_join) = client_task.await.expect("client task");
        let _ = mock_target.await;
        assert!(got_rp, "pre-1.20.2 ResourcePackPush must reach client");
        assert!(got_join, "pre-1.20.2 JoinGame must reach client");

        let replayed = captured.lock().expect("lock");
        let pm_id = PacketRegistry::serverbound_plugin_message(proto);
        let mut got_ch = false;
        let mut got_brand = false;
        for pkt in replayed.iter() {
            if pkt.id() == pm_id {
                let mut s = &pkt.payload()[..];
                if let Ok(ch) = read_string(&mut s, 64) {
                    if ch == "minecraft:register" && String::from_utf8_lossy(s) == "legacy:chan" {
                        got_ch = true;
                    } else if ch == "minecraft:brand"
                        && read_string(&mut s, 64).ok().as_deref() == Some("forge")
                    {
                        got_brand = true;
                    }
                }
            }
        }
        assert!(got_ch, "pre-1.20.2 must replay clientside_channels");
        assert!(got_brand, "pre-1.20.2 must replay client_brand");
    }
}

#[tokio::test]
async fn test_modern_extra_packets_forward_cleanly_through_play_bridge() {
    let proto = 777;
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let client_addr = client_listener.local_addr().expect("addr");
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let backend_addr = backend_listener.local_addr().expect("addr");

    let (client_raw, server_acc) =
        tokio::join!(TcpStream::connect(client_addr), client_listener.accept());
    let (proxy_backend_raw, backend_acc) =
        tokio::join!(TcpStream::connect(backend_addr), backend_listener.accept());

    let mut client_framed = Framed::new(client_raw.expect("c"), MinecraftCodec::new());
    let mut proxy_client_framed = Framed::new(
        DynamicStream::new(server_acc.expect("pc").0),
        MinecraftCodec::new(),
    );
    let mut proxy_backend_framed =
        Framed::new(proxy_backend_raw.expect("pb"), MinecraftCodec::new());
    let mut backend_framed = Framed::new(backend_acc.expect("b").0, MinecraftCodec::new());

    let (session, _bus) =
        build_test_session_and_cfg(backend_addr, backend_addr, ConfigurationSwitchMode::Strict);
    let mut current_server =
        BackendServer::new("hub".to_string(), backend_addr.to_string(), false, None);
    let profile = PlayerProfile {
        id: Uuid::new_v4(),
        name: "ExtraPkts".to_string(),
        properties: vec![],
    };
    let tracker = SessionStateTracker::new();
    tracker.set_already_in_play(true);
    let (_tx, rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

    let bridge_handle = tokio::spawn(async move {
        let ctx = BridgeContext {
            current_server: &mut current_server,
            profile: &profile,
            client_addr,
            protocol_version: proto,
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker,
            forge_token: None,
        };
        let _ = run_play_bridge_with_handler(
            session,
            &mut proxy_client_framed,
            &mut proxy_backend_framed,
            ctx,
            rx,
        )
        .await;
    });

    let pkts = vec![
        RawPacket::new(
            PacketRegistry::clientbound_post_effects(proto, false).expect("pe"),
            ClientboundPostEffectsPacket {
                post_effects: vec!["minecraft:creeper".to_string()],
            }
            .encode(),
        ),
        RawPacket::new(
            PacketRegistry::clientbound_sound_entity(proto).expect("se"),
            ClientboundSoundEntityPacket {
                sound: SoundReference::Direct {
                    name: "minecraft:entity.player.levelup".to_string(),
                    fixed_range: None,
                },
                source: 0,
                emitter_entity_id: 5,
                volume: 1.0,
                pitch: 1.0,
                seed: Some(42),
            }
            .encode(proto),
        ),
        RawPacket::new(
            PacketRegistry::clientbound_stop_sound(proto).expect("ss"),
            ClientboundStopSoundPacket {
                source: Some(0),
                sound_name: Some("minecraft:music.menu".to_string()),
            }
            .encode(),
        ),
        RawPacket::new(
            PacketRegistry::clientbound_player_chat_completion(proto).expect("pcc"),
            PlayerChatCompletionPacket {
                action: ChatCompletionAction::Add,
                completions: vec!["Buddy".to_string()],
            }
            .encode(),
        ),
        RawPacket::new(
            PacketRegistry::clientbound_dialog_show_for_state(proto, false).expect("ds"),
            DialogShowPacket {
                id: 3,
                nbt_data: Bytes::new(),
            }
            .encode(false),
        ),
        RawPacket::new(
            PacketRegistry::clientbound_dialog_clear_for_state(proto, false).expect("dc"),
            DialogClearPacket.encode(),
        ),
        RawPacket::new(
            PacketRegistry::clientbound_ping(proto, false).expect("ping"),
            PingIdentifyPacket { id: 77 }.encode(),
        ),
    ];

    for p in &pkts {
        backend_framed.send(p.clone()).await.expect("send");
    }
    for expected in &pkts {
        let got = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("wait")
            .expect("some")
            .expect("ok");
        assert_eq!(got.id(), expected.id());
        assert_eq!(got.payload(), expected.payload());
    }

    bridge_handle.abort();
}

async fn accept_minecraft_stream(listener: &TcpListener) -> Framed<TcpStream, MinecraftCodec> {
    loop {
        let (sock, _) = listener.accept().await.expect("accept backend socket");
        let _ = sock.set_nodelay(true);
        let mut framed = Framed::new(sock, MinecraftCodec::new());
        if let Some(Ok(hs)) = framed.next().await {
            let _ = hs;
            return framed;
        }
    }
}

fn encode_resource_pack_push_modern(uuid: Uuid, url: &str, hash: &str) -> Bytes {
    let mut rp = BytesMut::new();
    mc_protocol::write_uuid(&mut rp, uuid);
    write_string(&mut rp, url);
    write_string(&mut rp, hash);
    rp.put_u8(0); // forced = false
    rp.put_u8(0); // has_prompt = false
    rp.freeze()
}

fn encode_resource_pack_response_modern(uuid: Uuid, status: i32) -> Bytes {
    let mut resp = BytesMut::new();
    mc_protocol::write_uuid(&mut resp, uuid);
    write_varint(&mut resp, status);
    resp.freeze()
}

#[tokio::test]
async fn test_midplay_start_configuration_full_cycle_and_initial_config_isolation_765_and_777() {
    for proto in [765, 777] {
        // Part 1: Full mid-play StartConfiguration -> Acknowledge -> Config exchange -> Finish -> FinishAck -> JoinGame -> Play
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let client_addr = client_listener.local_addr().expect("addr");
        let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let backend_addr = backend_listener.local_addr().expect("addr");

        let (client_raw, server_acc) =
            tokio::join!(TcpStream::connect(client_addr), client_listener.accept());
        let (proxy_backend_raw, backend_acc) =
            tokio::join!(TcpStream::connect(backend_addr), backend_listener.accept());

        let mut client_framed = Framed::new(client_raw.expect("c"), MinecraftCodec::new());
        let mut proxy_client_framed = Framed::new(
            DynamicStream::new(server_acc.expect("pc").0),
            MinecraftCodec::new(),
        );
        let mut proxy_backend_framed =
            Framed::new(proxy_backend_raw.expect("pb"), MinecraftCodec::new());
        let mut backend_framed = Framed::new(backend_acc.expect("b").0, MinecraftCodec::new());

        let (session, _bus) =
            build_test_session_and_cfg(backend_addr, backend_addr, ConfigurationSwitchMode::Strict);
        let mut current_server =
            BackendServer::new("hub".to_string(), backend_addr.to_string(), false, None);
        let profile = PlayerProfile {
            id: Uuid::new_v4(),
            name: "ReconfigPlayer".to_string(),
            properties: vec![],
        };
        let tracker = SessionStateTracker::new();
        tracker.set_already_in_play(true);
        let (_tx, rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

        let bridge_handle = tokio::spawn(async move {
            let ctx = BridgeContext {
                current_server: &mut current_server,
                profile: &profile,
                client_addr,
                protocol_version: proto,
                is_switching: Arc::new(AtomicBool::new(false)),
                tracker: &tracker,
                forge_token: None,
            };
            let _ = run_play_bridge_with_handler(
                session,
                &mut proxy_client_framed,
                &mut proxy_backend_framed,
                ctx,
                rx,
            )
            .await;
        });

        let start_cfg_id = PacketRegistry::clientbound_start_configuration(proto).expect("sc");
        let ack_cfg_id =
            PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack");

        // Backend triggers mid-play StartConfiguration
        backend_framed
            .send(RawPacket::new(start_cfg_id, Bytes::new()))
            .await
            .expect("send StartConfiguration");
        let got_sc = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("wait sc")
            .expect("some")
            .expect("ok");
        assert_eq!(got_sc.id(), start_cfg_id);

        // Client replies ConfigurationAcknowledged -> backend must receive it
        client_framed
            .send(RawPacket::new(ack_cfg_id, Bytes::new()))
            .await
            .expect("send Ack");
        let got_ack = timeout(Duration::from_secs(2), backend_framed.next())
            .await
            .expect("wait ack")
            .expect("some")
            .expect("ok");
        assert_eq!(got_ack.id(), ack_cfg_id);

        // Exchange Config packets (KnownPacks on >= 766, RegistryData, ConfigKeepAlive)
        if let Some(kp_cb) = PacketRegistry::clientbound_select_known_packs(proto) {
            let mut kp = BytesMut::new();
            write_varint(&mut kp, 0);
            backend_framed
                .send(RawPacket::new(kp_cb, kp.freeze()))
                .await
                .expect("send kp");
            let got_kp = timeout(Duration::from_secs(2), client_framed.next())
                .await
                .expect("wait kp")
                .expect("some")
                .expect("ok");
            assert_eq!(got_kp.id(), kp_cb);

            let kp_sb = PacketRegistry::serverbound_select_known_packs(proto).expect("kp sb");
            let mut kp_resp = BytesMut::new();
            write_varint(&mut kp_resp, 0);
            client_framed
                .send(RawPacket::new(kp_sb, kp_resp.freeze()))
                .await
                .expect("send kp resp");
            let got_kp_sb = timeout(Duration::from_secs(2), backend_framed.next())
                .await
                .expect("wait kp sb")
                .expect("some")
                .expect("ok");
            assert_eq!(got_kp_sb.id(), kp_sb);
        }

        let reg_id = PacketRegistry::clientbound_registry_data(proto);
        backend_framed
            .send(RawPacket::new(reg_id, Bytes::from_static(&[0x01, 0x02])))
            .await
            .expect("send reg");
        let got_reg = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("wait reg")
            .expect("some")
            .expect("ok");
        assert_eq!(got_reg.id(), reg_id);

        let fin_cb = PacketRegistry::clientbound_finish_configuration(proto);
        backend_framed
            .send(RawPacket::new(fin_cb, Bytes::new()))
            .await
            .expect("send finish");
        let got_fin = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("wait finish")
            .expect("some")
            .expect("ok");
        assert_eq!(got_fin.id(), fin_cb);

        let fin_sb = PacketRegistry::serverbound_finish_configuration_ack(proto);
        client_framed
            .send(RawPacket::new(fin_sb, Bytes::new()))
            .await
            .expect("send finish ack");
        let got_fin_sb = timeout(Duration::from_secs(2), backend_framed.next())
            .await
            .expect("wait finish ack")
            .expect("some")
            .expect("ok");
        assert_eq!(got_fin_sb.id(), fin_sb);

        // Backend resumes Play with JoinGame and normal Play traffic flows without softlock
        let join_id = PacketRegistry::clientbound_game_join(proto);
        backend_framed
            .send(RawPacket::new(join_id, minimal_join_game_payload(proto)))
            .await
            .expect("send join");
        let got_join = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("wait join")
            .expect("some")
            .expect("ok");
        assert_eq!(got_join.id(), join_id);

        let play_chat_sb = PacketRegistry::serverbound_player_chat(proto).expect("chat sb");
        let mut chat_body = BytesMut::new();
        write_string(&mut chat_body, "back in play");
        client_framed
            .send(RawPacket::new(play_chat_sb, chat_body.freeze()))
            .await
            .expect("send play chat");
        let got_chat = timeout(Duration::from_secs(2), backend_framed.next())
            .await
            .expect("wait play chat")
            .expect("some")
            .expect("ok");
        assert_eq!(got_chat.id(), play_chat_sb);

        let sys_chat = PacketRegistry::clientbound_system_chat(proto);
        backend_framed
            .send(RawPacket::new(sys_chat, Bytes::from_static(&[0x01, 0x00])))
            .await
            .expect("send sys chat");
        let got_sys = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("wait sys chat")
            .expect("some")
            .expect("ok");
        assert_eq!(got_sys.id(), sys_chat);

        bridge_handle.abort();

        // Part 2: in_initial_config && !saw_backend_config must isolate client packets from Play handlers
        let c_lis = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let c_addr = c_lis.local_addr().expect("addr");
        let b_lis = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let b_addr = b_lis.local_addr().expect("addr");

        let (c_raw, pc_acc) = tokio::join!(TcpStream::connect(c_addr), c_lis.accept());
        let (pb_raw, b_acc) = tokio::join!(TcpStream::connect(b_addr), b_lis.accept());
        let mut c_framed = Framed::new(c_raw.expect("c"), MinecraftCodec::new());
        let mut pc_framed = Framed::new(
            DynamicStream::new(pc_acc.expect("pc").0),
            MinecraftCodec::new(),
        );
        let mut pb_framed = Framed::new(pb_raw.expect("pb"), MinecraftCodec::new());
        let mut b_framed = Framed::new(b_acc.expect("b").0, MinecraftCodec::new());

        let (sess2, _bus2) =
            build_test_session_and_cfg(b_addr, b_addr, ConfigurationSwitchMode::Strict);
        let mut srv2 = BackendServer::new("hub".to_string(), b_addr.to_string(), false, None);
        let prof2 = PlayerProfile {
            id: Uuid::new_v4(),
            name: "InitIsolate".to_string(),
            properties: vec![],
        };
        let tr2 = SessionStateTracker::new();
        tr2.set_already_in_play(false);
        let (_tx2, rx2) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

        let h2 = tokio::spawn(async move {
            let ctx = BridgeContext {
                current_server: &mut srv2,
                profile: &prof2,
                client_addr: c_addr,
                protocol_version: proto,
                is_switching: Arc::new(AtomicBool::new(false)),
                tracker: &tr2,
                forge_token: None,
            };
            let _ =
                run_play_bridge_with_handler(sess2, &mut pc_framed, &mut pb_framed, ctx, rx2).await;
        });

        // Client sends a Play chat/command packet before backend has sent any Configuration packet
        let stray_play_chat = PacketRegistry::serverbound_player_chat(proto).expect("chat");
        let mut bad_chat = BytesMut::new();
        write_string(&mut bad_chat, "/server missing");
        c_framed
            .send(RawPacket::new(stray_play_chat, bad_chat.freeze()))
            .await
            .expect("send stray");

        assert!(
            timeout(Duration::from_millis(120), b_framed.next())
                .await
                .is_err(),
            "in_initial_config && !saw_backend_config must isolate packets from backend/Play handlers"
        );
        h2.abort();
    }
}

#[tokio::test]
async fn test_strict_fallback_state_protection_no_second_start_config_or_play_chat() {
    for proto in [765, 777] {
        // Scenario 1: try = ["b", "c"], `b` enters Configuration then kicks in Configuration, `c` succeeds cleanly
        {
            let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
            let client_addr = client_listener.local_addr().expect("addr c");
            let old_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a");
            let old_addr = old_listener.local_addr().expect("addr a");
            let b_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
            let b_addr = b_listener.local_addr().expect("addr b");
            let c_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
            let c_addr = c_listener.local_addr().expect("addr c");

            let (c_raw, pc_acc) =
                tokio::join!(TcpStream::connect(client_addr), client_listener.accept());
            let (pb_raw, old_acc) =
                tokio::join!(TcpStream::connect(old_addr), old_listener.accept());

            let mut client_framed = Framed::new(c_raw.expect("c"), MinecraftCodec::new());
            let mut proxy_client_framed = Framed::new(
                DynamicStream::new(pc_acc.expect("pc").0),
                MinecraftCodec::new(),
            );
            let mut proxy_backend_framed = Framed::new(pb_raw.expect("pb"), MinecraftCodec::new());
            let mut old_backend_framed = Framed::new(old_acc.expect("a").0, MinecraftCodec::new());

            let uuid = Uuid::new_v4();
            let mock_b = tokio::spawn(async move {
                let mut framed = accept_minecraft_stream(&b_listener).await;
                let _ls = framed.next().await.expect("ls").expect("ok");
                let mut ls_buf = BytesMut::new();
                mc_protocol::write_uuid(&mut ls_buf, uuid);
                write_string(&mut ls_buf, "FallbackTester");
                write_varint(&mut ls_buf, 0);
                framed
                    .send(RawPacket::new(0x02, ls_buf.freeze()))
                    .await
                    .expect("send ls");
                let _ack = framed.next().await.expect("login ack").expect("ok");
                // Kick in Configuration state after StartConfiguration
                let cfg_disc_id = PacketRegistry::clientbound_disconnect_for_state(
                    ConnectionState::Configuration,
                    proto,
                );
                let payload = if proto >= 765 {
                    Bytes::from(json_to_anonymous_nbt(&json!({"text": "b down"}), proto))
                } else {
                    let mut db = BytesMut::new();
                    write_string(&mut db, "{\"text\":\"b down\"}");
                    db.freeze()
                };
                framed
                    .send(RawPacket::new(cfg_disc_id, payload))
                    .await
                    .expect("send cfg disc");
            });

            let mock_c = tokio::spawn(async move {
                let mut framed = accept_minecraft_stream(&c_listener).await;
                let _ls = framed.next().await.expect("ls").expect("ok");
                let mut ls_buf = BytesMut::new();
                mc_protocol::write_uuid(&mut ls_buf, uuid);
                write_string(&mut ls_buf, "FallbackTester");
                write_varint(&mut ls_buf, 0);
                framed
                    .send(RawPacket::new(0x02, ls_buf.freeze()))
                    .await
                    .expect("send ls");
                let _ack = framed.next().await.expect("login ack").expect("ok");

                let reg_id = PacketRegistry::clientbound_registry_data(proto);
                framed
                    .send(RawPacket::new(reg_id, Bytes::from_static(&[0x01])))
                    .await
                    .expect("send reg");
                let fin_id = PacketRegistry::clientbound_finish_configuration(proto);
                framed
                    .send(RawPacket::new(fin_id, Bytes::new()))
                    .await
                    .expect("send finish");
                let fin_ack = PacketRegistry::serverbound_finish_configuration_ack(proto);
                loop {
                    let pkt = timeout(Duration::from_secs(2), framed.next())
                        .await
                        .expect("wait ack")
                        .expect("some")
                        .expect("ok");
                    if pkt.id() == fin_ack {
                        break;
                    }
                }
                let join_id = PacketRegistry::clientbound_game_join(proto);
                framed
                    .send(RawPacket::new(join_id, minimal_join_game_payload(proto)))
                    .await
                    .expect("send join");
                tokio::time::sleep(Duration::from_millis(200)).await;
            });

            let mut servers = HashMap::new();
            servers.insert("a".to_string(), ServerConfig::new(old_addr.to_string()));
            servers.insert("b".to_string(), ServerConfig::new(b_addr.to_string()));
            servers.insert("c".to_string(), ServerConfig::new(c_addr.to_string()));
            let cfg = ProxyConfig {
                servers,
                forwarding: ForwardingConfig {
                    mode: ForwardingMode::None,
                    ..Default::default()
                },
                routing: RoutingConfig {
                    try_servers: vec!["b".to_string(), "c".to_string()],
                    fallback_enabled: true,
                    configuration_switch_mode: ConfigurationSwitchMode::Strict,
                    ..Default::default()
                },
                failover_on_unexpected_server_disconnect: true,
                ..Default::default()
            };
            let shared_cfg = Arc::new(ArcSwap::from_pointee(cfg));
            let router = Arc::new(Router::new(shared_cfg.clone()));
            let registry = Arc::new(SessionRegistry::new());
            let bus = Arc::new(EventBus::new());
            let sched = Arc::new(Scheduler::new());
            let pm = Arc::new(PluginManager::new(bus.clone(), sched));
            let rsa = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
            let mojang = Arc::new(mc_proxy_core::mojang::MojangClient::default());
            let session = Arc::new(SessionHandler::new(
                shared_cfg, router, registry, rsa, mojang, bus, pm, None,
            ));
            let tracker = SessionStateTracker::new();
            tracker.set_already_in_play(true);
            let profile = PlayerProfile {
                id: uuid,
                name: "FallbackTester".to_string(),
                properties: vec![],
            };
            let (_tx, rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

            let bridge_handle = tokio::spawn(async move {
                let mut current_server =
                    BackendServer::new("a".to_string(), old_addr.to_string(), false, None);
                let ctx = BridgeContext {
                    current_server: &mut current_server,
                    profile: &profile,
                    client_addr,
                    protocol_version: proto,
                    is_switching: Arc::new(AtomicBool::new(false)),
                    tracker: &tracker,
                    forge_token: None,
                };
                let _ = run_play_bridge_with_handler(
                    session,
                    &mut proxy_client_framed,
                    &mut proxy_backend_framed,
                    ctx,
                    rx,
                )
                .await;
            });

            // Trigger Play kick on `a`
            let play_disc =
                PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, proto);
            let kick_payload = if proto >= 765 {
                Bytes::from(json_to_anonymous_nbt(&json!({"text": "a restart"}), proto))
            } else {
                let mut db = BytesMut::new();
                write_string(&mut db, "{\"text\":\"a restart\"}");
                db.freeze()
            };
            old_backend_framed
                .send(RawPacket::new(play_disc, kick_payload))
                .await
                .expect("send a kick");

            let start_cfg_id = PacketRegistry::clientbound_start_configuration(proto).expect("sc");
            let ack_cfg_id =
                PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack");
            let fin_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
            let fin_ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
            let join_id = PacketRegistry::clientbound_game_join(proto);
            let sys_chat_id = PacketRegistry::clientbound_system_chat(proto);

            let mut client_in_cfg = false;
            let mut start_cfg_count = 0usize;
            let mut got_join = false;
            while let Ok(Some(Ok(pkt))) =
                timeout(Duration::from_secs(3), client_framed.next()).await
            {
                let pid = pkt.id();
                if pid == start_cfg_id && !client_in_cfg {
                    start_cfg_count += 1;
                    client_in_cfg = true;
                    client_framed
                        .send(RawPacket::new(ack_cfg_id, Bytes::new()))
                        .await
                        .expect("send ack");
                } else if client_in_cfg {
                    if pid == fin_cfg_id {
                        client_framed
                            .send(RawPacket::new(fin_ack_id, Bytes::new()))
                            .await
                            .expect("send finish ack");
                    } else if pid == join_id {
                        got_join = true;
                        break;
                    } else {
                        assert_ne!(
                            pid, start_cfg_id,
                            "must never send second StartConfiguration in Config state"
                        );
                        assert_ne!(
                            pid, sys_chat_id,
                            "must never send Play SystemChat to client in Config state"
                        );
                    }
                }
            }
            assert_eq!(start_cfg_count, 1);
            assert!(got_join, "client must join fallback server c cleanly");
            let _ = mock_b.await;
            let _ = mock_c.await;
            bridge_handle.abort();
        }

        // Scenario 2: both `b` and `c` fail after `StartConfiguration` -> single Configuration Disconnect
        {
            let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
            let client_addr = client_listener.local_addr().expect("addr c");
            let old_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a");
            let old_addr = old_listener.local_addr().expect("addr a");
            let b_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
            let b_addr = b_listener.local_addr().expect("addr b");
            let c_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
            let c_addr = c_listener.local_addr().expect("addr c");

            let (c_raw, pc_acc) =
                tokio::join!(TcpStream::connect(client_addr), client_listener.accept());
            let (pb_raw, old_acc) =
                tokio::join!(TcpStream::connect(old_addr), old_listener.accept());

            let mut client_framed = Framed::new(c_raw.expect("c"), MinecraftCodec::new());
            let mut proxy_client_framed = Framed::new(
                DynamicStream::new(pc_acc.expect("pc").0),
                MinecraftCodec::new(),
            );
            let mut proxy_backend_framed = Framed::new(pb_raw.expect("pb"), MinecraftCodec::new());
            let old_backend_framed = Framed::new(old_acc.expect("a").0, MinecraftCodec::new());

            let uuid = Uuid::new_v4();
            for listener in [b_listener, c_listener] {
                tokio::spawn(async move {
                    let mut framed = accept_minecraft_stream(&listener).await;
                    let _ls = framed.next().await.expect("ls").expect("ok");
                    let mut ls_buf = BytesMut::new();
                    mc_protocol::write_uuid(&mut ls_buf, uuid);
                    write_string(&mut ls_buf, "AllFail");
                    write_varint(&mut ls_buf, 0);
                    framed
                        .send(RawPacket::new(0x02, ls_buf.freeze()))
                        .await
                        .expect("ls");
                    let _ack = framed.next().await.expect("login ack").expect("ok");
                    let cfg_disc = PacketRegistry::clientbound_disconnect_for_state(
                        ConnectionState::Configuration,
                        proto,
                    );
                    let payload = if proto >= 765 {
                        Bytes::from(json_to_anonymous_nbt(&json!({"text": "fail"}), proto))
                    } else {
                        let mut db = BytesMut::new();
                        write_string(&mut db, "{\"text\":\"fail\"}");
                        db.freeze()
                    };
                    framed
                        .send(RawPacket::new(cfg_disc, payload))
                        .await
                        .expect("disc");
                });
            }

            let mut servers = HashMap::new();
            servers.insert("a".to_string(), ServerConfig::new(old_addr.to_string()));
            servers.insert("b".to_string(), ServerConfig::new(b_addr.to_string()));
            servers.insert("c".to_string(), ServerConfig::new(c_addr.to_string()));
            let cfg = ProxyConfig {
                servers,
                forwarding: ForwardingConfig {
                    mode: ForwardingMode::None,
                    ..Default::default()
                },
                routing: RoutingConfig {
                    try_servers: vec!["b".to_string(), "c".to_string()],
                    fallback_enabled: true,
                    configuration_switch_mode: ConfigurationSwitchMode::Strict,
                    ..Default::default()
                },
                failover_on_unexpected_server_disconnect: true,
                ..Default::default()
            };
            let shared_cfg = Arc::new(ArcSwap::from_pointee(cfg));
            let router = Arc::new(Router::new(shared_cfg.clone()));
            let registry = Arc::new(SessionRegistry::new());
            let bus = Arc::new(EventBus::new());
            let sched = Arc::new(Scheduler::new());
            let pm = Arc::new(PluginManager::new(bus.clone(), sched));
            let rsa = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
            let mojang = Arc::new(mc_proxy_core::mojang::MojangClient::default());
            let session = Arc::new(SessionHandler::new(
                shared_cfg, router, registry, rsa, mojang, bus, pm, None,
            ));
            let tracker = SessionStateTracker::new();
            tracker.set_already_in_play(true);
            let profile = PlayerProfile {
                id: uuid,
                name: "AllFail".to_string(),
                properties: vec![],
            };
            let (_tx, rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

            let bridge_handle = tokio::spawn(async move {
                let mut current_server =
                    BackendServer::new("a".to_string(), old_addr.to_string(), false, None);
                let ctx = BridgeContext {
                    current_server: &mut current_server,
                    profile: &profile,
                    client_addr,
                    protocol_version: proto,
                    is_switching: Arc::new(AtomicBool::new(false)),
                    tracker: &tracker,
                    forge_token: None,
                };
                run_play_bridge_with_handler(
                    session,
                    &mut proxy_client_framed,
                    &mut proxy_backend_framed,
                    ctx,
                    rx,
                )
                .await
            });

            drop(old_backend_framed);

            let start_cfg_id = PacketRegistry::clientbound_start_configuration(proto).expect("sc");
            let ack_cfg_id =
                PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack");
            let cfg_disc_id = PacketRegistry::clientbound_disconnect_for_state(
                ConnectionState::Configuration,
                proto,
            );
            let play_disc_id =
                PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, proto);
            let sys_chat_id = PacketRegistry::clientbound_system_chat(proto);

            let mut client_in_cfg = false;
            let mut cfg_disc_count = 0usize;
            while let Ok(Some(Ok(pkt))) =
                timeout(Duration::from_secs(3), client_framed.next()).await
            {
                let pid = pkt.id();
                if pid == start_cfg_id && !client_in_cfg {
                    client_in_cfg = true;
                    client_framed
                        .send(RawPacket::new(ack_cfg_id, Bytes::new()))
                        .await
                        .expect("ack");
                } else if client_in_cfg {
                    if pid == cfg_disc_id {
                        cfg_disc_count += 1;
                    } else {
                        assert_ne!(pid, start_cfg_id);
                        assert_ne!(pid, sys_chat_id);
                        assert_ne!(pid, play_disc_id);
                    }
                }
            }
            assert_eq!(
                cfg_disc_count, 1,
                "must emit exactly one Configuration Disconnect"
            );
            assert!(bridge_handle.await.expect("join").is_err());
        }
    }
}

#[tokio::test]
async fn test_modern_resource_pack_hash_deduplication_and_response_order() {
    for proto in [765, 777] {
        // 1. Accept ResourcePack (uuid_1 + hash_abc) in Play on server A
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
        let client_addr = client_listener.local_addr().expect("addr c");
        let a_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a");
        let a_addr = a_listener.local_addr().expect("addr a");
        let b_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
        let b_addr = b_listener.local_addr().expect("addr b");

        let (c_raw, pc_acc) =
            tokio::join!(TcpStream::connect(client_addr), client_listener.accept());
        let (pb_raw, a_acc) = tokio::join!(TcpStream::connect(a_addr), a_listener.accept());

        let mut client_framed = Framed::new(c_raw.expect("c"), MinecraftCodec::new());
        let mut proxy_client_framed = Framed::new(
            DynamicStream::new(pc_acc.expect("pc").0),
            MinecraftCodec::new(),
        );
        let mut proxy_backend_framed = Framed::new(pb_raw.expect("pb"), MinecraftCodec::new());
        let mut a_backend_framed = Framed::new(a_acc.expect("a").0, MinecraftCodec::new());

        let (session, _bus) =
            build_test_session_and_cfg(a_addr, b_addr, ConfigurationSwitchMode::Strict);
        let tracker = SessionStateTracker::new();
        tracker.set_already_in_play(true);
        let tracker_check = tracker.clone();
        let profile = PlayerProfile {
            id: Uuid::new_v4(),
            name: "PackDedup".to_string(),
            properties: vec![],
        };
        let (tx, rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

        let bridge_handle = tokio::spawn(async move {
            let mut current_server =
                BackendServer::new("hub".to_string(), a_addr.to_string(), false, None);
            let ctx = BridgeContext {
                current_server: &mut current_server,
                profile: &profile,
                client_addr,
                protocol_version: proto,
                is_switching: Arc::new(AtomicBool::new(false)),
                tracker: &tracker,
                forge_token: None,
            };
            let _ = run_play_bridge_with_handler(
                session,
                &mut proxy_client_framed,
                &mut proxy_backend_framed,
                ctx,
                rx,
            )
            .await;
        });

        let uuid_1 = Uuid::new_v4();
        let uuid_2 = Uuid::new_v4();
        let push_play = PacketRegistry::clientbound_resource_pack_push(proto, false).expect("pp");
        let resp_play =
            PacketRegistry::serverbound_resource_pack_response(proto, false).expect("rp");

        a_backend_framed
            .send(RawPacket::new(
                push_play,
                encode_resource_pack_push_modern(
                    uuid_1,
                    "https://example.invalid/p1.zip",
                    "hash_abc",
                ),
            ))
            .await
            .expect("send p1");
        let got_p1 = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("wait p1")
            .expect("some")
            .expect("ok");
        assert_eq!(got_p1.id(), push_play);

        // Client replies ACCEPTED (3) then SUCCESSFULLY_LOADED (0)
        client_framed
            .send(RawPacket::new(
                resp_play,
                encode_resource_pack_response_modern(uuid_1, 3),
            ))
            .await
            .expect("send accepted");
        client_framed
            .send(RawPacket::new(
                resp_play,
                encode_resource_pack_response_modern(uuid_1, 0),
            ))
            .await
            .expect("send loaded");

        // Backend A observes both responses
        for _ in 0..2 {
            let _ = timeout(Duration::from_secs(2), a_backend_framed.next())
                .await
                .expect("wait resp")
                .expect("some")
                .expect("ok");
        }
        assert!(
            tracker_check
                .applied_pack_hashes
                .lock()
                .expect("lock")
                .contains("hash_abc"),
            "SUCCESSFULLY_LOADED (0) must insert hash_abc into applied_pack_hashes"
        );

        // 2. Switch A -> B: B sends uuid_2 + SAME hash_abc in Configuration
        let b_statuses = Arc::new(Mutex::new(Vec::<(Uuid, i32)>::new()));
        let b_statuses_clone = b_statuses.clone();
        let uuid_p = Uuid::new_v4();
        let mock_b = tokio::spawn(async move {
            let mut framed = accept_minecraft_stream(&b_listener).await;
            let _ls = framed.next().await.expect("ls").expect("ok");
            let mut ls_buf = BytesMut::new();
            mc_protocol::write_uuid(&mut ls_buf, uuid_p);
            write_string(&mut ls_buf, "PackDedup");
            write_varint(&mut ls_buf, 0);
            framed
                .send(RawPacket::new(0x02, ls_buf.freeze()))
                .await
                .expect("ls");
            let _ack = framed.next().await.expect("ack").expect("ok");

            let push_cfg = PacketRegistry::clientbound_resource_pack_push(proto, true).expect("pc");
            let resp_cfg =
                PacketRegistry::serverbound_resource_pack_response(proto, true).expect("rc");
            framed
                .send(RawPacket::new(
                    push_cfg,
                    encode_resource_pack_push_modern(
                        uuid_2,
                        "https://example.invalid/p2.zip",
                        "hash_abc",
                    ),
                ))
                .await
                .expect("send p2");

            while b_statuses_clone.lock().expect("l").len() < 2 {
                let pkt = timeout(Duration::from_secs(2), framed.next())
                    .await
                    .expect("wait synthetic rp resp")
                    .expect("some")
                    .expect("ok");
                if pkt.id() == resp_cfg {
                    let mut s = &pkt.payload()[..];
                    let ru = mc_protocol::read_uuid(&mut s).expect("uuid");
                    let st = mc_protocol::read_varint(&mut s).expect("st");
                    b_statuses_clone.lock().expect("l").push((ru, st));
                }
            }

            let fin_cfg = PacketRegistry::clientbound_finish_configuration(proto);
            framed
                .send(RawPacket::new(fin_cfg, Bytes::new()))
                .await
                .expect("fin");
            let fin_ack = PacketRegistry::serverbound_finish_configuration_ack(proto);
            loop {
                let pkt = timeout(Duration::from_secs(2), framed.next())
                    .await
                    .expect("wait fin ack")
                    .expect("some")
                    .expect("ok");
                if pkt.id() == fin_ack {
                    break;
                }
            }
            let join_id = PacketRegistry::clientbound_game_join(proto);
            framed
                .send(RawPacket::new(join_id, minimal_join_game_payload(proto)))
                .await
                .expect("join");
            tokio::time::sleep(Duration::from_millis(150)).await;
        });

        tx.try_send(mc_proxy_core::registry::PlayerSessionEvent::SwitchServer(
            "game".to_string(),
        ))
        .expect("send switch");

        let start_cfg = PacketRegistry::clientbound_start_configuration(proto).expect("sc");
        let ack_cfg = PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack");
        let push_cfg = PacketRegistry::clientbound_resource_pack_push(proto, true).expect("pc");
        let fin_cfg = PacketRegistry::clientbound_finish_configuration(proto);
        let fin_ack = PacketRegistry::serverbound_finish_configuration_ack(proto);
        let join_id = PacketRegistry::clientbound_game_join(proto);

        let mut got_join = false;
        while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(3), client_framed.next()).await {
            let pid = pkt.id();
            assert_ne!(
                pid, push_cfg,
                "deduplicated pack must not be pushed to client"
            );
            if pid == start_cfg {
                client_framed
                    .send(RawPacket::new(ack_cfg, Bytes::new()))
                    .await
                    .expect("ack");
            } else if pid == fin_cfg {
                client_framed
                    .send(RawPacket::new(fin_ack, Bytes::new()))
                    .await
                    .expect("fin ack");
            } else if pid == join_id {
                got_join = true;
                break;
            }
        }
        assert!(got_join, "client must join B");
        let _ = mock_b.await;
        assert_eq!(
            *b_statuses.lock().expect("l"),
            vec![(uuid_2, 3), (uuid_2, 0)],
            "already-applied pack must reply ACCEPTED (3) then SUCCESSFULLY_LOADED (0)"
        );
        bridge_handle.abort();
    }
}

#[tokio::test]
async fn test_rate_limited_signed_command_emits_chat_acknowledgement() {
    for proto in [765, 777] {
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let client_addr = client_listener.local_addr().expect("addr");
        let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let backend_addr = backend_listener.local_addr().expect("addr");

        let (client_raw, server_acc) =
            tokio::join!(TcpStream::connect(client_addr), client_listener.accept());
        let (proxy_backend_raw, backend_acc) =
            tokio::join!(TcpStream::connect(backend_addr), backend_listener.accept());

        let mut client_framed = Framed::new(client_raw.expect("c"), MinecraftCodec::new());
        let mut proxy_client_framed = Framed::new(
            DynamicStream::new(server_acc.expect("pc").0),
            MinecraftCodec::new(),
        );
        let mut proxy_backend_framed =
            Framed::new(proxy_backend_raw.expect("pb"), MinecraftCodec::new());
        let mut backend_framed = Framed::new(backend_acc.expect("b").0, MinecraftCodec::new());

        let mut servers = HashMap::new();
        servers.insert(
            "hub".to_string(),
            ServerConfig::new(backend_addr.to_string()),
        );
        let mut cfg = ProxyConfig {
            servers,
            forwarding: ForwardingConfig {
                mode: ForwardingMode::None,
                ..Default::default()
            },
            ..Default::default()
        };
        cfg.commands.command_rate_limit_ms = 5000;
        cfg.commands.forward_commands_if_rate_limited = false;
        cfg.commands.kick_after_rate_limited_commands = 0;

        let shared_cfg = Arc::new(ArcSwap::from_pointee(cfg));
        let router = Arc::new(Router::new(shared_cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let bus = Arc::new(EventBus::new());
        let sched = Arc::new(Scheduler::new());
        let pm = Arc::new(PluginManager::new(bus.clone(), sched));
        let rsa = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
        let mojang = Arc::new(mc_proxy_core::mojang::MojangClient::default());
        let session = Arc::new(SessionHandler::new(
            shared_cfg, router, registry, rsa, mojang, bus, pm, None,
        ));
        let tracker = SessionStateTracker::new();
        tracker.set_already_in_play(true);
        let profile = PlayerProfile {
            id: Uuid::new_v4(),
            name: "RateLimitCmd".to_string(),
            properties: vec![],
        };
        let mut current_server =
            BackendServer::new("hub".to_string(), backend_addr.to_string(), false, None);
        let (_tx, rx) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

        let bridge_handle = tokio::spawn(async move {
            let ctx = BridgeContext {
                current_server: &mut current_server,
                profile: &profile,
                client_addr,
                protocol_version: proto,
                is_switching: Arc::new(AtomicBool::new(false)),
                tracker: &tracker,
                forge_token: None,
            };
            let _ = run_play_bridge_with_handler(
                session,
                &mut proxy_client_framed,
                &mut proxy_backend_framed,
                ctx,
                rx,
            )
            .await;
        });

        let session_cmd_id = if proto >= 775 { 0x08 } else { 0x04 };
        let ack_id = PacketRegistry::serverbound_chat_acknowledgement(proto).expect("chat ack");

        let make_signed_cmd = |offset: i32| {
            let mut b = BytesMut::new();
            write_string(&mut b, "help");
            b.put_i64(1_700_000_000);
            b.put_i64(99);
            write_varint(&mut b, 0); // arg_count
            write_varint(&mut b, offset);
            b.put_slice(&[0u8; 3]); // acknowledged FixedBitSet(20)
            RawPacket::new(session_cmd_id, b.freeze())
        };

        // 1st command runs normally and resets last_command_time
        client_framed.send(make_signed_cmd(1)).await.expect("cmd1");
        let ack1 = timeout(Duration::from_secs(2), backend_framed.next())
            .await
            .expect("wait ack1")
            .expect("some")
            .expect("ok");
        assert_eq!(ack1.id(), ack_id);

        // Drain the local /help output from client_framed
        let _help = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("wait help")
            .expect("some")
            .expect("ok");

        // 2nd command immediately hits rate limit, is NOT forwarded, and MUST emit ChatAcknowledgement(5)
        client_framed.send(make_signed_cmd(5)).await.expect("cmd2");
        let ack2 = timeout(Duration::from_secs(2), backend_framed.next())
            .await
            .expect("wait ack2 for rate-limited signed command")
            .expect("some")
            .expect("ok");
        assert_eq!(ack2.id(), ack_id);
        let mut s = &ack2.payload()[..];
        assert_eq!(mc_protocol::read_varint(&mut s).expect("offset"), 5);
        assert!(
            timeout(Duration::from_millis(80), client_framed.next())
                .await
                .is_err(),
            "rate-limited command must be dropped silently"
        );

        bridge_handle.abort();
    }
}
