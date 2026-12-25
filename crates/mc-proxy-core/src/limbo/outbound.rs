use super::chunk_streamer::ChunkStreamer;
use super::flood_guard::LimboPacketLimiter;
use super::outbound_hud::{
    apply_hud_or_inventory_command, close_open_window_on_exit, send_disconnect_and_exit,
    send_limbo_title_event,
};
use super::transition::transition_runtime_to_world;
use super::world_stream::send_declare_commands;
use super::{LimboCommand, LimboExitReason};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::registry::PlayerSessionEvent;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{
    create_actionbar_packet, create_clear_titles_packet, create_disconnect_packet,
    create_disconnect_packet_raw_json, create_system_chat_packet, create_system_chat_packet_json,
    ConnectionPacketLimiter, SessionHandler,
};
use futures_util::SinkExt;
use mc_limbo::{
    ability_flags_for_gamemode, encode_change_game_state, encode_player_abilities,
    encode_player_info_update_gamemode, encode_set_slot_packet, encode_synchronize_player_position,
    encode_time_update, encode_virtual_block_update, BlockPos, ChunkPos, GameMode, ItemStack,
    Location, VirtualWorld, WorldVersion,
};
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{ConnectionState, MinecraftCodec, PacketRegistry, RawPacket, TransferPacket};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::codec::Framed;

