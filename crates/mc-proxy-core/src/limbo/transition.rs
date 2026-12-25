use super::outbound::SessionRuntime;
use super::outbound_hud::close_open_window_on_exit;
use super::world_stream::{
    cleanup_client_play_state, client_view_distance_from_tracker, run_virtual_configuration_phase,
    send_in_limbo_world_respawn, send_virtual_world_entry, send_virtual_world_post_join,
    transition_play_to_config,
};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{ConnectionPacketLimiter, SessionHandler};
use futures_util::SinkExt;
use mc_limbo::{GameMode, Location, VirtualWorld, WorldVersion};
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::MinecraftCodec;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;
use tracing::debug;

/// Transitions an active Limbo session from its current virtual world into `world_id`.
///
/// On `1.20.2+` (`protocol >= 764`), cleanly exits Play into Configuration via
/// `StartConfiguration -> ConfigurationAcknowledged`, synchronizes the target world's registries
/// and tags, and re-enters Play with a single `JoinGame`. On older protocols, unloads tracked
/// chunks and issues dimension-safe `Respawn` packets without re-emitting `JoinGame` mid-Play.
#[allow(clippy::too_many_arguments)]
pub(super) async fn transition_runtime_to_world(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    tracker: &SessionStateTracker,
    limiter: &mut ConnectionPacketLimiter,
    version: WorldVersion,
    announce_commands: bool,
    world_id: i32,
    spawn: Location,
    gamemode: GameMode,
    rt: &mut SessionRuntime,
) -> Result<(), ProxyError> {
    let Some(next_world) = session.limbo_manager.worlds().get_world(world_id) else {
        debug!(world_id, "Ignoring transition to unknown Limbo world");
        return Ok(());
    };
    close_open_window_on_exit(client_framed, version, rt).await?;

    let proto = version.protocol();
    let res: Result<(), ProxyError> = async {
        cleanup_client_play_state(client_framed, tracker, profile.id, proto).await?;
        rt.scoreboard_created = false;
        rt.active_scoreboard_entries.clear();
        rt.last_client_activity = Instant::now();

        if version.has_configuration_state() {
            // transition_play_to_config drains all in-flight pre-Ack Play packets before Configuration.
            rt.last_ka_sent = None;
            let client_ack =
                crate::session::config_phase::TransitionTimeouts::from_handshake_timeout(
                    session.config.load().security.handshake_timeout_secs,
                )
                .client_ack();
            transition_play_to_config(client_framed, proto, client_ack).await?;
            let _ = apply_target_world_state(rt, next_world, world_id, spawn, gamemode);

            run_virtual_configuration_phase(
                session,
                client_framed,
                profile,
                tracker,
                &rt.world,
                version,
                rt.login_timeout,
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
                world_id,
                spawn,
                gamemode,
                rt.disable_falling,
                rt.teleport_id,
                version,
                false,
                announce_commands,
                &mut rt.chunk_streamer,
            )
            .await?;
        } else {
            rt.chunk_streamer.unload_all(client_framed, version).await?;
            let prev_world = apply_target_world_state(rt, next_world, world_id, spawn, gamemode);

            send_in_limbo_world_respawn(
                client_framed,
                &prev_world,
                &rt.world,
                spawn,
                gamemode,
                rt.chunk_streamer.effective_view_distance(),
                version,
            )
            .await?;
            send_virtual_world_post_join(
                session,
                client_framed,
                profile,
                tracker,
                &rt.world,
                world_id,
                spawn,
                gamemode,
                rt.disable_falling,
                rt.teleport_id,
                version,
                announce_commands,
                &mut rt.chunk_streamer,
            )
            .await?;
        }

        client_framed.flush().await.map_err(ProxyError::Protocol)?;
        rt.teleport_id = rt.teleport_id.wrapping_add(1).max(1);
        rt.last_client_activity = Instant::now();
        Ok(())
    }
    .await;

    if let Err(err) = res {
        session
            .limbo_manager
            .dispatch_limbo_disconnect_async(profile.id)
            .await;
        return Err(err);
    }

    session
        .limbo_manager
        .dispatch_limbo_spawn_async(profile.id, world_id)
        .await;
    Ok(())
}

fn apply_target_world_state(
    rt: &mut SessionRuntime,
    next_world: Arc<VirtualWorld>,
    world_id: i32,
    spawn: Location,
    gamemode: GameMode,
) -> Arc<VirtualWorld> {
    let prev_world = std::mem::replace(&mut rt.world, next_world);
    rt.loc = spawn;
    rt.falling_anchor = spawn;
    rt.disable_falling = rt.world.disable_falling();
    rt.gamemode = gamemode;
    rt.world_id_shared.store(world_id, Ordering::Relaxed);
    rt.chunk_streamer
        .reset_for_world(spawn.chunk_pos(), &rt.world);
    prev_world
}
