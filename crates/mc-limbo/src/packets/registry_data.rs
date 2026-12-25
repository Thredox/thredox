use mc_protocol::nbt::{
    encode_anonymous_nbt, encode_nbt_compound, NbtTag, TAG_COMPOUND, TAG_STRING,
};
use mc_protocol::{write_string, write_varint, PacketRegistry, RawPacket};

use crate::error::LimboResult;
use crate::mapping::all_biomes;
pub use crate::packets::registry_legacy::build_dimension_element;
use crate::packets::registry_legacy::{
    build_biome_element, build_biome_registry_list, build_chat_types, build_dimension_kv,
    build_dimension_registry_list, chat_type_119, chat_type_1191, wrap_registry,
};
use crate::packets::registry_modern::{build_damage_types, damage_type_names};
use crate::packets::registry_variants::add_1_21_5_plus_registries;
use crate::packets::tags_modern::{
    append_modern_tag_sections, build_damage_type_tags, build_timeline_tags, TagSection,
};
use crate::types::WorldVersion;
use crate::world::VirtualWorld;

/// Builds the full registry codec NBT compound used by `1.16`–`1.20.4` `JoinGame` / `RegistryData`.
pub fn build_legacy_registry_codec(
    world: &VirtualWorld,
    version: WorldVersion,
) -> Vec<(String, NbtTag)> {
    let dim_entries = build_dimension_registry_list(world, version);
    if version.protocol() < 751 {
        return vec![(
            "dimension".to_string(),
            NbtTag::List(TAG_COMPOUND, dim_entries),
        )];
    }

    let mut codec = vec![
        (
            "minecraft:dimension_type".to_string(),
            wrap_registry("minecraft:dimension_type", dim_entries),
        ),
        (
            "minecraft:worldgen/biome".to_string(),
            wrap_registry(
                "minecraft:worldgen/biome",
                build_biome_registry_list(version),
            ),
        ),
    ];

    if version.protocol() >= 759 {
        codec.push((
            "minecraft:chat_type".to_string(),
            wrap_registry("minecraft:chat_type", build_chat_types(version)),
        ));
    }
    if version.protocol() >= 762 {
        codec.push((
            "minecraft:damage_type".to_string(),
            wrap_registry("minecraft:damage_type", build_damage_types(version)),
        ));
    }
    codec
}

/// Encodes `Clientbound SelectKnownPacks` for `1.20.5+` Configuration phase.
pub fn encode_known_packs(
    packs: &[(&str, &str, &str)],
    version: WorldVersion,
) -> Option<RawPacket> {
    let packet_id = PacketRegistry::clientbound_select_known_packs(version.protocol())?;
    let mut payload = Vec::with_capacity(64);
    write_varint(&mut payload, packs.len() as i32);
    for &(ns, id, ver) in packs {
        write_string(&mut payload, ns);
        write_string(&mut payload, id);
        write_string(&mut payload, ver);
    }
    Some(RawPacket::new(packet_id, payload))
}

/// Encodes Configuration `RegistryData` packets for `1.20.2`–`26.3`.
pub fn encode_registry_data_packets(
    world: &VirtualWorld,
    version: WorldVersion,
) -> LimboResult<Vec<RawPacket>> {
    if !version.has_configuration_state() {
        return Ok(Vec::new());
    }
    let packet_id = PacketRegistry::clientbound_registry_data(version.protocol());

    if !version.uses_per_registry_data() {
        let codec = build_legacy_registry_codec(world, version);
        return Ok(vec![RawPacket::new(
            packet_id,
            encode_nbt_compound(&codec, false),
        )]);
    }

    let dim_entries = build_dimension_kv(world, version);
    let mut registries: Vec<(&str, Vec<(&str, NbtTag)>)> = Vec::new();

    let biomes = all_biomes()
        .iter()
        .map(|b| (b.key, NbtTag::Compound(build_biome_element(b, version))))
        .collect();
    registries.push(("minecraft:worldgen/biome", biomes));

    let chat_types = if version.protocol() >= 760 {
        vec![("minecraft:chat", chat_type_1191())]
    } else {
        vec![("minecraft:chat", chat_type_119())]
    };
    registries.push(("minecraft:chat_type", chat_types));

    let damage_entries = damage_type_names(version)
        .into_iter()
        .map(|(name, msg_id, scaling)| {
            (
                name,
                NbtTag::Compound(vec![
                    ("scaling".to_string(), NbtTag::String(scaling.to_string())),
                    ("exhaustion".to_string(), NbtTag::Float(0.1)),
                    ("message_id".to_string(), NbtTag::String(msg_id.to_string())),
                ]),
            )
        })
        .collect();
    registries.push(("minecraft:damage_type", damage_entries));

    if version.protocol() >= 767 {
        registries.push((
            "minecraft:painting_variant",
            vec![(
                "minecraft:alban",
                NbtTag::Compound(vec![
                    ("width".to_string(), NbtTag::Int(1)),
                    ("height".to_string(), NbtTag::Int(1)),
                    (
                        "asset_id".to_string(),
                        NbtTag::String("minecraft:alban".to_string()),
                    ),
                ]),
            )],
        ));

        if version.protocol() >= 770 {
            add_1_21_5_plus_registries(&mut registries, version);
        } else {
            let legacy_wolves = crate::packets::registry_variants::WOLF_VARIANTS
                .into_iter()
                .map(|(reg_key, stem, biome)| {
                    (
                        reg_key,
                        NbtTag::Compound(vec![
                            (
                                "wild_texture".to_string(),
                                NbtTag::String(format!("minecraft:entity/wolf/{stem}")),
                            ),
                            (
                                "tame_texture".to_string(),
                                NbtTag::String(format!("minecraft:entity/wolf/{stem}_tame")),
                            ),
                            (
                                "angry_texture".to_string(),
                                NbtTag::String(format!("minecraft:entity/wolf/{stem}_angry")),
                            ),
                            (
                                "biomes".to_string(),
                                NbtTag::List(TAG_STRING, vec![NbtTag::String(biome.to_string())]),
                            ),
                        ]),
                    )
                })
                .collect();
            registries.push(("minecraft:wolf_variant", legacy_wolves));
        }
    }

    let mut packets = Vec::with_capacity(registries.len() + 1);
    packets.push(encode_registry_packet(
        packet_id,
        "minecraft:dimension_type",
        dim_entries.iter().map(|(name, tag)| (name.as_str(), tag)),
    ));
    for (registry_id, entries) in &registries {
        packets.push(encode_registry_packet(
            packet_id,
            registry_id,
            entries.iter().map(|(name, tag)| (*name, tag)),
        ));
    }

    Ok(packets)
}

