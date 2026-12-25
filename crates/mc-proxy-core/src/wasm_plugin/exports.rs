use super::runtime::WasmHostState;

/// Load-time bitmask of hook and metadata exports actually exposed by a WASM plugin module.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExportedWasmHooks(u64);

impl ExportedWasmHooks {
    pub(crate) const LOAD: Self = Self(1 << 0);
    pub(crate) const UNLOAD: Self = Self(1 << 1);
    pub(crate) const PERMISSION_CHECK: Self = Self(1 << 2);
    pub(crate) const COMMAND: Self = Self(1 << 3);
    pub(crate) const SCHEDULED_TASK: Self = Self(1 << 4);
    pub(crate) const PARALLEL_INSTANCES: Self = Self(1 << 5);

    pub(crate) const PRE_LOGIN: Self = Self(1 << 6);
    pub(crate) const PROXY_PING: Self = Self(1 << 7);
    pub(crate) const SERVER_PRE_CONNECT: Self = Self(1 << 8);
    pub(crate) const SERVER_CONNECTED: Self = Self(1 << 9);
    pub(crate) const KICKED_FROM_SERVER: Self = Self(1 << 10);
    pub(crate) const DISCONNECT: Self = Self(1 << 11);
    pub(crate) const PLAYER_CHAT: Self = Self(1 << 12);
    pub(crate) const PLUGIN_MESSAGE: Self = Self(1 << 13);
    pub(crate) const PRE_TRANSFER: Self = Self(1 << 14);

    pub(crate) const PROXY_INITIALIZE: Self = Self(1 << 15);
    pub(crate) const PROXY_SHUTDOWN: Self = Self(1 << 16);
    pub(crate) const CONNECTION_HANDSHAKE: Self = Self(1 << 17);
    pub(crate) const LOGIN: Self = Self(1 << 18);
    pub(crate) const POST_LOGIN: Self = Self(1 << 19);
    pub(crate) const PLAYER_CONFIGURATION: Self = Self(1 << 20);
    pub(crate) const COMMAND_EXECUTE: Self = Self(1 << 21);
    pub(crate) const TAB_COMPLETE: Self = Self(1 << 22);
    pub(crate) const RESOURCE_PACK_RESPONSE: Self = Self(1 << 23);
    pub(crate) const COOKIE_REQUEST: Self = Self(1 << 24);
    pub(crate) const COOKIE_RESPONSE: Self = Self(1 << 25);
    pub(crate) const STORE_COOKIE: Self = Self(1 << 26);
    pub(crate) const SERVER_LINKS: Self = Self(1 << 27);
    pub(crate) const PLAYER_SETTINGS_CHANGED: Self = Self(1 << 28);
    pub(crate) const PLAYER_LOADED: Self = Self(1 << 29);

    pub(crate) const LOGIN_LIMBO_REGISTER: Self = Self(1 << 30);
    pub(crate) const LIMBO_SPAWN: Self = Self(1 << 31);
    pub(crate) const LIMBO_CHAT: Self = Self(1 << 32);
    pub(crate) const LIMBO_COMMAND: Self = Self(1 << 33);
    pub(crate) const LIMBO_MOVE: Self = Self(1 << 34);
    pub(crate) const LIMBO_TELEPORT: Self = Self(1 << 35);
    pub(crate) const LIMBO_GROUND: Self = Self(1 << 36);
    pub(crate) const LIMBO_GENERIC_PACKET: Self = Self(1 << 37);
    pub(crate) const LIMBO_DISCONNECT: Self = Self(1 << 38);
    pub(crate) const LIMBO_INVENTORY_CLICK: Self = Self(1 << 39);

