use super::super::{BridgeContext, BridgeLoopState, BridgeStep, BundleState};
use crate::command::CommandAction;
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::permissions::CommandSource;
use crate::registry::PlayerSessionEvent;
use crate::session::{
    create_disconnect_packet, create_system_chat_packet, create_system_chat_packet_json,
    ParsedCommand, SessionHandler,
};
use mc_protocol::{ConnectionState, MinecraftCodec, RawPacket};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

async fn emit_command_chat_ack(
    parsed: &ParsedCommand,
    protocol_version: i32,
    ctx: &BridgeContext<'_>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
) -> Option<BridgeStep> {
    let offset = parsed.last_seen_offset?;
    let ack_pkt = super::signed_chat::build_chat_acknowledgement(protocol_version, offset)?;
    ctx.tracker.chat_tracker.record_ack(offset);
    super::super::send_backend_or_disconnect(backend_framed, ack_pkt, ctx).await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_intercepted_command(
    pkt: &RawPacket,
    parsed: ParsedCommand,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    state: &mut BridgeLoopState,
    bundle: &mut BundleState,
) -> Result<BridgeStep, ProxyError> {
    let protocol_version = ctx.protocol_version;
    let cmd_cfg = session_handler.config.load();
    let cmd_rate_limit = Duration::from_millis(cmd_cfg.commands.command_rate_limit_ms);
    let is_rate_limited =
        cmd_rate_limit > Duration::ZERO && state.last_command_time.elapsed() < cmd_rate_limit;
    if is_rate_limited {
        state.failed_command_attempts = state.failed_command_attempts.saturating_add(1);
        let kick_limit = cmd_cfg.commands.kick_after_rate_limited_commands;
        if kick_limit > 0 && state.failed_command_attempts >= kick_limit {
            let kick_msg = session_handler.i18n.tr(
                ctx.tracker.locale().as_deref(),
                "kick.command-rate-limit",
                &[],
            );
            let kick_pkt =
                create_disconnect_packet(ConnectionState::Play, protocol_version, &kick_msg);
            let _ = futures_util::SinkExt::send(client_framed, kick_pkt).await;
            return Err(ProxyError::Disconnected(
                "Exceeded command rate limit".into(),
            ));
        }
        if cmd_cfg.commands.forward_commands_if_rate_limited {
            if let Some(step) =
                super::super::send_backend_or_disconnect(backend_framed, pkt.clone(), ctx).await
            {
                return Ok(step);
            }
        } else if let Some(step) =
            emit_command_chat_ack(&parsed, protocol_version, ctx, backend_framed).await
        {
            return Ok(step);
        }
        return Ok(BridgeStep::Continue);
    }
    state.failed_command_attempts = 0;
    state.last_command_time = Instant::now();
    if cmd_cfg.log_command_executions {
        tracing::info!(
            player = %ctx.profile.name,
            server = %ctx.current_server.name,
            command = %parsed.text,
            "Player executed proxy command"
        );
    }

    let source = CommandSource::Player {
        uuid: ctx.profile.id,
        username: ctx.profile.name.clone(),
        current_server: ctx.current_server.name.clone(),
        protocol_version,
    };

    let mut effective_cmd = parsed.text.clone();
    let mut rewritten_cmd: Option<String> = None;

    if session_handler.event_bus.has_listeners() {
        let mut cmd_ev = crate::event::ProxyEvent::CommandExecute {
            player_uuid: ctx.profile.id,
            command: parsed.text.clone(),
            cancelled: false,
            modified_command: None,
        };
        session_handler.event_bus.post(&mut cmd_ev).await;
        if let crate::event::ProxyEvent::CommandExecute {
            command: updated_cmd,
            cancelled,
            modified_command,
            ..
        } = cmd_ev
        {
            if cancelled {
                if let Some(step) =
                    emit_command_chat_ack(&parsed, protocol_version, ctx, backend_framed).await
                {
                    return Ok(step);
                }
                return Ok(BridgeStep::Continue);
            }
            if let Some(new_cmd) =
                modified_command.or_else(|| (updated_cmd != parsed.text).then_some(updated_cmd))
            {
                let trimmed = new_cmd.trim().trim_start_matches('/');
                if trimmed.is_empty() {
                    if let Some(step) =
                        emit_command_chat_ack(&parsed, protocol_version, ctx, backend_framed).await
                    {
                        return Ok(step);
                    }
                    return Ok(BridgeStep::Continue);
                }
                let normalized = format!("/{trimmed}");
                effective_cmd = normalized.clone();
                rewritten_cmd = Some(normalized);
            }
        }
    }

    let action = session_handler
        .command_engine
        .execute_async(&source, &effective_cmd)
        .await;
    let passthrough_pkt =
        resolve_passthrough_command_packet(protocol_version, pkt, rewritten_cmd.as_deref());
    // Only emit ChatAcknowledgement when the original signed packet is swallowed or replaced;
    // forwarding the untouched signed packet carries its LastSeenMessages offset directly.
    let forwards_original_packet = matches!(action, CommandAction::PassThrough)
        && matches!(passthrough_pkt, std::borrow::Cow::Borrowed(_));
    if !forwards_original_packet {
        if let Some(step) =
            emit_command_chat_ack(&parsed, protocol_version, ctx, backend_framed).await
        {
            return Ok(step);
        }
    }
    execute_command_action(
        action,
        passthrough_pkt,
        session_handler,
        ctx,
        client_framed,
        backend_framed,
        bundle,
    )
    .await
}

pub(super) fn resolve_passthrough_command_packet<'a>(
    protocol_version: i32,
    pkt: &'a RawPacket,
    rewritten_command: Option<&str>,
) -> std::borrow::Cow<'a, RawPacket> {
    match rewritten_command.and_then(|cmd| {
        mc_protocol::PacketRegistry::encode_serverbound_rewritten_command(protocol_version, cmd)
    }) {
        Some(rewritten) => std::borrow::Cow::Owned(rewritten),
        None => std::borrow::Cow::Borrowed(pkt),
    }
}

