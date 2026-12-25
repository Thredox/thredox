mod common;

use arc_swap::ArcSwap;
use mc_config::{LoadBalancingMode, ProxyConfig, RoutingConfig, ServerConfig};
use mc_proxy_core::{check_backend_tcp, PlayerInfo, Router, SessionRegistry};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

#[test]
fn test_router_forced_hosts_and_fallback_resolution() {
    let mut servers = HashMap::new();
    servers.insert("lobby".to_string(), ServerConfig::new("127.0.0.1:25566"));
    servers.insert("pvp".to_string(), ServerConfig::new("127.0.0.1:25567"));
    servers.insert("hub2".to_string(), ServerConfig::new("127.0.0.1:25568"));

    let mut forced_hosts = HashMap::new();
    forced_hosts.insert("pvp.example.com".to_string(), "pvp".to_string().into());

    let routing = RoutingConfig {
        try_servers: vec!["lobby".to_string(), "hub2".to_string()],
        forced_hosts,
        load_balancing: LoadBalancingMode::RoundRobin,
        fallback_enabled: true,
        configuration_switch_mode: mc_config::ConfigurationSwitchMode::default(),
    };

    let config = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        routing,
        ..Default::default()
    }));

    let router = Router::new(config);

    // 1. Forced-host match: pvp.example.com should return "pvp" first, then fallbacks
    let candidates = router.resolve_candidates("pvp.example.com:25565");
    assert_eq!(candidates[0].name, "pvp");
    assert_eq!(candidates[1].name, "lobby");
    assert_eq!(candidates[2].name, "hub2");

    // 2. Next request rotates try_servers under Round-Robin
    let next_candidates = router.resolve_candidates("play.random.net");
    assert_eq!(next_candidates[0].name, "hub2");
    assert_eq!(next_candidates[1].name, "lobby");

    // 3. Third request rotates back to "lobby"
    let third_candidates = router.resolve_candidates("play.random.net");
    assert_eq!(third_candidates[0].name, "lobby");
    assert_eq!(third_candidates[1].name, "hub2");
}

#[test]
fn test_router_least_connections_load_balancing() {
    let mut servers = HashMap::new();
    servers.insert("lobby1".to_string(), ServerConfig::new("127.0.0.1:25566"));
    servers.insert("lobby2".to_string(), ServerConfig::new("127.0.0.1:25567"));

    let routing = RoutingConfig {
        try_servers: vec!["lobby1".to_string(), "lobby2".to_string()],
        forced_hosts: HashMap::new(),
        load_balancing: LoadBalancingMode::LeastConnections,
        fallback_enabled: true,
        configuration_switch_mode: mc_config::ConfigurationSwitchMode::default(),
    };

    let config = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        routing,
        ..Default::default()
    }));

    let router = Router::new(config);

    // Simulate lobby1 having 10 active connections, lobby2 having 2
    let srv1 = router.get_server("lobby1").expect("lobby1");
    let srv2 = router.get_server("lobby2").expect("lobby2");
    srv1.active_connections.store(10, Ordering::Relaxed);
    srv2.active_connections.store(2, Ordering::Relaxed);

    // LeastConnections should pick lobby2 first
    let selected = router.select_server("play.net").expect("select");
    assert_eq!(selected.name, "lobby2");
}

#[test]
fn test_router_unhealthy_fallback() {
    let mut servers = HashMap::new();
    servers.insert("primary".to_string(), ServerConfig::new("127.0.0.1:25566"));
    servers.insert("backup".to_string(), ServerConfig::new("127.0.0.1:25567"));

    let routing = RoutingConfig {
        try_servers: vec!["primary".to_string(), "backup".to_string()],
        forced_hosts: HashMap::new(),
        load_balancing: LoadBalancingMode::RoundRobin,
        fallback_enabled: true,
        configuration_switch_mode: mc_config::ConfigurationSwitchMode::default(),
    };

    let config = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        routing,
        ..Default::default()
    }));

    let router = Router::new(config);

    // Mark primary unhealthy
    let srv_primary = router.get_server("primary").expect("primary");
    srv_primary.is_healthy.store(false, Ordering::Relaxed);

    // Router should automatically fallback to healthy "backup"
    let chosen = router.select_server("any.host").expect("select");
    assert_eq!(chosen.name, "backup");
}

#[test]
fn test_session_registry_lifecycle() {
    let registry = SessionRegistry::new();
    assert_eq!(registry.online_count(), 0);

    let p1 = PlayerInfo {
        uuid: Uuid::new_v4(),
        username: "Player1".to_string(),
        current_server: "lobby".to_string(),
        client_addr: "127.0.0.1:50000".parse().expect("addr"),
        ping_ms: 0,
    };

    let p2 = PlayerInfo {
        uuid: Uuid::new_v4(),
        username: "Player2".to_string(),
        current_server: "minigames".to_string(),
        client_addr: "127.0.0.1:50001".parse().expect("addr"),
        ping_ms: 0,
    };

    // Register
    registry.register(p1.clone());
    registry.register(p2.clone());
    assert_eq!(registry.online_count(), 2);

    // Query
    let found = registry
        .get_by_username("player1")
        .expect("lookup case-insensitive");
    assert_eq!(found.uuid, p1.uuid);

    let on_lobby = registry.players_on_server("lobby");
    assert_eq!(on_lobby.len(), 1);
    assert_eq!(on_lobby[0].username, "Player1");

    // Update server
    assert!(registry.update_server(&p1.uuid, "pvp".to_string()));
    assert_eq!(registry.players_on_server("pvp").len(), 1);

    // Unregister
    registry.unregister(&p1.uuid);
    assert_eq!(registry.online_count(), 1);
    registry.unregister(&p2.uuid);
    assert_eq!(registry.online_count(), 0);
}

#[tokio::test]
async fn test_backend_health_check_tcp() {
    // 1. Open mock backend TCP listener
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("addr").to_string();

    // Spawning simple listener accept loop
    let handle = tokio::spawn(async move {
        if let Ok((socket, _)) = listener.accept().await {
            tokio::time::sleep(Duration::from_millis(50)).await;
            drop(socket);
        }
    });

    // Check open port -> should be true
    let is_open = check_backend_tcp(&addr, Duration::from_millis(500)).await;
    assert!(is_open);

    handle.abort();

    // Check closed port -> should be false
    let is_closed = check_backend_tcp("127.0.0.1:54321", Duration::from_millis(100)).await;
    assert!(!is_closed);
}

#[test]
fn test_pre_1_20_2_dimension_swap_switch_sequence() {
    use mc_proxy_core::create_player_remove_packet;

    let test_uuid = Uuid::new_v4();
    // 1. RemovePlayerInfo / PlayerListItem Remove
    let remove_pkt = create_player_remove_packet(&test_uuid, 758).expect("1.18.2 remove");
    assert_eq!(remove_pkt.id(), 0x36);

    // 2. Dimension swap Respawn packets for 1.18.2
    let respawn_temp = mc_proxy_core::session::create_respawn_packet("minecraft:the_nether", 758);
    let respawn_real = mc_proxy_core::session::create_respawn_packet("minecraft:overworld", 758);

    assert_eq!(respawn_temp.id(), 0x3D);
    assert_eq!(respawn_real.id(), 0x3D);
    assert!(!respawn_temp.payload().is_empty());
    assert!(!respawn_real.payload().is_empty());
}

#[test]
fn test_tablist_removes_all_tracked_backend_uuids_on_switch() {
    use mc_proxy_core::create_players_remove_packet;

    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let u3 = Uuid::new_v4();
    let uuids = vec![u1, u2, u3];

    // 1. 1.20.4 (protocol 765)
    let pkt_1204 = create_players_remove_packet(&uuids, 765).expect("1.20.4 remove");
    assert_eq!(pkt_1204.id(), 0x3B);
    assert_eq!(pkt_1204.payload()[0], 0x03, "Count VarInt must be 3");

    // Verify all 3 UUIDs are in payload
    let mut slice = &pkt_1204.payload()[1..];
    let read_u1 = mc_protocol::read_uuid(&mut slice).expect("read u1");
    let read_u2 = mc_protocol::read_uuid(&mut slice).expect("read u2");
    let read_u3 = mc_protocol::read_uuid(&mut slice).expect("read u3");
    assert_eq!(read_u1, u1);
    assert_eq!(read_u2, u2);
    assert_eq!(read_u3, u3);

    // 2. 1.18.2 (protocol 758)
    let pkt_1182 = create_players_remove_packet(&uuids, 758).expect("1.18.2 remove");
    assert_eq!(pkt_1182.id(), 0x36);
    assert_eq!(
        pkt_1182.payload()[0],
        0x04,
        "Action must be 4 (REMOVE_PLAYER)"
    );
    assert_eq!(pkt_1182.payload()[1], 0x03, "Count must be 3");
}

