#[link(wasm_import_module = "env")]
extern "C" {
    pub fn thredox_limbo_set_block_entity(
        world_id: i32,
        x: i32,
        y: i32,
        z: i32,
        id_ptr: i32,
        id_len: i32,
        nbt_ptr: i32,
        nbt_len: i32,
    ) -> i32;
    pub fn thredox_limbo_set_biome(
        world_id: i32,
        x: i32,
        y: i32,
        z: i32,
        biome_ptr: i32,
        biome_len: i32,
    ) -> i32;
    pub fn thredox_limbo_set_light(
        world_id: i32,
        x: i32,
        y: i32,
        z: i32,
        sky_light: i32,
        block_light: i32,
    ) -> i32;
    pub fn thredox_limbo_fill_sky_light(world_id: i32, level: i32) -> i32;
    pub fn thredox_limbo_set_world_time(world_id: i32, world_age: i64, time_of_day: i64) -> i32;
    pub fn thredox_limbo_set_view_distance(world_id: i32, chunks: i32) -> i32;
    pub fn thredox_limbo_set_world_falling(world_id: i32, allow_falling: i32) -> i32;
    pub fn thredox_limbo_register_command(world_id: i32, name_ptr: i32, name_len: i32) -> i32;
    pub fn thredox_limbo_pass_login(uuid_ptr: i32) -> i32;
    pub fn thredox_limbo_set_game_mode(uuid_ptr: i32, gm: i32) -> i32;
    pub fn thredox_limbo_set_falling(uuid_ptr: i32, allow_falling: i32) -> i32;
    pub fn thredox_limbo_send_abilities(
        uuid_ptr: i32,
        flags: i32,
        flying_speed: f32,
        fov_modifier: f32,
    ) -> i32;
    pub fn thredox_limbo_send_world_time(
        uuid_ptr: i32,
        world_age: i64,
        time_of_day: i64,
        tick_day: i32,
    ) -> i32;
    pub fn thredox_limbo_set_slot_item(
        uuid_ptr: i32,
        slot: i32,
        spec_ptr: i32,
        spec_len: i32,
    ) -> i32;
    pub fn thredox_limbo_send_map_with_item(
        uuid_ptr: i32,
        map_id: i32,
        slot: i32,
        pixels_ptr: i32,
        pixels_len: i32,
    ) -> i32;
    pub fn thredox_limbo_write_packet(
        uuid_ptr: i32,
        packet_id: i32,
        payload_ptr: i32,
        payload_len: i32,
    ) -> i32;
    pub fn thredox_limbo_subscribe_generic(enable: i32) -> i32;
}

pub fn host_limbo_set_block_entity(
    world_id: i32,
    x: i32,
    y: i32,
    z: i32,
    entity_id: &str,
    nbt_bytes: &[u8],
) -> bool {
    let eb = entity_id.as_bytes();
    let (np, nl) = if nbt_bytes.is_empty() {
        (0, 0)
    } else {
        (nbt_bytes.as_ptr() as i32, nbt_bytes.len() as i32)
    };
    // SAFETY: `eb` and optional `nbt_bytes` remain valid for this synchronous FFI call.
    unsafe {
        thredox_limbo_set_block_entity(
            world_id,
            x,
            y,
            z,
            eb.as_ptr() as i32,
            eb.len() as i32,
            np,
            nl,
        ) == 1
    }
}

pub fn host_limbo_set_biome(world_id: i32, x: i32, y: i32, z: i32, biome: &str) -> bool {
    let bb = biome.as_bytes();
    // SAFETY: `bb` points to valid UTF-8 bytes for `bb.len()` bytes.
    unsafe { thredox_limbo_set_biome(world_id, x, y, z, bb.as_ptr() as i32, bb.len() as i32) == 1 }
}

pub fn host_limbo_set_light(
    world_id: i32,
    x: i32,
    y: i32,
    z: i32,
    sky_light: i32,
    block_light: i32,
) -> bool {
    // SAFETY: Pure integer arguments passed to host Limbo registry.
    unsafe { thredox_limbo_set_light(world_id, x, y, z, sky_light, block_light) == 1 }
}

pub fn host_limbo_fill_sky_light(world_id: i32, level: i32) -> bool {
    // SAFETY: Pure integer arguments passed to host Limbo registry.
    unsafe { thredox_limbo_fill_sky_light(world_id, level) == 1 }
}

pub fn host_limbo_set_world_time(world_id: i32, world_age: i64, time_of_day: i64) -> bool {
    // SAFETY: Pure integer arguments passed to host Limbo registry.
    unsafe { thredox_limbo_set_world_time(world_id, world_age, time_of_day) == 1 }
}

