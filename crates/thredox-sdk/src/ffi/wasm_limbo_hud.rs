#[link(wasm_import_module = "env")]
extern "C" {
    pub fn thredox_limbo_send_boss_bar(
        uuid_ptr: i32,
        bar_id_ptr: i32,
        title_ptr: i32,
        title_len: i32,
        progress: f32,
        color: i32,
        division: i32,
    ) -> i32;
    pub fn thredox_limbo_update_boss_bar(
        uuid_ptr: i32,
        bar_id_ptr: i32,
        title_ptr: i32,
        title_len: i32,
        progress: f32,
        color: i32,
        division: i32,
    ) -> i32;
    pub fn thredox_limbo_remove_boss_bar(uuid_ptr: i32, bar_id_ptr: i32) -> i32;
    pub fn thredox_limbo_set_scoreboard(
        uuid_ptr: i32,
        title_ptr: i32,
        title_len: i32,
        lines_ptr: i32,
        lines_len: i32,
    ) -> i32;
    pub fn thredox_limbo_remove_scoreboard(uuid_ptr: i32) -> i32;
    pub fn thredox_limbo_send_resource_pack(
        uuid_ptr: i32,
        pack_id_ptr: i32,
        url_ptr: i32,
        url_len: i32,
        hash_ptr: i32,
        hash_len: i32,
        forced: i32,
        prompt_ptr: i32,
        prompt_len: i32,
    ) -> i32;
    pub fn thredox_limbo_remove_resource_pack(uuid_ptr: i32, pack_id_ptr: i32) -> i32;
    pub fn thredox_limbo_open_inventory(
        uuid_ptr: i32,
        window_id: i32,
        title_ptr: i32,
        title_len: i32,
        rows: i32,
        slots_ptr: i32,
        slots_len: i32,
    ) -> i32;
    pub fn thredox_limbo_close_inventory(uuid_ptr: i32, window_id: i32) -> i32;
}

fn slice_ptr_len(bytes: &[u8]) -> (i32, i32) {
    if bytes.is_empty() {
        (0, 0)
    } else {
        (bytes.as_ptr() as i32, bytes.len() as i32)
    }
}

pub fn host_limbo_send_boss_bar(
    uuid: &[u8; 16],
    bar_id: &[u8; 16],
    title: &str,
    progress: f32,
    color: i32,
    division: i32,
) -> bool {
    let (tp, tl) = slice_ptr_len(title.as_bytes());
    // SAFETY: `uuid` and `bar_id` are valid 16-byte slices and `(tp, tl)` matches `title`.
    unsafe {
        thredox_limbo_send_boss_bar(
            uuid.as_ptr() as i32,
            bar_id.as_ptr() as i32,
            tp,
            tl,
            progress,
            color,
            division,
        ) == 1
    }
}

pub fn host_limbo_update_boss_bar(
    uuid: &[u8; 16],
    bar_id: &[u8; 16],
    title: Option<&str>,
    progress: Option<f32>,
    color: Option<i32>,
    division: Option<i32>,
) -> bool {
    let (tp, tl) = match title {
        Some(t) => slice_ptr_len(t.as_bytes()),
        None => (0, -1),
    };
    let prog = progress.unwrap_or(-1.0);
    let col = color.unwrap_or(-1);
    let div = division.unwrap_or(-1);
    // SAFETY: `uuid` and `bar_id` are valid 16-byte slices and optional `title` uses sentinel `tl < 0`.
    unsafe {
        thredox_limbo_update_boss_bar(
            uuid.as_ptr() as i32,
            bar_id.as_ptr() as i32,
            tp,
            tl,
            prog,
            col,
            div,
        ) == 1
    }
}

pub fn host_limbo_remove_boss_bar(uuid: &[u8; 16], bar_id: &[u8; 16]) -> bool {
    // SAFETY: `uuid` and `bar_id` hold 16 valid bytes.
    unsafe { thredox_limbo_remove_boss_bar(uuid.as_ptr() as i32, bar_id.as_ptr() as i32) == 1 }
}

pub fn host_limbo_set_scoreboard(uuid: &[u8; 16], title: &str, packed_lines: &[u8]) -> bool {
    let (tp, tl) = slice_ptr_len(title.as_bytes());
    let (lp, ll) = slice_ptr_len(packed_lines);
    // SAFETY: `uuid` holds 16 valid bytes and `(tp, tl)` / `(lp, ll)` match valid buffers.
    unsafe { thredox_limbo_set_scoreboard(uuid.as_ptr() as i32, tp, tl, lp, ll) == 1 }
}

pub fn host_limbo_remove_scoreboard(uuid: &[u8; 16]) -> bool {
    // SAFETY: `uuid` holds 16 valid bytes.
    unsafe { thredox_limbo_remove_scoreboard(uuid.as_ptr() as i32) == 1 }
}

pub fn host_limbo_send_resource_pack(
    uuid: &[u8; 16],
    pack_id: &[u8; 16],
    url: &str,
    hash: &str,
    forced: bool,
    prompt: Option<&str>,
) -> bool {
    let (up, ul) = slice_ptr_len(url.as_bytes());
    let (hp, hl) = slice_ptr_len(hash.as_bytes());
    let (pp, pl) = match prompt {
        Some(p) => slice_ptr_len(p.as_bytes()),
        None => (0, -1),
    };
    // SAFETY: `uuid`/`pack_id` hold 16 valid bytes and pointers match slices (or `pl < 0` for None).
    unsafe {
        thredox_limbo_send_resource_pack(
            uuid.as_ptr() as i32,
            pack_id.as_ptr() as i32,
            up,
            ul,
            hp,
            hl,
            i32::from(forced),
            pp,
            pl,
        ) == 1
    }
}

pub fn host_limbo_remove_resource_pack(uuid: &[u8; 16], pack_id: Option<&[u8; 16]>) -> bool {
    let pid_ptr = pack_id.map_or(0, |b| b.as_ptr() as i32);
    // SAFETY: `uuid` holds 16 valid bytes and `pid_ptr` is either `0` or a valid 16-byte pointer.
    unsafe { thredox_limbo_remove_resource_pack(uuid.as_ptr() as i32, pid_ptr) == 1 }
}

pub fn host_limbo_open_inventory(
    uuid: &[u8; 16],
    window_id: i32,
    title: &str,
    rows: u8,
    packed_slots: &[u8],
) -> bool {
    let (tp, tl) = slice_ptr_len(title.as_bytes());
    let (sp, sl) = slice_ptr_len(packed_slots);
    // SAFETY: `uuid` holds 16 valid bytes and `(tp, tl)` / `(sp, sl)` match valid buffers.
    unsafe {
        thredox_limbo_open_inventory(
            uuid.as_ptr() as i32,
            window_id,
            tp,
            tl,
            i32::from(rows),
            sp,
            sl,
        ) == 1
    }
}

pub fn host_limbo_close_inventory(uuid: &[u8; 16], window_id: i32) -> bool {
    // SAFETY: `uuid` holds 16 valid bytes.
    unsafe { thredox_limbo_close_inventory(uuid.as_ptr() as i32, window_id) == 1 }
}
