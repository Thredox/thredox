use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::event::{with_event_player_uuid, EventBus, ProxyEvent};
use crate::session::{ConnectionPacketLimiter, SessionHandler};
use arc_swap::ArcSwap;
use mc_config::ProxyConfig;
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{
    minecraft_sha1_digest, offline_player_uuid, ConnectionState, CookieResponsePacket,
    EncryptionRequestPacket, EncryptionResponsePacket, HandshakePacket, LoginStartPacket,
    LoginSuccessPacket, MinecraftCodec, ProtocolError, RawPacket, SetCompressionPacket,
};
use mc_security::validate_username;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use tracing::warn;

pub(super) async fn read_and_validate_login_start(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: &HandshakePacket,
    client_addr: std::net::SocketAddr,
    login_timeout: Duration,
    limiter: &mut ConnectionPacketLimiter,
) -> Result<LoginStartPacket, ProxyError> {
    // Reject unsupported protocol versions outside 1.7.2 (4) ..= 26.3 (777) politely
    if !mc_protocol::ProtocolVersion::from_protocol(handshake.protocol_version).is_supported() {
        let msg = crate::text_component::TextComponent::styled(
            "red",
            &session.i18n.tr(None, "error.outdated-client", &[]),
        );
        let kick = crate::session::create_disconnect_packet(
            ConnectionState::Login,
            handshake.protocol_version,
            &msg,
        );
        if let Err(e) = futures_util::SinkExt::send(&mut *client_framed, kick).await {
            return Err(ProxyError::Protocol(e));
        }
        return Err(ProxyError::Disconnected(
            "Client protocol version is outside supported range (4..=777)".into(),
        ));
    }

    let raw_login_start = match timeout(
        login_timeout,
        futures_util::StreamExt::next(&mut *client_framed),
    )
    .await
    {
        Ok(Some(Ok(pkt))) => {
            if !limiter.check_packet(&pkt) {
                let msg = session.i18n.tr(None, "kick.packet-rate-limit", &[]);
                let kick = crate::session::create_disconnect_packet(
                    ConnectionState::Login,
                    handshake.protocol_version,
                    &msg,
                );
                if let Err(e) = futures_util::SinkExt::send(&mut *client_framed, kick).await {
                    return Err(ProxyError::Protocol(e));
                }
                return Err(ProxyError::Disconnected(
                    "Exceeded packet rate limit".into(),
                ));
            }
            pkt
        }
        Ok(Some(Err(e))) => return Err(ProxyError::Protocol(e)),
        Ok(None) => {
            return Err(ProxyError::Disconnected(
                "Client closed before login start".into(),
            ))
        }
        Err(_) => {
            return Err(ProxyError::Security(mc_security::SecurityError::Timeout {
                stage: "Login",
                elapsed_secs: login_timeout.as_secs(),
            }))
        }
    };

    let login_start = LoginStartPacket::decode_versioned(
        raw_login_start.payload().clone(),
        handshake.protocol_version,
    )?;
    validate_username(&login_start.username)?;

    let ratelimit_ms = session.config.load().security.login_ratelimit_ms;
    if ratelimit_ms > 0 {
        if let Err(e) = session
            .login_rate_limiter
            .check_and_record(client_addr.ip(), Duration::from_millis(ratelimit_ms))
        {
            let msg = crate::text_component::TextComponent::styled(
                "red",
                &session.i18n.tr(None, "error.logging-in-too-fast", &[]),
            );
            let kick = crate::session::create_disconnect_packet(
                ConnectionState::Login,
                handshake.protocol_version,
                &msg,
            );
            let _ = futures_util::SinkExt::send(&mut *client_framed, kick).await;
            let _ = futures_util::SinkExt::flush(&mut *client_framed).await;
            return Err(ProxyError::Security(e));
        }
    }

    Ok(login_start)
}