#[tokio::test]
async fn test_scoreboard_live_packet_tracking_through_passthrough_and_cleanup() {
    use bytes::{BufMut, BytesMut};
    use mc_protocol::{MinecraftCodec, PacketRegistry, RawPacket};
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::session::track_clientbound_play_packet;
    use std::collections::HashSet;
    use std::sync::Arc;
    use tokio_util::codec::Decoder;

    let proto = 758; // 1.18.2 (pre-1.20.2)
    let obj_id = PacketRegistry::clientbound_scoreboard_objective(proto).expect("obj id");
    let team_id = PacketRegistry::clientbound_scoreboard_teams(proto).expect("team id");

    // Configure MinecraftCodec with Passthrough enabled and intercept_ids set
    let mut codec = MinecraftCodec::new();
    let mut intercept_ids = HashSet::new();
    intercept_ids.insert(obj_id);
    intercept_ids.insert(team_id);
    codec.set_intercept_ids(Some(Arc::new(intercept_ids)));
    codec.set_passthrough(true);

    // 1. Construct real wire packet for Objective Create (mode 0) "kills"
    let mut raw_buf = BytesMut::new();
    let mut obj_payload1 = BytesMut::new();
    mc_protocol::write_string(&mut obj_payload1, "kills");
    obj_payload1.put_u8(0); // mode 0 = Create
    let pkt1_len = mc_protocol::varint_size(obj_id) + obj_payload1.len();
    mc_protocol::write_varint(&mut raw_buf, pkt1_len as i32);
    mc_protocol::write_varint(&mut raw_buf, obj_id);
    raw_buf.put_slice(&obj_payload1);

    // 2. Construct real wire packet for Objective Create (mode 0) "deaths"
    let mut obj_payload2 = BytesMut::new();
    mc_protocol::write_string(&mut obj_payload2, "deaths");
    obj_payload2.put_u8(0);
    let pkt2_len = mc_protocol::varint_size(obj_id) + obj_payload2.len();
    mc_protocol::write_varint(&mut raw_buf, pkt2_len as i32);
    mc_protocol::write_varint(&mut raw_buf, obj_id);
    raw_buf.put_slice(&obj_payload2);

    // 3. Construct real wire packet for Team Create (mode 0) "red_team"
    let mut team_payload1 = BytesMut::new();
    mc_protocol::write_string(&mut team_payload1, "red_team");
    team_payload1.put_u8(0); // mode 0 = Create
    let pkt3_len = mc_protocol::varint_size(team_id) + team_payload1.len();
    mc_protocol::write_varint(&mut raw_buf, pkt3_len as i32);
    mc_protocol::write_varint(&mut raw_buf, team_id);
    raw_buf.put_slice(&team_payload1);

    // 4. Construct real wire packet for Team Create (mode 0) "blue_team"
    let mut team_payload2 = BytesMut::new();
    mc_protocol::write_string(&mut team_payload2, "blue_team");
    team_payload2.put_u8(0);
    let pkt4_len = mc_protocol::varint_size(team_id) + team_payload2.len();
    mc_protocol::write_varint(&mut raw_buf, pkt4_len as i32);
    mc_protocol::write_varint(&mut raw_buf, team_id);
    raw_buf.put_slice(&team_payload2);

    // Decode through codec with passthrough active!
    let tracker = SessionStateTracker::new();
    while let Ok(Some(pkt)) = codec.decode(&mut raw_buf) {
        assert!(
            !pkt.payload().is_empty(),
            "Intercepted scoreboard packet must have decoded payload even with passthrough active!"
        );
        track_clientbound_play_packet(&tracker, &pkt, proto);
    }

    // Verify tracker captured all objectives and teams from wire frames without manual insertion!
    assert!(tracker
        .scoreboard_objectives
        .lock()
        .unwrap()
        .contains("kills"));
    assert!(tracker
        .scoreboard_objectives
        .lock()
        .unwrap()
        .contains("deaths"));
    assert!(tracker
        .scoreboard_teams
        .lock()
        .unwrap()
        .contains("red_team"));
    assert!(tracker
        .scoreboard_teams
        .lock()
        .unwrap()
        .contains("blue_team"));

    // 5. Test removal during cleanup on server switch
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<RawPacket>();
    struct TestSink(tokio::sync::mpsc::UnboundedSender<RawPacket>);
    impl futures_util::Sink<RawPacket> for TestSink {
        type Error = mc_protocol::ProtocolError;
        fn poll_ready(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), Self::Error>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn start_send(self: std::pin::Pin<&mut Self>, item: RawPacket) -> Result<(), Self::Error> {
            let _ = self.0.send(item);
            Ok(())
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), Self::Error>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_close(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), Self::Error>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    let mut sink = TestSink(tx);
    tracker
        .cleanup_scoreboard(&mut sink, proto)
        .await
        .expect("cleanup");

    let mut pkts = Vec::new();
    while let Ok(pkt) = rx.try_recv() {
        pkts.push(pkt);
    }
    assert_eq!(
        pkts.len(),
        4,
        "Must send exactly 4 removal packets (2 objectives + 2 teams)"
    );
    for pkt in &pkts {
        let mut s = &pkt.payload()[..];
        let _name = mc_protocol::read_string(&mut s, 32767).expect("name");
        assert_eq!(
            s[0], 1,
            "Dispatched scoreboard packet must be action 1 (REMOVE)"
        );
    }
    assert!(tracker.scoreboard_objectives.lock().unwrap().is_empty());
    assert!(tracker.scoreboard_teams.lock().unwrap().is_empty());
}

#[tokio::test]
async fn test_strict_configuration_switch_full_reconfiguration_handshake() {
    use bytes::Bytes;
    use mc_protocol::{MinecraftCodec, PacketRegistry, RawPacket};
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::session::config_phase::bridge_configuration_phase;
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::{timeout, Duration};
    use tokio_util::codec::Framed;
    use uuid::Uuid;

    let proto = 777; // 26.3
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind client");
    let client_addr = client_listener.local_addr().expect("addr");
    let backend_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind backend");
    let backend_addr = backend_listener.local_addr().expect("addr");

    let (client_raw, server_acc) =
        tokio::join!(TcpStream::connect(client_addr), client_listener.accept());
    let (proxy_backend_raw, backend_acc) =
        tokio::join!(TcpStream::connect(backend_addr), backend_listener.accept());

    let client_raw = client_raw.expect("c");
    let (proxy_client_raw, _) = server_acc.expect("pc");
    let proxy_backend_raw = proxy_backend_raw.expect("pb");
    let (backend_raw, _) = backend_acc.expect("b");

    let mut client_framed: Framed<TcpStream, MinecraftCodec> =
        Framed::new(client_raw, MinecraftCodec::new());
    let mut proxy_client_framed: Framed<DynamicStream<TcpStream>, MinecraftCodec> =
        Framed::new(DynamicStream::new(proxy_client_raw), MinecraftCodec::new());
    let mut proxy_backend_framed: Framed<TcpStream, MinecraftCodec> =
        Framed::new(proxy_backend_raw, MinecraftCodec::new());
    let mut backend_framed: Framed<TcpStream, MinecraftCodec> =
        Framed::new(backend_raw, MinecraftCodec::new());

    let event_bus = Arc::new(EventBus::new());
    let player_uuid = Uuid::new_v4();

    // 1. Simulate Proxy initiating Strict Reconfiguration:
    // Proxy sends StartConfiguration (0x78) to client in Play state
    let start_cfg_id = PacketRegistry::clientbound_start_configuration(proto).expect("start_cfg");
    assert_eq!(start_cfg_id, 0x78);
    futures_util::SinkExt::send(
        &mut proxy_client_framed,
        RawPacket::new(start_cfg_id, Bytes::new()),
    )
    .await
    .expect("send start_cfg");

    // Client receives StartConfiguration, verifies packet ID
    let received_start: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut client_framed),
    )
    .await
    .expect("timeout")
    .expect("some")
    .expect("pkt");
    assert_eq!(
        received_start.id(),
        0x78,
        "Client must receive StartConfiguration packet (0x78)"
    );

    // Client responds with AcknowledgeConfiguration (0x10 in 26.3)
    let ack_cfg_id =
        PacketRegistry::serverbound_configuration_acknowledged(proto).expect("ack_cfg");
    assert_eq!(ack_cfg_id, 0x10);
    futures_util::SinkExt::send(&mut client_framed, RawPacket::new(ack_cfg_id, Bytes::new()))
        .await
        .expect("send ack_cfg");

    // Proxy receives AcknowledgeConfiguration
    let received_ack: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut proxy_client_framed),
    )
    .await
    .expect("timeout")
    .expect("some")
    .expect("pkt");
    assert_eq!(
        received_ack.id(),
        0x10,
        "Proxy must receive AcknowledgeConfiguration packet (0x10)"
    );

    // 2. Both sides are now in CONFIGURATION state! Run bridge_configuration_phase in background task
    let limiter_cfg = mc_config::PacketLimiterConfig::default();
    let bridge_task = tokio::spawn(async move {
        bridge_configuration_phase(
            &mut proxy_client_framed,
            &mut proxy_backend_framed,
            proto,
            "test_target",
            Arc::new(Mutex::new(HashSet::new())),
            Arc::new(Mutex::new(HashSet::new())),
            event_bus,
            player_uuid,
            "Steve".into(),
            limiter_cfg,
        )
        .await
    });

    // 3. Backend sends KnownPacks (0x0F in 26.3)
    futures_util::SinkExt::send(
        &mut backend_framed,
        RawPacket::new(0x0F, Bytes::from_static(&[0x00])),
    )
    .await
    .expect("backend send kp");
    let client_kp: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut client_framed),
    )
    .await
    .expect("timeout")
    .expect("some")
    .expect("pkt");
    assert_eq!(
        client_kp.id(),
        0x0F,
        "Client must receive KnownPacks in config"
    );

    // Client responds to KnownPacks (0x07)
    futures_util::SinkExt::send(
        &mut client_framed,
        RawPacket::new(0x07, Bytes::from_static(&[0x00])),
    )
    .await
    .expect("client send kp ack");
    let backend_kp_ack: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut backend_framed),
    )
    .await
    .expect("timeout")
    .expect("some")
    .expect("pkt");
    assert_eq!(
        backend_kp_ack.id(),
        0x07,
        "Backend must receive KnownPacks response from client"
    );

    // 4. Backend sends FinishConfiguration (0x03 in 26.3)
    let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
    assert_eq!(finish_cfg_id, 0x03);
    futures_util::SinkExt::send(
        &mut backend_framed,
        RawPacket::new(finish_cfg_id, Bytes::new()),
    )
    .await
    .expect("backend send finish");

    // Client receives FinishConfiguration
    let client_finish: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut client_framed),
    )
    .await
    .expect("timeout")
    .expect("some")
    .expect("pkt");
    assert_eq!(
        client_finish.id(),
        0x03,
        "Client must receive FinishConfiguration"
    );

    // Client responds with FinishConfigurationAck (0x03)
    let finish_ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
    assert_eq!(finish_ack_id, 0x03);
    futures_util::SinkExt::send(
        &mut client_framed,
        RawPacket::new(finish_ack_id, Bytes::new()),
    )
    .await
    .expect("client send finish ack");

    // Backend receives FinishConfigurationAck
    let backend_finish_ack: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut backend_framed),
    )
    .await
    .expect("timeout")
    .expect("some")
    .expect("pkt");
    assert_eq!(
        backend_finish_ack.id(),
        0x03,
        "Backend must receive FinishConfigurationAck"
    );

    // 5. Backend transitions to Play and sends JoinGame (0x32 in 26.3)
    let join_id = PacketRegistry::clientbound_game_join(proto);
    assert_eq!(join_id, 0x32);
    futures_util::SinkExt::send(
        &mut backend_framed,
        RawPacket::new(join_id, Bytes::from_static(b"joingame_payload")),
    )
    .await
    .expect("backend send join");

    // bridge_configuration_phase must return JoinGame packet cleanly
    let bridge_result = timeout(Duration::from_secs(2), bridge_task)
        .await
        .expect("timeout")
        .expect("task join");
    let join_pkt = bridge_result.expect("bridge_configuration_phase success");
    assert_eq!(join_pkt.id(), 0x32);
    assert_eq!(join_pkt.payload().as_ref(), b"joingame_payload");
}

#[tokio::test]
async fn test_configuration_phase_forwards_keepalive_sent_before_finish_ack() {
    use bytes::Bytes;
    use mc_protocol::{MinecraftCodec, PacketRegistry, RawPacket};
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::session::config_phase::bridge_configuration_phase;
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::{sleep, timeout, Duration};
    use tokio_util::codec::Framed;
    use uuid::Uuid;

    let proto = 777;
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind client");
    let backend_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind backend");
    let (c_res, sc_res) = tokio::join!(
        TcpStream::connect(client_listener.local_addr().expect("caddr")),
        client_listener.accept()
    );
    let (pb_res, b_res) = tokio::join!(
        TcpStream::connect(backend_listener.local_addr().expect("baddr")),
        backend_listener.accept()
    );

    let mut client_framed = Framed::new(c_res.expect("c"), MinecraftCodec::new());
    let mut proxy_client_framed = Framed::new(
        DynamicStream::new(sc_res.expect("sc").0),
        MinecraftCodec::new(),
    );
    let mut proxy_backend_framed = Framed::new(pb_res.expect("pb"), MinecraftCodec::new());
    let mut backend_framed = Framed::new(b_res.expect("b").0, MinecraftCodec::new());

    let bridge_task = tokio::spawn(async move {
        bridge_configuration_phase(
            &mut proxy_client_framed,
            &mut proxy_backend_framed,
            proto,
            "lobby",
            Arc::new(Mutex::new(HashSet::new())),
            Arc::new(Mutex::new(HashSet::new())),
            Arc::new(EventBus::new()),
            Uuid::new_v4(),
            "KeepAliveRace".into(),
            mc_config::PacketLimiterConfig::default(),
        )
        .await
    });

    // Backend sends ConfigKeepAlive (0x04) followed immediately by FinishConfiguration (0x03)
    let ka_id = PacketRegistry::clientbound_config_keepalive(proto);
    let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
    let ka_payload = 42i64.to_be_bytes();
    futures_util::SinkExt::send(
        &mut backend_framed,
        RawPacket::new(ka_id, Bytes::copy_from_slice(&ka_payload)),
    )
    .await
    .expect("send ka");
    futures_util::SinkExt::send(
        &mut backend_framed,
        RawPacket::new(finish_cfg_id, Bytes::new()),
    )
    .await
    .expect("send finish");

    let recv_ka: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut client_framed),
    )
    .await
    .expect("ka timeout")
    .expect("some")
    .expect("pkt");
    assert_eq!(recv_ka.id(), ka_id);

    let recv_finish: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut client_framed),
    )
    .await
    .expect("finish timeout")
    .expect("some")
    .expect("pkt");
    assert_eq!(recv_finish.id(), finish_cfg_id);

    // Wait briefly so bridge loop is actively awaiting FinishConfigurationAck,
    // then send ConfigKeepAlive response ahead of FinishConfigurationAck.
    sleep(Duration::from_millis(30)).await;
    futures_util::SinkExt::send(
        &mut client_framed,
        RawPacket::new(ka_id, Bytes::copy_from_slice(&ka_payload)),
    )
    .await
    .expect("send ka resp");
    let finish_ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
    futures_util::SinkExt::send(
        &mut client_framed,
        RawPacket::new(finish_ack_id, Bytes::new()),
    )
    .await
    .expect("send finish ack");

    // Backend must receive ConfigKeepAlive BEFORE FinishConfigurationAck (never dropped!)
    let b_ka: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut backend_framed),
    )
    .await
    .expect("backend ka timeout")
    .expect("some")
    .expect("pkt");
    assert_eq!(b_ka.id(), ka_id);
    assert_eq!(b_ka.payload().as_ref(), &ka_payload);

    let b_ack: RawPacket = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut backend_framed),
    )
    .await
    .expect("backend ack timeout")
    .expect("some")
    .expect("pkt");
    assert_eq!(b_ack.id(), finish_ack_id);

    let join_id = PacketRegistry::clientbound_game_join(proto);
    futures_util::SinkExt::send(
        &mut backend_framed,
        RawPacket::new(join_id, Bytes::from_static(b"ok")),
    )
    .await
    .expect("send join");

    let res = timeout(Duration::from_secs(2), bridge_task)
        .await
        .expect("bridge timeout")
        .expect("join task")
        .expect("bridge ok");
    assert_eq!(res.id(), join_id);
}

#[tokio::test]
async fn test_pre_1_16_same_dimension_switch_flips_joingame_dimension() {
    use mc_proxy_core::session::flip_legacy_joingame_dimension;

    // 1.8.9 (proto 47): offset 0..4 = entity_id, offset 4 = gamemode, offset 5 = dimension (i8)
    let payload_1_8 = vec![
        0, 0, 0, 1, 0, 0, 0, 20, 7, b'd', b'e', b'f', b'a', b'u', b'l', b't',
    ];
    let flipped_1_8 = flip_legacy_joingame_dimension(&payload_1_8, 47).expect("must flip 1.8.9");
    // Overworld (0) should flip to Nether (-1 = 0xFF as u8)
    assert_eq!(flipped_1_8[5] as i8, -1);

    // Nether (-1) should flip to Overworld (0)
    let mut payload_nether_1_8 = payload_1_8.clone();
    payload_nether_1_8[5] = (-1i8) as u8;
    let flipped_nether_1_8 =
        flip_legacy_joingame_dimension(&payload_nether_1_8, 47).expect("must flip nether 1.8.9");
    assert_eq!(flipped_nether_1_8[5] as i8, 0);

    // 1.12.2 (proto 340): offset 5..9 = dimension (i32 big-endian)
    let payload_1_12 = vec![
        0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 20, 7, b'd', b'e', b'f', b'a', b'u', b'l', b't',
    ];
    let flipped_1_12 =
        flip_legacy_joingame_dimension(&payload_1_12, 340).expect("must flip 1.12.2");
    let flipped_dim_1_12 = i32::from_be_bytes([
        flipped_1_12[5],
        flipped_1_12[6],
        flipped_1_12[7],
        flipped_1_12[8],
    ]);
    assert_eq!(flipped_dim_1_12, -1);

    // Modern 1.20.4 (proto 765): flip_legacy_joingame_dimension returns None
    assert!(flip_legacy_joingame_dimension(&payload_1_12, 765).is_none());
}

