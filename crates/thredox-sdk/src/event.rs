use crate::proxy::parse_json_string_objects;
use crate::{ffi, Uuid};

/// Player sample line displayed in the server list hover tooltip (`ProxyPing`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PingSamplePlayer {
    pub name: String,
    pub uuid: Uuid,
}

/// Decision returned from `Plugin::on_kicked_from_server_result`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum KickResult {
    #[default]
    Allow,
    RedirectToServer(String),
    RedirectToLimbo {
        world_id: u32,
        message: Option<String>,
    },
    Notify(String),
}

/// Decision returned from `on_player_chat_result` / `on_command_execute_result`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum EventResult {
    /// Allow the event to proceed unchanged.
    #[default]
    Allow,
    /// Cancel the event so it is dropped (or handled by signed chat guard).
    Cancel,
    /// Forward the event with a rewritten message or command string.
    Modify(String),
}

impl EventResult {
    /// Returns [`EventResult::Allow`].
    pub fn allow() -> Self {
        Self::Allow
    }

    /// Returns [`EventResult::Cancel`].
    pub fn cancel() -> Self {
        Self::Cancel
    }

    /// Returns [`EventResult::Modify`] with the rewritten string.
    pub fn modify(value: impl Into<String>) -> Self {
        Self::Modify(value.into())
    }

    /// Convenience alias for `EventResult::modify` when rewriting chat messages.
    pub fn message(msg: impl Into<String>) -> Self {
        Self::Modify(msg.into())
    }

    /// Convenience alias for `EventResult::modify` when rewriting commands.
    pub fn command(cmd: impl Into<String>) -> Self {
        Self::Modify(cmd.into())
    }
}

/// Result returned from `Plugin::on_player_chat_result`.
pub type ChatResult = EventResult;

/// Result returned from `Plugin::on_command_execute_result`.
pub type CommandResult = EventResult;

/// Alias matching `KickResult` for convenience.
pub type KickAction = KickResult;

pub fn cancel() {
    ffi::host_cancel_event();
}

pub fn deny_login(reason: &str) {
    ffi::host_deny_login(reason);
}

pub fn set_ping_motd(motd: &str) {
    ffi::host_set_ping_motd(motd);
}

pub fn set_ping_max_players(max: i32) {
    ffi::host_set_ping_max_players(max);
}

pub fn set_ping_online_players(online: i32) {
    ffi::host_set_ping_online_players(online);
}

pub fn clear_ping_sample_players() {
    ffi::host_clear_ping_sample_players();
}

pub fn add_ping_sample_player(name: &str, uuid: Uuid) -> bool {
    if name.is_empty() {
        return false;
    }
    ffi::host_add_ping_sample_player(name, uuid.as_bytes())
}

pub fn ping_sample_players() -> Vec<PingSamplePlayer> {
    let Some(raw) = ffi::host_get_ping_sample_players() else {
        return Vec::new();
    };
    parse_json_string_objects(&raw)
        .into_iter()
        .filter_map(|fields| {
            let mut name_opt: Option<String> = None;
            let mut uuid = Uuid::NIL;
            for (k, v) in fields {
                match k.as_str() {
                    "name" => name_opt = Some(v),
                    "uuid" => {
                        if let Some(parsed) = Uuid::parse_str(&v) {
                            uuid = parsed;
                        }
                    }
                    _ => {}
                }
            }
            name_opt.map(|name| PingSamplePlayer { name, uuid })
        })
        .collect()
}

pub fn redirect_server(server: &str) {
    ffi::host_redirect_server(server);
}

pub fn redirect_to_limbo(world_id: u32) -> bool {
    if world_id == 0 {
        return false;
    }
    let Ok(wid) = i32::try_from(world_id) else {
        return false;
    };
    ffi::host_redirect_limbo(wid, None)
}

pub fn redirect_to_limbo_with_message(world_id: u32, message: &str) -> bool {
    if world_id == 0 {
        return false;
    }
    let Ok(wid) = i32::try_from(world_id) else {
        return false;
    };
    ffi::host_redirect_limbo(wid, Some(message))
}

pub fn reply(msg: &str) {
    ffi::host_reply_command(msg);
}

pub fn disconnect_reason() -> Option<String> {
    ffi::host_get_disconnect_reason()
}

pub fn is_chat_signed() -> bool {
    ffi::host_is_current_chat_signed()
}

pub fn tab_suggestions() -> Vec<String> {
    let Some(raw) = ffi::host_get_tab_suggestions() else {
        return Vec::new();
    };
    if raw.is_empty() {
        return Vec::new();
    }
    raw.split('\n').map(ToString::to_string).collect()
}

pub fn add_tab_suggestion(suggestion: &str) -> bool {
    ffi::host_add_tab_suggestion(suggestion)
}

pub fn remove_tab_suggestion(suggestion: &str) -> bool {
    ffi::host_remove_tab_suggestion(suggestion)
}

pub fn clear_tab_suggestions() {
    ffi::host_clear_tab_suggestions();
}

pub fn set_tab_suggestions(suggestions: &[&str]) {
    ffi::host_clear_tab_suggestions();
    for s in suggestions {
        let _ = ffi::host_add_tab_suggestion(s);
    }
}

pub fn set_cookie_key(key: &str) -> bool {
    ffi::host_set_cookie_key(key)
}

pub fn set_cookie_payload(payload: Option<&[u8]>) -> bool {
    ffi::host_set_cookie_payload(payload)
}

pub fn set_chat_message(message: &str) -> bool {
    ffi::host_set_chat_message(message)
}

pub fn set_command(command: &str) -> bool {
    ffi::host_set_command(command)
}
