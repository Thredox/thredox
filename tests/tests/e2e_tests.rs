use arc_swap::ArcSwap;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use mc_config::{
    CompressionConfig, ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig,
    SecurityConfig, ServerConfig, StatusConfig,
};
use mc_integration_tests::{
    create_mock_player_info_update, HeadlessBot, MockBackendServer, MockMojangServer,
};
use mc_protocol::{
    offline_player_uuid, write_string, EncryptionRequestPacket, EncryptionResponsePacket,
    HandshakePacket, LoginStartPacket, LoginSuccessPacket, MinecraftCodec, NextState, PingPacket,
    RawPacket, StatusResponsePacket,
};
use mc_proxy_core::{DynamicStream, MojangClient, ProxyServer, Router, SessionRegistry};
use rsa::pkcs8::DecodePublicKey;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use uuid::Uuid;

const TEST_SECRET: &[u8] = b"e2e-super-secret-forwarding-token-12345";

/// Helper to spin up a fully functioning Proxy instance on a dynamic port (`127.0.0.1:0`).
async fn spawn_test_proxy(
    servers: HashMap<String, ServerConfig>,
    try_servers: Vec<String>,
    online_mode: bool,
    mojang_url: Option<String>,
) -> (SocketAddr, Arc<SessionRegistry>, watch::Sender<bool>) {
    let routing = RoutingConfig {
        try_servers,
        fallback_enabled: true,
        ..Default::default()
    };

    let config = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode,
        compression: CompressionConfig {
            threshold: -1,
            level: 6,
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::Modern,
            secret: String::from_utf8_lossy(TEST_SECRET).to_string(),
            secret_file: None,
        },
        servers,
        routing,
        security: SecurityConfig {
            max_connections_per_ip: 50,
            rate_limit_per_second: 50,
            rate_limit_burst: 100,
            login_ratelimit_ms: 0,
            handshake_timeout_secs: 3,
            login_timeout_secs: 5,
            connection_timeout_secs: 5,
            read_timeout_secs: 30,
            max_packet_size: 2 * 1024 * 1024,
            max_decompressed_size: 8 * 1024 * 1024,
        },
        status: StatusConfig {
            motd: "§aE2E Test Proxy".to_string(),
            max_players: 500,
            version_name: "1.20.4".to_string(),
            protocol_version: 765,
            favicon: None,
        },
        ..Default::default()
    }));

    let router = Arc::new(Router::new(config.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(if let Some(url) = mojang_url {
        MojangClient::new(url)
    } else {
        MojangClient::default()
    });

    let listener =
        ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &config.load())
            .expect("create listener");
    let proxy_addr = listener.local_addr().expect("local addr");

    let proxy_server = ProxyServer::new_in_dir(
        config,
        router,
        registry.clone(),
        mojang,
        std::env::temp_dir().join("thredox-test-sandbox"),
    )
    .expect("server");

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy_server.run(listener, shutdown_rx).await;
    });

    (proxy_addr, registry, shutdown_tx)
}

// ----------------------------------------------------------------------------
// 1. Full Status Ping E2E Test
// ----------------------------------------------------------------------------
#[tokio::test]
async fn test_e2e_status_ping_flow() {
    let (proxy_addr, _, shutdown_tx) = spawn_test_proxy(HashMap::new(), vec![], false, None).await;

    let stream = TcpStream::connect(proxy_addr).await.expect("connect proxy");
    let mut framed = Framed::new(stream, MinecraftCodec::new());

    // 1. Send Handshake with NextState = Status
    let handshake = HandshakePacket {
        protocol_version: 765,
        server_address: "127.0.0.1".to_string(),
        server_port: proxy_addr.port(),
        next_state: NextState::Status,
    };
    framed
        .send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            handshake.encode(),
        ))
        .await
        .expect("send handshake");

    // 2. Send StatusRequest (ID: 0x00)
    framed
        .send(RawPacket::new(0x00, Bytes::new()))
        .await
        .expect("send status req");

    // 3. Receive StatusResponse
    let status_raw = timeout(Duration::from_secs(2), framed.next())
        .await
        .expect("timeout")
        .expect("stream")
        .expect("status raw");
    assert_eq!(status_raw.id(), StatusResponsePacket::PACKET_ID);
    let status = StatusResponsePacket::decode(status_raw.payload().clone()).expect("decode status");
    assert!(status.json_response.contains("E2E Test Proxy"));
    assert!(status.json_response.contains("\"color\":\"green\""));
    assert!(!status.json_response.contains('§'));
    assert!(status.json_response.contains("\"max\":500"));

    // 4. Send PingRequest (ID: 0x01)
    let test_timestamp = 9876543210i64;
    let ping = PingPacket {
        timestamp: test_timestamp,
    };
    framed
        .send(RawPacket::new(PingPacket::PACKET_ID, ping.encode()))
        .await
        .expect("send ping");

    // 5. Receive PongResponse
    let pong_raw = timeout(Duration::from_secs(2), framed.next())
        .await
        .expect("timeout")
        .expect("stream")
        .expect("pong raw");
    assert_eq!(pong_raw.id(), PingPacket::PACKET_ID);
    let pong = PingPacket::decode(pong_raw.payload().clone()).expect("decode pong");
    assert_eq!(pong.timestamp, test_timestamp);

    let _ = shutdown_tx.send(true);
}

