pub mod fallback;
mod helpers;
pub mod legacy_inplay;
pub mod strict_config;

pub(crate) use fallback::handle_backend_disconnect_with_state;
pub use fallback::{
    handle_backend_disconnect, resolve_backend_disconnect, BackendDisconnectResolution,
};
pub(crate) use strict_config::SwitchExecutionState;

use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::router::BackendServer;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{
    create_respawn_from_join_game, create_system_chat_packet, parse_port_from_addr,
    BackendLoginParams, BackendLoginPhase, SessionHandler,
};
use helpers::{
    connect_target_stream, finalize_switch, report_switch_login_failure,
    validate_and_announce_switch,
};
use legacy_inplay::{switch_inplay_config, switch_pre_1_20_2_play_with_events};
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{HandshakePacket, MinecraftCodec, NextState};
use mc_security::clean_vhost;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use strict_config::{replay_play_client_state, switch_strict_config, switch_strict_config_tracked};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::Framed;

pub struct SwitchParams<'a> {
    pub current_server: &'a mut BackendServer,
    pub profile: &'a PlayerProfile,
    pub client_addr: SocketAddr,
    pub protocol_version: i32,
    pub target_name: &'a str,
    pub is_switching: Arc<AtomicBool>,
    pub tracker: &'a SessionStateTracker,
    pub forge_token: Option<String>,
}

struct SwitchLockGuard(Arc<AtomicBool>);

impl Drop for SwitchLockGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Switches an active Play player to `params.target_name`.
/// Programmatic switches (`/send`, WASM `thredox_switch_server`, BungeeCord `Connect`,
/// and `ServerPreConnect` redirects) intentionally bypass `restricted = true` so plugins
/// and admins retain full control; player `/server`, initial routing, and failover enforce it.
#[allow(clippy::too_many_arguments)]
pub async fn try_switch_server(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    params: SwitchParams<'_>,
) -> Result<(), ProxyError> {
    let mut state = SwitchExecutionState::default();
    try_switch_server_tracked(session, client_framed, backend_framed, params, &mut state).await
}

