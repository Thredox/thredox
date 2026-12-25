use arc_swap::ArcSwap;
use bytes::{BufMut, Bytes, BytesMut};
use futures_util::{SinkExt, StreamExt};
use mc_config::{
    CompressionConfig, ForwardingConfig, ForwardingMode, ProxyConfig, RoutingConfig,
    SecurityConfig, ServerConfig,
};
use mc_protocol::{
    minecraft_sha1_digest, offline_player_uuid, read_varint, verify_modern_forwarding_data,
    write_varint, DisconnectPacket, EncryptionRequestPacket, EncryptionResponsePacket,
    HandshakePacket, LoginPluginRequestPacket, LoginPluginResponsePacket, LoginStartPacket,
    LoginSuccessPacket, MinecraftCodec, NextState, PacketRegistry, PlayerKey, RawPacket,
    SetCompressionPacket, MODERN_FORWARDING_CHANNEL,
};
use mc_proxy_core::{DynamicStream, MojangClient, ProxyServer, Router, SessionRegistry};
use rsa::pkcs8::DecodePublicKey;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{watch, Mutex};
use tokio::time::timeout;
use tokio_util::codec::Framed;
use uuid::Uuid;

const MODERN_SECRET: &[u8] = b"matrix-modern-secret-key-9876543210";
const BUNGEEGUARD_SECRET: &str = "matrix-bungeeguard-token-abcdef";
const LOGIN_DISCONNECT_PACKET_ID: i32 = 0x00;

#[derive(Debug, Clone)]
struct RecordedMojangQuery {
    query: String,
}

struct CapturingMojangServer {
    base_url: String,
    queries: Arc<Mutex<Vec<RecordedMojangQuery>>>,
    running: Arc<AtomicBool>,
}

impl CapturingMojangServer {
    async fn start(valid_uuid: Uuid, valid_username: &str, accept: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind capturing mojang");
        let addr = listener.local_addr().expect("local addr");
        let base_url = format!("http://{addr}");
        let queries = Arc::new(Mutex::new(Vec::new()));
        let running = Arc::new(AtomicBool::new(true));

        let queries_c = queries.clone();
        let running_c = running.clone();
        let username = valid_username.to_string();

        tokio::spawn(async move {
            while running_c.load(Ordering::Relaxed) {
                let Ok(Ok((mut stream, _))) =
                    timeout(Duration::from_millis(100), listener.accept()).await
                else {
                    continue;
                };
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let path_query = first_line.split_whitespace().nth(1).unwrap_or("");
                queries_c.lock().await.push(RecordedMojangQuery {
                    query: path_query.to_string(),
                });

                let resp = if accept && path_query.contains("username=") {
                    let body = serde_json::json!({
                        "id": valid_uuid.simple().to_string(),
                        "name": username,
                        "properties": [{
                            "name": "textures",
                            "value": "matrix_mock_tex",
                            "signature": "matrix_mock_sig"
                        }]
                    })
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                } else {
                    "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_string()
                };
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        Self {
            base_url,
            queries,
            running,
        }
    }

    fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone)]
struct CapturedBackendConnection {
    handshake_address: String,
    modern_payload: Option<Vec<u8>>,
    keepalive_echoed: bool,
}

struct WireBackendConfig {
    forwarding_mode: ForwardingMode,
    modern_request_version: Option<i32>,
    modern_secret: Vec<u8>,
    reject_modern: bool,
}

struct WireCapturingBackend {
    address: SocketAddr,
    captured: Arc<Mutex<Vec<CapturedBackendConnection>>>,
    running: Arc<AtomicBool>,
}

impl WireCapturingBackend {
    async fn start(cfg: WireBackendConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind wire backend");
        let address = listener.local_addr().expect("backend addr");
        let captured = Arc::new(Mutex::new(Vec::new()));
        let running = Arc::new(AtomicBool::new(true));

        let cfg = Arc::new(cfg);
        let captured_c = captured.clone();
        let running_c = running.clone();

        tokio::spawn(async move {
            while running_c.load(Ordering::Relaxed) {
                let Ok(Ok((socket, _))) =
                    timeout(Duration::from_millis(100), listener.accept()).await
                else {
                    continue;
                };
                let cfg_c = cfg.clone();
                let cap_c = captured_c.clone();
                tokio::spawn(async move {
                    let _ = Self::handle_conn(socket, cfg_c, cap_c).await;
                });
            }
        });

        Self {
            address,
            captured,
            running,
        }
    }

    async fn handle_conn(
        socket: TcpStream,
        cfg: Arc<WireBackendConfig>,
        captured: Arc<Mutex<Vec<CapturedBackendConnection>>>,
    ) -> anyhow::Result<()> {
        let mut framed = Framed::new(socket, MinecraftCodec::new());
        let hs_raw = framed
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing hs"))??;
        let hs = HandshakePacket::decode(hs_raw.payload().clone())?;
        let proto = hs.protocol_version;

        let ls_raw = framed
            .next()
            .await
            .ok_or_else(|| anyhow::anyhow!("missing ls"))??;
        let ls = LoginStartPacket::decode_versioned(ls_raw.payload().clone(), proto)?;

        let mut modern_payload = None;
        let mut player_uuid = ls
            .player_uuid
            .unwrap_or_else(|| offline_player_uuid(&ls.username));
        let mut player_name = ls.username.clone();
        let mut props = Vec::new();

        if cfg.forwarding_mode == ForwardingMode::Modern {
            let mut req_buf = BytesMut::new();
            if let Some(ver) = cfg.modern_request_version {
                write_varint(&mut req_buf, ver);
            }
            let plugin_req = LoginPluginRequestPacket {
                message_id: 77,
                channel: MODERN_FORWARDING_CHANNEL.to_string(),
                data: req_buf.to_vec(),
            };
            framed
                .send(RawPacket::new(
                    LoginPluginRequestPacket::PACKET_ID,
                    plugin_req.encode(),
                ))
                .await?;

            let resp_raw = framed
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("missing plugin resp"))??;
            let plugin_resp = LoginPluginResponsePacket::decode(resp_raw.payload().clone())?;
            if plugin_resp.successful {
                modern_payload = Some(plugin_resp.data.clone());
                if cfg.reject_modern
                    || verify_modern_forwarding_data(&cfg.modern_secret, &plugin_resp.data).is_err()
                {
                    let kick = DisconnectPacket {
                        reason_json: "{\"text\":\"Invalid secret\"}".to_string(),
                    };
                    let _ = framed
                        .send(RawPacket::new(LOGIN_DISCONNECT_PACKET_ID, kick.encode()))
                        .await;
                    captured.lock().await.push(CapturedBackendConnection {
                        handshake_address: hs.server_address,
                        modern_payload,
                        keepalive_echoed: false,
                    });
                    return Ok(());
                }
                if let Ok(parsed) =
                    verify_modern_forwarding_data(&cfg.modern_secret, &plugin_resp.data)
                {
                    player_uuid = parsed.profile.id;
                    player_name = parsed.profile.name;
                    props = parsed.profile.properties;
                }
            }
        }

        let login_succ = LoginSuccessPacket {
            uuid: player_uuid,
            username: player_name,
            properties: props,
            strict_error_handling: true,
            session_id: Some(Uuid::new_v4()),
        };
        framed
            .send(RawPacket::new(
                LoginSuccessPacket::PACKET_ID,
                login_succ.encode_for_protocol(proto),
            ))
            .await?;

        if proto >= 764 {
            let _ack = framed
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("missing login ack"))??;
            let finish_id = PacketRegistry::clientbound_finish_configuration(proto);
            framed.send(RawPacket::new(finish_id, Bytes::new())).await?;
            let _finish_ack = framed
                .next()
                .await
                .ok_or_else(|| anyhow::anyhow!("missing finish ack"))??;
        }

        let join_id = PacketRegistry::clientbound_game_join(proto);
        framed
            .send(RawPacket::new(join_id, build_minimal_join_payload(proto)))
            .await?;

        let cb_ka_id = PacketRegistry::clientbound_keepalive(proto);
        let sb_ka_id = PacketRegistry::serverbound_keepalive(proto);
        let ka_payload = if proto >= 340 {
            Bytes::from(0x0102030405060708i64.to_be_bytes().to_vec())
        } else {
            let mut b = BytesMut::new();
            write_varint(&mut b, 4242);
            b.freeze()
        };
        framed
            .send(RawPacket::new(cb_ka_id, ka_payload.clone()))
            .await?;

        let mut keepalive_echoed = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            match timeout(Duration::from_millis(500), framed.next()).await {
                Ok(Some(Ok(pkt))) => {
                    if pkt.id() == sb_ka_id && pkt.payload() == &ka_payload {
                        keepalive_echoed = true;
                        break;
                    }
                }
                _ => break,
            }
        }

