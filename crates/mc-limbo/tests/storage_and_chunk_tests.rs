use mc_limbo::{
    encode_chunk_data, encode_chunk_unload, BitStorageAligned, BitStorageSpanning, BlockPos,
    BlockSection, BlockStorage17, BlockStoragePaletted, ChunkPos, Dimension, LimboResult, Location,
    NibbleArray3D, PalettedContainer, VirtualBlock, VirtualBlockEntity, VirtualWorld, WorldVersion,
};
use mc_protocol::nbt::NbtTag;
use mc_protocol::{read_varint, PacketRegistry};
use proptest::prelude::*;

#[test]
fn bit_storage_spanning_and_aligned_edge_widths_roundtrip() -> LimboResult<()> {
    for bits in [4usize, 5, 6, 8, 9, 13, 15] {
        let len = 4096usize;
        let max_val = (1u32 << bits) - 1;
        let mut spanning = BitStorageSpanning::new(bits, len)?;
        let mut aligned = BitStorageAligned::new(bits, len)?;

        for i in 0..len {
            let v = ((i as u32).wrapping_mul(2654435761u32) ^ (bits as u32 * 97)) & max_val;
            spanning.set(i, v)?;
            aligned.set(i, v)?;
        }

        for i in 0..len {
            let expected = ((i as u32).wrapping_mul(2654435761u32) ^ (bits as u32 * 97)) & max_val;
            assert_eq!(
                spanning.get(i)?,
                expected,
                "spanning mismatch at {i} ({bits}b)"
            );
            assert_eq!(
                aligned.get(i)?,
                expected,
                "aligned mismatch at {i} ({bits}b)"
            );
        }
    }
    Ok(())
}

proptest! {
    #[test]
    fn proptest_bit_storage_roundtrip(bits in 4usize..=15usize, writes in proptest::collection::vec((0usize..256usize, any::<u32>()), 1..64)) {
        let max_val = (1u32 << bits) - 1;
        let mut spanning = BitStorageSpanning::new(bits, 256).expect("valid size");
        let mut aligned = BitStorageAligned::new(bits, 256).expect("valid size");
        let mut model = vec![0u32; 256];

        for (idx, raw) in writes {
            let v = raw & max_val;
            spanning.set(idx, v).expect("valid write");
            aligned.set(idx, v).expect("valid write");
            model[idx] = v;
        }

        for (i, &expected) in model.iter().enumerate() {
            prop_assert_eq!(spanning.get(i).expect("valid read"), expected);
            prop_assert_eq!(aligned.get(i).expect("valid read"), expected);
        }
    }
}

#[test]
fn block_storage_palette_promotes_single_to_indirect_to_direct() -> LimboResult<()> {
    for version in [
        WorldVersion::V1_12_2,
        WorldVersion::V1_13_2,
        WorldVersion::V1_16_5,
        WorldVersion::V1_18_2,
        WorldVersion::V1_21_4,
        WorldVersion::V26_3,
    ] {
        let mut st = BlockStoragePaletted::new(version, 0);
        assert!(matches!(st.container(), PalettedContainer::SingleValue(0)));
        assert_eq!(st.non_air_count(), 0);

        st.set(0, 0, 0, 1)?;
        assert!(matches!(st.container(), PalettedContainer::Indirect { .. }));
        assert_eq!(st.non_air_count(), 1);

        // Fill with 256 distinct non-air IDs to force promotion 4 -> 5 -> 6 -> 7 -> 8 -> Direct.
        for i in 0..257u32 {
            let x = (i & 15) as usize;
            let z = ((i >> 4) & 15) as usize;
            let y = ((i >> 8) & 15) as usize;
            st.set(x, y, z, i + 1)?;
        }

        assert!(
            matches!(st.container(), PalettedContainer::Direct { .. }),
            "expected Direct promotion on proto {}",
            version.protocol()
        );
        assert_eq!(st.get(0, 0, 0)?, 1);
        assert_eq!(st.get(0, 1, 0)?, 257);

        let mut wire = Vec::new();
        st.write_wire(&mut wire)?;
        assert!(!wire.is_empty());
        if version.is_legacy_flattening() {
            assert_eq!(wire[0], 13);
            assert_eq!(wire[1], 0); // Pre-1.13 empty palette length prefix in Direct mode.
        } else if version.protocol() < 753 {
            assert_eq!(wire[0], 14);
        } else {
            assert_eq!(wire[0], 15);
        }
    }
    Ok(())
}