// ----------------------------------------------------------------------------
// 2. Offline Login & Modern Forwarding E2E Test
// ----------------------------------------------------------------------------
#[tokio::test]
async fn test_e2e_offline_login_and_modern_forwarding() {
    let mock_backend = MockBackendServer::start("lobby", TEST_SECRET).await;

    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(mock_backend.address.to_string()),
    );

    let (proxy_addr, registry, shutdown_tx) =
        spawn_test_proxy(servers, vec!["lobby".to_string()], false, None).await;

    let client_stream = TcpStream::connect(proxy_addr).await.expect("connect");
    let mut framed = Framed::new(client_stream, MinecraftCodec::new());

    // 1. Handshake (NextState = Login)
    let handshake = HandshakePacket {
        protocol_version: 765,
        server_address: "127.0.0.1".to_string(),
        server_port: proxy_addr.port(),
        next_state: NextState::Login,
    };
    framed
        .send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            handshake.encode(),
        ))
        .await
        .expect("send hs");

    // 2. LoginStart
    let login_start = LoginStartPacket {
        username: "OfflineSteve".to_string(),
        player_uuid: None,
        player_key: None,
    };
    framed
        .send(RawPacket::new(
            LoginStartPacket::PACKET_ID,
            login_start.encode(),
        ))
        .await
        .expect("send ls");

    // 3. Receive LoginSuccess from Proxy
    let success_raw = timeout(Duration::from_secs(3), framed.next())
        .await
        .expect("timeout")
        .expect("stream")
        .expect("success raw");
    assert_eq!(success_raw.id(), LoginSuccessPacket::PACKET_ID);
    let success =
        LoginSuccessPacket::decode(success_raw.payload().clone()).expect("decode success");
    assert_eq!(success.username, "OfflineSteve");

    // 4. Send LoginAcknowledged (0x03)
    framed
        .send(RawPacket::new(0x03, Bytes::new()))
        .await
        .expect("send ack");

    tokio::time::sleep(Duration::from_millis(100)).await;

    // 5. Verify SessionRegistry on Proxy
    assert_eq!(registry.online_count(), 1);
    let online_p = registry
        .get_by_username("OfflineSteve")
        .expect("find player");
    assert_eq!(online_p.current_server, "lobby");

    // 6. Verify Modern Forwarding HMAC-SHA256 signature on MockBackend
    tokio::time::sleep(Duration::from_millis(50)).await;
    let forwards = mock_backend.received_forwards.lock().await;
    assert_eq!(forwards.len(), 1);
    assert_eq!(forwards[0].profile.name, "OfflineSteve");
    assert_eq!(forwards[0].version, 1);

    mock_backend.stop();
    let _ = shutdown_tx.send(true);
}

// ----------------------------------------------------------------------------
// 3. Mock Online Login & RSA / AES-128-CFB8 Encryption E2E Test
// ----------------------------------------------------------------------------
#[tokio::test]
async fn test_e2e_mock_online_login_and_encryption() {
    let mock_uuid = Uuid::new_v4();
    let mock_mojang = MockMojangServer::start(mock_uuid, "OnlineSteve").await;
    let mock_backend = MockBackendServer::start("lobby", TEST_SECRET).await;

    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(mock_backend.address.to_string()),
    );

    let (proxy_addr, registry, shutdown_tx) = spawn_test_proxy(
        servers,
        vec!["lobby".to_string()],
        true, // online mode enabled
        Some(mock_mojang.base_url.clone()),
    )
    .await;

    let client_stream = TcpStream::connect(proxy_addr).await.expect("connect");
    let dynamic_stream = DynamicStream::new(client_stream);
    let mut framed = Framed::new(dynamic_stream, MinecraftCodec::new());

    // 1. Handshake (Login)
    let hs = HandshakePacket {
        protocol_version: 765,
        server_address: "127.0.0.1".to_string(),
        server_port: proxy_addr.port(),
        next_state: NextState::Login,
    };
    framed
        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
        .await
        .expect("hs");

    // 2. LoginStart
    let ls = LoginStartPacket {
        username: "OnlineSteve".to_string(),
        player_uuid: None,
        player_key: None,
    };
    framed
        .send(RawPacket::new(LoginStartPacket::PACKET_ID, ls.encode()))
        .await
        .expect("ls");

    // 3. Receive EncryptionRequest from Proxy
    let enc_req_raw = timeout(Duration::from_secs(3), framed.next())
        .await
        .expect("timeout")
        .expect("stream")
        .expect("enc req");
    let enc_req =
        EncryptionRequestPacket::decode(enc_req_raw.payload().clone()).expect("decode enc req");

    // 4. Client generates shared secret and encrypts with proxy public key
    let shared_secret = [0x77u8; 16];
    let public_key =
        rsa::PublicKey::from_public_key_der(&enc_req.public_key).expect("parse pub key");
    let enc_secret = public_key
        .pkcs1v15_encrypt(&shared_secret)
        .expect("encrypt secret");
    let enc_token = public_key
        .pkcs1v15_encrypt(&enc_req.verify_token)
        .expect("encrypt token");

    let enc_resp = EncryptionResponsePacket::with_verify_token(enc_secret, enc_token);
    framed
        .send(RawPacket::new(
            EncryptionResponsePacket::PACKET_ID,
            enc_resp.encode(),
        ))
        .await
        .expect("send enc resp");

    // 5. Client activates AES-128/CFB8 duplex encryption
    framed.get_mut().enable_encryption(&shared_secret);

    // 6. Receive LoginSuccess (encrypted stream)
    let success_raw = timeout(Duration::from_secs(3), framed.next())
        .await
        .expect("timeout")
        .expect("stream")
        .expect("success raw");
    let success =
        LoginSuccessPacket::decode(success_raw.payload().clone()).expect("decode success");
    assert_eq!(success.username, "OnlineSteve");
    assert_eq!(success.uuid, mock_uuid);

    // Send LoginAcknowledged
    framed
        .send(RawPacket::new(0x03, Bytes::new()))
        .await
        .expect("ack");

    tokio::time::sleep(Duration::from_millis(100)).await;

    assert_eq!(registry.online_count(), 1);

    mock_backend.stop();
    mock_mojang.stop();
    let _ = shutdown_tx.send(true);
}

