use mc_limbo::{
    decode_inbound_packet, encode_boss_bar_packet, encode_container_close,
    encode_container_set_content, encode_display_objective, encode_open_screen, encode_reset_score,
    encode_resource_pack_pop, encode_resource_pack_push, encode_scoreboard_objective,
    encode_update_score, BossBarAction, BossBarColor, BossBarDivision, ItemComponent, ItemStack,
    LimboInboundPacket, ObjectiveMode, VirtualItem, WorldVersion, DISPLAY_SLOT_SIDEBAR,
};
use mc_protocol::{read_string, read_uuid, read_varint, write_varint, PacketRegistry};

fn read_u8(c: &mut &[u8]) -> u8 {
    let (h, t) = c.split_first().expect("u8");
    *c = t;
    *h
}

fn read_i16(c: &mut &[u8]) -> i16 {
    let b: [u8; 2] = c[..2].try_into().expect("i16");
    *c = &c[2..];
    i16::from_be_bytes(b)
}

fn read_i32(c: &mut &[u8]) -> i32 {
    let b: [u8; 4] = c[..4].try_into().expect("i32");
    *c = &c[4..];
    i32::from_be_bytes(b)
}

fn ver(p: i32) -> WorldVersion {
    WorldVersion::from_protocol(p).expect("supported protocol")
}

#[test]
fn test_bossbar_encoding_across_versions() {
    let bar_id = [0x11u8; 16];
    assert_eq!(
        encode_boss_bar_packet(ver(47), bar_id, BossBarAction::Remove),
        None
    );

    for proto in [765, 777] {
        let wv = ver(proto);
        let add = encode_boss_bar_packet(
            wv,
            bar_id,
            BossBarAction::Add {
                title_json: r#"{"text":"Limbo Queue"}"#,
                progress: 0.75,
                color: BossBarColor::Purple,
                division: BossBarDivision::TenNotches,
                flags: 0,
            },
        )
        .expect("bossbar add");
        assert_eq!(
            add.id(),
            PacketRegistry::clientbound_bossbar(proto).expect("id")
        );
        let mut cur = add.payload().as_ref();
        assert_eq!(*read_uuid(&mut cur).expect("uuid").as_bytes(), bar_id);
        assert_eq!(read_varint(&mut cur).expect("action"), 0);
        assert_eq!(read_u8(&mut cur), 0x0A); // AnonymousNBT TAG_Compound >= 765

        let rem = encode_boss_bar_packet(wv, bar_id, BossBarAction::Remove).expect("rem");
        let mut rem_cur = rem.payload().as_ref();
        assert_eq!(*read_uuid(&mut rem_cur).expect("uuid").as_bytes(), bar_id);
        assert_eq!(read_varint(&mut rem_cur).expect("action"), 1);
        assert!(rem_cur.is_empty());
    }
}

