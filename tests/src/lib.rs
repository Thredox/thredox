#![forbid(unsafe_code)]

use anyhow::{Context, Result};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use futures_util::{SinkExt, StreamExt};
use mc_protocol::forwarding::{
    verify_modern_forwarding_data, ForwardedPlayerData, MODERN_FORWARDING_CHANNEL,
};
use mc_protocol::{
    write_string, DisconnectPacket, HandshakePacket, LoginPluginRequestPacket,
    LoginPluginResponsePacket, LoginStartPacket, LoginSuccessPacket, MinecraftCodec, NextState,
    PacketRegistry, RawPacket, SetCompressionPacket,
};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Mutex};
use tokio::time::{timeout, Duration};
use tokio_util::codec::Framed;

/// High-performance Mock Minecraft Backend Server for testing proxy forwarding,
/// Modern Forwarding HMAC-SHA256 verification, and server switching.
pub struct MockBackendServer {
    pub name: String,
    pub address: SocketAddr,
    pub forwarding_secret: Vec<u8>,
    pub received_forwards: Arc<Mutex<Vec<ForwardedPlayerData>>>,
    pub running: Arc<AtomicBool>,
    shutdown_notify: Arc<tokio::sync::Notify>,
}

impl MockBackendServer {
    pub async fn start(name: impl Into<String>, secret: &[u8]) -> Self {
        Self::start_with_play_packets(name, secret, Vec::new()).await
    }

