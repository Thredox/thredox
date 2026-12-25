use super::outbound::SessionRuntime;
use super::outbound_hud::{close_open_window_on_exit, handle_limbo_resource_pack_response};
use super::LimboExitReason;
use crate::command::CommandAction;
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::permissions::CommandSource;
use crate::session::play_phase::generate_tab_completions_for_source_async;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{
    create_disconnect_packet, create_system_chat_packet, create_system_chat_packet_json,
    parse_client_settings_full, SessionHandler,
};
use futures_util::SinkExt;
use mc_limbo::{
    ability_flags_for_gamemode, decode_inbound_packet, encode_player_abilities,
    encode_synchronize_player_position, LimboInboundPacket, Location, WorldVersion,
};
use mc_protocol::brigadier::{CommandSuggestionsRequest, CommandSuggestionsResponse};
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{ConnectionState, MinecraftCodec, PacketRegistry, RawPacket};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

/// Decodes and dispatches a single Play-state serverbound packet received while inside Limbo.
pub(super) async fn handle_inbound_play_packet(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    tracker: &SessionStateTracker,
    version: WorldVersion,
    pkt: RawPacket,
    rt: &mut SessionRuntime,
) -> Result<Option<LimboExitReason>, ProxyError> {
    let proto = version.protocol();
    if pkt.id() == PacketRegistry::serverbound_tab_complete_request(proto) {
        return send_tab_completions(session, client_framed, profile, tracker, proto, &pkt, rt)
            .await;
    }
    if pkt.id() == PacketRegistry::serverbound_plugin_message(proto)
        && crate::session::play_phase::serverbound::process_serverbound_play_plugin_message(
            &pkt,
            session,
            profile.id,
            &profile.name,
            proto,
            tracker,
        )
        .await
            == Some(false)
    {
        return Ok(None);
    }

    let Ok(decoded) = decode_inbound_packet(pkt.id(), pkt.payload(), version) else {
        return Ok(None);
    };

    match decoded {
        LimboInboundPacket::KeepAlive { id } => {
            let mismatch_reason = match rt.last_ka_sent {
                Some((expected_id, sent_at)) if id == expected_id => {
                    session
                        .registry
                        .update_ping(&profile.id, sent_at.elapsed().as_millis() as u64);
                    rt.last_ka_sent = None;
                    None
                }
                Some((expected_id, _)) => Some(format!(
                    "Invalid KeepAlive ID: expected {expected_id}, got {id}"
                )),
                None => Some(format!(
                    "Unexpected KeepAlive ID {id} with no pending KeepAlive"
                )),
            };
            if let Some(reason) = mismatch_reason {
                tracing::warn!(player = %profile.name, received_id = id, %reason, "Disconnecting Limbo player due to KeepAlive check");
                return Ok(Some(
                    disconnect_limbo_player(
                        session,
                        client_framed,
                        profile.id,
                        proto,
                        "Timed out",
                        &reason,
                    )
                    .await,
                ));
            }
        }
        LimboInboundPacket::AcceptTeleportation {
            teleport_id,
            position,
        } => {
            session
                .limbo_manager
                .dispatch_limbo_teleport_async(profile.id, teleport_id)
                .await;
            if let Some(pos) = position {
                handle_position_update(session, client_framed, profile, version, pos, true, rt)
                    .await?;
            }
        }
        LimboInboundPacket::MovePositionAndRotation {
            x,
            y,
            z,
            yaw,
            pitch,
            on_ground,
            ..
        } => {
            let pos = Location::new(x, y, z, yaw, pitch);
            if on_ground != rt.last_on_ground {
                rt.last_on_ground = on_ground;
                session
                    .limbo_manager
                    .dispatch_limbo_ground_async(profile.id, on_ground)
                    .await;
            }
            handle_position_update(session, client_framed, profile, version, pos, on_ground, rt)
                .await?;
        }
        LimboInboundPacket::MovePosition {
            x, y, z, on_ground, ..
        } => {
            let pos = Location::new(x, y, z, rt.loc.yaw, rt.loc.pitch);
            if on_ground != rt.last_on_ground {
                rt.last_on_ground = on_ground;
                session
                    .limbo_manager
                    .dispatch_limbo_ground_async(profile.id, on_ground)
                    .await;
            }
            handle_position_update(session, client_framed, profile, version, pos, on_ground, rt)
                .await?;
        }
        LimboInboundPacket::MoveRotation {
            yaw,
            pitch,
            on_ground,
            ..
        } => {
            rt.loc.yaw = yaw;
            rt.loc.pitch = pitch;
            if on_ground != rt.last_on_ground {
                rt.last_on_ground = on_ground;
                session
                    .limbo_manager
                    .dispatch_limbo_ground_async(profile.id, on_ground)
                    .await;
            }
            session
                .limbo_manager
                .dispatch_limbo_move_async(
                    profile.id, rt.loc.x, rt.loc.y, rt.loc.z, yaw, pitch, on_ground,
                )
                .await;
        }
        LimboInboundPacket::MoveOnGround { on_ground, .. } => {
            rt.last_on_ground = on_ground;
            session
                .limbo_manager
                .dispatch_limbo_ground_async(profile.id, on_ground)
                .await;
            session
                .limbo_manager
                .dispatch_limbo_move_async(
                    profile.id,
                    rt.loc.x,
                    rt.loc.y,
                    rt.loc.z,
                    rt.loc.yaw,
                    rt.loc.pitch,
                    on_ground,
                )
                .await;
        }
        LimboInboundPacket::ClientInformation { .. } => {
            crate::session::track_client_settings_with_event(
                tracker,
                Some(&session.registry),
                &session.event_bus,
                profile.id,
                pkt.payload(),
            )
            .await;
            if let Some(parsed) = parse_client_settings_full(pkt.payload()) {
                let clamped_vd = parsed.view_distance.clamp(
                    mc_limbo::VirtualWorld::MIN_VIEW_DISTANCE as i8,
                    mc_limbo::VirtualWorld::MAX_VIEW_DISTANCE as i8,
                ) as u8;
                rt.chunk_streamer
                    .update_client_view_distance(client_framed, &rt.world, clamped_vd, version)
                    .await?;
                client_framed.flush().await.map_err(ProxyError::Protocol)?;
            }
        }
        LimboInboundPacket::ChatMessage { message } => {
            session
                .limbo_manager
                .dispatch_limbo_chat_async(profile.id, &message)
                .await;
        }
        LimboInboundPacket::ChatCommand { command } => {
            return handle_limbo_command(
                session,
                client_framed,
                profile,
                tracker,
                version,
                command,
                rt,
            )
            .await;
        }
        LimboInboundPacket::ResourcePackResponse { pack_id, status } => {
            handle_limbo_resource_pack_response(session, tracker, profile.id, pack_id, status)
                .await;
        }
        LimboInboundPacket::ContainerClick {
            window_id,
            slot,
            button,
            mode,
            ..
        } => {
            session
                .limbo_manager
                .dispatch_limbo_inventory_click_async(profile.id, window_id, slot, button, mode)
                .await;
            session
                .limbo_manager
                .dispatch_limbo_generic_packet_async(profile.id, pkt.id(), pkt.payload())
                .await;
        }
        LimboInboundPacket::ContainerClose { window_id } => {
            if rt.open_window_id == Some(window_id) {
                rt.open_window_id = None;
            }
        }
        LimboInboundPacket::Unknown { packet_id } => {
            session
                .limbo_manager
                .dispatch_limbo_generic_packet_async(profile.id, packet_id, pkt.payload())
                .await;
        }
    }
    Ok(None)
}

