use std::sync::Arc;

use mc_limbo::{
    ability_flags_for_gamemode, encode_player_info_update_gamemode, encode_upsert_self_player_info,
    ChunkPos, Dimension, GameMode, Location, ProfileProperty, VirtualBlock, VirtualWorld,
    WorldVersion,
};
use mc_protocol::{read_string, read_uuid, read_varint, PacketRegistry};

#[test]
fn sodium_3x3_neighbors_created_around_populated_chunks() {
    let mut world = VirtualWorld::new(
        Dimension::Overworld,
        Location::new(0.0, 64.0, 0.0, 0.0, 0.0),
    )
    .unwrap();
    world.set_block(100, 64, -100, VirtualBlock::STONE).unwrap();
    let center = ChunkPos::new(100i32.div_euclid(16), (-100i32).div_euclid(16));
    assert!(world.is_chunk_populated(center.x, center.z));
    // All 3x3 neighbor chunks exist, while non-populated neighbors remain populated == false.
    assert_eq!(world.chunk_count(), 9);
    for dx in -1..=1 {
        for dz in -1..=1 {
            let nx = center.x + dx;
            let nz = center.z + dz;
            if dx == 0 && dz == 0 {
                assert!(world.is_chunk_populated(nx, nz));
            } else {
                assert!(!world.is_chunk_populated(nx, nz));
            }
            assert!(world.snapshot_chunk(nx, nz).unwrap().is_some());
        }
    }
}

#[test]
fn prepared_chunk_cache_shares_arc_and_invalidates_only_mutated_chunk() {
    let mut world = VirtualWorld::void_world(
        Dimension::Overworld,
        Location::new(0.0, 64.0, 0.0, 0.0, 0.0),
    )
    .unwrap();
    world.set_block(0, 64, 0, VirtualBlock::STONE).unwrap();
    world.set_block(32, 64, 0, VirtualBlock::STONE).unwrap();

    let v777 = WorldVersion::from_protocol(777).unwrap();
    let rev_origin_1 = world.chunk_revision(0, 0);
    let rev_far_1 = world.chunk_revision(2, 0);

    let pkt_origin_a = world
        .prepared_chunk_packet(ChunkPos::new(0, 0), v777, Some(256), 6)
        .unwrap();
    let pkt_origin_b = world
        .prepared_chunk_packet(ChunkPos::new(0, 0), v777, Some(256), 6)
        .unwrap();
    let pkt_far_a = world
        .prepared_chunk_packet(ChunkPos::new(2, 0), v777, Some(256), 6)
        .unwrap();

    // Concurrent reads hit the exact same Arc<PreparedChunk> + pre-compressed wire frame.
    assert!(Arc::ptr_eq(&pkt_origin_a, &pkt_origin_b));
    assert!(pkt_origin_a.wire_frame.is_some());

    // Mutate only chunk (0, 0) -> only its revision bumps and cache entry rebuilds.
    world
        .set_block(
            1,
            65,
            1,
            VirtualBlock::from_blockstate_str("minecraft:glass"),
        )
        .unwrap();
    assert!(world.chunk_revision(0, 0) > rev_origin_1);
    assert_eq!(world.chunk_revision(2, 0), rev_far_1);

    let pkt_origin_c = world
        .prepared_chunk_packet(ChunkPos::new(0, 0), v777, Some(256), 6)
        .unwrap();
    let pkt_far_b = world
        .prepared_chunk_packet(ChunkPos::new(2, 0), v777, Some(256), 6)
        .unwrap();
    assert!(!Arc::ptr_eq(&pkt_origin_a, &pkt_origin_c));
    assert!(Arc::ptr_eq(&pkt_far_a, &pkt_far_b));

    let partial = world.partial_chunk_snapshot(0, 0, rev_origin_1).unwrap();
    assert!(!partial.is_empty());
    let expected_sec = ((65 - world.min_y()) >> 4) as usize;
    assert_eq!(partial.dirty_section_indices(), vec![expected_sec]);
}

#[test]
fn partial_chunk_snapshot_tracks_light_and_section_deltas() {
    let mut world = VirtualWorld::new(
        Dimension::Overworld,
        Location::new(0.0, 64.0, 0.0, 0.0, 0.0),
    )
    .unwrap();
    world.set_block(4, 64, 4, VirtualBlock::STONE).unwrap();
    let r1 = world.chunk_revision(0, 0);

    world.set_light(4, 65, 4, Some(12), Some(14)).unwrap();
    let r2 = world.chunk_revision(0, 0);
    assert!(r2 > r1);

    let delta = world.partial_chunk_snapshot(0, 0, r1).unwrap();
    assert!(delta.dirty_sections().is_empty());
    assert_eq!(delta.dirty_lights().len(), 1);
    let expected_light_idx = (((65 - world.min_y()) >> 4) + 1) as usize;
    assert_eq!(delta.dirty_lights()[0].0, expected_light_idx);
}

