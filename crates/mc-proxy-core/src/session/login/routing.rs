use super::backend_connect::{connect_backend_candidates, BackendLoginParams, BackendLoginPhase};
use super::client_auth::complete_client_login;
use super::session_guard::{abort_if_kicked_before_login_success, acquire_or_kick_login_session};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::limbo::{enter_login_limbo, LoginLimboResult};
use crate::registry::PlayerSessionEvent;
use crate::router::BackendServer;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{ConnectionPacketLimiter, SessionHandler};
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{ConnectionState, HandshakePacket, MinecraftCodec};
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::codec::Framed;

pub(super) struct InitialRouteResult {
    pub(super) current_server: BackendServer,
    pub(super) backend_framed: Framed<TcpStream, MinecraftCodec>,
    pub(super) session_id: u64,
    pub(super) session_rx: mpsc::Receiver<PlayerSessionEvent>,
    pub(super) from_limbo: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn connect_initial_backend(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: &HandshakePacket,
    profile: &PlayerProfile,
    client_addr: SocketAddr,
    clean_address: &str,
    forge_token: Option<String>,
    player_key: Option<&mc_protocol::forwarding::ForwardedPlayerKey>,
    tracker: &SessionStateTracker,
    login_timeout: Duration,
    connect_timeout: Duration,
    limiter: &mut ConnectionPacketLimiter,
) -> Result<InitialRouteResult, ProxyError> {
    if let Some(limbo_entry) = session
        .limbo_manager
        .begin_login_limbo_queue_async(profile.id, &profile.name)
        .await
    {
        let limbo_res = enter_login_limbo(
            session,
            client_framed,
            handshake,
            profile,
            client_addr,
            clean_address,
            forge_token.clone(),
            tracker,
            login_timeout,
            connect_timeout,
            limiter,
            limbo_entry.world_id,
        )
        .await;
        session.limbo_manager.clear_login_limbo_queue(&profile.id);
        match limbo_res? {
            LoginLimboResult::SkipToBackend => {}
            LoginLimboResult::Connected {
                current_server,
                backend_framed,
                session_id,
                session_rx,
            } => {
                return Ok(InitialRouteResult {
                    current_server,
                    backend_framed: *backend_framed,
                    session_id,
                    session_rx,
                    from_limbo: true,
                });
            }
        }
    }

    let candidates = session.router.resolve_candidates(clean_address);
    if candidates.is_empty() {
        let msg = crate::text_component::TextComponent::styled(
            "red",
            &session.i18n.tr(None, "error.no-backend-configured", &[]),
        );
        let kick_pkt = crate::session::create_disconnect_packet(
            ConnectionState::Login,
            handshake.protocol_version,
            &msg,
        );
        let _ = futures_util::SinkExt::send(client_framed, kick_pkt).await;
        return Err(ProxyError::NoAvailableBackend);
    }

    let mut accessible = Vec::with_capacity(candidates.len());
    for srv in candidates {
        if session
            .can_player_access_server_async(
                profile.id,
                &profile.name,
                handshake.protocol_version,
                &srv,
            )
            .await
        {
            accessible.push(srv);
        }
    }
    let candidates = accessible;
    if candidates.is_empty() {
        let msg = crate::text_component::TextComponent::styled(
            "red",
            &session.i18n.tr(None, "error.no-available-servers", &[]),
        );
        let kick_pkt = crate::session::create_disconnect_packet(
            ConnectionState::Login,
            handshake.protocol_version,
            &msg,
        );
        let _ = futures_util::SinkExt::send(client_framed, kick_pkt).await;
        return Err(ProxyError::NoAvailableBackend);
    }

    // Atomically enforce duplicate session policy and reserve slot in SessionRegistry
    // while client is still in ConnectionState::Login (before backend connect / LoginSuccess).
    let (mut reg_guard, mut session_rx) = acquire_or_kick_login_session(
        &session.config,
        &session.registry,
        &session.i18n,
        None,
        client_framed,
        profile,
        client_addr,
        handshake.protocol_version,
        "<connecting>",
    )
    .await?;

    let fallback_enabled = session.config.load().routing.fallback_enabled;
    let max_attempts = if fallback_enabled {
        candidates.len()
    } else {
        1.min(candidates.len())
    };
    let mut last_err: Option<ProxyError> = None;

    for candidate in candidates.iter().take(max_attempts) {
        let Some((srv, backend_stream)) =
            connect_backend_candidates(std::slice::from_ref(candidate), connect_timeout).await
        else {
            continue;
        };

        let cfg = session.config.load();
        let login_max_packet_size = cfg
            .security
            .max_packet_size
            .min(MinecraftCodec::MAX_LOGIN_PACKET_SIZE);
        let backend_codec = MinecraftCodec::with_direction_and_limits(
            mc_protocol::PacketDirection::Clientbound,
            cfg.security.max_packet_size,
            cfg.security.max_decompressed_size,
        );
        drop(cfg);

        client_framed
            .codec_mut()
            .set_max_packet_size(login_max_packet_size);

        let mut bf = Framed::new(backend_stream, backend_codec);
        let login_params = BackendLoginParams {
            handshake,
            profile,
            server: &srv,
            client_addr,
            timeout_dur: login_timeout,
            client_phase: BackendLoginPhase::InitialLogin,
            is_switch: false,
            forge_token: forge_token.clone(),
            client_framed: Some(client_framed),
        };
        match super::backend_connect::login_to_backend_stream_with_events(
            &session.config,
            &mut bf,
            login_params,
            player_key,
            Some(&session.event_bus),
        )
        .await
        {
            Ok(()) => {
                abort_if_kicked_before_login_success(
                    client_framed,
                    handshake.protocol_version,
                    &mut session_rx,
                )
                .await?;

                let session_id = reg_guard.session_id();
                session.registry.update_server_if_matches(
                    &profile.id,
                    session_id,
                    srv.name.clone(),
                );

                complete_client_login(
                    &session.config,
                    &session.event_bus,
                    session.proxy_session_id,
                    client_framed,
                    profile,
                    handshake.protocol_version,
                    login_timeout,
                    limiter,
                )
                .await?;

                srv.active_connections.fetch_add(1, Ordering::Relaxed);
                reg_guard.disarm();
                return Ok(InitialRouteResult {
                    current_server: srv,
                    backend_framed: bf,
                    session_id,
                    session_rx,
                    from_limbo: false,
                });
            }
            Err(e) => {
                tracing::warn!(
                    server = %srv.name,
                    player = %profile.name,
                    error = %e,
                    "Backend rejected initial login; checking remaining candidates"
                );
                last_err = Some(e);
            }
        }
    }

    if let Some(e) = last_err {
        let kick_reason = match &e {
            ProxyError::BackendHandshakeFailed(r) if !r.trim().is_empty() => {
                crate::text_component::TextComponent::styled("red", r)
            }
            _ => crate::text_component::TextComponent::styled(
                "red",
                &session.i18n.tr(None, "error.backend-connect-generic", &[]),
            ),
        };
        let kick_pkt = crate::session::create_disconnect_packet(
            ConnectionState::Login,
            handshake.protocol_version,
            &kick_reason,
        );
        let _ = futures_util::SinkExt::send(&mut *client_framed, kick_pkt).await;
        let _ = futures_util::SinkExt::flush(&mut *client_framed).await;
        return Err(e);
    }

    let msg = crate::text_component::TextComponent::styled(
        "red",
        &session.i18n.tr(None, "error.no-available-servers", &[]),
    );
    let kick_pkt = crate::session::create_disconnect_packet(
        ConnectionState::Login,
        handshake.protocol_version,
        &msg,
    );
    if let Err(e) = futures_util::SinkExt::send(client_framed, kick_pkt).await {
        return Err(ProxyError::Protocol(e));
    }
    Err(ProxyError::BackendConnectionFailed {
        server: candidates
            .first()
            .map_or_else(|| "none".to_string(), |c| c.name.clone()),
        reason: "All fallback candidates unreachable".into(),
    })
}