        captured.lock().await.push(CapturedBackendConnection {
            handshake_address: hs.server_address,
            modern_payload,
            keepalive_echoed,
        });
        // Keep backend stream open briefly until client closes cleanly so play bridge does not
        // misinterpret test backend exit as an unexpected server crash before client disconnect.
        if keepalive_echoed {
            let _ = timeout(Duration::from_millis(250), framed.next()).await;
        }
        Ok(())
    }

    fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

fn build_minimal_join_payload(proto: i32) -> Bytes {
    let mut b = BytesMut::new();
    if proto >= 764 {
        b.put_i32(1);
        b.put_u8(0);
        write_varint(&mut b, 1);
        mc_protocol::write_string(&mut b, "minecraft:overworld");
        write_varint(&mut b, 16);
        write_varint(&mut b, 10);
        write_varint(&mut b, 10);
        b.put_u8(0);
        b.put_u8(1);
        b.put_u8(0);
        b.put_u8(0);
        b.put_u8(0);
        write_varint(&mut b, 0);
    } else {
        b.put_i32(1);
        b.put_u8(0);
    }
    b.freeze()
}

async fn spawn_proxy(
    backend_addr: SocketAddr,
    online_mode: bool,
    prevent_client_proxy_connections: bool,
    mojang_url: Option<String>,
    forwarding_mode: ForwardingMode,
    secret: &str,
    compression_threshold: i32,
) -> (SocketAddr, Arc<SessionRegistry>, watch::Sender<bool>) {
    let mut servers = HashMap::new();
    servers.insert(
        "backend".to_string(),
        ServerConfig::new(backend_addr.to_string()),
    );

    let config = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode,
        prevent_client_proxy_connections,
        compression: CompressionConfig {
            threshold: compression_threshold,
            level: 6,
        },
        forwarding: ForwardingConfig {
            mode: forwarding_mode,
            secret: secret.to_string(),
            secret_file: None,
        },
        servers,
        routing: RoutingConfig {
            try_servers: vec!["backend".to_string()],
            fallback_enabled: false,
            ..Default::default()
        },
        security: SecurityConfig {
            max_connections_per_ip: 100,
            rate_limit_per_second: 100,
            rate_limit_burst: 200,
            login_ratelimit_ms: 0,
            handshake_timeout_secs: 5,
            login_timeout_secs: 5,
            connection_timeout_secs: 5,
            read_timeout_secs: 30,
            max_packet_size: 2 * 1024 * 1024,
            max_decompressed_size: 8 * 1024 * 1024,
        },
        ..Default::default()
    }));

    let router = Arc::new(Router::new(config.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let mojang = Arc::new(match mojang_url {
        Some(url) => MojangClient::new(url),
        None => MojangClient::default(),
    });

    let listener =
        ProxyServer::create_listener("127.0.0.1:0".parse().expect("bind"), &config.load())
            .expect("create listener");
    let addr = listener.local_addr().expect("addr");
    let proxy = ProxyServer::new_in_dir(
        config,
        router,
        registry.clone(),
        mojang,
        std::env::temp_dir().join("thredox-test-sandbox"),
    )
    .expect("proxy");
    let (tx, rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, rx).await;
    });
    (addr, registry, tx)
}

