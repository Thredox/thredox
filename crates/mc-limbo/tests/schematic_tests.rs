use std::io::Write;

use flate2::write::GzEncoder;
use flate2::Compression;
use mc_limbo::{
    load_world_file, BlockPos, Dimension, LimboError, LimboResult, Location, VirtualBlock,
    VirtualWorld, WorldFileFormat,
};
use mc_protocol::nbt::{encode_nbt_compound, NbtTag, TAG_COMPOUND, TAG_INT};
use mc_protocol::write_varint;

fn gzip_nbt(entries: Vec<(String, NbtTag)>) -> Vec<u8> {
    let raw = encode_nbt_compound(&entries, true);
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&raw).expect("gzip encode");
    enc.finish().expect("gzip finish")
}

#[test]
fn loads_sponge_v2_schem_with_offset_and_block_entities() -> LimboResult<()> {
    let mut block_data = Vec::new();
    for v in [0i32, 1, 1, 2] {
        write_varint(&mut block_data, v);
    }

    let palette = vec![
        ("minecraft:air".to_string(), NbtTag::Int(0)),
        ("minecraft:stone".to_string(), NbtTag::Int(1)),
        ("minecraft:oak_sign".to_string(), NbtTag::Int(2)),
    ];

    let be = NbtTag::Compound(vec![
        ("Pos".to_string(), NbtTag::IntArray(vec![1, 1, 0])),
        (
            "Id".to_string(),
            NbtTag::String("minecraft:sign".to_string()),
        ),
        (
            "Text1".to_string(),
            NbtTag::String("{\"text\":\"SpongeV2\"}".to_string()),
        ),
    ]);

    let root = vec![
        ("Version".to_string(), NbtTag::Int(2)),
        ("Width".to_string(), NbtTag::Short(2)),
        ("Height".to_string(), NbtTag::Short(2)),
        ("Length".to_string(), NbtTag::Short(1)),
        ("Palette".to_string(), NbtTag::Compound(palette)),
        ("BlockData".to_string(), NbtTag::ByteArray(block_data)),
        (
            "Metadata".to_string(),
            NbtTag::Compound(vec![
                ("WEOffsetX".to_string(), NbtTag::Int(10)),
                ("WEOffsetY".to_string(), NbtTag::Int(64)),
                ("WEOffsetZ".to_string(), NbtTag::Int(-4)),
            ]),
        ),
        (
            "BlockEntities".to_string(),
            NbtTag::List(TAG_COMPOUND, vec![be]),
        ),
    ];

    let bytes = gzip_nbt(root);
    let loaded = load_world_file(&bytes, WorldFileFormat::Auto)?;
    assert_eq!(loaded.format, WorldFileFormat::SpongeSchem);
    assert_eq!(loaded.offset, BlockPos::new(10, 64, -4));

    let mut world = VirtualWorld::new(Dimension::Overworld, Location::default())?;
    loaded.paste_into(&mut world, BlockPos::new(5, 6, 4), true, false)?;

    // Origin (5,6,4) + Offset (10,64,-4) = (15, 70, 0)
    assert!(world.get_block(15, 70, 0)?.is_air());
    assert_eq!(world.get_block(16, 70, 0)?, VirtualBlock::STONE);
    assert_eq!(world.get_block(15, 71, 0)?, VirtualBlock::STONE);
    assert_eq!(
        world.get_block(16, 71, 0)?,
        VirtualBlock::from_blockstate_str("minecraft:oak_sign")
    );

    let snap = world.snapshot_chunk(1, 0)?.expect("chunk (1,0) loaded");
    assert_eq!(snap.block_entities().len(), 1);
    assert_eq!(snap.block_entities()[0].x, 16);
    assert_eq!(snap.block_entities()[0].y, 71);
    assert_eq!(snap.block_entities()[0].z, 0);
    Ok(())
}

