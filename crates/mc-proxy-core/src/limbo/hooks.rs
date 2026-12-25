use bytes::Bytes;
use mc_limbo::{
    BossBarColor, BossBarDivision, GameMode, ItemStack, Location, MapCanvas, VirtualBlock,
    MAP_PIXELS,
};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc;
use uuid::Uuid;

/// Hard size ceiling (`256 KiB`) for raw packets injected via `LimboSessionHandle::write_packet`.
pub const MAX_LIMBO_RAW_PACKET_BYTES: usize = 256 * 1024;
/// Bounded capacity for per-session `LimboCommand` channels.
pub const MAX_LIMBO_COMMAND_QUEUE_CAPACITY: usize = 4096;

/// Identifies a Limbo lifecycle or player hook category for fast-path filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimboHookKind {
    LoginLimboRegister,
    Spawn,
    Chat,
    Command,
    Move,
    Teleport,
    Ground,
    GenericPacket,
    InventoryClick,
    Disconnect,
    KickedToLimbo,
}

/// Single queued Login Limbo step emitted by a plugin during `on_login_limbo_register`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginLimboEntry {
    pub world_id: i32,
    pub plugin_id: Option<String>,
}

/// Plugin / integration hook handler for pure Limbo lifecycle and player callbacks.
pub trait LimboHookHandler: Send + Sync {
    /// Returns `true` if this handler may respond to `kind`.
    fn handles_hook(&self, _kind: LimboHookKind) -> bool {
        true
    }

    /// Returns `true` if invoking `kind` on this handler should run on Tokio's blocking pool.
    fn should_offload_blocking(&self, _kind: LimboHookKind) -> bool {
        false
    }
    /// Invoked after authentication and before opening the initial backend connection.
    /// Returning `world_id > 0` routes the player into that virtual Limbo world.
    fn on_login_limbo_register(&self, _uuid: Uuid, _username: &str) -> i32 {
        0
    }

    /// Collects all queued login-Limbo worlds contributed by this handler (used for multi-plugin chaining).
    fn collect_login_limbo_entries(&self, uuid: Uuid, username: &str) -> Vec<LoginLimboEntry> {
        let wid = self.on_login_limbo_register(uuid, username);
        if wid > 0 {
            vec![LoginLimboEntry {
                world_id: wid,
                plugin_id: None,
            }]
        } else {
            Vec::new()
        }
    }

    /// Invoked once a player has completed entering a virtual Limbo world.
    fn on_limbo_spawn(&self, _uuid: Uuid, _world_id: i32) {}

    /// Invoked when a player in Limbo sends a chat message (or unhandled command).
    fn on_limbo_chat(&self, _uuid: Uuid, _message: &str) {}

    /// Invoked when a player executes a command registered specifically for their active Limbo world.
    /// Returns `true` if at least one plugin handled the command hook.
    fn on_limbo_command(&self, _uuid: Uuid, _world_id: i32, _command: &str, _args: &str) -> bool {
        false
    }

    /// Invoked when a player in Limbo sends a movement or look packet.
    #[allow(clippy::too_many_arguments)]
    fn on_limbo_move(
        &self,
        _uuid: Uuid,
        _x: f64,
        _y: f64,
        _z: f64,
        _yaw: f32,
        _pitch: f32,
        _on_ground: bool,
    ) {
    }

    /// Invoked when the client confirms a server-initiated teleport (`AcceptTeleportation`) inside Limbo.
    fn on_limbo_teleport(&self, _uuid: Uuid, _tp_id: i32) {}

    /// Invoked when the client changes or reports on-ground physics state inside Limbo.
    fn on_limbo_ground(&self, _uuid: Uuid, _on_ground: bool) {}

    /// Invoked for unhandled/custom Play packets while in Limbo (dispatched only to subscribed plugins).
    fn on_limbo_generic_packet(&self, _uuid: Uuid, _packet_id: i32, _payload: &[u8]) {}

    /// Invoked when a player clicks inside an open virtual Limbo container GUI.
    fn on_limbo_inventory_click(
        &self,
        _uuid: Uuid,
        _window_id: i32,
        _slot: i16,
        _button: i8,
        _mode: i32,
    ) {
    }

    /// Invoked when a player disconnects or times out while inside Limbo.
    fn on_limbo_disconnect(&self, _uuid: Uuid) {}

