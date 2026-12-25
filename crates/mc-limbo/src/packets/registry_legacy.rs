use mc_protocol::nbt::{NbtTag, TAG_COMPOUND, TAG_STRING};

use crate::mapping::{all_biomes, BiomeEntry};
use crate::types::{Dimension, WorldVersion};
use crate::world::VirtualWorld;

/// Builds a single dimension element NBT compound for `1.16`–`26.3`.
pub fn build_dimension_element(
    dim: &Dimension,
    min_y: i32,
    height: i32,
    version: WorldVersion,
) -> Vec<(String, NbtTag)> {
    let infiniburn = if version.protocol() >= 758 {
        match dim {
            Dimension::Nether => "#minecraft:infiniburn_nether",
            Dimension::TheEnd => "#minecraft:infiniburn_end",
            _ => "#minecraft:infiniburn_overworld",
        }
    } else {
        match dim {
            Dimension::Nether => "minecraft:infiniburn_nether",
            Dimension::TheEnd => "minecraft:infiniburn_end",
            _ => "minecraft:infiniburn_overworld",
        }
    };

    // Pre-1.18 (< 757) clients use 16-section Y = 0..256 chunks (`column_biomes_1024`,
    // 16-bit bitmask, and 0..256 heightmaps), so DimensionType must match that window.
    let (eff_min_y, eff_height) = if !version.uses_chunk_with_light() {
        (0, 256)
    } else {
        (min_y, height)
    };

    let key = dim.key();
    let is_nether_like = matches!(dim, Dimension::Nether) || key == "minecraft:the_nether";
    let is_end_like = matches!(dim, Dimension::TheEnd) || key == "minecraft:the_end";
    let is_overworld_like = !is_nether_like && !is_end_like;
    let vanilla_effects = if is_nether_like {
        "minecraft:the_nether"
    } else if is_end_like {
        "minecraft:the_end"
    } else {
        "minecraft:overworld"
    };

    let mut entries = vec![
        (
            "natural".to_string(),
            NbtTag::Byte(i8::from(is_overworld_like && dim.has_skylight())),
        ),
        ("ambient_light".to_string(), NbtTag::Float(0.0)),
        ("shrunk".to_string(), NbtTag::Byte(0)),
        (
            "ultrawarm".to_string(),
            NbtTag::Byte(i8::from(is_nether_like)),
        ),
        (
            "has_ceiling".to_string(),
            NbtTag::Byte(i8::from(is_nether_like)),
        ),
        (
            "has_skylight".to_string(),
            NbtTag::Byte(i8::from(dim.has_skylight())),
        ),
        ("piglin_safe".to_string(), NbtTag::Byte(0)),
        (
            "bed_works".to_string(),
            NbtTag::Byte(i8::from(is_overworld_like)),
        ),
        ("respawn_anchor_works".to_string(), NbtTag::Byte(0)),
        ("has_raids".to_string(), NbtTag::Byte(0)),
        ("logical_height".to_string(), NbtTag::Int(eff_height)),
        (
            "infiniburn".to_string(),
            NbtTag::String(infiniburn.to_string()),
        ),
        (
            "coordinate_scale".to_string(),
            NbtTag::Double(if is_nether_like { 8.0 } else { 1.0 }),
        ),
        (
            "effects".to_string(),
            NbtTag::String(vanilla_effects.to_string()),
        ),
        ("min_y".to_string(), NbtTag::Int(eff_min_y)),
        ("height".to_string(), NbtTag::Int(eff_height)),
        (
            "monster_spawn_block_light_limit".to_string(),
            NbtTag::Int(0),
        ),
        ("monster_spawn_light_level".to_string(), NbtTag::Int(0)),
    ];

    if let Some(fixed) = dim.fixed_time() {
        entries.push(("fixed_time".to_string(), NbtTag::Long(fixed)));
    }

    if version.protocol() >= 774 {
        let mut attrs = match dim {
            Dimension::Nether => vec![
                (
                    "minecraft:gameplay/sky_light_level".to_string(),
                    NbtTag::Float(4.0),
                ),
                (
                    "minecraft:visual/fog_end_distance".to_string(),
                    NbtTag::Float(96.0),
                ),
                (
                    "minecraft:visual/fog_start_distance".to_string(),
                    NbtTag::Float(10.0),
                ),
                (
                    "minecraft:visual/sky_light_color".to_string(),
                    NbtTag::String("#7a7aff".to_string()),
                ),
            ],
            Dimension::TheEnd => vec![
                (
                    "minecraft:visual/fog_color".to_string(),
                    NbtTag::String("#181318".to_string()),
                ),
                (
                    "minecraft:visual/sky_color".to_string(),
                    NbtTag::String("#000000".to_string()),
                ),
                (
                    "minecraft:visual/sky_light_color".to_string(),
                    NbtTag::String("#e580ff".to_string()),
                ),
            ],
            _ => vec![
                (
                    "minecraft:visual/cloud_color".to_string(),
                    NbtTag::String("#ccffffff".to_string()),
                ),
                (
                    "minecraft:visual/cloud_height".to_string(),
                    NbtTag::Float(192.33),
                ),
                (
                    "minecraft:visual/fog_color".to_string(),
                    NbtTag::String("#c0d8ff".to_string()),
                ),
                (
                    "minecraft:visual/sky_color".to_string(),
                    NbtTag::String("#78a7ff".to_string()),
                ),
            ],
        };
        if matches!(dim, Dimension::Nether) {
            entries.push((
                "cardinal_light".to_string(),
                NbtTag::String("nether".to_string()),
            ));
            entries.push(("skybox".to_string(), NbtTag::String("none".to_string())));
        } else if matches!(dim, Dimension::TheEnd) {
            entries.push(("skybox".to_string(), NbtTag::String("end".to_string())));
        }
        if version.uses_fluid_count_in_section() {
            let ambient = match dim {
                Dimension::Nether => "#302821",
                Dimension::TheEnd => "#3f473f",
                _ => "#0a0a0a",
            };
            attrs.push((
                "minecraft:visual/ambient_light_color".to_string(),
                NbtTag::String(ambient.to_string()),
            ));
        }
        entries.push(("attributes".to_string(), NbtTag::Compound(attrs)));
    }

    if version.uses_fluid_count_in_section() {
        match dim {
            Dimension::Overworld | Dimension::Custom { .. } => {
                entries.push((
                    "timelines".to_string(),
                    NbtTag::String("minecraft:day".to_string()),
                ));
                entries.push((
                    "default_clock".to_string(),
                    NbtTag::String("minecraft:overworld".to_string()),
                ));
                entries.push(("has_ender_dragon_fight".to_string(), NbtTag::Byte(0)));
            }
            Dimension::Nether => {
                entries.push(("has_ender_dragon_fight".to_string(), NbtTag::Byte(0)));
            }
            Dimension::TheEnd => {
                entries.push((
                    "default_clock".to_string(),
                    NbtTag::String("minecraft:overworld".to_string()),
                ));
                entries.push(("has_ender_dragon_fight".to_string(), NbtTag::Byte(1)));
            }
        }
    }

    entries
}

