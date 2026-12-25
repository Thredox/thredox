#[link(wasm_import_module = "env")]
extern "C" {
    pub fn thredox_get_player_protocol(uuid_ptr: i32) -> i32;
    pub fn thredox_redirect_limbo(world_id: i32, msg_ptr: i32, msg_len: i32) -> i32;
    pub fn thredox_limbo_set_on_kick(
        uuid_ptr: i32,
        world_id: i32,
        msg_ptr: i32,
        msg_len: i32,
    ) -> i32;
    pub fn thredox_set_ping_max_players(max: i32);
    pub fn thredox_set_ping_online_players(online: i32);
    pub fn thredox_clear_ping_sample_players();
    pub fn thredox_add_ping_sample_player(name_ptr: i32, name_len: i32, uuid_ptr: i32) -> i32;
    pub fn thredox_get_ping_sample_players(out_ptr: i32, out_max_len: i32) -> i32;
    pub fn thredox_get_disconnect_reason(out_ptr: i32, out_max_len: i32) -> i32;
    pub fn thredox_is_current_chat_signed() -> i32;
    pub fn thredox_get_tab_suggestions(out_ptr: i32, out_max_len: i32) -> i32;
    pub fn thredox_add_tab_suggestion(ptr: i32, len: i32) -> i32;
    pub fn thredox_remove_tab_suggestion(ptr: i32, len: i32) -> i32;
    pub fn thredox_clear_tab_suggestions();
    pub fn thredox_set_cookie_key(ptr: i32, len: i32) -> i32;
    pub fn thredox_set_cookie_payload(has_payload: i32, ptr: i32, len: i32) -> i32;
    pub fn thredox_set_chat_message(ptr: i32, len: i32) -> i32;
    pub fn thredox_set_command(ptr: i32, len: i32) -> i32;
}

fn read_dynamic_str(f: impl Fn(*mut u8, usize) -> i32) -> Option<String> {
    let mut buf = vec![0u8; 512];
    let n = f(buf.as_mut_ptr(), buf.len());
    if n >= 0 {
        buf.truncate(n as usize);
        return String::from_utf8(buf).ok();
    }
    if n <= -2 {
        let needed = (-n - 1) as usize;
        let mut large = vec![0u8; needed];
        let n2 = f(large.as_mut_ptr(), large.len());
        if n2 >= 0 {
            large.truncate(n2 as usize);
            return String::from_utf8(large).ok();
        }
    }
    None
}

pub fn host_player_protocol(uuid: &[u8; 16]) -> Option<i32> {
    // SAFETY: `uuid` points to 16 initialized bytes.
    let v = unsafe { thredox_get_player_protocol(uuid.as_ptr() as i32) };
    if v > 0 {
        Some(v)
    } else {
        None
    }
}

pub fn host_redirect_limbo(world_id: i32, message: Option<&str>) -> bool {
    let (ptr, len) = match message {
        Some(msg) => (msg.as_bytes().as_ptr() as i32, msg.len() as i32),
        None => (0, 0),
    };
    // SAFETY: `(ptr, len)` is either `(0, 0)` or points to valid UTF-8 bytes of length `len`.
    unsafe { thredox_redirect_limbo(world_id, ptr, len) == 1 }
}

pub fn host_limbo_set_on_kick(
    uuid: Option<&[u8; 16]>,
    world_id: i32,
    message: Option<&str>,
) -> bool {
    let uuid_ptr = uuid.map_or(0, |u| u.as_ptr() as i32);
    let (ptr, len) = match message {
        Some(msg) => (msg.as_bytes().as_ptr() as i32, msg.len() as i32),
        None => (0, 0),
    };
    // SAFETY: `uuid_ptr` is `0` or 16 valid bytes, and `(ptr, len)` is valid for this call.
    unsafe { thredox_limbo_set_on_kick(uuid_ptr, world_id, ptr, len) == 1 }
}

pub fn host_set_ping_max_players(max: i32) {
    // SAFETY: Stateless host scalar call.
    unsafe { thredox_set_ping_max_players(max) };
}

