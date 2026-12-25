pub mod backend_connect;
pub mod client_auth;
pub mod key_auth;
pub mod routing;
pub mod session_guard;

pub use backend_connect::{
    login_to_backend_stream, login_to_backend_stream_with_events, login_to_backend_stream_with_key,
    BackendLoginParams, BackendLoginPhase,
};

use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::registry::RegisteredSessionGuard;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{ConnectionPacketLimiter, SessionHandler};
use client_auth::{
    authenticate_or_offline_profile, dispatch_login_event, dispatch_pre_login_event,
    read_and_validate_login_start,
};
use key_auth::resolve_and_verify_player_key;
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{HandshakePacket, MinecraftCodec};
use mc_security::clean_vhost;
use routing::{connect_initial_backend, InitialRouteResult};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;
use tracing::info;

pub async fn handle_login_and_play(
    session: Arc<SessionHandler>,
    client_framed: Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: HandshakePacket,
    client_addr: SocketAddr,
    forge_token: Option<String>,
) -> Result<(), ProxyError> {
    handle_login_and_play_with_transfer(
        session,
        client_framed,
        handshake,
        client_addr,
        forge_token,
        false,
    )
    .await
}

pub async fn handle_login_and_play_with_transfer(
    session: Arc<SessionHandler>,
    mut client_framed: Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: HandshakePacket,
    client_addr: SocketAddr,
    forge_token: Option<String>,
    is_transferred: bool,
) -> Result<(), ProxyError> {
    let cfg = session.config.load();
    let login_timeout = Duration::from_secs(cfg.security.login_timeout_secs);
    let force_key_auth = cfg.force_key_authentication;
    let online_mode = cfg.online_mode;
    let login_max_packet_size = cfg
        .security
        .max_packet_size
        .min(MinecraftCodec::MAX_LOGIN_PACKET_SIZE);
    let mut limiter = ConnectionPacketLimiter::new(cfg.packet_limiter.clone());
    drop(cfg);

    client_framed
        .codec_mut()
        .set_max_packet_size(login_max_packet_size);

    let login_start = read_and_validate_login_start(
        &session,
        &mut client_framed,
        &handshake,
        client_addr,
        login_timeout,
        &mut limiter,
    )
    .await?;

    dispatch_pre_login_event(
        &session,
        &mut client_framed,
        &handshake,
        client_addr,
        &login_start.username,
    )
    .await?;

    let profile = authenticate_or_offline_profile(
        &session,
        &mut client_framed,
        &handshake,
        &login_start,
        client_addr,
        login_timeout,
        &mut limiter,
    )
    .await?;

    let holder_uuid = if online_mode {
        Some(profile.id)
    } else {
        login_start.player_uuid.or(Some(profile.id))
    };
    let forwarded_player_key = resolve_and_verify_player_key(
        &mut client_framed,
        &handshake,
        &login_start,
        holder_uuid,
        profile.id,
        force_key_auth,
    )
    .await?;

    dispatch_login_event(
        &session,
        &mut client_framed,
        &handshake,
        client_addr,
        &profile,
        is_transferred,
    )
    .await?;

    let (parsed_clean_host, connection_type) = mc_protocol::ConnectionType::parse_handshake_address(
        &handshake.server_address,
        handshake.protocol_version,
    );
    let clean_address = if parsed_clean_host.is_empty() {
        clean_vhost(&handshake.server_address).to_string()
    } else {
        parsed_clean_host
    };

    let cfg_snap = session.config.load();
    let connect_timeout = Duration::from_secs(cfg_snap.security.connection_timeout_secs);
    let log_player_connections = cfg_snap.log_player_connections;
    let signed_chat_policy = cfg_snap.signed_chat_policy;
    let client_ip_log = if cfg_snap.enable_player_address_logging {
        client_addr.to_string()
    } else {
        "<ip address withheld>".to_string()
    };
    drop(cfg_snap);

    let tracker = SessionStateTracker::new();
    tracker.set_transferred(is_transferred);
    tracker.set_player_key(forwarded_player_key.clone());
    tracker.set_connection_type(connection_type, handshake.protocol_version);
    tracker.chat_tracker.set_policy(match signed_chat_policy {
        mc_config::SignedChatPolicyMode::Acknowledge => {
            crate::session::SignedChatPolicy::AcknowledgeChain
        }
        mc_config::SignedChatPolicyMode::Disconnect => {
            crate::session::SignedChatPolicy::DisconnectClient
        }
    });

    let route_res = connect_initial_backend(
        &session,
        &mut client_framed,
        &handshake,
        &profile,
        client_addr,
        &clean_address,
        forge_token.clone(),
        forwarded_player_key.as_ref(),
        &tracker,
        login_timeout,
        connect_timeout,
        &mut limiter,
    )
    .await?;

    run_authenticated_session_bridge(
        session,
        client_framed,
        handshake,
        client_addr,
        profile,
        clean_address,
        forge_token,
        client_ip_log,
        log_player_connections,
        is_transferred,
        tracker,
        route_res,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_authenticated_session_bridge(
    session: Arc<SessionHandler>,
    mut client_framed: Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: HandshakePacket,
    client_addr: SocketAddr,
    profile: PlayerProfile,
    clean_address: String,
    forge_token: Option<String>,
    client_ip_log: String,
    log_player_connections: bool,
    is_transferred: bool,
    tracker: SessionStateTracker,
    route_res: InitialRouteResult,
) -> Result<(), ProxyError> {
    let mut current_server = route_res.current_server;
    let mut resolved_backend_framed = route_res.backend_framed;
    let session_id = route_res.session_id;
    let session_rx = route_res.session_rx;
    let _session_guard =
        RegisteredSessionGuard::new(session.registry.clone(), profile.id, session_id);

    if route_res.from_limbo {
        if log_player_connections {
            info!(
                player = %profile.name,
                uuid = %profile.id,
                server = %current_server.name,
                ip = %client_ip_log,
                protocol = handshake.protocol_version,
                transferred = is_transferred,
                "Player transitioned from Limbo to backend server"
            );
        }
        if session.event_bus.has_listeners() {
            let mut srv_conn_ev = crate::event::ProxyEvent::ServerConnected {
                player_uuid: profile.id,
                server_name: current_server.name.clone(),
            };
            session.event_bus.post(&mut srv_conn_ev).await;
        }
        tracker.set_already_in_play(true);
    } else {
        if log_player_connections {
            info!(
                player = %profile.name,
                uuid = %profile.id,
                server = %current_server.name,
                ip = %client_ip_log,
                protocol = handshake.protocol_version,
                transferred = is_transferred,
                "Player logged in successfully"
            );
        }

        if session.event_bus.has_listeners() {
            let mut post_login_ev = crate::event::ProxyEvent::PostLogin {
                player_uuid: profile.id,
                username: profile.name.clone(),
                client_addr,
                is_transferred,
            };
            session.event_bus.post(&mut post_login_ev).await;

            let mut srv_conn_ev = crate::event::ProxyEvent::ServerConnected {
                player_uuid: profile.id,
                server_name: current_server.name.clone(),
            };
            session.event_bus.post(&mut srv_conn_ev).await;
        }

        tracker.set_already_in_play(false);
    }

    tracker.set_requested_host(clean_address);
    tracker.set_backend_connected(true);

    let is_switching_flag = Arc::new(AtomicBool::new(false));
    let bridge_ctx = crate::session::play_phase::BridgeContext {
        current_server: &mut current_server,
        profile: &profile,
        client_addr,
        protocol_version: handshake.protocol_version,
        is_switching: is_switching_flag,
        tracker: &tracker,
        forge_token,
    };

    let bridge_result = crate::session::play_phase::run_play_bridge_with_handler(
        session.clone(),
        &mut client_framed,
        &mut resolved_backend_framed,
        bridge_ctx,
        session_rx,
    )
    .await;

    session.limbo_manager.clear_player_kick_rule(&profile.id);
    if session.event_bus.has_listeners() {
        let disc_reason = match &bridge_result {
            Ok(()) => None,
            Err(ProxyError::Disconnected(reason)) => Some(reason.clone()),
            Err(err) => Some(err.to_string()),
        };
        let mut disc_ev = crate::event::ProxyEvent::Disconnect {
            player_uuid: profile.id,
            username: profile.name.clone(),
        };
        crate::event::with_event_disconnect_reason(
            disc_reason.as_deref(),
            session.event_bus.post(&mut disc_ev),
        )
        .await;
    }
    if tracker.is_backend_connected() {
        current_server
            .active_connections
            .fetch_sub(1, Ordering::Relaxed);
    }
    drop(_session_guard);
    if session.config.load().log_player_connections {
        info!(
            player = %profile.name,
            server = %current_server.name,
            ip = %client_ip_log,
            "Player session ended"
        );
    }

    bridge_result
}