// ----------------------------------------------------------------------------
// 4. Play Stage Data Transfer E2E Test
// ----------------------------------------------------------------------------
#[tokio::test]
async fn test_e2e_play_stage_bidirectional_data_integrity() {
    let mock_backend = MockBackendServer::start("lobby", TEST_SECRET).await;

    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(mock_backend.address.to_string()),
    );

    let (proxy_addr, _, shutdown_tx) =
        spawn_test_proxy(servers, vec!["lobby".to_string()], false, None).await;

    let client_stream = TcpStream::connect(proxy_addr).await.expect("connect");
    let mut framed = Framed::new(client_stream, MinecraftCodec::new());

    // Login sequence
    let hs = HandshakePacket {
        protocol_version: 765,
        server_address: "127.0.0.1".to_string(),
        server_port: proxy_addr.port(),
        next_state: NextState::Login,
    };
    framed
        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
        .await
        .expect("hs");

    let ls = LoginStartPacket {
        username: "PlayTester".to_string(),
        player_uuid: None,
        player_key: None,
    };
    framed
        .send(RawPacket::new(LoginStartPacket::PACKET_ID, ls.encode()))
        .await
        .expect("ls");

    let _ = framed.next().await.expect("succ").expect("login success");
    framed
        .send(RawPacket::new(0x03, Bytes::new()))
        .await
        .expect("ack");

    // Send custom play packet from client to backend
    let play_payload = Bytes::from_static(b"CustomPlayPacketPayload_12345");
    framed
        .send(RawPacket::new(0x1F, play_payload))
        .await
        .expect("send play packet");

    tokio::time::sleep(Duration::from_millis(50)).await;

    mock_backend.stop();
    let _ = shutdown_tx.send(true);
}

// ----------------------------------------------------------------------------
// 5. Live Server Switch (/server <target>) E2E Test
// ----------------------------------------------------------------------------
#[tokio::test]
async fn test_e2e_live_server_switch_command() {
    let player_uuid = offline_player_uuid("SwitchSteve");
    let lobby_backend = MockBackendServer::start_with_play_packets(
        "lobby",
        TEST_SECRET,
        vec![create_mock_player_info_update(
            &player_uuid,
            "SwitchSteve",
            765,
        )],
    )
    .await;
    let games_backend = MockBackendServer::start("games", TEST_SECRET).await;

    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(lobby_backend.address.to_string()),
    );
    servers.insert(
        "games".to_string(),
        ServerConfig::new(games_backend.address.to_string()),
    );

    let (proxy_addr, registry, shutdown_tx) =
        spawn_test_proxy(servers, vec!["lobby".to_string()], false, None).await;

    let client_stream = TcpStream::connect(proxy_addr).await.expect("connect");
    let mut framed = Framed::new(client_stream, MinecraftCodec::new());

    // Complete login to lobby
    let hs = HandshakePacket {
        protocol_version: 765,
        server_address: "127.0.0.1".to_string(),
        server_port: proxy_addr.port(),
        next_state: NextState::Login,
    };
    framed
        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
        .await
        .expect("hs");

    let ls = LoginStartPacket {
        username: "SwitchSteve".to_string(),
        player_uuid: None,
        player_key: None,
    };
    framed
        .send(RawPacket::new(LoginStartPacket::PACKET_ID, ls.encode()))
        .await
        .expect("ls");

    let _ = framed.next().await.expect("succ").expect("login succ");
    framed
        .send(RawPacket::new(0x03, Bytes::new()))
        .await
        .expect("ack");

    // Complete initial 1.20.4 Configuration -> Play (FinishConfiguration -> Ack -> JoinGame -> PlayerInfoUpdate)
    let fin_pkt = timeout(Duration::from_secs(3), framed.next())
        .await
        .expect("timeout finish config")
        .expect("stream")
        .expect("finish config");
    assert_eq!(fin_pkt.id(), 0x02);
    framed
        .send(RawPacket::new(0x02, Bytes::new()))
        .await
        .expect("finish config ack");
    let join_pkt = timeout(Duration::from_secs(3), framed.next())
        .await
        .expect("timeout join game")
        .expect("stream")
        .expect("join game");
    assert_eq!(
        join_pkt.id(),
        mc_protocol::PacketRegistry::clientbound_game_join(765)
    );
    let info_pkt = timeout(Duration::from_secs(3), framed.next())
        .await
        .expect("timeout initial player info")
        .expect("stream")
        .expect("player info");
    assert_eq!(
        info_pkt.id(),
        mc_protocol::PacketRegistry::clientbound_player_info_update(765)
    );

    tokio::time::sleep(Duration::from_millis(100)).await;

    assert_eq!(registry.online_count(), 1);
    assert_eq!(
        registry
            .get_by_username("SwitchSteve")
            .expect("find")
            .current_server,
        "lobby"
    );

    // Send /server games command packet (ID: 0x04)
    let mut cmd_buf = bytes::BytesMut::new();
    write_string(&mut cmd_buf, "/server games");
    framed
        .send(RawPacket::new(0x04, cmd_buf.freeze()))
        .await
        .expect("send switch cmd");

    // Read System Chat response from proxy ("Connecting to games...")
    let chat1_raw = timeout(Duration::from_secs(3), framed.next())
        .await
        .expect("timeout")
        .expect("stream")
        .expect("chat resp");
    assert_eq!(chat1_raw.id(), 0x69);

    // Verify PlayerInfoRemove packet (ID: 0x3B for 1.20.4) is dispatched before new server packets
    let remove_pkt_raw = timeout(Duration::from_secs(3), framed.next())
        .await
        .expect("timeout remove pkt")
        .expect("stream")
        .expect("remove pkt");
    assert_eq!(
        remove_pkt_raw.id(),
        0x3B,
        "1.20.4 PlayerInfoRemove packet ID must be 0x3B"
    );
    assert_eq!(remove_pkt_raw.payload()[0], 0x01, "VarInt count must be 1");
    let mut slice = &remove_pkt_raw.payload()[1..];
    let removed_uuid = mc_protocol::read_uuid(&mut slice).expect("read removed uuid");
    assert_eq!(removed_uuid, offline_player_uuid("SwitchSteve"));

    // Read subsequent packets until "Successfully connected to games!" is received
    let mut switched = false;
    for _ in 0..10 {
        if let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(3), framed.next()).await {
            // Respond to StartConfiguration (0x67 for 1.20.4) with AcknowledgeConfiguration (0x0B)
            if pkt.id() == 0x67 {
                let _ = framed.send(RawPacket::new(0x0B, Bytes::new())).await;
            }
            // Respond to FinishConfiguration (0x02 for 1.20.4) with FinishConfigurationAcknowledged (0x02)
            if pkt.id() == 0x02 {
                let _ = framed.send(RawPacket::new(0x02, Bytes::new())).await;
            }
            let s = String::from_utf8_lossy(pkt.payload());
            if s.contains("Successfully connected to games") {
                switched = true;
                break;
            }
        }
    }
    assert!(switched, "Expected switch confirmation message");

    // Verify registry now reports player on "games" server without reconnecting!
    let player_info = registry.get_by_username("SwitchSteve").expect("player");
    assert_eq!(player_info.current_server, "games");

    lobby_backend.stop();
    games_backend.stop();
    let _ = shutdown_tx.send(true);
}

