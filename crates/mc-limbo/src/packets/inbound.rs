use mc_protocol::{read_string, read_varint, PacketRegistry};

use super::inbound_container::decode_container_click;
use crate::error::{LimboError, LimboResult};
use crate::types::{Location, WorldVersion};

/// Decoded version-independent serverbound Play packets handled by a Limbo session.
#[derive(Debug, Clone, PartialEq)]
pub enum LimboInboundPacket {
    AcceptTeleportation {
        teleport_id: i32,
        position: Option<Location>,
    },
    MovePositionAndRotation {
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
        collide_horizontally: bool,
    },
    MovePosition {
        x: f64,
        y: f64,
        z: f64,
        on_ground: bool,
        collide_horizontally: bool,
    },
    MoveRotation {
        yaw: f32,
        pitch: f32,
        on_ground: bool,
        collide_horizontally: bool,
    },
    MoveOnGround {
        on_ground: bool,
        collide_horizontally: bool,
    },
    KeepAlive {
        id: i64,
    },
    ChatMessage {
        message: String,
    },
    ChatCommand {
        command: String,
    },
    ClientInformation {
        locale: String,
        view_distance: i8,
    },
    ResourcePackResponse {
        pack_id: Option<[u8; 16]>,
        status: i32,
    },
    ContainerClick {
        window_id: i32,
        state_id: i32,
        slot: i16,
        button: i8,
        mode: i32,
    },
    ContainerClose {
        window_id: i32,
    },
    Unknown {
        packet_id: i32,
    },
}

/// Decodes a Play-state serverbound packet payload for `version`.
pub fn decode_inbound_packet(
    packet_id: i32,
    payload: &[u8],
    version: WorldVersion,
) -> LimboResult<LimboInboundPacket> {
    let p = version.protocol();
    let mut cursor = payload;

    if PacketRegistry::serverbound_accept_teleportation(p) == Some(packet_id) {
        let teleport_id = read_varint(&mut cursor)?;
        let position = if version.uses_26_3_layout() {
            let x = read_f64(&mut cursor)?;
            let y = read_f64(&mut cursor)?;
            let z = read_f64(&mut cursor)?;
            let yaw = read_f32(&mut cursor)?;
            let pitch = read_f32(&mut cursor)?;
            Some(Location::new(x, y, z, yaw, pitch))
        } else {
            None
        };
        return Ok(LimboInboundPacket::AcceptTeleportation {
            teleport_id,
            position,
        });
    }

    if packet_id == PacketRegistry::serverbound_set_player_position_and_rotation(p) {
        let x = read_f64(&mut cursor)?;
        if version.is_1_7() {
            let _stance = read_f64(&mut cursor)?;
        }
        let y = read_f64(&mut cursor)?;
        let z = read_f64(&mut cursor)?;
        let yaw = read_f32(&mut cursor)?;
        let pitch = read_f32(&mut cursor)?;
        let (on_ground, collide_horizontally) = read_ground_flags(&mut cursor, version)?;
        return Ok(LimboInboundPacket::MovePositionAndRotation {
            x,
            y,
            z,
            yaw,
            pitch,
            on_ground,
            collide_horizontally,
        });
    }

    if packet_id == PacketRegistry::serverbound_set_player_position(p) {
        let x = read_f64(&mut cursor)?;
        if version.is_1_7() {
            let _stance = read_f64(&mut cursor)?;
        }
        let y = read_f64(&mut cursor)?;
        let z = read_f64(&mut cursor)?;
        let (on_ground, collide_horizontally) = read_ground_flags(&mut cursor, version)?;
        return Ok(LimboInboundPacket::MovePosition {
            x,
            y,
            z,
            on_ground,
            collide_horizontally,
        });
    }

    if packet_id == PacketRegistry::serverbound_set_player_rotation(p) {
        let yaw = read_f32(&mut cursor)?;
        let pitch = read_f32(&mut cursor)?;
        let (on_ground, collide_horizontally) = read_ground_flags(&mut cursor, version)?;
        return Ok(LimboInboundPacket::MoveRotation {
            yaw,
            pitch,
            on_ground,
            collide_horizontally,
        });
    }

    if packet_id == PacketRegistry::serverbound_set_player_on_ground(p) {
        let (on_ground, collide_horizontally) = read_ground_flags(&mut cursor, version)?;
        return Ok(LimboInboundPacket::MoveOnGround {
            on_ground,
            collide_horizontally,
        });
    }

    if packet_id == PacketRegistry::serverbound_keepalive(p) {
        let id = if version.is_1_7() {
            i64::from(read_i32(&mut cursor)?)
        } else if p < 340 {
            i64::from(read_varint(&mut cursor)?)
        } else {
            read_i64(&mut cursor)?
        };
        return Ok(LimboInboundPacket::KeepAlive { id });
    }

    if packet_id == PacketRegistry::serverbound_client_settings(p) {
        let locale = read_string(&mut cursor, 32)?;
        let view_distance = read_u8(&mut cursor)? as i8;
        return Ok(LimboInboundPacket::ClientInformation {
            locale,
            view_distance,
        });
    }

    if p >= 759 && PacketRegistry::is_serverbound_command_packet(packet_id, p) {
        let command = read_string(&mut cursor, 32_767)?;
        return Ok(LimboInboundPacket::ChatCommand { command });
    }

    if PacketRegistry::serverbound_player_chat(p) == Some(packet_id) {
        let message = read_string(&mut cursor, 256)?;
        if p < 759 {
            if let Some(cmd) = message.strip_prefix('/') {
                return Ok(LimboInboundPacket::ChatCommand {
                    command: cmd.to_string(),
                });
            }
        }
        return Ok(LimboInboundPacket::ChatMessage { message });
    }

    if PacketRegistry::serverbound_resource_pack_response(p, false) == Some(packet_id) {
        let (pack_id, status) = if p >= 765 {
            let raw_id: [u8; 16] = take_bytes(&mut cursor, 16)?
                .try_into()
                .map_err(|_| LimboError::InvalidPacket("invalid pack uuid".to_string()))?;
            let status = read_varint(&mut cursor)?;
            (Some(raw_id), status)
        } else {
            if p <= 110 {
                let _hash = read_string(&mut cursor, 40)?;
            }
            let status = read_varint(&mut cursor)?;
            (None, status)
        };
        return Ok(LimboInboundPacket::ResourcePackResponse { pack_id, status });
    }

    if packet_id == PacketRegistry::serverbound_container_click(p) {
        let clicked = decode_container_click(&mut cursor, version)?;
        return Ok(LimboInboundPacket::ContainerClick {
            window_id: clicked.window_id,
            state_id: clicked.state_id,
            slot: clicked.slot,
            button: clicked.button,
            mode: clicked.mode,
        });
    }

    if packet_id == PacketRegistry::serverbound_container_close(p) {
        let window_id = if version.uses_1_21_2_movement() {
            read_varint(&mut cursor)?
        } else {
            i32::from(read_u8(&mut cursor)?)
        };
        return Ok(LimboInboundPacket::ContainerClose { window_id });
    }

    Ok(LimboInboundPacket::Unknown { packet_id })
}