fn encode_registry_packet<'a>(
    packet_id: i32,
    registry_id: &str,
    entries: impl IntoIterator<Item = (&'a str, &'a NbtTag)>,
) -> RawPacket {
    let mut payload = Vec::with_capacity(256);
    write_string(&mut payload, registry_id);
    let collected: Vec<(&'a str, &'a NbtTag)> = entries.into_iter().collect();
    write_varint(&mut payload, collected.len() as i32);
    for (entry_name, tag) in collected {
        write_string(&mut payload, entry_name);
        payload.push(1);
        payload.extend_from_slice(&encode_anonymous_nbt(tag));
    }
    RawPacket::new(packet_id, payload)
}

/// Encodes `Clientbound UpdateTags` in Configuration (`1.20.2+`) or Play (`1.13+`) state.
pub fn encode_update_tags(version: WorldVersion, config_phase: bool) -> Option<RawPacket> {
    let packet_id = if config_phase {
        if !version.has_configuration_state() {
            return None;
        }
        PacketRegistry::clientbound_update_tags_config(version.protocol())
    } else {
        PacketRegistry::clientbound_update_tags_play(version.protocol())?
    };

    let water_tags = vec![
        ("minecraft:water", vec![1, 2]),
        ("minecraft:lava", vec![3, 4]),
    ];
    let netherrack_ids: Vec<i32> =
        crate::mapping::block_registry_id_for_version("minecraft:netherrack", version)
            .into_iter()
            .collect();
    let block_tags = vec![
        ("minecraft:infiniburn_overworld", netherrack_ids.clone()),
        ("minecraft:infiniburn_nether", netherrack_ids.clone()),
        ("minecraft:infiniburn_end", netherrack_ids),
        ("minecraft:climbable", vec![]),
    ];
    let item_tags: Vec<(&str, Vec<i32>)> = vec![("minecraft:coals", vec![])];
    let entity_tags: Vec<(&str, Vec<i32>)> = Vec::new();

    let mut payload = Vec::with_capacity(256);
    if version.protocol() >= 755 {
        let mut sections: Vec<TagSection<'_>> = if version.uses_fluid_count_in_section() {
            Vec::with_capacity(16)
        } else {
            let mut base = vec![
                ("minecraft:block", block_tags),
                ("minecraft:item", item_tags),
                ("minecraft:fluid", water_tags),
                ("minecraft:entity_type", entity_tags),
            ];
            if version.uses_per_registry_data() {
                base.push(("minecraft:damage_type", build_damage_type_tags(version)));
            }
            if version.protocol() >= 774 {
                base.push(("minecraft:timeline", build_timeline_tags()));
            }
            base
        };
        if version.uses_fluid_count_in_section() {
            append_modern_tag_sections(&mut sections, version);
        }
        write_varint(&mut payload, sections.len() as i32);
        for (registry_name, entries) in &sections {
            write_string(&mut payload, registry_name);
            write_tag_group(&mut payload, entries);
        }
    } else {
        write_tag_group(&mut payload, &block_tags);
        write_tag_group(&mut payload, &item_tags);
        write_tag_group(&mut payload, &water_tags);
        if version.protocol() >= 477 {
            write_tag_group(&mut payload, &entity_tags);
        }
    }

    Some(RawPacket::new(packet_id, payload))
}

/// Encodes `Clientbound FinishConfiguration` (`1.20.2+`).
pub fn encode_finish_configuration(version: WorldVersion) -> Option<RawPacket> {
    if !version.has_configuration_state() {
        return None;
    }
    let packet_id = PacketRegistry::clientbound_finish_configuration(version.protocol());
    Some(RawPacket::new(packet_id, Vec::new()))
}

fn write_tag_group(buf: &mut Vec<u8>, entries: &[(&str, Vec<i32>)]) {
    write_varint(buf, entries.len() as i32);
    for (tag_name, ids) in entries {
        write_string(buf, tag_name);
        write_varint(buf, ids.len() as i32);
        for &id in ids {
            write_varint(buf, id);
        }
    }
}