pub(super) struct SessionRuntime {
    pub(super) world: Arc<VirtualWorld>,
    pub(super) world_id_shared: Arc<AtomicI32>,
    pub(super) loc: Location,
    pub(super) falling_anchor: Location,
    pub(super) disable_falling: bool,
    pub(super) last_on_ground: bool,
    pub(super) gamemode: GameMode,
    pub(super) teleport_id: i32,
    pub(super) next_ka_id: i64,
    pub(super) last_ka_sent: Option<(i64, Instant)>,
    pub(super) current_server_label: String,
    pub(super) read_timeout: Option<Duration>,
    pub(super) login_timeout: Duration,
    pub(super) last_client_activity: Instant,
    pub(super) chunk_streamer: ChunkStreamer,
    pub(super) limbo_limiter: LimboPacketLimiter,
    pub(super) last_command_time: Option<Instant>,
    pub(super) failed_command_attempts: u32,
    pub(super) last_tab_complete_time: Option<Instant>,
    pub(super) failed_tab_attempts: u32,
    pub(super) active_scoreboard_entries: Vec<String>,
    pub(super) scoreboard_created: bool,
    pub(super) open_window_id: Option<i32>,
    pub(super) open_container_state_id: i32,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn drain_pending_commands(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    tracker: &SessionStateTracker,
    limiter: &mut ConnectionPacketLimiter,
    version: WorldVersion,
    announce_commands: bool,
    cmd_rx: &mut mpsc::Receiver<LimboCommand>,
    rt: &mut SessionRuntime,
) -> Result<Option<LimboExitReason>, ProxyError> {
    while let Ok(cmd) = cmd_rx.try_recv() {
        if let Some(exit) = apply_limbo_command(
            session,
            client_framed,
            profile,
            tracker,
            limiter,
            version,
            announce_commands,
            cmd,
            rt,
        )
        .await?
        {
            return Ok(Some(exit));
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn apply_limbo_command(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    tracker: &SessionStateTracker,
    limiter: &mut ConnectionPacketLimiter,
    version: WorldVersion,
    announce_commands: bool,
    cmd: LimboCommand,
    rt: &mut SessionRuntime,
) -> Result<Option<LimboExitReason>, ProxyError> {
    let proto = version.protocol();
    let err_map = |e: mc_limbo::LimboError| {
        ProxyError::Protocol(mc_protocol::ProtocolError::Custom(e.to_string()))
    };
    match cmd {
        LimboCommand::Teleport(loc) => {
            let chunk_changed = loc.chunk_pos() != rt.chunk_streamer.center();
            rt.loc = loc;
            rt.falling_anchor = loc;
            if chunk_changed {
                rt.chunk_streamer
                    .update_center(client_framed, &rt.world, loc.chunk_pos(), version)
                    .await?;
            }
            let tp_id = rt.teleport_id;
            rt.teleport_id = rt.teleport_id.wrapping_add(1).max(1);
            let pkt = encode_synchronize_player_position(loc, tp_id, false, false, version);
            client_framed
                .send(pkt)
                .await
                .map_err(ProxyError::Protocol)?;
        }
        LimboCommand::SendMap {
            slot,
            map_id,
            map_surface,
        } => {
            for pkt in map_surface.encode_map_frame(map_id, 0, version) {
                client_framed
                    .send(pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
            }
            if (0..=45).contains(&slot) {
                let stack = ItemStack::filled_map(map_id, None);
                let slot_pkt =
                    encode_set_slot_packet(version, 0, 1, slot, Some(&stack)).map_err(err_map)?;
                client_framed
                    .send(slot_pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
            }
        }
        LimboCommand::SetSlot { slot, stack } => {
            let slot_pkt =
                encode_set_slot_packet(version, 0, 1, slot, stack.as_ref()).map_err(err_map)?;
            client_framed
                .send(slot_pkt)
                .await
                .map_err(ProxyError::Protocol)?;
        }
        LimboCommand::SendMessage(msg) => {
            let pkt = create_system_chat_packet(&msg, proto);
            client_framed
                .send(pkt)
                .await
                .map_err(ProxyError::Protocol)?;
        }
        LimboCommand::SetGameMode(gm) => {
            rt.gamemode = gm;
            let state_pkt = encode_change_game_state(3, gm.wire_id(version) as f32, version);
            client_framed
                .feed(state_pkt)
                .await
                .map_err(ProxyError::Protocol)?;
            if let Some(info_pkt) =
                encode_player_info_update_gamemode(profile.id.into_bytes(), gm, version)
            {
                client_framed
                    .feed(info_pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
            }
            let (flags, fly, walk) = ability_flags_for_gamemode(gm, rt.disable_falling);
            client_framed
                .send(encode_player_abilities(flags, fly, walk, version))
                .await
                .map_err(ProxyError::Protocol)?;
        }
        LimboCommand::SetFalling(allow_falling) => {
            rt.disable_falling = !allow_falling;
            if rt.disable_falling {
                rt.falling_anchor = rt.loc;
            }
            let (flags, fly, walk) = ability_flags_for_gamemode(rt.gamemode, rt.disable_falling);
            client_framed
                .send(encode_player_abilities(flags, fly, walk, version))
                .await
                .map_err(ProxyError::Protocol)?;
        }
        LimboCommand::SendAbilities {
            flags,
            flying_speed,
            fov_modifier,
        } => {
            client_framed
                .send(encode_player_abilities(
                    flags,
                    flying_speed,
                    fov_modifier,
                    version,
                ))
                .await
                .map_err(ProxyError::Protocol)?;
        }
        LimboCommand::SendWorldTime {
            world_age,
            time_of_day,
            tick_day_time,
        } => {
            client_framed
                .send(encode_time_update(
                    world_age,
                    time_of_day,
                    tick_day_time,
                    version,
                ))
                .await
                .map_err(ProxyError::Protocol)?;
        }
        LimboCommand::WritePacket { packet_id, payload } => {
            client_framed
                .send(RawPacket::new(packet_id, payload))
                .await
                .map_err(ProxyError::Protocol)?;
        }
        other @ (LimboCommand::SendBossBar { .. }
        | LimboCommand::UpdateBossBar { .. }
        | LimboCommand::RemoveBossBar { .. }
        | LimboCommand::SetScoreboard { .. }
        | LimboCommand::RemoveScoreboard
        | LimboCommand::SendResourcePack { .. }
        | LimboCommand::RemoveResourcePack { .. }
        | LimboCommand::OpenInventory { .. }
        | LimboCommand::CloseInventory { .. }) => {
            apply_hud_or_inventory_command(client_framed, tracker, version, other, rt).await?;
        }
        LimboCommand::RefreshWorldChunk {
            world_id,
            chunk_x,
            chunk_z,
        } => {
            if world_id == rt.world_id_shared.load(Ordering::Relaxed) {
                if let Some(fresh_world) = session.limbo_manager.worlds().get_world(world_id) {
                    rt.world = fresh_world;
                }
                rt.chunk_streamer
                    .resend_if_loaded(
                        client_framed,
                        &rt.world,
                        ChunkPos::new(chunk_x, chunk_z),
                        version,
                    )
                    .await?;
            }
        }
        LimboCommand::BlockUpdate {
            world_id,
            x,
            y,
            z,
            block,
        } => {
            if world_id == rt.world_id_shared.load(Ordering::Relaxed) {
                if let Some(fresh_world) = session.limbo_manager.worlds().get_world(world_id) {
                    rt.world = fresh_world;
                }
                let chunk_pos = BlockPos::new(x, y, z).chunk_pos();
                if rt.chunk_streamer.is_loaded(chunk_pos) {
                    client_framed
                        .send(encode_virtual_block_update(version, x, y, z, block))
                        .await
                        .map_err(ProxyError::Protocol)?;
                    client_framed.flush().await.map_err(ProxyError::Protocol)?;
                }
            }
        }
        LimboCommand::RefreshWorldCommands { world_id } => {
            if world_id == rt.world_id_shared.load(Ordering::Relaxed) {
                let world_cmds = session.limbo_manager.worlds().world_commands(world_id);
                if announce_commands || !world_cmds.is_empty() {
                    send_declare_commands(
                        session,
                        client_framed,
                        profile,
                        &rt.current_server_label,
                        proto,
                        &world_cmds,
                        announce_commands,
                    )
                    .await?;
                    client_framed.flush().await.map_err(ProxyError::Protocol)?;
                }
            }
        }
        LimboCommand::SwitchWorld {
            world_id,
            spawn,
            gamemode,
        } => {
            transition_runtime_to_world(
                session,
                client_framed,
                profile,
                tracker,
                limiter,
                version,
                announce_commands,
                world_id,
                spawn,
                gamemode,
                rt,
            )
            .await?;
        }
        LimboCommand::PassLogin => {
            close_open_window_on_exit(client_framed, version, rt).await?;
            if let Some(next) = session.limbo_manager.pop_next_login_limbo(&profile.id) {
                if let Some(next_world) = session.limbo_manager.worlds().get_world(next.world_id) {
                    transition_runtime_to_world(
                        session,
                        client_framed,
                        profile,
                        tracker,
                        limiter,
                        version,
                        announce_commands,
                        next.world_id,
                        next_world.spawn_location(),
                        GameMode::Adventure,
                        rt,
                    )
                    .await?;
                    return Ok(None);
                }
            }
            return Ok(Some(LimboExitReason::ReleaseToServer(None)));
        }
        LimboCommand::ReleaseToServer(target) => {
            close_open_window_on_exit(client_framed, version, rt).await?;
            return Ok(Some(LimboExitReason::ReleaseToServer(target)));
        }
        LimboCommand::Disconnect(reason) => {
            let disc = create_disconnect_packet(ConnectionState::Play, proto, &reason);
            let _ = client_framed.send(disc).await;
            let _ = client_framed.flush().await;
            session
                .limbo_manager
                .dispatch_limbo_disconnect_async(profile.id)
                .await;
            return Ok(Some(LimboExitReason::Disconnected(reason)));
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_proxy_session_event(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    tracker: &SessionStateTracker,
    limiter: &mut ConnectionPacketLimiter,
    version: WorldVersion,
    announce_commands: bool,
    ev_opt: Option<PlayerSessionEvent>,
    rt: &mut SessionRuntime,
) -> Result<Option<LimboExitReason>, ProxyError> {
    let proto = version.protocol();
    match ev_opt {
        Some(PlayerSessionEvent::SendMessage(msg)) => {
            client_framed
                .send(create_system_chat_packet(&msg, proto))
                .await
                .map_err(ProxyError::Protocol)?;
        }
        Some(PlayerSessionEvent::SendJson(val)) => {
            client_framed
                .send(create_system_chat_packet_json(&val, proto))
                .await
                .map_err(ProxyError::Protocol)?;
        }
        Some(PlayerSessionEvent::SwitchServer(target)) => {
            close_open_window_on_exit(client_framed, version, rt).await?;
            return Ok(Some(LimboExitReason::ReleaseToServer(Some(target))));
        }
        Some(PlayerSessionEvent::Kick(reason)) => {
            let pkt = create_disconnect_packet(ConnectionState::Play, proto, &reason);
            return Ok(Some(
                send_disconnect_and_exit(session, client_framed, profile.id, pkt, reason).await,
            ));
        }
        Some(PlayerSessionEvent::KickRaw(raw)) => {
            let pkt = create_disconnect_packet_raw_json(ConnectionState::Play, proto, &raw);
            return Ok(Some(
                send_disconnect_and_exit(
                    session,
                    client_framed,
                    profile.id,
                    pkt,
                    "Kicked by proxy".into(),
                )
                .await,
            ));
        }
        Some(PlayerSessionEvent::Transfer { host, port }) => {
            if let Some(tr_id) = PacketRegistry::clientbound_transfer(proto, false) {
                let pkt = TransferPacket { host, port };
                client_framed
                    .send(RawPacket::new(tr_id, pkt.encode()))
                    .await
                    .map_err(ProxyError::Protocol)?;
            }
        }
        Some(PlayerSessionEvent::SendTitle {
            title,
            subtitle,
            fade_in,
            stay,
            fade_out,
        }) => {
            send_limbo_title_event(
                client_framed,
                proto,
                &title,
                subtitle.as_deref(),
                fade_in,
                stay,
                fade_out,
            )
            .await?;
        }
        Some(PlayerSessionEvent::SendActionBar(text)) => {
            if let Some(p) = create_actionbar_packet(&text, proto) {
                client_framed.send(p).await.map_err(ProxyError::Protocol)?;
            }
        }
        Some(PlayerSessionEvent::ClearTitles { reset_times }) => {
            if let Some(p) = create_clear_titles_packet(reset_times, proto) {
                client_framed.send(p).await.map_err(ProxyError::Protocol)?;
            }
        }
        Some(PlayerSessionEvent::EnterLimbo {
            world_id,
            spawn,
            gamemode,
        }) => {
            transition_runtime_to_world(
                session,
                client_framed,
                profile,
                tracker,
                limiter,
                version,
                announce_commands,
                world_id,
                spawn,
                gamemode,
                rt,
            )
            .await?;
        }
        Some(PlayerSessionEvent::ForwardPluginMessage { .. }) => {}
        None => {
            session
                .limbo_manager
                .dispatch_limbo_disconnect_async(profile.id)
                .await;
            return Err(ProxyError::Disconnected(
                "Session event channel closed in Limbo".into(),
            ));
        }
    }
    Ok(None)
}
