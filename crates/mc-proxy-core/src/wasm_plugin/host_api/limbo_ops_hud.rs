use crate::limbo::{parse_limbo_item_spec, LimboSessionHandle};
use crate::wasm_plugin::runtime::{
    read_wasm_bytes, read_wasm_string, read_wasm_uuid, WasmHostState,
};
use mc_limbo::{BossBarColor, BossBarDivision};

const MAX_PACKED_BUFFER_BYTES: usize = 64 * 1024;
const MAX_SCOREBOARD_LINES: usize = 15;
const MAX_INVENTORY_SLOTS: usize = 54;

pub(super) fn register(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    register_bossbar_ops(linker)?;
    register_scoreboard_ops(linker)?;
    register_resource_pack_ops(linker)?;
    register_inventory_ops(linker)?;
    Ok(())
}

fn limbo_session_handle(
    caller: &wasmi::Caller<'_, WasmHostState>,
    uuid_ptr: i32,
) -> Option<LimboSessionHandle> {
    let uuid = read_wasm_uuid(caller, uuid_ptr)?;
    caller.data().limbo_manager.as_ref()?.session(&uuid)
}

fn ok_or_err(ok: bool) -> i32 {
    if ok {
        1
    } else {
        -1
    }
}

fn read_bounded_str(
    caller: &wasmi::Caller<'_, WasmHostState>,
    ptr: i32,
    len: i32,
    max_len: usize,
) -> Option<String> {
    if len < 0 || (len as usize) > max_len {
        return None;
    }
    if len == 0 {
        return Some(String::new());
    }
    read_wasm_string(caller, ptr, len)
}

fn unpack_strings_payload(
    bytes: &[u8],
    max_items: usize,
    max_item_bytes: usize,
) -> Option<Vec<String>> {
    if bytes.len() < 2 {
        return None;
    }
    let count = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
    if count > max_items {
        return None;
    }
    let mut offset = 2usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if offset + 2 > bytes.len() {
            return None;
        }
        let item_len = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as usize;
        offset += 2;
        if item_len > max_item_bytes || offset + item_len > bytes.len() {
            return None;
        }
        let s = std::str::from_utf8(&bytes[offset..offset + item_len]).ok()?;
        out.push(s.to_string());
        offset += item_len;
    }
    if offset != bytes.len() {
        return None;
    }
    Some(out)
}

