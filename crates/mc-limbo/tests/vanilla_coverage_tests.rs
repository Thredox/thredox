use std::io::Write;
use std::time::Instant;

use flate2::write::GzEncoder;
use flate2::Compression;
use mc_limbo::mapping::{all_blocks, all_items, entity_protocol_id, find_block};
use mc_limbo::{
    encode_chunk_data, encode_set_slot_packet, load_world_file, BannerPatternLayer, BlockPos,
    Dimension, ItemComponent, ItemComponentMap, ItemComponentType, ItemStack, LimboResult,
    Location, PotionEffectEntry, VirtualBlock, VirtualItem, VirtualWorld, WorldFileFormat,
    WorldVersion,
};
use mc_protocol::nbt::{encode_nbt_compound, skip_nbt_payload, NbtTag, TAG_COMPOUND};
use mc_protocol::{read_string, read_varint, write_varint, PacketRegistry};

#[test]
fn unknown_blocks_items_and_legacy_ids_fallback_to_air_not_stone() {
    for invalid in [
        "minecraft:nonexistent_block",
        "minecraft:mystery_mod_block[facing=north]",
        "custom:block",
        "",
        "   ",
        "minecraft:stone[unclosed",
        "minecraft:stone[invalid_syntax]",
        "]]]",
    ] {
        let blk = VirtualBlock::from_blockstate_str(invalid);
        assert_eq!(blk, VirtualBlock::AIR, "expected AIR for `{invalid}`");
        assert!(blk.is_air(), "expected is_air for `{invalid}`");
        assert_eq!(blk.protocol_state_id(WorldVersion::V26_3), 0);
        assert_eq!(blk.protocol_state_id(WorldVersion::V1_20_5), 0);
        assert_eq!(blk.protocol_state_id(WorldVersion::V1_12_2), 0);
        assert_eq!(blk.legacy_state_id(WorldVersion::V1_8), 0);
        assert_eq!(blk.legacy_state_id(WorldVersion::V1_7_2), 0);
    }

    for &(bad_id, meta) in &[(999u16, 0u8), (253, 0), (254, 5), (500, 3)] {
        let blk = VirtualBlock::from_legacy_state(bad_id, meta);
        assert_eq!(blk, VirtualBlock::AIR, "expected AIR for {bad_id}:{meta}");
        assert!(blk.is_air());
    }

    for bad_item in ["minecraft:does_not_exist", "mod:custom_wand", "", "   "] {
        let item = VirtualItem::from_name(bad_item);
        assert_eq!(item, VirtualItem::AIR, "expected AIR item for `{bad_item}`");
        assert_eq!(item.id_for_version(WorldVersion::V26_3), 0);
        assert_eq!(item.id_for_version(WorldVersion::V1_12_2), 0);
        assert_eq!(item.id_for_version(WorldVersion::V1_8), 0);
    }

    for bad_leg in [-1, 9999, 2500] {
        assert_eq!(VirtualItem::from_legacy_id(bad_leg), VirtualItem::AIR);
        assert_eq!(
            VirtualItem::from_legacy_id_data(bad_leg, 2),
            VirtualItem::AIR
        );
    }
}

