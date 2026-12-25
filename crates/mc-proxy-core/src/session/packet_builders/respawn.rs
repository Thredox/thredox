use bytes::{BufMut, BytesMut};
use mc_protocol::{PacketRegistry, RawPacket};

/// Constructs a Clientbound Respawn packet from backend's JoinGame packet payload
/// to preserve authentic dimension codec and currentDimensionData NBT (1.7.2 - 26.3).
pub fn create_respawn_from_join_game(join_payload: &[u8], protocol_version: i32) -> RawPacket {
    let respawn_id = PacketRegistry::clientbound_respawn(protocol_version);

    if protocol_version >= 764 {
        if let Some(pkt) = parse_respawn_1_20_2_plus(join_payload, protocol_version, respawn_id) {
            return pkt;
        }
    } else if (759..=763).contains(&protocol_version) {
        if let Some(pkt) = parse_respawn_1_19(join_payload, protocol_version, respawn_id) {
            return pkt;
        }
    } else if (751..=758).contains(&protocol_version) {
        if let Some(pkt) = parse_respawn_1_16_2(join_payload, protocol_version, respawn_id) {
            return pkt;
        }
    } else if (735..=750).contains(&protocol_version) {
        if let Some(pkt) = parse_respawn_1_16(join_payload, respawn_id) {
            return pkt;
        }
    } else if protocol_version < 735 {
        if let Some(pkt) = parse_respawn_pre_1_16(join_payload, protocol_version, respawn_id) {
            return pkt;
        }
    }

    create_respawn_packet("minecraft:overworld", protocol_version)
}

fn skip_world_list(s: &mut &[u8]) -> Option<()> {
    let world_count = mc_protocol::read_varint(s).ok()?;
    if world_count < 0 || (world_count as usize) > s.len() {
        return None;
    }
    for _ in 0..world_count {
        mc_protocol::read_string(s, 32767).ok()?;
    }
    Some(())
}

fn parse_respawn_1_20_2_plus(
    join_payload: &[u8],
    protocol_version: i32,
    respawn_id: i32,
) -> Option<RawPacket> {
    let mut s = join_payload;
    if s.len() < 5 {
        return None;
    }
    let _entity_id = i32::from_be_bytes([s[0], s[1], s[2], s[3]]);
    let _hardcore = s[4];
    s = &s[5..];

    skip_world_list(&mut s)?;

    let _max_players = mc_protocol::read_varint(&mut s);
    let _view_dist = mc_protocol::read_varint(&mut s);
    let _sim_dist = mc_protocol::read_varint(&mut s);
    if !s.is_empty() {
        s = &s[1..];
    }
    if !s.is_empty() {
        s = &s[1..];
    }
    if !s.is_empty() {
        s = &s[1..];
    }

    let dim_id = if protocol_version >= 766 {
        mc_protocol::read_varint(&mut s).unwrap_or(0)
    } else {
        0
    };
    let dim_key = if protocol_version < 766 {
        mc_protocol::read_string(&mut s, 32767)
            .unwrap_or_else(|_| "minecraft:overworld".to_string())
    } else {
        String::new()
    };
    let level_name = mc_protocol::read_string(&mut s, 32767)
        .unwrap_or_else(|_| "minecraft:overworld".to_string());
    let hashed_seed = if s.len() >= 8 {
        let seed = i64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]);
        s = &s[8..];
        seed
    } else {
        0
    };

    let (gamemode_varint, prev_gamemode_varint, gamemode_byte, prev_gamemode_byte) =
        if protocol_version >= 777 {
            let gm = mc_protocol::read_varint(&mut s).unwrap_or(0);
            let prev_gm = mc_protocol::read_varint(&mut s).unwrap_or(0);
            (gm, prev_gm, 0u8, 0i8)
        } else if s.len() >= 2 {
            let gm = s[0];
            let prev_gm = s[1] as i8;
            s = &s[2..];
            (0, 0, gm, prev_gm)
        } else {
            (0, 0, 0, -1)
        };

    let is_debug = if !s.is_empty() {
        let b = s[0];
        s = &s[1..];
        b
    } else {
        0
    };
    let is_flat = if !s.is_empty() {
        let b = s[0];
        s = &s[1..];
        b
    } else {
        0
    };

    let death_loc = if !s.is_empty() && s[0] != 0 {
        s = &s[1..];
        let death_dim = mc_protocol::read_string(&mut s, 32767).ok();
        let death_pos = if s.len() >= 8 {
            let p = i64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]);
            s = &s[8..];
            Some(p)
        } else {
            None
        };
        death_dim.zip(death_pos)
    } else {
        if !s.is_empty() {
            s = &s[1..];
        }
        None
    };

    let portal_cooldown = mc_protocol::read_varint(&mut s).unwrap_or(0);
    let sea_level = if protocol_version >= 768 {
        mc_protocol::read_varint(&mut s).unwrap_or(63)
    } else {
        63
    };

    let mut buf = BytesMut::new();
    if protocol_version >= 766 {
        mc_protocol::write_varint(&mut buf, dim_id);
    } else {
        mc_protocol::write_string(&mut buf, &dim_key);
    }
    mc_protocol::write_string(&mut buf, &level_name);
    buf.put_i64(hashed_seed);
    if protocol_version >= 777 {
        mc_protocol::write_varint(&mut buf, gamemode_varint);
        mc_protocol::write_varint(&mut buf, prev_gamemode_varint);
    } else {
        buf.put_u8(gamemode_byte);
        buf.put_i8(prev_gamemode_byte);
    }
    buf.put_u8(is_debug);
    buf.put_u8(is_flat);
    if let Some((d_dim, d_pos)) = death_loc {
        buf.put_u8(1);
        mc_protocol::write_string(&mut buf, &d_dim);
        buf.put_i64(d_pos);
    } else {
        buf.put_u8(0);
    }
    mc_protocol::write_varint(&mut buf, portal_cooldown);
    if protocol_version >= 768 {
        mc_protocol::write_varint(&mut buf, sea_level);
    }
    buf.put_u8(0); // dataToKeep
    Some(RawPacket::new(respawn_id, buf.freeze()))
}