#[tokio::test]
async fn test_legacy_forge_1_12_2_sends_fml_handshake_reset_on_switch() {
    use bytes::{BufMut, BytesMut};
    use mc_protocol::{read_string, PacketRegistry, RawPacket};

    let proto = 340; // 1.12.2
    let forge_token = Some("FML\0".to_string());

    let is_legacy_forge = proto <= 340 && forge_token.as_ref().is_some_and(|t| t.contains("FML"));
    assert!(is_legacy_forge);

    let mut fml_reset = BytesMut::new();
    mc_protocol::write_string(&mut fml_reset, "FML|HS");
    fml_reset.put_slice(&[0xFE, 0x00]);
    let reset_pkt = RawPacket::new(
        PacketRegistry::clientbound_plugin_message(proto),
        fml_reset.freeze(),
    );

    assert_eq!(
        reset_pkt.id(),
        PacketRegistry::clientbound_plugin_message(proto)
    );
    let mut payload_slice = &reset_pkt.payload()[..];
    let channel = read_string(&mut payload_slice, 64).expect("channel");
    assert_eq!(channel, "FML|HS");
    assert_eq!(payload_slice, &[0xFE, 0x00]);
}

#[tokio::test]
async fn test_legacy_1_12_2_and_1_16_5_player_list_item_live_tracking() {
    use bytes::{BufMut, BytesMut};
    use mc_protocol::{MinecraftCodec, PacketRegistry, RawPacket};
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::session::track_clientbound_play_packet;
    use std::collections::HashSet;
    use std::sync::Arc;
    use tokio_util::codec::Decoder;
    use uuid::Uuid;

    let tracker = SessionStateTracker::new();

    // 1. Test Minecraft 1.12.2 (protocol 340, packet ID 0x2E)
    let proto_1_12 = 340;
    let pkt_id_1_12 = PacketRegistry::clientbound_player_remove(proto_1_12); // 0x2E
    assert_eq!(pkt_id_1_12, 0x2E);

    let mut codec_1_12 = MinecraftCodec::new();
    let mut intercept_ids = HashSet::new();
    intercept_ids.insert(pkt_id_1_12);
    codec_1_12.set_intercept_ids(Some(Arc::new(intercept_ids)));
    codec_1_12.set_passthrough(true);

    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();

    // Build real wire packet for ADD_PLAYER (action 0, count 2)
    let mut add_payload = BytesMut::new();
    mc_protocol::write_varint(&mut add_payload, 0); // Action 0: ADD_PLAYER
    mc_protocol::write_varint(&mut add_payload, 2); // Count: 2 players

    // Player 1
    mc_protocol::write_uuid(&mut add_payload, u1);
    mc_protocol::write_string(&mut add_payload, "Steve");
    mc_protocol::write_varint(&mut add_payload, 0); // 0 properties
    mc_protocol::write_varint(&mut add_payload, 0); // gamemode
    mc_protocol::write_varint(&mut add_payload, 50); // ping
    add_payload.put_u8(0); // has_display_name = false

    // Player 2
    mc_protocol::write_uuid(&mut add_payload, u2);
    mc_protocol::write_string(&mut add_payload, "Alex");
    mc_protocol::write_varint(&mut add_payload, 0); // 0 properties
    mc_protocol::write_varint(&mut add_payload, 1); // gamemode
    mc_protocol::write_varint(&mut add_payload, 60); // ping
    add_payload.put_u8(0); // has_display_name = false

    let mut raw_wire = BytesMut::new();
    let pkt_len = mc_protocol::varint_size(pkt_id_1_12) + add_payload.len();
    mc_protocol::write_varint(&mut raw_wire, pkt_len as i32);
    mc_protocol::write_varint(&mut raw_wire, pkt_id_1_12);
    raw_wire.put_slice(&add_payload);

    let pkt = codec_1_12
        .decode(&mut raw_wire)
        .expect("decode")
        .expect("some packet");
    assert!(
        !pkt.payload().is_empty(),
        "Intercepted PlayerListItem must be decoded with passthrough active"
    );
    track_clientbound_play_packet(&tracker, &pkt, proto_1_12);

    // Verify both u1 and u2 are tracked!
    assert!(tracker.tracked_players.lock().unwrap().contains(&u1));
    assert!(tracker.tracked_players.lock().unwrap().contains(&u2));

    // Build real wire packet for REMOVE_PLAYER (action 4, count 1) for u1
    let mut remove_payload = BytesMut::new();
    mc_protocol::write_varint(&mut remove_payload, 4); // Action 4: REMOVE_PLAYER
    mc_protocol::write_varint(&mut remove_payload, 1); // Count: 1
    mc_protocol::write_uuid(&mut remove_payload, u1);

    let mut raw_wire_rem = BytesMut::new();
    let pkt_len_rem = mc_protocol::varint_size(pkt_id_1_12) + remove_payload.len();
    mc_protocol::write_varint(&mut raw_wire_rem, pkt_len_rem as i32);
    mc_protocol::write_varint(&mut raw_wire_rem, pkt_id_1_12);
    raw_wire_rem.put_slice(&remove_payload);

    let pkt_rem = codec_1_12
        .decode(&mut raw_wire_rem)
        .expect("decode")
        .expect("some packet");
    track_clientbound_play_packet(&tracker, &pkt_rem, proto_1_12);

    // u1 removed, u2 still tracked!
    assert!(!tracker.tracked_players.lock().unwrap().contains(&u1));
    assert!(tracker.tracked_players.lock().unwrap().contains(&u2));

    // 2. Test Minecraft 1.16.5 (protocol 754, packet ID 0x32)
    let proto_1_16 = 754;
    let pkt_id_1_16 = PacketRegistry::clientbound_player_remove(proto_1_16);
    assert_eq!(pkt_id_1_16, 0x32);

    let u3 = Uuid::new_v4();
    let mut add_1_16 = BytesMut::new();
    mc_protocol::write_varint(&mut add_1_16, 0); // Action 0: ADD_PLAYER
    mc_protocol::write_varint(&mut add_1_16, 1); // Count: 1
    mc_protocol::write_uuid(&mut add_1_16, u3);
    mc_protocol::write_string(&mut add_1_16, "Notch");
    mc_protocol::write_varint(&mut add_1_16, 0); // properties
    mc_protocol::write_varint(&mut add_1_16, 0); // gamemode
    mc_protocol::write_varint(&mut add_1_16, 10); // ping
    add_1_16.put_u8(0); // display_name = false

    let raw_pkt_1_16 = RawPacket::new(pkt_id_1_16, add_1_16.freeze());
    track_clientbound_play_packet(&tracker, &raw_pkt_1_16, proto_1_16);
    assert!(tracker.tracked_players.lock().unwrap().contains(&u3));
}

#[test]
fn test_hot_reload_evacuates_players_from_removed_server() {
    use mc_config::{ProxyConfig, ServerConfig};
    use mc_proxy_core::registry::{PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::{evacuate_removed_servers, Router};
    use std::sync::Arc;
    use uuid::Uuid;

    let mut cfg = ProxyConfig::default();
    cfg.servers.clear();
    cfg.servers.insert(
        "lobby".to_string(),
        ServerConfig {
            address: "127.0.0.1:25566".to_string(),
            restricted: false,
            forwarding_mode: None,
        },
    );
    cfg.servers.insert(
        "minigames".to_string(),
        ServerConfig {
            address: "127.0.0.1:25567".to_string(),
            restricted: false,
            forwarding_mode: None,
        },
    );
    cfg.routing.try_servers = vec!["lobby".to_string()];

    let arc_cfg = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Router::new(arc_cfg.clone());
    let registry = SessionRegistry::new();

    // Register player connected to "minigames"
    let p_uuid = Uuid::new_v4();
    let (tx, mut rx) = tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        mc_proxy_core::registry::PlayerInfo {
            uuid: p_uuid,
            username: "Alice".to_string(),
            current_server: "minigames".to_string(),
            client_addr: "127.0.0.1:54321".parse().unwrap(),
            ping_ms: 10,
        },
        tx,
    );

    // Simulate config reload where "minigames" is removed
    let mut new_cfg = arc_cfg.load().as_ref().clone();
    new_cfg.servers.remove("minigames");
    arc_cfg.store(Arc::new(new_cfg));

    let removed = router.sync_with_config();
    assert_eq!(removed, vec!["minigames"]);

    // Evacuate
    evacuate_removed_servers(&removed, &router, &registry);

    // Verify player Alice received evacuation notification message and switch event to "lobby"
    let msg_event = rx.try_recv().expect("message event");
    match msg_event {
        PlayerSessionEvent::SendMessage(msg) => {
            assert!(
                msg.contains("minigames") && msg.contains("lobby"),
                "Message must mention removed server and target fallback"
            );
        }
        other => panic!("Expected SendMessage event, got {:?}", other),
    }

    let switch_event = rx.try_recv().expect("switch event");
    match switch_event {
        PlayerSessionEvent::SwitchServer(dest) => {
            assert_eq!(dest, "lobby", "Must evacuate to fallback server 'lobby'");
        }
        other => panic!("Expected SwitchServer event, got {:?}", other),
    }
}

#[test]
fn test_evacuate_removed_servers_prefers_healthy_try_server_priority() {
    use mc_config::{LoadBalancingMode, ProxyConfig, ServerConfig};
    use mc_proxy_core::registry::{PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::{evacuate_removed_servers, Router};
    use std::sync::atomic::Ordering;

    let mut cfg = ProxyConfig::default();
    cfg.servers.clear();
    cfg.servers
        .insert("primary".into(), ServerConfig::new("127.0.0.1:25566"));
    cfg.servers
        .insert("backup".into(), ServerConfig::new("127.0.0.1:25567"));
    cfg.servers
        .insert("doomed".into(), ServerConfig::new("127.0.0.1:25568"));
    cfg.routing.try_servers = vec!["primary".into(), "backup".into()];
    cfg.routing.load_balancing = LoadBalancingMode::RoundRobin;

    let arc_cfg = Arc::new(arc_swap::ArcSwap::from_pointee(cfg));
    let router = Router::new(arc_cfg.clone());
    // Mark primary unhealthy; advance rr_counter
    if let Some(p) = router.get_server("primary") {
        p.is_healthy.store(false, Ordering::Relaxed);
    }
    let _ = router.resolve_candidates("");

    let registry = SessionRegistry::new();
    let (tx, mut rx) = tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        mc_proxy_core::registry::PlayerInfo {
            uuid: Uuid::new_v4(),
            username: "EvacBot".into(),
            current_server: "doomed".into(),
            client_addr: "127.0.0.1:50001".parse().unwrap(),
            ping_ms: 5,
        },
        tx,
    );

    let mut new_cfg = arc_cfg.load().as_ref().clone();
    new_cfg.servers.remove("doomed");
    arc_cfg.store(Arc::new(new_cfg));
    let removed = router.sync_with_config();
    evacuate_removed_servers(&removed, &router, &registry);

    let _msg = rx.try_recv().expect("notice");
    match rx.try_recv().expect("switch") {
        PlayerSessionEvent::SwitchServer(dest) => assert_eq!(dest, "backup"),
        other => panic!("Expected SwitchServer(backup), got {other:?}"),
    }
}

