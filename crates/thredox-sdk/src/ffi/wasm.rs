#[link(wasm_import_module = "env")]
extern "C" {
    pub fn thredox_log(level: i32, ptr: i32, len: i32);
    pub fn thredox_get_online_count() -> i32;
    pub fn thredox_get_online_players(out_ptr: i32, out_max_len: i32) -> i32;
    pub fn thredox_broadcast(ptr: i32, len: i32);
    pub fn thredox_send_player_message(uuid_ptr: i32, msg_ptr: i32, msg_len: i32);
    pub fn thredox_switch_server(uuid_ptr: i32, srv_ptr: i32, srv_len: i32) -> i32;
    pub fn thredox_transfer_external(uuid_ptr: i32, host_ptr: i32, host_len: i32, port: i32)
        -> i32;
    pub fn thredox_cancel_event();
    pub fn thredox_deny_login(reason_ptr: i32, reason_len: i32);
    pub fn thredox_set_ping_motd(motd_ptr: i32, motd_len: i32);
    pub fn thredox_redirect_server(srv_ptr: i32, srv_len: i32);
    pub fn thredox_reply_command(msg_ptr: i32, msg_len: i32);
    pub fn thredox_register_command(ptr: i32, len: i32) -> i32;
    pub fn thredox_schedule_once(delay_ms: i32, callback_id: i32) -> i32;
    pub fn thredox_schedule_repeating(delay_ms: i32, period_ms: i32, callback_id: i32) -> i32;
    pub fn thredox_cancel_task(task_id: i32) -> i32;
    pub fn thredox_get_player_server(uuid_ptr: i32, out_ptr: i32, out_max_len: i32) -> i32;
    pub fn thredox_send_title(
        uuid_ptr: i32,
        title_ptr: i32,
        title_len: i32,
        sub_ptr: i32,
        sub_len: i32,
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    ) -> i32;
    pub fn thredox_send_actionbar(uuid_ptr: i32, msg_ptr: i32, msg_len: i32) -> i32;
    pub fn thredox_kick_player(uuid_ptr: i32, reason_ptr: i32, reason_len: i32) -> i32;
    pub fn thredox_has_permission(uuid_ptr: i32, node_ptr: i32, node_len: i32) -> i32;
    pub fn thredox_config_read(key_ptr: i32, key_len: i32, out_ptr: i32, out_max_len: i32) -> i32;
    pub fn thredox_config_write(key_ptr: i32, key_len: i32, val_ptr: i32, val_len: i32) -> i32;
    pub fn thredox_limbo_create_world(dim: i32, min_y: i32, height: i32) -> i32;
    pub fn thredox_limbo_load_schematic(
        world_id: i32,
        format: i32,
        ptr: i32,
        len: i32,
        ox: i32,
        oy: i32,
        oz: i32,
    ) -> i32;
    pub fn thredox_limbo_set_block(
        world_id: i32,
        x: i32,
        y: i32,
        z: i32,
        block_ptr: i32,
        block_len: i32,
    ) -> i32;
    pub fn thredox_limbo_destroy_world(world_id: i32) -> i32;
    pub fn thredox_limbo_spawn_player(
        uuid_ptr: i32,
        world_id: i32,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        gm: i32,
    ) -> i32;
    pub fn thredox_limbo_release_to_server(uuid_ptr: i32, srv_ptr: i32, srv_len: i32) -> i32;
    pub fn thredox_limbo_teleport(
        uuid_ptr: i32,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
    ) -> i32;
    pub fn thredox_limbo_send_map(uuid_ptr: i32, slot: i32, rgb128_ptr: i32, rgb_len: i32) -> i32;
}

pub fn host_log(level: i32, msg: &str) {
    let bytes = msg.as_bytes();
    // SAFETY: `bytes.as_ptr()` is valid for `bytes.len()` bytes during this synchronous FFI call.
    unsafe { thredox_log(level, bytes.as_ptr() as i32, bytes.len() as i32) };
}

pub fn host_online_count() -> i32 {
    // SAFETY: Stateless host query.
    unsafe { thredox_get_online_count() }
}

