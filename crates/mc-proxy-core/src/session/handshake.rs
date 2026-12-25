use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::registry::SessionRegistry;
use crate::session::SessionHandler;
use bytes::BytesMut;
use mc_config::ProxyConfig;
use mc_protocol::{HandshakePacket, MinecraftCodec, NextState};
use mc_security::validate_handshake;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::{Framed, FramedParts};

/// Result of reading the first TCP payload without issuing an extra `peek()` syscall.
pub struct LegacyPingStream<S> {
    pub stream: S,
    pub initial_bytes: BytesMut,
}

pub enum InitialHandshakeStream<S> {
    LegacyPing(LegacyPingStream<S>),
    Modern(Box<Framed<DynamicStream<S>, MinecraftCodec>>),
}

/// Reads the initial incoming bytes into a `BytesMut` buffer without `peek()`.
/// If the first byte is `0xFE`, routes to Legacy Server List Ping; otherwise wraps the
/// stream and pre-populated buffer into `Framed::from_parts`.
pub async fn detect_initial_handshake_stream<S>(
    mut stream: S,
    handshake_timeout: Duration,
    max_packet_size: usize,
    max_decompressed_size: usize,
) -> Result<InitialHandshakeStream<S>, ProxyError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut initial_buf = BytesMut::with_capacity(256);
    match timeout(handshake_timeout, stream.read_buf(&mut initial_buf)).await {
        Ok(Ok(0)) => {
            return Err(ProxyError::Disconnected(
                "Client closed before handshake".into(),
            ));
        }
        Ok(Ok(_)) => {
            if initial_buf.first() == Some(&0xFE) {
                return Ok(InitialHandshakeStream::LegacyPing(LegacyPingStream {
                    stream,
                    initial_bytes: initial_buf,
                }));
            }
        }
        Ok(Err(e)) => return Err(ProxyError::Disconnected(e.to_string())),
        Err(_) => {
            return Err(ProxyError::Security(mc_security::SecurityError::Timeout {
                stage: "Handshake",
                elapsed_secs: handshake_timeout.as_secs(),
            }));
        }
    }

    let dynamic_stream = DynamicStream::new(stream);
    let handshake_max = max_packet_size.min(MinecraftCodec::MAX_HANDSHAKE_PACKET_SIZE);
    let mut codec = MinecraftCodec::with_direction_and_limits(
        mc_protocol::PacketDirection::Serverbound,
        handshake_max,
        max_decompressed_size,
    );
    codec.set_strict_compression_threshold(true);
    let mut parts = FramedParts::new(dynamic_stream, codec);
    parts.read_buf = initial_buf;
    Ok(InitialHandshakeStream::Modern(Box::new(
        Framed::from_parts(parts),
    )))
}

/// Processes inbound client connection handshake and routes to Status, Login, or Transfer.
pub async fn handle_handshake(
    session: Arc<SessionHandler>,
    client_stream: TcpStream,
    client_addr: SocketAddr,
) -> Result<(), ProxyError> {
    let _ = client_stream.set_nodelay(true);

    let cfg = session.config.load();
    let handshake_timeout = Duration::from_secs(cfg.security.handshake_timeout_secs);
    let max_packet_size = cfg.security.max_packet_size;
    let max_decompressed_size = cfg.security.max_decompressed_size;
    drop(cfg);

    // 0. Single-read first-byte detection (0xFE -> Legacy SLP, otherwise Framed::from_parts)
    let mut framed = match detect_initial_handshake_stream(
        client_stream,
        handshake_timeout,
        max_packet_size,
        max_decompressed_size,
    )
    .await?
    {
        InitialHandshakeStream::LegacyPing(mut legacy) => {
            let current_cfg = session.config.load();
            return handle_legacy_ping_bytes(
                &mut legacy.stream,
                &legacy.initial_bytes,
                &current_cfg,
                &session.registry,
            )
            .await;
        }
        InitialHandshakeStream::Modern(framed) => *framed,
    };

    // 1. Read Handshake Packet
    let raw_handshake = match timeout(
        handshake_timeout,
        futures_util::StreamExt::next(&mut framed),
    )
    .await
    {
        Ok(Some(Ok(pkt))) => pkt,
        Ok(Some(Err(e))) => return Err(ProxyError::Protocol(e)),
        Ok(None) => {
            return Err(ProxyError::Disconnected(
                "Client closed before handshake".into(),
            ))
        }
        Err(_) => {
            return Err(ProxyError::Security(mc_security::SecurityError::Timeout {
                stage: "Handshake",
                elapsed_secs: handshake_timeout.as_secs(),
            }))
        }
    };

    if raw_handshake.id() != HandshakePacket::PACKET_ID {
        return Err(ProxyError::Protocol(
            mc_protocol::ProtocolError::UnexpectedPacketId {
                state: "Handshaking".into(),
                packet_id: raw_handshake.id(),
            },
        ));
    }

    let handshake = HandshakePacket::decode(raw_handshake.payload().clone())?;
    validate_handshake(
        &handshake.server_address,
        handshake.server_port,
        handshake.protocol_version,
    )?;

    if session.event_bus.has_listeners() {
        let mut handshake_ev = crate::event::ProxyEvent::ConnectionHandshake {
            client_addr,
            protocol_version: handshake.protocol_version,
        };
        session.event_bus.post(&mut handshake_ev).await;
    }

    // Preserve Forge / FML / NeoForge token from raw server address if present
    let (_clean_host, conn_type) = mc_protocol::ConnectionType::parse_handshake_address(
        &handshake.server_address,
        handshake.protocol_version,
    );
    let forge_token = conn_type.marker().map(str::to_string);

    match handshake.next_state {
        NextState::Status => {
            let cfg = session.config.load();
            crate::session::status::handle_status(
                &cfg,
                &session.router,
                &session.registry,
                &session.event_bus,
                &session.status_cache,
                framed,
                client_addr,
                handshake.protocol_version,
                &handshake.server_address,
            )
            .await
        }
        NextState::Login | NextState::Transfer
            if !mc_protocol::ProtocolVersion::from_protocol(handshake.protocol_version)
                .is_supported() =>
        {
            Err(reject_login_with_i18n(
                &session,
                framed,
                handshake.protocol_version,
                "error.outdated-client",
                "Client protocol version is outside supported range (4..=777)",
            )
            .await)
        }
        NextState::Login => {
            crate::session::login::handle_login_and_play_with_transfer(
                session,
                framed,
                handshake,
                client_addr,
                forge_token,
                false,
            )
            .await
        }
        NextState::Transfer => {
            let cfg = session.config.load();
            if !cfg.accepts_transfers {
                return Err(reject_login_with_i18n(
                    &session,
                    framed,
                    handshake.protocol_version,
                    "error.transfers-disabled",
                    "Transfer connection rejected by config (accepts_transfers = false)",
                )
                .await);
            }
            drop(cfg);

            crate::session::login::handle_login_and_play_with_transfer(
                session,
                framed,
                handshake,
                client_addr,
                forge_token,
                true,
            )
            .await
        }
    }
}

