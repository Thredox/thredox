use mc_protocol::nbt::NbtTag;

use crate::types::WorldVersion;

pub(crate) fn damage_type_names(
    version: WorldVersion,
) -> Vec<(&'static str, &'static str, &'static str)> {
    let mut base = vec![
        (
            "minecraft:arrow",
            "arrow",
            "when_caused_by_living_non_player",
        ),
        ("minecraft:bad_respawn_point", "badRespawnPoint", "always"),
        (
            "minecraft:cactus",
            "cactus",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:cramming",
            "cramming",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:dragon_breath",
            "dragonBreath",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:drown",
            "drown",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:dry_out",
            "dryout",
            "when_caused_by_living_non_player",
        ),
        ("minecraft:explosion", "explosion", "always"),
        ("minecraft:fall", "fall", "when_caused_by_living_non_player"),
        (
            "minecraft:falling_anvil",
            "anvil",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:falling_block",
            "fallingBlock",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:falling_stalactite",
            "fallingStalactite",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:fireball",
            "fireball",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:fireworks",
            "fireworks",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:fly_into_wall",
            "flyIntoWall",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:freeze",
            "freeze",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:generic",
            "generic",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:hot_floor",
            "hotFloor",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:in_fire",
            "inFire",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:in_wall",
            "inWall",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:indirect_magic",
            "indirectMagic",
            "when_caused_by_living_non_player",
        ),
        ("minecraft:lava", "lava", "when_caused_by_living_non_player"),
        (
            "minecraft:lightning_bolt",
            "lightningBolt",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:magic",
            "magic",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:mob_attack",
            "mob",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:mob_attack_no_aggro",
            "mob",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:mob_projectile",
            "mob",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:on_fire",
            "onFire",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:out_of_world",
            "outOfWorld",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:player_attack",
            "player",
            "when_caused_by_living_non_player",
        ),
        ("minecraft:player_explosion", "explosion.player", "always"),
        ("minecraft:sonic_boom", "sonic_boom", "always"),
        (
            "minecraft:stalagmite",
            "stalagmite",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:starve",
            "starve",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:sting",
            "sting",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:sweet_berry_bush",
            "sweetBerryBush",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:thorns",
            "thorns",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:thrown",
            "thrown",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:trident",
            "trident",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:unattributed_fireball",
            "onFire",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:wither",
            "wither",
            "when_caused_by_living_non_player",
        ),
        (
            "minecraft:wither_skull",
            "witherSkull",
            "when_caused_by_living_non_player",
        ),
    ];
    if version.protocol() >= 763 {
        base.push(("minecraft:outside_border", "badRespawnPoint", "always"));
        base.push(("minecraft:generic_kill", "badRespawnPoint", "always"));
    }
    if version.protocol() >= 767 {
        base.push((
            "minecraft:campfire",
            "inFire",
            "when_caused_by_living_non_player",
        ));
    }
    if version.protocol() >= 768 {
        base.push((
            "minecraft:ender_pearl",
            "fall",
            "when_caused_by_living_non_player",
        ));
        base.push((
            "minecraft:mace_smash",
            "mace_smash",
            "when_caused_by_living_non_player",
        ));
    }
    if version.protocol() >= 767 {
        base.push((
            "minecraft:wind_charge",
            "wind_charge",
            "when_caused_by_living_non_player",
        ));
        base.push((
            "minecraft:spit",
            "mob_projectile",
            "when_caused_by_living_non_player",
        ));
    }
    if version.uses_fluid_count_in_section() {
        base.push((
            "minecraft:spear",
            "spear",
            "when_caused_by_living_non_player",
        ));
    }
    if version.uses_26_3_layout() {
        base.push((
            "minecraft:sulfur_cube_hot",
            "hotFloor",
            "when_caused_by_living_non_player",
        ));
    }
    base
}

pub(crate) fn build_damage_types(version: WorldVersion) -> Vec<NbtTag> {
    damage_type_names(version)
        .into_iter()
        .enumerate()
        .map(|(id, (name, msg_id, scaling))| {
            NbtTag::Compound(vec![
                ("name".to_string(), NbtTag::String(name.to_string())),
                ("id".to_string(), NbtTag::Int(id as i32)),
                (
                    "element".to_string(),
                    NbtTag::Compound(vec![
                        ("scaling".to_string(), NbtTag::String(scaling.to_string())),
                        ("exhaustion".to_string(), NbtTag::Float(0.1)),
                        ("message_id".to_string(), NbtTag::String(msg_id.to_string())),
                    ]),
                ),
            ])
        })
        .collect()
}