#[test]
fn fluid_levels_map_accurately_across_all_versions_without_offset_bug() {
    for level in 0u8..=15 {
        let water_spec = format!("minecraft:water[level={level}]");
        let lava_spec = format!("minecraft:lava[level={level}]");
        let w = VirtualBlock::from_blockstate_str(&water_spec);
        let l = VirtualBlock::from_blockstate_str(&lava_spec);

        assert!(w.is_fluid() && !w.is_air() && w.is_motion_blocking());
        assert!(l.is_fluid() && !l.is_air() && l.is_motion_blocking());

        let lvl = u32::from(level);
        assert_eq!(
            w.legacy_state_id(WorldVersion::V1_7_2),
            (9 << 4) | u16::from(level)
        );
        assert_eq!(
            w.legacy_state_id(WorldVersion::V1_8),
            (9 << 4) | u16::from(level)
        );
        assert_eq!(w.protocol_state_id(WorldVersion::V1_12_2), (9 << 4) | lvl);
        assert_eq!(w.protocol_state_id(WorldVersion::V1_13), 34 + lvl);
        assert_eq!(w.protocol_state_id(WorldVersion::V1_20_3), 80 + lvl);
        assert_eq!(w.protocol_state_id(WorldVersion::V1_20_5), 80 + lvl);
        assert_eq!(w.protocol_state_id(WorldVersion::V26_1), 86 + lvl);
        assert_eq!(w.protocol_state_id(WorldVersion::V26_3), 89 + lvl);

        assert_eq!(
            l.legacy_state_id(WorldVersion::V1_7_2),
            (11 << 4) | u16::from(level)
        );
        assert_eq!(l.protocol_state_id(WorldVersion::V1_12_2), (11 << 4) | lvl);
        assert_eq!(l.protocol_state_id(WorldVersion::V1_13), 50 + lvl);
        assert_eq!(l.protocol_state_id(WorldVersion::V1_20_3), 96 + lvl);
        assert_eq!(l.protocol_state_id(WorldVersion::V26_1), 102 + lvl);
        assert_eq!(l.protocol_state_id(WorldVersion::V26_3), 105 + lvl);
    }

    assert_ne!(
        VirtualBlock::from_blockstate_str("minecraft:water[level=0]"),
        VirtualBlock::from_blockstate_str("minecraft:water[level=7]")
    );
    assert_eq!(
        VirtualBlock::from_blockstate_str("minecraft:flowing_water[level=4]"),
        VirtualBlock::from_blockstate_str("minecraft:water[level=4]")
    );
}