async fn perform_encrypted_login_and_play(
    proxy_addr: SocketAddr,
    proto: i32,
    username: &str,
    expected_uuid: Uuid,
    shared_secret: [u8; 16],
) -> anyhow::Result<(String, Vec<u8>)> {
    let stream = TcpStream::connect(proxy_addr).await?;
    let dynamic = DynamicStream::new(stream);
    let mut framed = Framed::new(dynamic, MinecraftCodec::new());

    let hs = HandshakePacket {
        protocol_version: proto,
        server_address: "play.thredox.test".to_string(),
        server_port: proxy_addr.port(),
        next_state: NextState::Login,
    };
    framed
        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
        .await?;

    let ls = LoginStartPacket {
        username: username.to_string(),
        player_uuid: (proto >= 761).then_some(expected_uuid),
        player_key: None,
    };
    framed
        .send(RawPacket::new(
            LoginStartPacket::PACKET_ID,
            ls.encode_for_protocol(proto),
        ))
        .await?;

    let enc_req_raw = timeout(Duration::from_secs(3), framed.next())
        .await?
        .ok_or_else(|| anyhow::anyhow!("closed waiting EncryptionRequest"))??;
    assert_eq!(enc_req_raw.id(), EncryptionRequestPacket::PACKET_ID);
    let enc_req = EncryptionRequestPacket::decode_versioned(enc_req_raw.payload().clone(), proto)?;
    assert!(enc_req.should_authenticate);

    let expected_server_hash =
        minecraft_sha1_digest(&enc_req.server_id, &shared_secret, &enc_req.public_key);

    let pub_key = rsa::PublicKey::from_public_key_der(&enc_req.public_key)?;
    let enc_secret = pub_key.pkcs1v15_encrypt(&shared_secret)?;
    let enc_token = pub_key.pkcs1v15_encrypt(&enc_req.verify_token)?;

    let enc_resp = EncryptionResponsePacket::with_verify_token(enc_secret, enc_token);
    framed
        .send(RawPacket::new(
            EncryptionResponsePacket::PACKET_ID,
            enc_resp.encode_for_protocol(proto),
        ))
        .await?;

    framed.get_mut().enable_encryption(&shared_secret);

    let mut saw_compression = false;
    loop {
        let pkt = timeout(Duration::from_secs(3), framed.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("closed waiting LoginSuccess (proto={proto})"))??;
        if pkt.id() == SetCompressionPacket::PACKET_ID {
            assert!(proto >= 47, "1.7.x must not receive SetCompression");
            let comp = SetCompressionPacket::decode(pkt.payload().clone())?;
            framed.codec_mut().set_compression(Some(comp.threshold));
            saw_compression = true;
            continue;
        }
        if pkt.id() == LoginSuccessPacket::PACKET_ID {
            let succ = LoginSuccessPacket::decode_versioned(pkt.payload().clone(), proto)?;
            assert_eq!(succ.username, username);
            assert_eq!(succ.uuid, expected_uuid);
            break;
        }
        anyhow::bail!("unexpected packet 0x{:02X} during login", pkt.id());
    }
    assert_eq!(saw_compression, proto >= 47);

    if proto >= 764 {
        framed.send(RawPacket::new(0x03, Bytes::new())).await?;
        let cb_finish = PacketRegistry::clientbound_finish_configuration(proto);
        let sb_finish = PacketRegistry::serverbound_finish_configuration_ack(proto);
        loop {
            let pkt = timeout(Duration::from_secs(3), framed.next())
                .await?
                .ok_or_else(|| anyhow::anyhow!("closed in config"))??;
            if pkt.id() == cb_finish {
                framed.send(RawPacket::new(sb_finish, Bytes::new())).await?;
                break;
            }
        }
    }

    let cb_join = PacketRegistry::clientbound_game_join(proto);
    let cb_ka = PacketRegistry::clientbound_keepalive(proto);
    let sb_ka = PacketRegistry::serverbound_keepalive(proto);

    let mut saw_join = false;
    loop {
        let pkt = timeout(Duration::from_secs(3), framed.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("closed in play"))??;
        if pkt.id() == cb_join {
            saw_join = true;
        } else if pkt.id() == cb_ka {
            assert!(saw_join, "JoinGame must precede KeepAlive");
            let payload = pkt.payload().to_vec();
            framed
                .send(RawPacket::new(sb_ka, Bytes::from(payload.clone())))
                .await?;
            return Ok((expected_server_hash, payload));
        }
    }
}

#[tokio::test]
async fn test_online_mode_7_versions_aes_compression_and_proxy_ip() {
    let versions: [(&str, i32); 7] = [
        ("1.7.10", 5),
        ("1.8.9", 47),
        ("1.16.5", 754),
        ("1.20.4", 765),
        ("1.20.6", 766),
        ("1.21.4", 769),
        ("26.3", 777),
    ];

    for (idx, (label, proto)) in versions.iter().enumerate() {
        let prevent_proxy = idx % 2 == 0;
        let uuid = Uuid::new_v4();
        let username = format!("Auth_{idx}");
        let mojang = CapturingMojangServer::start(uuid, &username, true).await;
        let backend = WireCapturingBackend::start(WireBackendConfig {
            forwarding_mode: ForwardingMode::Modern,
            modern_request_version: Some(1),
            modern_secret: MODERN_SECRET.to_vec(),
            reject_modern: false,
        })
        .await;

        let secret_str = std::str::from_utf8(MODERN_SECRET).expect("utf8");
        let (proxy_addr, registry, shutdown_tx) = spawn_proxy(
            backend.address,
            true,
            prevent_proxy,
            Some(mojang.base_url.clone()),
            ForwardingMode::Modern,
            secret_str,
            256,
        )
        .await;

        let mut shared_secret = [0u8; 16];
        shared_secret.fill((0x30 + idx as u8).max(1));

        let (expected_hash, _ka) =
            perform_encrypted_login_and_play(proxy_addr, *proto, &username, uuid, shared_secret)
                .await
                .unwrap_or_else(|e| panic!("{label} ({proto}) online-mode failed: {e}"));

        tokio::time::sleep(Duration::from_millis(80)).await;

        let queries = mojang.queries.lock().await;
        assert_eq!(queries.len(), 1, "{label} must query sessionserver once");
        assert!(
            queries[0]
                .query
                .contains(&format!("serverId={expected_hash}")),
            "{label} missing matching serverId hash in {}",
            queries[0].query
        );
        if prevent_proxy {
            assert!(
                queries[0].query.contains("ip=127.0.0.1"),
                "{label} prevent_client_proxy_connections=true must include ip=127.0.0.1"
            );
        } else {
            assert!(
                !queries[0].query.contains("ip="),
                "{label} prevent_client_proxy_connections=false must omit ip param"
            );
        }

        let captured = backend.captured.lock().await;
        assert_eq!(captured.len(), 1, "{label} backend must accept connection");
        assert!(
            captured[0].keepalive_echoed,
            "{label} KeepAlive must roundtrip cleanly through AES/CFB8 + compression"
        );
        assert_eq!(registry.online_count(), 0); // client dropped after echo

        backend.stop();
        mojang.stop();
        let _ = shutdown_tx.send(true);
    }
}