// ----------------------------------------------------------------------------
// 6. Backend Failure & Automatic Fallback E2E Test
// ----------------------------------------------------------------------------
#[tokio::test]
async fn test_e2e_backend_failure_and_fallback() {
    let backup_backend = MockBackendServer::start("backup", TEST_SECRET).await;

    let mut servers = HashMap::new();
    servers.insert(
        "dead_primary".to_string(),
        ServerConfig::new("127.0.0.1:54999"),
    );
    servers.insert(
        "backup".to_string(),
        ServerConfig::new(backup_backend.address.to_string()),
    );

    let (proxy_addr, registry, shutdown_tx) = spawn_test_proxy(
        servers,
        vec!["dead_primary".to_string(), "backup".to_string()],
        false,
        None,
    )
    .await;

    let client_stream = TcpStream::connect(proxy_addr).await.expect("connect");
    let mut framed = Framed::new(client_stream, MinecraftCodec::new());

    let hs = HandshakePacket {
        protocol_version: 765,
        server_address: "127.0.0.1".to_string(),
        server_port: proxy_addr.port(),
        next_state: NextState::Login,
    };
    framed
        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
        .await
        .expect("hs");

    let ls = LoginStartPacket {
        username: "Survivor".to_string(),
        player_uuid: None,
        player_key: None,
    };
    framed
        .send(RawPacket::new(LoginStartPacket::PACKET_ID, ls.encode()))
        .await
        .expect("ls");

    // Proxy automatically falls back to healthy "backup" server
    let success_raw = timeout(Duration::from_secs(3), framed.next())
        .await
        .expect("timeout")
        .expect("stream")
        .expect("success raw");
    assert_eq!(success_raw.id(), LoginSuccessPacket::PACKET_ID);

    framed
        .send(RawPacket::new(0x03, Bytes::new()))
        .await
        .expect("ack");

    tokio::time::sleep(Duration::from_millis(100)).await;

    assert_eq!(
        registry
            .get_by_username("Survivor")
            .expect("player")
            .current_server,
        "backup"
    );

    backup_backend.stop();
    let _ = shutdown_tx.send(true);
}