pub(crate) fn dimension_registry_index(dim: &Dimension) -> i32 {
    match dim.key() {
        "minecraft:overworld" => 0,
        "minecraft:the_nether" => 1,
        "minecraft:the_end" => 2,
        _ => 3,
    }
}

pub(crate) fn build_dimension_kv(
    world: &VirtualWorld,
    version: WorldVersion,
) -> Vec<(String, NbtTag)> {
    let primary = world.dimension();
    let custom_key = primary.key();
    let ow_dim = if custom_key == "minecraft:overworld" {
        primary
    } else {
        &Dimension::Overworld
    };
    let ow_bounds = if custom_key == "minecraft:overworld" {
        (world.min_y(), world.height())
    } else {
        (
            Dimension::Overworld.default_min_y(),
            Dimension::Overworld.default_height(),
        )
    };
    let nether_dim = if custom_key == "minecraft:the_nether" {
        primary
    } else {
        &Dimension::Nether
    };
    let nether_bounds = if custom_key == "minecraft:the_nether" {
        (world.min_y(), world.height())
    } else {
        (
            Dimension::Nether.default_min_y(),
            Dimension::Nether.default_height(),
        )
    };
    let end_dim = if custom_key == "minecraft:the_end" {
        primary
    } else {
        &Dimension::TheEnd
    };
    let end_bounds = if custom_key == "minecraft:the_end" {
        (world.min_y(), world.height())
    } else {
        (
            Dimension::TheEnd.default_min_y(),
            Dimension::TheEnd.default_height(),
        )
    };

    let mut entries = vec![
        (
            "minecraft:overworld".to_string(),
            NbtTag::Compound(build_dimension_element(
                ow_dim,
                ow_bounds.0,
                ow_bounds.1,
                version,
            )),
        ),
        (
            "minecraft:the_nether".to_string(),
            NbtTag::Compound(build_dimension_element(
                nether_dim,
                nether_bounds.0,
                nether_bounds.1,
                version,
            )),
        ),
        (
            "minecraft:the_end".to_string(),
            NbtTag::Compound(build_dimension_element(
                end_dim,
                end_bounds.0,
                end_bounds.1,
                version,
            )),
        ),
    ];

    if !matches!(
        custom_key,
        "minecraft:overworld" | "minecraft:the_nether" | "minecraft:the_end"
    ) {
        entries.push((
            custom_key.to_string(),
            NbtTag::Compound(build_dimension_element(
                primary,
                world.min_y(),
                world.height(),
                version,
            )),
        ));
    }

    entries
}

