use mc_limbo::{
    decode_inbound_packet, encode_block_update, encode_change_game_state,
    encode_default_spawn_position, encode_finish_configuration, encode_join_game,
    encode_known_packs, encode_play_keep_alive, encode_player_abilities,
    encode_registry_data_packets, encode_respawn, encode_set_experience,
    encode_start_waiting_for_chunks, encode_synchronize_player_position, encode_time_update,
    encode_update_tags, encode_update_view_position, encode_virtual_block_update, BlockPos,
    ChunkPos, Dimension, GameMode, JoinGameConfig, LimboInboundPacket, LimboResult, Location,
    VirtualBlock, VirtualWorld, WorldVersion,
};
use mc_protocol::{read_string, read_varint, write_string, write_varint, PacketRegistry};

#[test]
fn registry_and_join_game_packets_valid_across_versions() -> LimboResult<()> {
    let world = VirtualWorld::void_world(
        Dimension::Overworld,
        Location::new(0.5, 65.0, 0.5, 90.0, 0.0),
    )?;
    let cfg = JoinGameConfig {
        game_mode: GameMode::Adventure,
        ..JoinGameConfig::default()
    };

    for version in [
        WorldVersion::V1_7_6,
        WorldVersion::V1_8,
        WorldVersion::V1_12_2,
        WorldVersion::V1_16_5,
        WorldVersion::V1_18_2,
        WorldVersion::V1_20_2,
        WorldVersion::V1_20_3,
        WorldVersion::V1_20_5,
        WorldVersion::V1_21_4,
        WorldVersion::V1_21_5,
        WorldVersion::V1_21_11,
        WorldVersion::V26_1,
        WorldVersion::V26_2,
        WorldVersion::V26_3,
    ] {
        let p = version.protocol();
        let join = encode_join_game(&cfg, &world, version)?;
        assert_eq!(join.id(), PacketRegistry::clientbound_game_join(p));
        assert_eq!(&join.payload()[0..4], &cfg.entity_id.to_be_bytes());

        let respawn = encode_respawn(&cfg, &world, version, 0)?;
        assert_eq!(respawn.id(), PacketRegistry::clientbound_respawn(p));

        if version.has_configuration_state() {
            let regs = encode_registry_data_packets(&world, version)?;
            assert!(!regs.is_empty());
            if version.uses_per_registry_data() {
                assert!(encode_known_packs(&[], version).is_some());
                assert!(regs.len() >= 4);
                let mut cur: &[u8] = regs[0].payload().as_ref();
                let reg_name = read_string(&mut cur, 128)?;
                assert_eq!(reg_name, "minecraft:dimension_type");
            } else {
                assert_eq!(regs.len(), 1);
            }
            assert!(encode_update_tags(version, true).is_some());
            assert!(encode_finish_configuration(version).is_some());
        } else {
            assert!(encode_registry_data_packets(&world, version)?.is_empty());
            assert!(encode_finish_configuration(version).is_none());
        }

        if p >= 393 {
            assert!(encode_update_tags(version, false).is_some());
        }

        let spawn = encode_default_spawn_position(
            world.dimension(),
            BlockPos::new(0, 65, 0),
            90.0,
            0.0,
            version,
        );
        assert_eq!(
            spawn.id(),
            PacketRegistry::clientbound_default_spawn_position(p)
        );

        let wait_chunks = encode_start_waiting_for_chunks(version);
        assert_eq!(
            wait_chunks.id(),
            PacketRegistry::clientbound_change_game_state(p)
        );
        assert_eq!(wait_chunks.payload()[0], 13);

        let gs = encode_change_game_state(3, 2.0, version);
        assert_eq!(gs.payload()[0], 3);

        if p >= 477 {
            let vp = encode_update_view_position(ChunkPos::new(2, -5), version)
                .expect("view position present on 1.14+");
            assert_eq!(
                vp.id(),
                PacketRegistry::clientbound_update_view_position(p).expect("id")
            );
        }
    }

    Ok(())
}

