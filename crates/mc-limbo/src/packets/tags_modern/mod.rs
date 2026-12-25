mod block_tags;
mod item_tags;

use block_tags::{
    BANNER_PATTERN_TAGS, BLOCK_TAGS, DAMAGE_TYPE_TAGS, DIALOG_TAGS, ENCHANTMENT_TAGS,
    ENTITY_TYPE_TAGS, FLUID_TAGS, GAME_EVENT_TAGS, INSTRUMENT_TAGS,
};
use item_tags::ITEM_TAGS;

use crate::packets::registry_modern::damage_type_names;
use crate::types::WorldVersion;

pub(crate) type TagEntries<'a> = Vec<(&'a str, Vec<i32>)>;
pub(crate) type TagSection<'a> = (&'a str, TagEntries<'a>);

pub(crate) const PAINTING_VARIANT_TAGS: &[&str] = &["minecraft:placeable"];

pub(crate) const POINT_OF_INTEREST_TYPE_TAGS: &[&str] = &[
    "minecraft:bee_home",
    "minecraft:acquirable_job_site",
    "minecraft:village",
];

pub(crate) const POTION_TAGS: &[&str] = &[
    "minecraft:rehydrates_axolotls",
    "minecraft:tradeable",
    "minecraft:hurts_water_sensitive_entities",
    "minecraft:douses_fire",
    "minecraft:extinguishes_entities",
];

pub(crate) const TIMELINE_TAGS: &[&str] = &[
    "minecraft:universal",
    "minecraft:in_nether",
    "minecraft:in_end",
    "minecraft:in_overworld",
];

pub(crate) const WORLDGEN_BIOME_TAGS: &[&str] = &[
    "minecraft:has_structure/nether_fortress",
    "minecraft:has_structure/abandoned_camp_swamp",
    "minecraft:has_structure/ocean_ruin_warm",
    "minecraft:water_on_map_outlines",
    "minecraft:is_river",
    "minecraft:has_structure/mineshaft",
    "minecraft:has_structure/jungle_temple",
    "minecraft:has_structure/trial_chambers",
    "minecraft:more_frequent_drowned_spawns",
    "minecraft:has_structure/village_desert",
    "minecraft:is_jungle",
    "minecraft:spawns_snow_foxes",
    "minecraft:is_forest",
    "minecraft:is_ocean",
    "minecraft:is_overworld",
    "minecraft:has_structure/village_savanna",
    "minecraft:has_structure/abandoned_camp_taiga",
    "minecraft:has_structure/abandoned_camp_wooded_badlands",
    "minecraft:has_structure/abandoned_camp_old_growth_spruce_taiga",
    "minecraft:has_structure/abandoned_camp_savanna",
    "minecraft:has_structure/village_taiga",
    "minecraft:allows_tropical_fish_spawns_at_any_height",
    "minecraft:has_structure/abandoned_camp_flower_forest",
    "minecraft:polar_bears_spawn_on_alternate_blocks",
    "minecraft:has_structure/abandoned_camp_snowy_taiga",
    "minecraft:has_structure/village_plains",
    "minecraft:has_structure/abandoned_camp_sparse_jungle",
    "minecraft:has_structure/buried_treasure",
    "minecraft:has_structure/ocean_ruin_cold",
    "minecraft:produces_corals_from_bonemeal",
    "minecraft:has_structure/abandoned_camp_meadow",
    "minecraft:has_structure/stronghold",
    "minecraft:has_structure/ruined_portal_desert",
    "minecraft:has_structure/ancient_city",
    "minecraft:has_structure/abandoned_camp_old_growth_pine_taiga",
    "minecraft:without_wandering_trader_spawns",
    "minecraft:has_structure/mineshaft_mesa",
    "minecraft:has_structure/ruined_portal_swamp",
    "minecraft:has_structure/shipwreck",
    "minecraft:is_savanna",
    "minecraft:has_structure/abandoned_camp_bamboo_jungle",
    "minecraft:has_structure/swamp_hut",
    "minecraft:spawns_cold_variant_frogs",
    "minecraft:has_structure/abandoned_camp_cherry_grove",
    "minecraft:has_structure/igloo",
    "minecraft:has_structure/trail_ruins",
    "minecraft:has_structure/shipwreck_beached",
    "minecraft:is_hill",
    "minecraft:has_structure/ruined_portal_nether",
    "minecraft:is_end",
    "minecraft:stronghold_biased_to",
    "minecraft:without_zombie_sieges",
    "minecraft:is_beach",
    "minecraft:has_structure/ruined_portal_standard",
    "minecraft:has_structure/pillager_outpost",
    "minecraft:allows_surface_slime_spawns",
    "minecraft:is_taiga",
    "minecraft:spawns_warm_variant_frogs",
    "minecraft:required_ocean_monument_surrounding",
    "minecraft:mineshaft_blocking",
    "minecraft:is_mountain",
    "minecraft:has_structure/village_snowy",
    "minecraft:has_structure/ocean_monument",
    "minecraft:has_structure/abandoned_camp_forest",
    "minecraft:is_badlands",
    "minecraft:spawns_gold_rabbits",
    "minecraft:spawns_white_rabbits",
    "minecraft:has_structure/ruined_portal_jungle",
    "minecraft:has_structure/abandoned_camp_windswept_forest",
    "minecraft:spawns_coral_variant_zombie_nautilus",
    "minecraft:has_structure/desert_pyramid",
    "minecraft:has_structure/nether_fossil",
    "minecraft:spawns_cold_variant_farm_animals",
    "minecraft:has_structure/ruined_portal_ocean",
    "minecraft:has_structure/abandoned_camp_dappled_forest",
    "minecraft:has_structure/end_city",
    "minecraft:is_deep_ocean",
    "minecraft:has_structure/abandoned_camp_pale_garden",
    "minecraft:is_nether",
    "minecraft:has_structure/bastion_remnant",
    "minecraft:reduce_water_ambient_spawns",
    "minecraft:spawns_warm_variant_farm_animals",
    "minecraft:has_structure/abandoned_camp_birch_forest",
    "minecraft:has_structure/abandoned_camp_old_growth_birch_forest",
    "minecraft:has_structure/woodland_mansion",
    "minecraft:has_structure/ruined_portal_mountain",
];

