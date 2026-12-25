use super::{try_switch_server_tracked, SwitchExecutionState, SwitchParams};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::router::BackendServer;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{create_system_chat_packet, SessionHandler};
use mc_limbo::Location;
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::MinecraftCodec;
use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;
use uuid::Uuid;

/// Outcome resolved for a backend disconnect or kick after consulting EventBus and Limbo rules.
pub enum BackendDisconnectResolution {
    RedirectToLimbo {
        world_id: i32,
        spawn: Location,
        message: Option<String>,
    },
    Fallback {
        custom_fallback: Option<String>,
        kick_reason: Option<String>,
    },
    CancelDisconnect,
}

/// Evaluates plugin kick events and `LimboManager` redirect rules for a backend disconnect.
#[allow(clippy::too_many_arguments)]
pub async fn resolve_backend_disconnect(
    session: &SessionHandler,
    player_uuid: Uuid,
    server_name: &str,
    kick_reason: Option<String>,
    err_msg: &str,
    mut custom_fallback: Option<String>,
    mut limbo_world: Option<i32>,
    mut limbo_message: Option<String>,
    mut cancel_fallback: bool,
    kicked_event_posted: bool,
) -> BackendDisconnectResolution {
    let effective_reason = kick_reason.clone().unwrap_or_else(|| err_msg.to_string());

    if !kicked_event_posted && session.event_bus.has_listeners() {
        let mut kick_ev = crate::event::ProxyEvent::KickedFromServer {
            player_uuid,
            server_name: server_name.to_string(),
            kick_reason: effective_reason.clone(),
            fallback_server: custom_fallback.clone(),
            limbo_world,
            limbo_message: limbo_message.clone(),
            cancel_fallback,
        };
        session.event_bus.post(&mut kick_ev).await;
        if let crate::event::ProxyEvent::KickedFromServer {
            fallback_server,
            limbo_world: lw,
            limbo_message: lm,
            cancel_fallback: cf,
            ..
        } = kick_ev
        {
            custom_fallback = fallback_server;
            limbo_world = lw;
            limbo_message = lm;
            cancel_fallback = cf;
        }
    }

    if let Some(wid) = limbo_world {
        if wid > 0 {
            if let Some(world) = session.limbo_manager.worlds().get_world(wid) {
                return BackendDisconnectResolution::RedirectToLimbo {
                    world_id: wid,
                    spawn: world.spawn_location(),
                    message: limbo_message,
                };
            }
        }
        tracing::warn!(
            player_uuid = %player_uuid,
            world_id = wid,
            "Plugin requested invalid Limbo world_id on kick; falling back"
        );
    } else if !cancel_fallback && custom_fallback.is_none() {
        if let Some((wid, msg)) = session
            .limbo_manager
            .resolve_kick_limbo_async(player_uuid, server_name, &effective_reason)
            .await
        {
            if let Some(world) = session.limbo_manager.worlds().get_world(wid) {
                return BackendDisconnectResolution::RedirectToLimbo {
                    world_id: wid,
                    spawn: world.spawn_location(),
                    message: msg,
                };
            }
        }
    }

    if cancel_fallback {
        BackendDisconnectResolution::CancelDisconnect
    } else {
        BackendDisconnectResolution::Fallback {
            custom_fallback,
            kick_reason,
        }
    }
}

/// Handles unexpected backend disconnection by automatically failing over to the next healthy server.
#[allow(clippy::too_many_arguments)]
pub async fn handle_backend_disconnect(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    current_server: &mut BackendServer,
    profile: &PlayerProfile,
    client_addr: SocketAddr,
    protocol_version: i32,
    is_switching: Arc<AtomicBool>,
    tracker: &SessionStateTracker,
    custom_fallback: Option<String>,
    kick_reason: Option<String>,
    forge_token: Option<String>,
) -> Result<bool, ProxyError> {
    let mut client_in_config = false;
    handle_backend_disconnect_with_state(
        session,
        client_framed,
        backend_framed,
        current_server,
        profile,
        client_addr,
        protocol_version,
        is_switching,
        tracker,
        custom_fallback,
        kick_reason,
        forge_token,
        &mut client_in_config,
    )
    .await
}