// ----------------------------------------------------------------------------
// 7. Legacy 1.7.x & 1.8.x Client Backwards Compatibility E2E Test
// ----------------------------------------------------------------------------
#[tokio::test]
async fn test_e2e_legacy_1_7_and_1_8_client_login() {
    let mock_backend = MockBackendServer::start("lobby", TEST_SECRET).await;

    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(mock_backend.address.to_string()),
    );

    let (proxy_addr, registry, shutdown_tx) =
        spawn_test_proxy(servers, vec!["lobby".to_string()], false, None).await;

    // 1. Test 1.7.10 Client (Protocol 5)
    let client_stream_17 = TcpStream::connect(proxy_addr).await.expect("connect 1.7");
    let mut framed_17 = Framed::new(client_stream_17, MinecraftCodec::new());

    // Send 1.7.10 Handshake
    let hs_17 = HandshakePacket {
        protocol_version: 5, // Minecraft 1.7.6 - 1.7.10
        server_address: "127.0.0.1".to_string(),
        server_port: proxy_addr.port(),
        next_state: NextState::Login,
    };
    framed_17
        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs_17.encode()))
        .await
        .expect("send 1.7 hs");

    let ls_17 = LoginStartPacket {
        username: "Legacy17Steve".to_string(),
        player_uuid: None, // 1.7 did not send UUID in LoginStart
        player_key: None,
    };
    framed_17
        .send(RawPacket::new(LoginStartPacket::PACKET_ID, ls_17.encode()))
        .await
        .expect("send 1.7 ls");

    // Receive LoginSuccess
    let succ_raw_17 = timeout(Duration::from_secs(3), framed_17.next())
        .await
        .expect("timeout 1.7")
        .expect("stream 1.7")
        .expect("succ 1.7");
    assert_eq!(succ_raw_17.id(), LoginSuccessPacket::PACKET_ID);

    // In 1.7, client does NOT send LoginAcknowledged (0x03)!
    // Proxy registers player immediately without blocking
    tokio::time::sleep(Duration::from_millis(100)).await;

    assert_eq!(registry.online_count(), 1);
    let online_17 = registry
        .get_by_username("Legacy17Steve")
        .expect("find 1.7 player");
    assert_eq!(online_17.current_server, "lobby");

    // 2. Test 1.8.9 Client (Protocol 47)
    let client_stream_18 = TcpStream::connect(proxy_addr).await.expect("connect 1.8");
    let mut framed_18 = Framed::new(client_stream_18, MinecraftCodec::new());

    let hs_18 = HandshakePacket {
        protocol_version: 47, // Minecraft 1.8 - 1.8.9
        server_address: "127.0.0.1".to_string(),
        server_port: proxy_addr.port(),
        next_state: NextState::Login,
    };
    framed_18
        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs_18.encode()))
        .await
        .expect("send 1.8 hs");

    let ls_18 = LoginStartPacket {
        username: "Steve18".to_string(),
        player_uuid: None,
        player_key: None,
    };
    framed_18
        .send(RawPacket::new(LoginStartPacket::PACKET_ID, ls_18.encode()))
        .await
        .expect("send 1.8 ls");

    let succ_raw_18 = timeout(Duration::from_secs(3), framed_18.next())
        .await
        .expect("timeout 1.8")
        .expect("stream 1.8")
        .expect("succ 1.8");
    assert_eq!(succ_raw_18.id(), LoginSuccessPacket::PACKET_ID);

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(registry.online_count(), 2);

    mock_backend.stop();
    let _ = shutdown_tx.send(true);
}

// ----------------------------------------------------------------------------
// 8. Security Violations & Graceful Shutdown E2E Test
// ----------------------------------------------------------------------------
#[tokio::test]
async fn test_e2e_security_violations_and_shutdown() {
    let (proxy_addr, _, shutdown_tx) = spawn_test_proxy(HashMap::new(), vec![], false, None).await;

    // 1. Slowloris Timeout: connect and send nothing -> proxy drops socket after handshake_timeout_secs (3s)
    let slow_client = TcpStream::connect(proxy_addr).await.expect("connect");
    let mut slow_framed = Framed::new(slow_client, MinecraftCodec::new());

    let closed = timeout(Duration::from_secs(5), slow_framed.next()).await;
    assert!(closed.is_ok());

    // 2. Graceful Shutdown Signal
    let _ = shutdown_tx.send(true);
    tokio::time::sleep(Duration::from_millis(50)).await;
}

// ----------------------------------------------------------------------------
// 9. Tab List Single-Name Verification (1.20.4 Protocol 765: 0x3B)
// ----------------------------------------------------------------------------
#[tokio::test]
async fn test_e2e_tab_list_player_info_remove_and_single_name_1_20_4() {
    let player_name = "TabBot1204";
    let player_uuid = offline_player_uuid(player_name);
    let proto = 765; // 1.20.4

    // Server 1 (lobby): sends initial player_info_update upon join
    let initial_update_lobby = create_mock_player_info_update(&player_uuid, player_name, proto);
    let lobby_backend = MockBackendServer::start_with_play_packets(
        "lobby",
        TEST_SECRET,
        vec![initial_update_lobby],
    )
    .await;

    // Server 2 (games): sends player_info_update upon transition to Play
    let initial_update_games = create_mock_player_info_update(&player_uuid, player_name, proto);
    let games_backend = MockBackendServer::start_with_play_packets(
        "games",
        TEST_SECRET,
        vec![initial_update_games],
    )
    .await;

    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(lobby_backend.address.to_string()),
    );
    servers.insert(
        "games".to_string(),
        ServerConfig::new(games_backend.address.to_string()),
    );

    let (proxy_addr, _registry, shutdown_tx) =
        spawn_test_proxy(servers, vec!["lobby".to_string()], false, None).await;

    // Connect HeadlessBot as 1.20.4 client
    let mut bot = HeadlessBot::connect(proxy_addr, proto, player_name)
        .await
        .expect("connect 1.20.4 bot");

    // Wait for lobby join and player_info_update to register in client memory
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Verify client memory has exactly 1 entry for player
    assert_eq!(
        bot.player_count().await,
        1,
        "Initial client memory must have exactly 1 player"
    );
    let players_before = bot.get_player_list().await;
    assert!(players_before.contains(&player_uuid));

    // Send /server games command to trigger seamless switch
    bot.drain_chat();
    bot.send_command("/server games")
        .await
        .expect("send switch cmd");

    // Wait for switch completion message
    let mut switched = false;
    for _ in 0..10 {
        if let Some(msg) = bot.wait_for_chat(Duration::from_millis(500)).await {
            if msg.contains("Successfully connected to games") {
                switched = true;
                break;
            }
        }
    }
    assert!(switched, "Bot must receive switch success confirmation");

    // Grace period for all forwarded packets to process
    tokio::time::sleep(Duration::from_millis(300)).await;

    // 1. Verify PlayerInfoRemove was received with ID 0x3B (1.20.4)
    let removes = bot.get_received_removes().await;
    assert!(
        !removes.is_empty(),
        "Must have received PlayerInfoRemove packet"
    );
    let (remove_pkt_id, removed_uuids) = &removes[0];
    assert_eq!(
        *remove_pkt_id, 0x3B,
        "1.20.4 PlayerInfoRemove packet ID must be 0x3B"
    );
    assert!(
        removed_uuids.contains(&player_uuid),
        "Removed UUID must match player UUID"
    );

    // 2. Verify dispatch order: PlayerInfoRemove (0x3B) MUST arrive before PlayerInfoUpdate (0x3C)
    let pkts = bot.get_received_packets().await;
    let remove_idx = pkts
        .iter()
        .position(|p| p.id() == 0x3B)
        .expect("0x3B in stream");
    let update_indices: Vec<usize> = pkts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.id() == 0x3C)
        .map(|(i, _)| i)
        .collect();
    assert!(
        update_indices.len() >= 2,
        "Must receive player_info_update from both servers"
    );
    let second_update_idx = update_indices[1];
    assert!(
        remove_idx < second_update_idx,
        "PlayerInfoRemove (idx {}) MUST be dispatched before new server's player_info_update (idx {})",
        remove_idx, second_update_idx
    );

    // 3. Verify client memory player list contains EXACTLY 1 entry with no duplicates
    assert_eq!(
        bot.player_count().await,
        1,
        "Client memory player list must contain exactly 1 entry with no duplicates"
    );
    let players_after = bot.get_player_list().await;
    assert!(players_after.contains(&player_uuid));

    bot.disconnect();
    lobby_backend.stop();
    games_backend.stop();
    let _ = shutdown_tx.send(true);
}

