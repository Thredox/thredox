use mc_protocol::{write_string, write_varint, PacketRegistry, RawPacket};

use crate::item::ProfileProperty;
use crate::types::{GameMode, WorldVersion};

/// Computes `PlayerAbilities` `(flags, fly_speed, walk_speed)` for a `GameMode` and falling policy.
/// When `disable_falling` is true, sets `ALLOW_FLYING | FLYING` (`0x06`) and locks `fly_speed` to `0.0`.
pub fn ability_flags_for_gamemode(game_mode: GameMode, disable_falling: bool) -> (u8, f32, f32) {
    let base_flags = match game_mode {
        GameMode::Creative => 0x0D,
        GameMode::Spectator => 0x07,
        GameMode::Survival | GameMode::Adventure => 0x00,
    };
    if disable_falling {
        (base_flags | 0x06, 0.0, 0.1)
    } else {
        (base_flags, 0.05, 0.1)
    }
}

/// Encodes the player's own tablist entry (`PlayerInfoUpdate` on `1.19.3+`, `LegacyPlayerListItem` on `1.8–1.19.2`, `0x38` on `1.7`).
pub fn encode_upsert_self_player_info(
    uuid: [u8; 16],
    username: &str,
    properties: &[ProfileProperty],
    game_mode: GameMode,
    listed: bool,
    version: WorldVersion,
) -> RawPacket {
    let p = version.protocol();
    let mut payload = Vec::with_capacity(128);
    let safe_name: String = username.chars().take(16).collect();

    if p >= 761 {
        // 1.19.3+: ADD_PLAYER (0x01) | UPDATE_GAME_MODE (0x04) | UPDATE_LISTED (0x08)
        payload.push(0x0D);
        write_varint(&mut payload, 1);
        payload.extend_from_slice(&uuid);
        write_string(&mut payload, &safe_name);
        write_properties(&mut payload, properties);
        write_varint(&mut payload, game_mode.wire_id(version));
        payload.push(u8::from(listed));
        return RawPacket::new(PacketRegistry::clientbound_player_info_update(p), payload);
    }

    if p >= 47 {
        // 1.8 - 1.19.2: Action 0 (ADD_PLAYER)
        write_varint(&mut payload, 0);
        write_varint(&mut payload, 1);
        payload.extend_from_slice(&uuid);
        write_string(&mut payload, &safe_name);
        write_properties(&mut payload, properties);
        write_varint(&mut payload, game_mode.wire_id(version));
        write_varint(&mut payload, 0); // latency
        payload.push(0); // has_display_name = false
        if p >= 759 {
            payload.push(0); // has_signature_data = false (1.19 - 1.19.2)
        }
        return RawPacket::new(PacketRegistry::clientbound_player_remove(p), payload);
    }

    // 1.7.2 - 1.7.10: PlayerListItem (0x38)
    write_string(&mut payload, &safe_name);
    payload.push(1); // online = true
    payload.extend_from_slice(&0i16.to_be_bytes());
    RawPacket::new(PacketRegistry::clientbound_player_remove(p), payload)
}

/// Encodes a live gamemode update in the player list (`1.8`–`26.3`; `None` on `1.7`).
pub fn encode_player_info_update_gamemode(
    uuid: [u8; 16],
    game_mode: GameMode,
    version: WorldVersion,
) -> Option<RawPacket> {
    let p = version.protocol();
    let mut payload = Vec::with_capacity(24);
    if p >= 761 {
        payload.push(0x04); // UPDATE_GAME_MODE
        write_varint(&mut payload, 1);
        payload.extend_from_slice(&uuid);
        write_varint(&mut payload, game_mode.wire_id(version));
        Some(RawPacket::new(
            PacketRegistry::clientbound_player_info_update(p),
            payload,
        ))
    } else if p >= 47 {
        write_varint(&mut payload, 1); // Action 1 = UPDATE_GAME_MODE
        write_varint(&mut payload, 1);
        payload.extend_from_slice(&uuid);
        write_varint(&mut payload, game_mode.wire_id(version));
        Some(RawPacket::new(
            PacketRegistry::clientbound_player_remove(p),
            payload,
        ))
    } else {
        None
    }
}

fn write_properties(buf: &mut Vec<u8>, properties: &[ProfileProperty]) {
    write_varint(buf, properties.len() as i32);
    for prop in properties {
        write_string(buf, &prop.name);
        write_string(buf, &prop.value);
        match &prop.signature {
            Some(sig) => {
                buf.push(1);
                write_string(buf, sig);
            }
            None => buf.push(0),
        }
    }
}
