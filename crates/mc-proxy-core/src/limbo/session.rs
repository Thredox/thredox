use super::chunk_streamer::{ChunkStreamer, DEFAULT_CHUNKS_PER_TICK};
use super::flood_guard::LimboPacketLimiter;
use super::inbound::handle_inbound_play_packet;
use super::outbound::{
    apply_limbo_command, drain_pending_commands, handle_proxy_session_event, SessionRuntime,
};
use super::world_stream::{
    cleanup_client_play_state, client_view_distance_from_tracker, run_virtual_configuration_phase,
    send_virtual_world_entry, transition_play_to_config,
};
use super::LimboCommand;
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::registry::PlayerSessionEvent;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{create_disconnect_packet, ConnectionPacketLimiter, SessionHandler};
use futures_util::{SinkExt, StreamExt};
use mc_limbo::{encode_play_keep_alive, GameMode, Location, WorldVersion};
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{ConnectionState, MinecraftCodec};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;
use tokio_util::codec::Framed;
use tracing::warn;

/// Configuration parameters for launching a virtual Limbo session.
#[derive(Debug, Clone)]
pub struct LimboSessionConfig {
    pub world_id: i32,
    pub spawn: Location,
    pub gamemode: GameMode,
    pub protocol_version: i32,
    pub from_play: bool,
    pub keepalive_interval: Option<Duration>,
    pub entry_message: Option<String>,
}

/// Terminal outcome of `run_limbo_session`, signaling either server handoff or disconnect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimboExitReason {
    ReleaseToServer(Option<String>),
    Disconnected(String),
}