#[test]
fn full_vanilla_blocks_items_init_speed_and_blockstate_properties() {
    let start = Instant::now();
    let blocks = all_blocks();
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let items = all_items();

    assert_eq!(blocks.len(), 1286);
    assert_eq!(items.len(), 1658);
    let total_states: u32 = blocks.iter().map(|b| u32::from(b.state_count)).sum();
    assert_eq!(total_states, 35723);
    println!("OnceLock blocks+items decode elapsed: {elapsed_ms:.2} ms");
    assert!(
        elapsed_ms < 2000.0,
        "registry decode exceeded budget: {elapsed_ms:.2} ms"
    );

    assert!(find_block("minecraft:stone").is_some());
    assert!(find_block("minecraft:copper_bulb").is_some());

    // Exact, reordered, and partial blockstate property resolution.
    let s1 = VirtualBlock::from_blockstate_str(
        "minecraft:oak_stairs[facing=north,half=top,shape=straight,waterlogged=false]",
    );
    let s2 = VirtualBlock::from_blockstate_str(
        "minecraft:oak_stairs[waterlogged=false,shape=straight,half=top,facing=north]",
    );
    let s3 = VirtualBlock::from_blockstate_str("minecraft:oak_stairs[facing=north,half=top]");
    assert_eq!(s1, s2);
    assert_eq!(s1, s3);

    let stair_east_top =
        VirtualBlock::from_blockstate_str("minecraft:oak_stairs[facing=east,half=top]");
    let stair_west_bot =
        VirtualBlock::from_blockstate_str("minecraft:oak_stairs[facing=west,half=bottom]");
    assert_ne!(stair_east_top, stair_west_bot);
    assert_ne!(
        stair_east_top.protocol_state_id(WorldVersion::V26_3),
        stair_west_bot.protocol_state_id(WorldVersion::V26_3)
    );
    assert_ne!(
        stair_east_top.legacy_state_id(WorldVersion::V1_8),
        stair_west_bot.legacy_state_id(WorldVersion::V1_8)
    );

    assert_ne!(
        VirtualBlock::from_blockstate_str("minecraft:oak_slab[type=top,waterlogged=true]"),
        VirtualBlock::from_blockstate_str("minecraft:oak_slab[type=bottom,waterlogged=false]")
    );
    assert_ne!(
        VirtualBlock::from_blockstate_str("minecraft:lantern[hanging=true,waterlogged=false]"),
        VirtualBlock::from_blockstate_str("minecraft:lantern[hanging=false,waterlogged=false]")
    );
    assert_ne!(
        VirtualBlock::from_blockstate_str(
            "minecraft:oak_trapdoor[facing=east,half=top,open=true,powered=false,waterlogged=false]"
        ),
        VirtualBlock::from_blockstate_str("minecraft:oak_trapdoor[facing=north,half=bottom,open=false]")
    );
    assert_ne!(
        VirtualBlock::from_blockstate_str("minecraft:oak_log[axis=x]"),
        VirtualBlock::from_blockstate_str("minecraft:oak_log[axis=y]")
    );
    assert_ne!(
        VirtualBlock::from_blockstate_str(
            "minecraft:chest[facing=south,type=left,waterlogged=false]"
        ),
        VirtualBlock::from_blockstate_str(
            "minecraft:chest[facing=north,type=right,waterlogged=false]"
        )
    );
    assert_ne!(
        VirtualBlock::from_blockstate_str("minecraft:redstone_lamp[lit=true]"),
        VirtualBlock::from_blockstate_str("minecraft:redstone_lamp[lit=false]")
    );
    assert_eq!(
        VirtualBlock::from_blockstate_str("minecraft:lit_redstone_lamp"),
        VirtualBlock::from_blockstate_str("minecraft:redstone_lamp[lit=true]")
    );

    // 1.13-1.15 boolean wall connections & renamed block compatibility.
    assert_eq!(
        VirtualBlock::from_blockstate_str(
            "minecraft:cobblestone_wall[north=true,east=false,up=true]"
        ),
        VirtualBlock::from_blockstate_str(
            "minecraft:cobblestone_wall[north=low,east=none,up=true]"
        )
    );
    assert_eq!(
        VirtualBlock::from_blockstate_str("minecraft:grass"),
        VirtualBlock::from_blockstate_str("minecraft:short_grass")
    );
    assert_eq!(
        VirtualBlock::from_blockstate_str("minecraft:grass_path"),
        VirtualBlock::from_blockstate_str("minecraft:dirt_path")
    );
    assert_eq!(
        VirtualBlock::from_blockstate_str("minecraft:chain"),
        VirtualBlock::from_blockstate_str("minecraft:iron_chain")
    );
    assert_eq!(
        VirtualBlock::from_blockstate_str("minecraft:cauldron[level=2]"),
        VirtualBlock::from_blockstate_str("minecraft:water_cauldron[level=2]")
    );

    // Modern blocks & cross-version vanilla downgrade fallback (never 0/AIR on legacy clients!).
    for name in [
        "minecraft:deepslate_bricks",
        "minecraft:cherry_planks",
        "minecraft:copper_bulb",
        "minecraft:pale_oak_planks",
        "minecraft:amethyst_block",
        "minecraft:moss_block",
        "minecraft:tuff_bricks",
        "minecraft:bamboo_planks",
        "minecraft:sculk",
    ] {
        let b = VirtualBlock::from_blockstate_str(name);
        assert!(!b.is_air(), "{name} should not resolve to AIR");
        assert_ne!(b.protocol_state_id(WorldVersion::V26_3), 0);
        assert_ne!(b.protocol_state_id(WorldVersion::V1_16_5), 0);
        assert_ne!(b.protocol_state_id(WorldVersion::V1_12_2), 0);
        assert_ne!(b.legacy_state_id(WorldVersion::V1_8), 0);
        assert_ne!(b.legacy_state_id(WorldVersion::V1_7_2), 0);
    }

    // Legacy item lookup with metadata & full modern item range.
    assert_eq!(
        VirtualItem::from_legacy_id_data(397, 3),
        VirtualItem::PLAYER_HEAD
    );
    assert_eq!(
        VirtualItem::from_legacy_id_data(35, 14),
        VirtualItem::from_name("minecraft:red_wool")
    );
    for item_name in [
        "minecraft:filled_map",
        "minecraft:player_head",
        "minecraft:compass",
        "minecraft:written_book",
        "minecraft:writable_book",
        "minecraft:clock",
        "minecraft:nether_star",
        "minecraft:barrier",
        "minecraft:red_dye",
        "minecraft:blue_stained_glass",
        "minecraft:netherite_sword",
        "minecraft:copper_bulb",
        "minecraft:mace",
    ] {
        let item = VirtualItem::from_name(item_name);
        assert_ne!(item, VirtualItem::AIR);
        assert!(item.id_for_version(WorldVersion::V26_3) > 0);
        assert!(item.id_for_version(WorldVersion::V1_16_5) > 0);
        assert!(item.id_for_version(WorldVersion::V1_8) > 0);
    }
}

