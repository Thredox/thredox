use super::{lookup_id, lookup_opt, PacketRegistry};

impl PacketRegistry {
    /// Returns the Clientbound FinishConfiguration packet ID in Configuration state.
    pub fn clientbound_finish_configuration(protocol: i32) -> i32 {
        if protocol >= 766 {
            0x03 // 1.20.5 - 26.3
        } else {
            0x02 // 1.20.2 - 1.20.4
        }
    }

    /// Returns the Serverbound FinishConfigurationAcknowledged packet ID in Configuration state.
    pub fn serverbound_finish_configuration_ack(protocol: i32) -> i32 {
        if protocol >= 766 {
            0x03 // 1.20.5 - 26.3
        } else {
            0x02 // 1.20.2 - 1.20.4
        }
    }

    /// Returns the Serverbound PluginMessage packet ID in Configuration state (1.20.2+).
    pub fn serverbound_config_plugin_message(protocol: i32) -> i32 {
        if protocol >= 766 {
            0x02 // 1.20.5+
        } else {
            0x01 // 1.20.2 - 1.20.4
        }
    }

    /// Returns Clientbound SelectKnownPacks packet ID in Config state (1.20.5+).
    pub fn clientbound_select_known_packs(protocol: i32) -> Option<i32> {
        lookup_opt(protocol, &[(777, 0x0F), (766, 0x0E)])
    }

    /// Returns Serverbound SelectKnownPacks packet ID in Config state (1.20.5+).
    pub fn serverbound_select_known_packs(protocol: i32) -> Option<i32> {
        if protocol >= 766 {
            Some(0x07)
        } else {
            None
        }
    }

    /// Returns Clientbound DialogClear packet ID in Config state (1.21.6+).
    pub fn clientbound_dialog_clear(protocol: i32) -> Option<i32> {
        lookup_opt(protocol, &[(777, 0x12), (771, 0x11)])
    }

    /// Returns Clientbound DialogShow packet ID in Config state (1.21.6+).
    pub fn clientbound_dialog_show(protocol: i32) -> Option<i32> {
        lookup_opt(protocol, &[(777, 0x13), (771, 0x12)])
    }

    /// Returns Serverbound CustomClickAction packet ID in Config state (1.21.6+).
    pub fn serverbound_custom_click_action(protocol: i32) -> Option<i32> {
        if protocol >= 771 {
            Some(0x08) // 1.21.6+
        } else {
            None
        }
    }

    /// Returns Clientbound CodeOfConduct packet ID in Config state (1.21.9+).
    pub fn clientbound_code_of_conduct(protocol: i32) -> Option<i32> {
        lookup_opt(protocol, &[(777, 0x14), (773, 0x13)])
    }

    /// Returns Serverbound CodeOfConductAccept packet ID in Config state (1.21.9+).
    pub fn serverbound_code_of_conduct_accept(protocol: i32) -> Option<i32> {
        if protocol >= 773 {
            Some(0x09) // 1.21.9+
        } else {
            None
        }
    }

    /// Returns Clientbound RegistryData packet ID in Configuration state (1.20.2 - 26.3).
    pub fn clientbound_registry_data(protocol: i32) -> i32 {
        if protocol >= 766 {
            0x07 // 1.20.5 - 26.3
        } else {
            0x05 // 1.20.2 - 1.20.4
        }
    }

    /// Returns Clientbound ActiveFeatures (FeatureFlags) packet ID in Configuration state (1.20.2 - 26.3).
    pub fn clientbound_active_features(protocol: i32) -> i32 {
        lookup_id(protocol, &[(777, 0x0D), (766, 0x0C), (765, 0x08)], 0x07)
    }

    /// Returns Clientbound UpdateTags packet ID in Configuration state (1.20.2 - 26.3).
    pub fn clientbound_update_tags_config(protocol: i32) -> i32 {
        lookup_id(protocol, &[(777, 0x0E), (766, 0x0D), (765, 0x09)], 0x08)
    }

    /// Returns Clientbound KeepAlive packet ID in Configuration state (1.20.2 - 26.3).
    pub fn clientbound_config_keepalive(protocol: i32) -> i32 {
        if protocol >= 766 {
            0x04 // 1.20.5 - 26.3
        } else {
            0x03 // 1.20.2 - 1.20.4
        }
    }

    /// Returns Clientbound Ping packet ID in Configuration state (1.20.2 - 26.3).
    pub fn clientbound_config_ping(protocol: i32) -> i32 {
        if protocol >= 766 {
            0x05 // 1.20.5 - 26.3
        } else {
            0x04 // 1.20.2 - 1.20.4
        }
    }

    /// Returns Serverbound Ping (Pong) packet ID in Configuration state (1.20.2 - 26.3).
    pub fn serverbound_config_ping(protocol: i32) -> i32 {
        if protocol >= 766 {
            0x05 // 1.20.5 - 26.3
        } else {
            0x04 // 1.20.2 - 1.20.4
        }
    }

    /// Returns Clientbound PluginMessage packet ID in Configuration state (1.20.2 - 26.3).
    pub fn clientbound_config_plugin_message(protocol: i32) -> i32 {
        if protocol >= 766 {
            0x01 // 1.20.5 - 26.3
        } else {
            0x00 // 1.20.2 - 1.20.4
        }
    }

    /// Returns Serverbound ClientSettings packet ID in Configuration state (1.20.2 - 26.3).
    pub fn serverbound_config_client_settings(_protocol: i32) -> i32 {
        0x00
    }

    pub(super) fn clientbound_config_disconnect(protocol: i32) -> i32 {
        if protocol >= 766 {
            0x02 // 1.20.5+
        } else {
            0x01 // 1.20.2 - 1.20.4
        }
    }

    pub(super) fn serverbound_config_resource_pack_response(protocol: i32) -> Option<i32> {
        lookup_opt(protocol, &[(766, 0x06), (764, 0x05)])
    }
}
