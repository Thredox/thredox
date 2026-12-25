pub mod commands;
pub mod event_bus;
mod extended_event_bus;
pub mod limbo;
mod limbo_extra;
mod play_events;
mod session;

pub(crate) use commands::build_command_handler;

use super::exports::ExportedWasmHooks;
use super::instance_pool::WasmInstancePool;
use super::runtime::{
    alloc_and_write_bytes, free_guest_buffers, prepare_host_state, HostServices, LoadedWasmPlugin,
    WasmCallbackInvoker, WasmPluginRuntime, LEGACY_SCRATCH_BASE, WASM_FUEL_BUDGET,
};
use super::runtime_lock::ManagedRuntimeGuard;
use crate::command::CommandRegistry;
use crate::permissions::PermissionTristate;
use crate::registry::SessionRegistry;
use crate::router::Router;
use crate::scheduler::Scheduler;
use commands::invoke_timer_on_pool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct HookOutcome {
    pub(crate) cancelled: bool,
    pub(crate) deny_reason: Option<String>,
    pub(crate) mutated_motd: Option<String>,
    pub(crate) max_players: Option<i32>,
    pub(crate) online_players: Option<usize>,
    pub(crate) sample_players: Option<Vec<(String, Uuid)>>,
    pub(crate) redirected_server: Option<String>,
    pub(crate) limbo_world: Option<i32>,
    pub(crate) limbo_message: Option<String>,
    pub(crate) modified_message: Option<String>,
}

impl LoadedWasmPlugin {
    pub(super) fn create_invoker(
        pool: &Arc<WasmInstancePool>,
        active: &Arc<AtomicBool>,
        name: &str,
        services: HostServices,
    ) -> WasmCallbackInvoker {
        let pool_weak = Arc::downgrade(pool);
        let active_flag = active.clone();
        let plugin_name = name.to_string();

        Arc::new(move |callback_id: i32| {
            if !active_flag.load(Ordering::SeqCst) {
                return;
            }
            let Some(pool_arc) = pool_weak.upgrade() else {
                return;
            };
            if !pool_arc.exports_hook(ExportedWasmHooks::SCHEDULED_TASK) {
                return;
            }

            let invoker_self = Arc::new({
                let pw = pool_weak.clone();
                let af = active_flag.clone();
                let pn = plugin_name.clone();
                let svc = services.clone();
                move |inner_cb_id: i32| {
                    if !af.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Some(inner_pool) = pw.upgrade() {
                        invoke_timer_on_pool(&inner_pool, &af, &pn, inner_cb_id, svc.clone(), None);
                    }
                }
            });

            invoke_timer_on_pool(
                &pool_arc,
                &active_flag,
                &plugin_name,
                callback_id,
                services.clone(),
                Some(invoker_self),
            );
        })
    }

