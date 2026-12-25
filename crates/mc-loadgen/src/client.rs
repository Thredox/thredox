use crate::mock_backend::{
    build_move_pos_payload_765, CB_FINISH_CONFIG_765, CB_JOIN_GAME_765, CB_KEEPALIVE_765,
    SB_FINISH_CONFIG_ACK_765, SB_KEEPALIVE_765, SB_MOVE_POS_765,
};
use anyhow::{Context, Result};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use mc_protocol::{
    offline_player_uuid, HandshakePacket, LoginStartPacket, LoginSuccessPacket, MinecraftCodec,
    NextState, PingPacket, RawPacket, SetCompressionPacket, StatusResponsePacket,
};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::{TcpSocket, TcpStream};
use tokio::sync::Notify;
use tokio::time::{interval, timeout};
use tokio_util::codec::Framed;

#[derive(Default)]
pub struct ClientTrafficCounters {
    pub packets_sent: AtomicU64,
    pub packets_recv: AtomicU64,
    pub bytes_sent: AtomicU64,
    pub bytes_recv: AtomicU64,
    pub wire_bytes_sent: AtomicU64,
    pub wire_bytes_recv: AtomicU64,
}

impl ClientTrafficCounters {
    pub fn record_sent(&self, payload_len: usize) {
        self.packets_sent.fetch_add(1, Ordering::Relaxed);
        self.bytes_sent
            .fetch_add(payload_len as u64, Ordering::Relaxed);
        self.wire_bytes_sent
            .fetch_add((payload_len + 3) as u64, Ordering::Relaxed);
    }

    pub fn record_recv(&self, pkt: &RawPacket) {
        self.packets_recv.fetch_add(1, Ordering::Relaxed);
        let payload_len = pkt.metric_byte_len() as u64;
        let wire_len = pkt.wire_len() as u64;
        self.bytes_recv.fetch_add(payload_len, Ordering::Relaxed);
        self.wire_bytes_recv.fetch_add(wire_len, Ordering::Relaxed);
    }

    pub fn reset(&self) {
        self.packets_sent.store(0, Ordering::Relaxed);
        self.packets_recv.store(0, Ordering::Relaxed);
        self.bytes_sent.store(0, Ordering::Relaxed);
        self.bytes_recv.store(0, Ordering::Relaxed);
        self.wire_bytes_sent.store(0, Ordering::Relaxed);
        self.wire_bytes_recv.store(0, Ordering::Relaxed);
    }
}

pub async fn connect_tcp(
    target: SocketAddr,
    local_ip: Option<IpAddr>,
    connect_timeout: Duration,
) -> Result<TcpStream> {
    let stream = match (target, local_ip) {
        (SocketAddr::V4(_), Some(IpAddr::V4(v4))) => {
            let sock = TcpSocket::new_v4()?;
            let _ = sock.set_reuseaddr(true);
            sock.bind(SocketAddr::new(IpAddr::V4(v4), 0))?;
            timeout(connect_timeout, sock.connect(target))
                .await
                .context("TCP connect timed out")??
        }
        _ => timeout(connect_timeout, TcpStream::connect(target))
            .await
            .context("TCP connect timed out")??,
    };
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

pub fn loopback_worker_ip(
    target: SocketAddr,
    subnet_third_octet: u8,
    worker_id: usize,
) -> Option<IpAddr> {
    if target.ip().is_loopback() && target.is_ipv4() {
        let last = ((worker_id % 250) + 1) as u8;
        Some(IpAddr::V4(Ipv4Addr::new(127, 0, subnet_third_octet, last)))
    } else {
        None
    }
}

pub async fn perform_slp_ping(
    target: SocketAddr,
    protocol_version: i32,
    local_ip: Option<IpAddr>,
    counters: &ClientTrafficCounters,
) -> Result<u64> {
    let start = Instant::now();
    let stream = connect_tcp(target, local_ip, Duration::from_secs(3)).await?;
    let mut framed = Framed::new(stream, MinecraftCodec::new());

    let hs = HandshakePacket {
        protocol_version,
        server_address: "127.0.0.1".to_string(),
        server_port: target.port(),
        next_state: NextState::Status,
    };
    let hs_bytes = hs.encode();
    counters.record_sent(hs_bytes.len());
    framed
        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs_bytes))
        .await?;

    counters.record_sent(0);
    framed.send(RawPacket::new(0x00, Bytes::new())).await?;

    let status_pkt = timeout(Duration::from_secs(3), framed.next())
        .await
        .context("SLP status response timed out")?
        .ok_or_else(|| anyhow::anyhow!("SLP closed before status response"))??;
    counters.record_recv(&status_pkt);
    let _status = StatusResponsePacket::decode(status_pkt.payload().clone())?;

    let ping = PingPacket { timestamp: 1234567 };
    let ping_bytes = ping.encode();
    counters.record_sent(ping_bytes.len());
    framed
        .send(RawPacket::new(PingPacket::PACKET_ID, ping_bytes))
        .await?;

    let pong_pkt = timeout(Duration::from_secs(3), framed.next())
        .await
        .context("SLP pong timed out")?
        .ok_or_else(|| anyhow::anyhow!("SLP closed before pong"))??;
    counters.record_recv(&pong_pkt);
    let _pong = PingPacket::decode(pong_pkt.payload().clone())?;

    Ok(start.elapsed().as_micros() as u64)
}