/// Drives a standalone virtual Limbo session for Minecraft `1.7.2`–`26.3`.
#[allow(clippy::too_many_arguments)]
pub async fn run_limbo_session(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    tracker: &SessionStateTracker,
    limbo_cfg: LimboSessionConfig,
    limiter: &mut ConnectionPacketLimiter,
    session_rx: &mut mpsc::Receiver<PlayerSessionEvent>,
    world_id_shared: Arc<AtomicI32>,
    cmd_rx: &mut mpsc::Receiver<LimboCommand>,
) -> Result<LimboExitReason, ProxyError> {
    let proto = limbo_cfg.protocol_version;
    let version = WorldVersion::from_protocol(proto)
        .map_err(|e| ProxyError::Protocol(mc_protocol::ProtocolError::Custom(e.to_string())))?;
    let initial_world = session
        .limbo_manager
        .worlds()
        .get_world(limbo_cfg.world_id)
        .ok_or_else(|| ProxyError::Disconnected("Target Limbo world not found".into()))?;

    client_framed.codec_mut().set_intercept_ids(None);
    client_framed.codec_mut().set_passthrough(false);
    let comp_threshold = client_framed.codec().compression_threshold();

    let cfg_snap = session.config.load();
    let read_timeout = match cfg_snap.security.read_timeout_secs {
        0 => None,
        secs => Some(Duration::from_secs(secs)),
    };
    let login_timeout = Duration::from_secs(cfg_snap.security.login_timeout_secs.max(5));
    let keepalive_interval = limbo_cfg.keepalive_interval.unwrap_or_else(|| {
        read_timeout.map_or(Duration::from_secs(5), |rt| {
            (rt / 3).clamp(Duration::from_millis(250), Duration::from_secs(5))
        })
    });
    let announce_commands = cfg_snap.announce_proxy_commands;
    let transition_client_ack =
        crate::session::config_phase::TransitionTimeouts::from_handshake_timeout(
            cfg_snap.security.handshake_timeout_secs,
        )
        .client_ack();
    drop(cfg_snap);

    let initial_client_vd = client_view_distance_from_tracker(tracker);
    let initial_falling_disabled = initial_world.disable_falling();
    let chunk_streamer = ChunkStreamer::new(
        limbo_cfg.spawn.chunk_pos(),
        &initial_world,
        initial_client_vd,
        DEFAULT_CHUNKS_PER_TICK,
        comp_threshold,
    );

    let mut rt = SessionRuntime {
        world: initial_world,
        world_id_shared,
        loc: limbo_cfg.spawn,
        falling_anchor: limbo_cfg.spawn,
        disable_falling: initial_falling_disabled,
        last_on_ground: false,
        gamemode: limbo_cfg.gamemode,
        teleport_id: 1,
        next_ka_id: 1,
        last_ka_sent: None,
        current_server_label: "<limbo>".to_string(),
        read_timeout,
        login_timeout,
        last_client_activity: Instant::now(),
        chunk_streamer,
        limbo_limiter: LimboPacketLimiter::new(),
        last_command_time: None,
        failed_command_attempts: 0,
        last_tab_complete_time: None,
        failed_tab_attempts: 0,
        active_scoreboard_entries: Vec::new(),
        scoreboard_created: false,
        open_window_id: None,
        open_container_state_id: 0,
    };

    if limbo_cfg.from_play {
        if proto < 47 {
            tracker.track_legacy_player(profile.name.clone());
        }
        cleanup_client_play_state(client_framed, tracker, profile.id, proto).await?;
    }

    if version.has_configuration_state() {
        if limbo_cfg.from_play {
            transition_play_to_config(client_framed, proto, transition_client_ack).await?;
        }
        run_virtual_configuration_phase(
            session,
            client_framed,
            profile,
            tracker,
            &rt.world,
            version,
            login_timeout,
            limiter,
        )
        .await?;
        if let Some(updated_vd) = client_view_distance_from_tracker(tracker) {
            rt.chunk_streamer
                .set_client_view_distance(&rt.world, updated_vd);
        }
        send_virtual_world_entry(
            session,
            client_framed,
            profile,
            tracker,
            &rt.world,
            limbo_cfg.world_id,
            rt.loc,
            rt.gamemode,
            rt.disable_falling,
            rt.teleport_id,
            version,
            false,
            announce_commands,
            &mut rt.chunk_streamer,
        )
        .await?;
    } else {
        send_virtual_world_entry(
            session,
            client_framed,
            profile,
            tracker,
            &rt.world,
            limbo_cfg.world_id,
            rt.loc,
            rt.gamemode,
            rt.disable_falling,
            rt.teleport_id,
            version,
            limbo_cfg.from_play,
            announce_commands,
            &mut rt.chunk_streamer,
        )
        .await?;
    }
    rt.teleport_id = rt.teleport_id.wrapping_add(1).max(1);
    client_framed.flush().await.map_err(ProxyError::Protocol)?;

    let spawn_wid = rt.world_id_shared.load(Ordering::Relaxed);
    session
        .limbo_manager
        .dispatch_limbo_spawn_async(profile.id, spawn_wid)
        .await;
    if let Some(ref msg) = limbo_cfg.entry_message {
        if !msg.is_empty() {
            let text = crate::text_component::TextComponent::to_legacy_string(msg);
            client_framed
                .send(crate::session::create_system_chat_packet(&text, proto))
                .await
                .map_err(ProxyError::Protocol)?;
            client_framed.flush().await.map_err(ProxyError::Protocol)?;
        }
    }
    if let Some(exit) = drain_pending_commands(
        session,
        client_framed,
        profile,
        tracker,
        limiter,
        version,
        announce_commands,
        cmd_rx,
        &mut rt,
    )
    .await?
    {
        return Ok(exit);
    }

    let mut keepalive_ticker = tokio::time::interval(keepalive_interval);
    keepalive_ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    keepalive_ticker.tick().await;

    let mut chunk_ticker = tokio::time::interval(Duration::from_millis(50));
    chunk_ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    chunk_ticker.tick().await;

    loop {
        let has_pending_chunks = rt.chunk_streamer.has_pending();
        tokio::select! {
            cmd_opt = cmd_rx.recv() => {
                let Some(cmd) = cmd_opt else {
                    session.limbo_manager.dispatch_limbo_disconnect_async(profile.id).await;
                    return Ok(LimboExitReason::Disconnected("Limbo command channel closed".into()));
                };
                if let Some(exit) = apply_limbo_command(
                    session, client_framed, profile, tracker, limiter, version, announce_commands, cmd, &mut rt,
                ).await? {
                    return Ok(exit);
                }
            }
            ev_opt = session_rx.recv() => {
                if let Some(exit) = handle_proxy_session_event(
                    session, client_framed, profile, tracker, limiter, version, announce_commands, ev_opt, &mut rt,
                ).await? {
                    return Ok(exit);
                }
            }
            pkt_res = client_framed.next() => {
                match pkt_res {
                    Some(Ok(pkt)) => {
                        rt.last_client_activity = Instant::now();
                        if !limiter.check_packet(&pkt) || !rt.limbo_limiter.check_packet(&pkt) {
                            let kick = create_disconnect_packet(ConnectionState::Play, proto, "Exceeded packet rate limit");
                            let _ = client_framed.send(kick).await;
                            let _ = client_framed.flush().await;
                            session.limbo_manager.dispatch_limbo_disconnect_async(profile.id).await;
                            return Err(ProxyError::Disconnected("Exceeded packet rate limit in Limbo".into()));
                        }
                        if let Some(exit) = handle_inbound_play_packet(
                            session, client_framed, profile, tracker, version, pkt, &mut rt,
                        ).await? {
                            return Ok(exit);
                        }
                    }
                    Some(Err(e)) => {
                        session.limbo_manager.dispatch_limbo_disconnect_async(profile.id).await;
                        return Err(ProxyError::Protocol(e));
                    }
                    None => {
                        session.limbo_manager.dispatch_limbo_disconnect_async(profile.id).await;
                        return Err(ProxyError::Disconnected("Client disconnected in Limbo".into()));
                    }
                }
            }
            _ = async {
                if has_pending_chunks {
                    chunk_ticker.tick().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                rt.chunk_streamer
                    .tick_pending(client_framed, &rt.world, version)
                    .await?;
            }
            _ = keepalive_ticker.tick() => {
                if let Some(read_timeout) = rt.read_timeout {
                    let ka_timed_out = rt
                        .last_ka_sent
                        .is_some_and(|(_, sent_at)| sent_at.elapsed() >= read_timeout);
                    if ka_timed_out || rt.last_client_activity.elapsed() >= read_timeout {
                        warn!(player = %profile.name, "Limbo session read timeout elapsed; disconnecting");
                        session.limbo_manager.dispatch_limbo_disconnect_async(profile.id).await;
                        let disc = create_disconnect_packet(ConnectionState::Play, proto, "Timed out");
                        let _ = client_framed.send(disc).await;
                        let _ = client_framed.flush().await;
                        return Err(ProxyError::Disconnected("Limbo read timeout".into()));
                    }
                }
                if rt.last_ka_sent.is_none() {
                    let ka_id = rt.next_ka_id;
                    rt.next_ka_id = rt.next_ka_id.wrapping_add(1).max(1);
                    rt.last_ka_sent = Some((ka_id, Instant::now()));
                    client_framed
                        .send(encode_play_keep_alive(ka_id, version))
                        .await
                        .map_err(ProxyError::Protocol)?;
                }
            }
        }

        if let Some(exit) = drain_pending_commands(
            session,
            client_framed,
            profile,
            tracker,
            limiter,
            version,
            announce_commands,
            cmd_rx,
            &mut rt,
        )
        .await?
        {
            return Ok(exit);
        }
    }
}
