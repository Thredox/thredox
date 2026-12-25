use super::handoff_connect::{connect_and_switch_from_limbo, resolve_release_candidates};
use super::{run_limbo_session, LimboExitReason, LimboSessionConfig};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::event::ProxyEvent;
use crate::registry::PlayerSessionEvent;
use crate::router::BackendServer;
use crate::session::login::client_auth::complete_client_login;
use crate::session::login::session_guard::acquire_or_kick_login_session;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{ConnectionPacketLimiter, SessionHandler};
use mc_limbo::{GameMode, Location};
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{HandshakePacket, MinecraftCodec};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::codec::Framed;

/// Result of attempting to enter Limbo immediately after Login authentication.
pub enum LoginLimboResult {
    SkipToBackend,
    Connected {
        current_server: BackendServer,
        backend_framed: Box<Framed<TcpStream, MinecraftCodec>>,
        session_id: u64,
        session_rx: mpsc::Receiver<PlayerSessionEvent>,
    },
}

/// Enters a Limbo session directly after client Login authentication when `on_login_limbo_register`
/// returns a valid `world_id > 0`, and bridges seamlessly to a backend on `release_to_server`.
#[allow(clippy::too_many_arguments)]
pub async fn enter_login_limbo(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: &HandshakePacket,
    profile: &PlayerProfile,
    client_addr: SocketAddr,
    clean_address: &str,
    forge_token: Option<String>,
    tracker: &SessionStateTracker,
    login_timeout: Duration,
    connect_timeout: Duration,
    limiter: &mut ConnectionPacketLimiter,
    world_id: i32,
) -> Result<LoginLimboResult, ProxyError> {
    let Some(world) = session.limbo_manager.worlds().get_world(world_id) else {
        return Ok(LoginLimboResult::SkipToBackend);
    };

    // Atomically enforce duplicate session policy and reserve slot in SessionRegistry
    // while client is still in ConnectionState::Login (before sending LoginSuccess).
    let (mut reg_guard, mut session_rx) = acquire_or_kick_login_session(
        &session.config,
        &session.registry,
        &session.i18n,
        None,
        client_framed,
        profile,
        client_addr,
        handshake.protocol_version,
        "<limbo>",
    )
    .await?;
    let session_id = reg_guard.session_id();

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

    tracker.set_requested_host(clean_address.to_string());
    tracker.set_backend_connected(false);

    if session.event_bus.has_listeners() {
        let mut post_login_ev = ProxyEvent::PostLogin {
            player_uuid: profile.id,
            username: profile.name.clone(),
            client_addr,
            is_transferred: tracker.is_transferred(),
        };
        session.event_bus.post(&mut post_login_ev).await;
    }

    let world_id_shared = Arc::new(AtomicI32::new(world_id));
    let (_handle, mut cmd_rx, limbo_guard) = session
        .limbo_manager
        .register_session(profile.id, Arc::clone(&world_id_shared));

    let limbo_cfg = LimboSessionConfig {
        world_id,
        spawn: world.spawn_location(),
        gamemode: GameMode::Adventure,
        protocol_version: handshake.protocol_version,
        from_play: false,
        keepalive_interval: None,
        entry_message: None,
    };

    let limbo_res = run_limbo_session(
        session,
        client_framed,
        profile,
        tracker,
        limbo_cfg,
        limiter,
        &mut session_rx,
        world_id_shared,
        &mut cmd_rx,
    )
    .await;
    drop(limbo_guard);

    let target_opt = match limbo_res {
        Ok(LimboExitReason::ReleaseToServer(target)) => target,
        Ok(LimboExitReason::Disconnected(reason)) => {
            fire_disconnect_event(session, profile, Some(&reason)).await;
            return Err(ProxyError::Disconnected(reason));
        }
        Err(e) => {
            let reason = e.to_string();
            fire_disconnect_event(session, profile, Some(&reason)).await;
            return Err(e);
        }
    };

    tracker.set_already_in_play(true);
    let candidates = resolve_release_candidates(
        session,
        clean_address,
        target_opt.as_deref(),
        profile,
        handshake.protocol_version,
    );
    let (backend_srv, backend_framed) = match connect_and_switch_from_limbo(
        session,
        client_framed,
        profile,
        client_addr,
        handshake.protocol_version,
        tracker,
        forge_token,
        &candidates,
        connect_timeout,
        login_timeout,
    )
    .await
    {
        Ok(res) => res,
        Err(e) => {
            let reason = e.to_string();
            fire_disconnect_event(session, profile, Some(&reason)).await;
            return Err(e);
        }
    };

    backend_srv
        .active_connections
        .fetch_add(1, Ordering::Relaxed);
    tracker.set_backend_connected(true);
    session
        .registry
        .update_server(&profile.id, backend_srv.name.clone());
    reg_guard.disarm();

    Ok(LoginLimboResult::Connected {
        current_server: backend_srv,
        backend_framed: Box::new(backend_framed),
        session_id,
        session_rx,
    })
}

/// Options for launching a virtual Limbo session from an active client connection.
#[derive(Debug, Clone)]
pub struct PlayLimboOptions {
    pub world_id: i32,
    pub spawn: Location,
    pub gamemode: GameMode,
    pub from_play: bool,
    pub from_kick: bool,
    pub entry_message: Option<String>,
}