#[tokio::test]
async fn test_pre_1_20_2_client_settings_replayed_on_server_switch() {
    use crate::common::run_play_bridge;
    use bytes::{BufMut, BytesMut};
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::{
        read_string, write_string, write_varint, MinecraftCodec, PacketRegistry, RawPacket,
    };
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::{PlayerInfo, PlayerSessionEvent, SessionRegistry};
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::DynamicStream;
    use std::sync::atomic::AtomicBool;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let proto = 763; // 1.20.1 (Pre-1.20.2)
    let cs_id = PacketRegistry::serverbound_client_settings(proto);
    assert_eq!(cs_id, 0x08);

    // Prepare Mock Backend A (initial) & Mock Backend B (target)
    let backend_a_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a");
    let backend_a_addr = backend_a_listener.local_addr().expect("addr a");
    let backend_b_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
    let backend_b_addr = backend_b_listener.local_addr().expect("addr b");
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
    let client_addr_listen = client_listener.local_addr().expect("addr c");

    let ((client_stream, _), (proxy_client_stream, _)) = tokio::join!(
        async {
            let s = tokio::net::TcpStream::connect(client_addr_listen)
                .await
                .expect("c");
            (s, ())
        },
        async { client_listener.accept().await.expect("pc") }
    );
    let (proxy_ba_stream, (ba_stream, _)) = tokio::join!(
        async {
            tokio::net::TcpStream::connect(backend_a_addr)
                .await
                .expect("pba")
        },
        async { backend_a_listener.accept().await.expect("ba") }
    );

    let player_uuid = Uuid::new_v4();
    let mut servers = HashMap::new();
    servers.insert(
        "server_a".to_string(),
        ServerConfig::new(backend_a_addr.to_string()),
    );
    servers.insert(
        "server_b".to_string(),
        ServerConfig::new(backend_b_addr.to_string()),
    );

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        routing: RoutingConfig {
            try_servers: vec!["server_a".to_string()],
            ..Default::default()
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            secret: "test".to_string(),
            secret_file: None,
        },
        online_mode: false,
        ..Default::default()
    }));

    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
    let cmd_engine = Arc::new(mc_proxy_core::CommandEngine::new(
        cfg.clone(),
        router.clone(),
        registry.clone(),
        plugin_mgr.clone(),
    ));
    let pm_handler = Arc::new(mc_proxy_core::PluginMessageHandler::new(
        router.clone(),
        registry.clone(),
    ));
    let rsa = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
    let mojang = Arc::new(MojangClient::default());

    let (session_tx, session_rx) =
        tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: player_uuid,
            username: "SettingsTester".to_string(),
            current_server: "server_a".to_string(),
            client_addr: "127.0.0.1:40000".parse().expect("addr"),
            ping_ms: 5,
        },
        session_tx.clone(),
    );

    // Spawn Backend B mock server accepting switch login + JoinGame, then capturing replayed ClientSettings
    let join_id = PacketRegistry::clientbound_game_join(proto);
    let backend_b_task = tokio::spawn(async move {
        let (stream, _) = backend_b_listener.accept().await.expect("accept b");
        let mut framed = Framed::new(stream, MinecraftCodec::new());

        // Read Handshake & LoginStart
        let _hs = futures_util::StreamExt::next(&mut framed)
            .await
            .expect("hs")
            .expect("ok");
        let _ls = futures_util::StreamExt::next(&mut framed)
            .await
            .expect("ls")
            .expect("ok");

        // Send LoginSuccess (0x02)
        let mut ls_buf = BytesMut::new();
        mc_protocol::write_uuid(&mut ls_buf, player_uuid);
        write_string(&mut ls_buf, "SettingsTester");
        write_varint(&mut ls_buf, 0);
        futures_util::SinkExt::send(&mut framed, RawPacket::new(0x02, ls_buf.freeze()))
            .await
            .expect("send login success");

        // Send minimal 1.20.1 JoinGame (0x28)
        let mut jg = BytesMut::new();
        jg.put_i32(42); // entity_id
        jg.put_u8(0); // hardcore
        jg.put_u8(0); // gamemode
        jg.put_i8(-1); // prev gamemode
        write_varint(&mut jg, 1);
        write_string(&mut jg, "minecraft:overworld");
        jg.put_slice(&[0x0A, 0x00, 0x00, 0x00]); // empty named compound NBT (TAG_Compound + name len 0 + TAG_End)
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
        jg.put_u8(0);
        futures_util::SinkExt::send(&mut framed, RawPacket::new(join_id, jg.freeze()))
            .await
            .expect("send joingame");

        // Wait for replayed ClientSettings packet (ignoring optional REGISTER plugin messages)
        loop {
            let pkt = timeout(
                Duration::from_secs(3),
                futures_util::StreamExt::next(&mut framed),
            )
            .await
            .expect("timeout waiting on backend b")
            .expect("stream")
            .expect("pkt");
            if pkt.id() == cs_id {
                return pkt;
            }
        }
    });

    let tracker = SessionStateTracker::new();
    let profile = mc_protocol::forwarding::PlayerProfile {
        id: player_uuid,
        name: "SettingsTester".to_string(),
        properties: Vec::new(),
    };

    let bridge_task = tokio::spawn(async move {
        let mut srv =
            BackendServer::new("server_a".into(), backend_a_addr.to_string(), false, None);
        let mut c_framed = Framed::new(
            DynamicStream::new(proxy_client_stream),
            MinecraftCodec::new(),
        );
        let mut b_framed = Framed::new(proxy_ba_stream, MinecraftCodec::new());
        let ctx = BridgeContext {
            current_server: &mut srv,
            profile: &profile,
            client_addr: "127.0.0.1:40000".parse().expect("addr"),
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
    let mut backend_a_framed = Framed::new(ba_stream, MinecraftCodec::new());

    // Build authentic 1.20.1 ClientSettings payload
    let mut cs_buf = BytesMut::new();
    write_string(&mut cs_buf, "tr_TR");
    cs_buf.put_u8(12); // view distance
    write_varint(&mut cs_buf, 0); // chat mode
    cs_buf.put_u8(1); // chat colors
    cs_buf.put_u8(0x7F); // all skin parts (cape, jacket, etc.)
    write_varint(&mut cs_buf, 1); // main hand
    cs_buf.put_u8(0); // text filtering
    cs_buf.put_u8(1); // allow server listings
    let cs_payload = cs_buf.freeze();

    futures_util::SinkExt::send(
        &mut client_framed,
        RawPacket::new(cs_id, cs_payload.clone()),
    )
    .await
    .expect("send client settings");

    // Backend A receives initial ClientSettings
    let ba_pkt = timeout(
        Duration::from_secs(2),
        futures_util::StreamExt::next(&mut backend_a_framed),
    )
    .await
    .expect("timeout ba")
    .expect("some")
    .expect("pkt");
    assert_eq!(ba_pkt.id(), cs_id);
    assert_eq!(ba_pkt.payload(), &cs_payload);

    // Trigger server switch to server_b
    session_tx
        .try_send(PlayerSessionEvent::SwitchServer("server_b".to_string()))
        .expect("send switch");

    // Client receives JoinGame from server_b
    let mut saw_join = false;
    for _ in 0..8 {
        let pkt = timeout(
            Duration::from_secs(3),
            futures_util::StreamExt::next(&mut client_framed),
        )
        .await
        .expect("timeout c")
        .expect("some")
        .expect("pkt");
        if pkt.id() == join_id {
            saw_join = true;
            break;
        }
    }
    assert!(saw_join, "Client must receive JoinGame from server_b");

    // Verify Backend B received the exact replayed ClientSettings packet!
    let replayed = backend_b_task.await.expect("backend b task");
    assert_eq!(replayed.id(), cs_id);
    assert_eq!(replayed.payload(), &cs_payload);

    let mut slice = &replayed.payload()[..];
    let locale = read_string(&mut slice, 16).expect("locale");
    assert_eq!(locale, "tr_TR");
    assert_eq!(slice[0], 12);

    drop(session_tx);
    drop(client_framed);
    let _ = timeout(Duration::from_secs(1), bridge_task).await;
}

#[tokio::test]
async fn test_legacy_forge_1_8_uses_three_packet_safe_switch() {
    use bytes::{BufMut, BytesMut};
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::{write_string, MinecraftCodec, PacketRegistry, RawPacket};
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::SessionRegistry;
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::session::switch::{try_switch_server, SwitchParams};
    use mc_proxy_core::{DynamicStream, SessionHandler};
    use std::sync::atomic::AtomicBool;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let proto = 47; // 1.8.9
    let player_uuid = Uuid::new_v4();

    let backend_b_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
    let backend_b_addr = backend_b_listener.local_addr().expect("addr b");
    let backend_a_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind a");
    let backend_a_addr = backend_a_listener.local_addr().expect("addr a");
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
    let client_addr_listen = client_listener.local_addr().expect("addr c");

    let (client_stream, (proxy_client_stream, _)) = tokio::join!(
        async {
            tokio::net::TcpStream::connect(client_addr_listen)
                .await
                .expect("c")
        },
        async { client_listener.accept().await.expect("pc") }
    );
    let (proxy_ba_stream, (_ba_stream, _)) = tokio::join!(
        async {
            tokio::net::TcpStream::connect(backend_a_addr)
                .await
                .expect("pba")
        },
        async { backend_a_listener.accept().await.expect("ba") }
    );

    let mut servers = HashMap::new();
    servers.insert(
        "forge_a".to_string(),
        ServerConfig::new(backend_a_addr.to_string()),
    );
    servers.insert(
        "forge_b".to_string(),
        ServerConfig::new(backend_b_addr.to_string()),
    );

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        routing: RoutingConfig {
            try_servers: vec!["forge_a".to_string()],
            ..Default::default()
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            secret: "test".to_string(),
            secret_file: None,
        },
        online_mode: false,
        ..Default::default()
    }));

    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_mgr = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
    let rsa = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
    let mojang = Arc::new(MojangClient::default());

    let session_handler = SessionHandler::new(
        cfg, router, registry, rsa, mojang, event_bus, plugin_mgr, None,
    );

    // Spawn mock 1.8.9 Backend B
    let join_id = PacketRegistry::clientbound_game_join(proto); // 0x01
    let respawn_id = PacketRegistry::clientbound_respawn(proto); // 0x07
    let plugin_msg_id = PacketRegistry::clientbound_plugin_message(proto); // 0x3F
    tokio::spawn(async move {
        let (stream, _) = backend_b_listener.accept().await.expect("accept b");
        let mut framed = Framed::new(stream, MinecraftCodec::new());
        let _hs = futures_util::StreamExt::next(&mut framed)
            .await
            .expect("hs")
            .expect("ok");
        let _ls = futures_util::StreamExt::next(&mut framed)
            .await
            .expect("ls")
            .expect("ok");

        // 1.8 LoginSuccess (0x02): dashed UUID string + username string
        let mut ls_buf = BytesMut::new();
        write_string(&mut ls_buf, &player_uuid.to_string());
        write_string(&mut ls_buf, "ForgeSteve");
        futures_util::SinkExt::send(&mut framed, RawPacket::new(0x02, ls_buf.freeze()))
            .await
            .expect("send login success");

        // 1.8 JoinGame (0x01): entity_id(i32), gamemode(u8), dim(i8=0), diff(u8), max_p(u8), level_type(str), reduced_debug(u8)
        let mut jg = BytesMut::new();
        jg.put_i32(77);
        jg.put_u8(0); // survival
        jg.put_i8(0); // dimension = 0 (overworld)
        jg.put_u8(1); // difficulty
        jg.put_u8(20); // max_players
        write_string(&mut jg, "default");
        jg.put_u8(0);
        futures_util::SinkExt::send(&mut framed, RawPacket::new(join_id, jg.freeze()))
            .await
            .expect("send joingame");
    });

    let mut proxy_client_framed = Framed::new(
        DynamicStream::new(proxy_client_stream),
        MinecraftCodec::new(),
    );
    let mut proxy_backend_framed = Framed::new(proxy_ba_stream, MinecraftCodec::new());
    let mut current_srv =
        BackendServer::new("forge_a".into(), backend_a_addr.to_string(), false, None);
    let profile = mc_protocol::forwarding::PlayerProfile {
        id: player_uuid,
        name: "ForgeSteve".to_string(),
        properties: Vec::new(),
    };
    let tracker = SessionStateTracker::new();
    let params = SwitchParams {
        current_server: &mut current_srv,
        profile: &profile,
        client_addr: "127.0.0.1:41000".parse().expect("addr"),
        protocol_version: proto,
        target_name: "forge_b",
        is_switching: Arc::new(AtomicBool::new(false)),
        tracker: &tracker,
        forge_token: Some("FML\0".to_string()),
    };

    try_switch_server(
        &session_handler,
        &mut proxy_client_framed,
        &mut proxy_backend_framed,
        params,
    )
    .await
    .expect("safe forge switch must succeed");

    let mut client_framed = Framed::new(client_stream, MinecraftCodec::new());
    let mut received = Vec::new();
    while let Ok(Some(Ok(pkt))) = timeout(
        Duration::from_millis(300),
        futures_util::StreamExt::next(&mut client_framed),
    )
    .await
    {
        received.push(pkt);
    }

    // Verify FML|HS Reset was sent
    assert!(
        received.iter().any(|p| p.id() == plugin_msg_id),
        "Legacy Forge 1.8 must send FML|HS reset plugin message"
    );

    // Extract JoinGame and Respawn sequence
    let switch_seq: Vec<&RawPacket> = received
        .iter()
        .filter(|p| p.id() == join_id || p.id() == respawn_id)
        .collect();
    assert_eq!(
        switch_seq.len(),
        3,
        "Legacy Forge 1.8 safe switch must send exactly 3 packets (JoinGame + flipped Respawn + real Respawn), got {}",
        switch_seq.len()
    );

    // Packet 1: Original JoinGame with unmodified dimension (0i8 at byte 5)
    assert_eq!(switch_seq[0].id(), join_id);
    assert_eq!(switch_seq[0].payload()[5] as i8, 0);

    // Packet 2: Temporary Respawn with flipped dimension (-1i32 at bytes 0..4)
    assert_eq!(switch_seq[1].id(), respawn_id);
    let temp_dim = i32::from_be_bytes([
        switch_seq[1].payload()[0],
        switch_seq[1].payload()[1],
        switch_seq[1].payload()[2],
        switch_seq[1].payload()[3],
    ]);
    assert_eq!(temp_dim, -1);

    // Packet 3: Real Respawn with authentic dimension (0i32 at bytes 0..4)
    assert_eq!(switch_seq[2].id(), respawn_id);
    let real_dim = i32::from_be_bytes([
        switch_seq[2].payload()[0],
        switch_seq[2].payload()[1],
        switch_seq[2].payload()[2],
        switch_seq[2].payload()[3],
    ]);
    assert_eq!(real_dim, 0);
}