#[test]
fn player_state_packets_match_version_layouts() -> LimboResult<()> {
    let loc = Location::new(12.5, 70.0, -8.25, 45.0, -10.0);

    // Pre-1.21.2 vs 1.21.2+ SynchronizePlayerPosition
    let pos_204 = encode_synchronize_player_position(loc, 9, true, false, WorldVersion::V1_20_3);
    assert_eq!(pos_204.payload().len(), 34); // 3*f64 + 2*f32 + 1 byte + VarInt(9)

    let pos_214 = encode_synchronize_player_position(loc, 9, true, false, WorldVersion::V1_21_4);
    assert_eq!(pos_214.payload().len(), 61); // VarInt(9) + 6*f64 + 2*f32 + i32 flags

    let mut c: &[u8] = pos_214.payload().as_ref();
    assert_eq!(read_varint(&mut c)?, 9);

    let abilities = encode_player_abilities(0x07, 0.05, 0.1, WorldVersion::V26_3);
    assert_eq!(abilities.payload().len(), 9);
    assert_eq!(abilities.payload()[0], 0x07);

    let exp_17 = encode_set_experience(0.5, 3, 120, WorldVersion::V1_7_6);
    assert_eq!(exp_17.payload().len(), 8); // f32 + i16 + i16
    let exp_26 = encode_set_experience(0.5, 3, 120, WorldVersion::V26_3);
    assert_eq!(exp_26.payload().len(), 6); // f32 + VarInt(3) + VarInt(120)

    let time_20 = encode_time_update(1000, 6000, false, WorldVersion::V1_20_3);
    assert_eq!(time_20.payload().len(), 16);
    let time_261 = encode_time_update(1000, 6000, false, WorldVersion::V26_1);
    assert_eq!(time_261.payload().len(), 19); // i64 + VarInt(1) + VarInt(0) + i64 + bool

    let ka_17 = encode_play_keep_alive(99, WorldVersion::V1_7_6);
    assert_eq!(ka_17.payload().len(), 4);
    let ka_263 = encode_play_keep_alive(99, WorldVersion::V26_3);
    assert_eq!(ka_263.payload().len(), 8);
    Ok(())
}

#[test]
fn inbound_decoder_handles_legacy_modern_and_26_3_packets() -> LimboResult<()> {
    // 1. AcceptTeleportation pre-26.3 vs 26.3+ (includes doubles + floats)
    let mut tp_20 = Vec::new();
    write_varint(&mut tp_20, 42);
    let dec_tp_20 = decode_inbound_packet(0x00, &tp_20, WorldVersion::V1_20_3)?;
    assert_eq!(
        dec_tp_20,
        LimboInboundPacket::AcceptTeleportation {
            teleport_id: 42,
            position: None,
        }
    );

    let mut tp_263 = Vec::new();
    write_varint(&mut tp_263, 77);
    tp_263.extend_from_slice(&1.5f64.to_be_bytes());
    tp_263.extend_from_slice(&65.0f64.to_be_bytes());
    tp_263.extend_from_slice(&(-3.5f64).to_be_bytes());
    tp_263.extend_from_slice(&90.0f32.to_be_bytes());
    tp_263.extend_from_slice(&0.0f32.to_be_bytes());
    let dec_tp_263 = decode_inbound_packet(0x00, &tp_263, WorldVersion::V26_3)?;
    assert_eq!(
        dec_tp_263,
        LimboInboundPacket::AcceptTeleportation {
            teleport_id: 77,
            position: Some(Location::new(1.5, 65.0, -3.5, 90.0, 0.0)),
        }
    );

    // 2. MovePositionAndRotation 1.7.10 (includes 8-byte stance) vs 26.3 (bitflags onGround|collideHoriz)
    let mut mv_17 = Vec::new();
    mv_17.extend_from_slice(&2.0f64.to_be_bytes());
    mv_17.extend_from_slice(&64.0f64.to_be_bytes()); // stance skipped on decode
    mv_17.extend_from_slice(&65.62f64.to_be_bytes());
    mv_17.extend_from_slice(&(-4.0f64).to_be_bytes());
    mv_17.extend_from_slice(&180.0f32.to_be_bytes());
    mv_17.extend_from_slice(&(-15.0f32).to_be_bytes());
    mv_17.push(1);
    let dec_mv_17 = decode_inbound_packet(
        PacketRegistry::serverbound_set_player_position_and_rotation(5),
        &mv_17,
        WorldVersion::V1_7_6,
    )?;
    assert_eq!(
        dec_mv_17,
        LimboInboundPacket::MovePositionAndRotation {
            x: 2.0,
            y: 65.62,
            z: -4.0,
            yaw: 180.0,
            pitch: -15.0,
            on_ground: true,
            collide_horizontally: false,
        }
    );

    let mut mv_263 = Vec::new();
    mv_263.extend_from_slice(&2.0f64.to_be_bytes());
    mv_263.extend_from_slice(&65.0f64.to_be_bytes());
    mv_263.extend_from_slice(&(-4.0f64).to_be_bytes());
    mv_263.extend_from_slice(&90.0f32.to_be_bytes());
    mv_263.extend_from_slice(&10.0f32.to_be_bytes());
    mv_263.push(0x03); // on_ground + collide_horizontally
    let dec_mv_263 = decode_inbound_packet(
        PacketRegistry::serverbound_set_player_position_and_rotation(777),
        &mv_263,
        WorldVersion::V26_3,
    )?;
    assert_eq!(
        dec_mv_263,
        LimboInboundPacket::MovePositionAndRotation {
            x: 2.0,
            y: 65.0,
            z: -4.0,
            yaw: 90.0,
            pitch: 10.0,
            on_ground: true,
            collide_horizontally: true,
        }
    );

    // 3. ClientInformation & Chat / Command
    let mut settings = Vec::new();
    write_string(&mut settings, "en_US");
    settings.push(8);
    let dec_set = decode_inbound_packet(
        PacketRegistry::serverbound_client_settings(777),
        &settings,
        WorldVersion::V26_3,
    )?;
    assert_eq!(
        dec_set,
        LimboInboundPacket::ClientInformation {
            locale: "en_US".to_string(),
            view_distance: 8,
        }
    );

    let mut legacy_cmd = Vec::new();
    write_string(&mut legacy_cmd, "/captcha abc");
    let dec_cmd = decode_inbound_packet(
        PacketRegistry::serverbound_player_chat(340).expect("1.12.2 chat id"),
        &legacy_cmd,
        WorldVersion::V1_12_2,
    )?;
    assert_eq!(
        dec_cmd,
        LimboInboundPacket::ChatCommand {
            command: "captcha abc".to_string(),
        }
    );
    Ok(())
}