fn parse_respawn_1_19(
    join_payload: &[u8],
    protocol_version: i32,
    respawn_id: i32,
) -> Option<RawPacket> {
    let mut s = join_payload;
    if s.len() < 7 {
        return None;
    }
    let _entity_id = i32::from_be_bytes([s[0], s[1], s[2], s[3]]);
    let _hardcore = s[4];
    let gamemode = s[5];
    let prev_gamemode = s[6];
    s = &s[7..];

    skip_world_list(&mut s)?;

    mc_protocol::read_nbt_compound_bytes(&mut s, true).ok()?;
    let dim_type = mc_protocol::read_string(&mut s, 32767)
        .unwrap_or_else(|_| "minecraft:overworld".to_string());
    let dim_name = mc_protocol::read_string(&mut s, 32767)
        .unwrap_or_else(|_| "minecraft:overworld".to_string());
    let hashed_seed = if s.len() >= 8 {
        let seed = i64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]);
        s = &s[8..];
        seed
    } else {
        0
    };
    let _max_players = mc_protocol::read_varint(&mut s);
    let _view_dist = mc_protocol::read_varint(&mut s);
    let _sim_dist = mc_protocol::read_varint(&mut s);
    if !s.is_empty() {
        s = &s[1..];
    }
    if !s.is_empty() {
        s = &s[1..];
    }
    let is_debug = if !s.is_empty() {
        let b = s[0];
        s = &s[1..];
        b
    } else {
        0
    };
    let is_flat = if !s.is_empty() { s[0] } else { 0 };

    let mut buf = BytesMut::new();
    mc_protocol::write_string(&mut buf, &dim_type);
    mc_protocol::write_string(&mut buf, &dim_name);
    buf.put_i64(hashed_seed);
    buf.put_u8(gamemode);
    buf.put_u8(prev_gamemode);
    buf.put_u8(is_debug);
    buf.put_u8(is_flat);
    buf.put_u8(1); // copyMetadata = true
    buf.put_u8(0); // has_death_location = false
    if protocol_version >= 763 {
        mc_protocol::write_varint(&mut buf, 0); // portal_cooldown = 0
    }

    Some(RawPacket::new(respawn_id, buf.freeze()))
}

