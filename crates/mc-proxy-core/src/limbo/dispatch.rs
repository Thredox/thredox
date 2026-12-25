use super::hooks::LimboHookKind;
use super::{LimboHookHandler, LimboManager, LoginLimboEntry};
use crate::wasm_plugin::spawn_wasm_blocking_bounded;
use std::collections::VecDeque;
use std::sync::Arc;
use uuid::Uuid;

impl LimboManager {
    async fn spawn_bounded_hook_task<F>(work: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let _ = spawn_wasm_blocking_bounded(work).await;
    }
    fn active_hooks_for(&self, kind: LimboHookKind) -> (Vec<Arc<dyn LimboHookHandler>>, bool) {
        let snapshot = self.hooks_snapshot();
        if snapshot.is_empty() {
            return (Vec::new(), false);
        }
        let mut active = Vec::new();
        let mut offload = false;
        for handler in snapshot {
            if handler.handles_hook(kind) {
                if handler.should_offload_blocking(kind) {
                    offload = true;
                }
                active.push(handler);
            }
        }
        (active, offload)
    }

    fn store_login_limbo_queue(
        &self,
        uuid: Uuid,
        entries: Vec<LoginLimboEntry>,
    ) -> Option<LoginLimboEntry> {
        let mut queue = VecDeque::new();
        for entry in entries {
            if entry.world_id > 0 && self.worlds.get_world(entry.world_id).is_some() {
                queue.push_back(entry);
            }
        }
        let first = queue.pop_front()?;
        if queue.is_empty() {
            self.login_queues.remove(&uuid);
        } else {
            self.login_queues.insert(uuid, queue);
        }
        Some(first)
    }

    /// Collects all queued login-Limbo steps, starts `uuid`'s login chain, and returns the first step.
    pub fn begin_login_limbo_queue(&self, uuid: Uuid, username: &str) -> Option<LoginLimboEntry> {
        let mut collected = Vec::new();
        for handler in self.hooks_snapshot() {
            collected.extend(handler.collect_login_limbo_entries(uuid, username));
        }
        self.store_login_limbo_queue(uuid, collected)
    }

    /// Non-blocking async variant of [`Self::begin_login_limbo_queue`].
    pub async fn begin_login_limbo_queue_async(
        self: &Arc<Self>,
        uuid: Uuid,
        username: &str,
    ) -> Option<LoginLimboEntry> {
        let (hooks, offload) = self.active_hooks_for(LimboHookKind::LoginLimboRegister);
        if hooks.is_empty() {
            self.login_queues.remove(&uuid);
            return None;
        }
        let collected = if offload {
            let name_owned = username.to_string();
            let span = tracing::Span::current();
            tokio::task::spawn_blocking(move || {
                let _entered = span.enter();
                let mut entries = Vec::new();
                for handler in hooks {
                    entries.extend(handler.collect_login_limbo_entries(uuid, &name_owned));
                }
                entries
            })
            .await
            .unwrap_or_default()
        } else {
            let mut entries = Vec::new();
            for handler in hooks {
                entries.extend(handler.collect_login_limbo_entries(uuid, username));
            }
            entries
        };
        self.store_login_limbo_queue(uuid, collected)
    }

    /// Pops the next valid queued login-Limbo entry for `uuid`, or `None` when the chain completes.
    pub fn pop_next_login_limbo(&self, uuid: &Uuid) -> Option<LoginLimboEntry> {
        let mut remove_key = false;
        let mut next = None;
        if let Some(mut queue_ref) = self.login_queues.get_mut(uuid) {
            while let Some(candidate) = queue_ref.pop_front() {
                if candidate.world_id > 0 && self.worlds.get_world(candidate.world_id).is_some() {
                    next = Some(candidate);
                    break;
                }
            }
            if queue_ref.is_empty() {
                remove_key = true;
            }
        }
        if remove_key {
            self.login_queues.remove(uuid);
        }
        next
    }

    /// Clears any remaining login-Limbo queue entries for `uuid`.
    pub fn clear_login_limbo_queue(&self, uuid: &Uuid) {
        self.login_queues.remove(uuid);
    }

