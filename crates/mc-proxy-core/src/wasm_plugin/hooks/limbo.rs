use super::super::exports::ExportedWasmHooks;
use super::super::runtime::{
    alloc_and_write_bytes, free_guest_buffers, HostServices, LoadedWasmPlugin, LEGACY_SCRATCH_BASE,
};
use super::super::WasmPluginManager;
use crate::command::CommandRegistry;
use crate::limbo::{LimboHookHandler, LimboHookKind, LimboManager, LoginLimboEntry};
use crate::permissions::PermissionManager;
use crate::registry::SessionRegistry;
use crate::router::Router;
use crate::scheduler::Scheduler;
use arc_swap::ArcSwap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock, Weak};
use tracing::error;
use uuid::Uuid;

impl LoadedWasmPlugin {
    pub(crate) fn dispatch_login_limbo_register(
        &self,
        uuid: Uuid,
        username: &str,
        services: &HostServices,
    ) -> Result<i32, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::LOGIN_LIMBO_REGISTER) {
            return Ok(0);
        }
        let mut rt = self.prepare_runtime_guard(services);

        let Ok(func) = rt
            .instance
            .get_typed_func::<(i32, i32, i32), i32>(&rt.store, "on_login_limbo_register")
        else {
            return Ok(0);
        };
        let mut fallback = LEGACY_SCRATCH_BASE;
        let ub = alloc_and_write_bytes(&mut rt, uuid.as_bytes(), &mut fallback);
        let nb = alloc_and_write_bytes(&mut rt, username.as_bytes(), &mut fallback);
        let (Some(u_buf), Some(n_buf)) = (ub, nb) else {
            return Ok(0);
        };
        let res = func.call(&mut rt.store, (u_buf.ptr, n_buf.ptr, n_buf.len as i32));
        free_guest_buffers(&mut rt, &[u_buf, n_buf]);
        res
    }

    pub(crate) fn dispatch_limbo_spawn(
        &self,
        uuid: Uuid,
        world_id: i32,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::LIMBO_SPAWN) {
            return Ok(());
        }
        let mut rt = self.prepare_runtime_guard(services);

        let func_unit = rt
            .instance
            .get_typed_func::<(i32, i32), ()>(&rt.store, "on_limbo_spawn")
            .ok();
        let func_i32 = rt
            .instance
            .get_typed_func::<(i32, i32), i32>(&rt.store, "on_limbo_spawn")
            .ok();
        if func_unit.is_some() || func_i32.is_some() {
            let mut fallback = LEGACY_SCRATCH_BASE;
            let Some(u_buf) = alloc_and_write_bytes(&mut rt, uuid.as_bytes(), &mut fallback) else {
                return Ok(());
            };
            let res = if let Some(f) = func_unit {
                f.call(&mut rt.store, (u_buf.ptr, world_id))
            } else if let Some(f) = func_i32 {
                f.call(&mut rt.store, (u_buf.ptr, world_id)).map(|_| ())
            } else {
                Ok(())
            };
            free_guest_buffers(&mut rt, &[u_buf]);
            res?;
        }
        Ok(())
    }

    pub(crate) fn dispatch_limbo_chat(
        &self,
        uuid: Uuid,
        message: &str,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        self.dispatch_uuid_str_hook(
            "on_limbo_chat",
            self.exports_hook(ExportedWasmHooks::LIMBO_CHAT),
            uuid,
            message,
            services,
        )
        .map(|_| ())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch_limbo_move(
        &self,
        uuid: Uuid,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::LIMBO_MOVE) {
            return Ok(());
        }
        let mut rt = self.prepare_runtime_guard(services);

        let func_unit = rt
            .instance
            .get_typed_func::<(i32, f64, f64, f64, f32, f32, i32), ()>(&rt.store, "on_limbo_move")
            .ok();
        let func_i32 = rt
            .instance
            .get_typed_func::<(i32, f64, f64, f64, f32, f32, i32), i32>(&rt.store, "on_limbo_move")
            .ok();
        if func_unit.is_some() || func_i32.is_some() {
            let mut fallback = LEGACY_SCRATCH_BASE;
            let Some(u_buf) = alloc_and_write_bytes(&mut rt, uuid.as_bytes(), &mut fallback) else {
                return Ok(());
            };
            let ground_i32 = i32::from(on_ground);
            let res = if let Some(f) = func_unit {
                f.call(&mut rt.store, (u_buf.ptr, x, y, z, yaw, pitch, ground_i32))
            } else if let Some(f) = func_i32 {
                f.call(&mut rt.store, (u_buf.ptr, x, y, z, yaw, pitch, ground_i32))
                    .map(|_| ())
            } else {
                Ok(())
            };
            free_guest_buffers(&mut rt, &[u_buf]);
            res?;
        }
        Ok(())
    }

    pub(crate) fn dispatch_limbo_disconnect(
        &self,
        uuid: Uuid,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::LIMBO_DISCONNECT) {
            return Ok(());
        }
        let mut rt = self.prepare_runtime_guard(services);

        let func_unit = rt
            .instance
            .get_typed_func::<i32, ()>(&rt.store, "on_limbo_disconnect")
            .ok();
        let func_i32 = rt
            .instance
            .get_typed_func::<i32, i32>(&rt.store, "on_limbo_disconnect")
            .ok();
        if func_unit.is_some() || func_i32.is_some() {
            let mut fallback = LEGACY_SCRATCH_BASE;
            let Some(u_buf) = alloc_and_write_bytes(&mut rt, uuid.as_bytes(), &mut fallback) else {
                return Ok(());
            };
            let res = if let Some(f) = func_unit {
                f.call(&mut rt.store, u_buf.ptr)
            } else if let Some(f) = func_i32 {
                f.call(&mut rt.store, u_buf.ptr).map(|_| ())
            } else {
                Ok(())
            };
            free_guest_buffers(&mut rt, &[u_buf]);
            res?;
        }
        Ok(())
    }
}

