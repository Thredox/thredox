#[cfg(not(target_arch = "wasm32"))]
mod native_limbo;
#[cfg(target_arch = "wasm32")]
mod wasm;
#[cfg(target_arch = "wasm32")]
mod wasm_events;
#[cfg(target_arch = "wasm32")]
mod wasm_limbo;
#[cfg(target_arch = "wasm32")]
mod wasm_limbo_hud;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native_limbo::*;
#[cfg(target_arch = "wasm32")]
pub use wasm::{
    guest_alloc, guest_dealloc, host_broadcast, host_cancel_event, host_cancel_task,
    host_config_read, host_config_write, host_current_server, host_deny_login, host_has_permission,
    host_kick_player, host_limbo_create_world, host_limbo_destroy_world, host_limbo_load_schematic,
    host_limbo_release_to_server, host_limbo_send_map, host_limbo_set_block,
    host_limbo_spawn_player, host_limbo_teleport, host_log, host_online_count, host_online_players,
    host_redirect_server, host_register_command, host_reply_command, host_schedule_once,
    host_schedule_repeating, host_send_actionbar, host_send_player_message, host_send_title,
    host_set_ping_motd, host_switch_server, host_transfer_external, read_guest_bytes,
    read_guest_str, read_guest_uuid,
};
#[cfg(target_arch = "wasm32")]
pub use wasm_events::{
    host_add_ping_sample_player, host_add_tab_suggestion, host_clear_ping_sample_players,
    host_clear_tab_suggestions, host_get_disconnect_reason, host_get_ping_sample_players,
    host_get_tab_suggestions, host_is_current_chat_signed, host_limbo_set_on_kick,
    host_player_protocol, host_redirect_limbo, host_remove_tab_suggestion, host_set_chat_message,
    host_set_command, host_set_cookie_key, host_set_cookie_payload, host_set_ping_max_players,
    host_set_ping_online_players,
};
#[cfg(target_arch = "wasm32")]
pub use wasm_limbo::{
    host_limbo_fill_sky_light, host_limbo_pass_login, host_limbo_register_command,
    host_limbo_send_abilities, host_limbo_send_map_with_item, host_limbo_send_world_time,
    host_limbo_set_biome, host_limbo_set_block_entity, host_limbo_set_falling,
    host_limbo_set_game_mode, host_limbo_set_light, host_limbo_set_slot_item,
    host_limbo_set_view_distance, host_limbo_set_world_falling, host_limbo_set_world_time,
    host_limbo_subscribe_generic, host_limbo_write_packet,
};
#[cfg(target_arch = "wasm32")]
pub use wasm_limbo_hud::{
    host_limbo_close_inventory, host_limbo_open_inventory, host_limbo_remove_boss_bar,
    host_limbo_remove_resource_pack, host_limbo_remove_scoreboard, host_limbo_send_boss_bar,
    host_limbo_send_resource_pack, host_limbo_set_scoreboard, host_limbo_update_boss_bar,
};

#[cfg(not(target_arch = "wasm32"))]
mod imp {
    use std::collections::HashMap;
    use std::sync::Mutex;

    static NATIVE_FILES: Mutex<Option<HashMap<String, Vec<u8>>>> = Mutex::new(None);
    static NATIVE_COMMANDS: Mutex<Option<Vec<String>>> = Mutex::new(None);

