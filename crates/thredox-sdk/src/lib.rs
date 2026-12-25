pub mod config;
pub mod event;
mod ffi;
pub mod limbo;
mod limbo_hud;
mod limbo_item;
pub mod log;
mod macros;
mod macros_events;
mod macros_limbo;
pub mod player;
pub mod proxy;
pub mod scheduler;

pub use event::{ChatResult, CommandResult, EventResult, KickAction, KickResult, PingSamplePlayer};
pub use limbo::LimboItem;
pub use macros::__internal;

use core::fmt;

pub const ABI_VERSION: u32 = 1;

/// Metadata identifying a Thredox WASM plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginMeta {
    pub id: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    pub author: &'static str,
    pub description: &'static str,
}

/// Three-state permission check result returned by `Plugin::on_permission_check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionResult {
    Allow,
    Deny,
    Undefined,
}

/// 128-bit player UUID value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Uuid(pub [u8; 16]);

impl Uuid {
    pub const NIL: Self = Self([0u8; 16]);

    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    pub fn is_nil(&self) -> bool {
        self.0 == [0u8; 16]
    }

    pub fn parse_str(s: &str) -> Option<Self> {
        let mut hex = [0u8; 32];
        let mut idx = 0usize;
        for b in s.bytes() {
            if b == b'-' {
                continue;
            }
            if !b.is_ascii_hexdigit() || idx >= 32 {
                return None;
            }
            hex[idx] = b;
            idx += 1;
        }
        if idx != 32 {
            return None;
        }
        let mut bytes = [0u8; 16];
        for (i, slot) in bytes.iter_mut().enumerate() {
            let hi = hex_nibble(hex[i * 2])?;
            let lo = hex_nibble(hex[i * 2 + 1])?;
            *slot = (hi << 4) | lo;
        }
        Some(Self(bytes))
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, byte) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{:02x}", byte)?;
        }
        Ok(())
    }
}

/// Represents who executed a registered proxy command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandSender {
    Console,
    Player(Uuid),
}

impl CommandSender {
    pub fn is_console(&self) -> bool {
        matches!(self, Self::Console)
    }

    pub fn player_uuid(&self) -> Option<Uuid> {
        match self {
            Self::Console => None,
            Self::Player(id) => Some(*id),
        }
    }

    pub fn has_permission(&self, node: &str) -> bool {
        match self {
            Self::Console => true,
            Self::Player(id) => player::has_permission(*id, node),
        }
    }
}

/// Snapshot of an online player returned by `proxy::online_players()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnlinePlayer {
    pub uuid: Uuid,
    pub username: String,
    pub server: String,
}