pub(super) async fn dispatch_login_event(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: &HandshakePacket,
    client_addr: SocketAddr,
    profile: &PlayerProfile,
    is_transferred: bool,
) -> Result<(), ProxyError> {
    if session.event_bus.has_listeners() {
        let mut login_ev = crate::event::ProxyEvent::Login {
            player_uuid: profile.id,
            username: profile.name.clone(),
            client_addr,
            is_transferred,
            allowed: true,
            deny_reason: None,
        };
        session.event_bus.post(&mut login_ev).await;

        if let crate::event::ProxyEvent::Login {
            allowed,
            deny_reason,
            ..
        } = login_ev
        {
            if !allowed {
                let reason = deny_reason.unwrap_or_else(|| {
                    crate::text_component::TextComponent::styled(
                        "red",
                        &session.i18n.tr(None, "error.disconnected-by-proxy", &[]),
                    )
                });
                let kick_pkt = crate::session::create_disconnect_packet(
                    ConnectionState::Login,
                    handshake.protocol_version,
                    &reason,
                );
                let _ = futures_util::SinkExt::send(&mut *client_framed, kick_pkt).await;
                let _ = futures_util::SinkExt::flush(&mut *client_framed).await;
                return Err(ProxyError::Disconnected(reason));
            }
        }
    }
    Ok(())
}

pub(super) async fn dispatch_pre_login_event(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: &HandshakePacket,
    client_addr: SocketAddr,
    username: &str,
) -> Result<(), ProxyError> {
    if session.event_bus.has_listeners() {
        let mut prelogin_ev = crate::event::ProxyEvent::PreLogin {
            username: username.to_string(),
            client_addr,
            allowed: true,
            deny_reason: None,
        };
        session.event_bus.post(&mut prelogin_ev).await;

        if let crate::event::ProxyEvent::PreLogin {
            allowed,
            deny_reason,
            ..
        } = prelogin_ev
        {
            if !allowed {
                let reason = deny_reason.unwrap_or_else(|| {
                    crate::text_component::TextComponent::styled(
                        "red",
                        &session.i18n.tr(None, "error.disconnected-by-proxy", &[]),
                    )
                });
                let kick_pkt = crate::session::create_disconnect_packet(
                    ConnectionState::Login,
                    handshake.protocol_version,
                    &reason,
                );
                if let Err(e) = futures_util::SinkExt::send(client_framed, kick_pkt).await {
                    return Err(ProxyError::Protocol(e));
                }
                return Err(ProxyError::Disconnected(reason));
            }
        }
    }
    Ok(())
}