/// Suspends an active backend bridge, transfers a Play player into Limbo, and seamlessly
/// reconnects them to a target backend when released via `release_to_server`.
#[allow(clippy::too_many_arguments)]
pub async fn run_play_limbo_and_return(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    current_server: &mut BackendServer,
    profile: &PlayerProfile,
    client_addr: SocketAddr,
    protocol_version: i32,
    tracker: &SessionStateTracker,
    forge_token: Option<String>,
    session_rx: &mut mpsc::Receiver<PlayerSessionEvent>,
    world_id: i32,
    spawn: Location,
    gamemode: GameMode,
) -> Result<(), ProxyError> {
    let opts = PlayLimboOptions {
        world_id,
        spawn,
        gamemode,
        from_play: true,
        from_kick: false,
        entry_message: None,
    };
    run_play_limbo_with_options(
        session,
        client_framed,
        backend_framed,
        current_server,
        profile,
        client_addr,
        protocol_version,
        tracker,
        forge_token,
        session_rx,
        opts,
    )
    .await
}

/// Runs an interactive Limbo session with explicit transition options (kick-to-Limbo or Play-to-Limbo).
#[allow(clippy::too_many_arguments)]
pub async fn run_play_limbo_with_options(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    current_server: &mut BackendServer,
    profile: &PlayerProfile,
    client_addr: SocketAddr,
    protocol_version: i32,
    tracker: &SessionStateTracker,
    forge_token: Option<String>,
    session_rx: &mut mpsc::Receiver<PlayerSessionEvent>,
    opts: PlayLimboOptions,
) -> Result<(), ProxyError> {
    if session
        .limbo_manager
        .worlds()
        .get_world(opts.world_id)
        .is_none()
    {
        return Ok(());
    }

    if tracker.is_backend_connected() {
        current_server
            .active_connections
            .fetch_sub(1, Ordering::Relaxed);
        tracker.set_backend_connected(false);
    }
    let _ = backend_framed.get_mut().shutdown().await;
    if opts.from_play && protocol_version <= 340 {
        let need_reset = tracker
            .legacy_forge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_depart_for_new_server(protocol_version);
        if need_reset {
            let reset_pkt = crate::session::forge::build_fml_reset_packet(protocol_version)
                .map_err(ProxyError::Protocol)?;
            futures_util::SinkExt::send(&mut *client_framed, reset_pkt)
                .await
                .map_err(ProxyError::Protocol)?;
        }
    }
    tracker.set_already_in_play(opts.from_play);
    session
        .registry
        .update_server(&profile.id, "<limbo>".to_string());

    let cfg_snap = session.config.load();
    let limiter_cfg = cfg_snap.packet_limiter.clone();
    let connect_timeout = Duration::from_secs(cfg_snap.security.connection_timeout_secs);
    let login_timeout = Duration::from_secs(cfg_snap.security.login_timeout_secs);
    drop(cfg_snap);

    let mut limiter = ConnectionPacketLimiter::new(limiter_cfg);
    let world_id_shared = Arc::new(AtomicI32::new(opts.world_id));
    let (_handle, mut cmd_rx, limbo_guard) = session
        .limbo_manager
        .register_session(profile.id, Arc::clone(&world_id_shared));

    let limbo_cfg = LimboSessionConfig {
        world_id: opts.world_id,
        spawn: opts.spawn,
        gamemode: opts.gamemode,
        protocol_version,
        from_play: opts.from_play,
        keepalive_interval: None,
        entry_message: opts.entry_message,
    };

    let limbo_res = run_limbo_session(
        session,
        client_framed,
        profile,
        tracker,
        limbo_cfg,
        &mut limiter,
        session_rx,
        world_id_shared,
        &mut cmd_rx,
    )
    .await;
    drop(limbo_guard);

    let target_opt = match limbo_res? {
        LimboExitReason::ReleaseToServer(target) => target,
        LimboExitReason::Disconnected(reason) => return Err(ProxyError::Disconnected(reason)),
    };

    let requested_host = tracker.requested_host();
    let candidates = match target_opt.as_deref() {
        Some(name) => resolve_release_candidates(
            session,
            &requested_host,
            Some(name),
            profile,
            protocol_version,
        ),
        None if opts.from_kick => {
            let mut list = resolve_release_candidates(
                session,
                &requested_host,
                None,
                profile,
                protocol_version,
            );
            if list.len() > 1 {
                let kicked = current_server.name.as_str();
                list.sort_by_key(|s| usize::from(s.name == kicked));
            }
            list
        }
        None => resolve_release_candidates(
            session,
            &requested_host,
            Some(&current_server.name),
            profile,
            protocol_version,
        ),
    };

    let (new_srv, new_backend_framed) = connect_and_switch_from_limbo(
        session,
        client_framed,
        profile,
        client_addr,
        protocol_version,
        tracker,
        forge_token,
        &candidates,
        connect_timeout,
        login_timeout,
    )
    .await?;

    new_srv.active_connections.fetch_add(1, Ordering::Relaxed);
    tracker.set_backend_connected(true);
    *current_server = new_srv;
    *backend_framed = new_backend_framed;
    session
        .registry
        .update_server(&profile.id, current_server.name.clone());

    if session.event_bus.has_listeners() {
        let mut srv_conn_ev = ProxyEvent::ServerConnected {
            player_uuid: profile.id,
            server_name: current_server.name.clone(),
        };
        session.event_bus.post(&mut srv_conn_ev).await;
    }

    Ok(())
}

async fn fire_disconnect_event(
    session: &SessionHandler,
    profile: &PlayerProfile,
    reason: Option<&str>,
) {
    session.limbo_manager.clear_player_kick_rule(&profile.id);
    if session.event_bus.has_listeners() {
        let mut disc_ev = ProxyEvent::Disconnect {
            player_uuid: profile.id,
            username: profile.name.clone(),
        };
        crate::event::with_event_disconnect_reason(reason, session.event_bus.post(&mut disc_ev))
            .await;
    }
}