#[test]
fn tags_and_registries_include_26_3_damage_types_and_archetypes() -> LimboResult<()> {
    let world = VirtualWorld::void_world(
        Dimension::Overworld,
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0),
    )?;
    let regs = encode_registry_data_packets(&world, WorldVersion::V26_3)?;
    let reg_names: Vec<String> = regs
        .iter()
        .filter_map(|pkt| {
            let mut cur: &[u8] = pkt.payload().as_ref();
            read_string(&mut cur, 128).ok()
        })
        .collect();
    assert!(reg_names.contains(&"minecraft:sulfur_cube_archetype".to_string()));
    assert!(reg_names.contains(&"minecraft:dialog".to_string()));
    assert!(reg_names.contains(&"minecraft:worldgen/block_state_provider".to_string()));

    let tags_pkt = encode_update_tags(WorldVersion::V26_3, true).expect("tags for 26.3");
    let mut cur: &[u8] = tags_pkt.payload().as_ref();
    let section_count = read_varint(&mut cur)?;
    assert_eq!(section_count, 15);
    let mut found_is_fire = false;
    let mut found_in_overworld = false;
    for _ in 0..section_count {
        let sec_name = read_string(&mut cur, 128)?;
        let tag_count = read_varint(&mut cur)?;
        for _ in 0..tag_count {
            let tag_name = read_string(&mut cur, 128)?;
            let id_count = read_varint(&mut cur)?;
            for _ in 0..id_count {
                let _ = read_varint(&mut cur)?;
            }
            if sec_name == "minecraft:damage_type" && tag_name == "minecraft:is_fire" {
                assert!(id_count > 0, "is_fire must map valid damage_type IDs");
                found_is_fire = true;
            }
            if sec_name == "minecraft:timeline" && tag_name == "minecraft:in_overworld" {
                found_in_overworld = true;
            }
        }
    }
    assert!(
        found_is_fire,
        "missing minecraft:damage_type/is_fire in 26.3 UpdateTags"
    );
    assert!(
        found_in_overworld,
        "missing minecraft:timeline/in_overworld in 26.3 UpdateTags"
    );
    Ok(())
}

#[test]
fn dimension_element_clamps_logical_height_for_pre_1_17() {
    use mc_limbo::packets::build_dimension_element;
    use mc_protocol::nbt::NbtTag;

    let legacy_el = build_dimension_element(&Dimension::Overworld, -64, 384, WorldVersion::V1_16_5);
    let get_int = |k: &str| {
        legacy_el.iter().find_map(|(name, v)| match v {
            NbtTag::Int(n) if name == k => Some(*n),
            _ => None,
        })
    };
    assert_eq!(get_int("min_y"), Some(0));
    assert_eq!(get_int("height"), Some(256));
    assert_eq!(get_int("logical_height"), Some(256));

    let modern_el = build_dimension_element(&Dimension::Overworld, -64, 384, WorldVersion::V26_3);
    let get_mod = |k: &str| {
        modern_el.iter().find_map(|(name, v)| match v {
            NbtTag::Int(n) if name == k => Some(*n),
            _ => None,
        })
    };
    assert_eq!(get_mod("min_y"), Some(-64));
    assert_eq!(get_mod("height"), Some(384));
    assert_eq!(get_mod("logical_height"), Some(384));
}

