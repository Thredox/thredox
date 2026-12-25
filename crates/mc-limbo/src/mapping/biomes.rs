use crate::types::{Dimension, WorldVersion};

/// Compact biome descriptor covering legacy wire IDs, modern dense IDs, and registry NBT fields.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiomeEntry {
    pub key: &'static str,
    pub legacy_id: i32,
    pub modern_id: u32,
    pub has_precipitation: bool,
    pub depth: f32,
    pub temperature: f32,
    pub scale: f32,
    pub downfall: f32,
    pub category: &'static str,
    pub sky_color: i32,
    pub water_fog_color: i32,
    pub fog_color: i32,
    pub water_color: i32,
    pub foliage_color: Option<i32>,
    pub grass_color_modifier: Option<&'static str>,
    pub mood_sound: &'static str,
}

/// Canonical compact biome registry ordered sequentially by `modern_id` (`0..N`) so `1.18+`
/// `BiomeStoragePaletted` indices match `RegistryData` without empty padding entries.
pub const BIOMES: &[BiomeEntry] = &[
    BiomeEntry {
        key: "minecraft:plains",
        legacy_id: 1,
        modern_id: 0,
        has_precipitation: true,
        depth: 0.125,
        temperature: 0.8,
        scale: 0.05,
        downfall: 0.4,
        category: "plains",
        sky_color: 7_907_327,
        water_fog_color: 329_011,
        fog_color: 12_638_463,
        water_color: 415_920,
        foliage_color: None,
        grass_color_modifier: None,
        mood_sound: "minecraft:ambient.cave",
    },
    BiomeEntry {
        key: "minecraft:the_void",
        legacy_id: 127,
        modern_id: 1,
        has_precipitation: false,
        depth: 0.1,
        temperature: 0.5,
        scale: 0.2,
        downfall: 0.5,
        category: "none",
        sky_color: 8_103_167,
        water_fog_color: 329_011,
        fog_color: 12_638_463,
        water_color: 415_920,
        foliage_color: None,
        grass_color_modifier: None,
        mood_sound: "minecraft:ambient.cave",
    },
    BiomeEntry {
        key: "minecraft:nether_wastes",
        legacy_id: 8,
        modern_id: 2,
        has_precipitation: false,
        depth: 0.1,
        temperature: 2.0,
        scale: 0.2,
        downfall: 0.0,
        category: "nether",
        sky_color: 7_254_527,
        water_fog_color: 329_011,
        fog_color: 3_344_392,
        water_color: 4_159_204,
        foliage_color: None,
        grass_color_modifier: None,
        mood_sound: "minecraft:ambient.nether_wastes.mood",
    },
    BiomeEntry {
        key: "minecraft:the_end",
        legacy_id: 9,
        modern_id: 3,
        has_precipitation: false,
        depth: 0.1,
        temperature: 0.5,
        scale: 0.2,
        downfall: 0.5,
        category: "the_end",
        sky_color: 0,
        water_fog_color: 329_011,
        fog_color: 10_518_688,
        water_color: 4_159_204,
        foliage_color: None,
        grass_color_modifier: None,
        mood_sound: "minecraft:ambient.cave",
    },
    BiomeEntry {
        key: "minecraft:swamp",
        legacy_id: 6,
        modern_id: 4,
        has_precipitation: true,
        depth: -0.2,
        temperature: 0.8,
        scale: 0.1,
        downfall: 0.9,
        category: "swamp",
        sky_color: 7_907_327,
        water_fog_color: 2_302_743,
        fog_color: 12_638_463,
        water_color: 6_388_580,
        foliage_color: Some(6_975_545),
        grass_color_modifier: Some("swamp"),
        mood_sound: "minecraft:ambient.cave",
    },
    BiomeEntry {
        key: "minecraft:desert",
        legacy_id: 2,
        modern_id: 5,
        has_precipitation: false,
        depth: 0.125,
        temperature: 2.0,
        scale: 0.05,
        downfall: 0.0,
        category: "desert",
        sky_color: 7_254_527,
        water_fog_color: 329_011,
        fog_color: 12_638_463,
        water_color: 415_920,
        foliage_color: None,
        grass_color_modifier: None,
        mood_sound: "minecraft:ambient.cave",
    },
    BiomeEntry {
        key: "minecraft:forest",
        legacy_id: 4,
        modern_id: 6,
        has_precipitation: true,
        depth: 0.1,
        temperature: 0.7,
        scale: 0.2,
        downfall: 0.8,
        category: "forest",
        sky_color: 7_972_607,
        water_fog_color: 329_011,
        fog_color: 12_638_463,
        water_color: 415_920,
        foliage_color: None,
        grass_color_modifier: None,
        mood_sound: "minecraft:ambient.cave",
    },
    BiomeEntry {
        key: "minecraft:taiga",
        legacy_id: 5,
        modern_id: 7,
        has_precipitation: true,
        depth: 0.2,
        temperature: 0.25,
        scale: 0.2,
        downfall: 0.8,
        category: "taiga",
        sky_color: 8_233_983,
        water_fog_color: 329_011,
        fog_color: 12_638_463,
        water_color: 415_920,
        foliage_color: None,
        grass_color_modifier: None,
        mood_sound: "minecraft:ambient.cave",
    },
    BiomeEntry {
        key: "minecraft:snowy_plains",
        legacy_id: 12,
        modern_id: 8,
        has_precipitation: true,
        depth: 0.125,
        temperature: 0.0,
        scale: 0.05,
        downfall: 0.5,
        category: "icy",
        sky_color: 8_364_543,
        water_fog_color: 329_011,
        fog_color: 12_638_463,
        water_color: 415_920,
        foliage_color: None,
        grass_color_modifier: None,
        mood_sound: "minecraft:ambient.cave",
    },
    BiomeEntry {
        key: "minecraft:ocean",
        legacy_id: 0,
        modern_id: 9,
        has_precipitation: true,
        depth: -1.0,
        temperature: 0.5,
        scale: 0.1,
        downfall: 0.5,
        category: "ocean",
        sky_color: 8_103_167,
        water_fog_color: 329_011,
        fog_color: 12_638_463,
        water_color: 415_920,
        foliage_color: None,
        grass_color_modifier: None,
        mood_sound: "minecraft:ambient.cave",
    },
];

