mod login_config;
mod play_clientbound;
mod play_serverbound;

/// Version-aware Minecraft Packet ID registry for seamless multi-version proxying (1.7.2 - 26.3).
pub struct PacketRegistry;

pub(crate) fn lookup_id(protocol: i32, table: &[(i32, i32)], default: i32) -> i32 {
    for &(min_proto, id) in table {
        if protocol >= min_proto {
            return id;
        }
    }
    default
}

pub(crate) fn lookup_opt(protocol: i32, table: &[(i32, i32)]) -> Option<i32> {
    for &(min_proto, id) in table {
        if protocol >= min_proto {
            return Some(id);
        }
    }
    None
}

impl PacketRegistry {
    /// Returns the Clientbound Disconnect packet ID for Login, Configuration, or Play state.
    pub fn clientbound_disconnect_for_state(
        state: crate::state::ConnectionState,
        protocol: i32,
    ) -> i32 {
        match state {
            crate::state::ConnectionState::Login => 0x00,
            crate::state::ConnectionState::Configuration => {
                Self::clientbound_config_disconnect(protocol)
            }
            crate::state::ConnectionState::Play => Self::clientbound_play_disconnect(protocol),
            _ => 0x00,
        }
    }

    /// Returns Clientbound Transfer packet ID if supported in that state & protocol (1.20.5+).
    pub fn clientbound_transfer(protocol: i32, is_config: bool) -> Option<i32> {
        if protocol < 766 {
            return None;
        }
        if is_config {
            Some(if protocol >= 777 { 0x0C } else { 0x0B })
        } else {
            Self::clientbound_play_transfer(protocol)
        }
    }

    /// Returns Clientbound CookieRequest packet ID (1.20.5+).
    pub fn clientbound_cookie_request(protocol: i32, is_config: bool) -> Option<i32> {
        if protocol < 766 {
            return None;
        }
        if is_config {
            Some(0x00)
        } else {
            Self::clientbound_play_cookie_request(protocol)
        }
    }

    /// Returns Clientbound StoreCookie packet ID (1.20.5+).
    pub fn clientbound_store_cookie(protocol: i32, is_config: bool) -> Option<i32> {
        if protocol < 766 {
            return None;
        }
        if is_config {
            Some(if protocol >= 777 { 0x0B } else { 0x0A })
        } else {
            Self::clientbound_play_store_cookie(protocol)
        }
    }

    /// Returns Serverbound CookieResponse packet ID (1.20.5+).
    pub fn serverbound_cookie_response(protocol: i32, is_config: bool) -> Option<i32> {
        if protocol < 766 {
            return None;
        }
        if is_config {
            Some(0x01)
        } else {
            Self::serverbound_play_cookie_response(protocol)
        }
    }

    /// Returns Clientbound ServerLinks packet ID (1.21+).
    pub fn clientbound_server_links(protocol: i32, is_config: bool) -> Option<i32> {
        if protocol < 767 {
            return None;
        }
        if is_config {
            Some(if protocol >= 777 { 0x11 } else { 0x10 })
        } else {
            Self::clientbound_play_server_links(protocol)
        }
    }

    /// Returns Clientbound CustomReportDetails packet ID (1.21+).
    pub fn clientbound_custom_report_details(protocol: i32, is_config: bool) -> Option<i32> {
        if protocol < 767 {
            return None;
        }
        if is_config {
            Some(if protocol >= 777 { 0x10 } else { 0x0F })
        } else {
            Self::clientbound_play_custom_report_details(protocol)
        }
    }

    /// Returns ResourcePackPush packet ID (`1.8+` in Play; `1.20.2+` in Configuration).
    pub fn clientbound_resource_pack_push(protocol: i32, is_config: bool) -> Option<i32> {
        if is_config {
            lookup_opt(protocol, &[(766, 0x09), (765, 0x07), (764, 0x06)])
        } else {
            Self::clientbound_play_resource_pack_push(protocol)
        }
    }

    /// Returns ResourcePackPop packet ID (1.20.3+).
    pub fn clientbound_resource_pack_pop(protocol: i32, is_config: bool) -> Option<i32> {
        if protocol < 765 {
            return None;
        }
        if is_config {
            Some(if protocol >= 766 { 0x08 } else { 0x06 })
        } else {
            Self::clientbound_play_resource_pack_pop(protocol)
        }
    }

    /// Returns Serverbound ResourcePackResponse packet ID in Play or Config state (1.8+).
    pub fn serverbound_resource_pack_response(protocol: i32, is_config: bool) -> Option<i32> {
        if is_config {
            Self::serverbound_config_resource_pack_response(protocol)
        } else {
            Self::serverbound_play_resource_pack_response(protocol)
        }
    }

    /// Returns Clientbound PostEffects packet ID (`26.3+` / protocol `>= 777`).
    pub fn clientbound_post_effects(protocol: i32, is_config: bool) -> Option<i32> {
        if protocol < 777 {
            return None;
        }
        Some(if is_config { 0x0A } else { 0x53 })
    }

    /// Returns Clientbound DialogClear packet ID across Config & Play states (`1.21.6+` / protocol `>= 771`).
    pub fn clientbound_dialog_clear_for_state(protocol: i32, is_config: bool) -> Option<i32> {
        if is_config {
            Self::clientbound_dialog_clear(protocol)
        } else {
            Self::clientbound_play_dialog_clear(protocol)
        }
    }

    /// Returns Clientbound DialogShow packet ID across Config & Play states (`1.21.6+` / protocol `>= 771`).
    pub fn clientbound_dialog_show_for_state(protocol: i32, is_config: bool) -> Option<i32> {
        if is_config {
            Self::clientbound_dialog_show(protocol)
        } else {
            Self::clientbound_play_dialog_show(protocol)
        }
    }

    /// Returns Clientbound Ping packet ID across Config (`>= 764`) & Play (`>= 755`).
    pub fn clientbound_ping(protocol: i32, is_config: bool) -> Option<i32> {
        if is_config {
            if protocol >= 764 {
                Some(Self::clientbound_config_ping(protocol))
            } else {
                None
            }
        } else {
            Self::clientbound_play_ping(protocol)
        }
    }

    /// Returns Serverbound Pong (Config Ping) packet ID across Config (`>= 764`) & Play (`>= 755`).
    pub fn serverbound_pong(protocol: i32, is_config: bool) -> Option<i32> {
        if is_config {
            if protocol >= 764 {
                Some(Self::serverbound_config_ping(protocol))
            } else {
                None
            }
        } else {
            Self::serverbound_play_pong(protocol)
        }
    }
}