    /// Invoked when a player is kicked or unexpectedly disconnected from a backend server.
    /// Returning `Some((world_id, message))` redirects the player to that virtual Limbo world.
    fn on_kicked_to_limbo(
        &self,
        _uuid: Uuid,
        _server_name: &str,
        _reason: &str,
    ) -> Option<(i32, Option<String>)> {
        None
    }
}

/// Control commands delivered asynchronously to an active `run_limbo_session` loop.
pub enum LimboCommand {
    Teleport(Location),
    SendMap {
        slot: i16,
        map_id: i32,
        map_surface: MapCanvas,
    },
    SetSlot {
        slot: i16,
        stack: Option<ItemStack>,
    },
    SendMessage(String),
    SetGameMode(GameMode),
    SetFalling(bool),
    SendAbilities {
        flags: u8,
        flying_speed: f32,
        fov_modifier: f32,
    },
    SendWorldTime {
        world_age: i64,
        time_of_day: i64,
        tick_day_time: bool,
    },
    WritePacket {
        packet_id: i32,
        payload: Bytes,
    },
    SendBossBar {
        bar_id: Uuid,
        title: String,
        progress: f32,
        color: BossBarColor,
        division: BossBarDivision,
    },
    UpdateBossBar {
        bar_id: Uuid,
        title: Option<String>,
        progress: Option<f32>,
        color: Option<BossBarColor>,
        division: Option<BossBarDivision>,
    },
    RemoveBossBar {
        bar_id: Uuid,
    },
    SetScoreboard {
        title: String,
        lines: Vec<String>,
    },
    RemoveScoreboard,
    SendResourcePack {
        pack_id: Uuid,
        url: String,
        hash: String,
        forced: bool,
        prompt: Option<String>,
    },
    RemoveResourcePack {
        pack_id: Option<Uuid>,
    },
    OpenInventory {
        window_id: i32,
        title: String,
        rows: u8,
        slots: Vec<Option<ItemStack>>,
    },
    CloseInventory {
        window_id: i32,
    },
    RefreshWorldChunk {
        world_id: i32,
        chunk_x: i32,
        chunk_z: i32,
    },
    BlockUpdate {
        world_id: i32,
        x: i32,
        y: i32,
        z: i32,
        block: VirtualBlock,
    },
    RefreshWorldCommands {
        world_id: i32,
    },
    SwitchWorld {
        world_id: i32,
        spawn: Location,
        gamemode: GameMode,
    },
    PassLogin,
    ReleaseToServer(Option<String>),
    Disconnect(String),
}

/// Control handle for an active player session currently executing inside Limbo.
#[derive(Clone)]
pub struct LimboSessionHandle {
    pub(crate) uuid: Uuid,
    pub(crate) world_id: Arc<AtomicI32>,
    pub(crate) cmd_tx: mpsc::Sender<LimboCommand>,
    pub(crate) next_map_id: Arc<AtomicI32>,
}

impl LimboSessionHandle {
    pub(crate) fn try_enqueue_command(&self, cmd: LimboCommand) -> bool {
        match self.cmd_tx.try_send(cmd) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    player_uuid = %self.uuid,
                    world_id = self.world_id(),
                    capacity = MAX_LIMBO_COMMAND_QUEUE_CAPACITY,
                    "Limbo command queue full; dropping command for slow session"
                );
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    /// Returns the player's UUID.
    pub fn uuid(&self) -> Uuid {
        self.uuid
    }

    /// Returns the current virtual world ID this session occupies.
    pub fn world_id(&self) -> i32 {
        self.world_id.load(Ordering::Relaxed)
    }

    /// Teleports the player inside Limbo to `location`.
    pub fn teleport(&self, location: Location) -> bool {
        if !is_finite_location(location) {
            return false;
        }
        self.try_enqueue_command(LimboCommand::Teleport(location))
    }

    /// Quantizes a `128x128` RGB (`49152`), RGBA (`65536`), or palette (`16384`) pixel buffer
    /// into a filled map placed in container `slot`.
    pub fn send_map(&self, slot: i16, raw_pixels: &[u8]) -> bool {
        if !(0..=45).contains(&slot) {
            return false;
        }
        let map_id = self.next_map_id.fetch_add(1, Ordering::Relaxed);
        self.send_map_with_id(slot, map_id, raw_pixels)
    }