async fn reject_login_with_i18n(
    session: &SessionHandler,
    mut framed: Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    protocol_version: i32,
    i18n_key: &str,
    err_reason: &str,
) -> ProxyError {
    let msg =
        crate::text_component::TextComponent::styled("red", &session.i18n.tr(None, i18n_key, &[]));
    let kick = crate::session::create_disconnect_packet(
        mc_protocol::ConnectionState::Login,
        protocol_version,
        &msg,
    );
    let _ = futures_util::SinkExt::send(&mut framed, kick).await;
    let _ = futures_util::SinkExt::flush(&mut framed).await;
    let mut stream = framed.into_inner().into_inner();
    let _ = tokio::io::AsyncWriteExt::shutdown(&mut stream).await;
    // Drain pipelined LoginStart bytes so closing the socket never triggers TCP RST over unread rx data.
    let mut discard = [0u8; 256];
    let _ = tokio::time::timeout(std::time::Duration::from_millis(50), async {
        while let Ok(n) = tokio::io::AsyncReadExt::read(&mut stream, &mut discard).await {
            if n == 0 {
                break;
            }
        }
    })
    .await;
    ProxyError::Disconnected(err_reason.to_string())
}

/// Handles legacy Minecraft Beta 1.3 (`0xFE`) and 1.4-1.6.4 (`0xFE 0x01` / `0xFE 0x01 0xFA`)
/// Server List Ping requests over `stream`.
pub async fn handle_legacy_ping(
    stream: &mut TcpStream,
    cfg: &ProxyConfig,
    registry: &SessionRegistry,
) -> Result<(), ProxyError> {
    use tokio::io::AsyncReadExt;

    let mut initial = BytesMut::with_capacity(256);
    let _ = tokio::time::timeout(Duration::from_secs(2), stream.read_buf(&mut initial)).await;
    handle_legacy_ping_bytes(stream, &initial, cfg, registry).await
}

/// Encodes and writes the Beta 1.3 (`motd§online§max`) or 1.4-1.6.4 (`§1\0...`) legacy ping response.
pub async fn handle_legacy_ping_bytes(
    stream: &mut TcpStream,
    initial_bytes: &[u8],
    cfg: &ProxyConfig,
    registry: &SessionRegistry,
) -> Result<(), ProxyError> {
    use bytes::{BufMut, BytesMut};
    use tokio::io::AsyncWriteExt;

    let mut combined = initial_bytes.to_vec();
    let mut drain = [0u8; 256];
    if let Ok(n) = stream.try_read(&mut drain) {
        combined.extend_from_slice(&drain[..n]);
    }

    let motd_legacy = crate::text_component::TextComponent::parse(&cfg.status.motd)
        .to_json_value(47)
        .get("text")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            crate::text_component::TextComponent::to_legacy_string(&cfg.status.motd)
        });
    let motd_first_line = motd_legacy.split('\n').next().unwrap_or(&motd_legacy);
    let online = registry.online_count();
    let max = cfg.status.max_players;
    let version_name = &cfg.status.version_name;

    let is_extended_14_to_16 = combined.len() >= 2 && combined[0] == 0xFE && combined[1] == 0x01;
    let response_str = if is_extended_14_to_16 {
        format!(
            "§1\0127\0{}\0{}\0{}\0{}",
            version_name, motd_first_line, online, max
        )
    } else {
        let plain = crate::text_component::TextComponent::strip_color_codes(motd_first_line)
            .replace('\u{00a7}', "");
        format!("{plain}\u{00a7}{online}\u{00a7}{max}")
    };

    let mut buf = BytesMut::new();
    buf.put_u8(0xFF);
    let utf16_chars: Vec<u16> = response_str.encode_utf16().collect();
    buf.put_u16(utf16_chars.len() as u16);
    for ch in utf16_chars {
        buf.put_u16(ch);
    }

    stream
        .write_all(&buf)
        .await
        .map_err(|e| ProxyError::Disconnected(e.to_string()))?;
    stream
        .flush()
        .await
        .map_err(|e| ProxyError::Disconnected(e.to_string()))?;
    let _ = stream.shutdown().await;
    Ok(())
}