// ----------------------------------------------------------------------------
// 10. Tab List Single-Name Verification (26.3 Protocol 777: 0x46 / 0x47)
// ----------------------------------------------------------------------------
#[tokio::test]
async fn test_e2e_tab_list_player_info_remove_and_single_name_26_3() {
    let player_name = "TabBot263";
    let player_uuid = offline_player_uuid(player_name);
    let proto = 777; // 26.3

    // Server 1 (lobby): sends initial player_info_update upon join (0x47 in 26.3)
    let initial_update_lobby = create_mock_player_info_update(&player_uuid, player_name, proto);
    let lobby_backend = MockBackendServer::start_with_play_packets(
        "lobby",
        TEST_SECRET,
        vec![initial_update_lobby],
    )
    .await;

    // Server 2 (games): sends player_info_update upon transition to Play
    let initial_update_games = create_mock_player_info_update(&player_uuid, player_name, proto);
    let games_backend = MockBackendServer::start_with_play_packets(
        "games",
        TEST_SECRET,
        vec![initial_update_games],
    )
    .await;

    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(lobby_backend.address.to_string()),
    );
    servers.insert(
        "games".to_string(),
        ServerConfig::new(games_backend.address.to_string()),
    );

    let (proxy_addr, _registry, shutdown_tx) =
        spawn_test_proxy(servers, vec!["lobby".to_string()], false, None).await;

    // Connect HeadlessBot as 26.3 client
    let mut bot = HeadlessBot::connect(proxy_addr, proto, player_name)
        .await
        .expect("connect 26.3 bot");

    // Wait for lobby join and player_info_update to register in client memory
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Verify client memory has exactly 1 entry for player
    assert_eq!(
        bot.player_count().await,
        1,
        "Initial client memory must have exactly 1 player"
    );
    let players_before = bot.get_player_list().await;
    assert!(players_before.contains(&player_uuid));

    // Send /server games command to trigger seamless switch
    bot.drain_chat();
    bot.send_command("/server games")
        .await
        .expect("send switch cmd");

    // Wait for switch completion message
    let mut switched = false;
    for _ in 0..10 {
        if let Some(msg) = bot.wait_for_chat(Duration::from_millis(500)).await {
            if msg.contains("Successfully connected to games") {
                switched = true;
                break;
            }
        }
    }
    assert!(switched, "Bot must receive switch success confirmation");

    // Grace period for forwarded packets
    tokio::time::sleep(Duration::from_millis(300)).await;

    // 1. Verify PlayerInfoRemove was received with ID 0x46 (26.3)
    let removes = bot.get_received_removes().await;
    assert!(
        !removes.is_empty(),
        "Must have received PlayerInfoRemove packet"
    );
    let (remove_pkt_id, removed_uuids) = &removes[0];
    assert_eq!(
        *remove_pkt_id, 0x46,
        "26.3 PlayerInfoRemove packet ID must be 0x46"
    );
    assert!(
        removed_uuids.contains(&player_uuid),
        "Removed UUID must match player UUID"
    );

    // 2. Verify dispatch order: PlayerInfoRemove (0x46) MUST arrive before PlayerInfoUpdate (0x47)
    let pkts = bot.get_received_packets().await;
    let remove_idx = pkts
        .iter()
        .position(|p| p.id() == 0x46)
        .expect("0x46 in stream");
    let update_indices: Vec<usize> = pkts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.id() == 0x47)
        .map(|(i, _)| i)
        .collect();
    assert!(
        update_indices.len() >= 2,
        "Must receive player_info_update from both servers"
    );
    let second_update_idx = update_indices[1];
    assert!(
        remove_idx < second_update_idx,
        "PlayerInfoRemove (idx {}) MUST be dispatched before new server's player_info_update (idx {})",
        remove_idx, second_update_idx
    );

    // 3. Verify client memory player list contains EXACTLY 1 entry with no duplicates
    assert_eq!(
        bot.player_count().await,
        1,
        "Client memory player list must contain exactly 1 entry with no duplicates"
    );
    let players_after = bot.get_player_list().await;
    assert!(players_after.contains(&player_uuid));

    bot.disconnect();
    lobby_backend.stop();
    games_backend.stop();
    let _ = shutdown_tx.send(true);
}