#[tokio::test]
async fn test_online_mode_rejects_bad_verify_token_and_mojang_rejection() {
    let uuid = Uuid::new_v4();
    let mojang_reject = CapturingMojangServer::start(uuid, "DenyUser", false).await;
    let backend = WireCapturingBackend::start(WireBackendConfig {
        forwarding_mode: ForwardingMode::Modern,
        modern_request_version: Some(1),
        modern_secret: MODERN_SECRET.to_vec(),
        reject_modern: false,
    })
    .await;
    let secret_str = std::str::from_utf8(MODERN_SECRET).expect("utf8");
    let (proxy_addr, registry, shutdown_tx) = spawn_proxy(
        backend.address,
        true,
        true,
        Some(mojang_reject.base_url.clone()),
        ForwardingMode::Modern,
        secret_str,
        256,
    )
    .await;

    // 1. Bad verify_token must disconnect immediately before querying Mojang
    {
        let stream = TcpStream::connect(proxy_addr).await.expect("connect");
        let mut framed = Framed::new(DynamicStream::new(stream), MinecraftCodec::new());
        framed
            .send(RawPacket::new(
                HandshakePacket::PACKET_ID,
                HandshakePacket {
                    protocol_version: 777,
                    server_address: "127.0.0.1".to_string(),
                    server_port: proxy_addr.port(),
                    next_state: NextState::Login,
                }
                .encode(),
            ))
            .await
            .expect("hs");
        framed
            .send(RawPacket::new(
                LoginStartPacket::PACKET_ID,
                LoginStartPacket {
                    username: "BadToken".to_string(),
                    player_uuid: Some(uuid),
                    player_key: None,
                }
                .encode_for_protocol(777),
            ))
            .await
            .expect("ls");
        let enc_req_raw = framed.next().await.expect("stream").expect("req");
        let enc_req = EncryptionRequestPacket::decode_versioned(enc_req_raw.payload().clone(), 777)
            .expect("dec");
        let pub_key = rsa::PublicKey::from_public_key_der(&enc_req.public_key).expect("pub");
        let shared_secret = [0x55u8; 16];
        let bad_resp = EncryptionResponsePacket::with_verify_token(
            pub_key.pkcs1v15_encrypt(&shared_secret).expect("enc"),
            pub_key.pkcs1v15_encrypt(b"NOPE").expect("enc"),
        );
        framed
            .send(RawPacket::new(
                EncryptionResponsePacket::PACKET_ID,
                bad_resp.encode_for_protocol(777),
            ))
            .await
            .expect("send bad");
        // Client activates AES-128/CFB8 immediately after sending EncryptionResponse;
        // server MUST encrypt the Login Disconnect error packet with shared_secret.
        framed.get_mut().enable_encryption(&shared_secret);
        let disc = framed.next().await.expect("stream").expect("disc");
        assert_eq!(disc.id(), LOGIN_DISCONNECT_PACKET_ID);
        let disc_pkt =
            mc_protocol::DisconnectPacket::decode(disc.payload().clone()).expect("decode json");
        let reason_text = mc_protocol::extract_text_from_json(&disc_pkt.reason_json);
        assert!(
            reason_text.contains("verify token"),
            "Expected encrypted JSON verify-token error, got: {}",
            disc_pkt.reason_json
        );
        assert!(mojang_reject.queries.lock().await.is_empty());
    }

    // 2. Valid token + Mojang 204 rejection must send encrypted DisconnectPacket
    {
        let stream = TcpStream::connect(proxy_addr).await.expect("connect");
        let mut framed = Framed::new(DynamicStream::new(stream), MinecraftCodec::new());
        framed
            .send(RawPacket::new(
                HandshakePacket::PACKET_ID,
                HandshakePacket {
                    protocol_version: 777,
                    server_address: "127.0.0.1".to_string(),
                    server_port: proxy_addr.port(),
                    next_state: NextState::Login,
                }
                .encode(),
            ))
            .await
            .expect("hs");
        framed
            .send(RawPacket::new(
                LoginStartPacket::PACKET_ID,
                LoginStartPacket {
                    username: "DenyUser".to_string(),
                    player_uuid: Some(uuid),
                    player_key: None,
                }
                .encode_for_protocol(777),
            ))
            .await
            .expect("ls");
        let enc_req_raw = framed.next().await.expect("stream").expect("req");
        let enc_req = EncryptionRequestPacket::decode_versioned(enc_req_raw.payload().clone(), 777)
            .expect("dec");
        let pub_key = rsa::PublicKey::from_public_key_der(&enc_req.public_key).expect("pub");
        let shared = [0x66u8; 16];
        let resp = EncryptionResponsePacket::with_verify_token(
            pub_key.pkcs1v15_encrypt(&shared).expect("enc"),
            pub_key
                .pkcs1v15_encrypt(&enc_req.verify_token)
                .expect("enc"),
        );
        framed
            .send(RawPacket::new(
                EncryptionResponsePacket::PACKET_ID,
                resp.encode_for_protocol(777),
            ))
            .await
            .expect("send resp");
        framed.get_mut().enable_encryption(&shared);
        let disc = framed.next().await.expect("stream").expect("disc");
        assert_eq!(disc.id(), LOGIN_DISCONNECT_PACKET_ID);
        assert_eq!(mojang_reject.queries.lock().await.len(), 1);
    }

    assert_eq!(registry.online_count(), 0);
    backend.stop();
    mojang_reject.stop();
    let _ = shutdown_tx.send(true);
}