    /// Sends map data bound to an explicit `map_id`, optionally injecting `filled_map` when `slot` is in `0..=45` (`-1` skips slot update).
    pub fn send_map_with_id(&self, slot: i16, map_id: i32, raw_pixels: &[u8]) -> bool {
        if slot != -1 && !(0..=45).contains(&slot) {
            return false;
        }
        let Some(map_surface) = build_map_surface(raw_pixels) else {
            return false;
        };
        let resolved_id = if map_id >= 0 {
            map_id
        } else {
            self.next_map_id.fetch_add(1, Ordering::Relaxed)
        };
        self.try_enqueue_command(LimboCommand::SendMap {
            slot,
            map_id: resolved_id,
            map_surface,
        })
    }

    /// Sets or clears an inventory `slot` (`0..=45`) in the player's virtual inventory.
    pub fn set_slot(&self, slot: i16, stack: Option<ItemStack>) -> bool {
        if !(0..=45).contains(&slot) {
            return false;
        }
        self.try_enqueue_command(LimboCommand::SetSlot { slot, stack })
    }

    /// Sends a formatted system chat message to the player inside Limbo.
    pub fn send_message(&self, message: &str) -> bool {
        self.try_enqueue_command(LimboCommand::SendMessage(message.to_string()))
    }

    /// Updates the player's gamemode (`ChangeGameState` + `PlayerInfo` update + abilities).
    pub fn set_game_mode(&self, game_mode: GameMode) -> bool {
        self.try_enqueue_command(LimboCommand::SetGameMode(game_mode))
    }

    /// Enables or disables falling (`false` sets flying lock and prevents void falls; `true` restores gravity).
    pub fn set_falling(&self, allow_falling: bool) -> bool {
        self.try_enqueue_command(LimboCommand::SetFalling(allow_falling))
    }

    /// Sends an explicit `PlayerAbilities` packet (`flags`, `flying_speed`, `fov_modifier`).
    pub fn send_abilities(&self, flags: u8, flying_speed: f32, fov_modifier: f32) -> bool {
        if !flying_speed.is_finite() || !fov_modifier.is_finite() {
            return false;
        }
        self.try_enqueue_command(LimboCommand::SendAbilities {
            flags,
            flying_speed,
            fov_modifier,
        })
    }

    /// Updates world age / time of day for this individual Limbo session.
    pub fn send_world_time(&self, world_age: i64, time_of_day: i64, tick_day_time: bool) -> bool {
        self.try_enqueue_command(LimboCommand::SendWorldTime {
            world_age,
            time_of_day,
            tick_day_time,
        })
    }

    /// Writes a bounded Play-state wire packet directly to this Limbo client (`payload.len() <= 256 KiB`).
    pub fn write_packet(&self, packet_id: i32, payload: impl Into<Bytes>) -> bool {
        let bytes: Bytes = payload.into();
        if packet_id < 0 || bytes.len() > MAX_LIMBO_RAW_PACKET_BYTES {
            return false;
        }
        self.try_enqueue_command(LimboCommand::WritePacket {
            packet_id,
            payload: bytes,
        })
    }

    /// Displays or replaces a BossBar on the player's HUD (`1.9+`; safe no-op `< 107`).
    pub fn send_boss_bar(
        &self,
        bar_id: Uuid,
        title: &str,
        progress: f32,
        color: BossBarColor,
        division: BossBarDivision,
    ) -> bool {
        if !progress.is_finite() || title.len() > 8192 {
            return false;
        }
        self.try_enqueue_command(LimboCommand::SendBossBar {
            bar_id,
            title: title.to_string(),
            progress: progress.clamp(0.0, 1.0),
            color,
            division,
        })
    }

    /// Updates selected BossBar properties (`None` preserves the existing value).
    pub fn update_boss_bar(
        &self,
        bar_id: Uuid,
        title: Option<String>,
        progress: Option<f32>,
        color: Option<BossBarColor>,
        division: Option<BossBarDivision>,
    ) -> bool {
        if progress.is_some_and(|p| !p.is_finite())
            || title.as_ref().is_some_and(|t| t.len() > 8192)
        {
            return false;
        }
        self.try_enqueue_command(LimboCommand::UpdateBossBar {
            bar_id,
            title,
            progress: progress.map(|p| p.clamp(0.0, 1.0)),
            color,
            division,
        })
    }

    /// Removes a previously sent BossBar from the player's HUD.
    pub fn remove_boss_bar(&self, bar_id: Uuid) -> bool {
        self.try_enqueue_command(LimboCommand::RemoveBossBar { bar_id })
    }