#[test]
fn block_storage_17_passes_and_nibble_light_roundtrip() -> LimboResult<()> {
    let mut b17 = BlockStorage17::new();
    b17.set(2, 3, 4, (5 << 4) | 2)?;
    b17.set(3, 3, 4, (1 << 4) | 7)?;
    assert_eq!(b17.non_air_count(), 2);

    let mut ids = Vec::new();
    let mut meta = Vec::new();
    b17.write_pass_1_7(&mut ids, 0)?;
    b17.write_pass_1_7(&mut meta, 1)?;
    assert_eq!(ids.len(), 4096);
    assert_eq!(meta.len(), 2048);

    let idx = (3 << 8) | (4 << 4) | 2;
    assert_eq!(ids[idx], 5);
    assert_eq!(meta[idx >> 1], 0x72);

    let mut light = NibbleArray3D::empty();
    assert_eq!(light.as_bytes().len(), 2048);
    light.set(5, 6, 7, 13)?;
    assert_eq!(light.get(5, 6, 7)?, 13);
    let bright = NibbleArray3D::full_bright();
    assert!(bright.as_bytes().iter().all(|&b| b == 0xFF));
    Ok(())
}

#[test]
fn chunk_data_and_unload_valid_wire_across_milestone_versions() -> LimboResult<()> {
    let mut world = VirtualWorld::void_world(
        Dimension::Overworld,
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0),
    )?;
    world.fill_region(
        BlockPos::new(0, 64, 0),
        BlockPos::new(15, 64, 15),
        &VirtualBlock::from_blockstate_str("minecraft:stone"),
    )?;
    world.set_block(
        2,
        65,
        2,
        VirtualBlock::from_blockstate_str("minecraft:oak_sign"),
    )?;
    world.set_block_entity(VirtualBlockEntity::new(
        2,
        65,
        2,
        "minecraft:sign",
        vec![(
            "Text1".to_string(),
            NbtTag::String("{\"text\":\"Limbo\"}".to_string()),
        )],
    ))?;
    world.set_biome(2, 65, 2, "minecraft:swamp")?;

    let snapshot = world
        .snapshot_chunk(0, 0)?
        .expect("chunk (0,0) should exist");
    let snap_clone = snapshot.clone();
    assert_eq!(snap_clone.pos(), ChunkPos::new(0, 0));
    assert_eq!(snapshot.block_entities().len(), 1);

    let versions = [
        WorldVersion::V1_7_6,
        WorldVersion::V1_8,
        WorldVersion::V1_12_2,
        WorldVersion::V1_16_5,
        WorldVersion::V1_18_2,
        WorldVersion::V1_20_3, // 765 (1.20.4)
        WorldVersion::V1_21_4, // 769
        WorldVersion::V26_1,   // 775
        WorldVersion::V26_3,   // 777
    ];

    for version in versions {
        let pkt = encode_chunk_data(&snapshot, &world, version)?;
        assert_eq!(
            pkt.id(),
            PacketRegistry::clientbound_chunk_data(version.protocol())
        );

        let data: &[u8] = pkt.payload().as_ref();
        assert!(data.len() > 24);
        assert_eq!(&data[0..4], &0i32.to_be_bytes());
        assert_eq!(&data[4..8], &0i32.to_be_bytes());

        if version.is_1_7() {
            // Check zlib header inside 1.7 chunk payload after 17-byte header
            // (x:4 + z:4 + groundUp:1 + primaryMask:2 + addMask:2 + compressedSize:4).
            assert_eq!(data[17], 0x78);
        } else if version.uses_26_3_layout() {
            let mut cursor = &data[8..];
            let hm_count = read_varint(&mut cursor)?;
            assert_eq!(hm_count, 2);
            for _ in 0..hm_count {
                let _hm_type = read_varint(&mut cursor)?;
                let long_cnt = read_varint(&mut cursor)? as usize;
                cursor = &cursor[long_cnt * 8..];
            }
            let sec_bytes = read_varint(&mut cursor)? as usize;
            cursor = &cursor[sec_bytes..];
            let be_count = read_varint(&mut cursor)?;
            assert_eq!(be_count, 1);
            // Skip single block entity: packed_xz(1) + y(2) + type_varint + anonymous NBT.
            cursor = &cursor[3..];
            let _be_type = read_varint(&mut cursor)?;
            assert_eq!(cursor[0], mc_protocol::nbt::TAG_COMPOUND);
            cursor = &cursor[1..];
            mc_protocol::nbt::skip_nbt_payload(&mut cursor, mc_protocol::nbt::TAG_COMPOUND)?;
            // 26.3 BitSet encoded as VarInt(byte_len) + LE bytes!
            let sky_bitset_bytes = read_varint(&mut cursor)? as usize;
            assert!(sky_bitset_bytes > 0 && sky_bitset_bytes <= 8);
            let mut pop = 0u32;
            for &b in &cursor[..sky_bitset_bytes] {
                pop += b.count_ones();
            }
            assert_eq!(pop as usize, snapshot.lights().len());
        }

        let unload = encode_chunk_unload(ChunkPos::new(-3, 7), version);
        assert_eq!(
            unload.id(),
            PacketRegistry::clientbound_chunk_unload(version.protocol())
        );
        if version.has_configuration_state() {
            assert_eq!(
                unload.payload().as_ref(),
                &ChunkPos::new(-3, 7).packed_i64().to_be_bytes()
            );
        }
    }

    let mut sec = BlockSection::new();
    sec.set_block(1, 2, 3, VirtualBlock::BARRIER)?;
    assert_eq!(sec.non_air_count(), 1);
    Ok(())
}

