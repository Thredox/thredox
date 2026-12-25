use mc_limbo::{
    color_index_to_rgb, encode_set_slot_packet, match_argb, match_rgb, remap_color, ItemComponent,
    ItemComponentType, ItemStack, LimboResult, MapCanvas, VirtualItem, WorldVersion, MAP_PIXELS,
};
use mc_protocol::{read_varint, PacketRegistry};

#[test]
fn map_palette_deterministic_and_version_aware() {
    // Alpha below 128 maps to transparent (0) across all versions.
    assert_eq!(match_argb(0x10_FF_00_00, WorldVersion::V1_21_4), 0);

    // Primaries + grass match deterministically into valid non-zero colors.
    let grass_idx = match_rgb(127, 178, 56, WorldVersion::V26_3);
    assert!(grass_idx >= 4);
    assert_eq!(grass_idx, match_rgb(127, 178, 56, WorldVersion::V1_17));
    // Palette byte 6 encodes base color 1 (grass) with shade 2 (full base RGB).
    assert_eq!(color_index_to_rgb(6), (127, 178, 56));

    // Newer 1.17 colors (e.g. glow lichen = 247) remap losslessly into valid older indices.
    let idx_17 = remap_color(247, WorldVersion::V1_7_6);
    let idx_16 = remap_color(247, WorldVersion::V1_16_5);
    let idx_17plus = remap_color(247, WorldVersion::V1_17);
    assert_eq!(idx_17plus, 247);
    assert!(idx_17 > 0 && idx_17 <= 143);
    assert!(idx_16 > 0 && idx_16 != 247);
}

#[test]
fn map_canvas_draw_text_and_packets_across_versions() -> LimboResult<()> {
    let mut canvas = MapCanvas::filled_rgb(255, 255, 255);
    canvas.fill_rect_rgb(0, 0, 128, 128, [255, 255, 255])?;
    canvas.draw_text(16, 40, "OK-26.3!", 2, [200, 20, 20]);

    let bg = match_rgb(255, 255, 255, WorldVersion::V26_3);
    let fg = match_rgb(200, 20, 20, WorldVersion::V26_3);
    let non_bg_count = canvas.pixels().iter().filter(|&&c| c != bg).count();
    assert!(non_bg_count > 20, "expected rendered glyph pixels");
    assert!(canvas.pixels().contains(&fg));

    // Verify full 1.7 frame produces 128 column strip packets.
    let frame_17 = canvas.encode_map_frame(0, 0, WorldVersion::V1_7_6);
    assert_eq!(frame_17.len(), 128);
    assert_eq!(
        frame_17[0].id(),
        PacketRegistry::clientbound_map_data(WorldVersion::V1_7_6.protocol())
    );

    // Verify 1.8+, 1.16.5, 1.20.4, and 26.3 MapData single-packet encodings.
    for version in [
        WorldVersion::V1_8,
        WorldVersion::V1_16_5,
        WorldVersion::V1_20_3,
        WorldVersion::V26_3,
    ] {
        let pkt = canvas.encode_map_data_packet(42, 0, version);
        assert_eq!(
            pkt.id(),
            PacketRegistry::clientbound_map_data(version.protocol())
        );
        let mut cur: &[u8] = pkt.payload().as_ref();
        let map_id = read_varint(&mut cur)?;
        assert_eq!(map_id, 42);
        let suffix = &cur[cur.len() - MAP_PIXELS..];
        assert_eq!(suffix.len(), MAP_PIXELS);
    }
    Ok(())
}