    pub async fn start_with_play_packets(
        name: impl Into<String>,
        secret: &[u8],
        initial_play_packets: Vec<RawPacket>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock backend");
        let address = listener.local_addr().expect("local addr");
        let forwarding_secret = secret.to_vec();
        let received_forwards = Arc::new(Mutex::new(Vec::new()));
        let running = Arc::new(AtomicBool::new(true));
        let shutdown_notify = Arc::new(tokio::sync::Notify::new());

        let forwards_clone = received_forwards.clone();
        let running_clone = running.clone();
        let secret_clone = forwarding_secret.clone();
        let shutdown_clone = shutdown_notify.clone();
        let packets_clone = initial_play_packets;
        let name_str: String = name.into();
        let name_for_task = name_str.clone();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    accept_res = listener.accept() => {
                        if let Ok((socket, _)) = accept_res {
                            let sec = secret_clone.clone();
                            let fws = forwards_clone.clone();
                            let pkts = packets_clone.clone();
                            let sname = name_for_task.clone();
                            tokio::spawn(async move {
                                let _res = Self::handle_connection(socket, &sec, fws, pkts, &sname).await;
                            });
                        }
                    }
                    _ = shutdown_clone.notified() => {
                        break;
                    }
                }
                if !running_clone.load(Ordering::Relaxed) {
                    break;
                }
            }
        });

        Self {
            name: name_str,
            address,
            forwarding_secret,
            received_forwards,
            running,
            shutdown_notify,
        }
    }

    async fn handle_connection(
        socket: TcpStream,
        secret: &[u8],
        forwards: Arc<Mutex<Vec<ForwardedPlayerData>>>,
        initial_packets: Vec<RawPacket>,
        server_name: &str,
    ) -> Result<(), mc_protocol::ProtocolError> {
        let mut framed = Framed::new(socket, MinecraftCodec::new());

        // 1. Read Handshake
        let hs_raw = framed
            .next()
            .await
            .ok_or(mc_protocol::ProtocolError::Incomplete)??;
        let _handshake = HandshakePacket::decode(hs_raw.payload().clone())?;

        // 2. Read LoginStart
        let ls_raw = framed
            .next()
            .await
            .ok_or(mc_protocol::ProtocolError::Incomplete)??;
        let login_start = LoginStartPacket::decode(ls_raw.payload().clone())?;

        // 3. Send Modern Forwarding LoginPluginRequest
        let mut req_data = BytesMut::new();
        // Modern forwarding request payload (supported versions)
        mc_protocol::write_varint(&mut req_data, 1);
        let plugin_req = LoginPluginRequestPacket {
            message_id: 1,
            channel: MODERN_FORWARDING_CHANNEL.to_string(),
            data: req_data.to_vec(),
        };
        framed
            .send(RawPacket::new(
                LoginPluginRequestPacket::PACKET_ID,
                plugin_req.encode(),
            ))
            .await?;

        // 4. Read Modern Forwarding LoginPluginResponse
        let resp_raw = framed
            .next()
            .await
            .ok_or(mc_protocol::ProtocolError::Incomplete)??;
        let plugin_resp = LoginPluginResponsePacket::decode(resp_raw.payload().clone())?;

        if plugin_resp.successful {
            let forwarded_data = verify_modern_forwarding_data(secret, &plugin_resp.data)?;
            forwards.lock().await.push(forwarded_data);
        }

        // 5. Send LoginSuccess
        let player_uuid = login_start.player_uuid.unwrap_or_else(uuid::Uuid::new_v4);
        let login_success = LoginSuccessPacket {
            uuid: player_uuid,
            username: login_start.username,
            properties: Vec::new(),
            strict_error_handling: true,
            session_id: Some(uuid::Uuid::new_v4()),
        };
        framed
            .send(RawPacket::new(
                LoginSuccessPacket::PACKET_ID,
                login_success.encode(),
            ))
            .await?;

        // 6. Read LoginAcknowledged (0x03)
        let _ = framed.next().await;

        if _handshake.protocol_version >= 764
            && (!initial_packets.is_empty() || server_name != "lobby")
        {
            let finish_id =
                PacketRegistry::clientbound_finish_configuration(_handshake.protocol_version);
            let _ = framed.send(RawPacket::new(finish_id, Bytes::new())).await;
            let _ = framed.next().await;

            let join_id = PacketRegistry::clientbound_game_join(_handshake.protocol_version);
            let mut join_buf = BytesMut::new();
            join_buf.put_i32(100);
            join_buf.put_u8(0);
            mc_protocol::write_varint(&mut join_buf, 1);
            mc_protocol::write_string(&mut join_buf, "minecraft:overworld");
            mc_protocol::write_varint(&mut join_buf, 20);
            mc_protocol::write_varint(&mut join_buf, 10);
            mc_protocol::write_varint(&mut join_buf, 10);
            join_buf.put_u8(0);
            join_buf.put_u8(1);
            join_buf.put_u8(0);
            join_buf.put_u8(0);
            join_buf.put_u8(0);
            mc_protocol::write_varint(&mut join_buf, 0);
            let _ = framed
                .send(RawPacket::new(join_id, join_buf.freeze()))
                .await;
        }

        // Send initial play packets (e.g. player_info_update)
        for pkt in initial_packets {
            framed.send(pkt).await?;
        }

        // 7. Echo / Bridge loop in Play stage
        while let Some(Ok(packet)) = framed.next().await {
            // Echo packets back to proxy/client or respond to commands
            if packet.id() == 0x05 || packet.id() == 0x04 {
                // Echo chat or keep connection alive
            }
        }

        Ok(())
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
        self.shutdown_notify.notify_waiters();
    }
}

/// Lightweight HTTP Mock Server for Mojang's `hasJoined` session server.
pub struct MockMojangServer {
    pub base_url: String,
    pub running: Arc<AtomicBool>,
}

impl MockMojangServer {
    pub async fn start(valid_uuid: uuid::Uuid, valid_username: impl Into<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock mojang");
        let address = listener.local_addr().expect("local addr");
        let base_url = format!("http://{}", address);
        let running = Arc::new(AtomicBool::new(true));

        let username = valid_username.into();
        let running_clone = running.clone();

        tokio::spawn(async move {
            while running_clone.load(Ordering::Relaxed) {
                if let Ok((mut stream, _)) = listener.accept().await {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = [0u8; 1024];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req_str = String::from_utf8_lossy(&buf[..n]);

                    let response = if req_str.contains("username=") {
                        let json = serde_json::json!({
                            "id": valid_uuid,
                            "name": username,
                            "properties": [
                                {
                                    "name": "textures",
                                    "value": "mock_texture_data",
                                    "signature": "mock_signature"
                                }
                            ]
                        })
                        .to_string();

                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            json.len(),
                            json
                        )
                    } else {
                        "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".to_string()
                    };

                    let _ = stream.write_all(response.as_bytes()).await;
                }
            }
        });

