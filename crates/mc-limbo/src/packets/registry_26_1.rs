use mc_protocol::nbt::{NbtTag, TAG_COMPOUND};

use super::registry_variants::sound_variant_tag;
use crate::types::WorldVersion;

pub(crate) fn add_26_1_plus_registries(
    registries: &mut Vec<(&'static str, Vec<(&'static str, NbtTag)>)>,
    version: WorldVersion,
) {
    registries.push((
        "minecraft:world_clock",
        vec![
            ("minecraft:overworld", NbtTag::Compound(Vec::new())),
            ("minecraft:the_end", NbtTag::Compound(Vec::new())),
        ],
    ));

    registries.push((
        "minecraft:pig_sound_variant",
        vec![(
            "minecraft:classic",
            sound_variant_tag(
                &[
                    ("ambient_sound", "minecraft:entity.pig.ambient"),
                    ("death_sound", "minecraft:entity.pig.death"),
                    ("eat_sound", "minecraft:entity.pig.eat"),
                    ("hurt_sound", "minecraft:entity.pig.hurt"),
                    ("step_sound", "minecraft:entity.pig.step"),
                ],
                &[
                    ("ambient_sound", "minecraft:entity.baby_pig.ambient"),
                    ("death_sound", "minecraft:entity.baby_pig.death"),
                    ("eat_sound", "minecraft:entity.baby_pig.eat"),
                    ("hurt_sound", "minecraft:entity.baby_pig.hurt"),
                    ("step_sound", "minecraft:entity.baby_pig.step"),
                ],
            ),
        )],
    ));

    registries.push((
        "minecraft:cat_sound_variant",
        vec![(
            "minecraft:classic",
            sound_variant_tag(
                &[
                    ("ambient_sound", "minecraft:entity.cat.ambient"),
                    ("beg_for_food_sound", "minecraft:entity.cat.beg_for_food"),
                    ("death_sound", "minecraft:entity.cat.death"),
                    ("eat_sound", "minecraft:entity.cat.eat"),
                    ("hiss_sound", "minecraft:entity.cat.hiss"),
                    ("hurt_sound", "minecraft:entity.cat.hurt"),
                    ("purr_sound", "minecraft:entity.cat.purr"),
                    ("purreow_sound", "minecraft:entity.cat.purreow"),
                    ("stray_ambient_sound", "minecraft:entity.cat.stray_ambient"),
                ],
                &[
                    ("ambient_sound", "minecraft:entity.baby_cat.ambient"),
                    (
                        "beg_for_food_sound",
                        "minecraft:entity.baby_cat.beg_for_food",
                    ),
                    ("death_sound", "minecraft:entity.baby_cat.death"),
                    ("eat_sound", "minecraft:entity.baby_cat.eat"),
                    ("hiss_sound", "minecraft:entity.baby_cat.hiss"),
                    ("hurt_sound", "minecraft:entity.baby_cat.hurt"),
                    ("purr_sound", "minecraft:entity.baby_cat.purr"),
                    ("purreow_sound", "minecraft:entity.baby_cat.purreow"),
                    (
                        "stray_ambient_sound",
                        "minecraft:entity.baby_cat.stray_ambient",
                    ),
                ],
            ),
        )],
    ));

    registries.push((
        "minecraft:cow_sound_variant",
        vec![(
            "minecraft:classic",
            NbtTag::Compound(vec![
                (
                    "ambient_sound".to_string(),
                    NbtTag::String("minecraft:entity.cow.ambient".to_string()),
                ),
                (
                    "death_sound".to_string(),
                    NbtTag::String("minecraft:entity.cow.death".to_string()),
                ),
                (
                    "hurt_sound".to_string(),
                    NbtTag::String("minecraft:entity.cow.hurt".to_string()),
                ),
                (
                    "step_sound".to_string(),
                    NbtTag::String("minecraft:entity.cow.step".to_string()),
                ),
            ]),
        )],
    ));

    registries.push((
        "minecraft:chicken_sound_variant",
        vec![(
            "minecraft:classic",
            sound_variant_tag(
                &[
                    ("ambient_sound", "minecraft:entity.chicken.ambient"),
                    ("death_sound", "minecraft:entity.chicken.death"),
                    ("hurt_sound", "minecraft:entity.chicken.hurt"),
                    ("step_sound", "minecraft:entity.chicken.step"),
                ],
                &[
                    ("ambient_sound", "minecraft:entity.baby_chicken.ambient"),
                    ("death_sound", "minecraft:entity.baby_chicken.death"),
                    ("hurt_sound", "minecraft:entity.baby_chicken.hurt"),
                    ("step_sound", "minecraft:entity.baby_chicken.step"),
                ],
            ),
        )],
    ));

    const TRIM_MATERIALS: &[(&str, &str)] = &[
        ("amethyst", "#9A5CC6"),
        ("copper", "#B4684D"),
        ("diamond", "#6EECD2"),
        ("emerald", "#11A036"),
        ("gold", "#DEB12D"),
        ("iron", "#ECECEC"),
        ("lapis", "#416E97"),
        ("netherite", "#625859"),
        ("quartz", "#E3D4C4"),
        ("redstone", "#971607"),
        ("resin", "#FC7812"),
    ];
    let trim_entries = TRIM_MATERIALS
        .iter()
        .map(|&(name, color)| {
            let (asset_field, asset_val) = if version.uses_26_3_layout() {
                ("palette_id", format!("trim/{name}"))
            } else {
                ("asset_name", name.to_string())
            };
            let tag = NbtTag::Compound(vec![
                (
                    "description".to_string(),
                    NbtTag::Compound(vec![
                        ("color".to_string(), NbtTag::String(color.to_string())),
                        (
                            "translate".to_string(),
                            NbtTag::String(format!("trim_material.minecraft.{name}")),
                        ),
                    ]),
                ),
                (asset_field.to_string(), NbtTag::String(asset_val)),
            ]);
            (name, tag)
        })
        .collect();
    registries.push(("minecraft:trim_material", trim_entries));

    const JUKEBOX_SONGS: &[(&str, f32, i32)] = &[
        ("11", 71.0, 11),
        ("13", 178.0, 1),
        ("5", 178.0, 15),
        ("blocks", 345.0, 3),
        ("cat", 185.0, 2),
        ("chirp", 185.0, 4),
        ("creator", 176.0, 12),
        ("creator_music_box", 73.0, 11),
        ("far", 174.0, 5),
        ("lava_chicken", 134.0, 9),
        ("mall", 197.0, 6),
        ("mellohi", 96.0, 7),
        ("otherside", 195.0, 14),
        ("pigstep", 149.0, 13),
        ("precipice", 299.0, 13),
        ("relic", 218.0, 14),
        ("stal", 150.0, 8),
        ("strad", 188.0, 9),
        ("tears", 175.0, 10),
        ("wait", 238.0, 12),
        ("ward", 251.0, 10),
        ("bounce", 180.0, 1),
    ];
    let song_entries = JUKEBOX_SONGS
        .iter()
        .map(|&(name, length_in_seconds, comparator_output)| {
            let tag = NbtTag::Compound(vec![
                (
                    "sound_event".to_string(),
                    NbtTag::String(format!("minecraft:music_disc.{name}")),
                ),
                (
                    "description".to_string(),
                    NbtTag::Compound(vec![(
                        "translate".to_string(),
                        NbtTag::String(format!("jukebox_song.minecraft.{name}")),
                    )]),
                ),
                (
                    "length_in_seconds".to_string(),
                    NbtTag::Float(length_in_seconds),
                ),
                (
                    "comparator_output".to_string(),
                    NbtTag::Int(comparator_output),
                ),
            ]);
            (name, tag)
        })
        .collect();
    registries.push(("minecraft:jukebox_song", song_entries));

    const INSTRUMENTS: &[(&str, u8)] = &[
        ("admire_goat_horn", 4),
        ("call_goat_horn", 5),
        ("dream_goat_horn", 7),
        ("feel_goat_horn", 3),
        ("ponder_goat_horn", 0),
        ("seek_goat_horn", 2),
        ("sing_goat_horn", 1),
        ("yearn_goat_horn", 6),
    ];
    let instr_entries = INSTRUMENTS
        .iter()
        .map(|&(name, sound_idx)| {
            let tag = NbtTag::Compound(vec![
                (
                    "sound_event".to_string(),
                    NbtTag::String(format!("minecraft:item.goat_horn.sound.{sound_idx}")),
                ),
                ("range".to_string(), NbtTag::Float(256.0)),
                ("use_duration".to_string(), NbtTag::Float(7.0)),
                (
                    "description".to_string(),
                    NbtTag::Compound(vec![(
                        "translate".to_string(),
                        NbtTag::String(format!("instrument.minecraft.{name}")),
                    )]),
                ),
            ]);
            (name, tag)
        })
        .collect();
    registries.push(("minecraft:instrument", instr_entries));

    if version.uses_26_3_layout() {
        let pots = [
            "angler",
            "archer",
            "arms_up",
            "blade",
            "brewer",
            "burn",
            "danger",
            "explorer",
            "flow",
            "friend",
            "guster",
            "heartbreak",
            "heart",
            "howl",
            "miner",
            "mourner",
            "plenty",
            "prize",
            "scrape",
            "sheaf",
            "shelter",
            "skull",
            "snort",
        ]
        .into_iter()
        .map(|name| {
            (
                name,
                NbtTag::Compound(vec![(
                    "asset_id".to_string(),
                    NbtTag::String(format!("{name}_pottery_pattern")),
                )]),
            )
        })
        .collect();
        registries.push(("minecraft:decorated_pot_pattern", pots));

        let transformer_list = NbtTag::List(
            TAG_COMPOUND,
            vec![NbtTag::Compound(vec![(
                "block_state_provider".to_string(),
                NbtTag::Compound(vec![
                    ("type".to_string(), NbtTag::String("rule_based".to_string())),
                    ("rules".to_string(), NbtTag::List(TAG_COMPOUND, Vec::new())),
                ]),
            )])],
        );
        let transformers = ["axe", "hoe", "shovel"]
            .into_iter()
            .map(|k| (k, transformer_list.clone()))
            .collect();
        registries.push(("minecraft:block_transformer", transformers));

        registries.push((
            "minecraft:test_environment",
            vec![(
                "minecraft:default",
                NbtTag::Compound(vec![
                    (
                        "type".to_string(),
                        NbtTag::String("minecraft:all_of".to_string()),
                    ),
                    (
                        "definitions".to_string(),
                        NbtTag::List(TAG_COMPOUND, Vec::new()),
                    ),
                ]),
            )],
        ));

        registries.push((
            "minecraft:test_instance",
            vec![(
                "minecraft:always_pass",
                NbtTag::Compound(vec![
                    (
                        "type".to_string(),
                        NbtTag::String("minecraft:function".to_string()),
                    ),
                    ("max_ticks".to_string(), NbtTag::Int(1)),
                    (
                        "structure".to_string(),
                        NbtTag::String("minecraft:empty".to_string()),
                    ),
                    (
                        "function".to_string(),
                        NbtTag::String("minecraft:always_pass".to_string()),
                    ),
                    ("required".to_string(), NbtTag::Byte(0)),
                    (
                        "environment".to_string(),
                        NbtTag::String("minecraft:default".to_string()),
                    ),
                    ("setup_ticks".to_string(), NbtTag::Int(1)),
                ]),
            )],
        ));

        let sulfur_archetypes = [
            "minecraft:bouncy",
            "minecraft:explosive",
            "minecraft:fast_flat",
            "minecraft:fast_sliding",
            "minecraft:high_resistance",
            "minecraft:hot",
            "minecraft:light",
            "minecraft:regular",
            "minecraft:slow_bouncy",
            "minecraft:slow_flat",
            "minecraft:slow_sliding",
            "minecraft:sticky",
        ]
        .into_iter()
        .map(|name| {
            let short = name.strip_prefix("minecraft:").unwrap_or(name);
            let tag = NbtTag::Compound(vec![
                (
                    "attribute_modifiers".to_string(),
                    NbtTag::List(TAG_COMPOUND, Vec::new()),
                ),
                (
                    "knockback_modifiers".to_string(),
                    NbtTag::Compound(vec![
                        ("horizontal_power".to_string(), NbtTag::Float(0.4125)),
                        ("vertical_power".to_string(), NbtTag::Float(0.09)),
                    ]),
                ),
                (
                    "sound_settings".to_string(),
                    NbtTag::Compound(vec![
                        ("push_sound_cooldown".to_string(), NbtTag::Float(0.5)),
                        (
                            "hit_sound".to_string(),
                            NbtTag::String("minecraft:entity.sulfur_cube.regular.hit".to_string()),
                        ),
                        (
                            "push_sound_impulse_threshold".to_string(),
                            NbtTag::Float(0.2),
                        ),
                        (
                            "push_sound".to_string(),
                            NbtTag::String("minecraft:entity.sulfur_cube.regular.push".to_string()),
                        ),
                    ]),
                ),
                (
                    "items".to_string(),
                    NbtTag::String(format!("#minecraft:sulfur_cube_archetype/{short}")),
                ),
                ("buoyant".to_string(), NbtTag::Byte(1)),
            ]);
            (name, tag)
        })
        .collect();
        registries.push(("minecraft:sulfur_cube_archetype", sulfur_archetypes));

        let provider_entry = NbtTag::Compound(vec![
            (
                "type".to_string(),
                NbtTag::String("minecraft:weighted".to_string()),
            ),
            (
                "entries".to_string(),
                NbtTag::List(
                    TAG_COMPOUND,
                    vec![NbtTag::Compound(vec![
                        ("weight".to_string(), NbtTag::Int(1)),
                        (
                            "data".to_string(),
                            NbtTag::String("minecraft:stone".to_string()),
                        ),
                    ])],
                ),
            ),
        ]);
        let providers = [
            "minecraft:cave_vines_body",
            "minecraft:cave_vines_head",
            "minecraft:flower_flower_forest",
            "minecraft:flower_meadow",
            "minecraft:flower_plain",
            "minecraft:mangrove_propagule",
            "minecraft:podzol_beneath_tree",
            "minecraft:soil_beneath_tree",
        ]
        .into_iter()
        .map(|k| (k, provider_entry.clone()))
        .collect();
        registries.push(("minecraft:worldgen/block_state_provider", providers));
    }
}
