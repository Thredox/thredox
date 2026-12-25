pub mod chunk_streamer;
mod dispatch;
pub mod flood_guard;
pub mod handoff;
mod handoff_connect;
pub mod hooks;
mod inbound;
pub mod item_spec;
mod outbound;
mod outbound_hud;
pub mod session;
mod transition;
pub mod world_registry;
mod world_stream;

pub use chunk_streamer::{ChunkStreamer, DEFAULT_CHUNKS_PER_TICK, IMMEDIATE_SPAWN_RADIUS};
pub use flood_guard::LimboPacketLimiter;
pub use handoff::{
    enter_login_limbo, run_play_limbo_and_return, run_play_limbo_with_options, LoginLimboResult,
    PlayLimboOptions,
};
pub use hooks::{
    LimboCommand, LimboHookHandler, LimboHookKind, LimboSessionHandle, LoginLimboEntry,
    MAX_LIMBO_COMMAND_QUEUE_CAPACITY, MAX_LIMBO_RAW_PACKET_BYTES,
};
pub use item_spec::parse_limbo_item_spec;
pub use session::{run_limbo_session, LimboExitReason, LimboSessionConfig};
pub use world_registry::{
    LimboWorldRegistry, MAX_LIMBO_SCHEMATIC_BYTES, MAX_LIMBO_WORLDS, MAX_LIMBO_WORLD_COMMANDS,
    MAX_LIMBO_WORLD_HEIGHT,
};

use crate::registry::{PlayerSessionEvent, SessionRegistry};
use dashmap::DashMap;
use mc_limbo::{GameMode, Location};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc;
use uuid::Uuid;

struct RegisteredLimboSession {
    token: u64,
    handle: LimboSessionHandle,
}

/// RAII guard unregistering an active Limbo session when its runner exits.
pub(crate) struct LimboSessionGuard {
    uuid: Uuid,
    token: u64,
    sessions: Arc<DashMap<Uuid, RegisteredLimboSession>>,
    login_queues: Arc<DashMap<Uuid, VecDeque<LoginLimboEntry>>>,
    active_count: Arc<AtomicUsize>,
}

impl Drop for LimboSessionGuard {
    fn drop(&mut self) {
        self.login_queues.remove(&self.uuid);
        let removed = self
            .sessions
            .remove_if(&self.uuid, |_, entry| entry.token == self.token)
            .is_some();
        if removed {
            self.active_count.fetch_sub(1, Ordering::SeqCst);
            metrics::gauge!("thredox_limbo_active_sessions").decrement(1.0);
        }
    }
}

#[derive(Clone)]
struct KickLimboRule {
    owner: String,
    world_id: i32,
    message: Option<String>,
}

/// Coordinates virtual Limbo worlds, active Limbo sessions, login chains, and external hook callbacks.
pub struct LimboManager {
    worlds: Arc<LimboWorldRegistry>,
    sessions: Arc<DashMap<Uuid, RegisteredLimboSession>>,
    login_queues: Arc<DashMap<Uuid, VecDeque<LoginLimboEntry>>>,
    active_count: Arc<AtomicUsize>,
    next_token: AtomicU64,
    hooks: Arc<RwLock<Vec<Arc<dyn LimboHookHandler>>>>,
    player_kick_rules: Arc<DashMap<Uuid, KickLimboRule>>,
    global_kick_rule: Arc<RwLock<Option<KickLimboRule>>>,
}

impl Default for LimboManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LimboManager {
    /// Creates a new `LimboManager` with default world quotas and registers the Prometheus gauge.
    pub fn new() -> Self {
        Self::with_world_registry(Arc::new(LimboWorldRegistry::new()))
    }

    /// Creates a `LimboManager` backed by a custom `LimboWorldRegistry`.
    pub fn with_world_registry(worlds: Arc<LimboWorldRegistry>) -> Self {
        metrics::gauge!("thredox_limbo_active_sessions").increment(0.0);
        Self {
            worlds,
            sessions: Arc::new(DashMap::new()),
            login_queues: Arc::new(DashMap::new()),
            active_count: Arc::new(AtomicUsize::new(0)),
            next_token: AtomicU64::new(1),
            hooks: Arc::new(RwLock::new(Vec::new())),
            player_kick_rules: Arc::new(DashMap::new()),
            global_kick_rule: Arc::new(RwLock::new(None)),
        }
    }

    /// Returns the virtual world registry.
    pub fn worlds(&self) -> &Arc<LimboWorldRegistry> {
        &self.worlds
    }

    /// Registers a hook handler to receive pure Limbo callbacks.
    pub fn add_hook(&self, handler: Arc<dyn LimboHookHandler>) {
        let mut guard = self.hooks.write().unwrap_or_else(|e| e.into_inner());
        guard.push(handler);
    }

    /// Looks up the active `LimboSessionHandle` for `uuid`, if currently in Limbo.
    pub fn session(&self, uuid: &Uuid) -> Option<LimboSessionHandle> {
        self.sessions.get(uuid).map(|entry| entry.handle.clone())
    }

    /// Returns the number of currently active Limbo sessions.
    pub fn active_session_count(&self) -> usize {
        self.active_count.load(Ordering::SeqCst)
    }