        Self { base_url, running }
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

/// Headless Minecraft Protocol Bot that supports any version (1.7.2 - 26.3).
#[allow(clippy::type_complexity)]
pub struct HeadlessBot {
    pub protocol_version: i32,
    pub username: String,
    framed_tx: mpsc::Sender<RawPacket>,
    chat_rx: mpsc::Receiver<String>,
    alive: Arc<AtomicBool>,
    pub player_list: Arc<Mutex<std::collections::HashSet<uuid::Uuid>>>,
    pub received_removes: Arc<Mutex<Vec<(i32, Vec<uuid::Uuid>)>>>,
    pub received_updates: Arc<Mutex<Vec<(i32, Vec<uuid::Uuid>)>>>,
    pub received_packets: Arc<Mutex<Vec<RawPacket>>>,
}

impl HeadlessBot {
    pub async fn connect(
        target: SocketAddr,
        protocol_version: i32,
        username: &str,
    ) -> Result<Self> {
        let stream = timeout(Duration::from_secs(5), TcpStream::connect(target))
            .await
            .context("Connection timed out")?
            .context("Failed connecting to target")?;
        let _ = stream.set_nodelay(true);

        let mut framed = Framed::new(stream, MinecraftCodec::new());

        // 1. Handshake
        let hs = HandshakePacket {
            protocol_version,
            server_address: "127.0.0.1".to_string(),
            server_port: target.port(),
            next_state: NextState::Login,
        };
        framed
            .send(RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()))
            .await?;

        // 2. LoginStart
        let ls = LoginStartPacket {
            username: username.to_string(),
            player_uuid: None,
            player_key: None,
        };
        framed
            .send(RawPacket::new(LoginStartPacket::PACKET_ID, ls.encode()))
            .await?;

        // 3. Await LoginSuccess (with optional SetCompression) and finish Play handshake
        Self::complete_login_from_framed(framed, protocol_version, username).await
    }

    /// Drives the LoginSuccess -> Configuration -> Play loop for any authenticated stream
    /// (plaintext or AES-128/CFB8 encrypted `DynamicStream`).
    pub async fn complete_login_from_framed<S>(
        mut framed: Framed<S, MinecraftCodec>,
        protocol_version: i32,
        username: &str,
    ) -> Result<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        loop {
            let pkt = timeout(Duration::from_secs(10), framed.next())
                .await
                .context("Timeout waiting for LoginSuccess")?
                .ok_or_else(|| anyhow::anyhow!("Connection closed during login"))??;

            if pkt.id() == SetCompressionPacket::PACKET_ID {
                let comp = SetCompressionPacket::decode(pkt.payload().clone())?;
                framed.codec_mut().set_compression(Some(comp.threshold));
                continue;
            }

            if pkt.id() == LoginSuccessPacket::PACKET_ID {
                break;
            }
            if pkt.id() == 0x00 {
                let disconnect = DisconnectPacket::decode(pkt.payload().clone())?;
                anyhow::bail!("Login disconnected by server: {}", disconnect.reason_json);
            }
        }

        // 4. If modern (protocol >= 764), send LoginAcknowledged and complete Configuration
        if protocol_version >= 764 {
            framed.send(RawPacket::new(0x03, Bytes::new())).await?;

            let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(protocol_version);
            let finish_ack_id =
                PacketRegistry::serverbound_finish_configuration_ack(protocol_version);
            let mut sent_known_packs = false;

            loop {
                let pkt = timeout(Duration::from_secs(10), framed.next())
                    .await
                    .context("Timeout during configuration phase")?
                    .ok_or_else(|| anyhow::anyhow!("Connection closed during configuration"))??;

                // KnownPacks in Configuration (0x0E in 1.20.5-1.21.x, 0x0F in 26.3)
                if (protocol_version >= 766 && pkt.id() == 0x0E && protocol_version < 777)
                    || (protocol_version >= 777 && pkt.id() == 0x0F)
                {
                    if !sent_known_packs {
                        sent_known_packs = true;
                        let mut kp = bytes::BytesMut::new();
                        mc_protocol::varint::write_varint(&mut kp, 0); // 0 known packs
                        let _ = framed.send(RawPacket::new(0x07, kp.freeze())).await;
                    }
                    continue;
                }

                if pkt.id() == finish_cfg_id {
                    // Send FinishConfigurationAcknowledged
                    framed
                        .send(RawPacket::new(finish_ack_id, Bytes::new()))
                        .await?;
                    break;
                }
            }
        }