#[test]
fn test_scoreboard_encoding_including_1_7_10_1_8_9_1_20_4_and_26_3() {
    // 1.7.10 (protocol 5): name -> legacy display -> action (no type)
    let v5 = ver(5);
    let obj5 = encode_scoreboard_objective(
        v5,
        "limbo_sb",
        ObjectiveMode::Create,
        "§aLimbo 1.7",
        r#"{"text":"Limbo 1.7"}"#,
    );
    assert_eq!(obj5.id(), 0x3B);
    let mut c5 = obj5.payload().as_ref();
    assert_eq!(read_string(&mut c5, 32).expect("name"), "limbo_sb");
    assert_eq!(read_string(&mut c5, 64).expect("disp"), "§aLimbo 1.7");
    assert_eq!(read_u8(&mut c5), 0);
    assert!(c5.is_empty());

    let score5 = encode_update_score(v5, "§bLine1", "limbo_sb", 10);
    assert_eq!(score5.id(), 0x3C);
    let mut s5 = score5.payload().as_ref();
    assert_eq!(read_string(&mut s5, 32).expect("entry"), "§bLine1");
    assert_eq!(read_u8(&mut s5), 0);
    assert_eq!(read_string(&mut s5, 32).expect("obj"), "limbo_sb");
    assert_eq!(read_i32(&mut s5), 10);
    assert!(s5.is_empty());

    let rst5 = encode_reset_score(v5, "§bLine1", "limbo_sb");
    assert_eq!(rst5.id(), 0x3C);
    let mut r5 = rst5.payload().as_ref();
    assert_eq!(read_string(&mut r5, 32).expect("entry"), "§bLine1");
    assert_eq!(read_u8(&mut r5), 1);
    assert!(r5.is_empty());

    // 1.8.9 (protocol 47): name -> byte action -> legacy string -> string render type
    let v47 = ver(47);
    let obj47 = encode_scoreboard_objective(
        v47,
        "limbo_sb",
        ObjectiveMode::Create,
        "§eLobby 1.8",
        r#"{"text":"Lobby 1.8"}"#,
    );
    assert_eq!(obj47.id(), 0x3B);
    let mut c47 = obj47.payload().as_ref();
    assert_eq!(read_string(&mut c47, 32).expect("name"), "limbo_sb");
    assert_eq!(read_u8(&mut c47), 0);
    assert_eq!(read_string(&mut c47, 64).expect("disp"), "§eLobby 1.8");
    assert_eq!(read_string(&mut c47, 32).expect("type"), "integer");
    assert!(c47.is_empty());

    let disp47 = encode_display_objective(v47, DISPLAY_SLOT_SIDEBAR, "limbo_sb");
    assert_eq!(disp47.id(), 0x3D);
    let mut d47 = disp47.payload().as_ref();
    assert_eq!(read_u8(&mut d47), 1);
    assert_eq!(read_string(&mut d47, 32).expect("name"), "limbo_sb");
    assert!(d47.is_empty());

    // 1.20.4 (765) & 26.3 (777): NBT objective + empty number format, VarInt display slot, separate ResetScore
    for proto in [765, 777] {
        let wv = ver(proto);
        let obj = encode_scoreboard_objective(
            wv,
            "limbo_sb",
            ObjectiveMode::Create,
            "Title",
            r#"{"text":"Title"}"#,
        );
        assert_eq!(
            obj.id(),
            PacketRegistry::clientbound_scoreboard_objective(proto).expect("id")
        );
        let disp = encode_display_objective(wv, DISPLAY_SLOT_SIDEBAR, "limbo_sb");
        let mut dcur = disp.payload().as_ref();
        assert_eq!(read_varint(&mut dcur).expect("slot"), 1);
        assert_eq!(read_string(&mut dcur, 64).expect("name"), "limbo_sb");
        assert!(dcur.is_empty());

        let upd = encode_update_score(wv, "entry1", "limbo_sb", 3);
        assert_eq!(upd.id(), PacketRegistry::clientbound_update_score(proto));
        let mut ucur = upd.payload().as_ref();
        assert_eq!(read_string(&mut ucur, 64).expect("owner"), "entry1");
        assert_eq!(read_string(&mut ucur, 64).expect("obj"), "limbo_sb");
        assert_eq!(read_varint(&mut ucur).expect("val"), 3);
        assert_eq!(read_u8(&mut ucur), 0); // no display override
        assert_eq!(read_u8(&mut ucur), 0); // no number format
        assert!(ucur.is_empty());

        let rst = encode_reset_score(wv, "entry1", "limbo_sb");
        assert_eq!(
            Some(rst.id()),
            PacketRegistry::clientbound_reset_score(proto)
        );
        let mut rcur = rst.payload().as_ref();
        assert_eq!(read_string(&mut rcur, 64).expect("owner"), "entry1");
        assert_eq!(read_u8(&mut rcur), 1);
        assert_eq!(read_string(&mut rcur, 64).expect("obj"), "limbo_sb");
        assert!(rcur.is_empty());
    }
}