async fn run_offline_login_and_play(
    proxy_addr: SocketAddr,
    proto: i32,
    username: &str,
    player_key: Option<PlayerKey>,
) -> anyhow::Result<bool> {
    let stream = TcpStream::connect(proxy_addr).await?;
    let mut framed = Framed::new(stream, MinecraftCodec::new());
    framed
        .send(RawPacket::new(
            HandshakePacket::PACKET_ID,
            HandshakePacket {
                protocol_version: proto,
                server_address: "fwd.thredox.test".to_string(),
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
                player_uuid: (proto >= 760).then_some(offline_player_uuid(username)),
                player_key,
            }
            .encode_for_protocol(proto),
        ))
        .await?;

    loop {
        let pkt = timeout(Duration::from_secs(3), framed.next())
            .await?
            .ok_or_else(|| anyhow::anyhow!("closed during login"))??;
        if pkt.id() == SetCompressionPacket::PACKET_ID {
            let comp = SetCompressionPacket::decode(pkt.payload().clone())?;
            framed.codec_mut().set_compression(Some(comp.threshold));
        } else if pkt.id() == LOGIN_DISCONNECT_PACKET_ID {
            return Ok(false);
        } else if pkt.id() == LoginSuccessPacket::PACKET_ID {
            break;
        }
    }

    if proto >= 764 {
        framed.send(RawPacket::new(0x03, Bytes::new())).await?;
        let cb_finish = PacketRegistry::clientbound_finish_configuration(proto);
        let sb_finish = PacketRegistry::serverbound_finish_configuration_ack(proto);
        loop {
            let pkt = timeout(Duration::from_secs(3), framed.next())
                .await?
                .ok_or_else(|| anyhow::anyhow!("closed in config"))??;
            if pkt.id() == cb_finish {
                framed.send(RawPacket::new(sb_finish, Bytes::new())).await?;
                break;
            }
        }
    }

    let cb_ka = PacketRegistry::clientbound_keepalive(proto);
    let sb_ka = PacketRegistry::serverbound_keepalive(proto);
    let cb_join = PacketRegistry::clientbound_game_join(proto);
    let mut saw_join = false;
    loop {
        match timeout(Duration::from_secs(3), framed.next()).await {
            Ok(Some(Ok(pkt))) => {
                if pkt.id() == cb_join {
                    saw_join = true;
                } else if pkt.id() == cb_ka {
                    anyhow::ensure!(saw_join, "JoinGame must precede KeepAlive");
                    framed
                        .send(RawPacket::new(sb_ka, pkt.payload().clone()))
                        .await?;
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    return Ok(true);
                }
            }
            _ => return Ok(false),
        }
    }
}