#[test]
fn block_entity_nbt_root_naming_matches_1_18_to_1_20_1_and_1_20_2_plus() -> LimboResult<()> {
    use mc_limbo::{encode_chunk_data, VirtualBlockEntity};
    use mc_protocol::nbt::NbtTag;

    let empty_chest = VirtualBlockEntity::new(1, 64, 1, "minecraft:chest", Vec::new());
    let populated_sign = VirtualBlockEntity::new(
        2,
        64,
        2,
        "minecraft:sign",
        vec![(
            "id".to_string(),
            NbtTag::String("minecraft:sign".to_string()),
        )],
    );

    let v1_20_1 = WorldVersion::from_protocol(763)?;
    let v1_20_4 = WorldVersion::from_protocol(765)?;

    for ver in [WorldVersion::V1_18_2, v1_20_1] {
        let mut entry = Vec::new();
        empty_chest.encode_chunk_entry(&mut entry, ver)?;
        assert!(
            entry.ends_with(&[0x0A, 0x00, 0x00, 0x00]),
            "version {:?} (< 764) empty BlockEntity must use named compound 0A 00 00 00, got {:02X?}",
            ver,
            entry
        );

        let mut sign_entry = Vec::new();
        populated_sign.encode_chunk_entry(&mut sign_entry, ver)?;
        let nbt_start = sign_entry
            .windows(4)
            .position(|w| w == [0x0A, 0x00, 0x00, 0x08])
            .expect("named compound header 0A 00 00 followed by TAG_String 08");
        assert!(nbt_start >= 4);
    }

    let mut modern_empty = Vec::new();
    empty_chest.encode_chunk_entry(&mut modern_empty, v1_20_4)?;
    assert!(
        modern_empty.ends_with(&[0x0A, 0x00]),
        "1.20.4 (765) empty BlockEntity must use anonymous compound 0A 00, got {:02X?}",
        modern_empty
    );
    assert!(
        !modern_empty.ends_with(&[0x0A, 0x00, 0x00, 0x00]),
        "1.20.4 must not emit empty compound root name bytes"
    );

    let mut modern_sign = Vec::new();
    populated_sign.encode_chunk_entry(&mut modern_sign, v1_20_4)?;
    assert!(
        modern_sign.windows(2).any(|w| w == [0x0A, 0x08]),
        "1.20.4 populated BlockEntity must use anonymous compound 0A followed by 08"
    );

    // Ensure ChunkDataWithLight packet carries matching BlockEntity wire suffix for 763 vs 765.
    let mut world = VirtualWorld::void_world(Dimension::Overworld, Location::default())?;
    world.set_block_entity(empty_chest)?;
    let snap = world
        .snapshot_chunk(0, 0)?
        .expect("chunk snapshot with block entity");
    let pkt_763 = encode_chunk_data(&snap, &world, v1_20_1)?;
    let pkt_765 = encode_chunk_data(&snap, &world, v1_20_4)?;
    assert!(pkt_763
        .payload()
        .windows(4)
        .any(|w| w == [0x0A, 0x00, 0x00, 0x00]));
    assert!(pkt_765.payload().windows(2).any(|w| w == [0x0A, 0x00]));
    Ok(())
}

