use mc_protocol::{write_varint, PacketRegistry, RawPacket};

use crate::mapping::VirtualBlock;
use crate::types::{BlockPos, Location, WorldVersion};

/// Encodes `Clientbound PlayerAbilities` (`flags`, `fly_speed`, `walk_speed`).
pub fn encode_player_abilities(
    flags: u8,
    fly_speed: f32,
    walk_speed: f32,
    version: WorldVersion,
) -> RawPacket {
    let mut payload = Vec::with_capacity(9);
    payload.push(flags);
    payload.extend_from_slice(&fly_speed.to_be_bytes());
    payload.extend_from_slice(&walk_speed.to_be_bytes());
    RawPacket::new(
        PacketRegistry::clientbound_player_abilities(version.protocol()),
        payload,
    )
}

/// Encodes `Clientbound SynchronizePlayerPosition` (`PositionRotation`) across `1.7.2`–`26.3`.
pub fn encode_synchronize_player_position(
    loc: Location,
    teleport_id: i32,
    on_ground: bool,
    dismount_vehicle: bool,
    version: WorldVersion,
) -> RawPacket {
    let mut payload = Vec::with_capacity(64);
    let p = version.protocol();

    if version.uses_1_21_2_movement() {
        write_varint(&mut payload, teleport_id);
        payload.extend_from_slice(&loc.x.to_be_bytes());
        payload.extend_from_slice(&loc.y.to_be_bytes());
        payload.extend_from_slice(&loc.z.to_be_bytes());
        payload.extend_from_slice(&0.0f64.to_be_bytes());
        payload.extend_from_slice(&0.0f64.to_be_bytes());
        payload.extend_from_slice(&0.0f64.to_be_bytes());
        payload.extend_from_slice(&loc.yaw.to_be_bytes());
        payload.extend_from_slice(&loc.pitch.to_be_bytes());
        payload.extend_from_slice(&0i32.to_be_bytes()); // absolute flags
    } else {
        payload.extend_from_slice(&loc.x.to_be_bytes());
        payload.extend_from_slice(&loc.y.to_be_bytes());
        payload.extend_from_slice(&loc.z.to_be_bytes());
        payload.extend_from_slice(&loc.yaw.to_be_bytes());
        payload.extend_from_slice(&loc.pitch.to_be_bytes());
        if version.is_1_7() {
            payload.push(u8::from(on_ground));
        } else {
            payload.push(0); // absolute flags byte
            if p >= 107 {
                write_varint(&mut payload, teleport_id);
            }
            if (755..=761).contains(&p) {
                payload.push(u8::from(dismount_vehicle));
            }
        }
    }

    RawPacket::new(
        PacketRegistry::clientbound_synchronize_player_position(p),
        payload,
    )
}

/// Encodes `Clientbound SetExperience` (`1.7.2`–`26.3`).
pub fn encode_set_experience(
    exp_bar: f32,
    level: i32,
    total_exp: i32,
    version: WorldVersion,
) -> RawPacket {
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(&exp_bar.to_be_bytes());
    if version.is_1_7() {
        payload.extend_from_slice(&(level as i16).to_be_bytes());
        payload.extend_from_slice(&(total_exp as i16).to_be_bytes());
    } else {
        write_varint(&mut payload, level);
        write_varint(&mut payload, total_exp);
    }
    RawPacket::new(
        PacketRegistry::clientbound_set_experience(version.protocol()),
        payload,
    )
}

/// Encodes `Clientbound SetHealth` (`1.7.2`–`26.3`).
pub fn encode_set_health(
    health: f32,
    food: i32,
    saturation: f32,
    version: WorldVersion,
) -> RawPacket {
    let mut payload = Vec::with_capacity(14);
    payload.extend_from_slice(&health.to_be_bytes());
    if version.is_1_7() {
        payload.extend_from_slice(&(food as i16).to_be_bytes());
    } else {
        write_varint(&mut payload, food);
    }
    payload.extend_from_slice(&saturation.to_be_bytes());
    RawPacket::new(
        PacketRegistry::clientbound_set_health(version.protocol()),
        payload,
    )
}

/// Encodes `Clientbound SetTime` (`TimeUpdate`) across `1.7.2`–`26.3` (including `26.1+` clock map).
pub fn encode_time_update(
    world_age: i64,
    time_of_day: i64,
    tick_day_time: bool,
    version: WorldVersion,
) -> RawPacket {
    let mut payload = Vec::with_capacity(28);
    payload.extend_from_slice(&world_age.to_be_bytes());
    if version.uses_fluid_count_in_section() {
        write_varint(&mut payload, 1);
        write_varint(&mut payload, 0);
        payload.extend_from_slice(&time_of_day.to_be_bytes());
        payload.push(u8::from(tick_day_time));
    } else {
        payload.extend_from_slice(&time_of_day.to_be_bytes());
        if version.uses_1_21_2_movement() {
            payload.push(u8::from(tick_day_time));
        }
    }
    RawPacket::new(
        PacketRegistry::clientbound_time_update(version.protocol()),
        payload,
    )
}

/// Encodes `Clientbound KeepAlive` for Play state (`1.7.2`–`26.3`).
pub fn encode_play_keep_alive(id: i64, version: WorldVersion) -> RawPacket {
    let mut payload = Vec::with_capacity(8);
    let p = version.protocol();
    if version.is_1_7() {
        payload.extend_from_slice(&(id as i32).to_be_bytes());
    } else if p < 340 {
        write_varint(&mut payload, id as i32);
    } else {
        payload.extend_from_slice(&id.to_be_bytes());
    }
    RawPacket::new(PacketRegistry::clientbound_keepalive(p), payload)
}

/// Encodes `Clientbound BlockUpdate` (`BlockChange`) across `1.7.2`–`26.3` (`4..=777`).
///
/// For `1.7.2–1.7.10` (`< 47`), `block_state_id` uses `(block_id << 4) | (meta & 0x0F)`.
pub fn encode_block_update(
    version: WorldVersion,
    x: i32,
    y: i32,
    z: i32,
    block_state_id: u32,
) -> RawPacket {
    let p = version.protocol();
    let mut payload = Vec::with_capacity(16);
    if version.is_1_7() {
        payload.extend_from_slice(&x.to_be_bytes());
        payload.push(y.clamp(0, u8::MAX as i32) as u8);
        payload.extend_from_slice(&z.to_be_bytes());
        write_varint(&mut payload, (block_state_id >> 4) as i32);
        payload.push((block_state_id & 0x0F) as u8);
    } else {
        let packed = BlockPos::new(x, y, z).pack_i64(version);
        payload.extend_from_slice(&packed.to_be_bytes());
        write_varint(&mut payload, block_state_id as i32);
    }
    RawPacket::new(PacketRegistry::clientbound_block_update(p), payload)
}

/// Encodes `Clientbound BlockUpdate` from a version-agnostic `VirtualBlock`.
pub fn encode_virtual_block_update(
    version: WorldVersion,
    x: i32,
    y: i32,
    z: i32,
    block: VirtualBlock,
) -> RawPacket {
    encode_block_update(version, x, y, z, block.protocol_state_id(version))
}