#[tokio::test]
async fn test_all_forwarding_modes_wire_and_secret_rejection() {
    let modern_secret_str = std::str::from_utf8(MODERN_SECRET).expect("utf8");

    // 1. Modern v1..=v4:
    //    - Proxy front-end must strip unverified/forged client PlayerKey when force_key_authentication = false (downgrading to v1).
    //    - Verified keys forwarded via login_to_backend_stream_with_key produce v2 (1.19) and v3 (1.19.1-1.19.2).
    let sample_key = PlayerKey {
        expiry_epoch_ms: 1_900_000_000_000,
        public_key: vec![0x30, 0x81, 0x9F, 0x01, 0x02],
        signature: vec![0xAA, 0xBB, 0xCC, 0xDD],
    };
    for (expected_ver, proto, key) in [
        (1i32, 765, None),
        (1i32, 759, Some(sample_key.clone())),
        (1i32, 760, Some(sample_key.clone())),
        (4i32, 765, None),
    ] {
        let requested_ver = if proto >= 764 && expected_ver == 4 {
            4
        } else if key.is_some() {
            if proto >= 760 {
                3
            } else {
                2
            }
        } else {
            1
        };
        let backend = WireCapturingBackend::start(WireBackendConfig {
            forwarding_mode: ForwardingMode::Modern,
            modern_request_version: Some(requested_ver),
            modern_secret: MODERN_SECRET.to_vec(),
            reject_modern: false,
        })
        .await;
        let (proxy_addr, _, shutdown_tx) = spawn_proxy(
            backend.address,
            false,
            false,
            None,
            ForwardingMode::Modern,
            modern_secret_str,
            -1,
        )
        .await;

        assert!(run_offline_login_and_play(
            proxy_addr,
            proto,
            &format!("ModV{expected_ver}_{proto}"),
            key
        )
        .await
        .expect("modern flow"));

        let captured = backend.captured.lock().await;
        assert_eq!(captured.len(), 1);
        assert!(captured[0].keepalive_echoed);
        let payload = captured[0].modern_payload.as_ref().expect("modern payload");
        let parsed = verify_modern_forwarding_data(MODERN_SECRET, payload).expect("hmac valid");
        let mut cursor = Bytes::copy_from_slice(&payload[32..]);
        let wire_ver = read_varint(&mut cursor).expect("wire version");
        assert_eq!(wire_ver, expected_ver);
        assert_eq!(parsed.version, expected_ver as u32);
        assert_eq!(parsed.client_address.to_string(), "127.0.0.1");
        assert_eq!(parsed.profile.name, format!("ModV{expected_ver}_{proto}"));
        assert!(parsed.player_key.is_none());

        backend.stop();
        let _ = shutdown_tx.send(true);
    }

    for (ver, proto) in [(2i32, 759), (3i32, 760)] {
        let backend = WireCapturingBackend::start(WireBackendConfig {
            forwarding_mode: ForwardingMode::Modern,
            modern_request_version: Some(ver),
            modern_secret: MODERN_SECRET.to_vec(),
            reject_modern: false,
        })
        .await;
        let cfg = Arc::new(ArcSwap::from_pointee(ProxyConfig {
            forwarding: ForwardingConfig {
                mode: ForwardingMode::Modern,
                secret: modern_secret_str.to_string(),
                secret_file: None,
            },
            ..Default::default()
        }));
        let profile = mc_protocol::PlayerProfile {
            id: offline_player_uuid(&format!("VerifiedV{ver}")),
            name: format!("VerifiedV{ver}"),
            properties: Vec::new(),
        };
        let holder = (ver == 3).then_some(profile.id);
        let fwd_key = sample_key.to_forwarded_key(holder);
        let handshake = HandshakePacket {
            protocol_version: proto,
            server_address: "127.0.0.1".to_string(),
            server_port: backend.address.port(),
            next_state: NextState::Login,
        };
        let server = mc_proxy_core::router::BackendServer::new(
            "lobby".to_string(),
            backend.address.to_string(),
            false,
            None,
        );
        let stream = TcpStream::connect(backend.address)
            .await
            .expect("connect b");
        let mut backend_framed = Framed::new(stream, MinecraftCodec::new());
        mc_proxy_core::session::login::login_to_backend_stream_with_key(
            &cfg,
            &mut backend_framed,
            mc_proxy_core::session::login::BackendLoginParams {
                handshake: &handshake,
                profile: &profile,
                server: &server,
                client_addr: "127.0.0.1:45678".parse().expect("addr"),
                timeout_dur: Duration::from_secs(2),
                client_phase: mc_proxy_core::session::login::BackendLoginPhase::InitialLogin,
                is_switch: false,
                forge_token: None,
                client_framed: None,
            },
            Some(&fwd_key),
        )
        .await
        .expect("verified key forwarding");

        // Echo KeepAlive so WireCapturingBackend finishes recording the connection
        let cb_ka = PacketRegistry::clientbound_keepalive(proto);
        let sb_ka = PacketRegistry::serverbound_keepalive(proto);
        while let Ok(Some(Ok(pkt))) = timeout(Duration::from_secs(2), backend_framed.next()).await {
            if pkt.id() == cb_ka {
                backend_framed
                    .send(RawPacket::new(sb_ka, pkt.payload().clone()))
                    .await
                    .expect("echo ka");
                tokio::time::sleep(Duration::from_millis(40)).await;
                break;
            }
        }

        let captured = backend.captured.lock().await;
        assert_eq!(captured.len(), 1);
        assert!(captured[0].keepalive_echoed);
        let payload = captured[0].modern_payload.as_ref().expect("modern payload");
        let parsed = verify_modern_forwarding_data(MODERN_SECRET, payload).expect("hmac valid");
        let mut cursor = Bytes::copy_from_slice(&payload[32..]);
        let wire_ver = read_varint(&mut cursor).expect("wire version");
        assert_eq!(wire_ver, ver);
        assert_eq!(parsed.version, ver as u32);
        let got_key = parsed.player_key.expect("verified forwarded player key");
        assert_eq!(got_key.signature_holder, holder);

        backend.stop();
    }

    // 2. Modern wrong secret rejected cleanly by backend & client disconnected
    {
        let backend = WireCapturingBackend::start(WireBackendConfig {
            forwarding_mode: ForwardingMode::Modern,
            modern_request_version: Some(4),
            modern_secret: b"wrong-backend-secret-value".to_vec(),
            reject_modern: true,
        })
        .await;
        let (proxy_addr, _, shutdown_tx) = spawn_proxy(
            backend.address,
            false,
            false,
            None,
            ForwardingMode::Modern,
            modern_secret_str,
            -1,
        )
        .await;

        let ok = run_offline_login_and_play(proxy_addr, 765, "WrongSec", None)
            .await
            .unwrap_or(false);
        assert!(!ok, "mismatched forwarding.secret must fail login");
        let captured = backend.captured.lock().await;
        assert_eq!(captured.len(), 1);
        let payload = captured[0].modern_payload.as_ref().expect("payload sent");
        assert!(verify_modern_forwarding_data(b"wrong-backend-secret-value", payload).is_err());

        backend.stop();
        let _ = shutdown_tx.send(true);
    }

    // 3. BungeeGuard
    {
        let backend = WireCapturingBackend::start(WireBackendConfig {
            forwarding_mode: ForwardingMode::BungeeGuard,
            modern_request_version: None,
            modern_secret: Vec::new(),
            reject_modern: false,
        })
        .await;
        let (proxy_addr, _, shutdown_tx) = spawn_proxy(
            backend.address,
            false,
            false,
            None,
            ForwardingMode::BungeeGuard,
            BUNGEEGUARD_SECRET,
            -1,
        )
        .await;

        assert!(
            run_offline_login_and_play(proxy_addr, 765, "BgPlayer", None)
                .await
                .expect("bungeeguard flow")
        );

        let captured = backend.captured.lock().await;
        let parts: Vec<&str> = captured[0].handshake_address.split('\0').collect();
        assert_eq!(
            parts.len(),
            4,
            "BungeeGuard must encode 4 NUL-separated parts"
        );
        assert_eq!(parts[0], "fwd.thredox.test");
        assert_eq!(parts[1], "127.0.0.1");
        assert_eq!(
            parts[2],
            offline_player_uuid("BgPlayer").simple().to_string()
        );
        let props: Vec<serde_json::Value> =
            serde_json::from_str(parts[3]).expect("json properties");
        assert_eq!(props[0]["name"], "bungeeguard-token");
        assert_eq!(props[0]["value"], BUNGEEGUARD_SECRET);

        backend.stop();
        let _ = shutdown_tx.send(true);
    }

    // 4. Legacy (1.8.9 & 1.12.2)
    for proto in [47, 340] {
        let backend = WireCapturingBackend::start(WireBackendConfig {
            forwarding_mode: ForwardingMode::LegacyBungee,
            modern_request_version: None,
            modern_secret: Vec::new(),
            reject_modern: false,
        })
        .await;
        let (proxy_addr, _, shutdown_tx) = spawn_proxy(
            backend.address,
            false,
            false,
            None,
            ForwardingMode::LegacyBungee,
            "",
            -1,
        )
        .await;

        let name = format!("Leg{proto}");
        assert!(run_offline_login_and_play(proxy_addr, proto, &name, None)
            .await
            .expect("legacy flow"));

        let captured = backend.captured.lock().await;
        let parts: Vec<&str> = captured[0].handshake_address.split('\0').collect();
        assert_eq!(
            parts.len(),
            4,
            "Legacy BungeeCord encodes host\\0ip\\0uuid\\0properties_json"
        );
        assert_eq!(parts[0], "fwd.thredox.test");
        assert_eq!(parts[1], "127.0.0.1");
        assert_eq!(parts[2], offline_player_uuid(&name).simple().to_string());
        assert_eq!(parts[3], "[]");

        backend.stop();
        let _ = shutdown_tx.send(true);
    }

    // 5. None
    {
        let backend = WireCapturingBackend::start(WireBackendConfig {
            forwarding_mode: ForwardingMode::None,
            modern_request_version: None,
            modern_secret: Vec::new(),
            reject_modern: false,
        })
        .await;
        let (proxy_addr, _, shutdown_tx) = spawn_proxy(
            backend.address,
            false,
            false,
            None,
            ForwardingMode::None,
            "",
            -1,
        )
        .await;

        assert!(
            run_offline_login_and_play(proxy_addr, 777, "NoneUser", None)
                .await
                .expect("none flow")
        );
        let captured = backend.captured.lock().await;
        assert_eq!(captured[0].handshake_address, "fwd.thredox.test");
        assert!(!captured[0].handshake_address.contains('\0'));
        assert!(captured[0].modern_payload.is_none());

        backend.stop();
        let _ = shutdown_tx.send(true);
    }
}

