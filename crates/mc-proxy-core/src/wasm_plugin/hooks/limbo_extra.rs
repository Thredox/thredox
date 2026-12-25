use super::super::exports::ExportedWasmHooks;
use super::super::runtime::{
    alloc_and_write_bytes, free_guest_buffers, HostServices, LoadedWasmPlugin, LEGACY_SCRATCH_BASE,
};
use std::sync::atomic::Ordering;
use uuid::Uuid;

impl LoadedWasmPlugin {
    pub(crate) fn dispatch_limbo_command(
        &self,
        uuid: Uuid,
        world_id: i32,
        command: &str,
        args: &str,
        services: &HostServices,
    ) -> Result<bool, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::LIMBO_COMMAND) {
            return Ok(false);
        }
        let mut rt = self.prepare_runtime_guard(services);

        let func_i32 = rt
            .instance
            .get_typed_func::<(i32, i32, i32, i32, i32, i32), i32>(&rt.store, "on_limbo_command")
            .ok();
        let func_unit = rt
            .instance
            .get_typed_func::<(i32, i32, i32, i32, i32, i32), ()>(&rt.store, "on_limbo_command")
            .ok();
        if func_i32.is_none() && func_unit.is_none() {
            return Ok(false);
        }

        let mut fallback = LEGACY_SCRATCH_BASE;
        let ub = alloc_and_write_bytes(&mut rt, uuid.as_bytes(), &mut fallback);
        let cb = alloc_and_write_bytes(&mut rt, command.as_bytes(), &mut fallback);
        let ab = alloc_and_write_bytes(&mut rt, args.as_bytes(), &mut fallback);
        let (Some(u_buf), Some(c_buf), Some(a_buf)) = (ub, cb, ab) else {
            return Ok(false);
        };
        let res = if let Some(f) = func_i32 {
            f.call(
                &mut rt.store,
                (
                    u_buf.ptr,
                    world_id,
                    c_buf.ptr,
                    c_buf.len as i32,
                    a_buf.ptr,
                    a_buf.len as i32,
                ),
            )
            .map(|v| v != 0)
        } else if let Some(f) = func_unit {
            f.call(
                &mut rt.store,
                (
                    u_buf.ptr,
                    world_id,
                    c_buf.ptr,
                    c_buf.len as i32,
                    a_buf.ptr,
                    a_buf.len as i32,
                ),
            )
            .map(|_| true)
        } else {
            Ok(false)
        };
        free_guest_buffers(&mut rt, &[u_buf, c_buf, a_buf]);
        res
    }

    pub(crate) fn dispatch_limbo_teleport(
        &self,
        uuid: Uuid,
        tp_id: i32,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::LIMBO_TELEPORT) {
            return Ok(());
        }
        let mut rt = self.prepare_runtime_guard(services);

        let func_unit = rt
            .instance
            .get_typed_func::<(i32, i32), ()>(&rt.store, "on_limbo_teleport")
            .ok();
        let func_i32 = rt
            .instance
            .get_typed_func::<(i32, i32), i32>(&rt.store, "on_limbo_teleport")
            .ok();
        if func_unit.is_none() && func_i32.is_none() {
            return Ok(());
        }
        let mut fallback = LEGACY_SCRATCH_BASE;
        let Some(u_buf) = alloc_and_write_bytes(&mut rt, uuid.as_bytes(), &mut fallback) else {
            return Ok(());
        };
        let res = if let Some(f) = func_unit {
            f.call(&mut rt.store, (u_buf.ptr, tp_id))
        } else if let Some(f) = func_i32 {
            f.call(&mut rt.store, (u_buf.ptr, tp_id)).map(|_| ())
        } else {
            Ok(())
        };
        free_guest_buffers(&mut rt, &[u_buf]);
        res
    }

    pub(crate) fn dispatch_limbo_ground(
        &self,
        uuid: Uuid,
        on_ground: bool,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::LIMBO_GROUND) {
            return Ok(());
        }
        let mut rt = self.prepare_runtime_guard(services);

        let func_unit = rt
            .instance
            .get_typed_func::<(i32, i32), ()>(&rt.store, "on_limbo_ground")
            .ok();
        let func_i32 = rt
            .instance
            .get_typed_func::<(i32, i32), i32>(&rt.store, "on_limbo_ground")
            .ok();
        if func_unit.is_none() && func_i32.is_none() {
            return Ok(());
        }
        let mut fallback = LEGACY_SCRATCH_BASE;
        let Some(u_buf) = alloc_and_write_bytes(&mut rt, uuid.as_bytes(), &mut fallback) else {
            return Ok(());
        };
        let grounded = i32::from(on_ground);
        let res = if let Some(f) = func_unit {
            f.call(&mut rt.store, (u_buf.ptr, grounded))
        } else if let Some(f) = func_i32 {
            f.call(&mut rt.store, (u_buf.ptr, grounded)).map(|_| ())
        } else {
            Ok(())
        };
        free_guest_buffers(&mut rt, &[u_buf]);
        res
    }

    pub(crate) fn dispatch_limbo_generic_packet(
        &self,
        uuid: Uuid,
        packet_id: i32,
        payload: &[u8],
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::LIMBO_GENERIC_PACKET)
            || !self.limbo_generic_subscribed.load(Ordering::Relaxed)
        {
            return Ok(());
        }
        if payload.len() > crate::limbo::MAX_LIMBO_RAW_PACKET_BYTES {
            return Ok(());
        }
        let mut rt = self.prepare_runtime_guard(services);

        let func_unit = rt
            .instance
            .get_typed_func::<(i32, i32, i32, i32), ()>(&rt.store, "on_limbo_generic_packet")
            .ok();
        let func_i32 = rt
            .instance
            .get_typed_func::<(i32, i32, i32, i32), i32>(&rt.store, "on_limbo_generic_packet")
            .ok();
        if func_unit.is_none() && func_i32.is_none() {
            return Ok(());
        }
        let mut fallback = LEGACY_SCRATCH_BASE;
        let ub = alloc_and_write_bytes(&mut rt, uuid.as_bytes(), &mut fallback);
        let pb = alloc_and_write_bytes(&mut rt, payload, &mut fallback);
        let (Some(u_buf), Some(p_buf)) = (ub, pb) else {
            return Ok(());
        };
        let res = if let Some(f) = func_unit {
            f.call(
                &mut rt.store,
                (u_buf.ptr, packet_id, p_buf.ptr, p_buf.len as i32),
            )
        } else if let Some(f) = func_i32 {
            f.call(
                &mut rt.store,
                (u_buf.ptr, packet_id, p_buf.ptr, p_buf.len as i32),
            )
            .map(|_| ())
        } else {
            Ok(())
        };
        free_guest_buffers(&mut rt, &[u_buf, p_buf]);
        res
    }

    pub(crate) fn dispatch_limbo_inventory_click(
        &self,
        uuid: Uuid,
        window_id: i32,
        slot: i16,
        button: i8,
        mode: i32,
        services: &HostServices,
    ) -> Result<(), wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::LIMBO_INVENTORY_CLICK) {
            return Ok(());
        }
        let mut rt = self.prepare_runtime_guard(services);
        let func_unit = rt
            .instance
            .get_typed_func::<(i32, i32, i32, i32, i32), ()>(&rt.store, "on_limbo_inventory_click")
            .ok();
        let func_i32 = rt
            .instance
            .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&rt.store, "on_limbo_inventory_click")
            .ok();
        if func_unit.is_none() && func_i32.is_none() {
            return Ok(());
        }
        let mut fallback = LEGACY_SCRATCH_BASE;
        let Some(u_buf) = alloc_and_write_bytes(&mut rt, uuid.as_bytes(), &mut fallback) else {
            return Ok(());
        };
        let args = (
            u_buf.ptr,
            window_id,
            i32::from(slot),
            i32::from(button),
            mode,
        );
        let res = if let Some(f) = func_unit {
            f.call(&mut rt.store, args)
        } else if let Some(f) = func_i32 {
            f.call(&mut rt.store, args).map(|_| ())
        } else {
            Ok(())
        };
        free_guest_buffers(&mut rt, &[u_buf]);
        res
    }
}