pub fn host_limbo_set_view_distance(world_id: i32, chunks: i32) -> bool {
    // SAFETY: Host returns positive clamped view distance on success, -1 on failure.
    unsafe { thredox_limbo_set_view_distance(world_id, chunks) > 0 }
}

pub fn host_limbo_set_world_falling(world_id: i32, allow_falling: bool) -> bool {
    // SAFETY: Pure integer arguments passed to host Limbo registry.
    unsafe { thredox_limbo_set_world_falling(world_id, i32::from(allow_falling)) == 1 }
}

pub fn host_limbo_register_command(world_id: i32, name: &str) -> bool {
    let nb = name.as_bytes();
    // SAFETY: `nb` points to valid UTF-8 bytes for `nb.len()` bytes.
    unsafe { thredox_limbo_register_command(world_id, nb.as_ptr() as i32, nb.len() as i32) == 1 }
}

pub fn host_limbo_pass_login(uuid: &[u8; 16]) -> bool {
    // SAFETY: `uuid` holds 16 valid bytes.
    unsafe { thredox_limbo_pass_login(uuid.as_ptr() as i32) == 1 }
}

pub fn host_limbo_set_game_mode(uuid: &[u8; 16], gm: i32) -> bool {
    // SAFETY: `uuid` holds 16 valid bytes.
    unsafe { thredox_limbo_set_game_mode(uuid.as_ptr() as i32, gm) == 1 }
}

pub fn host_limbo_set_falling(uuid: &[u8; 16], allow_falling: bool) -> bool {
    // SAFETY: `uuid` holds 16 valid bytes.
    unsafe { thredox_limbo_set_falling(uuid.as_ptr() as i32, i32::from(allow_falling)) == 1 }
}

pub fn host_limbo_send_abilities(
    uuid: &[u8; 16],
    flags: u8,
    flying_speed: f32,
    fov_modifier: f32,
) -> bool {
    // SAFETY: `uuid` holds 16 valid bytes.
    unsafe {
        thredox_limbo_send_abilities(
            uuid.as_ptr() as i32,
            i32::from(flags),
            flying_speed,
            fov_modifier,
        ) == 1
    }
}

pub fn host_limbo_send_world_time(
    uuid: &[u8; 16],
    world_age: i64,
    time_of_day: i64,
    tick_day: bool,
) -> bool {
    // SAFETY: `uuid` holds 16 valid bytes.
    unsafe {
        thredox_limbo_send_world_time(
            uuid.as_ptr() as i32,
            world_age,
            time_of_day,
            i32::from(tick_day),
        ) == 1
    }
}

pub fn host_limbo_set_slot_item(uuid: &[u8; 16], slot: i32, spec: &str) -> bool {
    let (ptr, len) = if spec.is_empty() {
        (0, 0)
    } else {
        (spec.as_bytes().as_ptr() as i32, spec.len() as i32)
    };
    // SAFETY: `uuid` holds 16 valid bytes and `(ptr, len)` is valid for `spec`.
    unsafe { thredox_limbo_set_slot_item(uuid.as_ptr() as i32, slot, ptr, len) == 1 }
}

pub fn host_limbo_send_map_with_item(
    uuid: &[u8; 16],
    map_id: i32,
    slot: i32,
    pixels: &[u8],
) -> bool {
    // SAFETY: `uuid` holds 16 valid bytes and `pixels` is valid for `pixels.len()` bytes.
    unsafe {
        thredox_limbo_send_map_with_item(
            uuid.as_ptr() as i32,
            map_id,
            slot,
            pixels.as_ptr() as i32,
            pixels.len() as i32,
        ) == 1
    }
}

pub fn host_limbo_write_packet(uuid: &[u8; 16], packet_id: i32, payload: &[u8]) -> bool {
    let (ptr, len) = if payload.is_empty() {
        (0, 0)
    } else {
        (payload.as_ptr() as i32, payload.len() as i32)
    };
    // SAFETY: `uuid` holds 16 valid bytes and `(ptr, len)` matches `payload`.
    unsafe { thredox_limbo_write_packet(uuid.as_ptr() as i32, packet_id, ptr, len) == 1 }
}

pub fn host_limbo_subscribe_generic(enable: bool) -> bool {
    // SAFETY: Pure integer boolean passed to host plugin state.
    unsafe { thredox_limbo_subscribe_generic(i32::from(enable)) == 1 }
}