/// Core trait implemented by all Thredox WASM plugins.
pub trait Plugin: Default + Send + Sync + 'static {
    fn meta(&self) -> PluginMeta;
    fn on_load(&mut self) {}
    fn on_unload(&mut self) {}
    fn on_proxy_initialize(&mut self) {}
    fn on_proxy_shutdown(&mut self) {}
    fn on_connection_handshake(&mut self, _ip: &str, _protocol_version: i32) {}
    fn on_pre_login(&mut self, _username: &str, _ip: &str) {}
    fn on_login(&mut self, _player: Uuid, _username: &str, _ip: &str, _transferred: bool) {}
    fn on_post_login(&mut self, _player: Uuid, _username: &str, _ip: &str, _transferred: bool) {}
    fn on_player_configuration(&mut self, _player: Uuid, _username: &str) {}
    fn on_proxy_ping(&mut self, _motd: &str, _online: i32, _max: i32) {}
    fn on_server_pre_connect(&mut self, _player: Uuid, _target_server: &str) {}
    fn on_server_connected(&mut self, _player: Uuid, _server: &str) {}
    fn on_kicked_from_server(&mut self, _player: Uuid, _server: &str, _reason: &str) {}
    fn on_kicked_from_server_result(
        &mut self,
        _player: Uuid,
        _server: &str,
        _reason: &str,
    ) -> KickResult {
        KickResult::Allow
    }
    fn on_disconnect(&mut self, _player: Uuid, _username: &str) {}
    fn on_disconnect_reason(&mut self, _player: Uuid, _username: &str, _reason: Option<&str>) {}
    fn on_player_chat(&mut self, _player: Uuid, _message: &str) {}
    fn on_player_chat_result(&mut self, _player: Uuid, _message: &str) -> ChatResult {
        ChatResult::Allow
    }
    fn on_command(&mut self, _sender: CommandSender, _cmd: &str, _args: &[&str]) {}
    fn on_command_execute(&mut self, _player: Uuid, _command: &str) {}
    fn on_command_execute_result(&mut self, _player: Uuid, _command: &str) -> CommandResult {
        CommandResult::Allow
    }
    fn on_tab_complete(&mut self, _player: Uuid, _partial_message: &str) {}
    fn on_permission_check(&mut self, _player: Uuid, _node: &str) -> PermissionResult {
        PermissionResult::Undefined
    }
    fn on_scheduled_task(&mut self, _callback_id: i32) {}
    fn on_plugin_message(&mut self, _player: Uuid, _channel: &str, _data: &[u8]) {}
    fn on_pre_transfer(&mut self, _player: Uuid, _host: &str, _port: u16) {}
    fn on_resource_pack_response(&mut self, _player: Uuid, _pack_id: Option<Uuid>, _status: i32) {}
    fn on_cookie_request(&mut self, _player: Uuid, _key: &str) {}
    fn on_cookie_response(&mut self, _player: Uuid, _key: &str, _payload: Option<&[u8]>) {}
    fn on_store_cookie(&mut self, _player: Uuid, _key: &str, _payload: &[u8]) {}
    fn on_server_links(&mut self, _player: Uuid) {}
    #[allow(clippy::too_many_arguments)]
    fn on_player_settings_changed(
        &mut self,
        _player: Uuid,
        _locale: &str,
        _view_distance: i8,
        _chat_mode: i32,
        _chat_colors: bool,
        _skin_parts: u8,
        _main_hand: i32,
    ) {
    }
    fn on_player_loaded(&mut self, _player: Uuid, _server: &str) {}
    fn on_login_limbo_register(&mut self, _player: Uuid, _username: &str) -> i32 {
        0
    }
    fn on_limbo_spawn(&mut self, _player: Uuid, _world_id: i32) {}
    fn on_limbo_chat(&mut self, _player: Uuid, _message: &str) {}
    fn on_limbo_command(&mut self, _player: Uuid, _world_id: i32, _command: &str, _args: &str) {
        crate::__internal::mark_limbo_command_unhandled();
    }
    #[allow(clippy::too_many_arguments)]
    fn on_limbo_move(
        &mut self,
        _player: Uuid,
        _x: f64,
        _y: f64,
        _z: f64,
        _yaw: f32,
        _pitch: f32,
        _on_ground: bool,
    ) {
    }
    fn on_limbo_teleport(&mut self, _player: Uuid, _tp_id: i32) {}
    fn on_limbo_ground(&mut self, _player: Uuid, _on_ground: bool) {}
    fn on_limbo_generic_packet(&mut self, _player: Uuid, _packet_id: i32, _payload: &[u8]) {
        crate::__internal::auto_unsubscribe_generic_packets();
    }
    fn on_limbo_inventory_click(
        &mut self,
        _player: Uuid,
        _window_id: i32,
        _slot: i16,
        _button: i8,
        _mode: i32,
    ) {
    }
    fn on_limbo_disconnect(&mut self, _player: Uuid) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::KeyValueConfig;
    use crate::proxy::parse_online_players_json;

    #[derive(Default)]
    struct SamplePlugin {
        loaded: bool,
    }

    impl Plugin for SamplePlugin {
        fn meta(&self) -> PluginMeta {
            PluginMeta {
                id: "sample",
                name: "Sample Plugin",
                version: "1.0.0",
                author: "Thredox",
                description: "Unit test plugin",
            }
        }

        fn on_load(&mut self) {
            self.loaded = true;
            proxy::register_command("sample");
        }
    }

    export_plugin!(SamplePlugin);

    #[test]
    fn test_sdk_uuid_roundtrip() {
        let raw = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let u = Uuid::from_bytes(raw);
        let s = u.to_string();
        assert_eq!(s, "01020304-0506-0708-090a-0b0c0d0e0f10");
        assert_eq!(Uuid::parse_str(&s), Some(u));
        assert!(Uuid::NIL.is_nil());
    }

    #[test]
    fn test_sdk_parse_online_players_json() {
        let json = r#"[
            {"uuid":"01020304-0506-0708-090a-0b0c0d0e0f10","username":"Steve","server":"lobby"},
            {"server":"survival","username":"Alex \"Pro\"","uuid":"11121314-1516-1718-191a-1b1c1d1e1f20"}
        ]"#;
        let list = parse_online_players_json(json);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].username, "Steve");
        assert_eq!(list[0].server, "lobby");
        assert_eq!(list[1].username, "Alex \"Pro\"");
        assert_eq!(list[1].server, "survival");
    }

    #[test]
    fn test_sdk_kick_result_and_protocol_helpers() {
        assert_eq!(KickResult::default(), KickResult::Allow);
        let redir = KickAction::RedirectToLimbo {
            world_id: 2,
            message: Some("Limbo fallback".to_string()),
        };
        assert_ne!(redir, KickResult::Allow);
        assert!(!event::redirect_to_limbo(0));
        assert!(!limbo::redirect_to_limbo(0, None));
        assert!(player::protocol_version(Uuid::NIL).is_none());
        let mut p = SamplePlugin::default();
        assert_eq!(
            p.on_kicked_from_server_result(Uuid::NIL, "lobby", "kick"),
            KickResult::Allow
        );
        assert_eq!(ChatResult::allow(), EventResult::Allow);
        assert_eq!(CommandResult::cancel(), EventResult::Cancel);
        assert_eq!(
            ChatResult::message("rewritten"),
            EventResult::Modify("rewritten".to_string())
        );
        assert_eq!(
            CommandResult::command("/hub"),
            EventResult::Modify("/hub".to_string())
        );
        assert_eq!(p.on_player_chat_result(Uuid::NIL, "hi"), ChatResult::Allow);
        assert_eq!(
            p.on_command_execute_result(Uuid::NIL, "/help"),
            CommandResult::Allow
        );
    }

    #[test]
    fn test_sdk_key_value_config_and_macro_meta() {
        let mut cfg =
            KeyValueConfig::parse("# comment\nhub_server=lobby\nmessage=Hello\nmessage=World\n");
        assert_eq!(cfg.get("hub_server"), Some("lobby"));
        assert_eq!(cfg.get_all("message"), vec!["Hello", "World"]);
        cfg.set("hub_server", "lobby");
        cfg.push("message", "Third");
        assert!(cfg.serialize().contains("hub_server=lobby"));

        assert_eq!(on_load(), 0);
        let packed = thredox_plugin_meta() as u64;
        let ptr = (packed >> 32) as u32 as usize;
        let len = (packed & 0xFFFF_FFFF) as u32 as usize;
        assert!(ptr > 0 && len > 0);
        let alloc_ptr = thredox_alloc(32);
        assert!(alloc_ptr != 0);
        thredox_dealloc(alloc_ptr, 32);

        on_pre_login(0, 0, 0, 0);
        on_proxy_ping(0, 0, 0, 100);
        on_server_pre_connect(0, 0, 0);
        on_disconnect(0, 0, 0);
        on_command(0, 1, 0, 0, 0, 0);
        assert_eq!(on_permission_check(0, 0, 0), 0);
        on_scheduled_task(1);
        on_server_connected(0, 0, 0);
        on_kicked_from_server(0, 0, 0, 0, 0);
        on_player_chat(0, 0, 0);
        on_plugin_message(0, 0, 0, 0, 0);
        on_pre_transfer(0, 0, 0, 25565);
        assert_eq!(on_login_limbo_register(0, 0, 0), 0);
        on_limbo_spawn(0, 1);
        on_limbo_chat(0, 0, 0);
        assert_eq!(on_limbo_command(0, 1, 0, 0, 0, 0), 0);
        on_limbo_move(0, 0.0, 64.0, 0.0, 0.0, 0.0, 1);
        on_limbo_teleport(0, 1);
        on_limbo_ground(0, 1);
        on_limbo_generic_packet(0, 0, 0, 0);
        on_limbo_inventory_click(0, 1, 13, 0, 0);
        on_limbo_disconnect(0);
        on_proxy_initialize();
        on_proxy_shutdown();
        on_connection_handshake(0, 0, 765);
        on_login(0, 0, 0, 0, 0, 0);
        on_post_login(0, 0, 0, 0, 0, 0);
        on_player_configuration(0, 0, 0);
        on_command_execute(0, 0, 0);
        on_tab_complete(0, 0, 0);
        on_resource_pack_response(0, 0, 0, 3);
        on_cookie_request(0, 0, 0);
        on_cookie_response(0, 0, 0, 0, 0, 0);
        on_store_cookie(0, 0, 0, 0, 0);
        on_server_links(0);
        on_player_settings_changed(0, 0, 0, 10, 0, 1, 127, 1);
        on_player_loaded(0, 0, 0);
        assert_eq!(on_unload(), 0);
    }
}