#[test]
fn pre_1_18_overworld_heightmap_and_1_17_window_zero_64_shift() -> LimboResult<()> {
    use mc_limbo::packets::build_dimension_element;
    use mc_limbo::{encode_chunk_data, VirtualBlock};
    use mc_protocol::nbt::NbtTag;

    let mut world = VirtualWorld::void_world(Dimension::Overworld, Location::default())?;
    world.set_block(0, 64, 0, VirtualBlock::STONE)?;
    world.set_block(3, 64, 2, VirtualBlock::STONE)?;
    let snap = world.snapshot_chunk(0, 0)?.expect("chunk snapshot");
    let v1_17_1 = WorldVersion::from_protocol(756)?;

    for ver in [WorldVersion::V1_16_5, v1_17_1] {
        let (ws, mb) = snap.encode_heightmap_longs(ver)?;
        assert_eq!(
            ws[0] & 0x1FF,
            65,
            "{ver:?} col(0,0) must encode 65 (Y=64) without +64 shift"
        );
        assert_eq!(mb[0] & 0x1FF, 65, "{ver:?} motion col(0,0) must encode 65");
        // col = 3 + (2 << 4) = 35; in 9-bit aligned storage, 35 / 7 == word 5, offset 0
        assert_eq!(
            ws[5] & 0x1FF,
            65,
            "{ver:?} col(3,2) must encode 65 without +64 shift"
        );
        assert_eq!(mb[5] & 0x1FF, 65);
    }

    // 1.17.1 DimensionType aligns cleanly to the 16-section (0..256) safe window & ChunkData mask.
    let el_117 = build_dimension_element(&Dimension::Overworld, -64, 384, v1_17_1);
    let get_int = |k: &str| {
        el_117.iter().find_map(|(name, v)| match v {
            NbtTag::Int(n) if name == k => Some(*n),
            _ => None,
        })
    };
    assert_eq!(get_int("min_y"), Some(0));
    assert_eq!(get_int("height"), Some(256));
    assert_eq!(get_int("logical_height"), Some(256));

    let pkt_117 = encode_chunk_data(&snap, &world, v1_17_1)?;
    let mut cur: &[u8] = pkt_117.payload().as_ref();
    let _cx = i32::from_be_bytes([cur[0], cur[1], cur[2], cur[3]]);
    let _cz = i32::from_be_bytes([cur[4], cur[5], cur[6], cur[7]]);
    cur = &cur[8..];
    assert_eq!(read_varint(&mut cur)?, 1); // single 64-bit bitset long covering Y=0..256
    let mask = u64::from_be_bytes([
        cur[0], cur[1], cur[2], cur[3], cur[4], cur[5], cur[6], cur[7],
    ]);
    assert_eq!(mask, 1u64 << 4, "Y=64 lies in 0..256 section bit 4");

    // 1.18.2+ continues encoding heightmaps relative to min_y (-64 => 64 - (-64) + 1 = 129).
    let (ws_118, _) = snap.encode_heightmap_longs(WorldVersion::V1_18_2)?;
    assert_eq!(ws_118[0] & 0x1FF, 129);
    Ok(())
}

