mod templates;

use crate::metrics::MockBackendStats;
use anyhow::{Context, Result};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use mc_protocol::forwarding::{verify_modern_forwarding_data, MODERN_FORWARDING_CHANNEL};
use mc_protocol::{
    HandshakePacket, LoginPluginRequestPacket, LoginPluginResponsePacket, LoginStartPacket,
    LoginSuccessPacket, MinecraftCodec, NextState, PingPacket, RawPacket, SetCompressionPacket,
    StatusResponsePacket,
};
use socket2::{Domain, Socket, Type};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
pub use templates::{
    build_move_pos_payload_765, CB_FINISH_CONFIG_765, CB_JOIN_GAME_765, CB_KEEPALIVE_765,
    SB_FINISH_CONFIG_ACK_765, SB_KEEPALIVE_765, SB_MOVE_POS_765,
};
use templates::{MockTemplates, CB_CHUNK_DATA_765, CB_REGISTRY_DATA_765};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::time::{interval, timeout};
use tokio_util::codec::Framed;

pub struct MockBackendConfig {
    pub bind_addr: SocketAddr,
    pub control_addr: SocketAddr,
    pub forwarding_secret: Vec<u8>,
    pub compression_threshold: i32,
    pub chunk_interval_ms: u64,
    pub keepalive_interval_ms: u64,
}

#[derive(Default)]
pub struct SharedBackendCounters {
    pub total_accepted: AtomicU64,
    pub bot_connections_leaked: AtomicU64,
    pub legit_connections: AtomicU64,
    pub play_load_connections: AtomicU64,
    pub forwarding_verified: AtomicU64,
    pub forwarding_failed: AtomicU64,
    pub packets_in: AtomicU64,
    pub packets_out: AtomicU64,
    pub bytes_in: AtomicU64,
    pub bytes_out: AtomicU64,
    pub keepalive_rtts_us: Mutex<Vec<u64>>,
    pub legit_keepalive_rtts_us: Mutex<Vec<u64>>,
}

impl SharedBackendCounters {
    pub fn reset(&self) {
        self.total_accepted.store(0, Ordering::Relaxed);
        self.bot_connections_leaked.store(0, Ordering::Relaxed);
        self.legit_connections.store(0, Ordering::Relaxed);
        self.play_load_connections.store(0, Ordering::Relaxed);
        self.forwarding_verified.store(0, Ordering::Relaxed);
        self.forwarding_failed.store(0, Ordering::Relaxed);
        self.packets_in.store(0, Ordering::Relaxed);
        self.packets_out.store(0, Ordering::Relaxed);
        self.bytes_in.store(0, Ordering::Relaxed);
        self.bytes_out.store(0, Ordering::Relaxed);
        if let Ok(mut g) = self.keepalive_rtts_us.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.legit_keepalive_rtts_us.lock() {
            g.clear();
        }
    }

    pub fn snapshot(&self) -> MockBackendStats {
        let ka = self
            .keepalive_rtts_us
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let legit_ka = self
            .legit_keepalive_rtts_us
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        MockBackendStats {
            total_accepted: self.total_accepted.load(Ordering::Relaxed),
            bot_connections_leaked: self.bot_connections_leaked.load(Ordering::Relaxed),
            legit_connections: self.legit_connections.load(Ordering::Relaxed),
            play_load_connections: self.play_load_connections.load(Ordering::Relaxed),
            forwarding_verified: self.forwarding_verified.load(Ordering::Relaxed),
            forwarding_failed: self.forwarding_failed.load(Ordering::Relaxed),
            packets_in: self.packets_in.load(Ordering::Relaxed),
            packets_out: self.packets_out.load(Ordering::Relaxed),
            bytes_in: self.bytes_in.load(Ordering::Relaxed),
            bytes_out: self.bytes_out.load(Ordering::Relaxed),
            keepalive_rtts_us: ka,
            legit_keepalive_rtts_us: legit_ka,
        }
    }
}

pub struct MockBackendHandle {
    pub bind_addr: SocketAddr,
    pub control_addr: SocketAddr,
    running: Arc<AtomicBool>,
    shutdown: Arc<Notify>,
}

impl MockBackendHandle {
    pub fn stop(&self) {
        self.running.store(false, Ordering::Release);
        self.shutdown.notify_waiters();
    }
}