async fn handle_position_update(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    version: WorldVersion,
    pos: Location,
    on_ground: bool,
    rt: &mut SessionRuntime,
) -> Result<(), ProxyError> {
    if rt.disable_falling
        && (pos.y < rt.falling_anchor.y - 2.0 || pos.y < f64::from(rt.world.min_y()) - 4.0)
    {
        let snap = rt.falling_anchor;
        rt.loc = snap;
        let tp_id = rt.teleport_id;
        rt.teleport_id = rt.teleport_id.wrapping_add(1).max(1);
        let (flags, fly, walk) = ability_flags_for_gamemode(rt.gamemode, true);
        client_framed
            .feed(encode_player_abilities(flags, fly, walk, version))
            .await
            .map_err(ProxyError::Protocol)?;
        client_framed
            .send(encode_synchronize_player_position(
                snap, tp_id, false, false, version,
            ))
            .await
            .map_err(ProxyError::Protocol)?;
        return Ok(());
    }

    rt.loc = pos;
    let chunk_pos = pos.chunk_pos();
    if chunk_pos != rt.chunk_streamer.center() {
        rt.chunk_streamer
            .update_center(client_framed, &rt.world, chunk_pos, version)
            .await?;
        client_framed.flush().await.map_err(ProxyError::Protocol)?;
    }
    session
        .limbo_manager
        .dispatch_limbo_move_async(
            profile.id, pos.x, pos.y, pos.z, pos.yaw, pos.pitch, on_ground,
        )
        .await;
    Ok(())
}