#[test]
fn upsert_self_player_info_and_abilities_across_versions() {
    let uuid = [0x11u8; 16];
    let props = [ProfileProperty {
        name: "textures".to_string(),
        value: "dGVzdA==".to_string(),
        signature: Some("c2ln".to_string()),
    }];

    // 1.20.4 (765) + 26.3 (777) -> PlayerInfoUpdate bitmask 0x0D
    for proto in [765, 777] {
        let ver = WorldVersion::from_protocol(proto).unwrap();
        let pkt = encode_upsert_self_player_info(
            uuid,
            "PlayerOne",
            &props,
            GameMode::Adventure,
            true,
            ver,
        );
        assert_eq!(
            pkt.id(),
            PacketRegistry::clientbound_player_info_update(proto)
        );
        let mut s = &pkt.payload()[..];
        assert_eq!(s[0], 0x0D);
        s = &s[1..];
        assert_eq!(read_varint(&mut s).unwrap(), 1);
        let got_uuid = read_uuid(&mut s).unwrap();
        assert_eq!(*got_uuid.as_bytes(), uuid);
        assert_eq!(read_string(&mut s, 16).unwrap(), "PlayerOne");
        assert_eq!(read_varint(&mut s).unwrap(), 1);
        assert_eq!(read_string(&mut s, 64).unwrap(), "textures");
        assert_eq!(read_string(&mut s, 256).unwrap(), "dGVzdA==");
        assert_eq!(s[0], 1);
        s = &s[1..];
        assert_eq!(read_string(&mut s, 256).unwrap(), "c2ln");
        assert_eq!(read_varint(&mut s).unwrap(), 2); // Adventure
        assert_eq!(s, &[1]); // listed = true

        let gm_pkt = encode_player_info_update_gamemode(uuid, GameMode::Creative, ver).unwrap();
        assert_eq!(
            gm_pkt.id(),
            PacketRegistry::clientbound_player_info_update(proto)
        );
        assert_eq!(gm_pkt.payload()[0], 0x04);
    }

    // 1.16.5 (754) -> LegacyPlayerListItem action 0
    let pkt_116 = encode_upsert_self_player_info(
        uuid,
        "LegacyUser",
        &props,
        GameMode::Survival,
        true,
        WorldVersion::from_protocol(754).unwrap(),
    );
    assert_eq!(pkt_116.id(), PacketRegistry::clientbound_player_remove(754));
    let mut s = &pkt_116.payload()[..];
    assert_eq!(read_varint(&mut s).unwrap(), 0);
    assert_eq!(read_varint(&mut s).unwrap(), 1);

    // 1.7.10 (5) -> 0x38
    let pkt_17 = encode_upsert_self_player_info(
        uuid,
        "OldUser",
        &[],
        GameMode::Adventure,
        true,
        WorldVersion::from_protocol(5).unwrap(),
    );
    assert_eq!(pkt_17.id(), 0x38);

    // disable_falling sets allow_flying | flying (0x06) and fly_speed == 0.0
    assert_eq!(
        ability_flags_for_gamemode(GameMode::Adventure, true),
        (0x06, 0.0, 0.1)
    );
    assert_eq!(
        ability_flags_for_gamemode(GameMode::Adventure, false),
        (0x00, 0.05, 0.1)
    );
}

#[test]
fn virtual_world_clone_shares_prepared_cache_and_selectively_invalidates() {
    let mut world = VirtualWorld::void_world(
        Dimension::Overworld,
        Location::new(0.0, 64.0, 0.0, 0.0, 0.0),
    )
    .unwrap();
    world.set_block(0, 64, 0, VirtualBlock::STONE).unwrap();
    world.set_block(32, 64, 0, VirtualBlock::STONE).unwrap();

    let v777 = WorldVersion::from_protocol(777).unwrap();
    let pkt_origin = world
        .prepared_chunk_packet(ChunkPos::new(0, 0), v777, Some(256), 6)
        .unwrap();
    let pkt_far = world
        .prepared_chunk_packet(ChunkPos::new(2, 0), v777, Some(256), 6)
        .unwrap();
    assert_eq!(world.cache_len(), 2);

    let mut cloned = world.clone();
    assert_eq!(cloned.cache_len(), 2);
    let cloned_origin_cached = cloned
        .prepared_chunk_packet(ChunkPos::new(0, 0), v777, Some(256), 6)
        .unwrap();
    assert!(Arc::ptr_eq(&pkt_origin, &cloned_origin_cached));

    // Mutating chunk (0, 0) on clone must invalidate only (0, 0), keeping (2, 0) cached.
    cloned
        .set_block(
            1,
            65,
            1,
            VirtualBlock::from_blockstate_str("minecraft:glass"),
        )
        .unwrap();
    let cloned_origin_after = cloned
        .prepared_chunk_packet(ChunkPos::new(0, 0), v777, Some(256), 6)
        .unwrap();
    let cloned_far_after = cloned
        .prepared_chunk_packet(ChunkPos::new(2, 0), v777, Some(256), 6)
        .unwrap();
    assert!(!Arc::ptr_eq(&pkt_origin, &cloned_origin_after));
    assert!(Arc::ptr_eq(&pkt_far, &cloned_far_after));
}