#[test]
fn sponge_schem_with_blockstates_fluids_and_unknown_fallback() -> LimboResult<()> {
    let mut block_data = Vec::new();
    for v in 0i32..8 {
        write_varint(&mut block_data, v);
    }
    let palette = vec![
        (
            "minecraft:oak_stairs[facing=east,half=top]".to_string(),
            NbtTag::Int(0),
        ),
        (
            "minecraft:oak_slab[type=top,waterlogged=true]".to_string(),
            NbtTag::Int(1),
        ),
        (
            "minecraft:lantern[hanging=true]".to_string(),
            NbtTag::Int(2),
        ),
        ("minecraft:glass".to_string(), NbtTag::Int(3)),
        ("minecraft:water[level=3]".to_string(), NbtTag::Int(4)),
        ("minecraft:deepslate_bricks".to_string(), NbtTag::Int(5)),
        ("minecraft:unknown_mod_block".to_string(), NbtTag::Int(6)),
        ("minecraft:pale_oak_planks".to_string(), NbtTag::Int(7)),
    ];

    let raw = encode_nbt_compound(
        &[
            ("Version".to_string(), NbtTag::Int(2)),
            ("Width".to_string(), NbtTag::Short(4)),
            ("Height".to_string(), NbtTag::Short(2)),
            ("Length".to_string(), NbtTag::Short(1)),
            ("Palette".to_string(), NbtTag::Compound(palette)),
            ("BlockData".to_string(), NbtTag::ByteArray(block_data)),
        ],
        true,
    );
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&raw).expect("gzip encode");
    let bytes = enc.finish().expect("gzip finish");

    let loaded = load_world_file(&bytes, WorldFileFormat::SpongeSchem)?;
    let mut world = VirtualWorld::new(Dimension::Overworld, Location::default())?;
    loaded.paste_into(&mut world, BlockPos::new(0, 64, 0), true, false)?;

    assert_eq!(
        world.get_block(0, 64, 0)?,
        VirtualBlock::from_blockstate_str(
            "minecraft:oak_stairs[facing=east,half=top,shape=straight,waterlogged=false]"
        )
    );
    assert_eq!(
        world.get_block(1, 64, 0)?,
        VirtualBlock::from_blockstate_str("minecraft:oak_slab[type=top,waterlogged=true]")
    );
    assert_eq!(
        world.get_block(2, 64, 0)?,
        VirtualBlock::from_blockstate_str("minecraft:lantern[hanging=true,waterlogged=false]")
    );
    assert_eq!(world.get_block(3, 64, 0)?, VirtualBlock::GLASS);
    assert_eq!(
        world.get_block(0, 65, 0)?,
        VirtualBlock::from_blockstate_str("minecraft:water[level=3]")
    );
    assert!(world.get_block(0, 65, 0)?.is_fluid());
    assert!(!world.get_block(1, 65, 0)?.is_air());
    // Unknown block MUST paste as AIR, never STONE.
    assert_eq!(world.get_block(2, 65, 0)?, VirtualBlock::AIR);
    assert!(!world.get_block(3, 65, 0)?.is_air());

    let snap = world.snapshot_chunk(0, 0)?.expect("chunk exists");
    for v in [
        WorldVersion::V1_8,
        WorldVersion::V1_21_4,
        WorldVersion::V26_3,
    ] {
        let pkt = encode_chunk_data(&snap, &world, v)?;
        assert_eq!(
            pkt.id(),
            PacketRegistry::clientbound_chunk_data(v.protocol())
        );
    }
    Ok(())
}