pub async fn start_mock_backend(cfg: MockBackendConfig) -> Result<MockBackendHandle> {
    let domain = match cfg.bind_addr {
        SocketAddr::V4(_) => Domain::IPV4,
        SocketAddr::V6(_) => Domain::IPV6,
    };
    let sock = Socket::new(domain, Type::STREAM, None)?;
    sock.set_reuse_address(true)?;
    sock.set_nonblocking(true)?;
    sock.set_tcp_nodelay(true)?;
    sock.bind(&cfg.bind_addr.into())
        .with_context(|| format!("failed binding mock backend game port {}", cfg.bind_addr))?;
    sock.listen(4096)?;
    let std_listener: std::net::TcpListener = sock.into();
    let game_listener = TcpListener::from_std(std_listener)?;
    let control_listener = TcpListener::bind(cfg.control_addr)
        .await
        .with_context(|| format!("failed binding mock control port {}", cfg.control_addr))?;

    let actual_bind = game_listener.local_addr()?;
    let actual_control = control_listener.local_addr()?;

    let counters = Arc::new(SharedBackendCounters::default());
    let templates = Arc::new(MockTemplates::build(cfg.compression_threshold)?);
    let secret = Arc::new(cfg.forwarding_secret);
    let running = Arc::new(AtomicBool::new(true));
    let shutdown = Arc::new(Notify::new());
    let conn_seq = Arc::new(AtomicU64::new(1));

    {
        let counters_c = counters.clone();
        let running_c = running.clone();
        let shutdown_c = shutdown.clone();
        tokio::spawn(async move {
            while running_c.load(Ordering::Acquire) {
                tokio::select! {
                    res = control_listener.accept() => {
                        if let Ok((stream, _)) = res {
                            let _ = stream.set_nodelay(true);
                            let c = counters_c.clone();
                            tokio::spawn(async move {
                                let _ = handle_control_client(stream, c).await;
                            });
                        }
                    }
                    _ = shutdown_c.notified() => {
                        break;
                    }
                }
            }
        });
    }

    {
        let counters_g = counters.clone();
        let running_g = running.clone();
        let shutdown_g = shutdown.clone();
        let chunk_interval_ms = cfg.chunk_interval_ms.max(1);
        let ka_interval_ms = cfg.keepalive_interval_ms.max(10);
        let threshold = cfg.compression_threshold;

        tokio::spawn(async move {
            while running_g.load(Ordering::Acquire) {
                tokio::select! {
                    res = game_listener.accept() => {
                        if let Ok((stream, _)) = res {
                            let _ = stream.set_nodelay(true);
                            let cid = conn_seq.fetch_add(1, Ordering::Relaxed);
                            let c = counters_g.clone();
                            let t = templates.clone();
                            let s = secret.clone();
                            tokio::spawn(async move {
                                let _ = handle_game_connection(
                                    stream,
                                    cid,
                                    threshold,
                                    chunk_interval_ms,
                                    ka_interval_ms,
                                    &s,
                                    &t,
                                    &c,
                                )
                                .await;
                            });
                        }
                    }
                    _ = shutdown_g.notified() => {
                        break;
                    }
                }
            }
        });
    }

    Ok(MockBackendHandle {
        bind_addr: actual_bind,
        control_addr: actual_control,
        running,
        shutdown,
    })
}

