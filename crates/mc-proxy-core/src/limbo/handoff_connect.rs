use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::router::BackendServer;
use crate::session::login::backend_connect::{
    connect_backend_candidates, login_to_backend_stream_with_events, BackendLoginParams,
    BackendLoginPhase,
};
use crate::session::state_tracker::SessionStateTracker;
use crate::session::switch::switch_from_limbo_to_backend;
use crate::session::{create_disconnect_packet, parse_port_from_addr, SessionHandler};
use crate::text_component::TextComponent;
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{ConnectionState, HandshakePacket, MinecraftCodec, NextState};
use mc_security::clean_vhost;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

pub(super) fn resolve_release_candidates(
    session: &SessionHandler,
    clean_address: &str,
    explicit_target: Option<&str>,
    profile: &PlayerProfile,
    protocol_version: i32,
) -> Vec<BackendServer> {
    if let Some(target_name) = explicit_target {
        if let Some(srv) = session.router.get_server(target_name) {
            return vec![srv];
        }
        return Vec::new();
    }
    session
        .router
        .resolve_candidates(clean_address)
        .into_iter()
        .filter(|srv| {
            session.can_player_access_server(profile.id, &profile.name, protocol_version, srv)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn connect_and_switch_from_limbo(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    client_addr: SocketAddr,
    protocol_version: i32,
    tracker: &SessionStateTracker,
    forge_token: Option<String>,
    candidates: &[BackendServer],
    connect_timeout: Duration,
    login_timeout: Duration,
) -> Result<(BackendServer, Framed<TcpStream, MinecraftCodec>), ProxyError> {
    if candidates.is_empty() {
        let msg = TextComponent::styled(
            "red",
            &session.i18n.tr(
                tracker.locale().as_deref(),
                "error.no-available-servers",
                &[],
            ),
        );
        let kick = create_disconnect_packet(ConnectionState::Play, protocol_version, &msg);
        let _ = futures_util::SinkExt::send(&mut *client_framed, kick).await;
        let _ = futures_util::SinkExt::flush(&mut *client_framed).await;
        return Err(ProxyError::NoAvailableBackend);
    }

    let cfg = session.config.load();
    let max_packet_size = cfg.security.max_packet_size;
    let max_decompressed_size = cfg.security.max_decompressed_size;
    let limiter_cfg = cfg.packet_limiter.clone();
    drop(cfg);

    for candidate in candidates {
        let single = [candidate.clone()];
        let Some((srv, stream)) = connect_backend_candidates(&single, connect_timeout).await else {
            continue;
        };
        let codec = MinecraftCodec::with_direction_and_limits(
            mc_protocol::PacketDirection::Clientbound,
            max_packet_size,
            max_decompressed_size,
        );
        let mut new_backend_framed = Framed::new(stream, codec);
        let handshake = HandshakePacket {
            protocol_version,
            server_address: clean_vhost(&srv.address).to_string(),
            server_port: parse_port_from_addr(&srv.address),
            next_state: NextState::Login,
        };
        let login_params = BackendLoginParams {
            handshake: &handshake,
            profile,
            server: &srv,
            client_addr,
            timeout_dur: login_timeout,
            client_phase: BackendLoginPhase::LimboSwitch,
            is_switch: true,
            forge_token: forge_token.clone(),
            client_framed: None,
        };
        if login_to_backend_stream_with_events(
            &session.config,
            &mut new_backend_framed,
            login_params,
            tracker.player_key().as_ref(),
            Some(&session.event_bus),
        )
        .await
        .is_err()
        {
            continue;
        }

        switch_from_limbo_to_backend(
            session,
            client_framed,
            &mut new_backend_framed,
            &srv,
            profile,
            client_addr,
            protocol_version,
            tracker,
            forge_token,
            limiter_cfg,
        )
        .await?;

        return Ok((srv, new_backend_framed));
    }

    let msg = TextComponent::styled(
        "red",
        &session.i18n.tr(
            tracker.locale().as_deref(),
            "error.no-available-servers",
            &[],
        ),
    );
    let kick = create_disconnect_packet(ConnectionState::Play, protocol_version, &msg);
    let _ = futures_util::SinkExt::send(&mut *client_framed, kick).await;
    let _ = futures_util::SinkExt::flush(&mut *client_framed).await;
    Err(ProxyError::BackendConnectionFailed {
        server: candidates
            .first()
            .map_or_else(|| "none".to_string(), |s| s.name.clone()),
        reason: "All release target backends unreachable".into(),
    })
}