#[test]
fn filled_map_item_slot_encoding_across_versions() -> LimboResult<()> {
    let stack = ItemStack::filled_map(7, Some("{\"text\":\"Verify\"}")).with_component(
        ItemComponent::Lore(vec!["{\"text\":\"Captcha Map\"}".to_string()]),
    );

    // Legacy 1.12.2 (proto 340): short item_id (358), byte count (1), short map_id (7), NBT.
    let pkt_12 = encode_set_slot_packet(WorldVersion::V1_12_2, 0, 0, 36, Some(&stack))?;
    assert_eq!(
        pkt_12.id(),
        PacketRegistry::clientbound_set_slot(WorldVersion::V1_12_2.protocol())
    );
    let raw_12: &[u8] = pkt_12.payload().as_ref();
    assert_eq!(raw_12[0], 0); // window_id u8
    assert_eq!(i16::from_be_bytes([raw_12[1], raw_12[2]]), 36); // slot
    assert_eq!(i16::from_be_bytes([raw_12[3], raw_12[4]]), 358); // filled_map legacy ID
    assert_eq!(raw_12[5], 1); // count
    assert_eq!(i16::from_be_bytes([raw_12[6], raw_12[7]]), 7); // damage = map_id

    // 1.20.4 (proto 765): u8 window_id, VarInt state_id, i16 slot, bool present, VarInt 847, byte count, anon NBT.
    let pkt_204 = encode_set_slot_packet(WorldVersion::V1_20_3, 0, 1, 36, Some(&stack))?;
    let mut cur: &[u8] = pkt_204.payload().as_ref();
    assert_eq!(cur[0], 0);
    cur = &cur[1..];
    assert_eq!(read_varint(&mut cur)?, 1);
    assert_eq!(i16::from_be_bytes([cur[0], cur[1]]), 36);
    cur = &cur[2..];
    assert_eq!(cur[0], 1); // present
    cur = &cur[1..];
    assert_eq!(
        read_varint(&mut cur)?,
        VirtualItem::FILLED_MAP.id_for_version(WorldVersion::V1_20_3)
    );
    assert_eq!(cur[0], 1); // count

    // 1.20.5+ (proto 766) vs 26.3 (proto 777): structured data component slot format.
    for version in [
        WorldVersion::V1_20_5,
        WorldVersion::V1_21_4,
        WorldVersion::V26_3,
    ] {
        let pkt = encode_set_slot_packet(version, 0, 2, 40, Some(&stack))?;
        let mut c: &[u8] = pkt.payload().as_ref();
        if version.uses_1_21_2_movement() {
            assert_eq!(read_varint(&mut c)?, 0); // VarInt window_id on 1.21.2+
        } else {
            assert_eq!(c[0], 0);
            c = &c[1..];
        }
        assert_eq!(read_varint(&mut c)?, 2); // state_id
        assert_eq!(i16::from_be_bytes([c[0], c[1]]), 40);
        c = &c[2..];
        assert_eq!(read_varint(&mut c)?, 1); // count
        let item_id = read_varint(&mut c)?;
        assert_eq!(item_id, VirtualItem::FILLED_MAP.id_for_version(version));
        assert_eq!(read_varint(&mut c)?, 3); // 3 added components: MapId, CustomName, Lore
        assert_eq!(read_varint(&mut c)?, 0); // 0 removed components
    }

    // Empty slot wire length check.
    let empty_263 = encode_set_slot_packet(WorldVersion::V26_3, 0, 0, 0, None)?;
    let mut ecur: &[u8] = empty_263.payload().as_ref();
    assert_eq!(read_varint(&mut ecur)?, 0);
    assert_eq!(read_varint(&mut ecur)?, 0);
    ecur = &ecur[2..];
    assert_eq!(read_varint(&mut ecur)?, 0);
    assert!(ecur.is_empty());

    // Data component protocol IDs across 1.20.5..26.3, including 26.3 map_id=48 & removed map_color.
    assert_eq!(
        ItemComponentType::MapId.protocol_id(WorldVersion::V1_20_5),
        Some(26)
    );
    assert_eq!(
        ItemComponentType::MapId.protocol_id(WorldVersion::V1_21_4),
        Some(36)
    );
    assert_eq!(
        ItemComponentType::MapId.protocol_id(WorldVersion::V1_21_5),
        Some(37)
    );
    assert_eq!(
        ItemComponentType::MapId.protocol_id(WorldVersion::V1_21_11),
        Some(44)
    );
    assert_eq!(
        ItemComponentType::MapId.protocol_id(WorldVersion::V26_1),
        Some(46)
    );
    assert_eq!(
        ItemComponentType::MapId.protocol_id(WorldVersion::V26_2),
        Some(46)
    );
    assert_eq!(
        ItemComponentType::MapId.protocol_id(WorldVersion::V26_3),
        Some(48)
    );
    assert_eq!(
        ItemComponentType::CustomName.protocol_id(WorldVersion::V26_3),
        Some(6)
    );
    assert_eq!(
        ItemComponentType::Lore.protocol_id(WorldVersion::V26_3),
        Some(11)
    );
    assert_eq!(
        ItemComponentType::MapColor.protocol_id(WorldVersion::V26_2),
        Some(45)
    );
    assert_eq!(
        ItemComponentType::MapColor.protocol_id(WorldVersion::V26_3),
        None
    );

    let map_with_color =
        ItemStack::filled_map(9, None).with_component(ItemComponent::MapColor(0x112233));
    let mut cbuf = Vec::new();
    map_with_color
        .components
        .write_modern(&mut cbuf, WorldVersion::V26_3);
    let mut ccur: &[u8] = &cbuf;
    assert_eq!(read_varint(&mut ccur)?, 1); // MapColor omitted on 26.3
    assert_eq!(read_varint(&mut ccur)?, 0);
    assert_eq!(read_varint(&mut ccur)?, 48); // minecraft:map_id
    assert_eq!(read_varint(&mut ccur)?, 9);
    assert!(ccur.is_empty());
    Ok(())
}