pub fn host_set_ping_online_players(online: i32) {
    // SAFETY: Stateless host scalar call.
    unsafe { thredox_set_ping_online_players(online) };
}

pub fn host_clear_ping_sample_players() {
    // SAFETY: Stateless host scalar call.
    unsafe { thredox_clear_ping_sample_players() };
}

pub fn host_add_ping_sample_player(name: &str, uuid: &[u8; 16]) -> bool {
    let bytes = name.as_bytes();
    // SAFETY: `bytes` and `uuid` point to valid initialized memory for this synchronous call.
    unsafe {
        thredox_add_ping_sample_player(
            bytes.as_ptr() as i32,
            bytes.len() as i32,
            uuid.as_ptr() as i32,
        ) == 1
    }
}

pub fn host_get_ping_sample_players() -> Option<String> {
    read_dynamic_str(|ptr, len| {
        // SAFETY: `ptr..ptr+len` is valid writable guest memory.
        unsafe { thredox_get_ping_sample_players(ptr as i32, len as i32) }
    })
}

pub fn host_get_disconnect_reason() -> Option<String> {
    read_dynamic_str(|ptr, len| {
        // SAFETY: `ptr..ptr+len` is valid writable guest memory.
        unsafe { thredox_get_disconnect_reason(ptr as i32, len as i32) }
    })
}

pub fn host_is_current_chat_signed() -> bool {
    // SAFETY: Stateless host query.
    unsafe { thredox_is_current_chat_signed() != 0 }
}

pub fn host_get_tab_suggestions() -> Option<String> {
    read_dynamic_str(|ptr, len| {
        // SAFETY: `ptr..ptr+len` is valid writable guest memory.
        unsafe { thredox_get_tab_suggestions(ptr as i32, len as i32) }
    })
}

pub fn host_add_tab_suggestion(suggestion: &str) -> bool {
    let bytes = suggestion.as_bytes();
    // SAFETY: `bytes` points to valid UTF-8 memory for this synchronous call.
    unsafe { thredox_add_tab_suggestion(bytes.as_ptr() as i32, bytes.len() as i32) == 1 }
}

pub fn host_remove_tab_suggestion(suggestion: &str) -> bool {
    let bytes = suggestion.as_bytes();
    // SAFETY: `bytes` points to valid UTF-8 memory for this synchronous call.
    unsafe { thredox_remove_tab_suggestion(bytes.as_ptr() as i32, bytes.len() as i32) == 1 }
}

pub fn host_clear_tab_suggestions() {
    // SAFETY: Stateless host call.
    unsafe { thredox_clear_tab_suggestions() };
}

pub fn host_set_cookie_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    // SAFETY: `bytes` points to valid UTF-8 memory for this synchronous call.
    unsafe { thredox_set_cookie_key(bytes.as_ptr() as i32, bytes.len() as i32) == 1 }
}

pub fn host_set_cookie_payload(payload: Option<&[u8]>) -> bool {
    match payload {
        Some(bytes) => {
            // SAFETY: `bytes` points to valid slice memory of `bytes.len()` bytes.
            unsafe { thredox_set_cookie_payload(1, bytes.as_ptr() as i32, bytes.len() as i32) == 1 }
        }
        None => {
            // SAFETY: `has_payload == 0` reads no guest pointer.
            unsafe { thredox_set_cookie_payload(0, 0, 0) == 1 }
        }
    }
}

pub fn host_set_chat_message(message: &str) -> bool {
    let bytes = message.as_bytes();
    // SAFETY: `bytes` points to valid UTF-8 memory for this synchronous call.
    unsafe { thredox_set_chat_message(bytes.as_ptr() as i32, bytes.len() as i32) == 1 }
}

pub fn host_set_command(command: &str) -> bool {
    let bytes = command.as_bytes();
    // SAFETY: `bytes` points to valid UTF-8 memory for this synchronous call.
    unsafe { thredox_set_command(bytes.as_ptr() as i32, bytes.len() as i32) == 1 }
}