        // 5. In Play state: start background duplex task
        let (out_tx, mut out_rx) = mpsc::channel::<RawPacket>(128);
        let (chat_tx, chat_rx) = mpsc::channel::<String>(256);
        let alive = Arc::new(AtomicBool::new(true));
        let alive_clone = alive.clone();
        let bot_name = username.to_string();

        let player_list = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let player_list_clone = player_list.clone();
        let received_removes = Arc::new(Mutex::new(Vec::new()));
        let received_removes_clone = received_removes.clone();
        let received_updates = Arc::new(Mutex::new(Vec::new()));
        let received_updates_clone = received_updates.clone();
        let received_packets = Arc::new(Mutex::new(Vec::new()));
        let received_packets_clone = received_packets.clone();

        let remove_id = if protocol_version >= 761 {
            PacketRegistry::clientbound_player_remove(protocol_version)
        } else {
            -1
        };

        let update_id = if protocol_version >= 761 {
            PacketRegistry::clientbound_player_info_update(protocol_version)
        } else {
            -1
        };

        tokio::spawn(async move {
            let system_chat_id = PacketRegistry::clientbound_system_chat(protocol_version);
            let cb_keepalive = PacketRegistry::clientbound_keepalive(protocol_version);
            let sb_keepalive = PacketRegistry::serverbound_keepalive(protocol_version);

            while alive_clone.load(Ordering::Relaxed) {
                tokio::select! {
                    outgoing = out_rx.recv() => {
                        if let Some(pkt) = outgoing {
                            if framed.send(pkt).await.is_err() {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    incoming = framed.next() => {
                        match incoming {
                            Some(Ok(pkt)) => {
                                received_packets_clone.lock().await.push(pkt.clone());

                                // 1. System Chat message
                                if pkt.id() == system_chat_id {
                                    let msg = String::from_utf8_lossy(pkt.payload()).to_string();
                                    let _ = chat_tx.try_send(msg);
                                }

                                // 2. KeepAlive packet: reply with exact serverbound KeepAlive packet ID
                                if pkt.id() == cb_keepalive {
                                    let _ = framed.send(RawPacket::new(sb_keepalive, pkt.payload().clone())).await;
                                }

                                // 3. StartConfiguration in Play stage: reply with AcknowledgeConfiguration
                                if let Some(start_cfg_id) = PacketRegistry::clientbound_start_configuration(protocol_version) {
                                    if pkt.id() == start_cfg_id {
                                        if let Some(conf_ack_id) = PacketRegistry::serverbound_configuration_acknowledged(protocol_version) {
                                            let _ = framed.send(RawPacket::new(conf_ack_id, Bytes::new())).await;
                                        }
                                    }
                                }

                                // 4. KnownPacks in Configuration stage during switch: reply with 0 known packs
                                if (protocol_version >= 766 && pkt.id() == 0x0E && protocol_version < 777)
                                    || (protocol_version >= 777 && pkt.id() == 0x0F)
                                {
                                    let mut kp = bytes::BytesMut::new();
                                    mc_protocol::varint::write_varint(&mut kp, 0);
                                    let _ = framed.send(RawPacket::new(0x07, kp.freeze())).await;
                                }

                                // 5. FinishConfiguration: reply with FinishConfigurationAcknowledged
                                let finish_id = PacketRegistry::clientbound_finish_configuration(protocol_version);
                                if pkt.id() == finish_id {
                                    let finish_ack_id = PacketRegistry::serverbound_finish_configuration_ack(protocol_version);
                                    let _ = framed.send(RawPacket::new(finish_ack_id, Bytes::new())).await;
                                }

                                // 6. PlayerInfoRemove packet
                                if pkt.id() == remove_id {
                                    let payload = pkt.payload();
                                    let mut slice = &payload[..];
                                    if let Ok(count) = mc_protocol::read_varint(&mut slice) {
                                        let mut uuids = Vec::new();
                                        for _ in 0..count {
                                            if let Ok(u) = mc_protocol::read_uuid(&mut slice) {
                                                uuids.push(u);
                                                player_list_clone.lock().await.remove(&u);
                                            }
                                        }
                                        received_removes_clone.lock().await.push((pkt.id(), uuids));
                                    }
                                }

                                // 4. PlayerInfoUpdate packet
                                if pkt.id() == update_id {
                                    let payload = pkt.payload();
                                    let mut slice = &payload[..];
                                    if slice.remaining() >= 1 {
                                        let _action = slice.get_u8();
                                        if let Ok(count) = mc_protocol::read_varint(&mut slice) {
                                            let mut uuids = Vec::new();
                                            for _ in 0..count {
                                                if let Ok(u) = mc_protocol::read_uuid(&mut slice) {
                                                    uuids.push(u);
                                                    player_list_clone.lock().await.insert(u);
                                                }
                                            }
                                            received_updates_clone.lock().await.push((pkt.id(), uuids));
                                        }
                                    }
                                }
                            }
                            Some(Err(e)) => {
                                eprintln!("[HeadlessBot {} error]: {:?}", bot_name, e);
                                break;
                            }
                            None => {
                                eprintln!("[HeadlessBot {} closed]", bot_name);
                                break;
                            }
                        }
                    }
                }
            }
            alive_clone.store(false, Ordering::Relaxed);
        });

        Ok(Self {
            protocol_version,
            username: username.to_string(),
            framed_tx: out_tx,
            chat_rx,
            alive,
            player_list,
            received_removes,
            received_updates,
            received_packets,
        })
    }

    pub async fn send_command(&self, cmd: &str) -> Result<()> {
        let mut buf = bytes::BytesMut::new();
        write_string(&mut buf, cmd);

        let pkt_id = if self.protocol_version >= 775 {
            0x07 // 26.1 - 26.3 UnsignedPlayerCommandPacket
        } else if self.protocol_version >= 764 {
            0x04 // 1.20.2 - 1.20.4 ChatCommandPacket
        } else {
            0x01 // 1.7.2 - 1.18.2 Chat Packet
        };

        self.framed_tx
            .send(RawPacket::new(pkt_id, buf.freeze()))
            .await?;
        Ok(())
    }

    pub async fn wait_for_chat(&mut self, max_wait: Duration) -> Option<String> {
        timeout(max_wait, self.chat_rx.recv()).await.ok().flatten()
    }

    pub fn drain_chat(&mut self) {
        while self.chat_rx.try_recv().is_ok() {}
    }

    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub fn disconnect(&self) {
        self.alive.store(false, Ordering::Relaxed);
    }

    pub async fn player_count(&self) -> usize {
        self.player_list.lock().await.len()
    }

    pub async fn get_player_list(&self) -> std::collections::HashSet<uuid::Uuid> {
        self.player_list.lock().await.clone()
    }

    pub async fn get_received_removes(&self) -> Vec<(i32, Vec<uuid::Uuid>)> {
        self.received_removes.lock().await.clone()
    }

    pub async fn get_received_packets(&self) -> Vec<RawPacket> {
        self.received_packets.lock().await.clone()
    }
}

/// Helper function to construct a mock PlayerInfoUpdate packet for 1.20.4 (0x3C) or 26.3 (0x46).
pub fn create_mock_player_info_update(
    uuid: &uuid::Uuid,
    username: &str,
    protocol: i32,
) -> RawPacket {
    let pkt_id = PacketRegistry::clientbound_player_info_update(protocol);
    let mut buf = BytesMut::new();
    buf.put_u8(0x01); // Action bitmask: ADD_PLAYER
    mc_protocol::write_varint(&mut buf, 1); // 1 player
    mc_protocol::write_uuid(&mut buf, *uuid);
    mc_protocol::write_string(&mut buf, username);
    mc_protocol::write_varint(&mut buf, 0); // 0 properties
    RawPacket::new(pkt_id, buf.freeze())
}
