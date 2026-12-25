use super::super::exports::ExportedWasmHooks;
use super::super::instance_pool::WasmInstancePool;
use super::super::runtime::{
    alloc_and_write_bytes, free_guest_buffers, prepare_host_state, CommandDispatchServices,
    HostServices, WasmCallbackInvoker, LEGACY_SCRATCH_BASE, WASM_FUEL_BUDGET,
};
use crate::command::{CommandAction, CustomCommandHandler};
use crate::permissions::CommandSource;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tracing::{error, warn};
use uuid::Uuid;

pub(crate) fn invoke_timer_on_pool(
    pool: &Arc<WasmInstancePool>,
    active: &Arc<AtomicBool>,
    plugin_name: &str,
    callback_id: i32,
    services: HostServices,
    invoker: Option<WasmCallbackInvoker>,
) {
    if !active.load(Ordering::SeqCst) || !pool.exports_hook(ExportedWasmHooks::SCHEDULED_TASK) {
        return;
    }
    let mut rt = pool.acquire();
    if !active.load(Ordering::SeqCst) {
        return;
    }
    prepare_host_state(rt.store.data_mut(), &services, invoker);
    let _ = rt.store.set_fuel(WASM_FUEL_BUDGET);

    if let Ok(func) = rt
        .instance
        .get_typed_func::<i32, ()>(&rt.store, "on_scheduled_task")
    {
        if let Err(e) = func.call(&mut rt.store, callback_id) {
            error!(target: "wasm_plugin", plugin = %plugin_name, error = %e, "Error executing on_scheduled_task");
        }
    } else if let Ok(func) = rt
        .instance
        .get_typed_func::<i32, i32>(&rt.store, "on_scheduled_task")
    {
        if let Err(e) = func.call(&mut rt.store, callback_id) {
            error!(target: "wasm_plugin", plugin = %plugin_name, error = %e, "Error executing on_scheduled_task");
        }
    } else if let Ok(func) = rt
        .instance
        .get_typed_func::<i32, ()>(&rt.store, "thredox_timer_callback")
    {
        if let Err(e) = func.call(&mut rt.store, callback_id) {
            error!(target: "wasm_plugin", plugin = %plugin_name, error = %e, "Error executing thredox_timer_callback");
        }
    } else if let Ok(func) = rt
        .instance
        .get_typed_func::<i32, i32>(&rt.store, "thredox_timer_callback")
    {
        if let Err(e) = func.call(&mut rt.store, callback_id) {
            error!(target: "wasm_plugin", plugin = %plugin_name, error = %e, "Error executing thredox_timer_callback");
        }
    } else if let Ok(func) = rt
        .instance
        .get_typed_func::<(), ()>(&rt.store, "on_scheduled_task")
    {
        if let Err(e) = func.call(&mut rt.store, ()) {
            error!(target: "wasm_plugin", plugin = %plugin_name, error = %e, "Error executing on_scheduled_task");
        }
    } else {
        warn!(target: "wasm_plugin", plugin = %plugin_name, callback_id, "WASM module has no matching timer callback export");
    }
}

pub(crate) fn build_command_handler(
    services: CommandDispatchServices,
    cmd_name: String,
) -> CustomCommandHandler {
    Arc::new(
        move |source: &CommandSource, args: &[&str]| -> CommandAction {
            if !services.active.load(Ordering::SeqCst) {
                return CommandAction::PassThrough;
            }
            let Some(pool) = services.pool_weak.upgrade() else {
                return CommandAction::PassThrough;
            };
            if !pool.exports_hook(ExportedWasmHooks::COMMAND) {
                return CommandAction::PassThrough;
            }

            let mut rt = pool.acquire();
            if !services.active.load(Ordering::SeqCst) {
                return CommandAction::PassThrough;
            }

            prepare_host_state(
                rt.store.data_mut(),
                &services.host,
                services.plugin_invoker.clone(),
            );

            let (sender_uuid, is_console, cmd_src_meta) = match source {
                CommandSource::Console => (Uuid::nil(), 1i32, None),
                CommandSource::Player {
                    uuid,
                    username,
                    current_server,
                    protocol_version,
                } => (
                    *uuid,
                    0i32,
                    Some((
                        *uuid,
                        username.clone(),
                        current_server.clone(),
                        *protocol_version,
                    )),
                ),
            };
            rt.store.data_mut().current_command_source = cmd_src_meta;
            let _ = rt.store.set_fuel(WASM_FUEL_BUDGET);

            let func_unit = rt
                .instance
                .get_typed_func::<(i32, i32, i32, i32, i32, i32), ()>(&rt.store, "on_command")
                .ok();
            let func_i32 = rt
                .instance
                .get_typed_func::<(i32, i32, i32, i32, i32, i32), i32>(&rt.store, "on_command")
                .ok();

            if func_unit.is_none() && func_i32.is_none() {
                rt.store.data_mut().current_command_source = None;
                return CommandAction::Reply(format!(
                    "<red>Plugin '{}' registered '/{}' without an on_command export.</red>",
                    services.plugin_name, cmd_name
                ));
            }

            let args_joined = args.join(" ");
            let mut fallback = LEGACY_SCRATCH_BASE;
            let ub = alloc_and_write_bytes(&mut rt, sender_uuid.as_bytes(), &mut fallback);
            let cb = alloc_and_write_bytes(&mut rt, cmd_name.as_bytes(), &mut fallback);
            let ab = alloc_and_write_bytes(&mut rt, args_joined.as_bytes(), &mut fallback);

            let (Some(u_buf), Some(c_buf), Some(a_buf)) = (ub, cb, ab) else {
                rt.store.data_mut().current_command_source = None;
                return CommandAction::Reply(
                    "<red>Failed writing command arguments to WASM memory.</red>".into(),
                );
            };

            let call_res = if let Some(func) = func_unit {
                func.call(
                    &mut rt.store,
                    (
                        u_buf.ptr,
                        is_console,
                        c_buf.ptr,
                        c_buf.len as i32,
                        a_buf.ptr,
                        a_buf.len as i32,
                    ),
                )
            } else if let Some(func) = func_i32 {
                func.call(
                    &mut rt.store,
                    (
                        u_buf.ptr,
                        is_console,
                        c_buf.ptr,
                        c_buf.len as i32,
                        a_buf.ptr,
                        a_buf.len as i32,
                    ),
                )
                .map(|_| ())
            } else {
                Ok(())
            };

            free_guest_buffers(&mut rt, &[u_buf, c_buf, a_buf]);
            rt.store.data_mut().current_command_source = None;

            if let Err(e) = call_res {
                error!(
                    target: "wasm_plugin",
                    plugin = %services.plugin_name,
                    command = %cmd_name,
                    error = %e,
                    "Error executing on_command in WASM plugin"
                );
                return CommandAction::Reply(format!(
                    "<red>Error executing plugin command '/{}': {}</red>",
                    cmd_name, e
                ));
            }

            let replies = std::mem::take(&mut rt.store.data_mut().command_replies);
            if replies.is_empty() {
                CommandAction::Handled
            } else {
                CommandAction::Reply(replies.join("\n"))
            }
        },
    )
}