fn register_bossbar_ops(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_limbo_send_boss_bar",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         bar_id_ptr: i32,
         title_ptr: i32,
         title_len: i32,
         progress: f32,
         color: i32,
         division: i32|
         -> i32 {
            let Some(handle) = limbo_session_handle(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(bar_id) = read_wasm_uuid(&caller, bar_id_ptr) else {
                return -1;
            };
            let Some(title) = read_bounded_str(&caller, title_ptr, title_len, 8192) else {
                return -1;
            };
            let (Some(c), Some(d)) = (
                BossBarColor::from_i32(color),
                BossBarDivision::from_i32(division),
            ) else {
                return -1;
            };
            ok_or_err(handle.send_boss_bar(bar_id, &title, progress, c, d))
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_update_boss_bar",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         bar_id_ptr: i32,
         title_ptr: i32,
         title_len: i32,
         progress: f32,
         color: i32,
         division: i32|
         -> i32 {
            let Some(handle) = limbo_session_handle(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(bar_id) = read_wasm_uuid(&caller, bar_id_ptr) else {
                return -1;
            };
            let title = if title_len < 0 {
                None
            } else {
                let Some(s) = read_bounded_str(&caller, title_ptr, title_len, 8192) else {
                    return -1;
                };
                Some(s)
            };
            let progress_opt = if progress.is_finite() && progress >= 0.0 {
                Some(progress)
            } else if progress == -1.0 {
                None
            } else {
                return -1;
            };
            let color_opt = if color < 0 {
                None
            } else {
                let Some(c) = BossBarColor::from_i32(color) else {
                    return -1;
                };
                Some(c)
            };
            let div_opt = if division < 0 {
                None
            } else {
                let Some(d) = BossBarDivision::from_i32(division) else {
                    return -1;
                };
                Some(d)
            };
            ok_or_err(handle.update_boss_bar(bar_id, title, progress_opt, color_opt, div_opt))
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_remove_boss_bar",
        |caller: wasmi::Caller<'_, WasmHostState>, uuid_ptr: i32, bar_id_ptr: i32| -> i32 {
            let Some(handle) = limbo_session_handle(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(bar_id) = read_wasm_uuid(&caller, bar_id_ptr) else {
                return -1;
            };
            ok_or_err(handle.remove_boss_bar(bar_id))
        },
    )?;
    Ok(())
}

fn register_scoreboard_ops(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_limbo_set_scoreboard",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         title_ptr: i32,
         title_len: i32,
         lines_ptr: i32,
         lines_len: i32|
         -> i32 {
            let Some(handle) = limbo_session_handle(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(title) = read_bounded_str(&caller, title_ptr, title_len, 2048) else {
                return -1;
            };
            let lines = if lines_len == 0 {
                Vec::new()
            } else {
                if lines_len < 0 || (lines_len as usize) > MAX_PACKED_BUFFER_BYTES {
                    return -1;
                }
                let Some(raw) = read_wasm_bytes(&caller, lines_ptr, lines_len) else {
                    return -1;
                };
                let Some(parsed) = unpack_strings_payload(&raw, MAX_SCOREBOARD_LINES, 512) else {
                    return -1;
                };
                parsed
            };
            ok_or_err(handle.set_scoreboard(&title, lines))
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_remove_scoreboard",
        |caller: wasmi::Caller<'_, WasmHostState>, uuid_ptr: i32| -> i32 {
            let Some(handle) = limbo_session_handle(&caller, uuid_ptr) else {
                return -1;
            };
            ok_or_err(handle.remove_scoreboard())
        },
    )?;
    Ok(())
}

fn register_resource_pack_ops(
    linker: &mut wasmi::Linker<WasmHostState>,
) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_limbo_send_resource_pack",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         pack_id_ptr: i32,
         url_ptr: i32,
         url_len: i32,
         hash_ptr: i32,
         hash_len: i32,
         forced: i32,
         prompt_ptr: i32,
         prompt_len: i32|
         -> i32 {
            let Some(handle) = limbo_session_handle(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(pack_id) = read_wasm_uuid(&caller, pack_id_ptr) else {
                return -1;
            };
            let Some(url) = read_bounded_str(&caller, url_ptr, url_len, 32_767) else {
                return -1;
            };
            let Some(hash) = read_bounded_str(&caller, hash_ptr, hash_len, 40) else {
                return -1;
            };
            let prompt = if prompt_len < 0 {
                None
            } else {
                let Some(p) = read_bounded_str(&caller, prompt_ptr, prompt_len, 8192) else {
                    return -1;
                };
                Some(p)
            };
            ok_or_err(handle.send_resource_pack(pack_id, &url, &hash, forced != 0, prompt))
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_remove_resource_pack",
        |caller: wasmi::Caller<'_, WasmHostState>, uuid_ptr: i32, pack_id_ptr: i32| -> i32 {
            let Some(handle) = limbo_session_handle(&caller, uuid_ptr) else {
                return -1;
            };
            let pack_id = if pack_id_ptr <= 0 {
                None
            } else {
                let Some(id) = read_wasm_uuid(&caller, pack_id_ptr) else {
                    return -1;
                };
                Some(id)
            };
            ok_or_err(handle.remove_resource_pack(pack_id))
        },
    )?;
    Ok(())
}

fn register_inventory_ops(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_limbo_open_inventory",
        |caller: wasmi::Caller<'_, WasmHostState>,
         uuid_ptr: i32,
         window_id: i32,
         title_ptr: i32,
         title_len: i32,
         rows: i32,
         slots_ptr: i32,
         slots_len: i32|
         -> i32 {
            if window_id <= 0 || !(1..=6).contains(&rows) {
                return -1;
            }
            let Some(handle) = limbo_session_handle(&caller, uuid_ptr) else {
                return -1;
            };
            let Some(title) = read_bounded_str(&caller, title_ptr, title_len, 4096) else {
                return -1;
            };
            let specs = if slots_len == 0 {
                Vec::new()
            } else {
                if slots_len < 0 || (slots_len as usize) > MAX_PACKED_BUFFER_BYTES {
                    return -1;
                }
                let Some(raw) = read_wasm_bytes(&caller, slots_ptr, slots_len) else {
                    return -1;
                };
                let Some(parsed) = unpack_strings_payload(&raw, MAX_INVENTORY_SLOTS, 16_384) else {
                    return -1;
                };
                parsed
            };
            let mut items = Vec::with_capacity(specs.len());
            for spec in specs {
                if spec.trim().is_empty() {
                    items.push(None);
                } else {
                    match parse_limbo_item_spec(&spec) {
                        Ok(opt) => items.push(opt),
                        Err(_) => return -1,
                    }
                }
            }
            ok_or_err(handle.open_inventory(window_id, &title, rows as u8, items))
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_limbo_close_inventory",
        |caller: wasmi::Caller<'_, WasmHostState>, uuid_ptr: i32, window_id: i32| -> i32 {
            let Some(handle) = limbo_session_handle(&caller, uuid_ptr) else {
                return -1;
            };
            ok_or_err(handle.close_inventory(window_id))
        },
    )?;
    Ok(())
}