    const HOOK_TABLE: &'static [(&'static str, Self)] = &[
        ("on_load", Self::LOAD),
        ("on_unload", Self::UNLOAD),
        ("on_permission_check", Self::PERMISSION_CHECK),
        ("on_command", Self::COMMAND),
        ("on_scheduled_task", Self::SCHEDULED_TASK),
        ("thredox_timer_callback", Self::SCHEDULED_TASK),
        (
            "thredox_plugin_parallel_instances",
            Self::PARALLEL_INSTANCES,
        ),
        ("on_pre_login", Self::PRE_LOGIN),
        ("on_proxy_ping", Self::PROXY_PING),
        ("on_server_pre_connect", Self::SERVER_PRE_CONNECT),
        ("on_server_connected", Self::SERVER_CONNECTED),
        ("on_kicked_from_server", Self::KICKED_FROM_SERVER),
        ("on_disconnect", Self::DISCONNECT),
        ("on_player_chat", Self::PLAYER_CHAT),
        ("on_plugin_message", Self::PLUGIN_MESSAGE),
        ("on_pre_transfer", Self::PRE_TRANSFER),
        ("on_proxy_initialize", Self::PROXY_INITIALIZE),
        ("on_proxy_shutdown", Self::PROXY_SHUTDOWN),
        ("on_connection_handshake", Self::CONNECTION_HANDSHAKE),
        ("on_login", Self::LOGIN),
        ("on_post_login", Self::POST_LOGIN),
        ("on_player_configuration", Self::PLAYER_CONFIGURATION),
        ("on_command_execute", Self::COMMAND_EXECUTE),
        ("on_tab_complete", Self::TAB_COMPLETE),
        ("on_resource_pack_response", Self::RESOURCE_PACK_RESPONSE),
        ("on_cookie_request", Self::COOKIE_REQUEST),
        ("on_cookie_response", Self::COOKIE_RESPONSE),
        ("on_store_cookie", Self::STORE_COOKIE),
        ("on_server_links", Self::SERVER_LINKS),
        ("on_player_settings_changed", Self::PLAYER_SETTINGS_CHANGED),
        ("on_player_loaded", Self::PLAYER_LOADED),
        ("on_login_limbo_register", Self::LOGIN_LIMBO_REGISTER),
        ("on_limbo_spawn", Self::LIMBO_SPAWN),
        ("on_limbo_chat", Self::LIMBO_CHAT),
        ("on_limbo_command", Self::LIMBO_COMMAND),
        ("on_limbo_move", Self::LIMBO_MOVE),
        ("on_limbo_teleport", Self::LIMBO_TELEPORT),
        ("on_limbo_ground", Self::LIMBO_GROUND),
        ("on_limbo_generic_packet", Self::LIMBO_GENERIC_PACKET),
        ("on_limbo_disconnect", Self::LIMBO_DISCONNECT),
        ("on_limbo_inventory_click", Self::LIMBO_INVENTORY_CLICK),
    ];

    /// Inspects all exported hook functions once at load time into an `O(1)` bitmask.
    pub(crate) fn detect(instance: &wasmi::Instance, store: &wasmi::Store<WasmHostState>) -> Self {
        let mut mask = 0u64;
        for &(name, flag) in Self::HOOK_TABLE {
            if instance.get_export(store, name).is_some() {
                mask |= flag.0;
            }
        }
        Self(mask)
    }

    #[inline]
    pub(crate) const fn bits(self) -> u64 {
        self.0
    }

    #[inline]
    pub(crate) const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub(crate) const fn contains(self, flag: Self) -> bool {
        (self.0 & flag.0) == flag.0 && flag.0 != 0
    }

    pub(crate) const fn from_proxy_event_kind(kind: crate::event::ProxyEventKind) -> Option<Self> {
        use crate::event::ProxyEventKind;
        match kind {
            ProxyEventKind::PreLogin => Some(Self::PRE_LOGIN),
            ProxyEventKind::ProxyPing => Some(Self::PROXY_PING),
            ProxyEventKind::ServerPreConnect => Some(Self::SERVER_PRE_CONNECT),
            ProxyEventKind::ServerConnected => Some(Self::SERVER_CONNECTED),
            ProxyEventKind::KickedFromServer => Some(Self::KICKED_FROM_SERVER),
            ProxyEventKind::Disconnect => Some(Self::DISCONNECT),
            ProxyEventKind::PlayerChat => Some(Self::PLAYER_CHAT),
            ProxyEventKind::PluginMessage => Some(Self::PLUGIN_MESSAGE),
            ProxyEventKind::PreTransfer => Some(Self::PRE_TRANSFER),
            ProxyEventKind::ProxyInitialize => Some(Self::PROXY_INITIALIZE),
            ProxyEventKind::ProxyShutdown => Some(Self::PROXY_SHUTDOWN),
            ProxyEventKind::ConnectionHandshake => Some(Self::CONNECTION_HANDSHAKE),
            ProxyEventKind::Login => Some(Self::LOGIN),
            ProxyEventKind::PostLogin => Some(Self::POST_LOGIN),
            ProxyEventKind::PlayerConfiguration => Some(Self::PLAYER_CONFIGURATION),
            ProxyEventKind::CommandExecute => Some(Self::COMMAND_EXECUTE),
            ProxyEventKind::TabComplete => Some(Self::TAB_COMPLETE),
            ProxyEventKind::ResourcePackResponse => Some(Self::RESOURCE_PACK_RESPONSE),
            ProxyEventKind::CookieRequest => Some(Self::COOKIE_REQUEST),
            ProxyEventKind::CookieReceive => Some(Self::COOKIE_RESPONSE),
            ProxyEventKind::StoreCookie => Some(Self::STORE_COOKIE),
            ProxyEventKind::ServerLinks => Some(Self::SERVER_LINKS),
            ProxyEventKind::PlayerSettingsChanged => Some(Self::PLAYER_SETTINGS_CHANGED),
            ProxyEventKind::PlayerLoaded => Some(Self::PLAYER_LOADED),
            ProxyEventKind::LoginPluginMessage | ProxyEventKind::PlayerModInfo => None,
        }
    }

    pub(crate) fn from_hook_name(hook_name: &str) -> Option<Self> {
        Self::HOOK_TABLE
            .iter()
            .find(|&&(name, _)| name == hook_name)
            .map(|&(_, flag)| flag)
    }
}

#[cfg(test)]
mod tests {
    use super::ExportedWasmHooks;

    #[test]
    fn bitmask_lookup_and_contains_match_table() {
        let combined = ExportedWasmHooks(
            ExportedWasmHooks::LIMBO_MOVE.0 | ExportedWasmHooks::LIMBO_INVENTORY_CLICK.0,
        );
        assert!(combined.contains(ExportedWasmHooks::LIMBO_MOVE));
        assert!(combined.contains(ExportedWasmHooks::LIMBO_INVENTORY_CLICK));
        assert!(!combined.contains(ExportedWasmHooks::LIMBO_GENERIC_PACKET));
        assert!(!combined.contains(ExportedWasmHooks::default()));
        assert_eq!(
            ExportedWasmHooks::from_hook_name("on_limbo_move"),
            Some(ExportedWasmHooks::LIMBO_MOVE)
        );
        assert_eq!(
            ExportedWasmHooks::from_hook_name("on_limbo_inventory_click"),
            Some(ExportedWasmHooks::LIMBO_INVENTORY_CLICK)
        );
        assert_eq!(ExportedWasmHooks::from_hook_name("unknown_hook"), None);
    }
}