pub fn host_online_players() -> Vec<u8> {
    let mut buf = vec![0u8; 4096];
    // SAFETY: `buf` has valid mutable capacity `buf.len()`.
    let n = unsafe { thredox_get_online_players(buf.as_mut_ptr() as i32, buf.len() as i32) };
    if n >= 0 {
        buf.truncate(n as usize);
        return buf;
    }
    if n <= -2 {
        let needed = (-n - 1) as usize;
        let mut large = vec![0u8; needed];
        // SAFETY: `large` has exact mutable capacity `needed`.
        let n2 =
            unsafe { thredox_get_online_players(large.as_mut_ptr() as i32, large.len() as i32) };
        if n2 >= 0 {
            large.truncate(n2 as usize);
            return large;
        }
    }
    Vec::new()
}

pub fn host_broadcast(msg: &str) {
    let b = msg.as_bytes();
    // SAFETY: `b` points to valid UTF-8 bytes for `b.len()` bytes.
    unsafe { thredox_broadcast(b.as_ptr() as i32, b.len() as i32) };
}

pub fn host_send_player_message(uuid: &[u8; 16], msg: &str) {
    let b = msg.as_bytes();
    // SAFETY: `uuid` is 16 valid bytes and `b` is valid for `b.len()` bytes.
    unsafe { thredox_send_player_message(uuid.as_ptr() as i32, b.as_ptr() as i32, b.len() as i32) };
}

pub fn host_switch_server(uuid: &[u8; 16], server: &str) -> bool {
    let b = server.as_bytes();
    // SAFETY: `uuid` is 16 valid bytes and `b` is valid for `b.len()` bytes.
    unsafe { thredox_switch_server(uuid.as_ptr() as i32, b.as_ptr() as i32, b.len() as i32) == 1 }
}

pub fn host_transfer_external(uuid: &[u8; 16], host: &str, port: u16) -> bool {
    let b = host.as_bytes();
    // SAFETY: `uuid` is 16 valid bytes and `b` is valid for `b.len()` bytes.
    unsafe {
        thredox_transfer_external(
            uuid.as_ptr() as i32,
            b.as_ptr() as i32,
            b.len() as i32,
            port as i32,
        ) == 1
    }
}

pub fn host_cancel_event() {
    // SAFETY: Sets per-call host flag.
    unsafe { thredox_cancel_event() };
}

pub fn host_deny_login(reason: &str) {
    let b = reason.as_bytes();
    // SAFETY: `b` points to valid UTF-8 bytes for `b.len()` bytes.
    unsafe { thredox_deny_login(b.as_ptr() as i32, b.len() as i32) };
}

pub fn host_set_ping_motd(motd: &str) {
    let b = motd.as_bytes();
    // SAFETY: `b` points to valid UTF-8 bytes for `b.len()` bytes.
    unsafe { thredox_set_ping_motd(b.as_ptr() as i32, b.len() as i32) };
}

pub fn host_redirect_server(server: &str) {
    let b = server.as_bytes();
    // SAFETY: `b` points to valid UTF-8 bytes for `b.len()` bytes.
    unsafe { thredox_redirect_server(b.as_ptr() as i32, b.len() as i32) };
}

pub fn host_reply_command(msg: &str) {
    let b = msg.as_bytes();
    // SAFETY: `b` points to valid UTF-8 bytes for `b.len()` bytes.
    unsafe { thredox_reply_command(b.as_ptr() as i32, b.len() as i32) };
}

pub fn host_register_command(name: &str) -> bool {
    let b = name.as_bytes();
    // SAFETY: `b` points to valid UTF-8 bytes for `b.len()` bytes.
    unsafe { thredox_register_command(b.as_ptr() as i32, b.len() as i32) == 1 }
}

pub fn host_schedule_once(delay_ms: u32, callback_id: i32) -> i32 {
    // SAFETY: Host schedules a tracked timer callback.
    unsafe { thredox_schedule_once(delay_ms as i32, callback_id) }
}

pub fn host_schedule_repeating(delay_ms: u32, period_ms: u32, callback_id: i32) -> i32 {
    // SAFETY: Host schedules a repeating timer callback.
    unsafe { thredox_schedule_repeating(delay_ms as i32, period_ms as i32, callback_id) }
}

pub fn host_cancel_task(task_id: i32) -> bool {
    // SAFETY: Host cancels tracked timer task if present.
    unsafe { thredox_cancel_task(task_id) == 1 }
}

pub fn host_current_server(uuid: &[u8; 16]) -> Option<String> {
    let mut buf = vec![0u8; 128];
    // SAFETY: `uuid` is 16 valid bytes and `buf` is valid for `buf.len()` bytes.
    let n = unsafe {
        thredox_get_player_server(
            uuid.as_ptr() as i32,
            buf.as_mut_ptr() as i32,
            buf.len() as i32,
        )
    };
    if n < 0 {
        return None;
    }
    buf.truncate(n as usize);
    String::from_utf8(buf).ok()
}