#[test]
fn custom_dimension_emits_bounds_across_legacy_and_modern_registries() -> LimboResult<()> {
    use mc_limbo::packets::build_legacy_registry_codec;
    use mc_limbo::{encode_chunk_data, VirtualBlock};
    use mc_protocol::nbt::parse_nbt_compound;

    let dim = Dimension::custom(7, "custom:tall_limbo", -128, 512, true, None)?;
    let mut world = VirtualWorld::void_world(dim, Location::new(0.5, 65.0, 0.5, 0.0, 0.0))?;
    world.set_block(0, 383, 0, VirtualBlock::STONE)?;
    let snap = world.snapshot_chunk(0, 0)?.expect("custom tall snap");

    // Verify 10-bit heightmap value 512 does not clamp on 512-block tall world.
    let (ws_tall, _) = snap.encode_heightmap_longs(WorldVersion::V26_3)?;
    assert_eq!(ws_tall[0] & 0x3FF, 512);
    let _tall_pkt = encode_chunk_data(&snap, &world, WorldVersion::V26_3)?;

    let cfg = JoinGameConfig::default();
    let v1_20_1 = WorldVersion::from_protocol(763)?;
    let v1_20_4 = WorldVersion::from_protocol(765)?;

    // Legacy 1.20.1 codec includes custom dimension with -128 and 512.
    let codec_763 = build_legacy_registry_codec(&world, v1_20_1);
    let encoded_codec = mc_protocol::nbt::encode_nbt_compound(&codec_763, false);
    let parsed_codec = parse_nbt_compound(&encoded_codec)?;
    let dim_list = parsed_codec["minecraft:dimension_type"]["value"]
        .as_array()
        .expect("dimension_type value list");
    let custom_legacy = dim_list
        .iter()
        .find(|entry| entry["name"] == "custom:tall_limbo")
        .expect("legacy codec must contain custom:tall_limbo");
    assert_eq!(custom_legacy["element"]["min_y"], -128);
    assert_eq!(custom_legacy["element"]["height"], 512);
    assert_eq!(custom_legacy["element"]["logical_height"], 512);
    assert_eq!(custom_legacy["element"]["effects"], "minecraft:overworld");

    let join_763 = encode_join_game(&cfg, &world, v1_20_1)?;
    assert!(join_763
        .payload()
        .windows(b"custom:tall_limbo".len())
        .any(|w| w == b"custom:tall_limbo"));

    // Modern 1.20.4 (765) sends a single anonymous RegistryData codec packet.
    let regs_765 = encode_registry_data_packets(&world, v1_20_4)?;
    assert_eq!(regs_765.len(), 1);
    let parsed_765 = parse_nbt_compound(regs_765[0].payload())?;
    let dim_list_765 = parsed_765["minecraft:dimension_type"]["value"]
        .as_array()
        .expect("765 dimension_type value list");
    let custom_765 = dim_list_765
        .iter()
        .find(|entry| entry["name"] == "custom:tall_limbo")
        .expect("765 RegistryData codec must contain custom:tall_limbo");
    assert_eq!(custom_765["element"]["min_y"], -128);
    assert_eq!(custom_765["element"]["height"], 512);
    assert_eq!(custom_765["element"]["logical_height"], 512);

    // 1.20.5+ (766) and 26.3 (777) emit per-registry RegistryData packets with custom at index 3.
    for ver in [WorldVersion::V1_20_5, WorldVersion::V26_3] {
        let regs = encode_registry_data_packets(&world, ver)?;
        let dim_pkt = regs
            .iter()
            .find(|pkt| {
                let mut cur: &[u8] = pkt.payload().as_ref();
                read_string(&mut cur, 128).ok().as_deref() == Some("minecraft:dimension_type")
            })
            .expect("minecraft:dimension_type registry packet");
        let mut cur: &[u8] = dim_pkt.payload().as_ref();
        let _reg_name = read_string(&mut cur, 128)?;
        let count = read_varint(&mut cur)?;
        assert_eq!(count, 4);
        let mut found_idx = None;
        for idx in 0..count {
            let entry_key = read_string(&mut cur, 128)?;
            assert_eq!(cur[0], 1);
            cur = &cur[1..];
            let entry_len_before = cur;
            mc_protocol::nbt::skip_anonymous_nbt(&mut cur)?;
            let nbt_bytes = &entry_len_before[..entry_len_before.len() - cur.len()];
            if entry_key == "custom:tall_limbo" {
                let parsed = parse_nbt_compound(nbt_bytes)?;
                assert_eq!(parsed["min_y"], -128);
                assert_eq!(parsed["height"], 512);
                assert_eq!(parsed["logical_height"], 512);
                found_idx = Some(idx);
            }
        }
        assert_eq!(found_idx, Some(3));
    }

    // 26.3 JoinGame references dimension_type registry index 3 for custom:tall_limbo.
    let join_263 = encode_join_game(&cfg, &world, WorldVersion::V26_3)?;
    let mut cur: &[u8] = join_263.payload().as_ref();
    cur = &cur[5..]; // entity_id + is_hardcore
    let level_count = read_varint(&mut cur)?;
    assert_eq!(level_count, 4);
    let mut levels = Vec::new();
    for _ in 0..level_count {
        levels.push(read_string(&mut cur, 128)?);
    }
    assert!(levels.contains(&"custom:tall_limbo".to_string()));
    let _max_players = read_varint(&mut cur)?;
    let _vd = read_varint(&mut cur)?;
    let _sd = read_varint(&mut cur)?;
    cur = &cur[3..]; // reduced_debug + respawn_screen + limited_crafting
    let dim_type_idx = read_varint(&mut cur)?;
    assert_eq!(dim_type_idx, 3);
    assert_eq!(read_string(&mut cur, 128)?, "custom:tall_limbo");
    Ok(())
}