pub(crate) fn build_damage_type_tags(version: WorldVersion) -> Vec<(&'static str, Vec<i32>)> {
    let names = damage_type_names(version);
    let idx = |key: &str| -> Option<i32> {
        names
            .iter()
            .position(|(n, _, _)| *n == key)
            .and_then(|i| i32::try_from(i).ok())
    };
    let resolve = |keys: &[&str]| -> Vec<i32> { keys.iter().filter_map(|k| idx(k)).collect() };

    let mapped: &[(&str, &[&str])] = &[
        (
            "minecraft:is_fire",
            &[
                "minecraft:in_fire",
                "minecraft:on_fire",
                "minecraft:lava",
                "minecraft:hot_floor",
                "minecraft:fireball",
                "minecraft:unattributed_fireball",
                "minecraft:campfire",
                "minecraft:sulfur_cube_hot",
            ],
        ),
        (
            "minecraft:is_explosion",
            &[
                "minecraft:explosion",
                "minecraft:player_explosion",
                "minecraft:fireworks",
                "minecraft:wind_charge",
            ],
        ),
        (
            "minecraft:is_fall",
            &[
                "minecraft:fall",
                "minecraft:stalagmite",
                "minecraft:ender_pearl",
            ],
        ),
        ("minecraft:is_drowning", &["minecraft:drown"]),
        ("minecraft:is_freezing", &["minecraft:freeze"]),
        ("minecraft:is_lightning", &["minecraft:lightning_bolt"]),
        (
            "minecraft:is_projectile",
            &[
                "minecraft:arrow",
                "minecraft:trident",
                "minecraft:mob_projectile",
                "minecraft:spit",
                "minecraft:thrown",
                "minecraft:fireball",
                "minecraft:unattributed_fireball",
                "minecraft:wither_skull",
                "minecraft:wind_charge",
            ],
        ),
        (
            "minecraft:is_player_attack",
            &[
                "minecraft:player_attack",
                "minecraft:mace_smash",
                "minecraft:spear",
            ],
        ),
        (
            "minecraft:bypasses_invulnerability",
            &["minecraft:out_of_world", "minecraft:generic_kill"],
        ),
        (
            "minecraft:bypasses_armor",
            &[
                "minecraft:on_fire",
                "minecraft:cramming",
                "minecraft:drown",
                "minecraft:fly_into_wall",
                "minecraft:generic",
                "minecraft:wither",
                "minecraft:out_of_world",
                "minecraft:generic_kill",
                "minecraft:magic",
                "minecraft:indirect_magic",
                "minecraft:starve",
                "minecraft:freeze",
                "minecraft:sonic_boom",
            ],
        ),
        (
            "minecraft:bypasses_shield",
            &[
                "minecraft:falling_anvil",
                "minecraft:falling_block",
                "minecraft:falling_stalactite",
                "minecraft:out_of_world",
                "minecraft:generic_kill",
                "minecraft:starve",
                "minecraft:magic",
                "minecraft:indirect_magic",
                "minecraft:wither",
            ],
        ),
        ("minecraft:mace_smash", &["minecraft:mace_smash"]),
    ];

    DAMAGE_TYPE_TAGS
        .iter()
        .map(|&tag_name| {
            let ids = mapped
                .iter()
                .find(|&&(k, _)| k == tag_name)
                .map(|&(_, members)| resolve(members))
                .unwrap_or_default();
            (tag_name, ids)
        })
        .collect()
}

