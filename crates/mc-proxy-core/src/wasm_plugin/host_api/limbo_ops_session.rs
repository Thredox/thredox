use crate::limbo::{parse_limbo_item_spec, MAX_LIMBO_RAW_PACKET_BYTES};
use crate::wasm_plugin::runtime::{
    read_wasm_bytes, read_wasm_string, read_wasm_uuid, WasmHostState,
};
use mc_limbo::{GameMode, Location};
use std::sync::atomic::Ordering;

pub(super) fn register(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    register_basic_ops(linker)?;
    register_rich_ops(linker)?;
    Ok(())
}

fn register_basic_ops(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_limbo_spawn_player",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         world_id: i32,
         x: f64,
         y: f64,
         z: f64,
         yaw: f32,
         pitch: f32,
         gm: i32|
         -> i32 {
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(gamemode) = parse_gamemode(gm) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let spawn = Location::new(x, y, z, yaw, pitch);
            let reg = caller.data().registry.as_deref();
            if limbo.spawn_player(reg, uuid, world_id, spawn, gamemode) {
                1
            } else {
                -1
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_release_to_server",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         srv_ptr: i32,
         srv_len: i32|
         -> i32 {
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            if srv_len < 0 {
                return -1;
            }
            let target = if srv_len > 0 {
                let Some(srv) = read_wasm_string(&caller, srv_ptr, srv_len) else {
                    return -1;
                };
                Some(srv)
            } else {
                None
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let Some(handle) = limbo.session(&uuid) else {
                return -1;
            };
            i32::from(handle.release_to_server(target))
                .checked_mul(2)
                .map_or(-1, |v| v - 1)
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_pass_login",
        |caller: wasmi::Caller<'_, WasmHostState>, uuid_ptr: i32| -> i32 {
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let Some(handle) = limbo.session(&uuid) else {
                return -1;
            };
            if handle.pass_login() {
                1
            } else {
                -1
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_teleport",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         x: f64,
         y: f64,
         z: f64,
         yaw: f32,
         pitch: f32|
         -> i32 {
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let Some(handle) = limbo.session(&uuid) else {
                return -1;
            };
            if handle.teleport(Location::new(x, y, z, yaw, pitch)) {
                1
            } else {
                -1
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_send_map",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         slot: i32,
         rgb128_ptr: i32,
         rgb_len: i32|
         -> i32 {
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            if !(0..=45).contains(&slot) || rgb_len <= 0 || rgb_len > 65_536 {
                return -1;
            }
            let Some(pixels) = read_wasm_bytes(&caller, rgb128_ptr, rgb_len) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let Some(handle) = limbo.session(&uuid) else {
                return -1;
            };
            if handle.send_map(slot as i16, &pixels) {
                1
            } else {
                -1
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_set_on_kick",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         world_id: i32,
         msg_ptr: i32,
         msg_len: i32|
         -> i32 {
            if msg_len < 0 || (msg_len as usize) > 4096 {
                return -1;
            }
            let message = if msg_len > 0 {
                let Some(text) = read_wasm_string(&caller, msg_ptr, msg_len) else {
                    return -1;
                };
                if text.is_empty() {
                    None
                } else {
                    Some(text)
                }
            } else {
                None
            };
            let target_uuid = if uuid_ptr > 0 {
                let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                    return -1;
                };
                Some(uuid)
            } else {
                None
            };
            let data = caller.data();
            let Some(ref limbo) = data.limbo_manager else {
                return -1;
            };
            let ok = match target_uuid {
                Some(uuid) => limbo.set_player_kick_rule(&data.plugin_id, uuid, world_id, message),
                None => limbo.set_global_kick_rule(&data.plugin_id, world_id, message),
            };
            if ok {
                1
            } else {
                -1
            }
        },
    )?;

    Ok(())
}

fn register_rich_ops(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_limbo_set_game_mode",
        |caller: wasmi::Caller<'_, WasmHostState>, uuid_ptr: i32, gm: i32| -> i32 {
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(gamemode) = parse_gamemode(gm) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let Some(handle) = limbo.session(&uuid) else {
                return -1;
            };
            if handle.set_game_mode(gamemode) {
                1
            } else {
                -1
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_set_falling",
        |caller: wasmi::Caller<'_, WasmHostState>, uuid_ptr: i32, allow_falling: i32| -> i32 {
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let Some(handle) = limbo.session(&uuid) else {
                return -1;
            };
            if handle.set_falling(allow_falling != 0) {
                1
            } else {
                -1
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_send_abilities",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         flags: i32,
         flying_speed: f32,
         fov_modifier: f32|
         -> i32 {
            if !(0..=255).contains(&flags) {
                return -1;
            }
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let Some(handle) = limbo.session(&uuid) else {
                return -1;
            };
            if handle.send_abilities(flags as u8, flying_speed, fov_modifier) {
                1
            } else {
                -1
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_send_world_time",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         world_age: i64,
         time_of_day: i64,
         tick_day: i32|
         -> i32 {
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let Some(handle) = limbo.session(&uuid) else {
                return -1;
            };
            if handle.send_world_time(world_age, time_of_day, tick_day != 0) {
                1
            } else {
                -1
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_set_slot_item",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         slot: i32,
         spec_ptr: i32,
         spec_len: i32|
         -> i32 {
            if !(0..=45).contains(&slot) || spec_len < 0 || (spec_len as usize) > 65_536 {
                return -1;
            }
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            let stack = if spec_len == 0 {
                None
            } else {
                let Some(spec) = read_wasm_string(&caller, spec_ptr, spec_len) else {
                    return -1;
                };
                match parse_limbo_item_spec(&spec) {
                    Ok(s) => s,
                    Err(_) => return -1,
                }
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let Some(handle) = limbo.session(&uuid) else {
                return -1;
            };
            if handle.set_slot(slot as i16, stack) {
                1
            } else {
                -1
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_send_map_with_item",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         map_id: i32,
         slot: i32,
         pixels_ptr: i32,
         pixels_len: i32|
         -> i32 {
            if (slot != -1 && !(0..=45).contains(&slot)) || pixels_len <= 0 || pixels_len > 65_536 {
                return -1;
            }
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(pixels) = read_wasm_bytes(&caller, pixels_ptr, pixels_len) else {
                return -1;
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let Some(handle) = limbo.session(&uuid) else {
                return -1;
            };
            if handle.send_map_with_id(slot as i16, map_id, &pixels) {
                1
            } else {
                -1
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_write_packet",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         packet_id: i32,
         payload_ptr: i32,
         payload_len: i32|
         -> i32 {
            if packet_id < 0
                || payload_len < 0
                || (payload_len as usize) > MAX_LIMBO_RAW_PACKET_BYTES
            {
                return -1;
            }
            let Some(uuid) = read_wasm_uuid(&caller, uuid_ptr) else {
                return -1;
            };
            let payload = if payload_len > 0 {
                let Some(bytes) = read_wasm_bytes(&caller, payload_ptr, payload_len) else {
                    return -1;
                };
                bytes
            } else {
                Vec::new()
            };
            let Some(ref limbo) = caller.data().limbo_manager else {
                return -1;
            };
            let Some(handle) = limbo.session(&uuid) else {
                return -1;
            };
            if handle.write_packet(packet_id, payload) {
                1
            } else {
                -1
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_subscribe_generic",
        |caller: wasmi::Caller<'_, WasmHostState>, enable: i32| -> i32 {
            caller
                .data()
                .limbo_generic_subscribed
                .store(enable != 0, Ordering::Relaxed);
            1
        },
    )?;

    Ok(())
}

fn parse_gamemode(gm: i32) -> Option<GameMode> {
    match gm {
        0 => Some(GameMode::Survival),
        1 => Some(GameMode::Creative),
        2 => Some(GameMode::Adventure),
        3 => Some(GameMode::Spectator),
        _ => None,
    }
}
