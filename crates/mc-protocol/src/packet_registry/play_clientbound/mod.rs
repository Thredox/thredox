mod audio_chat;
mod features;
mod hud_inventory;
mod world_state;

use super::{lookup_id, lookup_opt, PacketRegistry};

impl PacketRegistry {
    /// Returns the Clientbound System Chat / Chat Message packet ID for the specified protocol version.
    pub fn clientbound_system_chat(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (777, 0x7C), // Minecraft 26.3
                (775, 0x79), // Minecraft 26.1 - 26.2
                (773, 0x77), // Minecraft 1.21.9 - 1.21.11
                (770, 0x72), // Minecraft 1.21.5 - 1.21.8
                (768, 0x73), // Minecraft 1.21.2 - 1.21.4
                (766, 0x6C), // Minecraft 1.20.5 - 1.20.6
                (765, 0x69), // Minecraft 1.20.3 - 1.20.4
                (764, 0x67), // Minecraft 1.20.2
                (762, 0x64), // Minecraft 1.19.4
                (761, 0x60), // Minecraft 1.19.3
                (760, 0x62), // Minecraft 1.19.1 - 1.19.2
                (759, 0x5F), // Minecraft 1.19
                (755, 0x0F), // Minecraft 1.17 - 1.18.2
                (735, 0x0E), // Minecraft 1.16 - 1.16.5
                (573, 0x0F), // Minecraft 1.15 - 1.15.2
                (343, 0x0E), // Minecraft 1.13 - 1.14.4
                (107, 0x0F), // Minecraft 1.9 - 1.12.2
            ],
            0x02, // Minecraft 1.7.2 - 1.8.9 Chat Message
        )
    }

    /// Returns the Clientbound StartConfiguration packet ID in Play state (for 1.20.2+).
    /// Returns None for legacy versions prior to 1.20.2 that do not support configuration state.
    pub fn clientbound_start_configuration(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x78), // 26.3
                (775, 0x76), // 26.1 - 26.2
                (773, 0x74), // 1.21.9 - 1.21.11
                (770, 0x6F), // 1.21.5 - 1.21.8
                (768, 0x70), // 1.21.2 - 1.21.4
                (766, 0x69), // 1.20.5 - 1.21.1
                (765, 0x67), // 1.20.3 - 1.20.4
                (764, 0x65), // 1.20.2
            ],
        )
    }

    /// Returns the Clientbound DeclareCommands (AvailableCommands) packet ID (1.13+).
    pub fn clientbound_declare_commands(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (770, 0x10), // 1.21.5 - 26.3
                (764, 0x11), // 1.20.2 - 1.21.4
                (762, 0x10), // 1.19.4 - 1.20.1
                (761, 0x0E), // 1.19.3
                (759, 0x0F), // 1.19 - 1.19.2
                (755, 0x12), // 1.17 - 1.18.2
                (751, 0x10), // 1.16.2 - 1.16.5
                (735, 0x11), // 1.16 - 1.16.1
                (573, 0x12), // 1.15 - 1.15.2
                (393, 0x11), // 1.13 - 1.14.4
            ],
        )
    }

    /// Returns the Clientbound CommandSuggestionsResponse (TabComplete) packet ID.
    pub fn clientbound_tab_complete_response(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (770, 0x0F), // 1.21.5 - 26.3
                (764, 0x10), // 1.20.2 - 1.21.4
                (762, 0x0F), // 1.19.4 - 1.20.1
                (761, 0x0D), // 1.19.3
                (759, 0x0E), // 1.19 - 1.19.2
                (755, 0x11), // 1.17 - 1.18.2
                (751, 0x0F), // 1.16.2 - 1.16.5
                (735, 0x10), // 1.16 - 1.16.1
                (573, 0x11), // 1.15 - 1.15.2
                (393, 0x10), // 1.13 - 1.14.4
                (107, 0x0E), // 1.9 - 1.12.2
            ],
            0x3A, // 1.7.2 - 1.8.9
        )
    }

    pub(super) fn clientbound_play_disconnect(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (773, 0x20), // 1.21.9+
                (770, 0x1C), // 1.21.5 - 1.21.8
                (766, 0x1D), // 1.20.5 - 1.21.4
                (764, 0x1B), // 1.20.2 - 1.20.4
                (762, 0x1A), // 1.19.4
                (761, 0x17), // 1.19.3
                (760, 0x19), // 1.19.1 - 1.19.2
                (759, 0x17), // 1.19
                (755, 0x1A), // 1.17 - 1.18.2
                (751, 0x19), // 1.16.2 - 1.16.5
                (735, 0x1A), // 1.16 - 1.16.1
                (573, 0x1B), // 1.15 - 1.15.2
                (477, 0x1A), // 1.14 - 1.14.4
                (393, 0x1B), // 1.13 - 1.13.2
                (107, 0x1A), // 1.9 - 1.12.2
            ],
            0x40, // 1.7.2 - 1.8.9
        )
    }

    /// Returns the Clientbound UpsertPlayerInfo (PlayerInfoUpdate) packet ID in Play state (1.19.3+).
    pub fn clientbound_player_info_update(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (777, 0x47), // 26.3
                (775, 0x46), // 26.1 - 26.2
                (773, 0x44), // 1.21.9 - 1.21.11
                (770, 0x3F), // 1.21.5 - 1.21.8
                (768, 0x40), // 1.21.2 - 1.21.4
                (766, 0x3E), // 1.20.5 - 1.21.1
                (764, 0x3C), // 1.20.2 - 1.20.4
                (762, 0x3A), // 1.19.4 - 1.20.1
            ],
            0x36, // 1.19.3
        )
    }

    /// Returns the Clientbound RemovePlayerInfo / PlayerListItem packet ID in Play state.
    pub fn clientbound_player_remove(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (777, 0x46), // 26.3
                (775, 0x45), // 26.1 - 26.2
                (773, 0x43), // 1.21.9 - 1.21.11
                (770, 0x3E), // 1.21.5 - 1.21.8
                (768, 0x3F), // 1.21.2 - 1.21.4
                (766, 0x3D), // 1.20.5 - 1.21.1
                (764, 0x3B), // 1.20.2 - 1.20.4
                (762, 0x39), // 1.19.4
                (761, 0x35), // 1.19.3
                (760, 0x37), // 1.19.1 - 1.19.2 (LegacyPlayerListItem)
                (759, 0x34), // 1.19
                (755, 0x36), // 1.17 - 1.18.2
                (751, 0x32), // 1.16.2 - 1.16.5
                (735, 0x33), // 1.16 - 1.16.1
                (573, 0x34), // 1.15 - 1.15.2
                (477, 0x33), // 1.14 - 1.14.4
                (393, 0x30), // 1.13 - 1.13.2
                (338, 0x2E), // 1.12.1 - 1.12.2
                (107, 0x2D), // 1.9 - 1.12
            ],
            0x38, // 1.7.2 - 1.8.9
        )
    }

    /// Returns the Clientbound BossBar packet ID in Play state.
    pub fn clientbound_bossbar(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (770, 0x09), // 1.21.5 - 26.3
                (764, 0x0A), // 1.20.2 - 1.21.4
                (762, 0x0B), // 1.19.4 - 1.20.1
                (759, 0x0A), // 1.19 - 1.19.3
                (755, 0x0D), // 1.17 - 1.18.2
                (735, 0x0C), // 1.16 - 1.16.5
                (573, 0x0D), // 1.15 - 1.15.2
                (107, 0x0C), // 1.9 - 1.14.4
            ],
        )
    }

    /// Returns the Clientbound HeaderAndFooter (TabList) packet ID in Play state.
    pub fn clientbound_header_and_footer(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x7D), // 26.3
                (775, 0x7A), // 26.1 - 26.2
                (773, 0x78), // 1.21.9 - 1.21.11
                (770, 0x73), // 1.21.5 - 1.21.8
                (768, 0x74), // 1.21.2 - 1.21.4
                (766, 0x6D), // 1.20.5 - 1.21.1
                (765, 0x6A), // 1.20.3 - 1.20.4
                (764, 0x68), // 1.20.2
                (762, 0x65), // 1.19.4 - 1.20.1
                (761, 0x61), // 1.19.3
                (760, 0x63), // 1.19.1 - 1.19.2
                (759, 0x60), // 1.19
                (757, 0x5F), // 1.18 - 1.18.2
                (755, 0x5E), // 1.17 - 1.17.1
                (735, 0x53), // 1.16 - 1.16.5
                (573, 0x54), // 1.15 - 1.15.2
                (477, 0x53), // 1.14 - 1.14.4
                (393, 0x4E), // 1.13 - 1.13.2
                (338, 0x4A), // 1.12.1 - 1.12.2
                (335, 0x49), // 1.12
                (110, 0x47), // 1.9.4 - 1.11.2
                (107, 0x48), // 1.9 - 1.9.2
                (47, 0x47),  // 1.8 - 1.8.9
            ],
        )
    }

    /// Returns the Clientbound PluginMessage packet ID in Play state.
    pub fn clientbound_plugin_message(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (770, 0x18), // 1.21.5 - 26.3
                (766, 0x19), // 1.20.5 - 1.21.4
                (764, 0x18), // 1.20.2 - 1.20.4
                (762, 0x17), // 1.19.4 - 1.20.1
                (761, 0x15), // 1.19.3
                (760, 0x16), // 1.19.1 - 1.19.2
                (759, 0x15), // 1.19
                (755, 0x18), // 1.17 - 1.18.2
                (751, 0x17), // 1.16.2 - 1.16.5
                (735, 0x18), // 1.16 - 1.16.1
                (573, 0x19), // 1.15 - 1.15.2
                (477, 0x18), // 1.14 - 1.14.4
                (393, 0x19), // 1.13 - 1.13.2
                (107, 0x18), // 1.9 - 1.12.2
            ],
            0x3F, // 1.7.2 - 1.8.9
        )
    }

    /// Returns Clientbound BundleDelimiter packet ID in Play state (1.19.4+ / protocol >= 762).
    /// Minecraft assigned packet ID 0x00 to bundle delimiter in 1.19.4+.
    pub fn clientbound_bundle_delimiter(protocol: i32) -> Option<i32> {
        if protocol >= 762 {
            Some(0x00)
        } else {
            None
        }
    }

    /// Returns Clientbound TitleText packet ID (1.17+ discrete, 1.8-1.16 legacy).
    pub fn clientbound_title_text(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x74), // 26.3
                (775, 0x72), // 26.1 - 26.2
                (773, 0x70), // 1.21.9 - 1.21.11
                (770, 0x6B), // 1.21.5 - 1.21.8
                (768, 0x6C), // 1.21.2 - 1.21.4
                (766, 0x65), // 1.20.5 - 1.21.1
                (765, 0x63), // 1.20.3 - 1.20.4
                (764, 0x61), // 1.20.2
                (762, 0x5F), // 1.19.4 - 1.20.1
                (761, 0x5B), // 1.19.3
                (760, 0x5D), // 1.19.1 - 1.19.2
                (757, 0x5A), // 1.18 - 1.19
                (755, 0x59), // 1.17 - 1.17.1
                (735, 0x4F), // 1.16 - 1.16.5 legacy Title packet
                (573, 0x50), // 1.15 - 1.15.2 legacy Title packet
                (477, 0x4F), // 1.14 - 1.14.4 legacy Title packet
                (393, 0x4B), // 1.13 - 1.13.2 legacy Title packet
                (338, 0x48), // 1.12.1 - 1.12.2 legacy Title packet
                (335, 0x47), // 1.12 legacy Title packet
                (47, 0x45),  // 1.8 - 1.11.2 legacy Title packet
            ],
        )
    }

    /// Returns Clientbound TitleSubtitle packet ID (1.17+).
    pub fn clientbound_title_subtitle(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x72), // 26.3
                (775, 0x70), // 26.1 - 26.2
                (773, 0x6E), // 1.21.9 - 1.21.11
                (770, 0x69), // 1.21.5 - 1.21.8
                (768, 0x6A), // 1.21.2 - 1.21.4
                (766, 0x63), // 1.20.5 - 1.21.1
                (765, 0x61), // 1.20.3 - 1.20.4
                (764, 0x5F), // 1.20.2
                (762, 0x5D), // 1.19.4 - 1.20.1
                (761, 0x59), // 1.19.3
                (760, 0x5B), // 1.19.1 - 1.19.2
                (757, 0x58), // 1.18 - 1.19
                (755, 0x57), // 1.17 - 1.17.1
            ],
        )
    }

    /// Returns Clientbound TitleTimes packet ID (1.17+).
    pub fn clientbound_title_times(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x75), // 26.3
                (775, 0x73), // 26.1 - 26.2
                (773, 0x71), // 1.21.9 - 1.21.11
                (770, 0x6C), // 1.21.5 - 1.21.8
                (768, 0x6D), // 1.21.2 - 1.21.4
                (766, 0x66), // 1.20.5 - 1.21.1
                (765, 0x64), // 1.20.3 - 1.20.4
                (764, 0x62), // 1.20.2
                (762, 0x60), // 1.19.4 - 1.20.1
                (761, 0x5C), // 1.19.3
                (760, 0x5E), // 1.19.1 - 1.19.2
                (757, 0x5B), // 1.18 - 1.19
                (755, 0x5A), // 1.17 - 1.17.1
            ],
        )
    }

    /// Returns Clientbound ActionBar text packet ID (1.17+).
    pub fn clientbound_actionbar(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x59), // 26.3
                (775, 0x57), // 26.1 - 26.2
                (773, 0x55), // 1.21.9 - 1.21.11
                (770, 0x50), // 1.21.5 - 1.21.8
                (768, 0x51), // 1.21.2 - 1.21.4
                (766, 0x4C), // 1.20.5 - 1.21.1
                (765, 0x4A), // 1.20.3 - 1.20.4
                (764, 0x48), // 1.20.2
                (762, 0x46), // 1.19.4 - 1.20.1
                (761, 0x42), // 1.19.3
                (760, 0x43), // 1.19.1 - 1.19.2
                (759, 0x40), // 1.19
                (755, 0x41), // 1.17 - 1.18.2
            ],
        )
    }

    /// Returns Clientbound ClearTitles packet ID (1.17+ discrete, 1.8-1.16 legacy).
    pub fn clientbound_title_clear(protocol: i32) -> Option<i32> {
        if protocol >= 755 {
            lookup_opt(
                protocol,
                &[
                    (770, 0x0E), // 1.21.5 - 26.3
                    (764, 0x0F), // 1.20.2 - 1.21.4
                    (762, 0x0E), // 1.19.4 - 1.20.1
                    (761, 0x0C), // 1.19.3
                    (759, 0x0D), // 1.19 - 1.19.2
                    (755, 0x10), // 1.17 - 1.18.2
                ],
            )
        } else {
            Self::clientbound_title_text(protocol) // 1.8 - 1.16.5 legacy Title packet
        }
    }
}