    /// Dispatches `on_login_limbo_register` to registered handlers, returning the first `world_id > 0`.
    pub fn dispatch_login_limbo_register(&self, uuid: Uuid, username: &str) -> i32 {
        for handler in self.hooks_snapshot() {
            let world_id = handler.on_login_limbo_register(uuid, username);
            if world_id > 0 {
                return world_id;
            }
        }
        0
    }

    /// Dispatches `on_limbo_spawn` to registered handlers.
    pub fn dispatch_limbo_spawn(&self, uuid: Uuid, world_id: i32) {
        for handler in self.hooks_snapshot() {
            handler.on_limbo_spawn(uuid, world_id);
        }
    }

    /// Non-blocking async variant of [`Self::dispatch_limbo_spawn`].
    pub async fn dispatch_limbo_spawn_async(&self, uuid: Uuid, world_id: i32) {
        let (hooks, offload) = self.active_hooks_for(LimboHookKind::Spawn);
        if hooks.is_empty() {
            return;
        }
        if offload {
            Self::spawn_bounded_hook_task(move || {
                for handler in hooks {
                    handler.on_limbo_spawn(uuid, world_id);
                }
            })
            .await;
        } else {
            for handler in hooks {
                handler.on_limbo_spawn(uuid, world_id);
            }
        }
    }

    /// Dispatches `on_limbo_chat` to registered handlers.
    pub fn dispatch_limbo_chat(&self, uuid: Uuid, message: &str) {
        for handler in self.hooks_snapshot() {
            handler.on_limbo_chat(uuid, message);
        }
    }

    /// Non-blocking async variant of [`Self::dispatch_limbo_chat`].
    pub async fn dispatch_limbo_chat_async(&self, uuid: Uuid, message: &str) {
        let (hooks, offload) = self.active_hooks_for(LimboHookKind::Chat);
        if hooks.is_empty() {
            return;
        }
        if offload {
            let msg_owned = message.to_string();
            Self::spawn_bounded_hook_task(move || {
                for handler in hooks {
                    handler.on_limbo_chat(uuid, &msg_owned);
                }
            })
            .await;
        } else {
            for handler in hooks {
                handler.on_limbo_chat(uuid, message);
            }
        }
    }

    /// Dispatches a world-registered Limbo command, returning `true` if any handler processed it.
    pub fn dispatch_limbo_command(
        &self,
        uuid: Uuid,
        world_id: i32,
        command: &str,
        args: &str,
    ) -> bool {
        let mut handled = false;
        for handler in self.hooks_snapshot() {
            if handler.on_limbo_command(uuid, world_id, command, args) {
                handled = true;
            }
        }
        handled
    }

    /// Non-blocking async variant of [`Self::dispatch_limbo_command`].
    pub async fn dispatch_limbo_command_async(
        &self,
        uuid: Uuid,
        world_id: i32,
        command: &str,
        args: &str,
    ) -> bool {
        let (hooks, offload) = self.active_hooks_for(LimboHookKind::Command);
        if hooks.is_empty() {
            return false;
        }
        if offload {
            let cmd_owned = command.to_string();
            let args_owned = args.to_string();
            let span = tracing::Span::current();
            tokio::task::spawn_blocking(move || {
                let _entered = span.enter();
                let mut handled = false;
                for handler in hooks {
                    if handler.on_limbo_command(uuid, world_id, &cmd_owned, &args_owned) {
                        handled = true;
                    }
                }
                handled
            })
            .await
            .unwrap_or(false)
        } else {
            let mut handled = false;
            for handler in hooks {
                if handler.on_limbo_command(uuid, world_id, command, args) {
                    handled = true;
                }
            }
            handled
        }
    }