pub async fn connect_to_play(
    target: SocketAddr,
    protocol_version: i32,
    username: &str,
    local_ip: Option<IpAddr>,
    counters: &ClientTrafficCounters,
) -> Result<(Framed<TcpStream, MinecraftCodec>, u64)> {
    let start = Instant::now();
    let stream = connect_tcp(target, local_ip, Duration::from_secs(8)).await?;
    let mut framed = Framed::new(stream, MinecraftCodec::new());

    // 1. Handshake
    let hs = HandshakePacket {
        protocol_version,
        server_address: "127.0.0.1".to_string(),
        server_port: target.port(),
        next_state: NextState::Login,
    };
    let hs_bytes = hs.encode();
    counters.record_sent(hs_bytes.len());
    framed
        .send(RawPacket::new(HandshakePacket::PACKET_ID, hs_bytes))
        .await?;

    // 2. LoginStart (UUID required for >= 1.20.2)
    let uuid = offline_player_uuid(username);
    let ls = LoginStartPacket {
        username: username.to_string(),
        player_uuid: Some(uuid),
        player_key: None,
    };
    let ls_bytes = ls.encode();
    counters.record_sent(ls_bytes.len());
    framed
        .send(RawPacket::new(LoginStartPacket::PACKET_ID, ls_bytes))
        .await?;

    // 3. Wait for LoginSuccess (applying SetCompression if received)
    let login_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let rem = login_deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            anyhow::bail!("Login timed out waiting for LoginSuccess");
        }
        let pkt = timeout(rem, framed.next())
            .await
            .context("Login receive timed out")?
            .ok_or_else(|| anyhow::anyhow!("Connection closed during Login"))??;
        counters.record_recv(&pkt);

        if pkt.id() == SetCompressionPacket::PACKET_ID {
            let comp = SetCompressionPacket::decode(pkt.payload().clone())?;
            if comp.threshold >= 0 {
                framed.codec_mut().set_compression(Some(comp.threshold));
            }
            continue;
        }
        if pkt.id() == LoginSuccessPacket::PACKET_ID {
            break;
        }
        if pkt.id() == 0x00 {
            anyhow::bail!("Disconnected during login");
        }
    }

    // 4. Configuration phase (>= 764)
    if protocol_version >= 764 {
        counters.record_sent(0);
        framed.send(RawPacket::new(0x03, Bytes::new())).await?;

        let cfg_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let rem = cfg_deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                anyhow::bail!("Configuration phase timed out");
            }
            let pkt = timeout(rem, framed.next())
                .await
                .context("Configuration receive timed out")?
                .ok_or_else(|| anyhow::anyhow!("Connection closed during Configuration"))??;
            counters.record_recv(&pkt);

            if pkt.id() == CB_FINISH_CONFIG_765 {
                counters.record_sent(0);
                framed
                    .send(RawPacket::new(SB_FINISH_CONFIG_ACK_765, Bytes::new()))
                    .await?;
                break;
            }
            if pkt.id() == 0x01 {
                anyhow::bail!("Disconnected during configuration");
            }
        }
    }

    // 5. Wait for JoinGame in Play state
    let play_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let rem = play_deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            anyhow::bail!("Play JoinGame timed out");
        }
        let pkt = timeout(rem, framed.next())
            .await
            .context("JoinGame receive timed out")?
            .ok_or_else(|| anyhow::anyhow!("Connection closed before JoinGame"))??;
        counters.record_recv(&pkt);

        if pkt.id() == CB_JOIN_GAME_765 {
            break;
        }
    }

    Ok((framed, start.elapsed().as_micros() as u64))
}