async fn disconnect_limbo_player(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    player_id: uuid::Uuid,
    proto: i32,
    kick_msg: &str,
    exit_reason: &str,
) -> LimboExitReason {
    let kick_pkt = create_disconnect_packet(ConnectionState::Play, proto, kick_msg);
    let _ = client_framed.send(kick_pkt).await;
    let _ = client_framed.flush().await;
    session
        .limbo_manager
        .dispatch_limbo_disconnect_async(player_id)
        .await;
    LimboExitReason::Disconnected(exit_reason.to_string())
}

async fn send_tab_completions(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    tracker: &SessionStateTracker,
    proto: i32,
    pkt: &RawPacket,
    rt: &mut SessionRuntime,
) -> Result<Option<LimboExitReason>, ProxyError> {
    let tab_cfg = session.config.load();
    let tab_rate_limit = Duration::from_millis(tab_cfg.commands.tab_complete_rate_limit_ms);
    if tab_rate_limit > Duration::ZERO
        && rt
            .last_tab_complete_time
            .is_some_and(|t| t.elapsed() < tab_rate_limit)
    {
        rt.failed_tab_attempts = rt.failed_tab_attempts.saturating_add(1);
        let kick_limit = tab_cfg.commands.kick_after_rate_limited_tab_completes;
        if kick_limit > 0 && rt.failed_tab_attempts >= kick_limit {
            let kick_msg = session.i18n.tr(
                tracker.locale().as_deref(),
                "kick.tab-complete-rate-limit",
                &[],
            );
            drop(tab_cfg);
            return Ok(Some(
                disconnect_limbo_player(
                    session,
                    client_framed,
                    profile.id,
                    proto,
                    &kick_msg,
                    "Exceeded tab complete rate limit in Limbo",
                )
                .await,
            ));
        }
        return Ok(None);
    }
    rt.failed_tab_attempts = 0;
    rt.last_tab_complete_time = Some(Instant::now());

    if let Ok(req) = CommandSuggestionsRequest::decode_for_protocol(pkt.payload().clone(), proto) {
        let source = CommandSource::Player {
            uuid: profile.id,
            username: profile.name.clone(),
            current_server: rt.current_server_label.clone(),
            protocol_version: proto,
        };
        let suggestions = generate_tab_completions_for_source_async(
            &session.router,
            &session.registry,
            session.command_engine.command_registry(),
            session.plugin_manager.permission_manager(),
            &tab_cfg,
            &source,
            &req.text,
        )
        .await;
        drop(tab_cfg);
        if !suggestions.is_empty() {
            let (start, length) =
                crate::session::play_phase::serverbound::tab_complete::compute_tab_complete_range(
                    &req.text,
                );
            let resp = CommandSuggestionsResponse {
                transaction_id: req.transaction_id,
                start,
                length,
                suggestions,
            };
            let payload = if proto < 393 {
                resp.encode_legacy()
            } else {
                resp.encode()
            };
            let raw = RawPacket::new(
                PacketRegistry::clientbound_tab_complete_response(proto),
                payload,
            );
            client_framed
                .send(raw)
                .await
                .map_err(ProxyError::Protocol)?;
        }
    }
    Ok(None)
}

