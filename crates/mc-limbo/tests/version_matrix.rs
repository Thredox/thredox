use mc_limbo::mapping::block_entity_protocol_id_for_version;
use mc_limbo::{
    color_index_to_rgb, decode_inbound_packet, encode_change_game_state, encode_chunk_data,
    encode_chunk_unload, encode_default_spawn_position, encode_finish_configuration,
    encode_join_game, encode_known_packs, encode_player_abilities, encode_registry_data_packets,
    encode_respawn, encode_set_experience, encode_set_health, encode_set_slot_packet,
    encode_start_waiting_for_chunks, encode_synchronize_player_position, encode_time_update,
    encode_update_tags, encode_update_view_position, BlockPos, ChunkPos, Dimension, GameMode,
    ItemComponent, ItemStack, JoinGameConfig, LimboInboundPacket, LimboResult, Location, MapCanvas,
    VirtualBlock, VirtualBlockEntity, VirtualWorld, WorldVersion,
};
use mc_protocol::{write_string, write_varint, PacketRegistry};

const ALL_MILESTONES: [i32; 34] = [
    4, 5, 47, 107, 110, 210, 316, 340, 404, 498, 578, 736, 754, 756, 758, 759, 760, 761, 762, 763,
    764, 765, 766, 767, 768, 769, 770, 771, 772, 773, 774, 775, 776, 777,
];