fn read_ground_flags(cursor: &mut &[u8], version: WorldVersion) -> LimboResult<(bool, bool)> {
    let flags = read_u8(cursor)?;
    if version.uses_1_21_2_movement() {
        Ok(((flags & 1) != 0, (flags & 2) != 0))
    } else {
        Ok((flags != 0, false))
    }
}

fn read_u8(cursor: &mut &[u8]) -> LimboResult<u8> {
    let (&b, rest) = cursor
        .split_first()
        .ok_or_else(|| LimboError::InvalidPacket("unexpected EOF reading u8".to_string()))?;
    *cursor = rest;
    Ok(b)
}

fn read_i32(cursor: &mut &[u8]) -> LimboResult<i32> {
    let bytes: [u8; 4] = take_bytes(cursor, 4)?
        .try_into()
        .map_err(|_| LimboError::InvalidPacket("invalid i32 slice".to_string()))?;
    Ok(i32::from_be_bytes(bytes))
}

fn read_i64(cursor: &mut &[u8]) -> LimboResult<i64> {
    let bytes: [u8; 8] = take_bytes(cursor, 8)?
        .try_into()
        .map_err(|_| LimboError::InvalidPacket("invalid i64 slice".to_string()))?;
    Ok(i64::from_be_bytes(bytes))
}

fn read_f32(cursor: &mut &[u8]) -> LimboResult<f32> {
    let bytes: [u8; 4] = take_bytes(cursor, 4)?
        .try_into()
        .map_err(|_| LimboError::InvalidPacket("invalid f32 slice".to_string()))?;
    Ok(f32::from_be_bytes(bytes))
}

fn read_f64(cursor: &mut &[u8]) -> LimboResult<f64> {
    let bytes: [u8; 8] = take_bytes(cursor, 8)?
        .try_into()
        .map_err(|_| LimboError::InvalidPacket("invalid f64 slice".to_string()))?;
    Ok(f64::from_be_bytes(bytes))
}

fn take_bytes<'a>(cursor: &mut &'a [u8], len: usize) -> LimboResult<&'a [u8]> {
    if cursor.len() < len {
        return Err(LimboError::InvalidPacket(format!(
            "unexpected EOF reading {len} bytes (remaining {})",
            cursor.len()
        )));
    }
    let (head, rest) = cursor.split_at(len);
    *cursor = rest;
    Ok(head)
}