/// Returns all built-in biomes in dense `modern_id` order.
#[inline]
pub fn all_biomes() -> &'static [BiomeEntry] {
    BIOMES
}

/// Resolves a biome by namespaced or unprefixed identifier, handling legacy aliases.
pub fn lookup_biome(id: &str) -> &'static BiomeEntry {
    let bare = id.strip_prefix("minecraft:").unwrap_or(id);
    let canonical = match bare {
        "nether" | "hell" => "minecraft:nether_wastes",
        "sky" | "the_end" => "minecraft:the_end",
        "snowy_tundra" | "ice_plains" => "minecraft:snowy_plains",
        "swampland" | "swamp" => "minecraft:swamp",
        "void" | "the_void" => "minecraft:the_void",
        other => return find_by_suffix(other).unwrap_or(&BIOMES[0]),
    };
    find_exact(canonical).unwrap_or(&BIOMES[0])
}

/// Returns the default biome for the given dimension.
pub fn default_biome_for_dimension(dim: &Dimension) -> &'static BiomeEntry {
    match dim {
        Dimension::Overworld => &BIOMES[0],
        Dimension::Nether => &BIOMES[2],
        Dimension::TheEnd => &BIOMES[3],
        Dimension::Custom { .. } => &BIOMES[0],
    }
}

/// Returns the network biome ID (`legacy_id` before `1.18`, dense `modern_id` for `1.18+`).
#[inline]
pub fn biome_id_for_version(entry: &BiomeEntry, version: WorldVersion) -> u32 {
    if version.uses_chunk_with_light() {
        entry.modern_id
    } else {
        entry.legacy_id as u32
    }
}

/// Looks up a biome entry by its `1.18+` dense registry ID, defaulting to `minecraft:plains`.
pub fn biome_by_modern_id(modern_id: u32) -> &'static BiomeEntry {
    BIOMES.get(modern_id as usize).unwrap_or(&BIOMES[0])
}

fn find_exact(namespaced: &str) -> Option<&'static BiomeEntry> {
    BIOMES.iter().find(|entry| entry.key == namespaced)
}

fn find_by_suffix(bare: &str) -> Option<&'static BiomeEntry> {
    BIOMES.iter().find(|entry| {
        entry
            .key
            .strip_prefix("minecraft:")
            .is_some_and(|suffix| suffix == bare)
    })
}
