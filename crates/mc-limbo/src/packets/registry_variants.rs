use mc_protocol::nbt::{NbtTag, TAG_COMPOUND};

use super::registry_26_1::add_26_1_plus_registries;
use crate::types::WorldVersion;

pub(crate) const WOLF_VARIANTS: [(&str, &str, &str); 9] = [
    ("minecraft:pale", "wolf", "minecraft:taiga"),
    (
        "minecraft:spotted",
        "wolf_spotted",
        "minecraft:savanna_plateau",
    ),
    ("minecraft:snowy", "wolf_snowy", "minecraft:grove"),
    (
        "minecraft:black",
        "wolf_black",
        "minecraft:old_growth_pine_taiga",
    ),
    ("minecraft:ashen", "wolf_ashen", "minecraft:snowy_taiga"),
    ("minecraft:rusty", "wolf_rusty", "minecraft:sparse_jungle"),
    ("minecraft:woods", "wolf_woods", "minecraft:forest"),
    (
        "minecraft:chestnut",
        "wolf_chestnut",
        "minecraft:old_growth_spruce_taiga",
    ),
    (
        "minecraft:striped",
        "wolf_striped",
        "minecraft:wooded_badlands",
    ),
];

const CAT_VARIANTS: [(&str, &str); 11] = [
    ("minecraft:tabby", "tabby"),
    ("minecraft:black", "black"),
    ("minecraft:red", "red"),
    ("minecraft:siamese", "siamese"),
    ("minecraft:british_shorthair", "british_shorthair"),
    ("minecraft:calico", "calico"),
    ("minecraft:persian", "persian"),
    ("minecraft:ragdoll", "ragdoll"),
    ("minecraft:white", "white"),
    ("minecraft:jellie", "jellie"),
    ("minecraft:all_black", "all_black"),
];

fn build_asset_variant_tag(
    asset_id: String,
    model: Option<&str>,
    baby_asset_id: Option<String>,
) -> NbtTag {
    let mut fields = vec![("asset_id".to_string(), NbtTag::String(asset_id))];
    if let Some(model_name) = model {
        fields.push(("model".to_string(), NbtTag::String(model_name.to_string())));
    }
    if let Some(baby) = baby_asset_id {
        fields.push(("baby_asset_id".to_string(), NbtTag::String(baby)));
    }
    fields.push((
        "spawn_conditions".to_string(),
        NbtTag::List(TAG_COMPOUND, Vec::new()),
    ));
    NbtTag::Compound(fields)
}

fn push_climate_variants(
    registries: &mut Vec<(&'static str, Vec<(&'static str, NbtTag)>)>,
    registry_id: &'static str,
    entity_dir: &str,
    has_baby_asset: bool,
    warm_model: Option<&str>,
    cold_model: Option<&str>,
    is_26_1: bool,
) {
    let specs = [
        ("minecraft:temperate", "temperate", None),
        ("minecraft:warm", "warm", warm_model),
        ("minecraft:cold", "cold", cold_model),
    ];
    let entries = specs
        .into_iter()
        .map(|(reg_key, climate, model)| {
            let asset_id = if is_26_1 {
                format!("minecraft:entity/{entity_dir}/{entity_dir}_{climate}")
            } else {
                format!("minecraft:entity/{entity_dir}/{climate}_{entity_dir}")
            };
            let baby_asset_id = (is_26_1 && has_baby_asset)
                .then(|| format!("minecraft:entity/{entity_dir}/{entity_dir}_{climate}_baby"));
            (
                reg_key,
                build_asset_variant_tag(asset_id, model, baby_asset_id),
            )
        })
        .collect();
    registries.push((registry_id, entries));
}

fn build_wolf_assets_compound(stem: &str, suffix: &str) -> NbtTag {
    NbtTag::Compound(vec![
        (
            "wild".to_string(),
            NbtTag::String(format!("minecraft:entity/wolf/{stem}{suffix}")),
        ),
        (
            "tame".to_string(),
            NbtTag::String(format!("minecraft:entity/wolf/{stem}_tame{suffix}")),
        ),
        (
            "angry".to_string(),
            NbtTag::String(format!("minecraft:entity/wolf/{stem}_angry{suffix}")),
        ),
    ])
}