#[test]
fn update_tags_infiniburn_uses_real_netherrack_and_unique_26_3_registries() -> LimboResult<()> {
    use mc_limbo::mapping::block_registry_id_for_version;
    use mc_protocol::nbt::parse_nbt_compound;
    use std::collections::HashSet;

    let v1_20_4 = WorldVersion::from_protocol(765)?;
    let netherrack_765 =
        block_registry_id_for_version("minecraft:netherrack", v1_20_4).expect("765 netherrack id");
    let netherrack_777 = block_registry_id_for_version("minecraft:netherrack", WorldVersion::V26_3)
        .expect("777 netherrack id");
    assert_eq!(netherrack_765, 255);
    assert_eq!(netherrack_777, 334);
    assert_ne!(netherrack_765, 87);
    assert_ne!(netherrack_777, 87);

    for (ver, expected_id) in [
        (v1_20_4, netherrack_765),
        (WorldVersion::V26_3, netherrack_777),
    ] {
        let pkt = encode_update_tags(ver, true).expect("update_tags");
        let mut cur: &[u8] = pkt.payload().as_ref();
        let sec_count = read_varint(&mut cur)?;
        let mut checked = 0;
        for _ in 0..sec_count {
            let sec_name = read_string(&mut cur, 128)?;
            let tag_count = read_varint(&mut cur)?;
            for _ in 0..tag_count {
                let tag_name = read_string(&mut cur, 128)?;
                let id_count = read_varint(&mut cur)?;
                let mut ids = Vec::with_capacity(id_count as usize);
                for _ in 0..id_count {
                    ids.push(read_varint(&mut cur)?);
                }
                if sec_name == "minecraft:block"
                    && matches!(
                        tag_name.as_str(),
                        "minecraft:infiniburn_overworld"
                            | "minecraft:infiniburn_nether"
                            | "minecraft:infiniburn_end"
                    )
                {
                    assert_eq!(
                        ids,
                        vec![expected_id],
                        "{ver:?} {tag_name} must encode netherrack block ID {expected_id}"
                    );
                    checked += 1;
                }
            }
        }
        assert_eq!(checked, 3);
    }

    let world = VirtualWorld::void_world(Dimension::Overworld, Location::default())?;
    let regs = encode_registry_data_packets(&world, WorldVersion::V26_3)?;
    for (reg_id, unique_field) in [
        ("minecraft:trim_material", "palette_id"),
        ("minecraft:jukebox_song", "sound_event"),
        ("minecraft:instrument", "sound_event"),
    ] {
        let pkt = regs
            .iter()
            .find(|p| {
                let mut cur: &[u8] = p.payload().as_ref();
                read_string(&mut cur, 128).ok().as_deref() == Some(reg_id)
            })
            .expect("missing 26.3 registry packet");
        let mut cur: &[u8] = pkt.payload().as_ref();
        let _ = read_string(&mut cur, 128)?;
        let count = read_varint(&mut cur)?;
        let mut seen_values = HashSet::new();
        let mut seen_translates = HashSet::new();
        for _ in 0..count {
            let _entry_key = read_string(&mut cur, 128)?;
            assert_eq!(cur[0], 1);
            cur = &cur[1..];
            let before = cur;
            mc_protocol::nbt::skip_anonymous_nbt(&mut cur)?;
            let parsed = parse_nbt_compound(&before[..before.len() - cur.len()])?;
            let field_val = parsed[unique_field]
                .as_str()
                .expect("unique field string")
                .to_string();
            let tr = parsed["description"]["translate"]
                .as_str()
                .expect("translate string")
                .to_string();
            assert!(seen_values.insert(field_val));
            assert!(seen_translates.insert(tr));
        }
        assert_eq!(seen_values.len(), count as usize);
        assert_eq!(seen_translates.len(), count as usize);
    }

    // Verify 26.3 (777) and 1.21.5 (770) complete animal variant registries and unique assets
    for ver in [WorldVersion::V1_21_5, WorldVersion::V26_3] {
        let ver_regs = encode_registry_data_packets(&world, ver)?;
        for (reg_id, expected_count, expected_keys) in [
            (
                "minecraft:chicken_variant",
                3,
                &["minecraft:temperate", "minecraft:warm", "minecraft:cold"][..],
            ),
            (
                "minecraft:cow_variant",
                3,
                &["minecraft:temperate", "minecraft:warm", "minecraft:cold"][..],
            ),
            (
                "minecraft:pig_variant",
                3,
                &["minecraft:temperate", "minecraft:warm", "minecraft:cold"][..],
            ),
            (
                "minecraft:frog_variant",
                3,
                &["minecraft:temperate", "minecraft:warm", "minecraft:cold"][..],
            ),
            (
                "minecraft:cat_variant",
                11,
                &[
                    "minecraft:tabby",
                    "minecraft:black",
                    "minecraft:red",
                    "minecraft:siamese",
                    "minecraft:british_shorthair",
                    "minecraft:calico",
                    "minecraft:persian",
                    "minecraft:ragdoll",
                    "minecraft:white",
                    "minecraft:jellie",
                    "minecraft:all_black",
                ][..],
            ),
            (
                "minecraft:wolf_variant",
                9,
                &[
                    "minecraft:pale",
                    "minecraft:spotted",
                    "minecraft:snowy",
                    "minecraft:black",
                    "minecraft:ashen",
                    "minecraft:rusty",
                    "minecraft:woods",
                    "minecraft:chestnut",
                    "minecraft:striped",
                ][..],
            ),
        ] {
            let pkt = ver_regs
                .iter()
                .find(|p| {
                    let mut cur: &[u8] = p.payload().as_ref();
                    read_string(&mut cur, 128).ok().as_deref() == Some(reg_id)
                })
                .unwrap_or_else(|| panic!("missing {reg_id} for {ver:?}"));
            let mut cur: &[u8] = pkt.payload().as_ref();
            let _ = read_string(&mut cur, 128)?;
            let count = read_varint(&mut cur)?;
            assert_eq!(count as usize, expected_count, "{reg_id} count for {ver:?}");
            let mut keys = Vec::new();
            let mut seen_assets = HashSet::new();
            for _ in 0..count {
                let entry_key = read_string(&mut cur, 128)?;
                keys.push(entry_key);
                assert_eq!(cur[0], 1);
                cur = &cur[1..];
                let before = cur;
                mc_protocol::nbt::skip_anonymous_nbt(&mut cur)?;
                let parsed = parse_nbt_compound(&before[..before.len() - cur.len()])?;
                if reg_id == "minecraft:wolf_variant" {
                    let wild = parsed["assets"]["wild"].as_str().expect("wild").to_string();
                    let tame = parsed["assets"]["tame"].as_str().expect("tame").to_string();
                    let angry = parsed["assets"]["angry"]
                        .as_str()
                        .expect("angry")
                        .to_string();
                    assert_ne!(wild, tame);
                    assert_ne!(wild, angry);
                    assert!(seen_assets.insert(wild));
                    if ver.uses_fluid_count_in_section() {
                        assert!(!parsed["baby_assets"].is_null());
                    }
                } else {
                    let asset_id = parsed["asset_id"]
                        .as_str()
                        .expect("asset_id string")
                        .to_string();
                    assert!(
                        asset_id.starts_with("minecraft:entity/"),
                        "unexpected asset_id {asset_id}"
                    );
                    assert!(seen_assets.insert(asset_id));
                }
            }
            for ek in expected_keys {
                assert!(keys.iter().any(|k| k == ek), "{reg_id} missing {ek}");
            }
            assert_eq!(seen_assets.len(), expected_count);
        }
    }

    Ok(())
}