#[tokio::test]
async fn test_initial_login_fallback_when_first_backend_rejects_protocol() {
    let rejecting = WireCapturingBackend::start(WireBackendConfig {
        forwarding_mode: ForwardingMode::Modern,
        modern_request_version: Some(1),
        modern_secret: b"mismatched-or-incompatible".to_vec(),
        reject_modern: true,
    })
    .await;
    let healthy = WireCapturingBackend::start(WireBackendConfig {
        forwarding_mode: ForwardingMode::Modern,
        modern_request_version: Some(1),
        modern_secret: MODERN_SECRET.to_vec(),
        reject_modern: false,
    })
    .await;

    let mut servers = HashMap::new();
    servers.insert(
        "only263".to_string(),
        ServerConfig::new(rejecting.address.to_string()),
    );
    servers.insert(
        "viabackend".to_string(),
        ServerConfig::new(healthy.address.to_string()),
    );

    let config = Arc::new(ArcSwap::from_pointee(ProxyConfig {
        bind_address: "127.0.0.1:0".to_string(),
        online_mode: false,
        compression: CompressionConfig {
            threshold: -1,
            level: 6,
        },
        forwarding: ForwardingConfig {
            mode: ForwardingMode::Modern,
            secret: std::str::from_utf8(MODERN_SECRET)
                .expect("utf8")
                .to_string(),
            secret_file: None,
        },
        servers,
        routing: RoutingConfig {
            try_servers: vec!["only263".to_string(), "viabackend".to_string()],
            fallback_enabled: true,
            ..Default::default()
        },
        security: SecurityConfig {
            max_connections_per_ip: 100,
            rate_limit_per_second: 100,
            rate_limit_burst: 200,
            login_ratelimit_ms: 0,
            handshake_timeout_secs: 5,
            login_timeout_secs: 5,
            connection_timeout_secs: 5,
            read_timeout_secs: 30,
            max_packet_size: 2 * 1024 * 1024,
            max_decompressed_size: 8 * 1024 * 1024,
        },
        ..Default::default()
    }));

    let router = Arc::new(Router::new(config.clone()));
    let registry = Arc::new(SessionRegistry::new());
    let listener =
        ProxyServer::create_listener("127.0.0.1:0".parse().expect("bind"), &config.load())
            .expect("listener");
    let proxy_addr = listener.local_addr().expect("addr");
    let proxy = ProxyServer::new_in_dir(
        config,
        router,
        registry,
        Arc::new(MojangClient::default()),
        std::env::temp_dir().join("thredox-test-sandbox"),
    )
    .expect("proxy");
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = proxy.run(listener, shutdown_rx).await;
    });

    assert!(
        run_offline_login_and_play(proxy_addr, 765, "FallbackOk", None)
            .await
            .expect("login fallback must reach healthy second candidate")
    );
    assert_eq!(rejecting.captured.lock().await.len(), 1);
    assert_eq!(healthy.captured.lock().await.len(), 1);
    assert!(healthy.captured.lock().await[0].keepalive_echoed);

    rejecting.stop();
    healthy.stop();
    let _ = shutdown_tx.send(true);
}

