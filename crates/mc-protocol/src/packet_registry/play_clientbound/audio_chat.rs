use super::super::{lookup_opt, PacketRegistry};

impl PacketRegistry {
    /// Returns Clientbound ServerData packet ID in Play state (`1.19+` / protocol `>= 759`).
    pub fn clientbound_server_data(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x58), // 26.3
                (775, 0x56), // 26.1 - 26.2
                (773, 0x54), // 1.21.9 - 1.21.11
                (770, 0x4F), // 1.21.5 - 1.21.8
                (768, 0x50), // 1.21.2 - 1.21.4
                (766, 0x4B), // 1.20.5 - 1.21.1
                (765, 0x49), // 1.20.3 - 1.20.4
                (764, 0x47), // 1.20.2
                (762, 0x45), // 1.19.4 - 1.20.1
                (761, 0x41), // 1.19.3
                (760, 0x42), // 1.19.1 - 1.19.2
                (759, 0x3F), // 1.19
            ],
        )
    }

    /// Returns Clientbound SoundEntity packet ID in Play state (`1.14+` / protocol `>= 477`).
    pub fn clientbound_sound_entity(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x76), // 26.3
                (775, 0x74), // 26.1 - 26.2
                (773, 0x72), // 1.21.9 - 1.21.11
                (770, 0x6D), // 1.21.5 - 1.21.8
                (768, 0x6E), // 1.21.2 - 1.21.4
                (766, 0x67), // 1.20.5 - 1.21.1
                (765, 0x65), // 1.20.3 - 1.20.4
                (764, 0x63), // 1.20.2
                (762, 0x61), // 1.19.4 - 1.20.1
                (761, 0x5D), // 1.19.3
                (760, 0x5F), // 1.19.1 - 1.19.2
                (757, 0x5C), // 1.18 - 1.19
                (755, 0x5B), // 1.17 - 1.17.1
                (735, 0x50), // 1.16 - 1.16.5
                (573, 0x51), // 1.15 - 1.15.2
                (477, 0x50), // 1.14 - 1.14.4
            ],
        )
    }

    /// Returns Clientbound StopSound packet ID in Play state (`1.13+` / protocol `>= 393`).
    pub fn clientbound_stop_sound(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x79), // 26.3
                (775, 0x77), // 26.1 - 26.2
                (773, 0x75), // 1.21.9 - 1.21.11
                (770, 0x70), // 1.21.5 - 1.21.8
                (768, 0x71), // 1.21.2 - 1.21.4
                (766, 0x6A), // 1.20.5 - 1.21.1
                (765, 0x68), // 1.20.3 - 1.20.4
                (764, 0x66), // 1.20.2
                (762, 0x63), // 1.19.4 - 1.20.1
                (761, 0x5F), // 1.19.3
                (760, 0x61), // 1.19.1 - 1.19.2
                (757, 0x5E), // 1.18 - 1.19
                (755, 0x5D), // 1.17 - 1.17.1
                (735, 0x52), // 1.16 - 1.16.5
                (573, 0x53), // 1.15 - 1.15.2
                (477, 0x52), // 1.14 - 1.14.4
                (393, 0x4C), // 1.13 - 1.13.2
            ],
        )
    }

    /// Returns Clientbound PlayerChatCompletion (CustomChatCompletions) packet ID (`1.19.1+` / protocol `>= 760`).
    pub fn clientbound_player_chat_completion(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (770, 0x17), // 1.21.5 - 26.3
                (766, 0x18), // 1.20.5 - 1.21.4
                (764, 0x17), // 1.20.2 - 1.20.4
                (762, 0x16), // 1.19.4 - 1.20.1
                (761, 0x14), // 1.19.3
                (760, 0x15), // 1.19.1 - 1.19.2
            ],
        )
    }

    /// Returns Clientbound Ping packet ID in Play state (`1.17+` / protocol `>= 755`).
    pub fn clientbound_play_ping(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x3E), // 26.3
                (775, 0x3D), // 26.1 - 26.2
                (773, 0x3B), // 1.21.9 - 1.21.11
                (770, 0x36), // 1.21.5 - 1.21.8
                (768, 0x37), // 1.21.2 - 1.21.4
                (766, 0x35), // 1.20.5 - 1.21.1
                (764, 0x33), // 1.20.2 - 1.20.4
                (762, 0x32), // 1.19.4 - 1.20.1
                (761, 0x2E), // 1.19.3
                (760, 0x2F), // 1.19.1 - 1.19.2
                (759, 0x2D), // 1.19
                (755, 0x30), // 1.17 - 1.18.2
            ],
        )
    }

    /// Returns Clientbound DialogClear packet ID in Play state (`1.21.6+` / protocol `>= 771`).
    pub fn clientbound_play_dialog_clear(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x8E), // 26.3
                (775, 0x8B), // 26.1 - 26.2
                (773, 0x89), // 1.21.9 - 1.21.11
                (771, 0x84), // 1.21.6 - 1.21.8
            ],
        )
    }

    /// Returns Clientbound DialogShow packet ID in Play state (`1.21.6+` / protocol `>= 771`).
    pub fn clientbound_play_dialog_show(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x8F), // 26.3
                (775, 0x8C), // 26.1 - 26.2
                (773, 0x8A), // 1.21.9 - 1.21.11
                (771, 0x85), // 1.21.6 - 1.21.8
            ],
        )
    }
}