fn parse_respawn_1_16_2(
    join_payload: &[u8],
    protocol_version: i32,
    respawn_id: i32,
) -> Option<RawPacket> {
    let mut s = join_payload;
    if s.len() < 7 {
        return None;
    }
    let _entity_id = i32::from_be_bytes([s[0], s[1], s[2], s[3]]);
    let _hardcore = s[4];
    let gamemode = s[5];
    let prev_gamemode = s[6];
    s = &s[7..];

    skip_world_list(&mut s)?;

    mc_protocol::read_nbt_compound_bytes(&mut s, true).ok()?;
    let current_dim_tag = mc_protocol::read_nbt_compound_bytes(&mut s, true).ok()?;
    let dim_name = mc_protocol::read_string(&mut s, 32767)
        .unwrap_or_else(|_| "minecraft:overworld".to_string());
    let hashed_seed = if s.len() >= 8 {
        let seed = i64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]);
        s = &s[8..];
        seed
    } else {
        0
    };
    let _max_players = mc_protocol::read_varint(&mut s);
    let _view_dist = mc_protocol::read_varint(&mut s);
    if protocol_version >= 757 {
        let _sim_dist = mc_protocol::read_varint(&mut s);
    }
    if !s.is_empty() {
        s = &s[1..];
    }
    if !s.is_empty() {
        s = &s[1..];
    }
    let is_debug = if !s.is_empty() {
        let b = s[0];
        s = &s[1..];
        b
    } else {
        0
    };
    let is_flat = if !s.is_empty() { s[0] } else { 0 };

    let mut buf = BytesMut::new();
    buf.put_slice(&current_dim_tag);
    mc_protocol::write_string(&mut buf, &dim_name);
    buf.put_i64(hashed_seed);
    buf.put_u8(gamemode);
    buf.put_u8(prev_gamemode);
    buf.put_u8(is_debug);
    buf.put_u8(is_flat);
    buf.put_u8(1); // copyMetadata = true

    Some(RawPacket::new(respawn_id, buf.freeze()))
}

fn parse_respawn_1_16(join_payload: &[u8], respawn_id: i32) -> Option<RawPacket> {
    let mut s = join_payload;
    if s.len() < 6 {
        return None;
    }
    let _entity_id = i32::from_be_bytes([s[0], s[1], s[2], s[3]]);
    let gamemode_byte = s[4];
    let gamemode = gamemode_byte & !0x08;
    let prev_gamemode = s[5];
    s = &s[6..];

    skip_world_list(&mut s)?;

    mc_protocol::read_nbt_compound_bytes(&mut s, true).ok()?;
    let dim_key = mc_protocol::read_string(&mut s, 32767)
        .unwrap_or_else(|_| "minecraft:overworld".to_string());
    let level_name = mc_protocol::read_string(&mut s, 32767)
        .unwrap_or_else(|_| "minecraft:overworld".to_string());
    let hashed_seed = if s.len() >= 8 {
        i64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]])
    } else {
        0
    };

    let mut buf = BytesMut::new();
    mc_protocol::write_string(&mut buf, &dim_key);
    mc_protocol::write_string(&mut buf, &level_name);
    buf.put_i64(hashed_seed);
    buf.put_u8(gamemode);
    buf.put_u8(prev_gamemode);
    buf.put_u8(0); // isDebug = false
    buf.put_u8(0); // isFlat = false
    buf.put_u8(1); // copyMetadata = true

    Some(RawPacket::new(respawn_id, buf.freeze()))
}

fn parse_respawn_pre_1_16(
    join_payload: &[u8],
    protocol_version: i32,
    respawn_id: i32,
) -> Option<RawPacket> {
    if join_payload.len() < 6 {
        return None;
    }
    let mut s = join_payload;
    let _entity_id = i32::from_be_bytes([s[0], s[1], s[2], s[3]]);
    let gamemode = s[4];
    let dim = if protocol_version >= 108 {
        if s.len() >= 9 {
            let d = i32::from_be_bytes([s[5], s[6], s[7], s[8]]);
            s = &s[9..];
            d
        } else {
            0
        }
    } else {
        let d = s[5] as i8 as i32;
        s = &s[6..];
        d
    };
    let difficulty = if protocol_version <= 404 && !s.is_empty() {
        let d = s[0];
        s = &s[1..];
        d
    } else {
        0
    };
    let partial_seed = if protocol_version >= 573 && s.len() >= 8 {
        let seed = i64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]);
        s = &s[8..];
        seed
    } else {
        0
    };
    if !s.is_empty() {
        s = &s[1..];
    }
    let level_type = mc_protocol::read_string(&mut s, 16).unwrap_or_else(|_| "default".to_string());

    let mut buf = BytesMut::new();
    buf.put_i32(dim);
    if protocol_version <= 404 {
        buf.put_u8(difficulty);
    }
    if protocol_version >= 573 {
        buf.put_i64(partial_seed);
    }
    buf.put_u8(gamemode);
    mc_protocol::write_string(&mut buf, &level_type);
    Some(RawPacket::new(respawn_id, buf.freeze()))
}