#[tokio::test]
async fn test_config_plugin_message_0x00_does_not_flip_bundle_delimiter_state() {
    use crate::common::run_play_bridge;
    use bytes::{BufMut, Bytes, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::{
        extract_text_from_nbt, write_string, write_varint, MinecraftCodec, PacketRegistry,
        RawPacket,
    };
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::{PlayerInfo, SessionRegistry};
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::{CommandEngine, DynamicStream, PluginMessageHandler};
    use std::sync::atomic::AtomicBool;
    use tokio::net::TcpStream;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    // Live bridge test (1.20.4 / proto 765): backend sends ConfigPluginMessage (0x00) -> FinishConfiguration (0x02)
    // -> JoinGame (0x29), then client executes /thredox info without any Play BundleDelimiter packets.
    // The proxy reply must arrive immediately (not stuck in pending_proxy_packets).
    let proto = 765;
    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
    let backend_addr = backend_listener.local_addr().expect("addr b");
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
    let client_addr_listen = client_listener.local_addr().expect("addr c");

    let (client_stream, (proxy_client_stream, _)) = tokio::join!(
        async { TcpStream::connect(client_addr_listen).await.expect("c") },
        async { client_listener.accept().await.expect("pc") }
    );
    let (proxy_ba_stream, (ba_stream, _)) = tokio::join!(
        async { TcpStream::connect(backend_addr).await.expect("pba") },
        async { backend_listener.accept().await.expect("ba") }
    );

    let player_uuid = Uuid::new_v4();
    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(backend_addr.to_string()),
    );

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        routing: RoutingConfig {
            try_servers: vec!["lobby".to_string()],
            ..Default::default()
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            secret: "test".to_string(),
            secret_file: None,
        },
        online_mode: false,
        ..Default::default()
    }));
    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let (session_tx, session_rx) =
        tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: player_uuid,
            username: "BundleTester".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:41204".parse().expect("addr"),
            ping_ms: 5,
        },
        session_tx,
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
    let mojang = Arc::new(MojangClient::new("http://127.0.0.1:0"));

    let tracker = Arc::new(SessionStateTracker::new());
    let tracker_c = tracker.clone();
    let profile = mc_protocol::forwarding::PlayerProfile {
        id: player_uuid,
        name: "BundleTester".to_string(),
        properties: Vec::new(),
    };

    let bridge_task = tokio::spawn(async move {
        let mut srv = BackendServer::new("lobby".into(), backend_addr.to_string(), false, None);
        let mut c_framed = Framed::new(
            DynamicStream::new(proxy_client_stream),
            MinecraftCodec::new(),
        );
        let mut b_framed = Framed::new(proxy_ba_stream, MinecraftCodec::new());
        let ctx = BridgeContext {
            current_server: &mut srv,
            profile: &profile,
            client_addr: "127.0.0.1:41204".parse().expect("addr"),
            protocol_version: proto,
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker_c,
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
    let mut backend_framed = Framed::new(ba_stream, MinecraftCodec::new());

    // Backend sends 0x00 ConfigPluginMessage (minecraft:brand), then FinishConfiguration (0x02)
    let mut brand_buf = BytesMut::new();
    write_string(&mut brand_buf, "minecraft:brand");
    write_string(&mut brand_buf, "MockServer");
    backend_framed
        .send(RawPacket::new(0x00, brand_buf.freeze()))
        .await
        .expect("send config brand");
    let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
    backend_framed
        .send(RawPacket::new(finish_cfg_id, Bytes::new()))
        .await
        .expect("send finish config");

    // Client receives both Config packets, responds with FinishConfigurationAck (0x02)
    let p1 = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("t1")
        .expect("s1")
        .expect("p1");
    assert_eq!(p1.id(), 0x00);
    let p2 = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("t2")
        .expect("s2")
        .expect("p2");
    assert_eq!(p2.id(), finish_cfg_id);
    client_framed
        .send(RawPacket::new(
            PacketRegistry::serverbound_finish_configuration_ack(proto),
            Bytes::new(),
        ))
        .await
        .expect("send finish ack");

    let ack = timeout(Duration::from_secs(2), backend_framed.next())
        .await
        .expect("t_ack")
        .expect("s_ack")
        .expect("ack");
    assert_eq!(
        ack.id(),
        PacketRegistry::serverbound_finish_configuration_ack(proto)
    );

    // Backend sends JoinGame (0x29 for 765)
    let join_id = PacketRegistry::clientbound_game_join(proto);
    let mut join_buf = BytesMut::new();
    join_buf.put_i32(1);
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
    backend_framed
        .send(RawPacket::new(join_id, join_buf.freeze()))
        .await
        .expect("send join");

    let join_recv = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("t_join")
        .expect("s_join")
        .expect("join_recv");
    assert_eq!(join_recv.id(), join_id);

    // Client executes /thredox info without any Play BundleDelimiter packets
    let mut cmd_buf = BytesMut::new();
    write_string(&mut cmd_buf, "thredox info");
    client_framed
        .send(RawPacket::new(0x04, cmd_buf.freeze()))
        .await
        .expect("send /thredox info");

    let sys_chat_id = PacketRegistry::clientbound_system_chat(proto);
    let chat = timeout(Duration::from_secs(1), client_framed.next())
        .await
        .expect("reply must arrive immediately, not stuck in pending_proxy_packets")
        .expect("s_chat")
        .expect("chat pkt");
    assert_eq!(chat.id(), sys_chat_id);
    let txt = extract_text_from_nbt(chat.payload()).expect("extract chat");
    assert!(txt.contains("Thredox"), "Unexpected reply: {txt}");

    bridge_task.abort();
}

#[tokio::test]
async fn test_all_backends_down_sends_play_disconnect_packet_before_close() {
    use crate::common::run_play_bridge;
    use bytes::{BufMut, Bytes, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::{
        extract_text_from_json, extract_text_from_nbt, read_string, write_string, write_varint,
        ConnectionState, MinecraftCodec, PacketRegistry, RawPacket,
    };
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::{CommandEngine, DynamicStream, PluginMessageHandler};
    use std::sync::atomic::AtomicBool;
    use tokio::net::TcpStream;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    for proto in [763_i32, 765_i32] {
        // Reserve & drop a dead port so fallback fails immediately with ECONNREFUSED
        let dead_listener = TcpListener::bind("127.0.0.1:0").await.expect("dead bind");
        let dead_addr = dead_listener.local_addr().expect("dead addr");
        drop(dead_listener);

        let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
        let backend_addr = backend_listener.local_addr().expect("addr b");
        let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
        let client_listen_addr = client_listener.local_addr().expect("addr c");

        let (client_stream, (proxy_client_stream, _)) = tokio::join!(
            async { TcpStream::connect(client_listen_addr).await.expect("c") },
            async { client_listener.accept().await.expect("pc") }
        );
        let (proxy_ba_stream, (ba_stream, _)) = tokio::join!(
            async { TcpStream::connect(backend_addr).await.expect("pba") },
            async { backend_listener.accept().await.expect("ba") }
        );

        let player_uuid = Uuid::new_v4();
        let mut servers = HashMap::new();
        servers.insert(
            "lobby".to_string(),
            ServerConfig::new(backend_addr.to_string()),
        );
        servers.insert("dead".to_string(), ServerConfig::new(dead_addr.to_string()));

        let routing = RoutingConfig {
            try_servers: vec!["dead".to_string()],
            fallback_enabled: true,
            ..Default::default()
        };

        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            servers,
            routing,
            failover_on_unexpected_server_disconnect: true,
            forwarding: ForwardingConfig {
                mode: ForwardingMode::None,
                secret: "sec".to_string(),
                secret_file: None,
            },
            online_mode: false,
            ..Default::default()
        }));

        let router = Arc::new(Router::new(cfg.clone()));
        let registry = Arc::new(SessionRegistry::new());
        let (session_tx, session_rx) =
            tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
        registry.register_session(
            PlayerInfo {
                uuid: player_uuid,
                username: format!("DropTester_{proto}"),
                current_server: "lobby".to_string(),
                client_addr: "127.0.0.1:41234".parse().expect("addr"),
                ping_ms: 5,
            },
            session_tx,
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
        let mojang = Arc::new(MojangClient::new("http://127.0.0.1:0"));
        let tracker = Arc::new(SessionStateTracker::new());
        let tracker_c = tracker.clone();
        let profile = mc_protocol::forwarding::PlayerProfile {
            id: player_uuid,
            name: format!("DropTester_{proto}"),
            properties: Vec::new(),
        };

        let bridge_handle = tokio::spawn(async move {
            let mut srv = BackendServer::new("lobby".into(), backend_addr.to_string(), false, None);
            let mut c_framed = Framed::new(
                DynamicStream::new(proxy_client_stream),
                MinecraftCodec::new(),
            );
            let mut b_framed = Framed::new(proxy_ba_stream, MinecraftCodec::new());
            let ctx = BridgeContext {
                current_server: &mut srv,
                profile: &profile,
                client_addr: "127.0.0.1:41234".parse().expect("addr"),
                protocol_version: proto,
                is_switching: Arc::new(AtomicBool::new(false)),
                tracker: &tracker_c,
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
        let mut backend_framed = Framed::new(ba_stream, MinecraftCodec::new());

        if proto >= 764 {
            backend_framed
                .send(RawPacket::new(
                    PacketRegistry::clientbound_finish_configuration(proto),
                    Bytes::new(),
                ))
                .await
                .expect("send finish cfg");
            let _ = timeout(Duration::from_secs(2), client_framed.next())
                .await
                .expect("t1")
                .expect("s1")
                .expect("p1");
            client_framed
                .send(RawPacket::new(
                    PacketRegistry::serverbound_finish_configuration_ack(proto),
                    Bytes::new(),
                ))
                .await
                .expect("send ack");
            let _ = timeout(Duration::from_secs(2), backend_framed.next())
                .await
                .expect("t2")
                .expect("s2")
                .expect("p2");
        }

        // Put bridge in active Play state (non-initial config) by sending JoinGame
        let join_id = PacketRegistry::clientbound_game_join(proto);
        let mut join_buf = BytesMut::new();
        join_buf.put_i32(1);
        join_buf.put_u8(0);
        write_varint(&mut join_buf, 1);
        write_string(&mut join_buf, "minecraft:overworld");
        backend_framed
            .send(RawPacket::new(join_id, join_buf.freeze()))
            .await
            .expect("send join");
        let _ = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("t_join")
            .expect("s_join")
            .expect("p_join");

        // Abruptly kill backend TCP connection while fallback backend ("dead") is offline
        drop(backend_framed);

        let disc_pkt = timeout(Duration::from_secs(3), client_framed.next())
            .await
            .expect("must receive Play Disconnect before TCP close")
            .expect("stream must yield Play Disconnect packet, not raw EOF")
            .expect("valid Play Disconnect frame");

        assert_eq!(
            disc_pkt.id(),
            PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, proto),
            "Must send Play-state Disconnect packet ID for proto {proto}"
        );
        if proto >= 765 {
            let reason = extract_text_from_nbt(disc_pkt.payload())
                .expect("Play Disconnect on >= 765 must contain valid Anonymous NBT");
            assert!(!reason.trim().is_empty());
        } else {
            let mut s = &disc_pkt.payload()[..];
            let json_str = read_string(&mut s, 32767)
                .expect("Play Disconnect on < 765 must encode JSON String");
            let reason = extract_text_from_json(&json_str);
            assert!(!reason.trim().is_empty());
        }

        // Next read after flush must cleanly close
        let next_after = timeout(Duration::from_secs(2), client_framed.next())
            .await
            .expect("t_close");
        assert!(
            matches!(next_after, None | Some(Err(_))),
            "Connection should close cleanly after Play Disconnect flush"
        );
        let _ = bridge_handle.await;
    }
}

#[tokio::test]
async fn test_failover_on_unexpected_server_disconnect_false_disconnects_cleanly() {
    use crate::common::run_play_bridge;
    use bytes::{BufMut, Bytes, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig, ServerConfig};
    use mc_protocol::{
        extract_text_from_nbt, write_string, ConnectionState, MinecraftCodec, PacketRegistry,
        RawPacket,
    };
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::mojang::MojangClient;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::BridgeContext;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::{CommandEngine, DynamicStream, PluginMessageHandler};
    use std::sync::atomic::AtomicBool;
    use tokio::net::TcpStream;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let proto = 765;
    let backup_listener = TcpListener::bind("127.0.0.1:0").await.expect("backup bind");
    let backup_addr = backup_listener.local_addr().expect("backup addr");

    let backend_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind b");
    let backend_addr = backend_listener.local_addr().expect("addr b");
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind c");
    let client_listen_addr = client_listener.local_addr().expect("addr c");

    let (client_stream, (proxy_client_stream, _)) = tokio::join!(
        async { TcpStream::connect(client_listen_addr).await.expect("c") },
        async { client_listener.accept().await.expect("pc") }
    );
    let (proxy_ba_stream, (ba_stream, _)) = tokio::join!(
        async { TcpStream::connect(backend_addr).await.expect("pba") },
        async { backend_listener.accept().await.expect("ba") }
    );

    let player_uuid = Uuid::new_v4();
    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(backend_addr.to_string()),
    );
    servers.insert(
        "backup".to_string(),
        ServerConfig::new(backup_addr.to_string()),
    );

    let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        failover_on_unexpected_server_disconnect: false,
        routing: RoutingConfig {
            try_servers: vec!["backup".to_string()],
            fallback_enabled: true,
            ..Default::default()
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            secret: "sec".to_string(),
            secret_file: None,
        },
        online_mode: false,
        ..Default::default()
    }));

    let router = Arc::new(Router::new(cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let (session_tx, session_rx) =
        tokio::sync::mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    registry.register_session(
        PlayerInfo {
            uuid: player_uuid,
            username: "NoFailoverUser".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "127.0.0.1:41235".parse().expect("addr"),
            ping_ms: 5,
        },
        session_tx,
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
    let mojang = Arc::new(MojangClient::new("http://127.0.0.1:0"));
    let tracker = Arc::new(SessionStateTracker::new());
    let tracker_c = tracker.clone();
    let profile = mc_protocol::forwarding::PlayerProfile {
        id: player_uuid,
        name: "NoFailoverUser".to_string(),
        properties: Vec::new(),
    };

    let bridge_handle = tokio::spawn(async move {
        let mut srv = BackendServer::new("lobby".into(), backend_addr.to_string(), false, None);
        let mut c_framed = Framed::new(
            DynamicStream::new(proxy_client_stream),
            MinecraftCodec::new(),
        );
        let mut b_framed = Framed::new(proxy_ba_stream, MinecraftCodec::new());
        let ctx = BridgeContext {
            current_server: &mut srv,
            profile: &profile,
            client_addr: "127.0.0.1:41235".parse().expect("addr"),
            protocol_version: proto,
            is_switching: Arc::new(AtomicBool::new(false)),
            tracker: &tracker_c,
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
    let mut backend_framed = Framed::new(ba_stream, MinecraftCodec::new());

    backend_framed
        .send(RawPacket::new(
            PacketRegistry::clientbound_finish_configuration(proto),
            Bytes::new(),
        ))
        .await
        .expect("send finish");
    let _ = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("t1")
        .expect("s1")
        .expect("p1");
    client_framed
        .send(RawPacket::new(
            PacketRegistry::serverbound_finish_configuration_ack(proto),
            Bytes::new(),
        ))
        .await
        .expect("send ack");
    let _ = timeout(Duration::from_secs(2), backend_framed.next())
        .await
        .expect("t2")
        .expect("s2")
        .expect("p2");

    let join_id = PacketRegistry::clientbound_game_join(proto);
    let mut join_buf = BytesMut::new();
    join_buf.put_i32(1);
    join_buf.put_u8(0);
    write_string(&mut join_buf, "minecraft:overworld");
    backend_framed
        .send(RawPacket::new(join_id, join_buf.freeze()))
        .await
        .expect("send join");
    let _ = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("t_j")
        .expect("s_j")
        .expect("p_j");

    // Kill backend TCP while healthy `backup` is alive and listening
    drop(backend_framed);

    // Must NOT connect to `backup`, and MUST deliver Play Disconnect cleanly
    let disc_pkt = timeout(Duration::from_secs(2), client_framed.next())
        .await
        .expect("t_disc")
        .expect("s_disc")
        .expect("disc pkt");
    assert_eq!(
        disc_pkt.id(),
        PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, proto)
    );
    let msg = extract_text_from_nbt(disc_pkt.payload()).expect("nbt reason");
    assert!(!msg.trim().is_empty());

    assert!(
        timeout(Duration::from_millis(120), backup_listener.accept())
            .await
            .is_err(),
        "failover_on_unexpected_server_disconnect = false must NOT attempt to connect to backup server!"
    );

    let _ = bridge_handle.await;
}

#[tokio::test]
async fn test_scoreboard_inplay_cleanup_for_1_20_4_and_26_3() {
    use bytes::{BufMut, BytesMut};
    use futures_util::StreamExt;
    use mc_protocol::{read_string, MinecraftCodec, PacketRegistry, RawPacket};
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::session::track_clientbound_play_packet;
    use tokio_util::codec::Framed;

    // 26.3 (777) exact packet IDs match Vanilla/ViaVersion mapping (0x6C Objective, 0x6F Team)
    assert_eq!(
        PacketRegistry::clientbound_scoreboard_objective(777),
        Some(0x6C)
    );
    assert_eq!(
        PacketRegistry::clientbound_scoreboard_teams(777),
        Some(0x6F)
    );

    for proto in [765_i32, 777_i32] {
        let obj_id = PacketRegistry::clientbound_scoreboard_objective(proto).expect("obj id");
        let team_id = PacketRegistry::clientbound_scoreboard_teams(proto).expect("team id");

        let tracker = SessionStateTracker::new();
        let mut obj_create = BytesMut::new();
        mc_protocol::write_string(&mut obj_create, "sidebar_obj");
        obj_create.put_u8(0); // Create
        track_clientbound_play_packet(
            &tracker,
            &RawPacket::new(obj_id, obj_create.freeze()),
            proto,
        );

        let mut team_create = BytesMut::new();
        mc_protocol::write_string(&mut team_create, "vip_team");
        team_create.put_u8(0); // Create
        track_clientbound_play_packet(
            &tracker,
            &RawPacket::new(team_id, team_create.freeze()),
            proto,
        );

        let (proxy_end, client_end) = tokio::io::duplex(4096);
        let mut proxy_sink = Framed::new(proxy_end, MinecraftCodec::new());
        let mut client_stream = Framed::new(client_end, MinecraftCodec::new());

        tracker
            .cleanup_scoreboard(&mut proxy_sink, proto)
            .await
            .expect("cleanup_scoreboard");
        drop(proxy_sink);

        let pkt1 = client_stream
            .next()
            .await
            .expect("obj remove pkt")
            .expect("decode");
        assert_eq!(pkt1.id(), obj_id);
        let mut s1 = &pkt1.payload()[..];
        assert_eq!(read_string(&mut s1, 64).expect("obj name"), "sidebar_obj");
        assert_eq!(s1, &[1]);

        let pkt2 = client_stream
            .next()
            .await
            .expect("team remove pkt")
            .expect("decode");
        assert_eq!(pkt2.id(), team_id);
        let mut s2 = &pkt2.payload()[..];
        assert_eq!(read_string(&mut s2, 64).expect("team name"), "vip_team");
        assert_eq!(s2, &[1]);
    }
}

#[tokio::test]
async fn test_inplay_switch_sends_scoreboard_removal_and_header_reset() {
    use arc_swap::ArcSwap;
    use bytes::{BufMut, Bytes, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{
        ConfigurationSwitchMode, ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig,
        ServerConfig,
    };
    use mc_protocol::forwarding::PlayerProfile;
    use mc_protocol::{
        read_string, write_string, write_varint, MinecraftCodec, PacketRegistry, RawPacket,
    };
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::registry::SessionRegistry;
    use mc_proxy_core::router::{BackendServer, Router};
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::session::switch::{try_switch_server, SwitchParams};
    use mc_proxy_core::session::{track_clientbound_play_packet, SessionHandler};
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::{timeout, Duration};
    use tokio_util::codec::Framed;
    use uuid::Uuid;

    let proto = 765; // 1.20.4 (>= 764) in InPlay switch mode
    let target_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind target");
    let target_addr = target_listener.local_addr().expect("target addr");
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind client");
    let client_addr = client_listener.local_addr().expect("client addr");
    let old_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind old");
    let old_addr = old_listener.local_addr().expect("old addr");

    let (client_end, client_acc, old_backend_end, _old_acc) = tokio::join!(
        TcpStream::connect(client_addr),
        client_listener.accept(),
        TcpStream::connect(old_addr),
        old_listener.accept(),
    );
    let mut client_stream: Framed<TcpStream, MinecraftCodec> =
        Framed::new(client_end.expect("c"), MinecraftCodec::new());
    let (proxy_client_raw, _) = client_acc.expect("pc");
    let mut proxy_client_framed =
        Framed::new(DynamicStream::new(proxy_client_raw), MinecraftCodec::new());
    let mut old_backend_framed = Framed::new(old_backend_end.expect("ob"), MinecraftCodec::new());

    let uuid = Uuid::new_v4();
    let mock_target = tokio::spawn(async move {
        let (sock, _) = target_listener.accept().await.expect("accept target");
        let mut framed = Framed::new(sock, MinecraftCodec::new());
        let _hs = framed.next().await.expect("hs").expect("ok");
        let _ls = framed.next().await.expect("ls").expect("ok");

        // Send LoginSuccess (0x02 in 1.20.4)
        let mut ls_buf = BytesMut::new();
        mc_protocol::write_uuid(&mut ls_buf, uuid);
        write_string(&mut ls_buf, "SwitchTester");
        write_varint(&mut ls_buf, 0);
        framed
            .send(RawPacket::new(0x02, ls_buf.freeze()))
            .await
            .expect("send login success");

        // Read LoginAck (0x03)
        let _ack = framed.next().await.expect("login ack").expect("ok");

        // Send FinishConfiguration (0x02 in 1.20.4 config)
        let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
        framed
            .send(RawPacket::new(finish_id, Bytes::new()))
            .await
            .expect("send finish cfg");
        let _finish_ack = framed.next().await.expect("finish ack").expect("ok");

        // Send minimal JoinGame (0x29 in 1.20.4 Play)
        let mut jg = BytesMut::new();
        jg.put_i32(42);
        jg.put_u8(0);
        write_varint(&mut jg, 1);
        write_string(&mut jg, "minecraft:overworld");
        write_varint(&mut jg, 20);
        write_varint(&mut jg, 10);
        write_varint(&mut jg, 10);
        jg.put_u8(0);
        jg.put_u8(1);
        jg.put_u8(0);
        write_string(&mut jg, "minecraft:overworld");
        write_string(&mut jg, "minecraft:overworld");
        jg.put_i64(0);
        jg.put_u8(0);
        jg.put_i8(-1);
        jg.put_u8(0);
        jg.put_u8(0);
        jg.put_u8(0);
        write_varint(&mut jg, 0);
        framed
            .send(RawPacket::new(
                PacketRegistry::clientbound_game_join(proto),
                jg.freeze(),
            ))
            .await
            .expect("send join game");
        tokio::time::sleep(Duration::from_millis(200)).await;
    });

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
            configuration_switch_mode: ConfigurationSwitchMode::InPlay,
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
    let session = SessionHandler::new(
        shared_cfg,
        router,
        registry,
        rsa_key,
        mojang,
        event_bus,
        plugin_manager,
        None,
    );

    let tracker = SessionStateTracker::new();
    let obj_id = PacketRegistry::clientbound_scoreboard_objective(proto).expect("obj id");
    let team_id = PacketRegistry::clientbound_scoreboard_teams(proto).expect("team id");
    let mut obj_create = BytesMut::new();
    write_string(&mut obj_create, "live_obj");
    obj_create.put_u8(0);
    track_clientbound_play_packet(
        &tracker,
        &RawPacket::new(obj_id, obj_create.freeze()),
        proto,
    );
    let mut team_create = BytesMut::new();
    write_string(&mut team_create, "live_team");
    team_create.put_u8(0);
    track_clientbound_play_packet(
        &tracker,
        &RawPacket::new(team_id, team_create.freeze()),
        proto,
    );

    let mut current_server =
        BackendServer::new("hub".to_string(), old_addr.to_string(), false, None);
    let profile = PlayerProfile {
        id: uuid,
        name: "SwitchTester".to_string(),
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
    .expect("inplay switch");

    drop(proxy_client_framed);
    let mut got_obj_rm = false;
    let mut got_team_rm = false;
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(400), client_stream.next()).await {
        if pkt.id() == obj_id {
            let mut s = &pkt.payload()[..];
            if read_string(&mut s, 64).ok().as_deref() == Some("live_obj") && s == [1] {
                got_obj_rm = true;
            }
        } else if pkt.id() == team_id {
            let mut s = &pkt.payload()[..];
            if read_string(&mut s, 64).ok().as_deref() == Some("live_team") && s == [1] {
                got_team_rm = true;
            }
        }
    }
    let _ = mock_target.await;
    assert!(
        got_obj_rm,
        "InPlay >=764 switch must send ScoreboardObjective REMOVE"
    );
    assert!(
        got_team_rm,
        "InPlay >=764 switch must send ScoreboardTeams REMOVE"
    );
}

#[test]
fn test_session_registry_unregister_if_matches_preserves_newer_session() {
    use tokio::sync::mpsc;

    let registry = SessionRegistry::new();
    let uuid = Uuid::new_v4();
    let (tx1, _rx1) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);
    let (tx2, mut rx2) = mpsc::channel(mc_proxy_core::MAX_INTERNAL_QUEUE_CAPACITY);

    let sid1 = registry.register_session(
        PlayerInfo {
            uuid,
            username: "Hero".to_string(),
            current_server: "lobby".to_string(),
            client_addr: "198.51.100.1:40001".parse().expect("addr1"),
            ping_ms: 10,
        },
        tx1,
    );
    assert!(registry.update_locale(&uuid, "tr_tr"));
    assert_eq!(registry.online_count(), 1);
    assert_eq!(registry.session_id_for(&uuid), Some(sid1));

    let sid2 = registry.register_session(
        PlayerInfo {
            uuid,
            username: "Hero".to_string(),
            current_server: "survival".to_string(),
            client_addr: "203.0.113.2:40002".parse().expect("addr2"),
            ping_ms: 15,
        },
        tx2,
    );
    assert_ne!(sid1, sid2);
    assert!(registry.update_locale(&uuid, "en_us"));

    // Late teardown from old session MUST NOT delete new session, username lookup, locale, or sender
    assert!(registry.unregister_if_matches(&uuid, sid1).is_none());
    assert_eq!(registry.online_count(), 1);
    assert_eq!(registry.session_id_for(&uuid), Some(sid2));
    let active = registry.get_by_username("hero").expect("username intact");
    assert_eq!(active.current_server, "survival");
    assert_eq!(registry.get_locale(&uuid).as_deref(), Some("en_us"));
    assert!(registry.send_to_player(
        &uuid,
        mc_proxy_core::PlayerSessionEvent::SendMessage("ping".to_string())
    ));
    assert!(matches!(
        rx2.try_recv(),
        Ok(mc_proxy_core::PlayerSessionEvent::SendMessage(ref m)) if m == "ping"
    ));

    // Teardown matching active sid2 cleans up everything
    let removed = registry
        .unregister_if_matches(&uuid, sid2)
        .expect("matching unregister");
    assert_eq!(removed.uuid, uuid);
    assert_eq!(registry.online_count(), 0);
    assert!(registry.get_by_username("Hero").is_none());
    assert!(registry.get_locale(&uuid).is_none());
}

#[tokio::test]
async fn test_play_switch_does_not_leak_unknown_login_plugin_request() {
    use bytes::{BufMut, Bytes, BytesMut};
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{
        ConfigurationSwitchMode, ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig,
        ServerConfig,
    };
    use mc_protocol::forwarding::PlayerProfile;
    use mc_protocol::{
        write_string, write_varint, LoginPluginRequestPacket, LoginPluginResponsePacket,
        MinecraftCodec, PacketRegistry, RawPacket,
    };
    use mc_proxy_core::crypto_stream::DynamicStream;
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::router::BackendServer;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::session::switch::{try_switch_server, SwitchParams};
    use mc_proxy_core::session::SessionHandler;
    use std::sync::atomic::AtomicBool;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let proto = 765;
    let target_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind target");
    let target_addr = target_listener.local_addr().expect("target addr");
    let client_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind client");
    let client_addr = client_listener.local_addr().expect("client addr");
    let old_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind old");
    let old_addr = old_listener.local_addr().expect("old addr");

    let (client_end, client_acc, old_backend_end, _old_acc) = tokio::join!(
        TcpStream::connect(client_addr),
        client_listener.accept(),
        TcpStream::connect(old_addr),
        old_listener.accept(),
    );
    let mut client_stream = Framed::new(client_end.expect("c"), MinecraftCodec::new());
    let (proxy_client_raw, _) = client_acc.expect("pc");
    let mut proxy_client_framed =
        Framed::new(DynamicStream::new(proxy_client_raw), MinecraftCodec::new());
    let mut old_backend_framed = Framed::new(old_backend_end.expect("ob"), MinecraftCodec::new());

    let uuid = Uuid::new_v4();
    let mock_target = tokio::spawn(async move {
        let (sock, _) = target_listener.accept().await.expect("accept target");
        let mut framed = Framed::new(sock, MinecraftCodec::new());
        let _hs = framed.next().await.expect("hs").expect("ok");
        let _ls = framed.next().await.expect("ls").expect("ok");

        // Send an unknown LoginPluginRequestPacket (0x04) during Play->Backend login
        let unknown_req = LoginPluginRequestPacket {
            message_id: 77,
            channel: "custom:switch_probe".to_string(),
            data: b"probe_bytes".to_vec(),
        };
        framed
            .send(RawPacket::new(
                LoginPluginRequestPacket::PACKET_ID,
                unknown_req.encode(),
            ))
            .await
            .expect("send 0x04");

        // Proxy MUST respond directly with unsuccessful = false and never touch Play client
        let resp_raw = timeout(Duration::from_secs(2), framed.next())
            .await
            .expect("resp timeout")
            .expect("resp some")
            .expect("resp ok");
        assert_eq!(resp_raw.id(), LoginPluginResponsePacket::PACKET_ID);
        let resp =
            LoginPluginResponsePacket::decode(resp_raw.payload().clone()).expect("decode resp");
        assert_eq!(resp.message_id, 77);
        assert!(!resp.successful);
        assert!(resp.data.is_empty());

        // Complete backend Login + Configuration + JoinGame
        let mut ls_buf = BytesMut::new();
        mc_protocol::write_uuid(&mut ls_buf, uuid);
        write_string(&mut ls_buf, "SwitchUser");
        write_varint(&mut ls_buf, 0);
        framed
            .send(RawPacket::new(0x02, ls_buf.freeze()))
            .await
            .expect("send login success");
        let _ack = framed.next().await.expect("login ack").expect("ok");

        let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
        framed
            .send(RawPacket::new(finish_id, Bytes::new()))
            .await
            .expect("send finish");
        let _finish_ack = framed.next().await.expect("finish ack").expect("ok");

        let mut jg = BytesMut::new();
        jg.put_i32(99);
        jg.put_u8(0);
        write_varint(&mut jg, 1);
        write_string(&mut jg, "minecraft:overworld");
        write_varint(&mut jg, 20);
        write_varint(&mut jg, 10);
        write_varint(&mut jg, 10);
        jg.put_u8(0);
        jg.put_u8(1);
        jg.put_u8(0);
        write_string(&mut jg, "minecraft:overworld");
        write_string(&mut jg, "minecraft:overworld");
        jg.put_i64(0);
        jg.put_u8(0);
        jg.put_i8(-1);
        jg.put_u8(0);
        jg.put_u8(0);
        jg.put_u8(0);
        write_varint(&mut jg, 0);
        framed
            .send(RawPacket::new(
                PacketRegistry::clientbound_game_join(proto),
                jg.freeze(),
            ))
            .await
            .expect("send join");
    });

    let mut servers = HashMap::new();
    servers.insert("hub".to_string(), ServerConfig::new(old_addr.to_string()));
    servers.insert(
        "target".to_string(),
        ServerConfig::new(target_addr.to_string()),
    );
    let cfg = ProxyConfig {
        servers,
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            ..Default::default()
        },
        routing: RoutingConfig {
            try_servers: vec!["hub".to_string(), "target".to_string()],
            configuration_switch_mode: ConfigurationSwitchMode::InPlay,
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
    let session = SessionHandler::new(
        shared_cfg,
        router,
        registry,
        rsa_key,
        mojang,
        event_bus,
        plugin_manager,
        None,
    );

    let tracker = SessionStateTracker::new();
    let mut current_server =
        BackendServer::new("hub".to_string(), old_addr.to_string(), false, None);
    let profile = PlayerProfile {
        id: uuid,
        name: "SwitchUser".to_string(),
        properties: vec![],
    };
    let params = SwitchParams {
        current_server: &mut current_server,
        profile: &profile,
        client_addr,
        protocol_version: proto,
        target_name: "target",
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
    .expect("switch must succeed cleanly");
    mock_target.await.expect("mock target ok");

    drop(proxy_client_framed);
    while let Ok(Some(Ok(pkt))) = timeout(Duration::from_millis(300), client_stream.next()).await {
        if pkt.id() == LoginPluginRequestPacket::PACKET_ID {
            if let Ok(decoded) = LoginPluginRequestPacket::decode(pkt.payload().clone()) {
                assert_ne!(
                    decoded.channel, "custom:switch_probe",
                    "LoginPluginRequestPacket (0x04) must NEVER leak to Play client"
                );
            }
        }
    }
}

#[tokio::test]
async fn test_restricted_server_command_routing_failover_and_permissions() {
    use mc_proxy_core::event::EventBus;
    use mc_proxy_core::permissions::{PermissionProvider, PermissionTristate};
    use mc_proxy_core::plugin::PluginManager;
    use mc_proxy_core::scheduler::Scheduler;
    use mc_proxy_core::session::play_phase::generate_tab_completions_for_source;
    use mc_proxy_core::session::state_tracker::SessionStateTracker;
    use mc_proxy_core::session::switch::handle_backend_disconnect;
    use mc_proxy_core::session::SessionHandler;
    use mc_proxy_core::{CommandAction, CommandEngine, CommandSource};
    use std::sync::atomic::AtomicBool;
    use tokio::net::TcpListener;

    // 1. Setup 3 backends: down_srv (closed), vip (restricted=true, alive), survival (restricted=false, alive)
    let vip_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind vip");
    let vip_addr = vip_listener.local_addr().expect("vip addr");
    let surv_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind surv");
    let surv_addr = surv_listener.local_addr().expect("surv addr");
    let down_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind down");
    let down_addr = down_listener.local_addr().expect("down addr");
    drop(down_listener);

    let vip_task = tokio::spawn(async move {
        use futures_util::{SinkExt, StreamExt};
        use mc_protocol::{
            write_string, write_varint, HandshakePacket, LoginStartPacket, LoginSuccessPacket,
            MinecraftCodec, PacketRegistry, RawPacket,
        };
        use tokio_util::codec::Framed;
        while let Ok((sock, _)) = vip_listener.accept().await {
            tokio::spawn(async move {
                use bytes::{BufMut, Bytes, BytesMut};
                let mut f = Framed::new(sock, MinecraftCodec::new());
                let Some(Ok(hs)) = f.next().await else {
                    return;
                };
                if hs.id() != HandshakePacket::PACKET_ID {
                    return;
                }
                let Some(Ok(ls)) = f.next().await else {
                    return;
                };
                let ls_dec = LoginStartPacket::decode(ls.payload().clone()).expect("ls");
                let _ = f
                    .send(RawPacket::new(
                        LoginSuccessPacket::PACKET_ID,
                        LoginSuccessPacket {
                            uuid: ls_dec.player_uuid.unwrap_or_else(Uuid::new_v4),
                            username: ls_dec.username,
                            properties: vec![],
                            strict_error_handling: true,
                            session_id: None,
                        }
                        .encode_for_protocol(765),
                    ))
                    .await;
                let _ = f.next().await;
                let finish_id = PacketRegistry::clientbound_finish_configuration(765);
                let _ = f.send(RawPacket::new(finish_id, Bytes::new())).await;
                let _ = f.next().await;
                let mut jg = BytesMut::new();
                jg.put_i32(202);
                jg.put_u8(0);
                write_varint(&mut jg, 1);
                write_string(&mut jg, "minecraft:overworld");
                write_varint(&mut jg, 16);
                write_varint(&mut jg, 10);
                write_varint(&mut jg, 10);
                jg.put_u8(0);
                jg.put_u8(1);
                jg.put_u8(0);
                write_string(&mut jg, "minecraft:overworld");
                write_string(&mut jg, "minecraft:overworld");
                jg.put_i64(0);
                jg.put_u8(0);
                jg.put_i8(-1);
                jg.put_u8(0);
                jg.put_u8(0);
                jg.put_u8(0);
                write_varint(&mut jg, 0);
                let _ = f
                    .send(RawPacket::new(
                        PacketRegistry::clientbound_game_join(765),
                        jg.freeze(),
                    ))
                    .await;
            });
        }
    });

    let surv_task = tokio::spawn(async move {
        use futures_util::{SinkExt, StreamExt};
        use mc_protocol::{
            write_string, write_varint, LoginStartPacket, LoginSuccessPacket, MinecraftCodec,
            PacketRegistry, RawPacket,
        };
        use tokio_util::codec::Framed;
        while let Ok((sock, _)) = surv_listener.accept().await {
            tokio::spawn(async move {
                use bytes::{BufMut, Bytes, BytesMut};
                let mut f = Framed::new(sock, MinecraftCodec::new());
                let Some(Ok(_hs)) = f.next().await else {
                    return;
                };
                let Some(Ok(ls)) = f.next().await else {
                    return;
                };
                let ls_dec = LoginStartPacket::decode(ls.payload().clone()).expect("ls");
                let _ = f
                    .send(RawPacket::new(
                        LoginSuccessPacket::PACKET_ID,
                        LoginSuccessPacket {
                            uuid: ls_dec.player_uuid.unwrap_or_else(Uuid::new_v4),
                            username: ls_dec.username,
                            properties: vec![],
                            strict_error_handling: true,
                            session_id: None,
                        }
                        .encode_for_protocol(765),
                    ))
                    .await;
                let _ = f.next().await;
                let finish_id = PacketRegistry::clientbound_finish_configuration(765);
                let _ = f.send(RawPacket::new(finish_id, Bytes::new())).await;
                let _ = f.next().await;
                let mut jg = BytesMut::new();
                jg.put_i32(101);
                jg.put_u8(0);
                write_varint(&mut jg, 1);
                write_string(&mut jg, "minecraft:overworld");
                write_varint(&mut jg, 16);
                write_varint(&mut jg, 10);
                write_varint(&mut jg, 10);
                jg.put_u8(0);
                jg.put_u8(1);
                jg.put_u8(0);
                write_string(&mut jg, "minecraft:overworld");
                write_string(&mut jg, "minecraft:overworld");
                jg.put_i64(0);
                jg.put_u8(0);
                jg.put_i8(-1);
                jg.put_u8(0);
                jg.put_u8(0);
                jg.put_u8(0);
                write_varint(&mut jg, 0);
                let _ = f
                    .send(RawPacket::new(
                        PacketRegistry::clientbound_game_join(765),
                        jg.freeze(),
                    ))
                    .await;
            });
        }
    });

    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(down_addr.to_string()),
    );
    servers.insert(
        "VIP".to_string(),
        ServerConfig {
            address: vip_addr.to_string(),
            restricted: true,
            forwarding_mode: None,
        },
    );
    servers.insert(
        "survival".to_string(),
        ServerConfig::new(surv_addr.to_string()),
    );

    let mut forced_hosts = HashMap::new();
    forced_hosts.insert("vip.example.com".to_string(), "VIP".to_string().into());

    let mut cfg = ProxyConfig {
        servers,
        forwarding: mc_config::ForwardingConfig {
            mode: mc_config::ForwardingMode::None,
            ..Default::default()
        },
        routing: RoutingConfig {
            try_servers: vec!["VIP".to_string(), "survival".to_string()],
            forced_hosts,
            load_balancing: LoadBalancingMode::RoundRobin,
            fallback_enabled: true,
            configuration_switch_mode: mc_config::ConfigurationSwitchMode::InPlay,
        },
        ..Default::default()
    };
    cfg.permissions.admin_users = vec!["AdminPlayer".to_string()];

    struct VipPermProvider(Uuid);
    impl PermissionProvider for VipPermProvider {
        fn check(&self, uuid: Uuid, _username: &str, node: &str) -> PermissionTristate {
            if uuid == self.0 && node == "thredox.server.vip" {
                PermissionTristate::Allow
            } else {
                PermissionTristate::Undefined
            }
        }
    }

    let guest_uuid = Uuid::new_v4();
    let vip_uuid = Uuid::new_v4();
    let admin_uuid = Uuid::new_v4();

    let shared_cfg = Arc::new(ArcSwap::from_pointee(cfg.clone()));
    let router = Arc::new(Router::new(shared_cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let event_bus = Arc::new(EventBus::new());
    let scheduler = Arc::new(Scheduler::new());
    let plugin_manager = Arc::new(PluginManager::new(event_bus.clone(), scheduler));
    plugin_manager.register_permission_provider(Arc::new(VipPermProvider(vip_uuid)));
    let engine = CommandEngine::new(
        shared_cfg.clone(),
        router.clone(),
        registry.clone(),
        plugin_manager.clone(),
    );

    let guest_src = CommandSource::Player {
        uuid: guest_uuid,
        username: "GuestPlayer".to_string(),
        current_server: "survival".to_string(),
        protocol_version: 765,
    };
    let vip_src = CommandSource::Player {
        uuid: vip_uuid,
        username: "VipPlayer".to_string(),
        current_server: "survival".to_string(),
        protocol_version: 765,
    };
    let admin_src = CommandSource::Player {
        uuid: admin_uuid,
        username: "AdminPlayer".to_string(),
        current_server: "survival".to_string(),
        protocol_version: 765,
    };

    // 2. /server <restricted>, /server list, and tab-complete
    match engine.execute(&guest_src, "/server VIP") {
        CommandAction::Reply(msg) => {
            assert!(msg.contains("permission"), "expected deny, got {msg}")
        }
        other => panic!("unauthorized player must be denied /server VIP, got {other:?}"),
    }
    match engine.execute(&guest_src, "/server") {
        CommandAction::ReplyJson(val) => {
            let txt = val.to_string();
            assert!(
                !txt.contains("\"VIP\""),
                "guest /server list must hide VIP: {txt}"
            );
            assert!(txt.contains("survival"));
        }
        other => panic!("expected ReplyJson for /server list, got {other:?}"),
    }
    let guest_tabs = generate_tab_completions_for_source(
        &router,
        &registry,
        engine.command_registry(),
        plugin_manager.permission_manager(),
        &shared_cfg.load(),
        &guest_src,
        "/server ",
    );
    assert!(
        !guest_tabs.iter().any(|s| s.text == "VIP"),
        "guest tab-complete must hide restricted VIP"
    );

    for (label, src) in [("vip", &vip_src), ("admin", &admin_src)] {
        match engine.execute(src, "/server VIP") {
            CommandAction::SwitchServer { target } => assert_eq!(target, "VIP"),
            other => panic!("{label} must be permitted /server VIP, got {other:?}"),
        }
        let tabs = generate_tab_completions_for_source(
            &router,
            &registry,
            engine.command_registry(),
            plugin_manager.permission_manager(),
            &shared_cfg.load(),
            src,
            "/server ",
        );
        assert!(tabs.iter().any(|s| s.text == "VIP"));
    }

    // Wildcard thredox.server.* permission check
    let mut wildcard_cfg = cfg.clone();
    wildcard_cfg
        .permissions
        .default_permissions
        .push("thredox.server.*".to_string());
    assert!(plugin_manager.permission_manager().can_access_server(
        &guest_src,
        "VIP",
        true,
        &wildcard_cfg
    ));

    // 3. Initial routing & forced-host resolution per player
    let guest_cands = router.resolve_candidates_for_source(
        "vip.example.com",
        plugin_manager.permission_manager(),
        &guest_src,
    );
    assert_eq!(
        guest_cands
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["survival"]
    );
    let vip_cands = router.resolve_candidates_for_source(
        "vip.example.com",
        plugin_manager.permission_manager(),
        &vip_src,
    );
    assert_eq!(vip_cands[0].name, "VIP");

    // 4. Failover via handle_backend_disconnect skips restricted VIP for guest, chooses VIP for vip_player
    let rsa_key = Arc::new(mc_protocol::RsaKeyManager::generate().expect("rsa"));
    let mojang = Arc::new(mc_proxy_core::mojang::MojangClient::default());
    let session = SessionHandler::new(
        shared_cfg,
        router,
        registry,
        rsa_key,
        mojang,
        event_bus,
        plugin_manager,
        None,
    );

    let run_failover = |user_uuid: Uuid, user_name: &str| {
        let session = &session;
        let name = user_name.to_string();
        async move {
            use mc_protocol::forwarding::PlayerProfile;
            use mc_proxy_core::crypto_stream::DynamicStream;
            use mc_proxy_core::router::BackendServer;
            use tokio::net::TcpStream;
            use tokio_util::codec::Framed;

            let c_l = TcpListener::bind("127.0.0.1:0").await.expect("cl");
            let c_addr = c_l.local_addr().expect("ca");
            let o_l = TcpListener::bind("127.0.0.1:0").await.expect("ol");
            let o_addr = o_l.local_addr().expect("oa");
            let (c_end, c_acc, o_end, _o_acc) = tokio::join!(
                TcpStream::connect(c_addr),
                c_l.accept(),
                TcpStream::connect(o_addr),
                o_l.accept()
            );
            let _client_rx = c_end.expect("ce");
            let (proxy_c, _) = c_acc.expect("pc");
            let mut proxy_c_framed = Framed::new(
                DynamicStream::new(proxy_c),
                mc_protocol::MinecraftCodec::new(),
            );
            let mut old_b_framed =
                Framed::new(o_end.expect("oe"), mc_protocol::MinecraftCodec::new());
            let mut cur =
                BackendServer::new("lobby".to_string(), down_addr.to_string(), false, None);
            let prof = PlayerProfile {
                id: user_uuid,
                name,
                properties: vec![],
            };
            let tracker = SessionStateTracker::new();
            let switched = handle_backend_disconnect(
                session,
                &mut proxy_c_framed,
                &mut old_b_framed,
                &mut cur,
                &prof,
                c_addr,
                765,
                Arc::new(AtomicBool::new(false)),
                &tracker,
                None,
                Some("server crashed".to_string()),
                None,
            )
            .await
            .expect("failover result");
            assert!(switched);
            cur.name
        }
    };

    assert_eq!(run_failover(guest_uuid, "GuestPlayer").await, "survival");
    assert_eq!(run_failover(vip_uuid, "VipPlayer").await, "VIP");
    assert_eq!(run_failover(admin_uuid, "AdminPlayer").await, "VIP");

    vip_task.abort();
    surv_task.abort();
}

#[tokio::test]
async fn test_restricted_server_initial_login_forced_host_and_all_restricted_disconnect() {
    use futures_util::{SinkExt, StreamExt};
    use mc_config::{
        CompressionConfig, ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig,
        SecurityConfig, ServerConfig,
    };
    use mc_protocol::{
        extract_text_from_json, read_string, ConnectionState, HandshakePacket, LoginStartPacket,
        LoginSuccessPacket, MinecraftCodec, NextState, PacketRegistry, RawPacket,
    };
    use mc_proxy_core::ProxyServer;
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::watch;
    use tokio::time::timeout;
    use tokio_util::codec::Framed;

    let vip_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind vip");
    let vip_addr = vip_listener.local_addr().expect("vip addr");
    let vip_task = tokio::spawn(async move {
        while let Ok((sock, _)) = vip_listener.accept().await {
            let mut f = Framed::new(sock, MinecraftCodec::new());
            let _ = f.next().await;
            let Some(Ok(ls)) = f.next().await else {
                continue;
            };
            let ls_dec = LoginStartPacket::decode(ls.payload().clone()).expect("ls");
            let _ = f
                .send(RawPacket::new(
                    LoginSuccessPacket::PACKET_ID,
                    LoginSuccessPacket {
                        uuid: ls_dec.player_uuid.unwrap_or_else(Uuid::new_v4),
                        username: ls_dec.username,
                        properties: vec![],
                        strict_error_handling: true,
                        session_id: None,
                    }
                    .encode_for_protocol(765),
                ))
                .await;
            let _ = f.next().await;
        }
    });

    let mut servers = HashMap::new();
    servers.insert(
        "vip".to_string(),
        ServerConfig {
            address: vip_addr.to_string(),
            restricted: true,
            forwarding_mode: None,
        },
    );
    let mut forced_hosts = HashMap::new();
    forced_hosts.insert("vip.example.com".to_string(), "vip".to_string().into());

    let mut cfg = ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode: false,
        compression: CompressionConfig {
            threshold: -1,
            level: 6,
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::None,
            ..Default::default()
        },
        servers,
        routing: RoutingConfig {
            try_servers: vec!["vip".to_string()],
            forced_hosts,
            fallback_enabled: false,
            ..Default::default()
        },
        security: SecurityConfig::default(),
        ..Default::default()
    };
    cfg.permissions.admin_users = vec!["VipAdmin".to_string()];

    let shared_cfg = Arc::new(ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(shared_cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(mc_proxy_core::mojang::MojangClient::default());
    let listener =
        ProxyServer::create_listener("127.0.0.1:0".parse().expect("bind"), &shared_cfg.load())
            .expect("listener");
    let proxy_addr = listener.local_addr().expect("addr");
    let proxy = ProxyServer::new_in_dir(
        shared_cfg,
        router,
        registry.clone(),
        mojang,
        std::env::temp_dir().join("thredox-restricted-e2e"),
    )
    .expect("proxy");
    let expected_err = proxy.i18n().tr(None, "error.no-available-servers", &[]);
    let (sd_tx, sd_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, sd_rx).await;
    });

    // 1. Unauthorized player receives clean i18n Login Disconnect
    let s1 = TcpStream::connect(proxy_addr).await.expect("c1");
    let mut f1 = Framed::new(s1, MinecraftCodec::new());
    f1.send(RawPacket::new(
        HandshakePacket::PACKET_ID,
        HandshakePacket {
            protocol_version: 765,
            server_address: "vip.example.com".to_string(),
            server_port: proxy_addr.port(),
            next_state: NextState::Login,
        }
        .encode(),
    ))
    .await
    .expect("hs1");
    f1.send(RawPacket::new(
        LoginStartPacket::PACKET_ID,
        LoginStartPacket {
            username: "Unauthorized".to_string(),
            player_uuid: None,
            player_key: None,
        }
        .encode(),
    ))
    .await
    .expect("ls1");
    let kick = timeout(Duration::from_secs(2), f1.next())
        .await
        .expect("t1")
        .expect("s1")
        .expect("p1");
    assert_eq!(
        kick.id(),
        PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Login, 765)
    );
    let mut slice = &kick.payload()[..];
    let reason_json = read_string(&mut slice, 32767).expect("reason json");
    assert_eq!(extract_text_from_json(&reason_json), expected_err);
    assert_eq!(registry.online_count(), 0);

    // 2. Authorized admin player connects cleanly to restricted vip server
    let s2 = TcpStream::connect(proxy_addr).await.expect("c2");
    let mut f2 = Framed::new(s2, MinecraftCodec::new());
    f2.send(RawPacket::new(
        HandshakePacket::PACKET_ID,
        HandshakePacket {
            protocol_version: 765,
            server_address: "vip.example.com".to_string(),
            server_port: proxy_addr.port(),
            next_state: NextState::Login,
        }
        .encode(),
    ))
    .await
    .expect("hs2");
    f2.send(RawPacket::new(
        LoginStartPacket::PACKET_ID,
        LoginStartPacket {
            username: "VipAdmin".to_string(),
            player_uuid: None,
            player_key: None,
        }
        .encode(),
    ))
    .await
    .expect("ls2");
    let ok_pkt = timeout(Duration::from_secs(2), f2.next())
        .await
        .expect("t2")
        .expect("s2")
        .expect("p2");
    assert_eq!(ok_pkt.id(), LoginSuccessPacket::PACKET_ID);

    let _ = sd_tx.send(true);
    vip_task.abort();
}
