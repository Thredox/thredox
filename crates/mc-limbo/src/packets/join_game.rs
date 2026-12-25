use mc_protocol::nbt::encode_nbt_compound;
use mc_protocol::{write_string, write_varint, PacketRegistry, RawPacket};

use crate::error::LimboResult;
use crate::packets::registry_data::{build_dimension_element, build_legacy_registry_codec};
use crate::packets::registry_legacy::dimension_registry_index;
use crate::types::{BlockPos, ChunkPos, Dimension, GameMode, WorldVersion};
use crate::world::VirtualWorld;

/// Parameters controlling Play-phase `JoinGame` / `Respawn` packets across `1.7.2`–`26.3`.
#[derive(Debug, Clone)]
pub struct JoinGameConfig {
    pub entity_id: i32,
    pub is_hardcore: bool,
    pub game_mode: GameMode,
    pub previous_game_mode: GameMode,
    pub max_players: i32,
    pub view_distance: i32,
    pub simulation_distance: i32,
    pub reduced_debug_info: bool,
    pub show_respawn_screen: bool,
    pub do_limited_crafting: bool,
    pub is_debug: bool,
    pub is_flat: bool,
    pub hashed_seed: i64,
    pub portal_cooldown: i32,
    pub sea_level: i32,
    pub online_mode: bool,
    pub enforces_secure_chat: bool,
    pub difficulty: u8,
}

impl Default for JoinGameConfig {
    fn default() -> Self {
        Self {
            entity_id: 1,
            is_hardcore: false,
            game_mode: GameMode::Adventure,
            previous_game_mode: GameMode::Adventure,
            max_players: 1,
            view_distance: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_respawn_screen: true,
            do_limited_crafting: false,
            is_debug: false,
            is_flat: true,
            hashed_seed: 0,
            portal_cooldown: 0,
            sea_level: 63,
            online_mode: true,
            enforces_secure_chat: false,
            difficulty: 0,
        }
    }
}

/// Encodes `Clientbound Login (JoinGame)` matching Minecraft `1.7.2`–`26.3` wire layouts.
pub fn encode_join_game(
    cfg: &JoinGameConfig,
    world: &VirtualWorld,
    version: WorldVersion,
) -> LimboResult<RawPacket> {
    let mut buf = Vec::with_capacity(512);
    let p = version.protocol();

    if p < 735 {
        encode_join_legacy(&mut buf, cfg, world.dimension(), version);
    } else if p < 764 {
        encode_join_1_16(&mut buf, cfg, world, version);
    } else {
        encode_join_1_20_2_up(&mut buf, cfg, world.dimension(), version);
    }

    Ok(RawPacket::new(
        PacketRegistry::clientbound_game_join(p),
        buf,
    ))
}

fn encode_join_legacy(
    buf: &mut Vec<u8>,
    cfg: &JoinGameConfig,
    dim: &Dimension,
    version: WorldVersion,
) {
    let p = version.protocol();
    buf.extend_from_slice(&cfg.entity_id.to_be_bytes());
    let gm = cfg.game_mode.wire_id(version) as u8;
    buf.push(if cfg.is_hardcore { gm | 0x08 } else { gm });

    if p >= 108 {
        buf.extend_from_slice(&dim.legacy_id().to_be_bytes());
    } else {
        buf.push(dim.legacy_id() as i8 as u8);
    }

    if p <= 404 {
        buf.push(cfg.difficulty);
    }
    if p >= 573 {
        buf.extend_from_slice(&cfg.hashed_seed.to_be_bytes());
    }
    buf.push((cfg.max_players & 0xFF) as u8);
    write_string(buf, if cfg.is_flat { "flat" } else { "default" });
    if p >= 477 {
        write_varint(buf, cfg.view_distance);
    }
    if !version.is_1_7() {
        buf.push(u8::from(cfg.reduced_debug_info));
    }
    if p >= 573 {
        buf.push(u8::from(cfg.show_respawn_screen));
    }
}