async fn handle_control_client(
    stream: TcpStream,
    counters: Arc<SharedBackendCounters>,
) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        match line.trim() {
            "RESET" => {
                counters.reset();
                write_half.write_all(b"OK\n").await?;
                write_half.flush().await?;
            }
            "STATS" => {
                let stats = counters.snapshot();
                let mut json = serde_json::to_string(&stats)?;
                json.push('\n');
                write_half.write_all(json.as_bytes()).await?;
                write_half.flush().await?;
            }
            "PING" => {
                write_half.write_all(b"PONG\n").await?;
                write_half.flush().await?;
            }
            _ => {
                write_half.write_all(b"ERR\n").await?;
                write_half.flush().await?;
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn handle_game_connection(
    stream: TcpStream,
    conn_id: u64,
    compression_threshold: i32,
    chunk_interval_ms: u64,
    ka_interval_ms: u64,
    secret: &[u8],
    templates: &MockTemplates,
    counters: &SharedBackendCounters,
) -> Result<()> {
    let mut framed = Framed::new(stream, MinecraftCodec::new());

    // Ignore immediate TCP closes from health-check probes.
    let hs_pkt = match timeout(Duration::from_secs(5), framed.next()).await {
        Ok(Some(Ok(p))) => p,
        _ => return Ok(()),
    };
    let handshake = HandshakePacket::decode(hs_pkt.payload().clone())?;

    if handshake.next_state == NextState::Status {
        if let Ok(Some(Ok(req))) = timeout(Duration::from_secs(3), framed.next()).await {
            if req.id() == 0x00 {
                let json = serde_json::json!({
                    "version": { "name": "MockBackend 1.20.4", "protocol": handshake.protocol_version },
                    "players": { "max": 5000, "online": 0, "sample": [] },
                    "description": { "text": "MockBackend" }
                })
                .to_string();
                let resp = StatusResponsePacket {
                    json_response: json,
                };
                let _ = framed
                    .send(RawPacket::new(
                        StatusResponsePacket::PACKET_ID,
                        resp.encode(),
                    ))
                    .await;
            }
            if let Ok(Some(Ok(ping_raw))) = timeout(Duration::from_secs(3), framed.next()).await {
                if ping_raw.id() == PingPacket::PACKET_ID {
                    if let Ok(ping) = PingPacket::decode(ping_raw.payload().clone()) {
                        let _ = framed
                            .send(RawPacket::new(PingPacket::PACKET_ID, ping.encode()))
                            .await;
                    }
                }
            }
        }
        return Ok(());
    }

    let ls_pkt = match timeout(Duration::from_secs(5), framed.next()).await {
        Ok(Some(Ok(p))) => p,
        _ => return Ok(()),
    };
    let login_start =
        LoginStartPacket::decode_versioned(ls_pkt.payload().clone(), handshake.protocol_version)?;
    let username = login_start.username.clone();
    let is_legit = username.starts_with("Legit_");
    let is_play_load = username.starts_with("PlayLoad_");
    let is_flood_bot = username.starts_with("FloodBot_");

    counters.total_accepted.fetch_add(1, Ordering::Relaxed);
    if is_legit {
        counters.legit_connections.fetch_add(1, Ordering::Relaxed);
    } else if is_play_load {
        counters
            .play_load_connections
            .fetch_add(1, Ordering::Relaxed);
    } else if is_flood_bot {
        counters
            .bot_connections_leaked
            .fetch_add(1, Ordering::Relaxed);
    }

    let plugin_req = LoginPluginRequestPacket {
        message_id: 1,
        channel: MODERN_FORWARDING_CHANNEL.to_string(),
        data: vec![1u8],
    };
    framed
        .send(RawPacket::new(
            LoginPluginRequestPacket::PACKET_ID,
            plugin_req.encode(),
        ))
        .await?;

    let plugin_resp_raw = match timeout(Duration::from_secs(5), framed.next()).await {
        Ok(Some(Ok(p))) => p,
        _ => return Ok(()),
    };
    let plugin_resp = LoginPluginResponsePacket::decode(plugin_resp_raw.payload().clone())?;
    if !plugin_resp.successful {
        counters.forwarding_failed.fetch_add(1, Ordering::Relaxed);
        return Ok(());
    }
    let forwarded = match verify_modern_forwarding_data(secret, &plugin_resp.data) {
        Ok(f) => {
            counters.forwarding_verified.fetch_add(1, Ordering::Relaxed);
            f
        }
        Err(_) => {
            counters.forwarding_failed.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
    };

    if compression_threshold >= 0 && handshake.protocol_version >= 47 {
        let comp = SetCompressionPacket {
            threshold: compression_threshold,
        };
        framed
            .send(RawPacket::new(
                SetCompressionPacket::PACKET_ID,
                comp.encode(),
            ))
            .await?;
        framed
            .codec_mut()
            .set_compression(Some(compression_threshold));
    }

    let login_success = LoginSuccessPacket {
        uuid: forwarded.profile.id,
        username: forwarded.profile.name,
        properties: Vec::new(),
        strict_error_handling: true,
        session_id: None,
    };
    framed
        .send(RawPacket::new(
            LoginSuccessPacket::PACKET_ID,
            login_success.encode_for_protocol(handshake.protocol_version),
        ))
        .await?;

    if handshake.protocol_version >= 764 {
        match timeout(Duration::from_secs(5), framed.next()).await {
            Ok(Some(Ok(p))) if p.id() == 0x03 => {}
            _ => return Ok(()),
        }

        framed
            .send(RawPacket::new(
                CB_REGISTRY_DATA_765,
                templates.registry_data_payload.clone(),
            ))
            .await?;
        framed
            .send(RawPacket::new(CB_FINISH_CONFIG_765, Bytes::new()))
            .await?;

        let cfg_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let rem = cfg_deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Ok(());
            }
            match timeout(rem, framed.next()).await {
                Ok(Some(Ok(pkt))) => {
                    if pkt.id() == SB_FINISH_CONFIG_ACK_765 {
                        break;
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    framed
        .send(RawPacket::new(
            CB_JOIN_GAME_765,
            templates.join_game_payload.clone(),
        ))
        .await?;

    let mut pending_ka: HashMap<i64, Instant> = HashMap::new();
    let mut ka_seq: u32 = 1;
    let mut chunk_idx: usize = (conn_id as usize) % templates.chunk_wire_frames.len();
    let mut stream_active = false;

    let mut chunk_ticker = interval(Duration::from_millis(chunk_interval_ms));
    chunk_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let ka_period = if is_play_load || is_legit {
        Duration::from_millis(ka_interval_ms)
    } else {
        Duration::from_secs(5)
    };
    let mut ka_ticker = interval(ka_period);
    ka_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            incoming = framed.next() => {
                match incoming {
                    Some(Ok(pkt)) => {
                        let plen = pkt.wire_len() as u64;
                        counters.packets_in.fetch_add(1, Ordering::Relaxed);
                        counters.bytes_in.fetch_add(plen, Ordering::Relaxed);

                        if is_play_load && !stream_active && pkt.id() == SB_MOVE_POS_765 {
                            stream_active = true;
                        }

                        if pkt.id() == SB_KEEPALIVE_765 && pkt.payload().len() >= 8 {
                            let p = pkt.payload();
                            let ka_id = i64::from_be_bytes([
                                p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7],
                            ]);
                            if let Some(sent_at) = pending_ka.remove(&ka_id) {
                                let rtt_us = sent_at.elapsed().as_micros() as u64;
                                if let Ok(mut guard) = counters.keepalive_rtts_us.lock() {
                                    guard.push(rtt_us);
                                }
                                if is_legit {
                                    if let Ok(mut guard) = counters.legit_keepalive_rtts_us.lock() {
                                        guard.push(rtt_us);
                                    }
                                }
                            }
                        }
                    }
                    _ => break,
                }
            }
            _ = chunk_ticker.tick(), if is_play_load && stream_active => {
                let pkt = if compression_threshold >= 0 {
                    let frame = &templates.chunk_wire_frames[chunk_idx];
                    counters.packets_out.fetch_add(1, Ordering::Relaxed);
                    counters.bytes_out.fetch_add(frame.len() as u64, Ordering::Relaxed);
                    RawPacket::passthrough(
                        CB_CHUNK_DATA_765,
                        frame.len(),
                        templates.chunk_uncompressed_len,
                        frame.clone(),
                    )
                } else {
                    let payload = &templates.chunk_payloads[chunk_idx];
                    counters.packets_out.fetch_add(1, Ordering::Relaxed);
                    counters.bytes_out.fetch_add(payload.len() as u64, Ordering::Relaxed);
                    RawPacket::new(CB_CHUNK_DATA_765, payload.clone())
                };
                chunk_idx = (chunk_idx + 1) % templates.chunk_wire_frames.len();
                if framed.send(pkt).await.is_err() {
                    break;
                }
            }
            _ = ka_ticker.tick(), if is_legit || !is_play_load || stream_active => {
                let ka_id = (((conn_id & 0x7FFF_FFFF) as i64) << 32) | i64::from(ka_seq);
                ka_seq = ka_seq.wrapping_add(1);
                pending_ka.insert(ka_id, Instant::now());
                if pending_ka.len() > 256 {
                    pending_ka.clear();
                }
                let ka_bytes = Bytes::copy_from_slice(&ka_id.to_be_bytes());
                counters.packets_out.fetch_add(1, Ordering::Relaxed);
                counters.bytes_out.fetch_add(8, Ordering::Relaxed);
                if framed.send(RawPacket::new(CB_KEEPALIVE_765, ka_bytes)).await.is_err() {
                    break;
                }
            }
        }
    }

    Ok(())
}

pub async fn send_control_command(addr: SocketAddr, cmd: &str) -> Result<String> {
    let mut stream = timeout(Duration::from_secs(3), TcpStream::connect(addr))
        .await
        .context("mock control connect timed out")?
        .context("mock control connect failed")?;
    let _ = stream.set_nodelay(true);
    let mut line = cmd.trim().to_string();
    line.push('\n');
    stream.write_all(line.as_bytes()).await?;
    stream.flush().await?;

    let mut reader = BufReader::new(stream);
    let mut resp = String::new();
    timeout(Duration::from_secs(5), reader.read_line(&mut resp))
        .await
        .context("mock control response timed out")??;
    Ok(resp)
}

pub async fn fetch_mock_stats(addr: SocketAddr) -> Result<MockBackendStats> {
    let resp = send_control_command(addr, "STATS").await?;
    let stats: MockBackendStats =
        serde_json::from_str(resp.trim()).context("invalid JSON from mock control STATS")?;
    Ok(stats)
}
