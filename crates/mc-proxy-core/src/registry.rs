use dashmap::DashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use uuid::Uuid;

/// Bounded capacity for per-session `PlayerSessionEvent` internal channels.
pub const MAX_INTERNAL_QUEUE_CAPACITY: usize = 4096;

#[derive(Debug, Clone)]
pub enum PlayerSessionEvent {
    SendMessage(String),
    SendJson(serde_json::Value),
    SwitchServer(String),
    Kick(String),
    KickRaw(String),
    ForwardPluginMessage {
        channel: String,
        data: Vec<u8>,
    },
    Transfer {
        host: String,
        port: u16,
    },
    SendTitle {
        title: String,
        subtitle: Option<String>,
        fade_in: Option<i32>,
        stay: Option<i32>,
        fade_out: Option<i32>,
    },
    SendActionBar(String),
    ClearTitles {
        reset_times: bool,
    },
    EnterLimbo {
        world_id: i32,
        spawn: mc_limbo::Location,
        gamemode: mc_limbo::GameMode,
    },
}

#[derive(Debug, Clone)]
pub struct PlayerInfo {
    pub uuid: Uuid,
    pub username: String,
    pub current_server: String,
    pub client_addr: SocketAddr,
    pub ping_ms: u64,
}

#[derive(Clone)]
struct RegisteredPlayer {
    session_id: u64,
    info: PlayerInfo,
    allow_server_listings: bool,
}

struct RegisteredSender {
    session_id: u64,
    tx: mpsc::Sender<PlayerSessionEvent>,
}

struct RegisteredLocale {
    session_id: u64,
    locale: String,
}

struct RegisteredProtocol {
    session_id: u64,
    protocol_version: i32,
}

/// Outcome of atomically attempting to acquire an active session slot in `SessionRegistry`.
#[derive(Debug)]
pub enum AcquireSessionOutcome {
    Acquired {
        session_id: u64,
        session_rx: mpsc::Receiver<PlayerSessionEvent>,
    },
    ReplacedExisting {
        session_id: u64,
        session_rx: mpsc::Receiver<PlayerSessionEvent>,
        kicked_sender: Option<mpsc::Sender<PlayerSessionEvent>>,
        kicked_locale: Option<String>,
    },
    AlreadyConnected,
}

/// RAII guard that removes a registered session slot if dropped before explicit handoff/teardown.
pub struct RegisteredSessionGuard {
    registry: Arc<SessionRegistry>,
    uuid: Uuid,
    session_id: u64,
    armed: bool,
}