#[test]
fn block_update_encodes_legacy_and_modern_wire_formats_across_versions() -> LimboResult<()> {
    let gold = VirtualBlock::from_blockstate_str("minecraft:gold_block");

    // Pre-1.8 (1.7.6, protocol 5): x:i32, y:u8, z:i32, block_id:VarInt, meta:u8
    let v5 = WorldVersion::V1_7_6;
    let raw_5 = encode_virtual_block_update(v5, 2, 65, -3, gold);
    assert_eq!(raw_5.id(), 0x23);
    let state_5 = gold.protocol_state_id(v5);
    let mut cur_5 = raw_5.payload().as_ref();
    assert_eq!(i32::from_be_bytes(cur_5[0..4].try_into().unwrap()), 2);
    assert_eq!(cur_5[4], 65);
    assert_eq!(i32::from_be_bytes(cur_5[5..9].try_into().unwrap()), -3);
    cur_5 = &cur_5[9..];
    assert_eq!(read_varint(&mut cur_5)?, (state_5 >> 4) as i32);
    assert_eq!(cur_5, &[(state_5 & 0x0F) as u8]);

    // 1.8.9..=1.13.2 use legacy Position bit layout (x|y|z); 1.14+ use modern (x|z|y)
    let legacy_packed = encode_block_update(WorldVersion::V1_13_2, 2, 65, -3, 9);
    let modern_packed = encode_block_update(WorldVersion::V1_14, 2, 65, -3, 9);
    assert_ne!(
        &legacy_packed.payload()[..8],
        &modern_packed.payload()[..8],
        "1.13.2 and 1.14 Position bit layouts must remain distinct"
    );

    for proto in [47, 404, 498, 765, 777] {
        let ver = WorldVersion::from_protocol(proto)?;
        let pkt = encode_virtual_block_update(ver, 2, 65, -3, gold);
        assert_eq!(pkt.id(), PacketRegistry::clientbound_block_update(proto));
        let packed = i64::from_be_bytes(pkt.payload()[0..8].try_into().unwrap());
        assert_eq!(packed, BlockPos::new(2, 65, -3).pack_i64(ver));
        let mut tail = &pkt.payload()[8..];
        assert_eq!(read_varint(&mut tail)?, gold.protocol_state_id(ver) as i32);
        assert!(tail.is_empty());
    }

    Ok(())
}