pub(super) async fn authenticate_or_offline_profile(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: &HandshakePacket,
    login_start: &LoginStartPacket,
    client_addr: SocketAddr,
    login_timeout: Duration,
    limiter: &mut ConnectionPacketLimiter,
) -> Result<PlayerProfile, ProxyError> {
    let (online_mode, prevent_client_proxy_connections) = {
        let cfg = session.config.load();
        (cfg.online_mode, cfg.prevent_client_proxy_connections)
    };
    if !online_mode {
        // Offline mode must always derive the deterministic MD5-v3 OfflinePlayer UUID
        // from the username and ignore any client-supplied LoginStart player_uuid.
        let id = offline_player_uuid(&login_start.username);
        return Ok(PlayerProfile {
            id,
            name: login_start.username.clone(),
            properties: Vec::new(),
        });
    }

    let mut verify_token = [0u8; 4];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut verify_token);

    let enc_req = EncryptionRequestPacket {
        server_id: "".to_string(),
        public_key: session.rsa_key.public_key_der().to_vec(),
        verify_token: verify_token.to_vec(),
        should_authenticate: handshake.protocol_version >= 766,
    };

    futures_util::SinkExt::send(
        &mut *client_framed,
        RawPacket::new(
            0x01,
            enc_req.encode_for_protocol(handshake.protocol_version),
        ),
    )
    .await?;

    let enc_resp_raw = match timeout(
        login_timeout,
        futures_util::StreamExt::next(&mut *client_framed),
    )
    .await
    {
        Ok(Some(Ok(pkt))) => {
            if !limiter.check_packet(&pkt) {
                let msg = session.i18n.tr(None, "kick.packet-rate-limit", &[]);
                let kick = crate::session::create_disconnect_packet(
                    ConnectionState::Login,
                    handshake.protocol_version,
                    &msg,
                );
                if let Err(e) = futures_util::SinkExt::send(&mut *client_framed, kick).await {
                    return Err(ProxyError::Protocol(e));
                }
                return Err(ProxyError::Disconnected(
                    "Exceeded packet rate limit".into(),
                ));
            }
            pkt
        }
        Ok(Some(Err(e))) => return Err(ProxyError::Protocol(e)),
        Ok(None) => {
            return Err(ProxyError::Disconnected(
                "Client closed before enc resp".into(),
            ))
        }
        Err(_) => {
            return Err(ProxyError::Security(mc_security::SecurityError::Timeout {
                stage: "Encryption",
                elapsed_secs: login_timeout.as_secs(),
            }))
        }
    };

    if enc_resp_raw.id() != EncryptionResponsePacket::PACKET_ID {
        return Err(ProxyError::Protocol(
            mc_protocol::ProtocolError::UnexpectedPacketId {
                state: "Login".into(),
                packet_id: enc_resp_raw.id(),
            },
        ));
    }

    let enc_resp = EncryptionResponsePacket::decode_versioned(
        enc_resp_raw.payload().clone(),
        handshake.protocol_version,
    )?;
    let decrypted_secret = match session.rsa_key.decrypt(&enc_resp.shared_secret) {
        Ok(secret) if secret.len() == 16 => secret,
        Ok(_) => {
            super::session_guard::send_login_disconnect(
                client_framed,
                handshake.protocol_version,
                "Invalid shared secret length",
            )
            .await;
            return Err(ProxyError::MojangAuthFailed(
                "Invalid shared secret length".into(),
            ));
        }
        Err(e) => {
            let reason = session.i18n.tr(None, "error.invalid-verify-token", &[]);
            super::session_guard::send_login_disconnect(
                client_framed,
                handshake.protocol_version,
                &reason,
            )
            .await;
            return Err(ProxyError::Protocol(e));
        }
    };

    let mut secret_arr = [0u8; 16];
    secret_arr.copy_from_slice(&decrypted_secret);

    // Client activates AES-128/CFB8 immediately after sending EncryptionResponse;
    // enable encryption as soon as shared_secret decrypts so every subsequent
    // verification failure or Mojang rejection Disconnect is sent over the encrypted stream.
    client_framed.get_mut().enable_encryption(&secret_arr);

    super::key_auth::verify_encryption_response_auth(
        session,
        client_framed,
        handshake,
        login_start,
        &verify_token,
        &enc_resp,
    )
    .await?;

    let server_hash = minecraft_sha1_digest("", &secret_arr, session.rsa_key.public_key_der());
    let client_ip_str = client_addr.ip().to_string();
    let ip_param = if prevent_client_proxy_connections {
        Some(client_ip_str.as_str())
    } else {
        None
    };

    let mojang_profile = match session
        .mojang
        .authenticate(&login_start.username, &server_hash, ip_param)
        .await
    {
        Ok(profile) => profile,
        Err(e) => {
            warn!(error = %e, player = %login_start.username, "Mojang authentication failed");
            let msg =
                crate::text_component::TextComponent::styled("red", "Failed to verify username!");
            let kick_pkt = crate::session::create_disconnect_packet(
                ConnectionState::Login,
                handshake.protocol_version,
                &msg,
            );
            let _ = futures_util::SinkExt::send(&mut *client_framed, kick_pkt).await;
            return Err(ProxyError::MojangAuthFailed(e.to_string()));
        }
    };

    Ok(PlayerProfile {
        id: mojang_profile.id,
        name: mojang_profile.name,
        properties: mojang_profile.properties,
    })
}

const LOGIN_ACKNOWLEDGED_PACKET_ID: i32 = 0x03;
const LOGIN_COOKIE_RESPONSE_PACKET_ID: i32 = 0x04;
const MAX_LOGIN_COOKIE_RESPONSES: usize = 16;