fn encode_join_1_16(
    buf: &mut Vec<u8>,
    cfg: &JoinGameConfig,
    world: &VirtualWorld,
    version: WorldVersion,
) {
    let p = version.protocol();
    let dim = world.dimension();
    buf.extend_from_slice(&cfg.entity_id.to_be_bytes());
    let gm = cfg.game_mode.wire_id(version) as u8;
    if p >= 751 {
        buf.push(u8::from(cfg.is_hardcore));
        buf.push(gm);
    } else {
        buf.push(if cfg.is_hardcore { gm | 0x08 } else { gm });
    }
    buf.push(cfg.previous_game_mode.wire_id(version) as u8);

    write_dimension_levels(buf, dim);

    let codec = build_legacy_registry_codec(world, version);
    buf.extend_from_slice(&encode_nbt_compound(&codec, true));

    if (751..759).contains(&p) {
        let cur_dim = build_dimension_element(dim, world.min_y(), world.height(), version);
        buf.extend_from_slice(&encode_nbt_compound(&cur_dim, true));
        write_string(buf, dim.key());
    } else {
        write_string(buf, dim.key());
        write_string(buf, dim.key());
    }

    buf.extend_from_slice(&cfg.hashed_seed.to_be_bytes());
    if p >= 751 {
        write_varint(buf, cfg.max_players);
    } else {
        buf.push((cfg.max_players & 0xFF) as u8);
    }
    write_varint(buf, cfg.view_distance);
    if p >= 757 {
        write_varint(buf, cfg.simulation_distance);
    }
    buf.push(u8::from(cfg.reduced_debug_info));
    buf.push(u8::from(cfg.show_respawn_screen));
    buf.push(u8::from(cfg.is_debug));
    buf.push(u8::from(cfg.is_flat));

    if p >= 759 {
        buf.push(0); // has_last_death_position = false
    }
    if p >= 763 {
        write_varint(buf, cfg.portal_cooldown);
    }
}

fn encode_join_1_20_2_up(
    buf: &mut Vec<u8>,
    cfg: &JoinGameConfig,
    dim: &Dimension,
    version: WorldVersion,
) {
    let p = version.protocol();
    buf.extend_from_slice(&cfg.entity_id.to_be_bytes());
    buf.push(u8::from(cfg.is_hardcore));

    write_dimension_levels(buf, dim);

    write_varint(buf, cfg.max_players);
    write_varint(buf, cfg.view_distance);
    write_varint(buf, cfg.simulation_distance);
    buf.push(u8::from(cfg.reduced_debug_info));
    buf.push(u8::from(cfg.show_respawn_screen));
    buf.push(u8::from(cfg.do_limited_crafting));

    if version.uses_per_registry_data() {
        write_varint(buf, dimension_registry_index(dim));
    } else {
        write_string(buf, dim.key());
    }
    write_string(buf, dim.key());
    buf.extend_from_slice(&cfg.hashed_seed.to_be_bytes());

    if version.uses_26_3_layout() {
        write_varint(buf, cfg.game_mode.wire_id(version));
        write_varint(buf, cfg.previous_game_mode.wire_id(version));
    } else {
        buf.push(cfg.game_mode.wire_id(version) as u8);
        buf.push(cfg.previous_game_mode.wire_id(version) as u8);
    }

    buf.push(u8::from(cfg.is_debug));
    buf.push(u8::from(cfg.is_flat));
    buf.push(0); // has_last_death_position = false
    write_varint(buf, cfg.portal_cooldown);

    if version.uses_1_21_2_movement() {
        write_varint(buf, cfg.sea_level);
    }
    if version.uses_26_2_join_fields() {
        buf.push(u8::from(cfg.online_mode));
    }
    if version.uses_per_registry_data() {
        buf.push(u8::from(cfg.enforces_secure_chat));
    }
    let _ = p;
}

