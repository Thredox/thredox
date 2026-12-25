use super::{SwitchExecutionState, SwitchParams};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::router::BackendServer;
use crate::session::{create_disconnect_packet, create_system_chat_packet, SessionHandler};
use mc_protocol::{ConnectionState, MinecraftCodec};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use tracing::{info, warn};

async fn send_switch_failure_notice(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    proto: i32,
    plain_msg: &str,
    state: &mut SwitchExecutionState,
) -> Result<(), ProxyError> {
    if state.client_in_config {
        if state.disconnect_on_error {
            let kick = create_disconnect_packet(ConnectionState::Configuration, proto, plain_msg);
            if let Err(e) = futures_util::SinkExt::send(client_framed, kick).await {
                state.client_failed = true;
                return Err(ProxyError::Protocol(e));
            }
        }
        return Err(ProxyError::Disconnected(plain_msg.to_string()));
    }
    let err_msg = crate::text_component::TextComponent::styled("red", plain_msg);
    if let Err(e) =
        futures_util::SinkExt::send(client_framed, create_system_chat_packet(&err_msg, proto)).await
    {
        state.client_failed = true;
        return Err(ProxyError::Protocol(e));
    }
    Ok(())
}

pub(super) async fn validate_and_announce_switch(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    params: &SwitchParams<'_>,
    loc: Option<&str>,
    state: &mut SwitchExecutionState,
) -> Result<Option<BackendServer>, ProxyError> {
    let target_name = params.target_name;
    let proto = params.protocol_version;

    let mut preconnect_ev = crate::event::ProxyEvent::ServerPreConnect {
        player_uuid: params.profile.id,
        target_server: target_name.to_string(),
        allowed: true,
    };
    session.event_bus.post(&mut preconnect_ev).await;

    let (allowed, final_target) = match preconnect_ev {
        crate::event::ProxyEvent::ServerPreConnect {
            allowed,
            target_server,
            ..
        } => (allowed, target_server),
        _ => (true, target_name.to_string()),
    };

    if !allowed {
        info!(player = %params.profile.name, target = %target_name, "ServerPreConnect cancelled by plugin");
        let text = session.i18n.tr(loc, "error.switch-cancelled", &[]);
        send_switch_failure_notice(client_framed, proto, &text, state).await?;
        return Ok(None);
    }

    let Some(target_server) = session.router.get_server(&final_target) else {
        let text = session.i18n.tr(
            loc,
            "command.server-does-not-exist",
            &[("server", &final_target)],
        );
        send_switch_failure_notice(client_framed, proto, &text, state).await?;
        return Ok(None);
    };

    if !state.client_in_config {
        let msg = crate::text_component::TextComponent::styled(
            "gray",
            &session.i18n.tr(
                loc,
                "command.server.connecting",
                &[("server", &target_server.name)],
            ),
        );
        if let Err(e) =
            futures_util::SinkExt::send(client_framed, create_system_chat_packet(&msg, proto)).await
        {
            state.client_failed = true;
            return Err(ProxyError::Protocol(e));
        }
    }

    Ok(Some(target_server))
}

pub(super) async fn connect_target_stream(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    target_server: &BackendServer,
    connect_timeout: Duration,
    proto: i32,
    loc: Option<&str>,
    state: &mut SwitchExecutionState,
) -> Result<Option<TcpStream>, ProxyError> {
    let target_name = &target_server.name;
    let reason_key =
        match timeout(connect_timeout, TcpStream::connect(&target_server.address)).await {
            Ok(Ok(s)) => {
                let _ = s.set_nodelay(true);
                return Ok(Some(s));
            }
            Ok(Err(e)) => {
                warn!(target = %target_name, error = %e, "Failed connecting to target server");
                "error.cant-connect-failed"
            }
            Err(_) => {
                warn!(target = %target_name, "Timed out connecting to target server");
                "error.cant-connect-timed-out"
            }
        };
    let reason = session.i18n.tr(loc, reason_key, &[]);
    let err_text = session.i18n.tr(
        loc,
        "error.cant-connect",
        &[("server", target_name), ("reason", &reason)],
    );
    send_switch_failure_notice(client_framed, proto, &err_text, state).await?;
    Ok(None)
}

pub(super) async fn report_switch_login_failure(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    target_name: &str,
    proto: i32,
    loc: Option<&str>,
    e: &ProxyError,
    state: &mut SwitchExecutionState,
) -> Result<(), ProxyError> {
    warn!(target = target_name, error = %e, "Backend handshake failed during server switch");
    let fallback_reason;
    let reason = match e {
        ProxyError::BackendHandshakeFailed(r) if !r.trim().is_empty() => r.trim(),
        _ => {
            fallback_reason = session
                .i18n
                .tr(loc, "error.cant-connect-handshake-rejected", &[]);
            &fallback_reason
        }
    };
    let raw_err_msg = session.i18n.tr(
        loc,
        "error.cant-connect",
        &[("server", target_name), ("reason", reason)],
    );
    send_switch_failure_notice(client_framed, proto, &raw_err_msg, state).await
}

pub(super) async fn finalize_switch(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    new_backend_framed: Framed<TcpStream, MinecraftCodec>,
    target_server: BackendServer,
    params: SwitchParams<'_>,
) -> Result<(), ProxyError> {
    let proto = params.protocol_version;

    if params.tracker.is_backend_connected() {
        params
            .current_server
            .active_connections
            .fetch_sub(1, Ordering::Relaxed);
    }
    target_server
        .active_connections
        .fetch_add(1, Ordering::Relaxed);
    params.tracker.set_backend_connected(true);

    let final_target_name = target_server.name.clone();
    *params.current_server = target_server;
    *backend_framed = new_backend_framed;

    session
        .registry
        .update_server(&params.profile.id, final_target_name.clone());
    info!(player = %params.profile.name, new_server = %final_target_name, "Player switched servers seamlessly");

    let mut srv_ev = crate::event::ProxyEvent::ServerConnected {
        player_uuid: params.profile.id,
        server_name: final_target_name.clone(),
    };
    session.event_bus.post(&mut srv_ev).await;

    let loc_opt = params
        .tracker
        .locale()
        .or_else(|| session.registry.get_locale(&params.profile.id));
    let success_msg = crate::text_component::TextComponent::styled(
        "green",
        &session.i18n.tr(
            loc_opt.as_deref(),
            "command.server.connected",
            &[("server", &final_target_name)],
        ),
    );
    futures_util::SinkExt::send(
        client_framed,
        create_system_chat_packet(&success_msg, proto),
    )
    .await
    .map_err(ProxyError::Protocol)?;

    Ok(())
}
