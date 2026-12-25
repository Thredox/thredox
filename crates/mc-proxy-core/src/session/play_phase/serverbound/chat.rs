use super::super::{BridgeContext, BridgeStep, BundleState};
use super::signed_chat::{
    apply_cancelled_chat_decision, parse_serverbound_player_chat,
    rewrite_unsigned_player_chat_message, sync_cancelled_backend_command,
};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::permissions::CommandSource;
use crate::session::{create_disconnect_packet, SessionHandler};
use mc_protocol::{ConnectionState, MinecraftCodec, PacketRegistry, RawPacket};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

#[allow(clippy::too_many_arguments)]
async fn dispatch_command_execute_event(
    pkt: &RawPacket,
    raw_with_slash: String,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    bundle: &mut BundleState,
) -> Result<Option<BridgeStep>, ProxyError> {
    if !session_handler.event_bus.has_listeners() {
        return Ok(None);
    }
    let protocol_version = ctx.protocol_version;
    let mut cmd_ev = crate::event::ProxyEvent::CommandExecute {
        player_uuid: ctx.profile.id,
        command: raw_with_slash.clone(),
        cancelled: false,
        modified_command: None,
    };
    session_handler.event_bus.post(&mut cmd_ev).await;
    let crate::event::ProxyEvent::CommandExecute {
        command: updated_cmd,
        cancelled,
        modified_command,
        ..
    } = cmd_ev
    else {
        return Ok(None);
    };
    if cancelled {
        if protocol_version >= 759 {
            return Ok(Some(
                sync_cancelled_backend_command(pkt, ctx, backend_framed).await?,
            ));
        }
        return Ok(Some(BridgeStep::Continue));
    }
    let Some(new_cmd) =
        modified_command.or_else(|| (updated_cmd != raw_with_slash).then_some(updated_cmd))
    else {
        return Ok(None);
    };
    let trimmed = new_cmd.trim().trim_start_matches('/');
    if trimmed.is_empty() {
        if protocol_version >= 759 {
            return Ok(Some(
                sync_cancelled_backend_command(pkt, ctx, backend_framed).await?,
            ));
        }
        return Ok(Some(BridgeStep::Continue));
    }
    let normalized = format!("/{trimmed}");
    if protocol_version >= 759 {
        let ack_step = sync_cancelled_backend_command(pkt, ctx, backend_framed).await?;
        if !matches!(ack_step, BridgeStep::Continue) {
            return Ok(Some(ack_step));
        }
    }
    let source = CommandSource::Player {
        uuid: ctx.profile.id,
        username: ctx.profile.name.clone(),
        current_server: ctx.current_server.name.clone(),
        protocol_version,
    };
    let action = session_handler
        .command_engine
        .execute_async(&source, &normalized)
        .await;
    let passthrough_pkt = super::commands::resolve_passthrough_command_packet(
        protocol_version,
        pkt,
        Some(&normalized),
    );
    let step = super::commands::execute_command_action(
        action,
        passthrough_pkt,
        session_handler,
        ctx,
        client_framed,
        backend_framed,
        bundle,
    )
    .await?;
    Ok(Some(step))
}

