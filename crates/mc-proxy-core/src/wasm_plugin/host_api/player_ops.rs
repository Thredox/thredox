use super::super::runtime::{
    read_wasm_string, read_wasm_uuid, write_wasm_bytes, write_wasm_bytes_or_needed, WasmHostState,
};
use crate::permissions::{CommandSource, PermissionManager};
use crate::registry::PlayerSessionEvent;
use crate::text_component::TextComponent;

#[derive(serde::Serialize)]
struct OnlinePlayerEntry {
    uuid: String,
    username: String,
    server: String,
}

pub(super) fn register(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    register_logging_and_messaging(linker)?;
    register_player_actions(linker)?;
    register_player_queries(linker)?;
    Ok(())
}

fn register_logging_and_messaging(
    linker: &mut wasmi::Linker<WasmHostState>,
) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_log",
        |caller: wasmi::Caller<'_, WasmHostState>, level: i32, ptr: i32, len: i32| {
            let msg = read_wasm_string(&caller, ptr, len).unwrap_or_default();
            let p_name = caller.data().plugin_name.clone();
            match level {
                0 => tracing::trace!(target: "wasm_plugin", plugin = %p_name, "{}", msg),
                1 => tracing::debug!(target: "wasm_plugin", plugin = %p_name, "{}", msg),
                2 => tracing::info!(target: "wasm_plugin", plugin = %p_name, "{}", msg),
                3 => tracing::warn!(target: "wasm_plugin", plugin = %p_name, "{}", msg),
                _ => tracing::error!(target: "wasm_plugin", plugin = %p_name, "{}", msg),
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_get_online_count",
        |caller: wasmi::Caller<'_, WasmHostState>| -> i32 {
            caller
                .data()
                .registry
                .as_ref()
                .map_or(0, |r| r.online_count() as i32)
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_broadcast",
        |caller: wasmi::Caller<'_, WasmHostState>, ptr: i32, len: i32| {
            if let (Some(msg), Some(ref reg)) =
                (read_wasm_string(&caller, ptr, len), &caller.data().registry)
            {
                let formatted = TextComponent::to_legacy_string(&msg);
                reg.broadcast(PlayerSessionEvent::SendMessage(formatted));
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_send_player_message",
        |caller: wasmi::Caller<'_, WasmHostState>, uuid_ptr: i32, msg_ptr: i32, msg_len: i32| {
            if let (Some(id), Some(msg), Some(ref reg)) = (
                read_wasm_uuid(&caller, uuid_ptr),
                read_wasm_string(&caller, msg_ptr, msg_len),
                &caller.data().registry,
            ) {
                let formatted = TextComponent::to_legacy_string(&msg);
                reg.send_to_player(&id, PlayerSessionEvent::SendMessage(formatted));
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_send_title",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         title_ptr: i32,
         title_len: i32,
         sub_ptr: i32,
         sub_len: i32,
         fade_in: i32,
         stay: i32,
         fade_out: i32|
         -> i32 {
            let Some(id) = read_wasm_uuid(&caller, uuid_ptr) else {
                return 0;
            };
            let Some(title_raw) = read_wasm_string(&caller, title_ptr, title_len) else {
                return 0;
            };
            let title = TextComponent::to_legacy_string(&title_raw);
            let subtitle = if sub_len > 0 {
                read_wasm_string(&caller, sub_ptr, sub_len)
                    .map(|s| TextComponent::to_legacy_string(&s))
            } else {
                None
            };
            let (fi, st, fo) = if fade_in >= 0 && stay >= 0 && fade_out >= 0 {
                (Some(fade_in), Some(stay), Some(fade_out))
            } else {
                (None, None, None)
            };
            let Some(ref reg) = caller.data().registry else {
                return 0;
            };
            if reg.send_to_player(
                &id,
                PlayerSessionEvent::SendTitle {
                    title,
                    subtitle,
                    fade_in: fi,
                    stay: st,
                    fade_out: fo,
                },
            ) {
                1
            } else {
                0
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_send_actionbar",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         msg_ptr: i32,
         msg_len: i32|
         -> i32 {
            let Some(id) = read_wasm_uuid(&caller, uuid_ptr) else {
                return 0;
            };
            let Some(msg) = read_wasm_string(&caller, msg_ptr, msg_len) else {
                return 0;
            };
            let Some(ref reg) = caller.data().registry else {
                return 0;
            };
            let formatted = TextComponent::to_legacy_string(&msg);
            if reg.send_to_player(&id, PlayerSessionEvent::SendActionBar(formatted)) {
                1
            } else {
                0
            }
        },
    )?;

    Ok(())
}

fn register_player_actions(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    // Legacy alias for SwitchServer kept for ABI v1 compatibility.
    linker.func_wrap(
        "env",
        "thredox_transfer_player",
        |caller: wasmi::Caller<'_, WasmHostState>, uuid_ptr: i32, srv_ptr: i32, srv_len: i32| {
            if let (Some(id), Some(srv), Some(ref reg)) = (
                read_wasm_uuid(&caller, uuid_ptr),
                read_wasm_string(&caller, srv_ptr, srv_len),
                &caller.data().registry,
            ) {
                reg.send_to_player(&id, PlayerSessionEvent::SwitchServer(srv));
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_kick_player",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         reason_ptr: i32,
         reason_len: i32|
         -> i32 {
            let Some(id) = read_wasm_uuid(&caller, uuid_ptr) else {
                return 0;
            };
            let Some(reason) = read_wasm_string(&caller, reason_ptr, reason_len) else {
                return 0;
            };
            let Some(ref reg) = caller.data().registry else {
                return 0;
            };
            let formatted = TextComponent::to_legacy_string(&reason);
            if reg.send_to_player(&id, PlayerSessionEvent::Kick(formatted)) {
                1
            } else {
                0
            }
        },
    )?;

    // Programmatic plugin switches intentionally bypass `restricted = true`;
    // plugins that want to enforce server permissions should check `player::has_permission`
    // with `thredox.server.<server>` first.
    linker.func_wrap(
        "env",
        "thredox_switch_server",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         srv_ptr: i32,
         srv_len: i32|
         -> i32 {
            let Some(id) = read_wasm_uuid(&caller, uuid_ptr) else {
                return 0;
            };
            let Some(srv) = read_wasm_string(&caller, srv_ptr, srv_len) else {
                return 0;
            };
            if srv.trim().is_empty() {
                return 0;
            }
            let Some(ref reg) = caller.data().registry else {
                return 0;
            };
            if reg.send_to_player(&id, PlayerSessionEvent::SwitchServer(srv)) {
                1
            } else {
                0
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_transfer_external",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         host_ptr: i32,
         host_len: i32,
         port: i32|
         -> i32 {
            let Some(id) = read_wasm_uuid(&caller, uuid_ptr) else {
                return 0;
            };
            let Some(host) = read_wasm_string(&caller, host_ptr, host_len) else {
                return 0;
            };
            let Ok(port_u16) = u16::try_from(port) else {
                return 0;
            };
            let Some(ref reg) = caller.data().registry else {
                return 0;
            };
            if reg.send_to_player(
                &id,
                PlayerSessionEvent::Transfer {
                    host,
                    port: port_u16,
                },
            ) {
                1
            } else {
                0
            }
        },
    )?;

    Ok(())
}

fn register_player_queries(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_get_player_server",
        |mut caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         out_ptr: i32,
         out_max_len: i32|
         -> i32 {
            let Some(id) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            let server_name = {
                let Some(ref reg) = caller.data().registry else {
                    return -1;
                };
                if let Some(player) = reg.get_by_uuid(&id) {
                    player.current_server
                } else if let Some((src_uuid, _, ref srv, _)) = caller.data().current_command_source
                {
                    if src_uuid == id {
                        srv.clone()
                    } else {
                        return -1;
                    }
                } else {
                    return -1;
                }
            };
            write_wasm_bytes(&mut caller, out_ptr, server_name.as_bytes(), out_max_len)
                .unwrap_or(-1)
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_get_online_players",
        |mut caller: wasmi::Caller<'_, WasmHostState>, out_ptr: i32, out_max_len: i32| -> i32 {
            let players: Vec<OnlinePlayerEntry> = caller
                .data()
                .registry
                .as_ref()
                .map(|r| {
                    r.all_players()
                        .into_iter()
                        .map(|p| OnlinePlayerEntry {
                            uuid: p.uuid.to_string(),
                            username: p.username,
                            server: p.current_server,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let Ok(json_bytes) = serde_json::to_vec(&players) else {
                return -1;
            };
            write_wasm_bytes_or_needed(&mut caller, out_ptr, &json_bytes, out_max_len)
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_get_player_protocol",
        |caller: wasmi::Caller<'_, WasmHostState>, uuid_ptr: i32| -> i32 {
            let Some(id) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            resolve_known_player_protocol(caller.data(), id).unwrap_or(-1)
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_has_permission",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         node_ptr: i32,
         node_len: i32|
         -> i32 {
            let Some(id) = read_wasm_uuid(&caller, uuid_ptr) else {
                return 0;
            };
            let Some(node) = read_wasm_string(&caller, node_ptr, node_len) else {
                return 0;
            };
            let data = caller.data();
            let Some(source) = resolve_permission_source(data, id) else {
                return 0;
            };

            let cfg_opt = data.router.as_ref().map(|r| r.config().load());
            let allowed = match (&data.permission_manager, cfg_opt) {
                (Some(pm), Some(cfg)) => pm.check_permission(&source, &node, &cfg),
                (None, Some(cfg)) => PermissionManager::has_permission(&source, &node, &cfg),
                _ => false,
            };
            if allowed {
                1
            } else {
                0
            }
        },
    )?;

    Ok(())
}

fn resolve_known_player_protocol(data: &WasmHostState, id: uuid::Uuid) -> Option<i32> {
    if let Some(ref reg) = data.registry {
        if let Some(proto) = reg.get_protocol_version(&id) {
            return Some(proto);
        }
    }
    if let Some((src_uuid, _, _, proto)) = data.current_command_source {
        if src_uuid == id && proto > 0 {
            return Some(proto);
        }
    }
    None
}

fn resolve_permission_source(data: &WasmHostState, id: uuid::Uuid) -> Option<CommandSource> {
    let resolved_proto = resolve_known_player_protocol(data, id);
    if let Some(ref reg) = data.registry {
        if let Some(p) = reg.get_by_uuid(&id) {
            return Some(CommandSource::Player {
                uuid: p.uuid,
                username: p.username,
                current_server: p.current_server,
                protocol_version: resolved_proto.unwrap_or(777),
            });
        }
    }
    if let Some((src_uuid, ref name, ref srv, proto)) = data.current_command_source {
        if src_uuid == id {
            return Some(CommandSource::Player {
                uuid: src_uuid,
                username: name.clone(),
                current_server: srv.clone(),
                protocol_version: proto,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{PlayerInfo, SessionRegistry};
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicI32};
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc;
    use uuid::Uuid;

    #[test]
    fn resolve_permission_source_uses_registered_protocol_version() {
        let reg = Arc::new(SessionRegistry::new());
        let uuid_116 = Uuid::new_v4();
        let uuid_120 = Uuid::new_v4();
        let (tx1, _rx1) = mpsc::channel(crate::registry::MAX_INTERNAL_QUEUE_CAPACITY);
        let (tx2, _rx2) = mpsc::channel(crate::registry::MAX_INTERNAL_QUEUE_CAPACITY);
        reg.register_session_with_protocol(
            PlayerInfo {
                uuid: uuid_116,
                username: "LegacyUser".to_string(),
                current_server: "lobby".to_string(),
                client_addr: std::net::SocketAddr::from(([127, 0, 0, 1], 40001)),
                ping_ms: 5,
            },
            754,
            tx1,
        );
        reg.register_session_with_protocol(
            PlayerInfo {
                uuid: uuid_120,
                username: "ModernUser".to_string(),
                current_server: "survival".to_string(),
                client_addr: std::net::SocketAddr::from(([127, 0, 0, 1], 40002)),
                ping_ms: 8,
            },
            765,
            tx2,
        );

        let state = WasmHostState {
            plugin_id: "test".to_string(),
            plugin_name: "Test".to_string(),
            plugins_root: PathBuf::from("."),
            event_cancelled: false,
            deny_reason: None,
            mutated_motd: None,
            max_players_override: None,
            online_players_override: None,
            sample_players: None,
            sample_players_modified: false,
            redirected_server: None,
            limbo_world: None,
            limbo_message: None,
            disconnect_reason: None,
            chat_is_signed: false,
            modified_chat_message: None,
            modified_command: None,
            tab_suggestions: Vec::new(),
            tab_modified: false,
            cookie_key: None,
            cookie_key_modified: false,
            cookie_payload: None,
            cookie_payload_modified: false,
            command_replies: Vec::new(),
            current_command_source: None,
            registry: Some(reg),
            router: None,
            scheduler: None,
            command_registry: None,
            permission_manager: None,
            limbo_manager: None,
            task_handles: Arc::new(Mutex::new(HashMap::new())),
            next_task_id: Arc::new(AtomicI32::new(1)),
            registered_commands: Arc::new(Mutex::new(Vec::new())),
            plugin_invoker: None,
            pool_weak: None,
            active: Arc::new(AtomicBool::new(true)),
            limbo_generic_subscribed: Arc::new(AtomicBool::new(false)),
            limits: crate::wasm_plugin::runtime::default_wasm_store_limits(),
        };

        let src1 = resolve_permission_source(&state, uuid_116);
        assert!(matches!(
            src1,
            Some(CommandSource::Player {
                protocol_version: 754,
                ..
            })
        ));
        let src2 = resolve_permission_source(&state, uuid_120);
        assert!(matches!(
            src2,
            Some(CommandSource::Player {
                protocol_version: 765,
                ..
            })
        ));
    }
}