pub(crate) fn build_dimension_registry_list(
    world: &VirtualWorld,
    version: WorldVersion,
) -> Vec<NbtTag> {
    build_dimension_kv(world, version)
        .into_iter()
        .enumerate()
        .map(|(idx, (name, element))| {
            if version.protocol() >= 751 {
                NbtTag::Compound(vec![
                    ("name".to_string(), NbtTag::String(name)),
                    ("id".to_string(), NbtTag::Int(idx as i32)),
                    ("element".to_string(), element),
                ])
            } else if let NbtTag::Compound(mut fields) = element {
                fields.push(("name".to_string(), NbtTag::String(name)));
                NbtTag::Compound(fields)
            } else {
                element
            }
        })
        .collect()
}

pub(crate) fn build_biome_registry_list(version: WorldVersion) -> Vec<NbtTag> {
    all_biomes()
        .iter()
        .map(|b| {
            let wire_id = if version.uses_chunk_with_light() {
                b.modern_id as i32
            } else {
                b.legacy_id
            };
            NbtTag::Compound(vec![
                ("name".to_string(), NbtTag::String(b.key.to_string())),
                ("id".to_string(), NbtTag::Int(wire_id)),
                (
                    "element".to_string(),
                    NbtTag::Compound(build_biome_element(b, version)),
                ),
            ])
        })
        .collect()
}

pub(crate) fn build_biome_element(b: &BiomeEntry, version: WorldVersion) -> Vec<(String, NbtTag)> {
    let mut effects = vec![
        ("sky_color".to_string(), NbtTag::Int(b.sky_color)),
        (
            "water_fog_color".to_string(),
            NbtTag::Int(b.water_fog_color),
        ),
        ("fog_color".to_string(), NbtTag::Int(b.fog_color)),
        ("water_color".to_string(), NbtTag::Int(b.water_color)),
        (
            "mood_sound".to_string(),
            NbtTag::Compound(vec![
                ("tick_delay".to_string(), NbtTag::Int(6000)),
                ("offset".to_string(), NbtTag::Double(2.0)),
                (
                    "sound".to_string(),
                    NbtTag::String(b.mood_sound.to_string()),
                ),
                ("block_search_extent".to_string(), NbtTag::Int(8)),
            ]),
        ),
    ];
    if let Some(fc) = b.foliage_color {
        effects.push(("foliage_color".to_string(), NbtTag::Int(fc)));
    }
    if let Some(gcm) = b.grass_color_modifier {
        effects.push((
            "grass_color_modifier".to_string(),
            NbtTag::String(gcm.to_string()),
        ));
    }

    let mut fields = vec![
        ("depth".to_string(), NbtTag::Float(b.depth)),
        ("temperature".to_string(), NbtTag::Float(b.temperature)),
        ("scale".to_string(), NbtTag::Float(b.scale)),
        ("downfall".to_string(), NbtTag::Float(b.downfall)),
        (
            "category".to_string(),
            NbtTag::String(b.category.to_string()),
        ),
        ("effects".to_string(), NbtTag::Compound(effects)),
    ];
    if version.protocol() < 762 {
        fields.push((
            "precipitation".to_string(),
            NbtTag::String(if b.has_precipitation { "rain" } else { "none" }.to_string()),
        ));
    } else {
        fields.push((
            "has_precipitation".to_string(),
            NbtTag::Byte(i8::from(b.has_precipitation)),
        ));
    }
    fields
}