    pub(super) fn lock_and_prepare_hook<'a>(
        &'a self,
        services: &HostServices,
    ) -> ManagedRuntimeGuard<'a> {
        self.prepare_runtime_guard(services)
    }

    /// Invokes an exported hook function with a sandbox fuel budget.
    /// Returns `true` if the plugin explicitly requested event cancellation.
    pub fn call_hook(
        &self,
        hook_name: &str,
        registry: Arc<SessionRegistry>,
        router: Arc<Router>,
    ) -> Result<bool, wasmi::Error> {
        self.call_hook_with_services(hook_name, registry, router, None, None)
    }

    /// Invokes an exported hook function with full host services access.
    pub fn call_hook_with_services(
        &self,
        hook_name: &str,
        registry: Arc<SessionRegistry>,
        router: Arc<Router>,
        scheduler: Option<Arc<Scheduler>>,
        command_registry: Option<Arc<CommandRegistry>>,
    ) -> Result<bool, wasmi::Error> {
        self.call_hook_with_all_services(
            hook_name,
            &HostServices {
                registry: Some(registry),
                router: Some(router),
                scheduler,
                command_registry,
                permission_manager: None,
                limbo_manager: None,
            },
        )
    }

    pub(crate) fn call_hook_with_all_services(
        &self,
        hook_name: &str,
        services: &HostServices,
    ) -> Result<bool, wasmi::Error> {
        if let Some(flag) = ExportedWasmHooks::from_hook_name(hook_name) {
            if !self.exports_hook(flag) {
                return Ok(false);
            }
        }
        let mut rt = self.lock_and_prepare_hook(services);
        invoke_zero_arg_hook(&mut rt, hook_name)?;
        Ok(rt.store.data().event_cancelled)
    }

    /// Invokes optional exported `on_permission_check(uuid_ptr: i32, node_ptr: i32, node_len: i32) -> i32`.
    /// Returns `PermissionTristate`: `1` = Allow, `-1` = Deny, `0` (or unexported) = Undefined.
    pub fn check_permission(
        &self,
        uuid: Uuid,
        node: &str,
        registry: Arc<SessionRegistry>,
        router: Arc<Router>,
    ) -> Result<PermissionTristate, wasmi::Error> {
        let services = HostServices {
            registry: Some(registry),
            router: Some(router),
            scheduler: None,
            command_registry: None,
            permission_manager: None,
            limbo_manager: None,
        };
        self.check_permission_with_services(uuid, node, &services)
    }

    pub(crate) fn check_permission_with_services(
        &self,
        uuid: Uuid,
        node: &str,
        services: &HostServices,
    ) -> Result<PermissionTristate, wasmi::Error> {
        if !self.exports_hook(ExportedWasmHooks::PERMISSION_CHECK)
            || !self.active.load(Ordering::SeqCst)
        {
            return Ok(PermissionTristate::Undefined);
        }

        // Waits for other plugins so cross-plugin queries never degrade spuriously,
        // while wait-free skipping same-thread self re-entrancy and AB-BA cycles.
        let Some(mut rt) = self.pool.try_acquire_for_permission() else {
            return Ok(PermissionTristate::Undefined);
        };
        let invoker = Self::create_invoker(&self.pool, &self.active, &self.name, services.clone());
        prepare_host_state(rt.store.data_mut(), services, Some(invoker));
        let _ = rt.store.set_fuel(WASM_FUEL_BUDGET);

        let Ok(func) = rt
            .instance
            .get_typed_func::<(i32, i32, i32), i32>(&rt.store, "on_permission_check")
        else {
            return Ok(PermissionTristate::Undefined);
        };

        let mut fallback = LEGACY_SCRATCH_BASE;
        let ub = alloc_and_write_bytes(&mut rt, uuid.as_bytes(), &mut fallback);
        let nb = alloc_and_write_bytes(&mut rt, node.as_bytes(), &mut fallback);
        let (Some(u_buf), Some(n_buf)) = (ub, nb) else {
            return Ok(PermissionTristate::Undefined);
        };

        let decision = func.call(&mut rt.store, (u_buf.ptr, n_buf.ptr, n_buf.len as i32));
        free_guest_buffers(&mut rt, &[u_buf, n_buf]);
        let decision = decision?;

        Ok(match decision {
            1 => PermissionTristate::Allow,
            -1 => PermissionTristate::Deny,
            _ => PermissionTristate::Undefined,
        })
    }
}

pub(crate) fn invoke_zero_arg_hook(
    rt: &mut WasmPluginRuntime,
    hook_name: &str,
) -> Result<(), wasmi::Error> {
    if let Ok(func) = rt.instance.get_typed_func::<(), i32>(&rt.store, hook_name) {
        let _ = func.call(&mut rt.store, ())?;
    } else if let Ok(func) = rt.instance.get_typed_func::<(), ()>(&rt.store, hook_name) {
        func.call(&mut rt.store, ())?;
    }
    Ok(())
}
