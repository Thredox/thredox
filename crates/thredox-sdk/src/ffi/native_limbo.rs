pub fn host_limbo_set_block_entity(
    _world_id: i32,
    _x: i32,
    _y: i32,
    _z: i32,
    _entity_id: &str,
    _nbt_bytes: &[u8],
) -> bool {
    false
}

pub fn host_limbo_set_biome(_world_id: i32, _x: i32, _y: i32, _z: i32, _biome: &str) -> bool {
    false
}

pub fn host_limbo_set_light(
    _world_id: i32,
    _x: i32,
    _y: i32,
    _z: i32,
    _sky_light: i32,
    _block_light: i32,
) -> bool {
    false
}

pub fn host_limbo_fill_sky_light(_world_id: i32, _level: i32) -> bool {
    false
}

pub fn host_limbo_set_world_time(_world_id: i32, _world_age: i64, _time_of_day: i64) -> bool {
    false
}

pub fn host_limbo_set_view_distance(_world_id: i32, _chunks: i32) -> bool {
    false
}

pub fn host_limbo_set_world_falling(_world_id: i32, _allow_falling: bool) -> bool {
    false
}

pub fn host_limbo_register_command(_world_id: i32, _name: &str) -> bool {
    false
}

pub fn host_limbo_pass_login(_uuid: &[u8; 16]) -> bool {
    false
}

pub fn host_limbo_set_game_mode(_uuid: &[u8; 16], _gm: i32) -> bool {
    false
}

pub fn host_limbo_set_falling(_uuid: &[u8; 16], _allow_falling: bool) -> bool {
    false
}

pub fn host_limbo_send_abilities(
    _uuid: &[u8; 16],
    _flags: u8,
    _flying_speed: f32,
    _fov_modifier: f32,
) -> bool {
    false
}

pub fn host_limbo_send_world_time(
    _uuid: &[u8; 16],
    _world_age: i64,
    _time_of_day: i64,
    _tick_day: bool,
) -> bool {
    false
}

pub fn host_limbo_set_slot_item(_uuid: &[u8; 16], _slot: i32, _spec: &str) -> bool {
    false
}

pub fn host_limbo_send_map_with_item(
    _uuid: &[u8; 16],
    _map_id: i32,
    _slot: i32,
    _pixels: &[u8],
) -> bool {
    false
}

pub fn host_limbo_write_packet(_uuid: &[u8; 16], _packet_id: i32, _payload: &[u8]) -> bool {
    false
}

pub fn host_limbo_subscribe_generic(_enable: bool) -> bool {
    false
}

pub fn host_limbo_send_boss_bar(
    _uuid: &[u8; 16],
    _bar_id: &[u8; 16],
    _title: &str,
    _progress: f32,
    _color: i32,
    _division: i32,
) -> bool {
    false
}

pub fn host_limbo_update_boss_bar(
    _uuid: &[u8; 16],
    _bar_id: &[u8; 16],
    _title: Option<&str>,
    _progress: Option<f32>,
    _color: Option<i32>,
    _division: Option<i32>,
) -> bool {
    false
}

pub fn host_limbo_remove_boss_bar(_uuid: &[u8; 16], _bar_id: &[u8; 16]) -> bool {
    false
}

pub fn host_limbo_set_scoreboard(_uuid: &[u8; 16], _title: &str, _packed_lines: &[u8]) -> bool {
    false
}

pub fn host_limbo_remove_scoreboard(_uuid: &[u8; 16]) -> bool {
    false
}

pub fn host_limbo_send_resource_pack(
    _uuid: &[u8; 16],
    _pack_id: &[u8; 16],
    _url: &str,
    _hash: &str,
    _forced: bool,
    _prompt: Option<&str>,
) -> bool {
    false
}

pub fn host_limbo_remove_resource_pack(_uuid: &[u8; 16], _pack_id: Option<&[u8; 16]>) -> bool {
    false
}

pub fn host_limbo_open_inventory(
    _uuid: &[u8; 16],
    _window_id: i32,
    _title: &str,
    _rows: u8,
    _packed_slots: &[u8],
) -> bool {
    false
}

pub fn host_limbo_close_inventory(_uuid: &[u8; 16], _window_id: i32) -> bool {
    false
}