async fn handle_limbo_command(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    tracker: &SessionStateTracker,
    version: WorldVersion,
    command: String,
    rt: &mut SessionRuntime,
) -> Result<Option<LimboExitReason>, ProxyError> {
    let proto = version.protocol();
    let cmd_cfg = session.config.load();
    let cmd_rate_limit = Duration::from_millis(cmd_cfg.commands.command_rate_limit_ms);
    if cmd_rate_limit > Duration::ZERO
        && rt
            .last_command_time
            .is_some_and(|t| t.elapsed() < cmd_rate_limit)
    {
        rt.failed_command_attempts = rt.failed_command_attempts.saturating_add(1);
        let kick_limit = cmd_cfg.commands.kick_after_rate_limited_commands;
        if kick_limit > 0 && rt.failed_command_attempts >= kick_limit {
            let kick_msg =
                session
                    .i18n
                    .tr(tracker.locale().as_deref(), "kick.command-rate-limit", &[]);
            drop(cmd_cfg);
            return Ok(Some(
                disconnect_limbo_player(
                    session,
                    client_framed,
                    profile.id,
                    proto,
                    &kick_msg,
                    "Exceeded command rate limit in Limbo",
                )
                .await,
            ));
        }
        return Ok(None);
    }
    rt.failed_command_attempts = 0;
    rt.last_command_time = Some(Instant::now());
    let should_log = cmd_cfg.log_command_executions;
    drop(cmd_cfg);

    let full_cmd = if command.starts_with('/') {
        command
    } else {
        format!("/{command}")
    };
    if should_log {
        tracing::info!(
            player = %profile.name,
            server = %rt.current_server_label,
            command = %full_cmd,
            "Player executed proxy command in Limbo"
        );
    }
    let trimmed = full_cmd.trim_start_matches('/').trim();
    let (cmd_name, cmd_args) = match trimmed.split_once(char::is_whitespace) {
        Some((name, rest)) => (name.trim(), rest.trim()),
        None => (trimmed, ""),
    };
    let cur_world_id = rt.world_id_shared.load(Ordering::Relaxed);
    if !cmd_name.is_empty()
        && session
            .limbo_manager
            .worlds()
            .has_world_command(cur_world_id, cmd_name)
    {
        let handled = session
            .limbo_manager
            .dispatch_limbo_command_async(profile.id, cur_world_id, cmd_name, cmd_args)
            .await;
        if !handled {
            session
                .limbo_manager
                .dispatch_limbo_chat_async(profile.id, &full_cmd)
                .await;
        }
        return Ok(None);
    }
    let source = CommandSource::Player {
        uuid: profile.id,
        username: profile.name.clone(),
        current_server: rt.current_server_label.clone(),
        protocol_version: proto,
    };
    match session
        .command_engine
        .execute_async(&source, &full_cmd)
        .await
    {
        CommandAction::Reply(msg) => {
            client_framed
                .send(create_system_chat_packet(&msg, proto))
                .await
                .map_err(ProxyError::Protocol)?;
        }
        CommandAction::ReplyJson(val) => {
            client_framed
                .send(create_system_chat_packet_json(&val, proto))
                .await
                .map_err(ProxyError::Protocol)?;
        }
        CommandAction::SwitchServer { target } => {
            close_open_window_on_exit(client_framed, version, rt).await?;
            return Ok(Some(LimboExitReason::ReleaseToServer(Some(target))));
        }
        CommandAction::Shutdown { reason } => {
            tracing::info!(
                player = %profile.name,
                "In-game shutdown requested from Limbo by authorized player"
            );
            if let Some(reason_str) = reason {
                session
                    .registry
                    .broadcast(crate::registry::PlayerSessionEvent::Kick(reason_str));
            } else {
                for p in session.registry.all_players() {
                    let p_loc = session.registry.get_locale(&p.uuid);
                    let msg = session.i18n.tr(p_loc.as_deref(), "kick.shutdown", &[]);
                    session
                        .registry
                        .send_to_player(&p.uuid, crate::registry::PlayerSessionEvent::Kick(msg));
                }
            }
            session.trigger_shutdown();
        }
        CommandAction::PassThrough => {
            session
                .limbo_manager
                .dispatch_limbo_chat_async(profile.id, &full_cmd)
                .await;
        }
        _ => {}
    }
    Ok(None)
}