pub fn host_send_title(
    uuid: &[u8; 16],
    title: &str,
    subtitle: &str,
    fade_in: i32,
    stay: i32,
    fade_out: i32,
) -> bool {
    let tb = title.as_bytes();
    let sb = subtitle.as_bytes();
    // SAFETY: `uuid` is 16 valid bytes and `tb`/`sb` point to valid UTF-8 slices.
    unsafe {
        thredox_send_title(
            uuid.as_ptr() as i32,
            tb.as_ptr() as i32,
            tb.len() as i32,
            sb.as_ptr() as i32,
            sb.len() as i32,
            fade_in,
            stay,
            fade_out,
        ) == 1
    }
}

pub fn host_send_actionbar(uuid: &[u8; 16], msg: &str) -> bool {
    let b = msg.as_bytes();
    // SAFETY: `uuid` is 16 valid bytes and `b` is valid for `b.len()` bytes.
    unsafe { thredox_send_actionbar(uuid.as_ptr() as i32, b.as_ptr() as i32, b.len() as i32) == 1 }
}

pub fn host_kick_player(uuid: &[u8; 16], reason: &str) -> bool {
    let b = reason.as_bytes();
    // SAFETY: `uuid` is 16 valid bytes and `b` is valid for `b.len()` bytes.
    unsafe { thredox_kick_player(uuid.as_ptr() as i32, b.as_ptr() as i32, b.len() as i32) == 1 }
}

pub fn host_has_permission(uuid: &[u8; 16], node: &str) -> bool {
    let b = node.as_bytes();
    // SAFETY: `uuid` is 16 valid bytes and `b` is valid for `b.len()` bytes.
    unsafe { thredox_has_permission(uuid.as_ptr() as i32, b.as_ptr() as i32, b.len() as i32) == 1 }
}

pub fn host_config_read(key: &str) -> Option<Vec<u8>> {
    let kb = key.as_bytes();
    let mut buf = vec![0u8; 4096];
    // SAFETY: `kb` and `buf` are valid slices for the duration of this host call.
    let n = unsafe {
        thredox_config_read(
            kb.as_ptr() as i32,
            kb.len() as i32,
            buf.as_mut_ptr() as i32,
            buf.len() as i32,
        )
    };
    if n >= 0 {
        buf.truncate(n as usize);
        return Some(buf);
    }
    if n <= -2 {
        let needed = (-n - 1) as usize;
        let mut large = vec![0u8; needed];
        // SAFETY: `kb` and `large` are valid slices for the duration of this host call.
        let n2 = unsafe {
            thredox_config_read(
                kb.as_ptr() as i32,
                kb.len() as i32,
                large.as_mut_ptr() as i32,
                large.len() as i32,
            )
        };
        if n2 >= 0 {
            large.truncate(n2 as usize);
            return Some(large);
        }
    }
    None
}

pub fn host_config_write(key: &str, value: &[u8]) -> bool {
    let kb = key.as_bytes();
    // SAFETY: `kb` and `value` are valid slices for the duration of this host call.
    unsafe {
        thredox_config_write(
            kb.as_ptr() as i32,
            kb.len() as i32,
            value.as_ptr() as i32,
            value.len() as i32,
        ) >= 0
    }
}

pub fn host_limbo_create_world(dim: i32, min_y: i32, height: i32) -> i32 {
    // SAFETY: Pure integer parameters passed to host Limbo registry.
    unsafe { thredox_limbo_create_world(dim, min_y, height) }
}

pub fn host_limbo_load_schematic(
    world_id: i32,
    format: i32,
    bytes: &[u8],
    ox: i32,
    oy: i32,
    oz: i32,
) -> bool {
    // SAFETY: `bytes` points to readable linear memory for `bytes.len()` bytes.
    unsafe {
        thredox_limbo_load_schematic(
            world_id,
            format,
            bytes.as_ptr() as i32,
            bytes.len() as i32,
            ox,
            oy,
            oz,
        ) == 1
    }
}