    /// Registers an active Limbo session and returns an RAII guard + command receiver.
    pub(crate) fn register_session(
        &self,
        uuid: Uuid,
        world_id: Arc<AtomicI32>,
    ) -> (
        LimboSessionHandle,
        mpsc::Receiver<LimboCommand>,
        LimboSessionGuard,
    ) {
        let (cmd_tx, cmd_rx) = mpsc::channel(MAX_LIMBO_COMMAND_QUEUE_CAPACITY);
        let handle = LimboSessionHandle {
            uuid,
            world_id,
            cmd_tx,
            next_map_id: Arc::new(AtomicI32::new(1)),
        };
        let token = self.next_token.fetch_add(1, Ordering::SeqCst);
        let replaced = self
            .sessions
            .insert(
                uuid,
                RegisteredLimboSession {
                    token,
                    handle: handle.clone(),
                },
            )
            .is_some();
        if !replaced {
            self.active_count.fetch_add(1, Ordering::SeqCst);
            metrics::gauge!("thredox_limbo_active_sessions").increment(1.0);
        }

        let guard = LimboSessionGuard {
            uuid,
            token,
            sessions: Arc::clone(&self.sessions),
            login_queues: Arc::clone(&self.login_queues),
            active_count: Arc::clone(&self.active_count),
        };
        (handle, cmd_rx, guard)
    }

    /// Spawns a player into `world_id` (updating an active Limbo session or transitioning from Play).
    pub fn spawn_player(
        &self,
        registry: Option<&SessionRegistry>,
        uuid: Uuid,
        world_id: i32,
        spawn: Location,
        gamemode: GameMode,
    ) -> bool {
        if self.worlds.get_world(world_id).is_none() || !hooks::is_finite_location(spawn) {
            return false;
        }
        if let Some(handle) = self.session(&uuid) {
            return handle.switch_world(world_id, spawn, gamemode);
        }
        if let Some(reg) = registry {
            return reg.send_to_player(
                &uuid,
                PlayerSessionEvent::EnterLimbo {
                    world_id,
                    spawn,
                    gamemode,
                },
            );
        }
        false
    }

    fn broadcast_world_command(&self, world_id: i32, build_cmd: impl Fn() -> LimboCommand) {
        for entry in self.sessions.iter() {
            if entry.handle.world_id() == world_id {
                let _ = entry.handle.try_enqueue_command(build_cmd());
            }
        }
    }

    /// Notifies active sessions inside `world_id` to push an updated cached chunk.
    pub fn broadcast_world_chunk_refresh(&self, world_id: i32, chunk_x: i32, chunk_z: i32) {
        self.broadcast_world_command(world_id, || LimboCommand::RefreshWorldChunk {
            world_id,
            chunk_x,
            chunk_z,
        });
    }

    /// Broadcasts a lightweight single-block `BlockUpdate` delta to active viewers in `world_id`.
    pub fn broadcast_world_block_update(
        &self,
        world_id: i32,
        x: i32,
        y: i32,
        z: i32,
        block: mc_limbo::VirtualBlock,
    ) {
        self.broadcast_world_command(world_id, || LimboCommand::BlockUpdate {
            world_id,
            x,
            y,
            z,
            block,
        });
    }

    /// Notifies active sessions inside `world_id` to refresh their `DeclareCommands` tree.
    pub fn broadcast_world_commands_refresh(&self, world_id: i32) {
        self.broadcast_world_command(world_id, || LimboCommand::RefreshWorldCommands { world_id });
    }

    /// Configures a per-player Limbo redirect rule triggered when the player is kicked from a backend.
    pub fn set_player_kick_rule(
        &self,
        owner: &str,
        uuid: Uuid,
        world_id: i32,
        message: Option<String>,
    ) -> bool {
        if world_id <= 0 {
            self.player_kick_rules.remove(&uuid);
            return true;
        }
        if self.worlds.get_world(world_id).is_none() {
            return false;
        }
        self.player_kick_rules.insert(
            uuid,
            KickLimboRule {
                owner: owner.to_string(),
                world_id,
                message,
            },
        );
        true
    }

    /// Removes any per-player kick-to-Limbo rule registered for `uuid`.
    pub fn clear_player_kick_rule(&self, uuid: &Uuid) {
        self.player_kick_rules.remove(uuid);
    }

    /// Configures a global Limbo redirect rule triggered when any player is kicked from a backend.
    pub fn set_global_kick_rule(
        &self,
        owner: &str,
        world_id: i32,
        message: Option<String>,
    ) -> bool {
        let mut guard = self
            .global_kick_rule
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if world_id <= 0 {
            *guard = None;
            return true;
        }
        if self.worlds.get_world(world_id).is_none() {
            return false;
        }
        *guard = Some(KickLimboRule {
            owner: owner.to_string(),
            world_id,
            message,
        });
        true
    }

    /// Removes all kick-to-Limbo rules registered by `owner` (used during plugin unload/reload).
    pub fn clear_kick_rules_by_owner(&self, owner: &str) {
        self.player_kick_rules.retain(|_, rule| rule.owner != owner);
        let mut guard = self
            .global_kick_rule
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(rule) = guard.as_ref() {
            if rule.owner == owner {
                *guard = None;
            }
        }
    }

    pub(super) fn hooks_snapshot(&self) -> Vec<Arc<dyn LimboHookHandler>> {
        self.hooks.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
}
