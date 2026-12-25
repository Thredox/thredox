use super::chunk_streamer::ChunkStreamer;
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{
    flip_legacy_joingame_dimension, flip_legacy_respawn_dimension, parse_client_settings_full,
    ConnectionPacketLimiter, SessionHandler,
};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use mc_limbo::{
    ability_flags_for_gamemode, encode_default_spawn_position, encode_finish_configuration,
    encode_join_game, encode_known_packs, encode_player_abilities, encode_registry_data_packets,
    encode_respawn, encode_set_health, encode_start_waiting_for_chunks,
    encode_synchronize_player_position, encode_time_update, encode_update_tags,
    encode_update_view_position, encode_upsert_self_player_info, Dimension, GameMode,
    JoinGameConfig, Location, ProfileProperty as LimboProfileProperty, VirtualWorld, WorldVersion,
};
use mc_protocol::brigadier::WireCommandNode;
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{serialize_command_graph, MinecraftCodec, PacketRegistry, RawPacket};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use uuid::Uuid;

pub(super) fn client_view_distance_from_tracker(tracker: &SessionStateTracker) -> Option<u8> {
    tracker
        .client_settings()
        .and_then(|bytes| parse_client_settings_full(&bytes))
        .map(|settings| {
            settings.view_distance.clamp(
                VirtualWorld::MIN_VIEW_DISTANCE as i8,
                VirtualWorld::MAX_VIEW_DISTANCE as i8,
            ) as u8
        })
}

pub(super) async fn cleanup_client_play_state(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    tracker: &SessionStateTracker,
    player_uuid: Uuid,
    proto: i32,
) -> Result<(), ProxyError> {
    tracker
        .cleanup_tablist(client_framed, proto, player_uuid)
        .await?;
    tracker.cleanup_hud(client_framed, proto).await?;
    tracker.cleanup_scoreboard(client_framed, proto).await?;
    tracker.reset_header_footer(client_framed, proto).await?;
    Ok(())
}