    /// Displays or updates the Limbo sidebar scoreboard (up to 15 lines) across `4..=777`.
    pub fn set_scoreboard(&self, title: &str, lines: Vec<String>) -> bool {
        if title.len() > 2048 {
            return false;
        }
        self.try_enqueue_command(LimboCommand::SetScoreboard {
            title: title.to_string(),
            lines: lines.into_iter().take(15).collect(),
        })
    }

    /// Removes the Limbo sidebar scoreboard objective.
    pub fn remove_scoreboard(&self) -> bool {
        self.try_enqueue_command(LimboCommand::RemoveScoreboard)
    }

    /// Pushes a resource pack to the Limbo player (`1.8+`; safe no-op `< 47`).
    pub fn send_resource_pack(
        &self,
        pack_id: Uuid,
        url: &str,
        hash: &str,
        forced: bool,
        prompt: Option<String>,
    ) -> bool {
        if url.trim().is_empty() || url.len() > 32_767 || hash.len() > 40 {
            return false;
        }
        self.try_enqueue_command(LimboCommand::SendResourcePack {
            pack_id,
            url: url.to_string(),
            hash: hash.to_string(),
            forced,
            prompt,
        })
    }

    /// Removes a specific resource pack (or all packs when `None`) on `1.20.3+`.
    pub fn remove_resource_pack(&self, pack_id: Option<Uuid>) -> bool {
        self.try_enqueue_command(LimboCommand::RemoveResourcePack { pack_id })
    }

    /// Opens a chest GUI (`1..=6` rows) with custom `slots` inside Limbo (`4..=777`).
    pub fn open_inventory(
        &self,
        window_id: i32,
        title: &str,
        rows: u8,
        slots: Vec<Option<ItemStack>>,
    ) -> bool {
        if window_id <= 0 || !(1..=6).contains(&rows) || title.len() > 4096 {
            return false;
        }
        self.try_enqueue_command(LimboCommand::OpenInventory {
            window_id,
            title: title.to_string(),
            rows,
            slots,
        })
    }

    /// Closes an open container GUI (`window_id`).
    pub fn close_inventory(&self, window_id: i32) -> bool {
        if window_id < 0 {
            return false;
        }
        self.try_enqueue_command(LimboCommand::CloseInventory { window_id })
    }

    /// Transfers the player from one virtual Limbo world to another without leaving Limbo.
    pub fn switch_world(&self, world_id: i32, spawn: Location, gamemode: GameMode) -> bool {
        if !is_finite_location(spawn) {
            return false;
        }
        self.try_enqueue_command(LimboCommand::SwitchWorld {
            world_id,
            spawn,
            gamemode,
        })
    }

    /// Advances the multi-plugin Login Limbo chain to the next registered world or releases to backend when exhausted.
    pub fn pass_login(&self) -> bool {
        self.try_enqueue_command(LimboCommand::PassLogin)
    }

    /// Releases the player from Limbo and bridges them to `target_server` (or default routing if `None`).
    pub fn release_to_server(&self, target_server: Option<String>) -> bool {
        let normalized = target_server.and_then(|s| {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        });
        self.try_enqueue_command(LimboCommand::ReleaseToServer(normalized))
    }

    /// Disconnects the player from Limbo with `reason`.
    pub fn disconnect(&self, reason: &str) -> bool {
        self.try_enqueue_command(LimboCommand::Disconnect(reason.to_string()))
    }
}

pub(crate) fn is_finite_location(location: Location) -> bool {
    location.x.is_finite()
        && location.y.is_finite()
        && location.z.is_finite()
        && location.yaw.is_finite()
        && location.pitch.is_finite()
}

fn build_map_surface(raw_pixels: &[u8]) -> Option<MapCanvas> {
    let mut canvas = MapCanvas::new();
    match raw_pixels.len() {
        MAP_PIXELS => {
            for (idx, &color) in raw_pixels.iter().enumerate() {
                canvas.set_pixel_raw(idx & 127, idx >> 7, color).ok()?;
            }
            Some(canvas)
        }
        len if len == MAP_PIXELS * 3 => {
            for idx in 0..MAP_PIXELS {
                let off = idx * 3;
                canvas
                    .set_pixel_rgb(
                        idx & 127,
                        idx >> 7,
                        raw_pixels[off],
                        raw_pixels[off + 1],
                        raw_pixels[off + 2],
                    )
                    .ok()?;
            }
            Some(canvas)
        }
        len if len == MAP_PIXELS * 4 => {
            canvas.draw_bitmap_rgba(0, 0, 128, 128, raw_pixels).ok()?;
            Some(canvas)
        }
        _ => None,
    }
}