#[test]
fn loads_sponge_v3_schem() -> LimboResult<()> {
    let mut block_data = Vec::new();
    write_varint(&mut block_data, 0);
    write_varint(&mut block_data, 1);

    let schematic = vec![
        ("Version".to_string(), NbtTag::Int(3)),
        ("Width".to_string(), NbtTag::Short(2)),
        ("Height".to_string(), NbtTag::Short(1)),
        ("Length".to_string(), NbtTag::Short(1)),
        ("Offset".to_string(), NbtTag::IntArray(vec![0, 60, 0])),
        (
            "Blocks".to_string(),
            NbtTag::Compound(vec![
                (
                    "Palette".to_string(),
                    NbtTag::Compound(vec![
                        ("minecraft:barrier".to_string(), NbtTag::Int(0)),
                        ("minecraft:chest".to_string(), NbtTag::Int(1)),
                    ]),
                ),
                ("Data".to_string(), NbtTag::ByteArray(block_data)),
                (
                    "BlockEntities".to_string(),
                    NbtTag::List(
                        TAG_COMPOUND,
                        vec![NbtTag::Compound(vec![
                            ("Pos".to_string(), NbtTag::IntArray(vec![1, 0, 0])),
                            (
                                "Id".to_string(),
                                NbtTag::String("minecraft:chest".to_string()),
                            ),
                            (
                                "Data".to_string(),
                                NbtTag::Compound(vec![(
                                    "CustomName".to_string(),
                                    NbtTag::String("Vault".to_string()),
                                )]),
                            ),
                        ])],
                    ),
                ),
            ]),
        ),
    ];

    let bytes = gzip_nbt(vec![("Schematic".to_string(), NbtTag::Compound(schematic))]);
    let loaded = load_world_file(&bytes, WorldFileFormat::SpongeSchem)?;
    let mut world = VirtualWorld::new(Dimension::Overworld, Location::default())?;
    loaded.paste_into(&mut world, BlockPos::new(0, 0, 0), true, true)?;

    assert_eq!(world.get_block(0, 60, 0)?, VirtualBlock::BARRIER);
    assert_eq!(
        world.get_block(1, 60, 0)?,
        VirtualBlock::from_blockstate_str("minecraft:chest")
    );
    let snap = world.snapshot_chunk(0, 0)?.expect("chunk exists");
    assert_eq!(snap.block_entities().len(), 1);
    assert_eq!(snap.block_entities()[0].modern_id, "minecraft:chest");
    Ok(())
}

#[test]
fn loads_mcedit_schematic_with_addblocks_and_tile_entities() -> LimboResult<()> {
    // Index 0: stone (id=1, add=0)
    // Index 1: white_concrete (id=251, add=0, meta=0)
    // Index 2: emerald_block (id=133, add=0)
    let root = vec![
        ("Width".to_string(), NbtTag::Short(3)),
        ("Height".to_string(), NbtTag::Short(1)),
        ("Length".to_string(), NbtTag::Short(1)),
        ("Blocks".to_string(), NbtTag::ByteArray(vec![1, 251, 133])),
        ("AddBlocks".to_string(), NbtTag::ByteArray(vec![0, 0])),
        ("Data".to_string(), NbtTag::ByteArray(vec![0, 0, 0])),
        ("WEOffsetX".to_string(), NbtTag::Int(0)),
        ("WEOffsetY".to_string(), NbtTag::Int(64)),
        ("WEOffsetZ".to_string(), NbtTag::Int(0)),
        (
            "TileEntities".to_string(),
            NbtTag::List(
                TAG_COMPOUND,
                vec![NbtTag::Compound(vec![
                    ("id".to_string(), NbtTag::String("Chest".to_string())),
                    ("x".to_string(), NbtTag::Int(2)),
                    ("y".to_string(), NbtTag::Int(0)),
                    ("z".to_string(), NbtTag::Int(0)),
                ])],
            ),
        ),
    ];

    let bytes = gzip_nbt(root);
    let loaded = load_world_file(&bytes, WorldFileFormat::Auto)?;
    assert_eq!(loaded.format, WorldFileFormat::McEditSchematic);

    let mut world = VirtualWorld::new(Dimension::Overworld, Location::default())?;
    loaded.paste_into(&mut world, BlockPos::new(0, 0, 0), true, true)?;
    assert_eq!(world.get_block(0, 64, 0)?, VirtualBlock::STONE);
    assert_eq!(
        world.get_block(1, 64, 0)?,
        VirtualBlock::from_blockstate_str("minecraft:white_concrete")
    );
    assert_eq!(
        world.get_block(2, 64, 0)?,
        VirtualBlock::from_blockstate_str("minecraft:emerald_block")
    );
    let snap = world.snapshot_chunk(0, 0)?.expect("chunk loaded");
    assert_eq!(snap.block_entities()[0].modern_id, "minecraft:chest");
    Ok(())
}