pub(super) async fn execute_command_action(
    action: CommandAction,
    passthrough_pkt: std::borrow::Cow<'_, RawPacket>,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    bundle: &mut BundleState,
) -> Result<BridgeStep, ProxyError> {
    let protocol_version = ctx.protocol_version;
    let registry = &session_handler.registry;
    let i18n = &session_handler.i18n;

    match action {
        CommandAction::Reply(msg) => {
            let chat_pkt = create_system_chat_packet(&msg, protocol_version);
            bundle.send_or_queue(client_framed, chat_pkt).await?;
        }
        CommandAction::ReplyJson(val) => {
            let chat_pkt = create_system_chat_packet_json(&val, protocol_version);
            bundle.send_or_queue(client_framed, chat_pkt).await?;
        }
        CommandAction::SwitchServer { target } => {
            return Ok(BridgeStep::SwitchServer(target));
        }
        CommandAction::SendPlayer {
            target_player,
            destination_server,
        } => {
            let loc_opt = ctx.tracker.locale();
            let loc = loc_opt.as_deref();
            let msg = if registry.send_to_username(
                &target_player,
                PlayerSessionEvent::SwitchServer(destination_server.clone()),
            ) {
                crate::text_component::TextComponent::styled(
                    "green",
                    &i18n.tr(
                        loc,
                        "command.send.sent-player",
                        &[("player", &target_player), ("server", &destination_server)],
                    ),
                )
            } else {
                crate::text_component::TextComponent::styled(
                    "red",
                    &i18n.tr(
                        loc,
                        "command.player-not-found",
                        &[("player", &target_player)],
                    ),
                )
            };
            let chat_pkt = create_system_chat_packet(&msg, protocol_version);
            bundle.send_or_queue(client_framed, chat_pkt).await?;
        }
        CommandAction::SendAll {
            from_server,
            destination_server,
        } => {
            let loc_opt = ctx.tracker.locale();
            let loc = loc_opt.as_deref();
            let msg = if let Some(ref from) = from_server {
                registry.broadcast_to_server(
                    from,
                    PlayerSessionEvent::SwitchServer(destination_server.clone()),
                );
                crate::text_component::TextComponent::styled(
                    "green",
                    &i18n.tr(
                        loc,
                        "command.send.sent-server",
                        &[("from", from), ("server", &destination_server)],
                    ),
                )
            } else {
                registry.broadcast(PlayerSessionEvent::SwitchServer(destination_server.clone()));
                crate::text_component::TextComponent::styled(
                    "green",
                    &i18n.tr(
                        loc,
                        "command.send.sent-all",
                        &[("server", &destination_server)],
                    ),
                )
            };
            let chat_pkt = create_system_chat_packet(&msg, protocol_version);
            bundle.send_or_queue(client_framed, chat_pkt).await?;
        }
        CommandAction::Broadcast { message } => {
            registry.broadcast(PlayerSessionEvent::SendMessage(message));
        }
        CommandAction::BroadcastRaw { json } => {
            let val = serde_json::from_str(&json).unwrap_or(serde_json::json!({ "text": json }));
            registry.broadcast(PlayerSessionEvent::SendJson(val));
        }
        CommandAction::ReloadConfig => {
            return Ok(BridgeStep::ReloadConfig);
        }
        CommandAction::Shutdown { reason } => {
            bundle.flush_and_close_bundle(client_framed).await?;
            tracing::info!(
                player = %ctx.profile.name,
                "In-game shutdown requested by authorized player"
            );
            if let Some(reason_str) = reason {
                registry.broadcast(PlayerSessionEvent::Kick(reason_str));
            } else {
                for p in registry.all_players() {
                    let p_loc = registry.get_locale(&p.uuid);
                    let msg = i18n.tr(p_loc.as_deref(), "kick.shutdown", &[]);
                    registry.send_to_player(&p.uuid, PlayerSessionEvent::Kick(msg));
                }
            }
            session_handler.trigger_shutdown();
        }
        CommandAction::Handled => {}
        CommandAction::PassThrough => {
            if let Some(step) = super::super::send_backend_or_disconnect(
                backend_framed,
                passthrough_pkt.into_owned(),
                ctx,
            )
            .await
            {
                return Ok(step);
            }
        }
    }
    Ok(BridgeStep::Continue)
}