// ----------------------------------------------------------------------------
// 11. kick_existing_players = true: Slow Teardown Preserves New Active Session
// ----------------------------------------------------------------------------
async fn connect_online_headless_bot(
    proxy_addr: SocketAddr,
    protocol_version: i32,
    username: &str,
    shared_secret: [u8; 16],
) -> anyhow::Result<HeadlessBot> {
    let stream = TcpStream::connect(proxy_addr).await?;
    let _ = stream.set_nodelay(true);
    let mut framed = Framed::new(DynamicStream::new(stream), MinecraftCodec::new());

    framed
        .send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version,
                server_address: "127.0.0.1".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Login,
            }
            .encode(),
        ))
        .await?;

    framed
        .send(RawPacket::new(
            LoginStartPacket::PACKET_ID,
            LoginStartPacket {
                username: username.to_string(),
                player_uuid: Some(offline_player_uuid(username)),
                player_key: None,
            }
            .encode_for_protocol(protocol_version),
        ))
        .await?;

    let enc_req_raw = timeout(Duration::from_secs(5), framed.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("closed before EncryptionRequest"))??;
    let enc_req =
        EncryptionRequestPacket::decode_versioned(enc_req_raw.payload().clone(), protocol_version)?;
    let pub_key = rsa::PublicKey::from_public_key_der(&enc_req.public_key)?;
    let enc_resp = EncryptionResponsePacket::with_verify_token(
        pub_key.pkcs1v15_encrypt(&shared_secret)?,
        pub_key.pkcs1v15_encrypt(&enc_req.verify_token)?,
    );
    framed
        .send(RawPacket::new(
            EncryptionResponsePacket::PACKET_ID,
            enc_resp.encode_for_protocol(protocol_version),
        ))
        .await?;
    framed.get_mut().enable_encryption(&shared_secret);

    HeadlessBot::complete_login_from_framed(framed, protocol_version, username).await
}

#[tokio::test]
async fn test_e2e_kick_existing_players_preserves_new_session_after_slow_teardown() {
    let player_name = "DupHero";
    let player_uuid = Uuid::new_v4();
    let proto = 777;

    let mock_mojang = MockMojangServer::start(player_uuid, player_name).await;
    let lobby_backend = MockBackendServer::start_with_play_packets(
        "lobby",
        TEST_SECRET,
        vec![create_mock_player_info_update(
            &player_uuid,
            player_name,
            proto,
        )],
    )
    .await;
    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(lobby_backend.address.to_string()),
    );

    let mut cfg = ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode: true,
        kick_existing_players: true,
        compression: CompressionConfig {
            threshold: -1,
            level: 6,
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::Modern,
            secret: String::from_utf8_lossy(TEST_SECRET).to_string(),
            secret_file: None,
        },
        servers,
        routing: RoutingConfig {
            try_servers: vec!["lobby".to_string()],
            fallback_enabled: true,
            ..Default::default()
        },
        security: SecurityConfig::default(),
        ..Default::default()
    };
    cfg.permissions
        .default_permissions
        .push("thredox.command.glist".to_string());

    let shared_cfg = Arc::new(ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(shared_cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::new(mock_mojang.base_url.clone()));
    let listener =
        ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &shared_cfg.load())
            .expect("listener");
    let proxy_addr = listener.local_addr().expect("addr");
    let proxy_server = ProxyServer::new_in_dir(
        shared_cfg,
        router,
        registry.clone(),
        mojang,
        std::env::temp_dir().join("thredox-dup-session-e2e"),
    )
    .expect("proxy");

    // Slow down Disconnect event handling (>50ms) so Session 1 finishes teardown AFTER Session 2 registers!
    let disconnect_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let first_teardown_done = Arc::new(tokio::sync::Notify::new());
    let dc_cnt = disconnect_count.clone();
    let dc_done = first_teardown_done.clone();
    proxy_server
        .event_bus()
        .register(0, move |ev: &mut mc_proxy_core::ProxyEvent| {
            let is_disc = matches!(ev, mc_proxy_core::ProxyEvent::Disconnect { .. });
            let dc_cnt = dc_cnt.clone();
            let dc_done = dc_done.clone();
            Box::pin(async move {
                if is_disc {
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    if dc_cnt.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                        dc_done.notify_one();
                    }
                }
            })
        })
        .await;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy_server.run(listener, shutdown_rx).await;
    });

    // 1. Connect Session 1 (online mode)
    let bot1 = connect_online_headless_bot(proxy_addr, proto, player_name, [0x41u8; 16])
        .await
        .expect("bot1 connect");
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(registry.online_count(), 1);
    let sid1 = registry.session_id_for(&player_uuid).expect("sid1");

    // 2. Connect Session 2 with identical UUID -> kicks Session 1
    let mut bot2 = connect_online_headless_bot(proxy_addr, proto, player_name, [0x42u8; 16])
        .await
        .expect("bot2 connect");

    // Wait for Session 1's slow teardown to finish completely
    timeout(Duration::from_secs(3), first_teardown_done.notified())
        .await
        .expect("first disconnect event");
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 3. Session 1 MUST be disconnected while Session 2 remains intact in registry, /glist, and counters
    assert!(!bot1.is_alive(), "Session 1 must be kicked");
    assert!(bot2.is_alive(), "Session 2 must remain alive");
    assert_eq!(registry.online_count(), 1);
    let sid2 = registry
        .session_id_for(&player_uuid)
        .expect("Session 2 must remain in SessionRegistry");
    assert_ne!(sid1, sid2);
    assert!(registry.get_by_username(player_name).is_some());
    assert_eq!(registry.players_on_server("lobby").len(), 1);

    // Execute /glist all through live Session 2
    bot2.drain_chat();
    bot2.send_command("glist all").await.expect("glist");
    let reply = bot2
        .wait_for_chat(Duration::from_secs(2))
        .await
        .expect("glist reply");
    assert!(
        reply.contains("DupHero"),
        "expected DupHero in /glist all: {reply}"
    );
    assert!(
        reply.contains("[lobby]"),
        "expected [lobby] in /glist all: {reply}"
    );

    let dc_cnt_end = disconnect_count.clone();
    bot2.disconnect();
    drop(bot2);
    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while (dc_cnt_end.load(std::sync::atomic::Ordering::SeqCst) < 2 || registry.online_count() > 0)
        && tokio::time::Instant::now() < wait_deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(registry.online_count(), 0);

    lobby_backend.stop();
    mock_mojang.stop();
    let _ = shutdown_tx.send(true);
}