#[allow(clippy::too_many_arguments)]
pub(crate) async fn complete_client_login(
    config: &Arc<ArcSwap<ProxyConfig>>,
    event_bus: &Arc<EventBus>,
    proxy_session_id: uuid::Uuid,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    protocol_version: i32,
    login_timeout: Duration,
    limiter: &mut ConnectionPacketLimiter,
) -> Result<(), ProxyError> {
    let (threshold, compression_level, full_max_packet_size) = {
        let cfg = config.load();
        (
            cfg.compression.threshold,
            cfg.compression.level,
            cfg.security.max_packet_size,
        )
    };
    let login_max_packet_size = full_max_packet_size.min(MinecraftCodec::MAX_LOGIN_PACKET_SIZE);
    client_framed
        .codec_mut()
        .set_max_packet_size(login_max_packet_size);
    if threshold >= 0 && protocol_version >= 47 {
        let comp_pkt = SetCompressionPacket { threshold };
        futures_util::SinkExt::feed(
            client_framed,
            RawPacket::new(SetCompressionPacket::PACKET_ID, comp_pkt.encode()),
        )
        .await?;
        client_framed.codec_mut().set_compression(Some(threshold));
        client_framed
            .codec_mut()
            .set_compression_level(compression_level);
    }

    let login_success = LoginSuccessPacket {
        uuid: profile.id,
        username: profile.name.clone(),
        properties: profile.properties.clone(),
        strict_error_handling: true,
        session_id: if protocol_version >= 776 {
            Some(proxy_session_id)
        } else {
            None
        },
    };
    let login_success_bytes = login_success.encode_for_protocol(protocol_version);

    futures_util::SinkExt::send(
        client_framed,
        RawPacket::new(LoginSuccessPacket::PACKET_ID, login_success_bytes),
    )
    .await?;

    if protocol_version >= 764 {
        let mut cookie_responses_seen: usize = 0;
        loop {
            match timeout(login_timeout, futures_util::StreamExt::next(client_framed)).await {
                Ok(Some(Ok(pkt))) => {
                    if !limiter.check_packet(&pkt) {
                        return Err(ProxyError::Disconnected(
                            "Exceeded packet rate limit".into(),
                        ));
                    }
                    match pkt.id() {
                        LOGIN_ACKNOWLEDGED_PACKET_ID => break,
                        LOGIN_COOKIE_RESPONSE_PACKET_ID if protocol_version >= 766 => {
                            cookie_responses_seen += 1;
                            if cookie_responses_seen > MAX_LOGIN_COOKIE_RESPONSES {
                                warn!(
                                    player = %profile.name,
                                    count = cookie_responses_seen,
                                    "Exceeded maximum login cookie responses before LoginAcknowledged"
                                );
                                return Err(ProxyError::Disconnected(
                                    "Too many login cookie responses before LoginAcknowledged"
                                        .into(),
                                ));
                            }
                            let resp = CookieResponsePacket::decode(pkt.payload().clone())
                                .map_err(ProxyError::Protocol)?;
                            if event_bus.has_listeners() {
                                let mut ev = ProxyEvent::CookieReceive {
                                    player_uuid: profile.id,
                                    key: resp.key,
                                    payload: resp.payload,
                                    allowed: true,
                                };
                                with_event_player_uuid(profile.id, event_bus.post(&mut ev)).await;
                            }
                        }
                        other_id => {
                            warn!(
                                player = %profile.name,
                                packet_id = other_id,
                                protocol = protocol_version,
                                "Unexpected packet ID after LoginSuccess while awaiting LoginAcknowledged"
                            );
                            return Err(ProxyError::Protocol(ProtocolError::UnexpectedPacketId {
                                state: "Login".to_string(),
                                packet_id: other_id,
                            }));
                        }
                    }
                }
                Ok(Some(Err(e))) => return Err(ProxyError::Protocol(e)),
                Ok(None) => {
                    return Err(ProxyError::Disconnected(
                        "Client closed before login acknowledged".into(),
                    ))
                }
                Err(_) => {
                    return Err(ProxyError::Security(mc_security::SecurityError::Timeout {
                        stage: "LoginAcknowledged",
                        elapsed_secs: login_timeout.as_secs(),
                    }))
                }
            }
        }
    }

    // Client has completed Login (LoginAcknowledged on 1.20.2+ or LoginSuccess on <=1.20.1);
    // restore the full Configuration / Play Serverbound frame ceiling.
    client_framed
        .codec_mut()
        .set_max_packet_size(full_max_packet_size);

    Ok(())
}