pub(super) async fn transition_play_to_config(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    proto: i32,
    client_ack: Duration,
) -> Result<(), ProxyError> {
    let start_id = PacketRegistry::clientbound_start_configuration(proto).ok_or_else(|| {
        ProxyError::Protocol(mc_protocol::ProtocolError::Custom(
            "Unsupported StartConfiguration protocol".into(),
        ))
    })?;
    let ack_id =
        PacketRegistry::serverbound_configuration_acknowledged(proto).ok_or_else(|| {
            ProxyError::Protocol(mc_protocol::ProtocolError::Custom(
                "Unsupported ConfigurationAcknowledged protocol".into(),
            ))
        })?;
    client_framed
        .send(RawPacket::new(start_id, Bytes::new()))
        .await
        .map_err(ProxyError::Protocol)?;

    let deadline = tokio::time::Instant::now() + client_ack;
    while tokio::time::Instant::now() < deadline {
        match timeout(Duration::from_secs(1), client_framed.next()).await {
            Ok(Some(Ok(pkt))) if pkt.id() == ack_id => return Ok(()),
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(e))) => return Err(ProxyError::Protocol(e)),
            Ok(None) => {
                return Err(ProxyError::Disconnected(
                    "Client closed before ConfigurationAcknowledged".into(),
                ))
            }
            Err(_) => {}
        }
    }
    Err(ProxyError::Disconnected(
        "Timed out waiting for ConfigurationAcknowledged".into(),
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_virtual_configuration_phase(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    tracker: &SessionStateTracker,
    world: &VirtualWorld,
    version: WorldVersion,
    cfg_timeout: Duration,
    limiter: &mut ConnectionPacketLimiter,
) -> Result<(), ProxyError> {
    let proto = version.protocol();
    if let Some(known_packs) = encode_known_packs(&[], version) {
        client_framed
            .feed(known_packs)
            .await
            .map_err(ProxyError::Protocol)?;
    }
    let reg_packets = encode_registry_data_packets(world, version)
        .map_err(|e| ProxyError::Protocol(mc_protocol::ProtocolError::Custom(e.to_string())))?;
    for pkt in reg_packets {
        client_framed
            .feed(pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    }
    if let Some(tags_pkt) = encode_update_tags(version, true) {
        client_framed
            .feed(tags_pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    }
    if let Some(finish_pkt) = encode_finish_configuration(version) {
        client_framed
            .feed(finish_pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    }
    client_framed.flush().await.map_err(ProxyError::Protocol)?;

    let ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
    let settings_id = PacketRegistry::serverbound_config_client_settings(proto);
    let plugin_msg_id = PacketRegistry::serverbound_config_plugin_message(proto);
    let deadline = tokio::time::Instant::now() + cfg_timeout;
    let sleep = tokio::time::sleep_until(deadline);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            biased;
            pkt_opt = client_framed.next() => {
                match pkt_opt {
                    Some(Ok(pkt)) => {
                        if !limiter.check_packet(&pkt) {
                            return Err(ProxyError::Disconnected(
                                "Exceeded packet rate limit during Limbo config".into(),
                            ));
                        }
                        if pkt.id() == settings_id {
                            crate::session::track_client_settings_with_event(
                                tracker,
                                Some(&session.registry),
                                &session.event_bus,
                                profile.id,
                                pkt.payload(),
                            )
                            .await;
                        } else if pkt.id() == plugin_msg_id {
                            crate::session::forge::config_bridge::handle_serverbound_config_plugin_message(
                                pkt,
                                proto,
                                "<limbo>",
                                &session.event_bus,
                                Some(tracker),
                                profile.id,
                            )
                            .await?;
                        } else if pkt.id() == ack_id {
                            return Ok(());
                        }
                    }
                    Some(Err(e)) => return Err(ProxyError::Protocol(e)),
                    None => {
                        return Err(ProxyError::Disconnected(
                            "Client disconnected during Limbo config phase".into(),
                        ))
                    }
                }
            }
            _ = &mut sleep => break,
        }
    }
    Err(ProxyError::Disconnected(
        "Timed out waiting for FinishConfigurationAck in Limbo".into(),
    ))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn send_virtual_world_entry(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    tracker: &SessionStateTracker,
    world: &VirtualWorld,
    world_id: i32,
    spawn: Location,
    gamemode: GameMode,
    disable_falling: bool,
    teleport_id: i32,
    version: WorldVersion,
    send_respawn_flip: bool,
    announce_commands: bool,
    streamer: &mut ChunkStreamer,
) -> Result<(), ProxyError> {
    let proto = version.protocol();
    let eff_vd = streamer.effective_view_distance();
    let cfg = JoinGameConfig {
        game_mode: gamemode,
        previous_game_mode: gamemode,
        view_distance: eff_vd,
        simulation_distance: eff_vd,
        ..JoinGameConfig::default()
    };

    let join = encode_join_game(&cfg, world, version)
        .map_err(|e| ProxyError::Protocol(mc_protocol::ProtocolError::Custom(e.to_string())))?;
    let use_safe_three_packet = proto <= 340
        && (tracker.connection_type().is_legacy_forge()
            || tracker
                .legacy_forge
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .uses_safe_three_packet_switch(proto));
    if send_respawn_flip && !version.has_configuration_state() {
        let respawn = encode_respawn(&cfg, world, version, 0)
            .map_err(|e| ProxyError::Protocol(mc_protocol::ProtocolError::Custom(e.to_string())))?;
        if use_safe_three_packet {
            let fake_respawn = flip_legacy_respawn_dimension(&respawn);
            for p in [join, fake_respawn, respawn] {
                client_framed.feed(p).await.map_err(ProxyError::Protocol)?;
            }
        } else {
            let client_join = if proto < 735 {
                flip_legacy_joingame_dimension(join.payload(), proto).map_or(join, |flipped| {
                    RawPacket::new(PacketRegistry::clientbound_game_join(proto), flipped)
                })
            } else {
                join
            };
            client_framed
                .feed(client_join)
                .await
                .map_err(ProxyError::Protocol)?;
            client_framed
                .feed(respawn)
                .await
                .map_err(ProxyError::Protocol)?;
        }
    } else {
        client_framed
            .feed(join)
            .await
            .map_err(ProxyError::Protocol)?;
    }
    if proto <= 340 {
        let _ = tracker
            .legacy_forge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_initial_join_game();
    }

    send_virtual_world_post_join(
        session,
        client_framed,
        profile,
        tracker,
        world,
        world_id,
        spawn,
        gamemode,
        disable_falling,
        teleport_id,
        version,
        announce_commands,
        streamer,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn send_virtual_world_post_join(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    tracker: &SessionStateTracker,
    world: &VirtualWorld,
    world_id: i32,
    spawn: Location,
    gamemode: GameMode,
    disable_falling: bool,
    teleport_id: i32,
    version: WorldVersion,
    announce_commands: bool,
    streamer: &mut ChunkStreamer,
) -> Result<(), ProxyError> {
    let proto = version.protocol();
    let props: Vec<LimboProfileProperty> = profile
        .properties
        .iter()
        .map(|p| LimboProfileProperty {
            name: p.name.clone(),
            value: p.value.clone(),
            signature: p.signature.clone(),
        })
        .collect();
    let upsert = encode_upsert_self_player_info(
        profile.id.into_bytes(),
        &profile.name,
        &props,
        gamemode,
        true,
        version,
    );
    client_framed
        .feed(upsert)
        .await
        .map_err(ProxyError::Protocol)?;
    if proto >= 47 {
        tracker.track_player(profile.id);
    } else {
        tracker.track_legacy_player(profile.name.clone());
    }

    if proto >= 765 {
        client_framed
            .feed(encode_start_waiting_for_chunks(version))
            .await
            .map_err(ProxyError::Protocol)?;
    }
    client_framed
        .feed(encode_default_spawn_position(
            world.dimension(),
            spawn.block_pos(),
            spawn.yaw,
            spawn.pitch,
            version,
        ))
        .await
        .map_err(ProxyError::Protocol)?;
    if let Some(view_pkt) = encode_update_view_position(spawn.chunk_pos(), version) {
        client_framed
            .feed(view_pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    }

    let world_cmds = session.limbo_manager.worlds().world_commands(world_id);
    if announce_commands || !world_cmds.is_empty() {
        send_declare_commands(
            session,
            client_framed,
            profile,
            "<limbo>",
            proto,
            &world_cmds,
            announce_commands,
        )
        .await?;
    }

    streamer
        .stream_initial_batch(client_framed, world, version)
        .await?;

    let (world_age, time_of_day, tick_day_time) = world.world_time();
    client_framed
        .feed(encode_time_update(
            world_age,
            time_of_day,
            tick_day_time,
            version,
        ))
        .await
        .map_err(ProxyError::Protocol)?;
    let (ability_flags, fly_speed, walk_speed) =
        ability_flags_for_gamemode(gamemode, disable_falling);
    client_framed
        .feed(encode_player_abilities(
            ability_flags,
            fly_speed,
            walk_speed,
            version,
        ))
        .await
        .map_err(ProxyError::Protocol)?;
    client_framed
        .feed(encode_set_health(20.0, 20, 5.0, version))
        .await
        .map_err(ProxyError::Protocol)?;
    client_framed
        .feed(encode_synchronize_player_position(
            spawn,
            teleport_id,
            false,
            false,
            version,
        ))
        .await
        .map_err(ProxyError::Protocol)?;
    Ok(())
}

pub(super) async fn send_in_limbo_world_respawn(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    prev_world: &VirtualWorld,
    next_world: &VirtualWorld,
    spawn: Location,
    gamemode: GameMode,
    effective_vd: i32,
    version: WorldVersion,
) -> Result<(), ProxyError> {
    let cfg = JoinGameConfig {
        game_mode: gamemode,
        previous_game_mode: gamemode,
        view_distance: effective_vd,
        simulation_distance: effective_vd,
        ..JoinGameConfig::default()
    };
    let proto = version.protocol();
    let needs_alt_swap = if proto < 735 {
        prev_world.dimension().legacy_id() == next_world.dimension().legacy_id()
    } else {
        prev_world.dimension().key() == next_world.dimension().key()
            || ((751..759).contains(&proto)
                && (prev_world.min_y() != next_world.min_y()
                    || prev_world.height() != next_world.height()))
    };
    if needs_alt_swap {
        let alt_dim = if matches!(next_world.dimension(), Dimension::Nether) {
            Dimension::Overworld
        } else {
            Dimension::Nether
        };
        if let Ok(alt_world) = VirtualWorld::new(alt_dim, spawn) {
            if let Ok(pkt) = encode_respawn(&cfg, &alt_world, version, 0) {
                client_framed
                    .send(pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
            }
        }
    }
    let pkt = encode_respawn(&cfg, next_world, version, 0)
        .map_err(|e| ProxyError::Protocol(mc_protocol::ProtocolError::Custom(e.to_string())))?;
    client_framed
        .send(pkt)
        .await
        .map_err(ProxyError::Protocol)?;
    Ok(())
}

pub(super) async fn send_declare_commands(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    current_server: &str,
    proto: i32,
    world_cmds: &[String],
    include_proxy_commands: bool,
) -> Result<(), ProxyError> {
    let Some(cmd_pkt_id) = PacketRegistry::clientbound_declare_commands(proto) else {
        return Ok(());
    };
    let root = WireCommandNode {
        flags: 0x00,
        children: Vec::new(),
        redirect: None,
        name: None,
        raw_argument_data: Bytes::new(),
    };
    let empty_tree = serialize_command_graph(&[root], 0);
    let res = crate::session::play_phase::clientbound::modern_and_commands::inject_permitted_declare_commands(
        session,
        &empty_tree,
        profile.id,
        &profile.name,
        current_server,
        proto,
        include_proxy_commands,
        world_cmds,
    )
    .await;
    if let Ok(payload) = res {
        client_framed
            .feed(RawPacket::new(cmd_pkt_id, payload))
            .await
            .map_err(ProxyError::Protocol)?;
    }
    Ok(())
}