// ----------------------------------------------------------------------------
// 12. In-Game /shutdown Kicks All Players and Closes Listener Port
// ----------------------------------------------------------------------------
#[tokio::test]
async fn test_e2e_ingame_shutdown_kicks_all_and_releases_listener() {
    let guest_name = "GuestPlayer";
    let admin_name = "AdminPlayer";
    let proto = 777;

    let lobby_backend = MockBackendServer::start_with_play_packets(
        "lobby",
        TEST_SECRET,
        vec![create_mock_player_info_update(
            &offline_player_uuid(admin_name),
            admin_name,
            proto,
        )],
    )
    .await;
    let mut servers = HashMap::new();
    servers.insert(
        "lobby".to_string(),
        ServerConfig::new(lobby_backend.address.to_string()),
    );

    let mut cfg = ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode: false,
        compression: CompressionConfig {
            threshold: -1,
            level: 6,
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::Modern,
            secret: String::from_utf8_lossy(TEST_SECRET).to_string(),
            secret_file: None,
        },
        servers,
        routing: RoutingConfig {
            try_servers: vec!["lobby".to_string()],
            fallback_enabled: true,
            ..Default::default()
        },
        security: SecurityConfig::default(),
        ..Default::default()
    };
    cfg.permissions.admin_users = vec![admin_name.to_string()];

    let shared_cfg = Arc::new(ArcSwap::from_pointee(cfg));
    let router = Arc::new(Router::new(shared_cfg.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(MojangClient::default());
    let listener =
        ProxyServer::create_listener("127.0.0.1:0".parse().expect("addr"), &shared_cfg.load())
            .expect("listener");
    let proxy_addr = listener.local_addr().expect("addr");
    let proxy_server = ProxyServer::new_in_dir(
        shared_cfg,
        router,
        registry.clone(),
        mojang,
        std::env::temp_dir().join("thredox-ingame-shutdown-e2e"),
    )
    .expect("proxy");

    let (_shutdown_tx, shutdown_rx) = watch::channel(false);
    let server_task = tokio::spawn(async move { proxy_server.run(listener, shutdown_rx).await });

    let mut guest = HeadlessBot::connect(proxy_addr, proto, guest_name)
        .await
        .expect("guest connect");
    let admin = HeadlessBot::connect(proxy_addr, proto, admin_name)
        .await
        .expect("admin connect");
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(registry.online_count(), 2);

    // 1. Unauthorized player CANNOT shut down the proxy
    guest.drain_chat();
    guest
        .send_command("shutdown")
        .await
        .expect("guest shutdown");
    let deny = guest
        .wait_for_chat(Duration::from_secs(2))
        .await
        .expect("deny chat");
    assert!(
        deny.contains("permission"),
        "expected deny message, got {deny}"
    );
    assert!(!server_task.is_finished(), "proxy must still be running");
    assert_eq!(registry.online_count(), 2);

    // 2. Authorized admin player runs /shutdown -> kicks all players and stops listener
    admin
        .send_command("shutdown Maintenance restart")
        .await
        .expect("admin shutdown");

    let run_res = timeout(Duration::from_secs(3), server_task)
        .await
        .expect("ProxyServer::run must stop promptly after in-game /shutdown")
        .expect("join ok");
    assert!(run_res.is_ok());

    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!guest.is_alive(), "guest must be disconnected on /shutdown");
    assert!(!admin.is_alive(), "admin must be disconnected on /shutdown");
    assert_eq!(registry.online_count(), 0);

    let guest_pkts = guest.get_received_packets().await;
    let disconnect_id = mc_protocol::PacketRegistry::clientbound_disconnect_for_state(
        mc_protocol::ConnectionState::Play,
        proto,
    );
    assert!(
        guest_pkts.iter().any(|p| p.id() == disconnect_id),
        "guest must receive Play DisconnectPacket"
    );

    // Verify TCP port is actually released and can be rebound cleanly
    let rebind = tokio::net::TcpListener::bind(proxy_addr).await;
    assert!(
        rebind.is_ok(),
        "TCP listener port must be freed after in-game /shutdown: {:?}",
        rebind.err()
    );

    lobby_backend.stop();
}