/// Handles backend disconnects during failover while tracking whether the client transitioned into Configuration state.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn handle_backend_disconnect_with_state(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    current_server: &mut BackendServer,
    profile: &PlayerProfile,
    client_addr: SocketAddr,
    protocol_version: i32,
    is_switching: Arc<AtomicBool>,
    tracker: &SessionStateTracker,
    custom_fallback: Option<String>,
    kick_reason: Option<String>,
    forge_token: Option<String>,
    client_in_config: &mut bool,
) -> Result<bool, ProxyError> {
    let cfg = session.config.load();
    let fallback_enabled = cfg.routing.fallback_enabled;
    let failover_on_unexpected = cfg.failover_on_unexpected_server_disconnect;
    let try_servers = cfg.routing.try_servers.clone();
    drop(cfg);

    if !fallback_enabled || (!failover_on_unexpected && custom_fallback.is_none()) {
        return Ok(false);
    }

    let loc_opt = tracker
        .locale()
        .or_else(|| session.registry.get_locale(&profile.id));
    let loc = loc_opt.as_deref();

    // Try custom plugin fallback first if specified
    if let Some(target) = custom_fallback.as_deref() {
        if try_fallback_target(
            session,
            client_framed,
            backend_framed,
            current_server,
            profile,
            client_addr,
            protocol_version,
            &is_switching,
            tracker,
            target,
            kick_reason.as_deref(),
            &forge_token,
            loc,
            client_in_config,
        )
        .await?
        {
            return Ok(true);
        }
    }

    // Fallback to try_servers list
    for target in &try_servers {
        if custom_fallback.as_deref() == Some(target.as_str()) {
            continue;
        }
        if try_fallback_target(
            session,
            client_framed,
            backend_framed,
            current_server,
            profile,
            client_addr,
            protocol_version,
            &is_switching,
            tracker,
            target,
            kick_reason.as_deref(),
            &forge_token,
            loc,
            client_in_config,
        )
        .await?
        {
            return Ok(true);
        }
    }

    Ok(false)
}

#[allow(clippy::too_many_arguments)]
async fn try_fallback_target(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    current_server: &mut BackendServer,
    profile: &PlayerProfile,
    client_addr: SocketAddr,
    protocol_version: i32,
    is_switching: &Arc<AtomicBool>,
    tracker: &SessionStateTracker,
    target: &str,
    kick_reason: Option<&str>,
    forge_token: &Option<String>,
    loc: Option<&str>,
    client_in_config: &mut bool,
) -> Result<bool, ProxyError> {
    if target == current_server.name {
        return Ok(false);
    }
    let Some(srv) = session.router.get_server(target) else {
        return Ok(false);
    };
    if !session
        .can_player_access_server_async(profile.id, &profile.name, protocol_version, &srv)
        .await
    {
        return Ok(false);
    }
    if !crate::health_check::check_backend_tcp(&srv.address, Duration::from_millis(500)).await {
        return Ok(false);
    }

    if !*client_in_config {
        let notice = match kick_reason.map(str::trim) {
            Some(reason) if !reason.is_empty() => crate::text_component::TextComponent::styled(
                "red",
                &session.i18n.tr(
                    loc,
                    "error.moved-to-new-server",
                    &[("server", &current_server.name), ("reason", reason)],
                ),
            ),
            _ => crate::text_component::TextComponent::styled(
                "yellow",
                &session.i18n.tr(
                    loc,
                    "error.server-went-down-reconnecting",
                    &[("target", target)],
                ),
            ),
        };
        let chat_pkt = create_system_chat_packet(&notice, protocol_version);
        if let Err(e) = futures_util::SinkExt::send(client_framed, chat_pkt).await {
            return Err(ProxyError::Protocol(e));
        }
    }

    let params = SwitchParams {
        current_server,
        profile,
        client_addr,
        protocol_version,
        target_name: target,
        is_switching: is_switching.clone(),
        tracker,
        forge_token: forge_token.clone(),
    };

    let mut switch_state = SwitchExecutionState {
        client_in_config: *client_in_config,
        disconnect_on_error: false,
        client_failed: false,
    };
    let res = try_switch_server_tracked(
        session,
        client_framed,
        backend_framed,
        params,
        &mut switch_state,
    )
    .await;
    *client_in_config = switch_state.client_in_config;

    match res {
        Ok(()) => Ok(current_server.name == target),
        Err(e) if switch_state.client_failed => Err(e),
        Err(_) => Ok(false),
    }
}
