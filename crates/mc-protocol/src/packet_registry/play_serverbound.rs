use super::{lookup_id, lookup_opt, PacketRegistry};

impl PacketRegistry {
    /// Returns the Serverbound ConfigurationAcknowledged packet ID in Play state (1.20.2+).
    pub fn serverbound_configuration_acknowledged(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (775, 0x10), // 26.1 - 26.3
                (771, 0x0F), // 1.21.6 - 1.21.11
                (768, 0x0E), // 1.21.2 - 1.21.5
                (766, 0x0C), // 1.20.5 - 1.21.1
                (764, 0x0B), // 1.20.2 - 1.20.4
            ],
        )
    }

    /// Returns the Serverbound CommandSuggestionsRequest (TabComplete) packet ID.
    pub fn serverbound_tab_complete_request(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (775, 0x0F), // 26.1 - 26.3
                (771, 0x0E), // 1.21.6+
                (768, 0x0D), // 1.21.2+
                (766, 0x0B), // 1.20.5 - 1.21.1
                (764, 0x0A), // 1.20.2 - 1.20.4
                (762, 0x09), // 1.19.4 - 1.20.1
                (761, 0x08), // 1.19.3
                (760, 0x09), // 1.19.1 - 1.19.2
                (759, 0x08), // 1.19
                (477, 0x06), // 1.14 - 1.18.2
                (393, 0x05), // 1.13 - 1.13.2
                (338, 0x01), // 1.12.1 - 1.12.2
                (335, 0x02), // 1.12
                (107, 0x01), // 1.9 - 1.11.2
            ],
            0x14, // 1.7.2 - 1.8.9
        )
    }

    /// Returns the Serverbound KeepAlive packet ID in Play state.
    pub fn serverbound_keepalive(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (775, 0x1C), // 26.1 - 26.3
                (771, 0x1B), // 1.21.6+
                (768, 0x1A), // 1.21.2+
                (766, 0x18), // 1.20.5 - 1.21.1
                (765, 0x15), // 1.20.3 - 1.20.4
                (764, 0x14), // 1.20.2
                (762, 0x12), // 1.19.4
                (761, 0x11), // 1.19.3
                (760, 0x12), // 1.19.1 - 1.19.2
                (759, 0x11), // 1.19
                (755, 0x0F), // 1.17 - 1.18.2
                (735, 0x10), // 1.16 - 1.16.5
                (477, 0x0F), // 1.14 - 1.15.2
                (393, 0x0E), // 1.13 - 1.13.2
                (338, 0x0B), // 1.12.1 - 1.12.2
                (335, 0x0C), // 1.12
                (107, 0x0B), // 1.9 - 1.11.2
            ],
            0x00, // 1.7.2 - 1.8.9
        )
    }

    /// Returns the Serverbound PluginMessage packet ID in Play state.
    pub fn serverbound_plugin_message(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (775, 0x16), // 26.1 - 26.3
                (771, 0x15), // 1.21.6 - 1.21.11
                (768, 0x14), // 1.21.2 - 1.21.5
                (766, 0x12), // 1.20.5 - 1.21.1
                (765, 0x10), // 1.20.3 - 1.20.4
                (764, 0x0F), // 1.20.2
                (762, 0x0D), // 1.19.4 - 1.20.1
                (761, 0x0C), // 1.19.3
                (760, 0x0D), // 1.19.1 - 1.19.2
                (759, 0x0C), // 1.19
                (755, 0x0A), // 1.17 - 1.18.2
                (477, 0x0B), // 1.14 - 1.16.5
                (393, 0x0A), // 1.13 - 1.13.2
                (338, 0x09), // 1.12.1 - 1.12.2
                (335, 0x0A), // 1.12
                (107, 0x09), // 1.9 - 1.11.2
            ],
            0x17, // 1.7.2 - 1.8.9
        )
    }

    /// Returns Serverbound UnsignedPlayerCommand packet ID in Play state (`1.20.5+` / protocol `>= 766`).
    pub fn serverbound_unsigned_player_command(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (775, 0x07), // 26.1 - 26.3
                (771, 0x06), // 1.21.6 - 1.21.11
                (768, 0x05), // 1.21.2 - 1.21.5
                (766, 0x04), // 1.20.5 - 1.21.1
            ],
        )
    }

    /// Encodes a plugin-rewritten serverbound command across all supported protocol versions (`4..=777`).
    /// Accepts `raw_command` with or without a leading `/`, normalizing for each protocol era.
    pub fn encode_serverbound_rewritten_command(
        protocol: i32,
        raw_command: &str,
    ) -> Option<crate::RawPacket> {
        use bytes::{BufMut, BytesMut};

        let without_slash = raw_command.trim().trim_start_matches('/');
        if without_slash.is_empty() {
            return None;
        }
        if protocol < 759 {
            let pkt_id = Self::serverbound_player_chat(protocol)?;
            let with_slash = format!("/{without_slash}");
            let mut out = BytesMut::with_capacity(with_slash.len() + 8);
            crate::write_string(&mut out, &with_slash);
            return Some(crate::RawPacket::new(pkt_id, out.freeze()));
        }
        if protocol == 759 {
            let mut out = BytesMut::with_capacity(without_slash.len() + 32);
            crate::write_string(&mut out, without_slash);
            out.put_i64(0);
            out.put_i64(0);
            crate::write_varint(&mut out, 0);
            out.put_u8(0);
            return Some(crate::RawPacket::new(0x03, out.freeze()));
        }
        if protocol == 760 {
            let mut out = BytesMut::with_capacity(without_slash.len() + 32);
            crate::write_string(&mut out, without_slash);
            out.put_i64(0);
            out.put_i64(0);
            crate::write_varint(&mut out, 0);
            out.put_u8(0);
            crate::write_varint(&mut out, 0);
            out.put_u8(0);
            return Some(crate::RawPacket::new(0x04, out.freeze()));
        }
        if protocol <= 765 {
            let mut out = BytesMut::with_capacity(without_slash.len() + 32);
            crate::write_string(&mut out, without_slash);
            out.put_i64(0);
            out.put_i64(0);
            crate::write_varint(&mut out, 0);
            crate::write_varint(&mut out, 0);
            out.put_slice(&[0u8; 3]);
            return Some(crate::RawPacket::new(0x04, out.freeze()));
        }
        let pkt_id = Self::serverbound_unsigned_player_command(protocol)?;
        let mut out = BytesMut::with_capacity(without_slash.len() + 8);
        crate::write_string(&mut out, without_slash);
        Some(crate::RawPacket::new(pkt_id, out.freeze()))
    }

    /// Determines if a serverbound packet ID corresponds to a player command packet across versions.
    pub fn is_serverbound_command_packet(packet_id: i32, protocol: i32) -> bool {
        if protocol >= 761 {
            // 1.19.3+: SessionPlayerCommand or UnsignedPlayerCommand
            let session_cmd_id = lookup_id(
                protocol,
                &[(775, 0x08), (771, 0x07), (768, 0x06), (766, 0x05)],
                0x04,
            );
            let unsigned_cmd_id =
                lookup_id(protocol, &[(775, 0x07), (771, 0x06), (768, 0x05)], 0x04);
            packet_id == session_cmd_id || packet_id == unsigned_cmd_id
        } else if protocol >= 759 {
            // 1.19 - 1.19.2: KeyedPlayerCommand
            let keyed_cmd_id = if protocol >= 760 { 0x04 } else { 0x03 };
            packet_id == keyed_cmd_id
        } else {
            // Pre-1.19 (1.7.2 - 1.18.2): LegacyChatPacket (commands and chat share same packet ID)
            let chat_id = lookup_id(
                protocol,
                &[(477, 0x03), (338, 0x02), (335, 0x03), (107, 0x02)],
                0x01,
            );
            packet_id == chat_id
        }
    }

    /// Returns Serverbound ChatAcknowledgement packet ID in Play state (1.19.1+ / protocol >= 760).
    pub fn serverbound_chat_acknowledgement(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (775, 0x06), // 26.1 - 26.3
                (771, 0x05), // 1.21.6 - 1.21.11
                (768, 0x04), // 1.21.2 - 1.21.5
                (760, 0x03), // 1.19.1 - 1.21.1
            ],
        )
    }

    /// Returns Serverbound ClientSettings (ClientInformation) packet ID in Play state (1.7.2 - 26.3).
    pub fn serverbound_client_settings(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (775, 0x0E), // 26.1 - 26.3
                (771, 0x0D), // 1.21.6 - 1.21.11
                (768, 0x0C), // 1.21.2 - 1.21.5
                (766, 0x0A), // 1.20.5 - 1.21.1
                (764, 0x09), // 1.20.2 - 1.20.4
                (762, 0x08), // 1.19.4 - 1.20.1
                (761, 0x07), // 1.19.3
                (760, 0x08), // 1.19.1 - 1.19.2
                (759, 0x07), // 1.19
                (477, 0x05), // 1.14 - 1.18.2
                (338, 0x04), // 1.12.1 - 1.13.2
                (335, 0x05), // 1.12
                (107, 0x04), // 1.9 - 1.11.2
            ],
            0x15, // 1.7.2 - 1.8.9
        )
    }

    pub(super) fn serverbound_play_cookie_response(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (775, 0x15), // 26.1 - 26.3
                (771, 0x14), // 1.21.6 - 1.21.11
                (768, 0x13), // 1.21.2 - 1.21.5
                (766, 0x11), // 1.20.5 - 1.21.1
            ],
        )
    }

    pub(super) fn serverbound_play_resource_pack_response(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (777, 0x32), // 26.3
                (775, 0x31), // 26.1 - 26.2
                (771, 0x30), // 1.21.6 - 1.21.11
                (769, 0x2F), // 1.21.4 - 1.21.5
                (768, 0x2D), // 1.21.2 - 1.21.3
                (766, 0x2B), // 1.20.5 - 1.20.6
                (765, 0x28), // 1.20.3 - 1.20.4
                (764, 0x27), // 1.20.2
                (760, 0x24), // 1.19.1 - 1.19.2
                (759, 0x23), // 1.19
                (751, 0x21), // 1.16.2 - 1.18.2
                (735, 0x20), // 1.16 - 1.16.1
                (477, 0x1F), // 1.14 - 1.15.2
                (393, 0x1D), // 1.13 - 1.13.2
                (335, 0x18), // 1.12 - 1.12.2
                (107, 0x16), // 1.9 - 1.11.2
                (47, 0x19),  // 1.8 - 1.8.9
            ],
        )
    }

    /// Serverbound ChatSessionUpdate (`PlayerSession`) Play packet ID (1.19.3+ / proto >= 761).
    pub fn serverbound_chat_session_update(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (775, 0x0A), // 26.1 - 26.3+
                (771, 0x09), // 1.21.6 - 1.21.11
                (768, 0x08), // 1.21.2 - 1.21.5
                (766, 0x07), // 1.20.5 - 1.21.1
                (762, 0x06), // 1.19.4 - 1.20.4
                (761, 0x20), // 1.19.3
            ],
        )
    }

    /// Serverbound PlayerChat Play packet ID across supported versions.
    pub fn serverbound_player_chat(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (775, 0x09), // 26.1 - 26.3+
                (771, 0x08), // 1.21.6 - 1.21.11
                (768, 0x07), // 1.21.2 - 1.21.5
                (766, 0x06), // 1.20.5 - 1.21.1
                (760, 0x05), // 1.19.1 - 1.20.4
                (759, 0x04), // 1.19
                (477, 0x03), // 1.14 - 1.18.2
                (338, 0x02), // 1.12.1 - 1.13.2
                (335, 0x03), // 1.12
                (107, 0x02), // 1.9 - 1.11.2
                (4, 0x01),   // 1.7.2 - 1.8.9
            ],
        )
    }

    /// Returns Serverbound PlayerLoaded packet ID in Play state (`1.21.4+` / protocol `>= 769`).
    pub fn serverbound_player_loaded(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (775, 0x2C), // 26.1 - 26.3
                (771, 0x2B), // 1.21.6 - 1.21.11
                (769, 0x2A), // 1.21.4 - 1.21.5
            ],
        )
    }

    /// Returns Serverbound Pong packet ID in Play state (`1.17+` / protocol `>= 755`).
    pub fn serverbound_play_pong(protocol: i32) -> Option<i32> {
        lookup_opt(
            protocol,
            &[
                (775, 0x2D), // 26.1 - 26.3
                (771, 0x2C), // 1.21.6 - 1.21.11
                (769, 0x2B), // 1.21.4 - 1.21.5
                (768, 0x29), // 1.21.2 - 1.21.3
                (766, 0x27), // 1.20.5 - 1.21.1
                (765, 0x24), // 1.20.3 - 1.20.4
                (764, 0x23), // 1.20.2
                (762, 0x20), // 1.19.4 - 1.20.1
                (761, 0x1F), // 1.19.3
                (760, 0x20), // 1.19.1 - 1.19.2
                (759, 0x1F), // 1.19
                (755, 0x1D), // 1.17 - 1.18.2
            ],
        )
    }

    /// Returns Serverbound AcceptTeleportation packet ID in Play state (1.9+).
    pub fn serverbound_accept_teleportation(protocol: i32) -> Option<i32> {
        if protocol >= 107 {
            Some(0x00)
        } else {
            None
        }
    }

    /// Returns Serverbound MovePlayerPosRot packet ID in Play state.
    pub fn serverbound_set_player_position_and_rotation(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (775, 0x1F), // 26.1 - 26.3
                (771, 0x1E), // 1.21.6 - 1.21.11
                (768, 0x1D), // 1.21.2 - 1.21.5
                (766, 0x1B), // 1.20.5 - 1.21.1
                (765, 0x18), // 1.20.3 - 1.20.4
                (764, 0x17), // 1.20.2
                (762, 0x15), // 1.19.4 - 1.20.1
                (761, 0x14), // 1.19.3
                (760, 0x15), // 1.19.1 - 1.19.2
                (759, 0x14), // 1.19
                (755, 0x12), // 1.17 - 1.18.2
                (735, 0x13), // 1.16 - 1.16.5
                (477, 0x12), // 1.14 - 1.15.2
                (393, 0x11), // 1.13 - 1.13.2
                (338, 0x0E), // 1.12.1 - 1.12.2
                (335, 0x0F), // 1.12
                (107, 0x0D), // 1.9 - 1.11.2
            ],
            0x06, // 1.7.2 - 1.8.9
        )
    }

    /// Returns Serverbound MovePlayerPos packet ID in Play state.
    pub fn serverbound_set_player_position(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (775, 0x1E), // 26.1 - 26.3
                (771, 0x1D), // 1.21.6 - 1.21.11
                (768, 0x1C), // 1.21.2 - 1.21.5
                (766, 0x1A), // 1.20.5 - 1.21.1
                (765, 0x17), // 1.20.3 - 1.20.4
                (764, 0x16), // 1.20.2
                (762, 0x14), // 1.19.4 - 1.20.1
                (761, 0x13), // 1.19.3
                (760, 0x14), // 1.19.1 - 1.19.2
                (759, 0x13), // 1.19
                (755, 0x11), // 1.17 - 1.18.2
                (735, 0x12), // 1.16 - 1.16.5
                (477, 0x11), // 1.14 - 1.15.2
                (393, 0x10), // 1.13 - 1.13.2
                (338, 0x0D), // 1.12.1 - 1.12.2
                (335, 0x0E), // 1.12
                (107, 0x0C), // 1.9 - 1.11.2
            ],
            0x04, // 1.7.2 - 1.8.9
        )
    }

    /// Returns Serverbound MovePlayerRot packet ID in Play state.
    pub fn serverbound_set_player_rotation(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (775, 0x20), // 26.1 - 26.3
                (771, 0x1F), // 1.21.6 - 1.21.11
                (768, 0x1E), // 1.21.2 - 1.21.5
                (766, 0x1C), // 1.20.5 - 1.21.1
                (765, 0x19), // 1.20.3 - 1.20.4
                (764, 0x18), // 1.20.2
                (762, 0x16), // 1.19.4 - 1.20.1
                (761, 0x15), // 1.19.3
                (760, 0x16), // 1.19.1 - 1.19.2
                (759, 0x15), // 1.19
                (755, 0x13), // 1.17 - 1.18.2
                (735, 0x14), // 1.16 - 1.16.5
                (477, 0x13), // 1.14 - 1.15.2
                (393, 0x12), // 1.13 - 1.13.2
                (338, 0x0F), // 1.12.1 - 1.12.2
                (335, 0x10), // 1.12
                (107, 0x0E), // 1.9 - 1.11.2
            ],
            0x05, // 1.7.2 - 1.8.9
        )
    }

    /// Returns Serverbound MovePlayerStatusOnly (OnGround) packet ID in Play state.
    pub fn serverbound_set_player_on_ground(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (775, 0x21), // 26.1 - 26.3
                (771, 0x20), // 1.21.6 - 1.21.11
                (768, 0x1F), // 1.21.2 - 1.21.5
                (766, 0x1D), // 1.20.5 - 1.21.1
                (765, 0x1A), // 1.20.3 - 1.20.4
                (764, 0x19), // 1.20.2
                (762, 0x17), // 1.19.4 - 1.20.1
                (761, 0x16), // 1.19.3
                (760, 0x17), // 1.19.1 - 1.19.2
                (759, 0x16), // 1.19
                (755, 0x14), // 1.17 - 1.18.2
                (735, 0x15), // 1.16 - 1.16.5
                (477, 0x14), // 1.14 - 1.15.2
                (393, 0x0F), // 1.13 - 1.13.2
                (338, 0x0C), // 1.12.1 - 1.12.2
                (335, 0x0D), // 1.12
                (107, 0x0F), // 1.9 - 1.11.2
            ],
            0x03, // 1.7.2 - 1.8.9
        )
    }

    /// Returns Serverbound ContainerClick (`ClickWindow`) packet ID in Play state (`4..=777`).
    pub fn serverbound_container_click(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (775, 0x12), // 26.1 - 26.3
                (771, 0x11), // 1.21.6 - 1.21.11
                (768, 0x10), // 1.21.2 - 1.21.5
                (766, 0x0E), // 1.20.5 - 1.21.1
                (764, 0x0D), // 1.20.2 - 1.20.4
                (762, 0x0B), // 1.19.4 - 1.20.1
                (761, 0x0A), // 1.19.3
                (760, 0x0B), // 1.19.1 - 1.19.2
                (759, 0x0A), // 1.19
                (755, 0x08), // 1.17 - 1.18.2
                (477, 0x09), // 1.14 - 1.16.5
                (393, 0x08), // 1.13 - 1.13.2
                (338, 0x07), // 1.12.1 - 1.12.2
                (335, 0x08), // 1.12
                (107, 0x07), // 1.9 - 1.11.2
            ],
            0x0E, // 1.7.2 - 1.8.9
        )
    }

    /// Returns Serverbound ContainerClose packet ID in Play state (`4..=777`).
    pub fn serverbound_container_close(protocol: i32) -> i32 {
        lookup_id(
            protocol,
            &[
                (775, 0x13), // 26.1 - 26.3
                (771, 0x12), // 1.21.6 - 1.21.11
                (768, 0x11), // 1.21.2 - 1.21.5
                (766, 0x0F), // 1.20.5 - 1.21.1
                (764, 0x0E), // 1.20.2 - 1.20.4
                (762, 0x0C), // 1.19.4 - 1.20.1
                (761, 0x0B), // 1.19.3
                (760, 0x0C), // 1.19.1 - 1.19.2
                (759, 0x0B), // 1.19
                (755, 0x09), // 1.17 - 1.18.2
                (477, 0x0A), // 1.14 - 1.16.5
                (393, 0x09), // 1.13 - 1.13.2
                (338, 0x08), // 1.12.1 - 1.12.2
                (335, 0x09), // 1.12
                (107, 0x08), // 1.9 - 1.11.2
            ],
            0x0D, // 1.7.2 - 1.8.9
        )
    }
}