impl RegisteredSessionGuard {
    pub fn new(registry: Arc<SessionRegistry>, uuid: Uuid, session_id: u64) -> Self {
        Self {
            registry,
            uuid,
            session_id,
            armed: true,
        }
    }

    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RegisteredSessionGuard {
    fn drop(&mut self) {
        if self.armed {
            self.registry
                .unregister_if_matches(&self.uuid, self.session_id);
        }
    }
}

/// Global registry tracking all currently connected players and their communication channels.
#[derive(Clone)]
pub struct SessionRegistry {
    next_session_id: Arc<AtomicU64>,
    mutation_lock: Arc<Mutex<()>>,
    players: Arc<DashMap<Uuid, RegisteredPlayer>>,
    senders: Arc<DashMap<Uuid, RegisteredSender>>,
    locales: Arc<DashMap<Uuid, RegisteredLocale>>,
    protocols: Arc<DashMap<Uuid, RegisteredProtocol>>,
}

impl Default for SessionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self {
            next_session_id: Arc::new(AtomicU64::new(1)),
            mutation_lock: Arc::new(Mutex::new(())),
            players: Arc::new(DashMap::new()),
            senders: Arc::new(DashMap::new()),
            locales: Arc::new(DashMap::new()),
            protocols: Arc::new(DashMap::new()),
        }
    }

    fn insert_session_locked(
        &self,
        info: PlayerInfo,
        tx: Option<mpsc::Sender<PlayerSessionEvent>>,
        protocol_version: i32,
    ) -> (u64, bool) {
        let session_id = self.next_session_id.fetch_add(1, Ordering::Relaxed);
        let uuid = info.uuid;
        let replaced = self
            .players
            .insert(
                uuid,
                RegisteredPlayer {
                    session_id,
                    info,
                    allow_server_listings: true,
                },
            )
            .is_some();
        if let Some(sender) = tx {
            self.senders.insert(
                uuid,
                RegisteredSender {
                    session_id,
                    tx: sender,
                },
            );
        }
        if replaced {
            self.locales.remove(&uuid);
            self.protocols.remove(&uuid);
        } else {
            metrics::gauge!("active_connections").increment(1.0);
        }
        if protocol_version > 0 {
            self.protocols.insert(
                uuid,
                RegisteredProtocol {
                    session_id,
                    protocol_version,
                },
            );
        }
        (session_id, replaced)
    }

    /// Atomically reserves a session slot for `info.uuid` (checking both UUID and username),
    /// kicking and replacing an existing session only when `allow_kick_existing` is true.
    pub fn try_acquire_session(
        &self,
        info: PlayerInfo,
        protocol_version: i32,
        allow_kick_existing: bool,
    ) -> AcquireSessionOutcome {
        let _guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        let uuid = info.uuid;

        let has_username_collision = self.players.iter().any(|entry| {
            *entry.key() != uuid && entry.info.username.eq_ignore_ascii_case(&info.username)
        });
        if has_username_collision {
            return AcquireSessionOutcome::AlreadyConnected;
        }

        let existing_sid = self.players.get(&uuid).map(|entry| entry.session_id);
        if let Some(old_sid) = existing_sid {
            if !allow_kick_existing {
                return AcquireSessionOutcome::AlreadyConnected;
            }

            let kicked_sender = self
                .senders
                .remove_if(&uuid, |_, entry| entry.session_id == old_sid)
                .map(|(_, entry)| entry.tx);
            let kicked_locale = self
                .locales
                .remove_if(&uuid, |_, entry| entry.session_id == old_sid)
                .map(|(_, entry)| entry.locale);

            let (tx, rx) = mpsc::channel(MAX_INTERNAL_QUEUE_CAPACITY);
            let (session_id, _) = self.insert_session_locked(info, Some(tx), protocol_version);
            return AcquireSessionOutcome::ReplacedExisting {
                session_id,
                session_rx: rx,
                kicked_sender,
                kicked_locale,
            };
        }

        let (tx, rx) = mpsc::channel(MAX_INTERNAL_QUEUE_CAPACITY);
        let (session_id, _) = self.insert_session_locked(info, Some(tx), protocol_version);
        AcquireSessionOutcome::Acquired {
            session_id,
            session_rx: rx,
        }
    }

    /// Registers a player without an event channel and returns its unique monotonic `session_id`.
    pub fn register(&self, info: PlayerInfo) -> u64 {
        let _guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.insert_session_locked(info, None, 0).0
    }

    /// Registers a player session with its event channel and returns its unique monotonic `session_id`.
    pub fn register_session(&self, info: PlayerInfo, tx: mpsc::Sender<PlayerSessionEvent>) -> u64 {
        let _guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.insert_session_locked(info, Some(tx), 0).0
    }

    /// Registers a player session along with its negotiated client protocol version.
    pub fn register_session_with_protocol(
        &self,
        info: PlayerInfo,
        protocol_version: i32,
        tx: mpsc::Sender<PlayerSessionEvent>,
    ) -> u64 {
        let _guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.insert_session_locked(info, Some(tx), protocol_version)
            .0
    }

    /// Unregisters a session only when the currently stored `session_id` matches the caller's token.
    /// Prevents a tearing-down duplicate session from deleting a newly registered active session.
    pub fn unregister_if_matches(&self, uuid: &Uuid, session_id: u64) -> Option<PlayerInfo> {
        let _guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.senders
            .remove_if(uuid, |_, entry| entry.session_id == session_id);
        self.locales
            .remove_if(uuid, |_, entry| entry.session_id == session_id);
        self.protocols
            .remove_if(uuid, |_, entry| entry.session_id == session_id);
        let removed = self
            .players
            .remove_if(uuid, |_, entry| entry.session_id == session_id)
            .map(|(_, entry)| entry.info);
        if removed.is_some() {
            metrics::gauge!("active_connections").decrement(1.0);
        }
        removed
    }

    pub fn unregister(&self, uuid: &Uuid) -> Option<PlayerInfo> {
        let _guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.senders.remove(uuid);
        self.locales.remove(uuid);
        self.protocols.remove(uuid);
        let removed = self.players.remove(uuid).map(|(_, entry)| entry.info);
        if removed.is_some() {
            metrics::gauge!("active_connections").decrement(1.0);
        }
        removed
    }

    /// Returns the active monotonic session identifier for `uuid`, if currently registered.
    pub fn session_id_for(&self, uuid: &Uuid) -> Option<u64> {
        self.players.get(uuid).map(|entry| entry.session_id)
    }

    /// Records or updates the client protocol version associated with an active player UUID.
    pub fn update_protocol_version(&self, uuid: &Uuid, protocol_version: i32) -> bool {
        if protocol_version <= 0 {
            return false;
        }
        let _guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        let session_id = self.players.get(uuid).map_or(0, |entry| entry.session_id);
        self.protocols.insert(
            *uuid,
            RegisteredProtocol {
                session_id,
                protocol_version,
            },
        );
        true
    }

    /// Returns the recorded protocol version for `uuid`, if available.
    pub fn get_protocol_version(&self, uuid: &Uuid) -> Option<i32> {
        self.protocols.get(uuid).map(|v| v.protocol_version)
    }

    pub fn update_locale(&self, uuid: &Uuid, locale: impl Into<String>) -> bool {
        let raw = locale.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return false;
        }
        let _guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        let session_id = self.players.get(uuid).map_or(0, |entry| entry.session_id);
        self.locales.insert(
            *uuid,
            RegisteredLocale {
                session_id,
                locale: trimmed.to_string(),
            },
        );
        true
    }

    pub fn get_locale(&self, uuid: &Uuid) -> Option<String> {
        self.locales.get(uuid).map(|v| v.locale.clone())
    }

    pub fn update_server(&self, uuid: &Uuid, new_server: String) -> bool {
        let _guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut entry) = self.players.get_mut(uuid) {
            entry.info.current_server = new_server;
            true
        } else {
            false
        }
    }

    /// Updates `current_server` only when `uuid` is still bound to `session_id`.
    pub fn update_server_if_matches(
        &self,
        uuid: &Uuid,
        session_id: u64,
        new_server: String,
    ) -> bool {
        let _guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut entry) = self.players.get_mut(uuid) {
            if entry.session_id == session_id {
                entry.info.current_server = new_server;
                return true;
            }
        }
        false
    }

    pub fn update_ping(&self, uuid: &Uuid, ping_ms: u64) -> bool {
        if let Some(mut entry) = self.players.get_mut(uuid) {
            entry.info.ping_ms = ping_ms;
            true
        } else {
            false
        }
    }

    /// Updates whether the player permits appearing in Server List Ping player samples.
    pub fn update_allow_server_listings(&self, uuid: &Uuid, allowed: bool) -> bool {
        let _guard = self.mutation_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut entry) = self.players.get_mut(uuid) {
            entry.allow_server_listings = allowed;
            true
        } else {
            false
        }
    }

    /// Returns `true` if `uuid` allows appearing in Server List Ping player samples.
    pub fn allows_server_listings(&self, uuid: &Uuid) -> bool {
        self.players
            .get(uuid)
            .is_none_or(|entry| entry.allow_server_listings)
    }

    pub fn get_by_uuid(&self, uuid: &Uuid) -> Option<PlayerInfo> {
        self.players.get(uuid).map(|v| v.info.clone())
    }

    pub fn get_by_username(&self, username: &str) -> Option<PlayerInfo> {
        self.players
            .iter()
            .find(|entry| entry.info.username.eq_ignore_ascii_case(username))
            .map(|entry| entry.info.clone())
    }

    pub fn send_to_player(&self, uuid: &Uuid, event: PlayerSessionEvent) -> bool {
        let Some(sender) = self.senders.get(uuid) else {
            return false;
        };
        match sender.tx.try_send(event) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    player_uuid = %uuid,
                    capacity = MAX_INTERNAL_QUEUE_CAPACITY,
                    "Session event queue full; dropping event for slow consumer"
                );
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    pub fn send_to_username(&self, username: &str, event: PlayerSessionEvent) -> bool {
        if let Some(player) = self.get_by_username(username) {
            self.send_to_player(&player.uuid, event)
        } else {
            false
        }
    }

    pub fn broadcast(&self, event: PlayerSessionEvent) {
        for entry in self.senders.iter() {
            if let Err(mpsc::error::TrySendError::Full(_)) = entry.tx.try_send(event.clone()) {
                tracing::warn!(
                    player_uuid = %entry.key(),
                    capacity = MAX_INTERNAL_QUEUE_CAPACITY,
                    "Session event queue full during broadcast; dropping event for slow consumer"
                );
            }
        }
    }

    pub fn broadcast_to_server(&self, server: &str, event: PlayerSessionEvent) {
        for p in self.players_on_server(server) {
            self.send_to_player(&p.uuid, event.clone());
        }
    }

    pub fn online_count(&self) -> usize {
        self.players.len()
    }

    pub fn all_players(&self) -> Vec<PlayerInfo> {
        self.players
            .iter()
            .map(|entry| entry.info.clone())
            .collect()
    }

    /// Returns online players who allow their presence to be listed in Server List Ping samples.
    pub fn sampleable_players(&self) -> Vec<PlayerInfo> {
        self.players
            .iter()
            .filter(|entry| entry.allow_server_listings)
            .map(|entry| entry.info.clone())
            .collect()
    }

    pub fn players_on_server(&self, server: &str) -> Vec<PlayerInfo> {
        self.players
            .iter()
            .filter(|entry| entry.info.current_server == server)
            .map(|entry| entry.info.clone())
            .collect()
    }

    /// Forwards a plugin message to destination server(s) via active player connections.
    pub fn forward_to_server(&self, server: &str, channel: String, data: Vec<u8>) {
        if server.eq_ignore_ascii_case("ALL") || server.eq_ignore_ascii_case("ONLINE") {
            let mut visited_servers = std::collections::HashSet::new();
            for p in self.players.iter() {
                if visited_servers.insert(p.info.current_server.clone()) {
                    self.send_to_player(
                        &p.info.uuid,
                        PlayerSessionEvent::ForwardPluginMessage {
                            channel: channel.clone(),
                            data: data.clone(),
                        },
                    );
                }
            }
        } else {
            let mut sent = false;
            for p in self.players.iter() {
                if p.info.current_server.eq_ignore_ascii_case(server) {
                    self.send_to_player(
                        &p.info.uuid,
                        PlayerSessionEvent::ForwardPluginMessage { channel, data },
                    );
                    sent = true;
                    break;
                }
            }
            if !sent {
                tracing::warn!(target_server = %server, "Cannot forward BungeeCord plugin message: no players connected to target server");
            }
        }
    }

    /// Kicks an online player with a raw JSON/NBT reason.
    pub fn kick_player_raw(&self, username: &str, json_reason: String) -> bool {
        self.send_to_username(username, PlayerSessionEvent::KickRaw(json_reason))
    }

    /// Initiates a transfer for a player to another host/port (1.20.5+ Transfer packet).
    pub fn transfer_player(&self, username: &str, host: String, port: u16) -> bool {
        self.send_to_username(username, PlayerSessionEvent::Transfer { host, port })
    }
}