#[test]
fn loads_vanilla_structure_nbt() -> LimboResult<()> {
    let root = vec![
        (
            "size".to_string(),
            NbtTag::List(
                TAG_INT,
                vec![NbtTag::Int(2), NbtTag::Int(2), NbtTag::Int(1)],
            ),
        ),
        (
            "palette".to_string(),
            NbtTag::List(
                TAG_COMPOUND,
                vec![
                    NbtTag::Compound(vec![(
                        "Name".to_string(),
                        NbtTag::String("minecraft:glass".to_string()),
                    )]),
                    NbtTag::Compound(vec![(
                        "Name".to_string(),
                        NbtTag::String("minecraft:player_head".to_string()),
                    )]),
                ],
            ),
        ),
        (
            "blocks".to_string(),
            NbtTag::List(
                TAG_COMPOUND,
                vec![
                    NbtTag::Compound(vec![
                        (
                            "pos".to_string(),
                            NbtTag::List(
                                TAG_INT,
                                vec![NbtTag::Int(0), NbtTag::Int(0), NbtTag::Int(0)],
                            ),
                        ),
                        ("state".to_string(), NbtTag::Int(0)),
                    ]),
                    NbtTag::Compound(vec![
                        (
                            "pos".to_string(),
                            NbtTag::List(
                                TAG_INT,
                                vec![NbtTag::Int(1), NbtTag::Int(1), NbtTag::Int(0)],
                            ),
                        ),
                        ("state".to_string(), NbtTag::Int(1)),
                        (
                            "nbt".to_string(),
                            NbtTag::Compound(vec![(
                                "id".to_string(),
                                NbtTag::String("minecraft:skull".to_string()),
                            )]),
                        ),
                    ]),
                ],
            ),
        ),
    ];

    let bytes = gzip_nbt(root);
    let loaded = load_world_file(&bytes, WorldFileFormat::Auto)?;
    assert_eq!(loaded.format, WorldFileFormat::VanillaStructure);

    let mut world = VirtualWorld::new(Dimension::Overworld, Location::default())?;
    loaded.paste_into(&mut world, BlockPos::new(4, 70, 4), false, false)?;
    assert_eq!(world.get_block(4, 70, 4)?, VirtualBlock::GLASS);
    assert_eq!(
        world.get_block(5, 71, 4)?,
        VirtualBlock::from_blockstate_str("minecraft:player_head")
    );
    let snap = world.snapshot_chunk(0, 0)?.expect("chunk exists");
    assert_eq!(snap.block_entities().len(), 1);
    assert_eq!(snap.block_entities()[0].modern_id, "minecraft:skull");
    Ok(())
}

#[test]
fn rejects_gzip_bomb_and_excessive_volume_without_panicking() {
    // 1. Gzip bomb (> 32 MiB uncompressed)
    let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
    let zero_block = vec![0u8; 1024 * 1024];
    for _ in 0..33 {
        enc.write_all(&zero_block).expect("write zeros");
    }
    let bomb = enc.finish().expect("finish gzip bomb");
    assert!(bomb.len() < 1024 * 1024, "tiny compressed payload");

    let err = load_world_file(&bomb, WorldFileFormat::Auto).expect_err("must reject gzip bomb");
    assert!(matches!(err, LimboError::LimitExceeded(_)));

    // 2. Oversized volume (> 4_000_000 blocks)
    let oversized_schem = gzip_nbt(vec![
        ("Width".to_string(), NbtTag::Short(300)),
        ("Height".to_string(), NbtTag::Short(300)),
        ("Length".to_string(), NbtTag::Short(300)),
        (
            "Palette".to_string(),
            NbtTag::Compound(vec![("minecraft:air".to_string(), NbtTag::Int(0))]),
        ),
        ("BlockData".to_string(), NbtTag::ByteArray(vec![0])),
    ]);
    let vol_err = load_world_file(&oversized_schem, WorldFileFormat::SpongeSchem)
        .expect_err("must reject 27M block schematic");
    assert!(matches!(vol_err, LimboError::LimitExceeded(_)));
}