pub(crate) fn add_1_21_5_plus_registries(
    registries: &mut Vec<(&'static str, Vec<(&'static str, NbtTag)>)>,
    version: WorldVersion,
) {
    let is_26_1 = version.uses_fluid_count_in_section();

    let cat_entries = CAT_VARIANTS
        .into_iter()
        .map(|(reg_key, tex)| {
            let asset_id = if is_26_1 {
                format!("minecraft:entity/cat/cat_{tex}")
            } else {
                format!("minecraft:entity/cat/{tex}")
            };
            let baby_asset_id = is_26_1.then(|| format!("minecraft:entity/cat/cat_{tex}_baby"));
            (
                reg_key,
                build_asset_variant_tag(asset_id, None, baby_asset_id),
            )
        })
        .collect();
    registries.push(("minecraft:cat_variant", cat_entries));

    push_climate_variants(
        registries,
        "minecraft:chicken_variant",
        "chicken",
        true,
        None,
        Some("cold"),
        is_26_1,
    );
    push_climate_variants(
        registries,
        "minecraft:cow_variant",
        "cow",
        true,
        Some("warm"),
        Some("cold"),
        is_26_1,
    );
    push_climate_variants(
        registries,
        "minecraft:frog_variant",
        "frog",
        false,
        None,
        None,
        is_26_1,
    );
    push_climate_variants(
        registries,
        "minecraft:pig_variant",
        "pig",
        true,
        None,
        Some("cold"),
        is_26_1,
    );

    let wolf_sound = if is_26_1 {
        sound_variant_tag(
            &[
                ("ambient_sound", "minecraft:entity.wolf_angry.ambient"),
                ("death_sound", "minecraft:entity.wolf_angry.death"),
                ("growl_sound", "minecraft:entity.wolf_angry.growl"),
                ("hurt_sound", "minecraft:entity.wolf_angry.hurt"),
                ("pant_sound", "minecraft:entity.wolf_angry.pant"),
                ("step_sound", "minecraft:entity.wolf.step"),
                ("whine_sound", "minecraft:entity.wolf_angry.whine"),
            ],
            &[
                ("ambient_sound", "minecraft:entity.baby_wolf.ambient"),
                ("death_sound", "minecraft:entity.baby_wolf.death"),
                ("growl_sound", "minecraft:entity.baby_wolf.growl"),
                ("hurt_sound", "minecraft:entity.baby_wolf.hurt"),
                ("pant_sound", "minecraft:entity.baby_wolf.pant"),
                ("step_sound", "minecraft:entity.baby_wolf.step"),
                ("whine_sound", "minecraft:entity.baby_wolf.whine"),
            ],
        )
    } else {
        NbtTag::Compound(vec![
            (
                "ambient_sound".to_string(),
                NbtTag::String("minecraft:entity.wolf_angry.ambient".to_string()),
            ),
            (
                "death_sound".to_string(),
                NbtTag::String("minecraft:entity.wolf_angry.death".to_string()),
            ),
            (
                "growl_sound".to_string(),
                NbtTag::String("minecraft:entity.wolf_angry.growl".to_string()),
            ),
            (
                "hurt_sound".to_string(),
                NbtTag::String("minecraft:entity.wolf_angry.hurt".to_string()),
            ),
            (
                "pant_sound".to_string(),
                NbtTag::String("minecraft:entity.wolf_angry.pant".to_string()),
            ),
            (
                "whine_sound".to_string(),
                NbtTag::String("minecraft:entity.wolf_angry.whine".to_string()),
            ),
        ])
    };
    registries.push((
        "minecraft:wolf_sound_variant",
        vec![("minecraft:angry", wolf_sound)],
    ));

    let wolf_entries = WOLF_VARIANTS
        .into_iter()
        .map(|(reg_key, stem, _)| {
            let mut fields = vec![("assets".to_string(), build_wolf_assets_compound(stem, ""))];
            if is_26_1 {
                fields.push((
                    "baby_assets".to_string(),
                    build_wolf_assets_compound(stem, "_baby"),
                ));
            }
            fields.push((
                "spawn_conditions".to_string(),
                NbtTag::List(TAG_COMPOUND, Vec::new()),
            ));
            (reg_key, NbtTag::Compound(fields))
        })
        .collect();
    registries.push(("minecraft:wolf_variant", wolf_entries));

    if version.protocol() >= 771 {
        registries.push(("minecraft:dialog", dialog_registry_entries()));
    }

    if version.protocol() >= 774 {
        registries.push((
            "minecraft:zombie_nautilus_variant",
            vec![(
                "minecraft:temperate",
                NbtTag::Compound(vec![
                    (
                        "asset_id".to_string(),
                        NbtTag::String("minecraft:entity/nautilus/zombie_nautilus".to_string()),
                    ),
                    (
                        "spawn_conditions".to_string(),
                        NbtTag::List(TAG_COMPOUND, Vec::new()),
                    ),
                ]),
            )],
        ));
        registries.push((
            "minecraft:timeline",
            vec![(
                "minecraft:day",
                NbtTag::Compound(vec![
                    (
                        "clock".to_string(),
                        NbtTag::String("minecraft:overworld".to_string()),
                    ),
                    ("period_ticks".to_string(), NbtTag::Int(24_000)),
                ]),
            )],
        ));
    }

    if is_26_1 {
        add_26_1_plus_registries(registries, version);
    }
}