fn empty_tags<'a>(names: &'a [&'a str]) -> TagEntries<'a> {
    names.iter().map(|&n| (n, Vec::new())).collect()
}

fn with_fallback_ids<'a>(names: &'a [&'a str], overrides: &[(&str, &[i32])]) -> TagEntries<'a> {
    names
        .iter()
        .map(|&name| {
            let ids = overrides
                .iter()
                .find(|&&(k, _)| k == name)
                .map(|&(_, v)| v.to_vec())
                .unwrap_or_default();
            (name, ids)
        })
        .collect()
}

pub(crate) fn build_timeline_tags<'a>() -> TagEntries<'a> {
    with_fallback_ids(
        TIMELINE_TAGS,
        &[
            ("minecraft:universal", &[0]),
            ("minecraft:in_nether", &[0]),
            ("minecraft:in_end", &[0]),
            ("minecraft:in_overworld", &[0]),
        ],
    )
}

pub(crate) fn append_modern_tag_sections<'a>(
    sections: &mut Vec<TagSection<'a>>,
    version: WorldVersion,
) {
    let netherrack_ids: Vec<i32> =
        crate::mapping::block_registry_id_for_version("minecraft:netherrack", version)
            .into_iter()
            .collect();
    sections.push((
        "minecraft:block",
        with_fallback_ids(
            BLOCK_TAGS,
            &[
                ("minecraft:infiniburn_overworld", netherrack_ids.as_slice()),
                ("minecraft:infiniburn_nether", netherrack_ids.as_slice()),
                ("minecraft:infiniburn_end", netherrack_ids.as_slice()),
            ],
        ),
    ));
    sections.push(("minecraft:item", empty_tags(ITEM_TAGS)));
    sections.push((
        "minecraft:fluid",
        with_fallback_ids(
            FLUID_TAGS,
            &[("minecraft:water", &[1, 2]), ("minecraft:lava", &[3, 4])],
        ),
    ));
    sections.push(("minecraft:entity_type", empty_tags(ENTITY_TYPE_TAGS)));
    sections.push(("minecraft:banner_pattern", empty_tags(BANNER_PATTERN_TAGS)));
    sections.push(("minecraft:damage_type", build_damage_type_tags(version)));
    sections.push(("minecraft:dialog", empty_tags(DIALOG_TAGS)));
    sections.push(("minecraft:enchantment", empty_tags(ENCHANTMENT_TAGS)));
    sections.push(("minecraft:game_event", empty_tags(GAME_EVENT_TAGS)));
    sections.push(("minecraft:instrument", empty_tags(INSTRUMENT_TAGS)));
    sections.push((
        "minecraft:painting_variant",
        with_fallback_ids(PAINTING_VARIANT_TAGS, &[("minecraft:placeable", &[0])]),
    ));
    sections.push((
        "minecraft:point_of_interest_type",
        empty_tags(POINT_OF_INTEREST_TYPE_TAGS),
    ));
    sections.push(("minecraft:potion", empty_tags(POTION_TAGS)));
    sections.push(("minecraft:timeline", build_timeline_tags()));
    sections.push(("minecraft:worldgen/biome", empty_tags(WORLDGEN_BIOME_TAGS)));
}
