use crate::event::{ChatResult, CommandResult, EventResult, KickResult};
use crate::{event, ffi, PluginMeta, Uuid, ABI_VERSION};
use core::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

static EXPLICIT_GENERIC_SUB: AtomicBool = AtomicBool::new(false);

thread_local! {
    static LIMBO_CMD_UNHANDLED: Cell<bool> = const { Cell::new(false) };
}

pub fn reset_limbo_command_unhandled() {
    LIMBO_CMD_UNHANDLED.with(|flag| flag.set(false));
}

pub fn mark_limbo_command_unhandled() {
    LIMBO_CMD_UNHANDLED.with(|flag| flag.set(true));
}

pub fn take_limbo_command_unhandled() -> bool {
    LIMBO_CMD_UNHANDLED.with(|flag| flag.replace(false))
}

pub fn set_explicit_generic_subscription(enabled: bool) {
    EXPLICIT_GENERIC_SUB.store(enabled, Ordering::Relaxed);
}

pub fn auto_unsubscribe_generic_packets() {
    if !EXPLICIT_GENERIC_SUB.load(Ordering::Relaxed) {
        let _ = ffi::host_limbo_subscribe_generic(false);
    }
}

pub fn escape_json(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

pub fn meta_to_json(meta: &PluginMeta) -> String {
    format!(
        "{{\"id\":\"{}\",\"name\":\"{}\",\"version\":\"{}\",\"author\":\"{}\",\"description\":\"{}\",\"abi_version\":{}}}",
        escape_json(meta.id),
        escape_json(meta.name),
        escape_json(meta.version),
        escape_json(meta.author),
        escape_json(meta.description),
        ABI_VERSION
    )
}

pub fn pack_meta_json(cache: &OnceLock<String>, meta: &PluginMeta) -> i64 {
    let json = cache.get_or_init(|| meta_to_json(meta));
    let ptr = json.as_ptr() as usize as u32 as i64;
    let len = json.len() as u32 as i64;
    (ptr << 32) | len
}

pub fn apply_kick_result(result: KickResult) {
    match result {
        KickResult::Allow => {}
        KickResult::RedirectToServer(server) => event::redirect_server(&server),
        KickResult::RedirectToLimbo { world_id, message } => {
            if let Some(msg) = message {
                event::redirect_to_limbo_with_message(world_id, &msg);
            } else {
                event::redirect_to_limbo(world_id);
            }
        }
        KickResult::Notify(reason) => {
            event::deny_login(&reason);
        }
    }
}

pub fn apply_chat_result(result: ChatResult) {
    match result {
        EventResult::Allow => {}
        EventResult::Cancel => event::cancel(),
        EventResult::Modify(msg) => {
            let _ = event::set_chat_message(&msg);
        }
    }
}

pub fn apply_command_result(result: CommandResult) {
    match result {
        EventResult::Allow => {}
        EventResult::Cancel => event::cancel(),
        EventResult::Modify(cmd) => {
            let _ = event::set_command(&cmd);
        }
    }
}

pub fn read_opt_uuid(ptr: i32, present: i32) -> Option<Uuid> {
    if present != 0 {
        Some(Uuid::from_bytes(ffi::read_guest_uuid(ptr)))
    } else {
        None
    }
}

pub fn with_opt_bytes<R>(
    present: i32,
    ptr: i32,
    len: i32,
    f: impl FnOnce(Option<&[u8]>) -> R,
) -> R {
    if present != 0 {
        let bytes = ffi::read_guest_bytes(ptr, len);
        f(Some(&bytes))
    } else {
        f(None)
    }
}