pub async fn run_idle_play_session(
    mut framed: Framed<TcpStream, MinecraftCodec>,
    stop_flag: Arc<AtomicBool>,
    counters: Arc<ClientTrafficCounters>,
) -> bool {
    let mut disconnected_unexpectedly = false;
    while !stop_flag.load(Ordering::Acquire) {
        match timeout(Duration::from_millis(250), framed.next()).await {
            Ok(Some(Ok(pkt))) => {
                counters.record_recv(&pkt);
                if pkt.id() == CB_KEEPALIVE_765 {
                    let payload = pkt.payload().clone();
                    counters.record_sent(payload.len());
                    if framed
                        .send(RawPacket::new(SB_KEEPALIVE_765, payload))
                        .await
                        .is_err()
                    {
                        disconnected_unexpectedly = true;
                        break;
                    }
                }
            }
            Ok(Some(Err(_))) | Ok(None) => {
                disconnected_unexpectedly = true;
                break;
            }
            Err(_) => {}
        }
    }
    !disconnected_unexpectedly
}

pub async fn run_active_play_traffic(
    mut framed: Framed<TcpStream, MinecraftCodec>,
    bot_id: usize,
    start_notify: Arc<Notify>,
    started_flag: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    counters: Arc<ClientTrafficCounters>,
) -> bool {
    while !started_flag.load(Ordering::Acquire) && !stop_flag.load(Ordering::Acquire) {
        tokio::select! {
            _ = start_notify.notified() => break,
            pkt = framed.next() => {
                match pkt {
                    Some(Ok(p)) => {
                        if p.id() == CB_KEEPALIVE_765 {
                            let _ = framed.send(RawPacket::new(SB_KEEPALIVE_765, p.payload().clone())).await;
                        }
                    }
                    _ => return false,
                }
            }
        }
    }

    if stop_flag.load(Ordering::Acquire) {
        return true;
    }

    let mut tick = interval(Duration::from_millis(50)); // 20 ticks/sec movement
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut tick_count: u64 = 0;

    while !stop_flag.load(Ordering::Acquire) {
        tokio::select! {
            _ = tick.tick() => {
                tick_count += 1;
                let x = (bot_id as f64) * 0.1 + ((tick_count % 100) as f64) * 0.05;
                let z = ((tick_count / 100) as f64) * 0.05;
                let mv = build_move_pos_payload_765(x, 64.0, z, true);
                counters.record_sent(mv.len());
                if framed.send(RawPacket::new(SB_MOVE_POS_765, mv)).await.is_err() {
                    return false;
                }
            }
            incoming = framed.next() => {
                match incoming {
                    Some(Ok(pkt)) => {
                        counters.record_recv(&pkt);
                        if pkt.id() == CB_KEEPALIVE_765 {
                            let payload = pkt.payload().clone();
                            counters.record_sent(payload.len());
                            if framed.send(RawPacket::new(SB_KEEPALIVE_765, payload)).await.is_err() {
                                return false;
                            }
                        }
                    }
                    Some(Err(_)) | None => return false,
                }
            }
        }
    }
    true
}