pub(crate) async fn try_switch_server_tracked(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    params: SwitchParams<'_>,
    state: &mut SwitchExecutionState,
) -> Result<(), ProxyError> {
    let target_name = params.target_name;
    let proto = params.protocol_version;
    let switch_start = std::time::Instant::now();
    let loc_opt = params
        .tracker
        .locale()
        .or_else(|| session.registry.get_locale(&params.profile.id));
    let loc = loc_opt.as_deref();

    if target_name == params.current_server.name {
        let txt = session
            .i18n
            .tr(loc, "error.already-connected", &[("server", target_name)]);
        if !state.client_in_config {
            let msg = crate::text_component::TextComponent::styled("red", &txt);
            if let Err(e) =
                futures_util::SinkExt::send(client_framed, create_system_chat_packet(&msg, proto))
                    .await
            {
                state.client_failed = true;
                return Err(ProxyError::Protocol(e));
            }
            return Ok(());
        }
        return Err(ProxyError::Disconnected(txt));
    }

    // In-Flight Switch Lock: prevent concurrent server switches for the same session
    if params.is_switching.swap(true, Ordering::SeqCst) {
        let txt = session.i18n.tr(loc, "error.already-connecting", &[]);
        if !state.client_in_config {
            let msg = crate::text_component::TextComponent::styled("red", &txt);
            if let Err(e) =
                futures_util::SinkExt::send(client_framed, create_system_chat_packet(&msg, proto))
                    .await
            {
                state.client_failed = true;
                return Err(ProxyError::Protocol(e));
            }
            return Ok(());
        }
        return Err(ProxyError::Disconnected(txt));
    }
    let _switch_guard = SwitchLockGuard(params.is_switching.clone());

    let Some(target_server) =
        validate_and_announce_switch(session, client_framed, &params, loc, state).await?
    else {
        return Ok(());
    };

    let cfg = session.config.load();
    let connect_timeout = Duration::from_secs(cfg.security.connection_timeout_secs);
    let login_timeout = Duration::from_secs(cfg.security.login_timeout_secs);
    let max_packet_size = cfg.security.max_packet_size;
    let max_decompressed_size = cfg.security.max_decompressed_size;
    let switch_mode = cfg.routing.configuration_switch_mode;
    let limiter_cfg = cfg.packet_limiter.clone();
    drop(cfg);

    let Some(new_stream) = connect_target_stream(
        session,
        client_framed,
        &target_server,
        connect_timeout,
        proto,
        loc,
        state,
    )
    .await?
    else {
        return Ok(());
    };

    let codec = MinecraftCodec::with_direction_and_limits(
        mc_protocol::PacketDirection::Clientbound,
        max_packet_size,
        max_decompressed_size,
    );
    let mut new_backend_framed = Framed::new(new_stream, codec);

    let handshake = HandshakePacket {
        protocol_version: params.protocol_version,
        server_address: clean_vhost(&target_server.address).to_string(),
        server_port: parse_port_from_addr(&target_server.address),
        next_state: NextState::Login,
    };

    let login_params = BackendLoginParams {
        handshake: &handshake,
        profile: params.profile,
        server: &target_server,
        client_addr: params.client_addr,
        timeout_dur: login_timeout,
        client_phase: BackendLoginPhase::InPlaySwitch,
        is_switch: true,
        forge_token: params.forge_token.clone(),
        client_framed: None,
    };

    if let Err(e) = crate::session::login::login_to_backend_stream_with_events(
        &session.config,
        &mut new_backend_framed,
        login_params,
        params.tracker.player_key().as_ref(),
        Some(&session.event_bus),
    )
    .await
    {
        report_switch_login_failure(
            session,
            client_framed,
            &target_server.name,
            proto,
            loc,
            &e,
            state,
        )
        .await?;
        return Ok(());
    }

    // TabList cleanup before server transition (guarantees no duplicate tab list names)
    if !state.client_in_config {
        if proto < 47 {
            params
                .tracker
                .track_legacy_player(params.profile.name.clone());
        }
        if let Err(e) = params
            .tracker
            .cleanup_tablist(client_framed, proto, params.profile.id)
            .await
        {
            state.client_failed = true;
            return Err(e);
        }
    }

    perform_protocol_transition(
        session,
        client_framed,
        backend_framed,
        &mut new_backend_framed,
        &target_server,
        &params,
        switch_mode,
        limiter_cfg,
        loc,
        state,
    )
    .await?;

    if let Err(e) = finalize_switch(
        session,
        client_framed,
        backend_framed,
        new_backend_framed,
        target_server,
        params,
    )
    .await
    {
        state.client_failed = true;
        return Err(e);
    }
    metrics::histogram!("thredox_server_switch_duration_seconds")
        .record(switch_start.elapsed().as_secs_f64());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn perform_protocol_transition(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    new_backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    target_server: &BackendServer,
    params: &SwitchParams<'_>,
    switch_mode: mc_config::ConfigurationSwitchMode,
    limiter_cfg: mc_config::PacketLimiterConfig,
    loc: Option<&str>,
    state: &mut SwitchExecutionState,
) -> Result<(), ProxyError> {
    let proto = params.protocol_version;
    if proto >= 764 {
        if !state.client_in_config {
            let mut cfg_ev = crate::event::ProxyEvent::PlayerConfiguration {
                player_uuid: params.profile.id,
                username: params.profile.name.clone(),
            };
            session.event_bus.post(&mut cfg_ev).await;
        }

        // Drain any in-flight stale Play packets from the old backend (keep socket open until switch finishes)
        while let Ok(Some(_)) = timeout(
            Duration::from_millis(20),
            futures_util::StreamExt::next(backend_framed),
        )
        .await
        {}

        // Clean up BossBars, Titles, and ActionBar HUD on client before transition
        if !state.client_in_config {
            if let Err(e) = params.tracker.cleanup_hud(client_framed, proto).await {
                state.client_failed = true;
                return Err(e);
            }
        }

        if switch_mode == mc_config::ConfigurationSwitchMode::Strict || state.client_in_config {
            if !state.client_in_config {
                if let Err(e) = params
                    .tracker
                    .cleanup_scoreboard_and_header(client_framed, proto)
                    .await
                {
                    state.client_failed = true;
                    return Err(e);
                }
            }
            let join_pkt = switch_strict_config_tracked(
                session,
                client_framed,
                new_backend_framed,
                target_server,
                params,
                limiter_cfg,
                loc,
                state,
            )
            .await?;
            let _ = tokio::io::AsyncWriteExt::shutdown(backend_framed.get_mut()).await;
            if let Err(e) = futures_util::SinkExt::send(&mut *client_framed, join_pkt).await {
                state.client_failed = true;
                return Err(ProxyError::Protocol(e));
            }
            state.client_in_config = false;
        } else {
            let inplay =
                switch_inplay_config(session, client_framed, new_backend_framed, params).await?;
            let _ = tokio::io::AsyncWriteExt::shutdown(backend_framed.get_mut()).await;
            params
                .tracker
                .cleanup_scoreboard_and_header(client_framed, proto)
                .await?;
            let respawn = create_respawn_from_join_game(inplay.join_pkt.payload(), proto);
            if let Err(e) = futures_util::SinkExt::send(&mut *client_framed, inplay.join_pkt).await
            {
                state.client_failed = true;
                return Err(ProxyError::Protocol(e));
            }
            if let Err(e) = futures_util::SinkExt::send(&mut *client_framed, respawn).await {
                state.client_failed = true;
                return Err(ProxyError::Protocol(e));
            }
            for extra in inplay.post_join_packets {
                if let Err(e) = futures_util::SinkExt::send(&mut *client_framed, extra).await {
                    state.client_failed = true;
                    return Err(ProxyError::Protocol(e));
                }
            }
            replay_play_client_state(params.tracker, new_backend_framed, proto).await?;
        }
    } else {
        switch_pre_1_20_2_play_with_events(
            client_framed,
            Some(backend_framed),
            new_backend_framed,
            params,
            Some(&session.event_bus),
        )
        .await?;
    }
    Ok(())
}

/// Switches a client currently in virtual Limbo Play state onto a freshly connected backend.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn switch_from_limbo_to_backend(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    new_backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    target_server: &BackendServer,
    profile: &PlayerProfile,
    client_addr: SocketAddr,
    protocol_version: i32,
    tracker: &SessionStateTracker,
    forge_token: Option<String>,
    limiter_cfg: mc_config::PacketLimiterConfig,
) -> Result<(), ProxyError> {
    if protocol_version < 47 {
        tracker.track_legacy_player(profile.name.clone());
    }
    tracker
        .cleanup_tablist(client_framed, protocol_version, profile.id)
        .await?;

    let mut scratch_server = target_server.clone();
    let params = SwitchParams {
        current_server: &mut scratch_server,
        profile,
        client_addr,
        protocol_version,
        target_name: &target_server.name,
        is_switching: Arc::new(AtomicBool::new(false)),
        tracker,
        forge_token,
    };

    if protocol_version >= 764 {
        tracker.cleanup_hud(client_framed, protocol_version).await?;
        tracker
            .cleanup_scoreboard_and_header(client_framed, protocol_version)
            .await?;
        let loc_opt = tracker
            .locale()
            .or_else(|| session.registry.get_locale(&profile.id));
        let join_pkt = switch_strict_config(
            session,
            client_framed,
            new_backend_framed,
            target_server,
            &params,
            limiter_cfg,
            loc_opt.as_deref(),
        )
        .await?;
        futures_util::SinkExt::send(&mut *client_framed, join_pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    } else {
        crate::session::forge::do_safe_legacy_forge_switch(
            client_framed,
            None,
            new_backend_framed,
            &params,
            Some(&session.event_bus),
        )
        .await?;
    }

    Ok(())
}