    /// Dispatches `on_limbo_move` to registered handlers.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_limbo_move(
        &self,
        uuid: Uuid,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) {
        for handler in self.hooks_snapshot() {
            handler.on_limbo_move(uuid, x, y, z, yaw, pitch, on_ground);
        }
    }

    /// Non-blocking async variant of [`Self::dispatch_limbo_move`].
    #[allow(clippy::too_many_arguments)]
    pub async fn dispatch_limbo_move_async(
        &self,
        uuid: Uuid,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) {
        let (hooks, offload) = self.active_hooks_for(LimboHookKind::Move);
        if hooks.is_empty() {
            return;
        }
        if offload {
            Self::spawn_bounded_hook_task(move || {
                for handler in hooks {
                    handler.on_limbo_move(uuid, x, y, z, yaw, pitch, on_ground);
                }
            })
            .await;
        } else {
            for handler in hooks {
                handler.on_limbo_move(uuid, x, y, z, yaw, pitch, on_ground);
            }
        }
    }

    /// Dispatches `on_limbo_teleport` when the client acknowledges a Limbo teleport ID.
    pub fn dispatch_limbo_teleport(&self, uuid: Uuid, tp_id: i32) {
        for handler in self.hooks_snapshot() {
            handler.on_limbo_teleport(uuid, tp_id);
        }
    }

    /// Non-blocking async variant of [`Self::dispatch_limbo_teleport`].
    pub async fn dispatch_limbo_teleport_async(&self, uuid: Uuid, tp_id: i32) {
        let (hooks, offload) = self.active_hooks_for(LimboHookKind::Teleport);
        if hooks.is_empty() {
            return;
        }
        if offload {
            Self::spawn_bounded_hook_task(move || {
                for handler in hooks {
                    handler.on_limbo_teleport(uuid, tp_id);
                }
            })
            .await;
        } else {
            for handler in hooks {
                handler.on_limbo_teleport(uuid, tp_id);
            }
        }
    }

    /// Dispatches `on_limbo_ground` when client physics ground state arrives/updates in Limbo.
    pub fn dispatch_limbo_ground(&self, uuid: Uuid, on_ground: bool) {
        for handler in self.hooks_snapshot() {
            handler.on_limbo_ground(uuid, on_ground);
        }
    }

    /// Non-blocking async variant of [`Self::dispatch_limbo_ground`].
    pub async fn dispatch_limbo_ground_async(&self, uuid: Uuid, on_ground: bool) {
        let (hooks, offload) = self.active_hooks_for(LimboHookKind::Ground);
        if hooks.is_empty() {
            return;
        }
        if offload {
            Self::spawn_bounded_hook_task(move || {
                for handler in hooks {
                    handler.on_limbo_ground(uuid, on_ground);
                }
            })
            .await;
        } else {
            for handler in hooks {
                handler.on_limbo_ground(uuid, on_ground);
            }
        }
    }

    /// Dispatches unhandled Play packets while in Limbo (adapters skip non-subscribed plugins).
    pub fn dispatch_limbo_generic_packet(&self, uuid: Uuid, packet_id: i32, payload: &[u8]) {
        for handler in self.hooks_snapshot() {
            handler.on_limbo_generic_packet(uuid, packet_id, payload);
        }
    }

    /// Non-blocking async variant of [`Self::dispatch_limbo_generic_packet`].
    pub async fn dispatch_limbo_generic_packet_async(
        &self,
        uuid: Uuid,
        packet_id: i32,
        payload: &[u8],
    ) {
        let (hooks, offload) = self.active_hooks_for(LimboHookKind::GenericPacket);
        if hooks.is_empty() {
            return;
        }
        if offload {
            let payload_owned = payload.to_vec();
            Self::spawn_bounded_hook_task(move || {
                for handler in hooks {
                    handler.on_limbo_generic_packet(uuid, packet_id, &payload_owned);
                }
            })
            .await;
        } else {
            for handler in hooks {
                handler.on_limbo_generic_packet(uuid, packet_id, payload);
            }
        }
    }

    /// Dispatches `on_limbo_inventory_click` synchronously when the player clicks inside a GUI.
    pub fn dispatch_limbo_inventory_click(
        &self,
        uuid: Uuid,
        window_id: i32,
        slot: i16,
        button: i8,
        mode: i32,
    ) {
        for handler in self.hooks_snapshot() {
            handler.on_limbo_inventory_click(uuid, window_id, slot, button, mode);
        }
    }

    /// Non-blocking async variant of [`Self::dispatch_limbo_inventory_click`].
    pub async fn dispatch_limbo_inventory_click_async(
        &self,
        uuid: Uuid,
        window_id: i32,
        slot: i16,
        button: i8,
        mode: i32,
    ) {
        let (hooks, offload) = self.active_hooks_for(LimboHookKind::InventoryClick);
        if hooks.is_empty() {
            return;
        }
        if offload {
            Self::spawn_bounded_hook_task(move || {
                for handler in hooks {
                    handler.on_limbo_inventory_click(uuid, window_id, slot, button, mode);
                }
            })
            .await;
        } else {
            for handler in hooks {
                handler.on_limbo_inventory_click(uuid, window_id, slot, button, mode);
            }
        }
    }

    /// Dispatches `on_limbo_disconnect` to registered handlers.
    pub fn dispatch_limbo_disconnect(&self, uuid: Uuid) {
        self.clear_login_limbo_queue(&uuid);
        for handler in self.hooks_snapshot() {
            handler.on_limbo_disconnect(uuid);
        }
    }

    /// Non-blocking async variant of [`Self::dispatch_limbo_disconnect`].
    pub async fn dispatch_limbo_disconnect_async(&self, uuid: Uuid) {
        self.clear_login_limbo_queue(&uuid);
        let (hooks, offload) = self.active_hooks_for(LimboHookKind::Disconnect);
        if hooks.is_empty() {
            return;
        }
        if offload {
            Self::spawn_bounded_hook_task(move || {
                for handler in hooks {
                    handler.on_limbo_disconnect(uuid);
                }
            })
            .await;
        } else {
            for handler in hooks {
                handler.on_limbo_disconnect(uuid);
            }
        }
    }

    /// Resolves a plugin-registered Limbo redirect `(world_id, message)` for a kicked player.
    pub fn resolve_kick_limbo(
        &self,
        uuid: Uuid,
        server_name: &str,
        reason: &str,
    ) -> Option<(i32, Option<String>)> {
        if let Some(rule) = self.player_kick_rules.get(&uuid) {
            if rule.world_id > 0 && self.worlds.get_world(rule.world_id).is_some() {
                return Some((rule.world_id, rule.message.clone()));
            }
        }
        for handler in self.hooks_snapshot() {
            if let Some((wid, msg)) = handler.on_kicked_to_limbo(uuid, server_name, reason) {
                if wid > 0 && self.worlds.get_world(wid).is_some() {
                    return Some((wid, msg));
                }
            }
        }
        let global = self
            .global_kick_rule
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(rule) = global {
            if rule.world_id > 0 && self.worlds.get_world(rule.world_id).is_some() {
                return Some((rule.world_id, rule.message));
            }
        }
        None
    }

    /// Non-blocking async variant of [`Self::resolve_kick_limbo`].
    pub async fn resolve_kick_limbo_async(
        self: &Arc<Self>,
        uuid: Uuid,
        server_name: &str,
        reason: &str,
    ) -> Option<(i32, Option<String>)> {
        if let Some(rule) = self.player_kick_rules.get(&uuid) {
            if rule.world_id > 0 && self.worlds.get_world(rule.world_id).is_some() {
                return Some((rule.world_id, rule.message.clone()));
            }
        }
        let (hooks, offload) = self.active_hooks_for(LimboHookKind::KickedToLimbo);
        if !hooks.is_empty() {
            let resolved = if offload {
                let worlds = Arc::clone(&self.worlds);
                let srv_owned = server_name.to_string();
                let reason_owned = reason.to_string();
                let span = tracing::Span::current();
                tokio::task::spawn_blocking(move || {
                    let _entered = span.enter();
                    for handler in hooks {
                        if let Some((wid, msg)) =
                            handler.on_kicked_to_limbo(uuid, &srv_owned, &reason_owned)
                        {
                            if wid > 0 && worlds.get_world(wid).is_some() {
                                return Some((wid, msg));
                            }
                        }
                    }
                    None
                })
                .await
                .unwrap_or(None)
            } else {
                let mut found = None;
                for handler in hooks {
                    if let Some((wid, msg)) = handler.on_kicked_to_limbo(uuid, server_name, reason)
                    {
                        if wid > 0 && self.worlds.get_world(wid).is_some() {
                            found = Some((wid, msg));
                            break;
                        }
                    }
                }
                found
            };
            if resolved.is_some() {
                return resolved;
            }
        }
        let global = self
            .global_kick_rule
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(rule) = global {
            if rule.world_id > 0 && self.worlds.get_world(rule.world_id).is_some() {
                return Some((rule.world_id, rule.message));
            }
        }
        None
    }
}