/// Constructs a Clientbound Respawn packet tailored to protocol version so client reloads dimension & chunks cleanly.
pub fn create_respawn_packet(dimension: &str, protocol_version: i32) -> RawPacket {
    let respawn_id = PacketRegistry::clientbound_respawn(protocol_version);
    let mut buf = BytesMut::new();

    if protocol_version >= 777 {
        mc_protocol::write_varint(&mut buf, 0); // dimension = 0 (Registry ID)
        mc_protocol::write_string(&mut buf, dimension); // levelName
        buf.put_i64(0); // partialHashedSeed
        mc_protocol::write_varint(&mut buf, 0); // gamemode = 0 (Survival)
        mc_protocol::write_varint(&mut buf, 0); // previousGamemode = 0
        buf.put_u8(0); // isDebug = false
        buf.put_u8(0); // isFlat = false
        buf.put_u8(0); // has_death_location = false
        mc_protocol::write_varint(&mut buf, 0); // portalCooldown
        mc_protocol::write_varint(&mut buf, 63); // seaLevel = 63
        buf.put_u8(0); // dataToKeep = 0
    } else if protocol_version >= 768 {
        mc_protocol::write_varint(&mut buf, 0); // 0 = minecraft:overworld dimension type ID
        mc_protocol::write_string(&mut buf, dimension);
        buf.put_i64(0); // Hashed seed
        buf.put_u8(0); // Gamemode: Survival
        buf.put_i8(-1); // Previous Gamemode: None
        buf.put_u8(0); // Is Debug: false
        buf.put_u8(0); // Is Flat: false
        buf.put_u8(0); // Has death location: false
        mc_protocol::write_varint(&mut buf, 0); // Portal cooldown = 0
        mc_protocol::write_varint(&mut buf, 63); // Sea level = 63
        buf.put_u8(0); // Data to keep: 0
    } else if protocol_version >= 766 {
        mc_protocol::write_varint(&mut buf, 0); // Dimension Type ID
        mc_protocol::write_string(&mut buf, dimension);
        buf.put_i64(0);
        buf.put_u8(0);
        buf.put_i8(-1);
        buf.put_u8(0);
        buf.put_u8(0);
        buf.put_u8(0);
        mc_protocol::write_varint(&mut buf, 0);
        buf.put_u8(0);
    } else if protocol_version >= 764 {
        mc_protocol::write_string(&mut buf, dimension);
        mc_protocol::write_string(&mut buf, dimension);
        buf.put_i64(0);
        buf.put_u8(0);
        buf.put_i8(-1);
        buf.put_u8(0);
        buf.put_u8(0);
        buf.put_u8(0);
        mc_protocol::write_varint(&mut buf, 0);
        buf.put_u8(0);
    } else if protocol_version >= 759 {
        mc_protocol::write_string(&mut buf, dimension);
        mc_protocol::write_string(&mut buf, dimension);
        buf.put_i64(0);
        buf.put_u8(0);
        buf.put_u8(0);
        buf.put_u8(0);
        buf.put_u8(0);
        buf.put_u8(1);
        buf.put_u8(0);
        if protocol_version >= 763 {
            mc_protocol::write_varint(&mut buf, 0);
        }
    } else if protocol_version >= 751 {
        buf.put_u8(0x0A); // TAG_Compound
        buf.put_u16(0); // name length = 0
        buf.put_u8(0x00); // TAG_End
        mc_protocol::write_string(&mut buf, dimension);
        buf.put_i64(0);
        buf.put_u8(0);
        buf.put_u8(255); // previous gamemode = 255 (undefined)
        buf.put_u8(0);
        buf.put_u8(0);
        buf.put_u8(1); // copyMetadata = true
    } else if protocol_version >= 735 {
        mc_protocol::write_string(&mut buf, dimension);
        mc_protocol::write_string(&mut buf, dimension);
        buf.put_i64(0);
        buf.put_u8(0);
        buf.put_u8(0);
        buf.put_u8(0);
        buf.put_u8(0);
        buf.put_u8(1);
    } else if protocol_version >= 573 {
        buf.put_i32(0);
        buf.put_i64(0);
        buf.put_u8(0);
        mc_protocol::write_string(&mut buf, "default");
    } else if protocol_version >= 108 {
        buf.put_i32(0);
        if protocol_version <= 404 {
            buf.put_u8(0);
        }
        buf.put_u8(0);
        mc_protocol::write_string(&mut buf, "default");
    } else {
        buf.put_i32(0);
        buf.put_u8(0);
        buf.put_u8(0);
        mc_protocol::write_string(&mut buf, "default");
    }

    RawPacket::new(respawn_id, buf.freeze())
}