#[test]
fn test_resource_pack_push_pop_and_response_roundtrip() {
    let pack_id = [0x42u8; 16];
    assert_eq!(
        encode_resource_pack_push(
            ver(5),
            pack_id,
            "https://example.invalid/pack.zip",
            "0123456789abcdef0123456789abcdef01234567",
            true,
            None,
        ),
        None
    );

    let push47 = encode_resource_pack_push(
        ver(47),
        pack_id,
        "https://example.invalid/pack.zip",
        "deadbeef",
        true,
        None,
    )
    .expect("1.8 push");
    assert_eq!(push47.id(), 0x48);
    let mut p47 = push47.payload().as_ref();
    assert_eq!(
        read_string(&mut p47, 256).expect("url"),
        "https://example.invalid/pack.zip"
    );
    assert_eq!(read_string(&mut p47, 64).expect("hash"), "deadbeef");
    assert!(p47.is_empty());
    assert_eq!(encode_resource_pack_pop(ver(47), None), None);

    for proto in [765, 777] {
        let wv = ver(proto);
        let push = encode_resource_pack_push(
            wv,
            pack_id,
            "https://example.invalid/p.zip",
            "",
            true,
            Some(r#"{"text":"Required Pack"}"#),
        )
        .expect("modern push");
        assert_eq!(
            Some(push.id()),
            PacketRegistry::clientbound_resource_pack_push(proto, false)
        );
        let mut cur = push.payload().as_ref();
        assert_eq!(*read_uuid(&mut cur).expect("uuid").as_bytes(), pack_id);
        assert_eq!(
            read_string(&mut cur, 256).expect("url"),
            "https://example.invalid/p.zip"
        );
        assert_eq!(read_string(&mut cur, 64).expect("hash"), "");
        assert_eq!(read_u8(&mut cur), 1); // forced
        assert_eq!(read_u8(&mut cur), 1); // prompt present

        let pop = encode_resource_pack_pop(wv, Some(pack_id)).expect("pop");
        assert_eq!(
            Some(pop.id()),
            PacketRegistry::clientbound_resource_pack_pop(proto, false)
        );
        let mut pop_cur = pop.payload().as_ref();
        assert_eq!(read_u8(&mut pop_cur), 1);
        assert_eq!(*read_uuid(&mut pop_cur).expect("id").as_bytes(), pack_id);

        let mut resp_payload = Vec::new();
        resp_payload.extend_from_slice(&pack_id);
        write_varint(&mut resp_payload, 3); // SuccessfullyLoaded
        let decoded = decode_inbound_packet(
            PacketRegistry::serverbound_resource_pack_response(proto, false).expect("resp id"),
            &resp_payload,
            wv,
        )
        .expect("decode resp");
        assert_eq!(
            decoded,
            LimboInboundPacket::ResourcePackResponse {
                pack_id: Some(pack_id),
                status: 3,
            }
        );
    }
}

#[test]
fn test_inventory_open_content_close_and_click_across_versions() {
    let mut slots: Vec<Option<ItemStack>> = vec![None; 27];
    slots[13] = Some(ItemStack::new(VirtualItem::COMPASS, 1).with_component(
        ItemComponent::CustomName(r#"{"text":"Server Selector"}"#.to_string()),
    ));

    // 1.8.9 (47): OpenScreen u8 window + "minecraft:chest" + json + u8 27; ContainerSetContent i16 len; legacy click
    let v47 = ver(47);
    let open47 =
        encode_open_screen(v47, 3, 3, "Selector", r#"{"text":"Selector"}"#).expect("open 47");
    assert_eq!(open47.id(), 0x2D);
    let mut o47 = open47.payload().as_ref();
    assert_eq!(read_u8(&mut o47), 3);
    assert_eq!(read_string(&mut o47, 64).expect("type"), "minecraft:chest");
    assert_eq!(
        read_string(&mut o47, 128).expect("title"),
        r#"{"text":"Selector"}"#
    );
    assert_eq!(read_u8(&mut o47), 27);
    assert!(o47.is_empty());

    let content47 = encode_container_set_content(v47, 3, 1, &slots).expect("content 47");
    assert_eq!(content47.id(), 0x30);
    let mut c47 = content47.payload().as_ref();
    assert_eq!(read_u8(&mut c47), 3);
    assert_eq!(read_i16(&mut c47), 27);

    let mut click47 = Vec::new();
    click47.push(3u8); // window_id
    click47.extend_from_slice(&13i16.to_be_bytes()); // slot
    click47.push(0u8); // button
    click47.extend_from_slice(&1i16.to_be_bytes()); // action_num
    click47.push(0u8); // mode (i8 in 1.8)
    click47.extend_from_slice(&(-1i16).to_be_bytes()); // empty slot in 1.8
    assert_eq!(
        decode_inbound_packet(
            PacketRegistry::serverbound_container_click(47),
            &click47,
            v47
        )
        .expect("click47"),
        LimboInboundPacket::ContainerClick {
            window_id: 3,
            state_id: 0,
            slot: 13,
            button: 0,
            mode: 0,
        }
    );

    // 1.20.4 (765): OpenScreen VarInt window + MenuType(2) + NBT; ContainerSetContent u8 + state_id + VarInt count + carried
    let v765 = ver(765);
    let open765 =
        encode_open_screen(v765, 2, 3, "Selector", r#"{"text":"Selector"}"#).expect("open 765");
    assert_eq!(open765.id(), 0x31);
    let mut o765 = open765.payload().as_ref();
    assert_eq!(read_varint(&mut o765).expect("wid"), 2);
    assert_eq!(read_varint(&mut o765).expect("menu"), 2); // 3 rows -> generic_9x3 = index 2
    assert_eq!(read_u8(&mut o765), 0x0A); // AnonymousNBT

    let content765 = encode_container_set_content(v765, 2, 4, &slots).expect("content 765");
    assert_eq!(content765.id(), 0x13);
    let mut c765 = content765.payload().as_ref();
    assert_eq!(read_u8(&mut c765), 2);
    assert_eq!(read_varint(&mut c765).expect("state"), 4);
    assert_eq!(read_varint(&mut c765).expect("count"), 27);

    let mut click765 = Vec::new();
    click765.push(2u8); // window_id u8 (< 768)
    write_varint(&mut click765, 4); // state_id
    click765.extend_from_slice(&13i16.to_be_bytes()); // slot
    click765.push(1u8); // button (right click)
    write_varint(&mut click765, 1); // mode (QUICK_MOVE)
    write_varint(&mut click765, 1); // 1 changed slot
    click765.extend_from_slice(&13i16.to_be_bytes());
    click765.push(1u8); // present
    write_varint(&mut click765, 345); // compass
    click765.push(1u8); // count
    click765.push(0u8); // empty NBT
    click765.push(0u8); // empty carried_item
    assert_eq!(
        decode_inbound_packet(
            PacketRegistry::serverbound_container_click(765),
            &click765,
            v765
        )
        .expect("click765"),
        LimboInboundPacket::ContainerClick {
            window_id: 2,
            state_id: 4,
            slot: 13,
            button: 1,
            mode: 1,
        }
    );

    // 26.3 (777): OpenScreen + Content (VarInt window_id!) + Close + Click (HashedStack with components)
    let v777 = ver(777);
    let open777 = encode_open_screen(v777, 5, 3, "Menu", r#"{"text":"Menu"}"#).expect("open 777");
    assert_eq!(open777.id(), 0x3C);
    let content777 = encode_container_set_content(v777, 5, 9, &slots).expect("content 777");
    assert_eq!(content777.id(), 0x12);
    let mut c777 = content777.payload().as_ref();
    assert_eq!(read_varint(&mut c777).expect("wid varint"), 5);
    assert_eq!(read_varint(&mut c777).expect("state"), 9);
    assert_eq!(read_varint(&mut c777).expect("count"), 27);

    let close777 = encode_container_close(v777, 5);
    assert_eq!(close777.id(), 0x11);
    let mut cl777 = close777.payload().as_ref();
    assert_eq!(read_varint(&mut cl777).expect("close wid"), 5);
    assert!(cl777.is_empty());

    let mut click777 = Vec::new();
    write_varint(&mut click777, 5); // window_id VarInt (>= 768)
    write_varint(&mut click777, 9); // state_id
    click777.extend_from_slice(&13i16.to_be_bytes()); // slot
    click777.push(0u8); // button
    write_varint(&mut click777, 0); // mode (PICKUP)
    write_varint(&mut click777, 1); // changed_slots length = 1
    click777.extend_from_slice(&13i16.to_be_bytes()); // slot index
    click777.push(1u8); // HashedStack present = true
    write_varint(&mut click777, 840); // item_id
    write_varint(&mut click777, 1); // count
    write_varint(&mut click777, 1); // added components = 1
    write_varint(&mut click777, 5); // component type id
    click777.extend_from_slice(&0x12345678i32.to_be_bytes()); // crc32 hash
    write_varint(&mut click777, 0); // removed components = 0
    click777.push(0u8); // carried_item = empty HashedStack
    assert_eq!(
        decode_inbound_packet(
            PacketRegistry::serverbound_container_click(777),
            &click777,
            v777
        )
        .expect("click777"),
        LimboInboundPacket::ContainerClick {
            window_id: 5,
            state_id: 9,
            slot: 13,
            button: 0,
            mode: 0,
        }
    );

    // Malformed HashedStack must fail cleanly without panicking.
    let mut bad777 = Vec::new();
    write_varint(&mut bad777, 5);
    write_varint(&mut bad777, 9);
    bad777.extend_from_slice(&13i16.to_be_bytes());
    bad777.push(0);
    write_varint(&mut bad777, 0);
    write_varint(&mut bad777, 1);
    bad777.extend_from_slice(&13i16.to_be_bytes());
    bad777.push(7); // invalid boolean
    assert!(decode_inbound_packet(
        PacketRegistry::serverbound_container_click(777),
        &bad777,
        v777
    )
    .is_err());
}