struct WasmLimboHookAdapter {
    plugins: Arc<ArcSwap<Vec<Arc<LoadedWasmPlugin>>>>,
    registry: Arc<SessionRegistry>,
    router: Arc<Router>,
    scheduler: Arc<Scheduler>,
    command_registry: Arc<RwLock<Arc<CommandRegistry>>>,
    permission_manager: Arc<RwLock<Option<Arc<PermissionManager>>>>,
    limbo_manager: Weak<LimboManager>,
}

impl WasmLimboHookAdapter {
    fn services(&self) -> HostServices {
        HostServices {
            registry: Some(self.registry.clone()),
            router: Some(self.router.clone()),
            scheduler: Some(self.scheduler.clone()),
            command_registry: Some(
                self.command_registry
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
            ),
            permission_manager: self
                .permission_manager
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            limbo_manager: self.limbo_manager.upgrade(),
        }
    }
}

impl LimboHookHandler for WasmLimboHookAdapter {
    fn handles_hook(&self, kind: LimboHookKind) -> bool {
        let guard = self.plugins.load();
        if guard.is_empty() {
            return false;
        }
        guard.iter().any(|p| match kind {
            LimboHookKind::LoginLimboRegister => {
                p.exports_hook(ExportedWasmHooks::LOGIN_LIMBO_REGISTER)
            }
            LimboHookKind::Spawn => p.exports_hook(ExportedWasmHooks::LIMBO_SPAWN),
            LimboHookKind::Chat => p.exports_hook(ExportedWasmHooks::LIMBO_CHAT),
            LimboHookKind::Command => p.exports_hook(ExportedWasmHooks::LIMBO_COMMAND),
            LimboHookKind::Move => p.exports_hook(ExportedWasmHooks::LIMBO_MOVE),
            LimboHookKind::Teleport => p.exports_hook(ExportedWasmHooks::LIMBO_TELEPORT),
            LimboHookKind::Ground => p.exports_hook(ExportedWasmHooks::LIMBO_GROUND),
            LimboHookKind::GenericPacket => {
                p.exports_hook(ExportedWasmHooks::LIMBO_GENERIC_PACKET)
                    && p.limbo_generic_subscribed.load(Ordering::Relaxed)
            }
            LimboHookKind::InventoryClick => {
                p.exports_hook(ExportedWasmHooks::LIMBO_INVENTORY_CLICK)
            }
            LimboHookKind::Disconnect => p.exports_hook(ExportedWasmHooks::LIMBO_DISCONNECT),
            LimboHookKind::KickedToLimbo => false,
        })
    }

    fn should_offload_blocking(&self, kind: LimboHookKind) -> bool {
        self.handles_hook(kind)
    }

    fn on_login_limbo_register(&self, uuid: Uuid, username: &str) -> i32 {
        let services = self.services();
        let guard = self.plugins.load();
        for p in guard.iter() {
            match p.dispatch_login_limbo_register(uuid, username, &services) {
                Ok(wid) if wid > 0 => return wid,
                Ok(_) => {}
                Err(e) => {
                    error!(plugin = %p.name, error = %e, "Error calling on_login_limbo_register");
                }
            }
        }
        0
    }

    fn collect_login_limbo_entries(&self, uuid: Uuid, username: &str) -> Vec<LoginLimboEntry> {
        let services = self.services();
        let guard = self.plugins.load();
        let mut entries = Vec::new();
        for p in guard.iter() {
            match p.dispatch_login_limbo_register(uuid, username, &services) {
                Ok(wid) if wid > 0 => entries.push(LoginLimboEntry {
                    world_id: wid,
                    plugin_id: Some(p.id.clone()),
                }),
                Ok(_) => {}
                Err(e) => {
                    error!(plugin = %p.name, error = %e, "Error calling on_login_limbo_register");
                }
            }
        }
        entries
    }