fn dialog_registry_entries() -> Vec<(&'static str, NbtTag)> {
    let dialog_exit = NbtTag::Compound(vec![
        ("width".to_string(), NbtTag::Int(200)),
        (
            "label".to_string(),
            NbtTag::Compound(vec![(
                "translate".to_string(),
                NbtTag::String("gui.back".to_string()),
            )]),
        ),
    ]);
    let make_dialog = |key: &str, kind: &str, tag_ref: Option<&str>| {
        let mut fields = vec![
            ("type".to_string(), NbtTag::String(kind.to_string())),
            ("button_width".to_string(), NbtTag::Int(310)),
            ("exit_action".to_string(), dialog_exit.clone()),
            (
                "title".to_string(),
                NbtTag::Compound(vec![(
                    "translate".to_string(),
                    NbtTag::String(format!("menu.{key}.title")),
                )]),
            ),
            ("columns".to_string(), NbtTag::Int(1)),
            (
                "external_title".to_string(),
                NbtTag::Compound(vec![(
                    "translate".to_string(),
                    NbtTag::String(format!("menu.{key}")),
                )]),
            ),
        ];
        if let Some(t) = tag_ref {
            fields.push(("dialogs".to_string(), NbtTag::String(t.to_string())));
        }
        NbtTag::Compound(fields)
    };
    vec![
        (
            "minecraft:custom_options",
            make_dialog(
                "custom_options",
                "minecraft:dialog_list",
                Some("#minecraft:pause_screen_additions"),
            ),
        ),
        (
            "minecraft:quick_actions",
            make_dialog(
                "quick_actions",
                "minecraft:dialog_list",
                Some("#minecraft:quick_actions"),
            ),
        ),
        (
            "minecraft:server_links",
            make_dialog("server_links", "minecraft:server_links", None),
        ),
    ]
}

pub(crate) fn sound_variant_tag(adult: &[(&str, &str)], baby: &[(&str, &str)]) -> NbtTag {
    NbtTag::Compound(vec![
        (
            "adult_sounds".to_string(),
            NbtTag::Compound(
                adult
                    .iter()
                    .map(|&(k, v)| (k.to_string(), NbtTag::String(v.to_string())))
                    .collect(),
            ),
        ),
        (
            "baby_sounds".to_string(),
            NbtTag::Compound(
                baby.iter()
                    .map(|&(k, v)| (k.to_string(), NbtTag::String(v.to_string())))
                    .collect(),
            ),
        ),
    ])
}
