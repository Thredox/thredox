use super::super::blocking_gate::spawn_wasm_blocking_bounded;
use super::super::hooks::build_command_handler;
use super::super::runtime::{
    read_wasm_bytes, read_wasm_string, write_wasm_bytes_or_needed, CommandDispatchServices,
    HostServices, WasmHostState,
};
use super::super::sandbox::{
    read_sandboxed_config, write_sandboxed_config, MAX_PLUGIN_CONFIG_BYTES,
};
use crate::scheduler::{Scheduler, TaskOwner};
use crate::text_component::TextComponent;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tracing::warn;

pub(super) fn register(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    register_event_and_command_fns(linker)?;
    register_scheduler_fns(linker)?;
    register_config_fns(linker)?;
    Ok(())
}

fn register_event_and_command_fns(
    linker: &mut wasmi::Linker<WasmHostState>,
) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_cancel_event",
        |mut caller: wasmi::Caller<'_, WasmHostState>| {
            caller.data_mut().event_cancelled = true;
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_register_command",
        |caller: wasmi::Caller<'_, WasmHostState>, ptr: i32, len: i32| -> i32 {
            let Some(cmd) = read_wasm_string(&caller, ptr, len) else {
                return 0;
            };
            let cmd_key = cmd.trim().trim_start_matches('/').to_lowercase();
            if cmd_key.is_empty() {
                return 0;
            }
            let data = caller.data();
            let Some(ref cr) = data.command_registry else {
                return 0;
            };
            let Some(ref pool_weak) = data.pool_weak else {
                cr.register_command(&cmd_key, None);
                return 1;
            };

            let services = CommandDispatchServices {
                plugin_name: data.plugin_name.clone(),
                pool_weak: pool_weak.clone(),
                active: data.active.clone(),
                host: HostServices {
                    registry: data.registry.clone(),
                    router: data.router.clone(),
                    scheduler: data.scheduler.clone(),
                    command_registry: Some(cr.clone()),
                    permission_manager: data.permission_manager.clone(),
                    limbo_manager: data.limbo_manager.clone(),
                },
                plugin_invoker: data.plugin_invoker.clone(),
            };
            let handler = build_command_handler(services, cmd_key.clone());
            cr.register_command(&cmd_key, Some(handler));

            let mut cmds = data
                .registered_commands
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !cmds.contains(&cmd_key) {
                cmds.push(cmd_key);
            }
            1
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_deny_login",
        |mut caller: wasmi::Caller<'_, WasmHostState>, reason_ptr: i32, reason_len: i32| {
            let reason = read_wasm_string(&caller, reason_ptr, reason_len)
                .map(|r| TextComponent::to_legacy_string(&r))
                .unwrap_or_else(|| "Disconnected by plugin".to_string());
            caller.data_mut().event_cancelled = true;
            caller.data_mut().deny_reason = Some(reason);
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_set_ping_motd",
        |mut caller: wasmi::Caller<'_, WasmHostState>, motd_ptr: i32, motd_len: i32| {
            if let Some(motd) = read_wasm_string(&caller, motd_ptr, motd_len) {
                caller.data_mut().mutated_motd = Some(motd);
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_redirect_server",
        |mut caller: wasmi::Caller<'_, WasmHostState>, srv_ptr: i32, srv_len: i32| {
            if let Some(srv) = read_wasm_string(&caller, srv_ptr, srv_len) {
                if !srv.trim().is_empty() {
                    caller.data_mut().redirected_server = Some(srv);
                }
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_reply_command",
        |mut caller: wasmi::Caller<'_, WasmHostState>, msg_ptr: i32, msg_len: i32| {
            if let Some(msg) = read_wasm_string(&caller, msg_ptr, msg_len) {
                let formatted = TextComponent::to_legacy_string(&msg);
                caller.data_mut().command_replies.push(formatted);
            }
        },
    )?;

    Ok(())
}

fn schedule_wasm_timer(
    data: &WasmHostState,
    delay_ms: i32,
    repeat_ms: Option<i32>,
    callback_id: i32,
) -> i32 {
    let (Some(ref sched), Some(ref inv)) = (&data.scheduler, &data.plugin_invoker) else {
        return 0;
    };
    let d = Duration::from_millis(delay_ms.max(0) as u64);
    let inv_clone = inv.clone();
    let mut builder = Scheduler::build_task(move || {
        let i = inv_clone.clone();
        async move {
            let _ = spawn_wasm_blocking_bounded(move || {
                i(callback_id);
            })
            .await;
        }
    })
    .delay(d)
    .owner(TaskOwner::Plugin(data.plugin_id.clone()));
    if let Some(period) = repeat_ms {
        builder = builder.repeat(Duration::from_millis(period.max(1) as u64));
    }
    let handle = sched.schedule_tracked(builder);
    let task_id = data.next_task_id.fetch_add(1, Ordering::SeqCst);
    data.task_handles
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(task_id, handle);
    task_id
}

fn register_scheduler_fns(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_schedule_once",
        |caller: wasmi::Caller<'_, WasmHostState>, delay_ms: i32, callback_id: i32| -> i32 {
            schedule_wasm_timer(caller.data(), delay_ms, None, callback_id)
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_schedule_repeating",
        |caller: wasmi::Caller<'_, WasmHostState>,
         delay_ms: i32,
         period_ms: i32,
         callback_id: i32|
         -> i32 {
            schedule_wasm_timer(caller.data(), delay_ms, Some(period_ms), callback_id)
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_cancel_task",
        |caller: wasmi::Caller<'_, WasmHostState>, task_id: i32| -> i32 {
            let data = caller.data();
            if let Some(handle) = data
                .task_handles
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&task_id)
            {
                handle.cancel();
                return 1;
            }
            0
        },
    )?;

    Ok(())
}

fn register_config_fns(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_config_read",
        |mut caller: wasmi::Caller<'_, WasmHostState>,
         key_ptr: i32,
         key_len: i32,
         out_ptr: i32,
         out_max_len: i32|
         -> i32 {
            let Some(key) = read_wasm_string(&caller, key_ptr, key_len) else {
                warn!(
                    target: "wasm_plugin",
                    plugin = %caller.data().plugin_id,
                    "Blocked thredox_config_read with unreadable key"
                );
                return -1;
            };
            let Some(bytes) = ({
                let data = caller.data();
                read_sandboxed_config(&data.plugins_root, &data.plugin_id, &key)
            }) else {
                return -1;
            };
            write_wasm_bytes_or_needed(&mut caller, out_ptr, &bytes, out_max_len)
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_config_write",
        |caller: wasmi::Caller<'_, WasmHostState>,
         key_ptr: i32,
         key_len: i32,
         val_ptr: i32,
         val_len: i32|
         -> i32 {
            let Some(key) = read_wasm_string(&caller, key_ptr, key_len) else {
                warn!(
                    target: "wasm_plugin",
                    plugin = %caller.data().plugin_id,
                    "Blocked thredox_config_write with unreadable key"
                );
                return -1;
            };
            if val_len < 0 || (val_len as usize) > MAX_PLUGIN_CONFIG_BYTES {
                warn!(
                    target: "wasm_plugin",
                    plugin = %caller.data().plugin_id,
                    key = %key,
                    len = val_len,
                    "Blocked config write exceeding 256 KiB limit"
                );
                return -1;
            }
            let Some(bytes) = read_wasm_bytes(&caller, val_ptr, val_len) else {
                return -1;
            };
            let data = caller.data();
            write_sandboxed_config(&data.plugins_root, &data.plugin_id, &key, &bytes)
        },
    )?;

    Ok(())
}