#[tokio::test]
async fn test_online_mode_1_19_and_1_19_2_chat_signed_encryption_response() {
    use mc_protocol::{EncryptionVerifyData, PlayerKey, RsaKeyManager};
    use rsa::pkcs8::DecodePublicKey;

    for (idx, proto) in [759, 760].iter().copied().enumerate() {
        let uuid = Uuid::new_v4();
        let username = format!("SignedAuth_{proto}");
        let mojang = CapturingMojangServer::start(uuid, &username, true).await;
        let backend = WireCapturingBackend::start(WireBackendConfig {
            forwarding_mode: ForwardingMode::Modern,
            modern_request_version: Some(1),
            modern_secret: MODERN_SECRET.to_vec(),
            reject_modern: false,
        })
        .await;
        let secret_str = std::str::from_utf8(MODERN_SECRET).expect("utf8");
        let (proxy_addr, _registry, shutdown_tx) = spawn_proxy(
            backend.address,
            true,
            false,
            Some(mojang.base_url.clone()),
            ForwardingMode::Modern,
            secret_str,
            256,
        )
        .await;

        let player_rsa = RsaKeyManager::generate().expect("player rsa");
        let future_expiry_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis() as i64
            + 300_000;

        // 1. Valid 1.19 / 1.19.2 chat-signed EncryptionResponse (has_verify_token = false)
        {
            let mut framed = Framed::new(
                DynamicStream::new(TcpStream::connect(proxy_addr).await.expect("conn")),
                MinecraftCodec::new(),
            );
            let hs = HandshakePacket {
                protocol_version: proto,
                server_address: "play.thredox.test".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Login,
            };
            framed
                .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
                .await
                .expect("hs");

            let ls = LoginStartPacket {
                username: username.clone(),
                player_uuid: (proto >= 760).then_some(uuid),
                player_key: Some(PlayerKey {
                    expiry_epoch_ms: future_expiry_ms,
                    public_key: player_rsa.public_key_der().to_vec(),
                    signature: vec![0xAB; 64],
                }),
            };
            framed
                .send(RawPacket::new(
                    LoginStartPacket::PACKET_ID,
                    ls.encode_for_protocol(proto),
                ))
                .await
                .expect("ls");

            let enc_req_raw = framed.next().await.expect("s").expect("req");
            let enc_req =
                EncryptionRequestPacket::decode_versioned(enc_req_raw.payload().clone(), proto)
                    .expect("dec req");
            let shared_secret = [(0x41 + idx as u8); 16];
            let salt: i64 = 0x1122_3344_5566_7788;
            let mut signed_payload = Vec::with_capacity(enc_req.verify_token.len() + 8);
            signed_payload.extend_from_slice(&enc_req.verify_token);
            signed_payload.extend_from_slice(&salt.to_be_bytes());
            let sig = player_rsa
                .sign_pkcs1v15_sha256(&signed_payload)
                .expect("sign");

            let server_pub = rsa::PublicKey::from_public_key_der(&enc_req.public_key).expect("pub");
            let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).expect("enc");
            let enc_resp = EncryptionResponsePacket::with_message_signature(enc_secret, salt, sig);
            assert!(matches!(
                enc_resp.verify_data,
                EncryptionVerifyData::MessageSignature { .. }
            ));

            framed
                .send(RawPacket::new(
                    EncryptionResponsePacket::PACKET_ID,
                    enc_resp.encode_for_protocol(proto),
                ))
                .await
                .expect("send resp");
            framed.get_mut().enable_encryption(&shared_secret);

            let mut saw_join = false;
            loop {
                let pkt = timeout(Duration::from_secs(3), framed.next())
                    .await
                    .expect("t")
                    .expect("s")
                    .expect("pkt");
                if pkt.id() == SetCompressionPacket::PACKET_ID {
                    let comp = SetCompressionPacket::decode(pkt.payload().clone()).expect("comp");
                    framed.codec_mut().set_compression(Some(comp.threshold));
                } else if pkt.id() == LoginSuccessPacket::PACKET_ID {
                    let succ = LoginSuccessPacket::decode_versioned(pkt.payload().clone(), proto)
                        .expect("succ");
                    assert_eq!(succ.username, username);
                } else if pkt.id() == PacketRegistry::clientbound_game_join(proto) {
                    saw_join = true;
                } else if pkt.id() == PacketRegistry::clientbound_keepalive(proto) {
                    assert!(saw_join);
                    framed
                        .send(RawPacket::new(
                            PacketRegistry::serverbound_keepalive(proto),
                            pkt.payload().clone(),
                        ))
                        .await
                        .expect("ka");
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
            assert_eq!(mojang.queries.lock().await.len(), 1);
            assert_eq!(backend.captured.lock().await.len(), 1);
        }

        // 2. Corrupted signature, expired player_key & missing player_key must be rejected without querying Mojang
        for (tag, send_key, expired, flip_sig) in [
            ("sig", true, false, true),
            ("exp", true, true, false),
            ("nok", false, false, false),
        ] {
            let mut framed = Framed::new(
                DynamicStream::new(TcpStream::connect(proxy_addr).await.expect("conn")),
                MinecraftCodec::new(),
            );
            let hs = HandshakePacket {
                protocol_version: proto,
                server_address: "play.thredox.test".to_string(),
                server_port: proxy_addr.port(),
                next_state: NextState::Login,
            };
            framed
                .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
                .await
                .expect("hs");

            let ls = LoginStartPacket {
                username: format!("B{proto}_{tag}"),
                player_uuid: (proto >= 760).then_some(uuid),
                player_key: send_key.then(|| PlayerKey {
                    expiry_epoch_ms: if expired { 1_000 } else { future_expiry_ms },
                    public_key: player_rsa.public_key_der().to_vec(),
                    signature: vec![0xAB; 64],
                }),
            };
            framed
                .send(RawPacket::new(
                    LoginStartPacket::PACKET_ID,
                    ls.encode_for_protocol(proto),
                ))
                .await
                .expect("ls");

            let enc_req_raw = framed.next().await.expect("s").expect("req");
            let enc_req =
                EncryptionRequestPacket::decode_versioned(enc_req_raw.payload().clone(), proto)
                    .expect("dec req");
            let shared_secret = [0x55u8; 16];
            let server_pub = rsa::PublicKey::from_public_key_der(&enc_req.public_key).expect("pub");
            let enc_secret = server_pub.pkcs1v15_encrypt(&shared_secret).expect("enc");
            let mut payload = enc_req.verify_token.clone();
            payload.extend_from_slice(&42i64.to_be_bytes());
            let mut sig = player_rsa.sign_pkcs1v15_sha256(&payload).expect("sign");
            if flip_sig {
                sig[0] ^= 0xFF;
            }
            let enc_resp = EncryptionResponsePacket::with_message_signature(enc_secret, 42, sig);
            framed
                .send(RawPacket::new(
                    EncryptionResponsePacket::PACKET_ID,
                    enc_resp.encode_for_protocol(proto),
                ))
                .await
                .expect("send bad");
            // Client enables AES-128/CFB8 immediately after sending EncryptionResponse.
            framed.get_mut().enable_encryption(&shared_secret);

            let reply = timeout(Duration::from_secs(2), framed.next())
                .await
                .expect("timeout waiting kick")
                .expect("stream")
                .expect("kick packet");
            assert_eq!(reply.id(), LOGIN_DISCONNECT_PACKET_ID, "failed case={tag}");
            let disc_pkt = mc_protocol::DisconnectPacket::decode(reply.payload().clone())
                .expect("decode encrypted login disconnect");
            let parsed_json: serde_json::Value =
                serde_json::from_str(&disc_pkt.reason_json).expect("valid JSON disconnect reason");
            assert!(
                parsed_json.get("text").is_some() || parsed_json.get("translate").is_some(),
                "Expected valid JSON component for case={tag}, got: {}",
                disc_pkt.reason_json
            );
            assert_eq!(mojang.queries.lock().await.len(), 1, "case={tag}");
        }

        backend.stop();
        mojang.stop();
        let _ = shutdown_tx.send(true);
    }
}