pub fn host_limbo_set_block(world_id: i32, x: i32, y: i32, z: i32, block: &str) -> bool {
    let b = block.as_bytes();
    // SAFETY: `b` points to valid UTF-8 bytes for `b.len()` bytes.
    unsafe { thredox_limbo_set_block(world_id, x, y, z, b.as_ptr() as i32, b.len() as i32) == 1 }
}

pub fn host_limbo_destroy_world(world_id: i32) -> bool {
    // SAFETY: Pure integer ID passed to host Limbo registry.
    unsafe { thredox_limbo_destroy_world(world_id) == 1 }
}

#[allow(clippy::too_many_arguments)]
pub fn host_limbo_spawn_player(
    uuid: &[u8; 16],
    world_id: i32,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    gm: i32,
) -> bool {
    // SAFETY: `uuid` holds 16 valid bytes.
    unsafe {
        thredox_limbo_spawn_player(uuid.as_ptr() as i32, world_id, x, y, z, yaw, pitch, gm) == 1
    }
}

pub fn host_limbo_release_to_server(uuid: &[u8; 16], target_server: Option<&str>) -> bool {
    let (ptr, len) = match target_server {
        Some(s) => (s.as_bytes().as_ptr() as i32, s.len() as i32),
        None => (0, 0),
    };
    // SAFETY: `uuid` holds 16 valid bytes and `(ptr, len)` is either `(0, 0)` or a valid UTF-8 slice.
    unsafe { thredox_limbo_release_to_server(uuid.as_ptr() as i32, ptr, len) == 1 }
}

pub fn host_limbo_teleport(uuid: &[u8; 16], x: f64, y: f64, z: f64, yaw: f32, pitch: f32) -> bool {
    // SAFETY: `uuid` holds 16 valid bytes.
    unsafe { thredox_limbo_teleport(uuid.as_ptr() as i32, x, y, z, yaw, pitch) == 1 }
}

pub fn host_limbo_send_map(uuid: &[u8; 16], slot: i32, pixels: &[u8]) -> bool {
    // SAFETY: `uuid` holds 16 valid bytes and `pixels` is valid for `pixels.len()` bytes.
    unsafe {
        thredox_limbo_send_map(
            uuid.as_ptr() as i32,
            slot,
            pixels.as_ptr() as i32,
            pixels.len() as i32,
        ) == 1
    }
}

/// Allocates `len` bytes inside guest linear memory for host-to-guest transfers.
pub fn guest_alloc(len: i32) -> i32 {
    if len <= 0 {
        return 0;
    }
    let Ok(layout) = std::alloc::Layout::from_size_align(len as usize, 1) else {
        return 0;
    };
    // SAFETY: `len > 0` and alignment `1` satisfies `Layout` and `alloc` preconditions.
    let ptr = unsafe { std::alloc::alloc(layout) };
    if ptr.is_null() {
        0
    } else {
        ptr as usize as i32
    }
}

/// Frees a buffer previously allocated by `guest_alloc`.
pub fn guest_dealloc(ptr: i32, len: i32) {
    if ptr <= 0 || len <= 0 {
        return;
    }
    let Ok(layout) = std::alloc::Layout::from_size_align(len as usize, 1) else {
        return;
    };
    // SAFETY: Caller passes `(ptr, len)` originally returned by `guest_alloc(len)`.
    unsafe { std::alloc::dealloc(ptr as usize as *mut u8, layout) };
}

/// Safely reads a raw byte slice from host-written guest linear memory.
pub fn read_guest_bytes(ptr: i32, len: i32) -> Vec<u8> {
    if ptr <= 0 || len <= 0 {
        return Vec::new();
    }
    // SAFETY: Host guarantees `ptr..ptr+len` is valid initialized memory for the duration of the hook call.
    let slice = unsafe { core::slice::from_raw_parts(ptr as usize as *const u8, len as usize) };
    slice.to_vec()
}

/// Safely reads a UTF-8 string slice from host-written guest linear memory.
pub fn read_guest_str(ptr: i32, len: i32) -> String {
    let bytes = read_guest_bytes(ptr, len);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Safely reads a 16-byte big-endian UUID from host-written guest linear memory.
pub fn read_guest_uuid(ptr: i32) -> [u8; 16] {
    if ptr <= 0 {
        return [0u8; 16];
    }
    // SAFETY: Host guarantees 16 valid bytes at `ptr` for UUID parameters.
    let slice = unsafe { core::slice::from_raw_parts(ptr as usize as *const u8, 16) };
    let mut out = [0u8; 16];
    out.copy_from_slice(slice);
    out
}
