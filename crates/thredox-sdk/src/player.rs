use crate::ffi;
use crate::Uuid;

pub fn send_message(player: Uuid, message: &str) {
    ffi::host_send_player_message(player.as_bytes(), message);
}

pub fn send_title(
    player: Uuid,
    title: &str,
    subtitle: &str,
    fade_in_ticks: i32,
    stay_ticks: i32,
    fade_out_ticks: i32,
) -> bool {
    ffi::host_send_title(
        player.as_bytes(),
        title,
        subtitle,
        fade_in_ticks,
        stay_ticks,
        fade_out_ticks,
    )
}

pub fn send_actionbar(player: Uuid, message: &str) -> bool {
    ffi::host_send_actionbar(player.as_bytes(), message)
}

/// Programmatically transfers `player` to `server`.
/// Host API switches intentionally bypass `restricted = true` server gates so plugins
/// (e.g. queues/lobbies) can route players directly; call [`has_permission`] with
/// `"thredox.server.<server>"` if the plugin wants to enforce restricted access itself.
pub fn switch_server(player: Uuid, server: &str) -> bool {
    ffi::host_switch_server(player.as_bytes(), server)
}

pub fn transfer_external(player: Uuid, host: &str, port: u16) -> bool {
    ffi::host_transfer_external(player.as_bytes(), host, port)
}

pub fn kick(player: Uuid, reason: &str) -> bool {
    ffi::host_kick_player(player.as_bytes(), reason)
}

pub fn current_server(player: Uuid) -> Option<String> {
    ffi::host_current_server(player.as_bytes())
}

pub fn has_permission(player: Uuid, node: &str) -> bool {
    ffi::host_has_permission(player.as_bytes(), node)
}

/// Returns the player's negotiated Minecraft protocol version (e.g., `765` for `1.20.4`).
pub fn protocol_version(player: Uuid) -> Option<i32> {
    ffi::host_player_protocol(player.as_bytes())
}