    pub fn host_log(_level: i32, _msg: &str) {}
    pub fn host_online_count() -> i32 {
        0
    }
    pub fn host_online_players() -> Vec<u8> {
        b"[]".to_vec()
    }
    pub fn host_broadcast(_msg: &str) {}
    pub fn host_send_player_message(_uuid: &[u8; 16], _msg: &str) {}
    pub fn host_switch_server(_uuid: &[u8; 16], _server: &str) -> bool {
        false
    }
    pub fn host_transfer_external(_uuid: &[u8; 16], _host: &str, _port: u16) -> bool {
        false
    }
    pub fn host_cancel_event() {}
    pub fn host_deny_login(_reason: &str) {}
    pub fn host_set_ping_motd(_motd: &str) {}
    pub fn host_redirect_server(_server: &str) {}
    pub fn host_reply_command(_msg: &str) {}
    pub fn host_register_command(name: &str) -> bool {
        let mut g = NATIVE_COMMANDS.lock().unwrap_or_else(|e| e.into_inner());
        let list = g.get_or_insert_with(Vec::new);
        if !list.iter().any(|c| c == name) {
            list.push(name.to_string());
        }
        true
    }
    pub fn host_schedule_once(_delay_ms: u32, _callback_id: i32) -> i32 {
        1
    }
    pub fn host_schedule_repeating(_delay_ms: u32, _period_ms: u32, _callback_id: i32) -> i32 {
        1
    }
    pub fn host_cancel_task(_task_id: i32) -> bool {
        true
    }
    pub fn host_current_server(_uuid: &[u8; 16]) -> Option<String> {
        None
    }
    pub fn host_send_title(
        _uuid: &[u8; 16],
        _title: &str,
        _subtitle: &str,
        _fade_in: i32,
        _stay: i32,
        _fade_out: i32,
    ) -> bool {
        false
    }
    pub fn host_send_actionbar(_uuid: &[u8; 16], _msg: &str) -> bool {
        false
    }
    pub fn host_kick_player(_uuid: &[u8; 16], _reason: &str) -> bool {
        false
    }
    pub fn host_has_permission(_uuid: &[u8; 16], _node: &str) -> bool {
        false
    }
    pub fn host_config_read(key: &str) -> Option<Vec<u8>> {
        let g = NATIVE_FILES.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref().and_then(|map| map.get(key).cloned())
    }
    pub fn host_config_write(key: &str, value: &[u8]) -> bool {
        if key.is_empty()
            || key.contains("..")
            || key.contains('/')
            || key.contains('\\')
            || key.contains(':')
            || value.len() > 256 * 1024
        {
            return false;
        }
        let mut g = NATIVE_FILES.lock().unwrap_or_else(|e| e.into_inner());
        let map = g.get_or_insert_with(HashMap::new);
        map.insert(key.to_string(), value.to_vec());
        true
    }
    pub fn host_limbo_create_world(_dim: i32, _min_y: i32, _height: i32) -> i32 {
        -1
    }
    pub fn host_limbo_load_schematic(
        _world_id: i32,
        _format: i32,
        _bytes: &[u8],
        _ox: i32,
        _oy: i32,
        _oz: i32,
    ) -> bool {
        false
    }
    pub fn host_limbo_set_block(_world_id: i32, _x: i32, _y: i32, _z: i32, _block: &str) -> bool {
        false
    }
    pub fn host_limbo_destroy_world(_world_id: i32) -> bool {
        false
    }
    #[allow(clippy::too_many_arguments)]
    pub fn host_limbo_spawn_player(
        _uuid: &[u8; 16],
        _world_id: i32,
        _x: f64,
        _y: f64,
        _z: f64,
        _yaw: f32,
        _pitch: f32,
        _gm: i32,
    ) -> bool {
        false
    }
    pub fn host_limbo_release_to_server(_uuid: &[u8; 16], _target_server: Option<&str>) -> bool {
        false
    }
    pub fn host_limbo_teleport(
        _uuid: &[u8; 16],
        _x: f64,
        _y: f64,
        _z: f64,
        _yaw: f32,
        _pitch: f32,
    ) -> bool {
        false
    }
    pub fn host_limbo_send_map(_uuid: &[u8; 16], _slot: i32, _pixels: &[u8]) -> bool {
        false
    }
    pub fn host_player_protocol(_uuid: &[u8; 16]) -> Option<i32> {
        None
    }
    pub fn host_redirect_limbo(_world_id: i32, _message: Option<&str>) -> bool {
        false
    }
    pub fn host_limbo_set_on_kick(
        _uuid: Option<&[u8; 16]>,
        _world_id: i32,
        _message: Option<&str>,
    ) -> bool {
        false
    }
    pub fn host_set_ping_max_players(_max: i32) {}
    pub fn host_set_ping_online_players(_online: i32) {}
    pub fn host_clear_ping_sample_players() {}
    pub fn host_add_ping_sample_player(_name: &str, _uuid: &[u8; 16]) -> bool {
        false
    }
    pub fn host_get_ping_sample_players() -> Option<String> {
        None
    }
    pub fn host_get_disconnect_reason() -> Option<String> {
        None
    }
    pub fn host_is_current_chat_signed() -> bool {
        false
    }
    pub fn host_get_tab_suggestions() -> Option<String> {
        None
    }
    pub fn host_add_tab_suggestion(_suggestion: &str) -> bool {
        false
    }
    pub fn host_remove_tab_suggestion(_suggestion: &str) -> bool {
        false
    }
    pub fn host_clear_tab_suggestions() {}
    pub fn host_set_cookie_key(_key: &str) -> bool {
        false
    }
    pub fn host_set_cookie_payload(_payload: Option<&[u8]>) -> bool {
        false
    }
    pub fn host_set_chat_message(_message: &str) -> bool {
        false
    }
    pub fn host_set_command(_command: &str) -> bool {
        false
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use imp::*;

#[cfg(not(target_arch = "wasm32"))]
mod native_mem {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::Mutex;

    static NEXT_HANDLE: AtomicI32 = AtomicI32::new(1);
    static ALLOCS: Mutex<Option<HashMap<i32, Vec<u8>>>> = Mutex::new(None);

    pub fn guest_alloc(len: i32) -> i32 {
        if len <= 0 {
            return 0;
        }
        let id = NEXT_HANDLE.fetch_add(1, Ordering::SeqCst);
        let mut g = ALLOCS.lock().unwrap_or_else(|e| e.into_inner());
        let map = g.get_or_insert_with(HashMap::new);
        map.insert(id, vec![0u8; len as usize]);
        id
    }

    pub fn guest_dealloc(ptr: i32, _len: i32) {
        if ptr <= 0 {
            return;
        }
        let mut g = ALLOCS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = g.as_mut() {
            map.remove(&ptr);
        }
    }

    pub fn read_guest_bytes(ptr: i32, len: i32) -> Vec<u8> {
        if ptr <= 0 || len <= 0 {
            return Vec::new();
        }
        let g = ALLOCS.lock().unwrap_or_else(|e| e.into_inner());
        g.as_ref()
            .and_then(|map| map.get(&ptr))
            .map(|buf| buf[..buf.len().min(len as usize)].to_vec())
            .unwrap_or_default()
    }

    pub fn read_guest_str(ptr: i32, len: i32) -> String {
        let bytes = read_guest_bytes(ptr, len);
        String::from_utf8_lossy(&bytes).into_owned()
    }

    pub fn read_guest_uuid(ptr: i32) -> [u8; 16] {
        if ptr <= 0 {
            return [0u8; 16];
        }
        let g = ALLOCS.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = [0u8; 16];
        if let Some(buf) = g.as_ref().and_then(|map| map.get(&ptr)) {
            if buf.len() >= 16 {
                out.copy_from_slice(&buf[..16]);
            }
        }
        out
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native_mem::{
    guest_alloc, guest_dealloc, read_guest_bytes, read_guest_str, read_guest_uuid,
};