#[test]
fn extended_data_components_encode_wire_across_1_20_5_to_26_3_and_legacy_nbt() -> LimboResult<()> {
    assert_eq!(
        ItemComponentType::Profile.protocol_id(WorldVersion::V1_20_5),
        Some(46)
    );
    assert_eq!(
        ItemComponentType::Profile.protocol_id(WorldVersion::V1_21),
        Some(47)
    );
    assert_eq!(
        ItemComponentType::Profile.protocol_id(WorldVersion::V1_21_9),
        Some(61)
    );
    assert_eq!(
        ItemComponentType::Profile.protocol_id(WorldVersion::V26_3),
        Some(72)
    );
    assert_eq!(
        ItemComponentType::HideTooltip.protocol_id(WorldVersion::V1_21_4),
        Some(16)
    );
    assert_eq!(
        ItemComponentType::HideTooltip.protocol_id(WorldVersion::V1_21_5),
        None
    );
    assert_eq!(
        ItemComponentType::TooltipDisplay.protocol_id(WorldVersion::V1_21_4),
        None
    );
    assert_eq!(
        ItemComponentType::TooltipDisplay.protocol_id(WorldVersion::V1_21_5),
        Some(15)
    );
    assert_eq!(
        ItemComponentType::TooltipDisplay.protocol_id(WorldVersion::V26_3),
        Some(18)
    );
    assert_eq!(
        ItemComponentType::ItemModel.protocol_id(WorldVersion::V1_21),
        None
    );
    assert_eq!(
        ItemComponentType::ItemModel.protocol_id(WorldVersion::V1_21_2),
        Some(7)
    );
    assert_eq!(
        ItemComponentType::TooltipStyle.protocol_id(WorldVersion::V1_21_2),
        Some(31)
    );
    assert_eq!(
        ItemComponentType::RepairCost.protocol_id(WorldVersion::V26_3),
        Some(19)
    );
    assert_eq!(
        ItemComponentType::EntityData.protocol_id(WorldVersion::V26_3),
        Some(60)
    );
    assert_eq!(
        ItemComponentType::WrittenBookContent.protocol_id(WorldVersion::V26_3),
        Some(57)
    );
    assert_eq!(
        ItemComponentType::MapId.protocol_id(WorldVersion::V1_20_3),
        None
    );

    // 1. Player head profile across 769 (GameProfile), 773/777 (ResolvableProfile + patch), and <766 NBT.
    let head = ItemStack::new(VirtualItem::PLAYER_HEAD, 1)
        .with_profile_texture(
            Some("LobbyNPC"),
            Some([0x11u8; 16]),
            "e30=",
            Some("sig".to_string()),
        )
        .with_hide_tooltip()
        .with_repair_cost(3);

    for version in [
        WorldVersion::V1_21_4,
        WorldVersion::V1_21_9,
        WorldVersion::V26_3,
    ] {
        let mut buf = Vec::new();
        head.components.write_modern(&mut buf, version);
        let mut cur: &[u8] = &buf;
        assert_eq!(read_varint(&mut cur)?, 3);
        assert_eq!(read_varint(&mut cur)?, 0);

        let expected_prof_id = ItemComponentType::Profile
            .protocol_id(version)
            .expect("profile");
        assert_eq!(read_varint(&mut cur)?, expected_prof_id);
        if version.protocol() >= 773 {
            assert_eq!(cur[0], 1); // Complete ResolvableProfile
            assert_eq!(&cur[1..17], &[0x11u8; 16]);
            cur = &cur[17..];
            assert_eq!(read_string(&mut cur, 64)?, "LobbyNPC");
            assert_eq!(read_varint(&mut cur)?, 1);
            assert_eq!(read_string(&mut cur, 64)?, "textures");
            assert_eq!(read_string(&mut cur, 64)?, "e30=");
            assert_eq!(cur[0], 1);
            cur = &cur[1..];
            assert_eq!(read_string(&mut cur, 64)?, "sig");
            assert_eq!(&cur[..4], &[0, 0, 0, 0]);
            cur = &cur[4..];
        } else {
            assert_eq!(cur[0], 1);
            cur = &cur[1..];
            assert_eq!(read_string(&mut cur, 64)?, "LobbyNPC");
            assert_eq!(cur[0], 1);
            assert_eq!(&cur[1..17], &[0x11u8; 16]);
            cur = &cur[17..];
            assert_eq!(read_varint(&mut cur)?, 1);
            assert_eq!(read_string(&mut cur, 64)?, "textures");
            assert_eq!(read_string(&mut cur, 64)?, "e30=");
            assert_eq!(cur[0], 1);
            cur = &cur[1..];
            assert_eq!(read_string(&mut cur, 64)?, "sig");
        }

        if version.protocol() >= 770 {
            let td_id = ItemComponentType::TooltipDisplay
                .protocol_id(version)
                .expect("td");
            assert_eq!(read_varint(&mut cur)?, td_id);
            assert_eq!(&cur[..2], &[1, 0]); // hide_tooltip=true, 0 hidden components
            cur = &cur[2..];
        } else {
            let ht_id = ItemComponentType::HideTooltip
                .protocol_id(version)
                .expect("ht");
            assert_eq!(read_varint(&mut cur)?, ht_id);
        }
        let rc_id = ItemComponentType::RepairCost
            .protocol_id(version)
            .expect("rc");
        assert_eq!(read_varint(&mut cur)?, rc_id);
        assert_eq!(read_varint(&mut cur)?, 3);
        assert!(cur.is_empty());
    }

    // Legacy NBT profile check for 1.8 (String Id) vs 1.16.5 (IntArray Id) + HideFlags.
    let nbt_18 = head
        .components
        .to_legacy_nbt_for_version(WorldVersion::V1_8)
        .expect("1.8 nbt");
    assert!(matches!(
        nbt_18.iter().find(|(k, _)| k == "SkullOwner"),
        Some((_, NbtTag::Compound(fields))) if fields.iter().any(|(k, v)| k == "Id" && matches!(v, NbtTag::String(_)))
    ));
    let nbt_116 = head
        .components
        .to_legacy_nbt_for_version(WorldVersion::V1_16_5)
        .expect("1.16.5 nbt");
    assert!(matches!(
        nbt_116.iter().find(|(k, _)| k == "SkullOwner"),
        Some((_, NbtTag::Compound(fields))) if fields.iter().any(|(k, v)| k == "Id" && matches!(v, NbtTag::IntArray(arr) if arr.len() == 4))
    ));
    assert!(nbt_116
        .iter()
        .any(|(k, v)| k == "HideFlags" && matches!(v, NbtTag::Int(127))));

    // 2. EntityData (772 NBT vs 773+/777 TypedEntityData with dynamic entity registry ID).
    assert_ne!(
        entity_protocol_id("minecraft:zombie", WorldVersion::V1_21_9),
        entity_protocol_id("minecraft:zombie", WorldVersion::V26_3)
    );
    let ent_item = ItemStack::new(VirtualItem::PAPER, 1).with_entity_data(vec![
        (
            "id".to_string(),
            NbtTag::String("minecraft:zombie".to_string()),
        ),
        ("NoAI".to_string(), NbtTag::Byte(1)),
    ]);
    let mut ebuf_old = Vec::new();
    ent_item
        .components
        .write_modern(&mut ebuf_old, WorldVersion::V1_21_6);
    let mut ecur_old: &[u8] = &ebuf_old;
    assert_eq!(read_varint(&mut ecur_old)?, 1);
    assert_eq!(read_varint(&mut ecur_old)?, 0);
    assert_eq!(read_varint(&mut ecur_old)?, 49);
    assert_eq!(ecur_old[0], TAG_COMPOUND);
    ecur_old = &ecur_old[1..];
    skip_nbt_payload(&mut ecur_old, TAG_COMPOUND)?;
    assert!(ecur_old.is_empty());

    let mut ebuf_new = Vec::new();
    ent_item
        .components
        .write_modern(&mut ebuf_new, WorldVersion::V26_3);
    let mut ecur_new: &[u8] = &ebuf_new;
    assert_eq!(read_varint(&mut ecur_new)?, 1);
    assert_eq!(read_varint(&mut ecur_new)?, 0);
    assert_eq!(read_varint(&mut ecur_new)?, 60);
    assert_eq!(
        read_varint(&mut ecur_new)?,
        entity_protocol_id("minecraft:zombie", WorldVersion::V26_3).expect("zombie 26.3")
    );
    assert_eq!(ecur_new[0], TAG_COMPOUND);
    ecur_new = &ecur_new[1..];
    skip_nbt_payload(&mut ecur_new, TAG_COMPOUND)?;
    assert!(ecur_new.is_empty());

    // 3. Multi-component slot encoding across 1.20.5..=26.3: Unbreakable, Enchantments, StoredEnchantments,
    //    DyedColor, ItemModel, TooltipStyle, WrittenBookContent, WritableBookContent, PotionContents, BannerPatterns.
    let book = ItemStack::new(VirtualItem::WRITTEN_BOOK, 1)
        .with_written_book(
            "Guide",
            "System",
            vec!["{\"text\":\"Welcome\"}".to_string()],
        )
        .with_item_model("minecraft:compass")
        .with_tooltip_style("minecraft:default")
        .with_component(ItemComponent::Unbreakable(false))
        .with_component(ItemComponent::Enchantments {
            entries: vec![(0, 1)],
            show_in_tooltip: false,
        })
        .with_component(ItemComponent::StoredEnchantments {
            entries: vec![(1, 2)],
            show_in_tooltip: false,
        })
        .with_component(ItemComponent::DyedColor {
            rgb: 0x336699,
            show_in_tooltip: true,
        })
        .with_component(ItemComponent::PotionContents {
            potion_id: Some(1),
            custom_color: Some(0xFF0000),
            custom_effects: vec![PotionEffectEntry {
                effect_id: 1,
                amplifier: 0,
                duration: 200,
                ambient: false,
                show_particles: true,
                show_icon: true,
            }],
            custom_name: Some("tonic".to_string()),
        })
        .with_component(ItemComponent::BannerPatterns(vec![
            BannerPatternLayer::named(
                "minecraft:stripe_top",
                "block.minecraft.banner.stripe_top",
                14,
            ),
        ]))
        .with_component(ItemComponent::BaseColor(15))
        .with_component(ItemComponent::NoteBlockSound(
            "minecraft:entity.experience_orb.pickup".to_string(),
        ))
        .with_component(ItemComponent::OminousBottleAmplifier(2))
        .with_component(ItemComponent::BlockState(vec![(
            "facing".to_string(),
            "north".to_string(),
        )]));

    for version in [
        WorldVersion::V1_20_5,
        WorldVersion::V1_21_2,
        WorldVersion::V1_21_5,
        WorldVersion::V1_21_9,
        WorldVersion::V26_3,
    ] {
        let pkt = encode_set_slot_packet(version, 0, 1, 36, Some(&book))?;
        assert!(!pkt.payload().is_empty());
    }

    let draft_book = ItemStack::new(VirtualItem::from_name("minecraft:writable_book"), 1)
        .with_writable_book(vec!["Page 1".to_string()]);
    let mut map = ItemComponentMap::new();
    map.remove_default(ItemComponentType::MapColor);
    let mut rem_buf = Vec::new();
    map.write_modern(&mut rem_buf, WorldVersion::V26_3);
    assert_eq!(rem_buf, vec![0, 0]);
    let pkt_draft = encode_set_slot_packet(WorldVersion::V26_3, 0, 1, 0, Some(&draft_book))?;
    assert!(!pkt_draft.payload().is_empty());
    Ok(())
}