pub(super) async fn handle_chat_and_session_packets(
    pkt: &RawPacket,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    bundle: &mut BundleState,
) -> Result<Option<BridgeStep>, ProxyError> {
    let protocol_version = ctx.protocol_version;

    // Track 1.19.3+ PlayerChatSession updates and validate against Mojang key when enforced.
    if Some(pkt.id()) == PacketRegistry::serverbound_chat_session_update(protocol_version) {
        let mut s = &pkt.payload()[..];
        if let (Ok(session_id), true) = (mc_protocol::read_uuid(&mut s), s.len() >= 8) {
            let expires_at = bytes::Buf::get_i64(&mut s);
            if let (Ok(public_key), Ok(key_signature)) = (
                mc_protocol::read_byte_array(&mut s, 4096),
                mc_protocol::read_byte_array(&mut s, 4096),
            ) {
                if session_handler.config.load().force_key_authentication {
                    if let Err(e) = mc_security::verify_player_key(
                        Some(&ctx.profile.id),
                        &public_key,
                        expires_at,
                        &key_signature,
                        false,
                    ) {
                        tracing::warn!(
                            player = %ctx.profile.name,
                            error = %e,
                            "Rejected invalid ChatSessionUpdate key while force_key_authentication is enabled"
                        );
                        let loc = ctx.tracker.locale();
                        let reason = crate::text_component::TextComponent::styled(
                            "red",
                            &session_handler
                                .i18n
                                .tr(loc.as_deref(), "error.online-mode-only", &[]),
                        );
                        let kick_pkt = create_disconnect_packet(
                            ConnectionState::Play,
                            protocol_version,
                            &reason,
                        );
                        let _ = futures_util::SinkExt::send(client_framed, kick_pkt).await;
                        let _ = futures_util::SinkExt::flush(client_framed).await;
                        return Err(ProxyError::Security(e));
                    }
                }
                ctx.tracker.set_chat_session(Some(
                    crate::session::state_tracker::ChatSessionState {
                        session_id,
                        expires_at,
                        public_key,
                        key_signature,
                    },
                ));
            }
        }
        return Ok(None);
    }

    // Handle Serverbound PlayerChat with 1.19.3+ signed LastSeenMessages chain protection.
    if let Some(parsed) = parse_serverbound_player_chat(pkt, protocol_version) {
        if protocol_version < 759 && parsed.message.starts_with('/') {
            let cmd = format!("/{}", parsed.message.trim_start_matches('/'));
            if let Some(step) = dispatch_command_execute_event(
                pkt,
                cmd,
                session_handler,
                ctx,
                client_framed,
                backend_framed,
                bundle,
            )
            .await?
            {
                return Ok(Some(step));
            }
            return Ok(None);
        }

        let cfg_snap = session_handler.config.load();
        if cfg_snap.online_mode
            && cfg_snap.force_key_authentication
            && protocol_version >= 761
            && !parsed.is_signed
            && ctx.tracker.chat_session().is_none()
        {
            tracing::warn!(
                player = %ctx.profile.name,
                "Dropped unsigned 1.19.3+ chat packet without validated ChatSession under force_key_authentication"
            );
            let step = apply_cancelled_chat_decision(
                &parsed,
                session_handler,
                ctx,
                client_framed,
                backend_framed,
            )
            .await?;
            return Ok(Some(step));
        }

        if session_handler.event_bus.has_listeners() {
            let mut chat_ev = crate::event::ProxyEvent::PlayerChat {
                player_uuid: ctx.profile.id,
                message: parsed.message.clone(),
                is_signed: parsed.is_signed,
                cancelled: false,
                modified_message: None,
            };
            session_handler.event_bus.post(&mut chat_ev).await;
            if let crate::event::ProxyEvent::PlayerChat {
                message: updated_message,
                cancelled,
                modified_message,
                ..
            } = chat_ev
            {
                if cancelled {
                    let step = apply_cancelled_chat_decision(
                        &parsed,
                        session_handler,
                        ctx,
                        client_framed,
                        backend_framed,
                    )
                    .await?;
                    return Ok(Some(step));
                }

                if let Some(rewritten_message) = modified_message
                    .or_else(|| (updated_message != parsed.message).then_some(updated_message))
                {
                    if parsed.is_signed
                        || (protocol_version >= 761 && ctx.tracker.chat_session().is_some())
                    {
                        tracing::warn!(
                            player = %ctx.profile.name,
                            "Blocked illegal message modification on signed chat packet"
                        );
                        let step = apply_cancelled_chat_decision(
                            &parsed,
                            session_handler,
                            ctx,
                            client_framed,
                            backend_framed,
                        )
                        .await?;
                        return Ok(Some(step));
                    }
                    if let Some(modified_pkt) = rewrite_unsigned_player_chat_message(
                        pkt,
                        protocol_version,
                        &rewritten_message,
                    ) {
                        if let Some(step) = super::super::send_backend_or_disconnect(
                            backend_framed,
                            modified_pkt,
                            ctx,
                        )
                        .await
                        {
                            return Ok(Some(step));
                        }
                        return Ok(Some(BridgeStep::Continue));
                    }
                }
            }
        }
    }

    // Fire CommandExecute for 1.19+ non-proxy backend commands before forwarding.
    if protocol_version >= 759
        && PacketRegistry::is_serverbound_command_packet(pkt.id(), protocol_version)
        && session_handler.event_bus.has_listeners()
    {
        let mut s = &pkt.payload()[..];
        if let Ok(cmd_text) = mc_protocol::read_string(&mut s, 32767) {
            let trimmed = cmd_text.trim().trim_start_matches('/');
            if let Some(step) = dispatch_command_execute_event(
                pkt,
                format!("/{trimmed}"),
                session_handler,
                ctx,
                client_framed,
                backend_framed,
                bundle,
            )
            .await?
            {
                return Ok(Some(step));
            }
        }
    }

    if protocol_version >= 759
        && PacketRegistry::is_serverbound_command_packet(pkt.id(), protocol_version)
        && session_handler.config.load().log_command_executions
    {
        let mut s = &pkt.payload()[..];
        if let Ok(cmd_text) = mc_protocol::read_string(&mut s, 32767) {
            let trimmed = cmd_text.trim().trim_start_matches('/');
            tracing::info!(
                player = %ctx.profile.name,
                server = %ctx.current_server.name,
                command = %format!("/{trimmed}"),
                "Player executed command"
            );
        }
    }

    Ok(None)
}