#[test]
fn matrix_full_world_config_join_chunk_item_map_inbound() -> LimboResult<()> {
    let mut world = VirtualWorld::void_world(
        Dimension::Overworld,
        Location::new(0.5, 65.0, 0.5, 90.0, 0.0),
    )?;
    world.set_block(0, 64, 0, VirtualBlock::STONE)?;
    world.set_block(1, 64, 0, VirtualBlock::BARRIER)?;
    world.set_block(2, 64, 0, VirtualBlock::GLASS)?;
    world.set_block(
        3,
        64,
        0,
        VirtualBlock::from_blockstate_str("minecraft:chest"),
    )?;
    world.set_block_entity(VirtualBlockEntity::new(
        3,
        64,
        0,
        "minecraft:chest",
        Vec::new(),
    ))?;

    let snapshot = world
        .snapshot_chunk(0, 0)?
        .ok_or_else(|| mc_limbo::LimboError::InvalidPacket("missing chunk 0,0".to_string()))?;

    let cfg = JoinGameConfig::default();
    let stack = ItemStack::filled_map(7, Some("{\"text\":\"MapVerify\"}"))
        .with_component(ItemComponent::CustomName("{\"text\":\"Gate\"}".to_string()))
        .with_component(ItemComponent::Lore(vec!["{\"text\":\"Scan\"}".to_string()]))
        .with_component(ItemComponent::CustomModelData(12))
        .with_component(ItemComponent::DyedColor {
            rgb: 0x112233,
            show_in_tooltip: true,
        });

    let mut canvas = MapCanvas::filled_rgb(240, 240, 240);
    canvas.draw_text(8, 24, "MATRIX", 2, [20, 40, 180]);
    let _ = color_index_to_rgb(6);

    for p in ALL_MILESTONES {
        let ver = WorldVersion::from_protocol(p)?;

        // 1. Config phase packets (>= 764) + UpdateTags (>= 393 play, >= 764 config)
        if p >= 764 {
            let regs = encode_registry_data_packets(&world, ver)?;
            assert!(!regs.is_empty(), "RegistryData empty for {p}");
            assert!(
                regs.iter()
                    .all(|pkt| pkt.id() == PacketRegistry::clientbound_registry_data(p)),
                "RegistryData packet ID mismatch for {p}"
            );
            let has_dialog = regs
                .iter()
                .any(|pkt| String::from_utf8_lossy(pkt.payload()).contains("minecraft:dialog"));
            let has_timeline = regs
                .iter()
                .any(|pkt| String::from_utf8_lossy(pkt.payload()).contains("minecraft:timeline"));
            if p >= 771 {
                assert!(has_dialog, "minecraft:dialog missing for p={p}");
            }
            if p >= 774 {
                assert!(has_timeline, "minecraft:timeline missing for p={p}");
            }
            assert!(encode_finish_configuration(ver).is_some(), "p={p}");
            assert!(encode_update_tags(ver, true).is_some(), "config tags p={p}");
            if p >= 766 {
                assert!(encode_known_packs(&[], ver).is_some(), "known_packs p={p}");
            }
        } else {
            assert!(encode_registry_data_packets(&world, ver)?.is_empty());
            assert!(encode_finish_configuration(ver).is_none());
            assert!(encode_update_tags(ver, true).is_none());
        }
        if p >= 393 {
            assert!(encode_update_tags(ver, false).is_some(), "play tags p={p}");
        }

        // 2. JoinGame, Respawn, SpawnPosition, PosRot, Time, Abilities, Health, Exp, ViewPos
        let join = encode_join_game(&cfg, &world, ver)?;
        assert_eq!(join.id(), PacketRegistry::clientbound_game_join(p));
        let respawn = encode_respawn(&cfg, &world, ver, 0)?;
        assert_eq!(respawn.id(), PacketRegistry::clientbound_respawn(p));

        let spawn_pos = encode_default_spawn_position(
            &Dimension::Overworld,
            BlockPos::new(0, 65, 0),
            0.0,
            0.0,
            ver,
        );
        assert_eq!(
            spawn_pos.id(),
            PacketRegistry::clientbound_default_spawn_position(p)
        );
        let pos_rot =
            encode_synchronize_player_position(world.spawn_location(), 99, true, false, ver);
        assert_eq!(
            pos_rot.id(),
            PacketRegistry::clientbound_synchronize_player_position(p)
        );
        assert_eq!(
            encode_time_update(10, 6000, true, ver).id(),
            PacketRegistry::clientbound_time_update(p)
        );
        assert_eq!(
            encode_player_abilities(0x05, 0.05, 0.1, ver).id(),
            PacketRegistry::clientbound_player_abilities(p)
        );
        assert_eq!(
            encode_set_health(20.0, 20, 5.0, ver).id(),
            PacketRegistry::clientbound_set_health(p)
        );
        assert_eq!(
            encode_set_experience(0.5, 1, 10, ver).id(),
            PacketRegistry::clientbound_set_experience(p)
        );
        assert_eq!(
            encode_change_game_state(13, 0.0, ver).id(),
            PacketRegistry::clientbound_change_game_state(p)
        );
        if p >= 477 {
            assert!(encode_update_view_position(ChunkPos::new(0, 0), ver).is_some());
        }
        assert_eq!(
            encode_start_waiting_for_chunks(ver).id(),
            PacketRegistry::clientbound_change_game_state(p)
        );

        // 3. Chunk + Unload + SetSlot (with 1.7 gzip NBT check!) + MapData
        let chunk_pkt = encode_chunk_data(&snapshot, &world, ver)?;
        assert_eq!(chunk_pkt.id(), PacketRegistry::clientbound_chunk_data(p));
        assert!(!chunk_pkt.payload().is_empty());
        assert_eq!(
            encode_chunk_unload(ChunkPos::new(0, 0), ver).id(),
            PacketRegistry::clientbound_chunk_unload(p)
        );

        let slot_pkt = encode_set_slot_packet(ver, 0, 1, 36, Some(&stack))?;
        assert_eq!(slot_pkt.id(), PacketRegistry::clientbound_set_slot(p));
        if ver.is_1_7() {
            // [u8 window=0, i16 slot=36, i16 item=358, u8 count=1, i16 dmg=7, i16 gzip_len, 0x1f 0x8b ...]
            let raw = slot_pkt.payload();
            let gzip_len = i16::from_be_bytes([raw[8], raw[9]]);
            assert!(gzip_len > 2, "1.7 item NBT must be gzip-prefixed");
            assert_eq!(raw[10], 0x1F);
            assert_eq!(raw[11], 0x8B);
        }

        let map_pkts = canvas.encode_map_frame(1, 0, ver);
        assert!(!map_pkts.is_empty());

        // 4. Inbound KeepAlive + MovePos + ChatCommand
        let mut ka_payload = Vec::new();
        if ver.is_1_7() {
            ka_payload.extend_from_slice(&42i32.to_be_bytes());
        } else if p < 340 {
            write_varint(&mut ka_payload, 42);
        } else {
            ka_payload.extend_from_slice(&42i64.to_be_bytes());
        }
        let ka_dec =
            decode_inbound_packet(PacketRegistry::serverbound_keepalive(p), &ka_payload, ver)?;
        assert_eq!(ka_dec, LimboInboundPacket::KeepAlive { id: 42 });

        let mut mv = Vec::new();
        mv.extend_from_slice(&1.5f64.to_be_bytes());
        if ver.is_1_7() {
            mv.extend_from_slice(&64.0f64.to_be_bytes());
        }
        mv.extend_from_slice(&64.0f64.to_be_bytes());
        mv.extend_from_slice(&2.5f64.to_be_bytes());
        mv.push(1);
        let mv_dec =
            decode_inbound_packet(PacketRegistry::serverbound_set_player_position(p), &mv, ver)?;
        assert!(matches!(mv_dec, LimboInboundPacket::MovePosition { .. }));

        let cmd_id = PacketRegistry::serverbound_player_chat(p).expect("chat id");
        let mut chat = Vec::new();
        write_string(&mut chat, if p < 759 { "/leave" } else { "hello" });
        let chat_dec = decode_inbound_packet(cmd_id, &chat, ver)?;
        assert!(matches!(
            chat_dec,
            LimboInboundPacket::ChatCommand { .. } | LimboInboundPacket::ChatMessage { .. }
        ));
    }

    // 5. Block entity protocol ID version shifts (1.19 -> 26.3)
    assert_eq!(
        block_entity_protocol_id_for_version("minecraft:hanging_sign", WorldVersion::V1_19_3),
        Some(8)
    );
    assert_eq!(
        block_entity_protocol_id_for_version("minecraft:creaking_heart", WorldVersion::V1_21_2),
        Some(10)
    );
    assert_eq!(
        block_entity_protocol_id_for_version("minecraft:shelf", WorldVersion::V1_21_9),
        Some(40)
    );
    assert_eq!(
        block_entity_protocol_id_for_version("minecraft:bed", WorldVersion::V26_1),
        Some(25)
    );
    assert_eq!(
        block_entity_protocol_id_for_version("minecraft:bed", WorldVersion::V26_2),
        None
    );
    assert_eq!(
        block_entity_protocol_id_for_version("minecraft:potent_sulfur", WorldVersion::V26_3),
        Some(48)
    );
    assert_eq!(
        block_entity_protocol_id_for_version("minecraft:conduit", WorldVersion::V26_3),
        Some(25)
    );

    let _ = GameMode::Adventure;
    Ok(())
}