#[test]
fn void_chunk_emits_non_zero_pre_1_18_mask_and_set_health() -> LimboResult<()> {
    let world = VirtualWorld::void_world(
        Dimension::Overworld,
        Location::new(0.5, 65.0, 0.5, 0.0, 0.0),
    )?;
    let empty_chunk = mc_limbo::VirtualChunk::new(
        ChunkPos::new(1, 1),
        -64,
        384,
        mc_limbo::mapping::default_biome_for_dimension(&Dimension::Overworld),
        15,
    )?;
    let snapshot = empty_chunk.snapshot()?;
    assert_eq!(snapshot.legacy_section_mask(), 0);

    for version in [
        WorldVersion::V1_7_6,
        WorldVersion::V1_8,
        WorldVersion::V1_12_2,
        WorldVersion::V1_16_5,
        WorldVersion::V1_20_3,
        WorldVersion::V26_3,
    ] {
        let pkt = encode_chunk_data(&snapshot, &world, version)?;
        let data: &[u8] = pkt.payload().as_ref();
        assert!(data.len() > 16);
        if matches!(version, WorldVersion::V1_12_2 | WorldVersion::V1_16_5) {
            let mut cursor = &data[9..];
            if version == WorldVersion::V1_16_5 && version.protocol() < 751 {
                cursor = &cursor[1..];
            }
            let mask = read_varint(&mut cursor)?;
            assert_eq!(mask, 1, "void chunk mask must be non-zero for {version:?}");
        }
        let health = mc_limbo::encode_set_health(20.0, 20, 5.0, version);
        assert_eq!(
            health.id(),
            PacketRegistry::clientbound_set_health(version.protocol())
        );
    }
    Ok(())
}