pub(crate) fn wrap_registry(type_id: &str, values: Vec<NbtTag>) -> NbtTag {
    NbtTag::Compound(vec![
        ("type".to_string(), NbtTag::String(type_id.to_string())),
        ("value".to_string(), NbtTag::List(TAG_COMPOUND, values)),
    ])
}

pub(crate) fn chat_type_119() -> NbtTag {
    NbtTag::Compound(vec![
        (
            "chat".to_string(),
            NbtTag::Compound(vec![(
                "decoration".to_string(),
                NbtTag::Compound(vec![
                    (
                        "translation_key".to_string(),
                        NbtTag::String("chat.type.text".to_string()),
                    ),
                    ("style".to_string(), NbtTag::Compound(Vec::new())),
                    (
                        "parameters".to_string(),
                        NbtTag::List(
                            TAG_STRING,
                            vec![
                                NbtTag::String("sender".to_string()),
                                NbtTag::String("content".to_string()),
                            ],
                        ),
                    ),
                ]),
            )]),
        ),
        (
            "narration".to_string(),
            NbtTag::Compound(vec![
                ("priority".to_string(), NbtTag::String("chat".to_string())),
                (
                    "decoration".to_string(),
                    NbtTag::Compound(vec![
                        (
                            "translation_key".to_string(),
                            NbtTag::String("chat.type.text.narrate".to_string()),
                        ),
                        ("style".to_string(), NbtTag::Compound(Vec::new())),
                        (
                            "parameters".to_string(),
                            NbtTag::List(
                                TAG_STRING,
                                vec![
                                    NbtTag::String("sender".to_string()),
                                    NbtTag::String("content".to_string()),
                                ],
                            ),
                        ),
                    ]),
                ),
            ]),
        ),
    ])
}

pub(crate) fn chat_type_1191() -> NbtTag {
    NbtTag::Compound(vec![
        (
            "chat".to_string(),
            NbtTag::Compound(vec![
                (
                    "translation_key".to_string(),
                    NbtTag::String("chat.type.text".to_string()),
                ),
                (
                    "parameters".to_string(),
                    NbtTag::List(
                        TAG_STRING,
                        vec![
                            NbtTag::String("sender".to_string()),
                            NbtTag::String("content".to_string()),
                        ],
                    ),
                ),
            ]),
        ),
        (
            "narration".to_string(),
            NbtTag::Compound(vec![
                (
                    "translation_key".to_string(),
                    NbtTag::String("chat.type.text.narrate".to_string()),
                ),
                (
                    "parameters".to_string(),
                    NbtTag::List(
                        TAG_STRING,
                        vec![
                            NbtTag::String("sender".to_string()),
                            NbtTag::String("content".to_string()),
                        ],
                    ),
                ),
            ]),
        ),
    ])
}

pub(crate) fn build_chat_types(version: WorldVersion) -> Vec<NbtTag> {
    let elem = if version.protocol() >= 760 {
        chat_type_1191()
    } else {
        chat_type_119()
    };
    vec![NbtTag::Compound(vec![
        (
            "name".to_string(),
            NbtTag::String("minecraft:chat".to_string()),
        ),
        (
            "id".to_string(),
            NbtTag::Int(if version.protocol() >= 760 { 1 } else { 0 }),
        ),
        ("element".to_string(), elem),
    ])]
}
