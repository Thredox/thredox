use super::super::runtime::{
    read_wasm_bytes, read_wasm_string, read_wasm_uuid, write_wasm_bytes_or_needed, WasmHostState,
};
use uuid::Uuid;

const MAX_KICK_MESSAGE_BYTES: usize = 4096;
const MAX_SAMPLE_PLAYER_NAME_BYTES: usize = 64;
const MAX_SAMPLE_PLAYERS: usize = 128;
const MAX_TAB_SUGGESTION_BYTES: usize = 256;
const MAX_TAB_SUGGESTIONS: usize = 512;
const MAX_COOKIE_KEY_BYTES: usize = 256;
const MAX_REWRITTEN_TEXT_BYTES: usize = 32_767;
pub(crate) const MAX_WASM_COOKIE_BYTES: usize = 16 * 1024;

#[derive(serde::Serialize)]
struct SamplePlayerJson<'a> {
    name: &'a str,
    uuid: String,
}

pub(super) fn register(linker: &mut wasmi::Linker<WasmHostState>) -> Result<(), wasmi::Error> {
    register_ping_and_kick_ops(linker)?;
    register_tab_cookie_and_meta_ops(linker)?;
    Ok(())
}

fn register_ping_and_kick_ops(
    linker: &mut wasmi::Linker<WasmHostState>,
) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_redirect_limbo",
        |mut caller: wasmi::Caller<'_, WasmHostState>,
         world_id: i32,
         msg_ptr: i32,
         msg_len: i32|
         -> i32 {
            if world_id <= 0 || msg_len < 0 || (msg_len as usize) > MAX_KICK_MESSAGE_BYTES {
                return -1;
            }
            let msg = if msg_len > 0 {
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
            let data = caller.data_mut();
            data.limbo_world = Some(world_id);
            data.limbo_message = msg;
            1
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_set_ping_max_players",
        |mut caller: wasmi::Caller<'_, WasmHostState>, max: i32| {
            caller.data_mut().max_players_override = Some(max.max(0));
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_set_ping_online_players",
        |mut caller: wasmi::Caller<'_, WasmHostState>, online: i32| {
            caller.data_mut().online_players_override = Some(online.max(0) as usize);
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_clear_ping_sample_players",
        |mut caller: wasmi::Caller<'_, WasmHostState>| {
            let data = caller.data_mut();
            data.sample_players = Some(Vec::new());
            data.sample_players_modified = true;
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_add_ping_sample_player",
        |mut caller: wasmi::Caller<'_, WasmHostState>,
         name_ptr: i32,
         name_len: i32,
         uuid_ptr: i32|
         -> i32 {
            if name_len <= 0 || (name_len as usize) > MAX_SAMPLE_PLAYER_NAME_BYTES {
                return 0;
            }
            let Some(name) = read_wasm_string(&caller, name_ptr, name_len) else {
                return 0;
            };
            let uuid = if uuid_ptr > 0 {
                read_wasm_uuid(&caller, uuid_ptr).unwrap_or_else(Uuid::nil)
            } else {
                Uuid::nil()
            };
            let data = caller.data_mut();
            let list = data.sample_players.get_or_insert_with(Vec::new);
            if list.len() >= MAX_SAMPLE_PLAYERS {
                return 0;
            }
            list.push((name, uuid));
            data.sample_players_modified = true;
            1
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_get_ping_sample_players",
        |mut caller: wasmi::Caller<'_, WasmHostState>, out_ptr: i32, out_max_len: i32| -> i32 {
            let entries: Vec<SamplePlayerJson<'_>> = caller
                .data()
                .sample_players
                .as_ref()
                .map(|list| {
                    list.iter()
                        .map(|(name, uuid)| SamplePlayerJson {
                            name: name.as_str(),
                            uuid: uuid.to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            let Ok(json_bytes) = serde_json::to_vec(&entries) else {
                return -1;
            };
            write_wasm_bytes_or_needed(&mut caller, out_ptr, &json_bytes, out_max_len)
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_get_disconnect_reason",
        |mut caller: wasmi::Caller<'_, WasmHostState>, out_ptr: i32, out_max_len: i32| -> i32 {
            let Some(reason) = caller.data().disconnect_reason.clone() else {
                return -1;
            };
            write_wasm_bytes_or_needed(&mut caller, out_ptr, reason.as_bytes(), out_max_len)
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_is_current_chat_signed",
        |caller: wasmi::Caller<'_, WasmHostState>| -> i32 {
            i32::from(caller.data().chat_is_signed)
        },
    )?;

    Ok(())
}

fn register_tab_cookie_and_meta_ops(
    linker: &mut wasmi::Linker<WasmHostState>,
) -> Result<(), wasmi::Error> {
    linker.func_wrap(
        "env",
        "thredox_get_tab_suggestions",
        |mut caller: wasmi::Caller<'_, WasmHostState>, out_ptr: i32, out_max_len: i32| -> i32 {
            let joined = caller.data().tab_suggestions.join("\n");
            write_wasm_bytes_or_needed(&mut caller, out_ptr, joined.as_bytes(), out_max_len)
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_add_tab_suggestion",
        |mut caller: wasmi::Caller<'_, WasmHostState>, ptr: i32, len: i32| -> i32 {
            if len <= 0 || (len as usize) > MAX_TAB_SUGGESTION_BYTES {
                return 0;
            }
            let Some(raw) = read_wasm_string(&caller, ptr, len) else {
                return 0;
            };
            let clean = raw.replace(['\r', '\n'], "");
            if clean.is_empty() {
                return 0;
            }
            let data = caller.data_mut();
            if data.tab_suggestions.len() >= MAX_TAB_SUGGESTIONS {
                return 0;
            }
            if !data.tab_suggestions.iter().any(|s| s == &clean) {
                data.tab_suggestions.push(clean);
                data.tab_modified = true;
            }
            1
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_remove_tab_suggestion",
        |mut caller: wasmi::Caller<'_, WasmHostState>, ptr: i32, len: i32| -> i32 {
            if len <= 0 || (len as usize) > MAX_TAB_SUGGESTION_BYTES {
                return 0;
            }
            let Some(target) = read_wasm_string(&caller, ptr, len) else {
                return 0;
            };
            let data = caller.data_mut();
            let before = data.tab_suggestions.len();
            data.tab_suggestions.retain(|s| s != &target);
            if data.tab_suggestions.len() != before {
                data.tab_modified = true;
                1
            } else {
                0
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_clear_tab_suggestions",
        |mut caller: wasmi::Caller<'_, WasmHostState>| {
            let data = caller.data_mut();
            if !data.tab_suggestions.is_empty() || !data.tab_modified {
                data.tab_suggestions.clear();
                data.tab_modified = true;
            }
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_set_cookie_key",
        |mut caller: wasmi::Caller<'_, WasmHostState>, ptr: i32, len: i32| -> i32 {
            if len <= 0 || (len as usize) > MAX_COOKIE_KEY_BYTES {
                return 0;
            }
            let Some(key) = read_wasm_string(&caller, ptr, len) else {
                return 0;
            };
            if key.trim().is_empty() {
                return 0;
            }
            let data = caller.data_mut();
            data.cookie_key = Some(key);
            data.cookie_key_modified = true;
            1
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_set_cookie_payload",
        |mut caller: wasmi::Caller<'_, WasmHostState>,
         has_payload: i32,
         ptr: i32,
         len: i32|
         -> i32 {
            if has_payload == 0 {
                let data = caller.data_mut();
                data.cookie_payload = Some(None);
                data.cookie_payload_modified = true;
                return 1;
            }
            if len < 0 || (len as usize) > MAX_WASM_COOKIE_BYTES {
                return 0;
            }
            let Some(bytes) = read_wasm_bytes(&caller, ptr, len) else {
                return 0;
            };
            let data = caller.data_mut();
            data.cookie_payload = Some(Some(bytes));
            data.cookie_payload_modified = true;
            1
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_set_chat_message",
        |mut caller: wasmi::Caller<'_, WasmHostState>, ptr: i32, len: i32| -> i32 {
            if len <= 0 || (len as usize) > MAX_REWRITTEN_TEXT_BYTES {
                return 0;
            }
            let Some(msg) = read_wasm_string(&caller, ptr, len) else {
                return 0;
            };
            if msg.is_empty() {
                return 0;
            }
            caller.data_mut().modified_chat_message = Some(msg);
            1
        },
    )?;

    linker.func_wrap(
        "env",
        "thredox_set_command",
        |mut caller: wasmi::Caller<'_, WasmHostState>, ptr: i32, len: i32| -> i32 {
            if len <= 0 || (len as usize) > MAX_REWRITTEN_TEXT_BYTES {
                return 0;
            }
            let Some(cmd) = read_wasm_string(&caller, ptr, len) else {
                return 0;
            };
            if cmd.trim().trim_start_matches('/').is_empty() {
                return 0;
            }
            caller.data_mut().modified_command = Some(cmd);
            1
        },
    )?;

    Ok(())
}