/// Encodes `Clientbound Respawn` matching `1.7.2`–`26.3` wire layouts.
pub fn encode_respawn(
    cfg: &JoinGameConfig,
    world: &VirtualWorld,
    version: WorldVersion,
    data_to_keep: u8,
) -> LimboResult<RawPacket> {
    let mut buf = Vec::with_capacity(128);
    let p = version.protocol();
    let dim = world.dimension();

    if p >= 735 {
        if (751..759).contains(&p) {
            let cur_dim = build_dimension_element(dim, world.min_y(), world.height(), version);
            buf.extend_from_slice(&encode_nbt_compound(&cur_dim, true));
            write_string(buf_ref_mut(&mut buf), dim.key());
        } else {
            if version.uses_per_registry_data() {
                write_varint(&mut buf, dimension_registry_index(dim));
            } else {
                write_string(&mut buf, dim.key());
            }
            write_string(&mut buf, dim.key());
        }
    } else {
        buf.extend_from_slice(&dim.legacy_id().to_be_bytes());
    }

    if p <= 404 {
        buf.push(cfg.difficulty);
    }
    if p >= 573 {
        buf.extend_from_slice(&cfg.hashed_seed.to_be_bytes());
    }
    if version.uses_26_3_layout() {
        write_varint(&mut buf, cfg.game_mode.wire_id(version));
    } else {
        buf.push(cfg.game_mode.wire_id(version) as u8);
    }

    if p >= 735 {
        if version.uses_26_3_layout() {
            write_varint(&mut buf, cfg.previous_game_mode.wire_id(version));
        } else {
            buf.push(cfg.previous_game_mode.wire_id(version) as u8);
        }
        buf.push(u8::from(cfg.is_debug));
        buf.push(u8::from(cfg.is_flat));
        if p < 761 {
            buf.push(u8::from(data_to_keep != 0));
        } else if !version.has_configuration_state() {
            buf.push(data_to_keep);
        }
    } else {
        write_string(&mut buf, if cfg.is_flat { "flat" } else { "default" });
    }

    if p >= 759 {
        buf.push(0); // has_last_death_position = false
    }
    if p >= 763 {
        write_varint(&mut buf, cfg.portal_cooldown);
    }
    if version.uses_1_21_2_movement() {
        write_varint(&mut buf, cfg.sea_level);
    }
    if version.has_configuration_state() {
        buf.push(data_to_keep);
    }

    Ok(RawPacket::new(PacketRegistry::clientbound_respawn(p), buf))
}

#[inline]
fn buf_ref_mut(buf: &mut Vec<u8>) -> &mut Vec<u8> {
    buf
}

/// Encodes `Clientbound GameEvent` (`ChangeGameState`, e.g. reason `13` = start waiting for chunks).
pub fn encode_change_game_state(reason: u8, value: f32, version: WorldVersion) -> RawPacket {
    let mut payload = Vec::with_capacity(5);
    payload.push(reason);
    payload.extend_from_slice(&value.to_be_bytes());
    RawPacket::new(
        PacketRegistry::clientbound_change_game_state(version.protocol()),
        payload,
    )
}

/// Encodes `ChangeGameState(13, 0.0)` (`Start waiting for level chunks`, `1.20.3+`).
pub fn encode_start_waiting_for_chunks(version: WorldVersion) -> RawPacket {
    encode_change_game_state(13, 0.0, version)
}

/// Encodes `Clientbound SetDefaultSpawnPosition` for `1.7.2`–`26.3`.
pub fn encode_default_spawn_position(
    dimension: &Dimension,
    pos: BlockPos,
    yaw: f32,
    pitch: f32,
    version: WorldVersion,
) -> RawPacket {
    let mut payload = Vec::with_capacity(32);
    let p = version.protocol();
    if p >= 773 {
        write_string(&mut payload, dimension.key());
        payload.extend_from_slice(&pos.pack_i64(version).to_be_bytes());
        payload.extend_from_slice(&yaw.to_be_bytes());
        payload.extend_from_slice(&pitch.to_be_bytes());
    } else if version.is_1_7() {
        payload.extend_from_slice(&pos.x.to_be_bytes());
        payload.extend_from_slice(&pos.y.to_be_bytes());
        payload.extend_from_slice(&pos.z.to_be_bytes());
    } else {
        payload.extend_from_slice(&pos.pack_i64(version).to_be_bytes());
        if p >= 755 {
            payload.extend_from_slice(&yaw.to_be_bytes());
        }
    }
    RawPacket::new(
        PacketRegistry::clientbound_default_spawn_position(p),
        payload,
    )
}

/// Encodes `Clientbound SetChunkCacheCenter` (`UpdateViewPosition`, `1.14+`).
pub fn encode_update_view_position(pos: ChunkPos, version: WorldVersion) -> Option<RawPacket> {
    let packet_id = PacketRegistry::clientbound_update_view_position(version.protocol())?;
    let mut payload = Vec::with_capacity(10);
    write_varint(&mut payload, pos.x);
    write_varint(&mut payload, pos.z);
    Some(RawPacket::new(packet_id, payload))
}

fn write_dimension_levels(buf: &mut Vec<u8>, dim: &Dimension) {
    let custom_key = dim.key();
    let has_custom = !matches!(
        custom_key,
        "minecraft:overworld" | "minecraft:the_nether" | "minecraft:the_end"
    );
    write_varint(buf, if has_custom { 4 } else { 3 });
    write_string(buf, "minecraft:overworld");
    write_string(buf, "minecraft:the_nether");
    write_string(buf, "minecraft:the_end");
    if has_custom {
        write_string(buf, custom_key);
    }
}