    fn on_limbo_spawn(&self, uuid: Uuid, world_id: i32) {
        let services = self.services();
        let guard = self.plugins.load();
        for p in guard.iter() {
            if let Err(e) = p.dispatch_limbo_spawn(uuid, world_id, &services) {
                error!(plugin = %p.name, error = %e, "Error calling on_limbo_spawn");
            }
        }
    }

    fn on_limbo_chat(&self, uuid: Uuid, message: &str) {
        let services = self.services();
        let guard = self.plugins.load();
        for p in guard.iter() {
            if let Err(e) = p.dispatch_limbo_chat(uuid, message, &services) {
                error!(plugin = %p.name, error = %e, "Error calling on_limbo_chat");
            }
        }
    }

    fn on_limbo_command(&self, uuid: Uuid, world_id: i32, command: &str, args: &str) -> bool {
        let services = self.services();
        let guard = self.plugins.load();
        let mut any_handled = false;
        for p in guard.iter() {
            match p.dispatch_limbo_command(uuid, world_id, command, args, &services) {
                Ok(true) => any_handled = true,
                Ok(false) => {}
                Err(e) => {
                    error!(plugin = %p.name, error = %e, "Error calling on_limbo_command");
                }
            }
        }
        any_handled
    }

    fn on_limbo_move(
        &self,
        uuid: Uuid,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) {
        let services = self.services();
        let guard = self.plugins.load();
        for p in guard.iter() {
            if let Err(e) = p.dispatch_limbo_move(uuid, x, y, z, yaw, pitch, on_ground, &services) {
                error!(plugin = %p.name, error = %e, "Error calling on_limbo_move");
            }
        }
    }

    fn on_limbo_teleport(&self, uuid: Uuid, tp_id: i32) {
        let services = self.services();
        let guard = self.plugins.load();
        for p in guard.iter() {
            if let Err(e) = p.dispatch_limbo_teleport(uuid, tp_id, &services) {
                error!(plugin = %p.name, error = %e, "Error calling on_limbo_teleport");
            }
        }
    }

    fn on_limbo_ground(&self, uuid: Uuid, on_ground: bool) {
        let services = self.services();
        let guard = self.plugins.load();
        for p in guard.iter() {
            if let Err(e) = p.dispatch_limbo_ground(uuid, on_ground, &services) {
                error!(plugin = %p.name, error = %e, "Error calling on_limbo_ground");
            }
        }
    }

    fn on_limbo_generic_packet(&self, uuid: Uuid, packet_id: i32, payload: &[u8]) {
        let services = self.services();
        let guard = self.plugins.load();
        for p in guard.iter() {
            if let Err(e) = p.dispatch_limbo_generic_packet(uuid, packet_id, payload, &services) {
                error!(plugin = %p.name, error = %e, "Error calling on_limbo_generic_packet");
            }
        }
    }

    fn on_limbo_inventory_click(
        &self,
        uuid: Uuid,
        window_id: i32,
        slot: i16,
        button: i8,
        mode: i32,
    ) {
        let services = self.services();
        let guard = self.plugins.load();
        for p in guard.iter() {
            if let Err(e) =
                p.dispatch_limbo_inventory_click(uuid, window_id, slot, button, mode, &services)
            {
                error!(plugin = %p.name, error = %e, "Error calling on_limbo_inventory_click");
            }
        }
    }

    fn on_limbo_disconnect(&self, uuid: Uuid) {
        let services = self.services();
        let guard = self.plugins.load();
        for p in guard.iter() {
            if let Err(e) = p.dispatch_limbo_disconnect(uuid, &services) {
                error!(plugin = %p.name, error = %e, "Error calling on_limbo_disconnect");
            }
        }
    }
}

impl WasmPluginManager {
    /// Registers a `LimboHookHandler` adapter onto `limbo_manager` (idempotent).
    pub fn hook_limbo(&self) {
        if self.limbo_hooked.swap(true, Ordering::SeqCst) {
            return;
        }
        let limbo_arc = self.limbo_manager();
        let adapter = Arc::new(WasmLimboHookAdapter {
            plugins: self.plugins.clone(),
            registry: self.registry.clone(),
            router: self.router.clone(),
            scheduler: self.scheduler.clone(),
            command_registry: self.command_registry.clone(),
            permission_manager: self.permission_manager.clone(),
            limbo_manager: Arc::downgrade(&limbo_arc),
        });
        limbo_arc.add_hook(adapter);
    }
}
