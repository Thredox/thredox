use mc_protocol::nbt::{encode_nbt_compound, NbtTag};
use mc_protocol::{write_string, write_varint};

use super::codecs::{
    write_additional_hidden_ids, write_block_entity_data, write_chat_component,
    write_custom_model_data_full, write_entity_data, write_filterable_string,
    write_potion_contents, write_profile,
};
use crate::mapping::ItemComponentType;
use crate::types::WorldVersion;

/// GameProfile property entry (`textures`, optional Mojang signature) for `minecraft:profile`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileProperty {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
}

/// Filterable string or text component pair (`raw`, optional `filtered`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterableText {
    pub raw: String,
    pub filtered: Option<String>,
}

impl FilterableText {
    pub fn new(raw: impl Into<String>) -> Self {
        Self {
            raw: raw.into(),
            filtered: None,
        }
    }
}

/// Custom potion status effect payload used inside `minecraft:potion_contents`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PotionEffectEntry {
    pub effect_id: i32,
    pub amplifier: i32,
    pub duration: i32,
    pub ambient: bool,
    pub show_particles: bool,
    pub show_icon: bool,
}

/// Banner pattern layer entry used inside `minecraft:banner_patterns`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BannerPatternLayer {
    pub pattern_id: Option<i32>,
    pub asset_id: String,
    pub translation_key: String,
    pub dye_color: i32,
}

impl BannerPatternLayer {
    pub fn named(
        asset_id: impl Into<String>,
        translation_key: impl Into<String>,
        dye_color: i32,
    ) -> Self {
        Self {
            pattern_id: None,
            asset_id: asset_id.into(),
            translation_key: translation_key.into(),
            dye_color,
        }
    }
}

/// Structured item data component entries for `1.20.5`–`26.3` slot encoding (with legacy NBT fallback).
#[derive(Debug, Clone, PartialEq)]
pub enum ItemComponent {
    CustomData(Vec<(String, NbtTag)>),
    MaxStackSize(i32),
    MaxDamage(i32),
    Damage(i32),
    Unbreakable(bool),
    CustomName(String),
    ItemName(String),
    ItemModel(String),
    Lore(Vec<String>),
    Rarity(i32),
    Enchantments {
        entries: Vec<(i32, i32)>,
        show_in_tooltip: bool,
    },
    CustomModelData(i32),
    CustomModelDataFull {
        floats: Vec<f32>,
        flags: Vec<bool>,
        strings: Vec<String>,
        colors: Vec<i32>,
    },
    HideAdditionalTooltip,
    HideTooltip,
    TooltipDisplay {
        hide_tooltip: bool,
        hidden_components: Vec<ItemComponentType>,
    },
    RepairCost(i32),
    EnchantmentGlintOverride(bool),
    TooltipStyle(String),
    StoredEnchantments {
        entries: Vec<(i32, i32)>,
        show_in_tooltip: bool,
    },
    DyedColor {
        rgb: i32,
        show_in_tooltip: bool,
    },
    MapColor(i32),
    MapId(i32),
    PotionContents {
        potion_id: Option<i32>,
        custom_color: Option<i32>,
        custom_effects: Vec<PotionEffectEntry>,
        custom_name: Option<String>,
    },
    WritableBookContent(Vec<FilterableText>),
    WrittenBookContent {
        title: FilterableText,
        author: String,
        generation: i32,
        pages: Vec<FilterableText>,
        resolved: bool,
    },
    EntityData(Vec<(String, NbtTag)>),
    BucketEntityData(Vec<(String, NbtTag)>),
    BlockEntityData {
        block_entity_id: String,
        entries: Vec<(String, NbtTag)>,
    },
    OminousBottleAmplifier(i32),
    Profile {
        name: Option<String>,
        uuid: Option<[u8; 16]>,
        properties: Vec<ProfileProperty>,
    },
    NoteBlockSound(String),
    BannerPatterns(Vec<BannerPatternLayer>),
    BaseColor(i32),
    BlockState(Vec<(String, String)>),
    Raw {
        type_id: i32,
        payload: Vec<u8>,
    },
}

impl ItemComponent {
    /// Returns the logical `ItemComponentType` key for this component.
    pub const fn component_type(&self) -> ItemComponentType {
        match self {
            Self::CustomData(_) => ItemComponentType::CustomData,
            Self::MaxStackSize(_) => ItemComponentType::MaxStackSize,
            Self::MaxDamage(_) => ItemComponentType::MaxDamage,
            Self::Damage(_) => ItemComponentType::Damage,
            Self::Unbreakable(_) => ItemComponentType::Unbreakable,
            Self::CustomName(_) => ItemComponentType::CustomName,
            Self::ItemName(_) => ItemComponentType::ItemName,
            Self::ItemModel(_) => ItemComponentType::ItemModel,
            Self::Lore(_) => ItemComponentType::Lore,
            Self::Rarity(_) => ItemComponentType::Rarity,
            Self::Enchantments { .. } => ItemComponentType::Enchantments,
            Self::CustomModelData(_) | Self::CustomModelDataFull { .. } => {
                ItemComponentType::CustomModelData
            }
            Self::HideAdditionalTooltip => ItemComponentType::HideAdditionalTooltip,
            Self::HideTooltip => ItemComponentType::HideTooltip,
            Self::TooltipDisplay { .. } => ItemComponentType::TooltipDisplay,
            Self::RepairCost(_) => ItemComponentType::RepairCost,
            Self::EnchantmentGlintOverride(_) => ItemComponentType::EnchantmentGlintOverride,
            Self::TooltipStyle(_) => ItemComponentType::TooltipStyle,
            Self::StoredEnchantments { .. } => ItemComponentType::StoredEnchantments,
            Self::DyedColor { .. } => ItemComponentType::DyedColor,
            Self::MapColor(_) => ItemComponentType::MapColor,
            Self::MapId(_) => ItemComponentType::MapId,
            Self::PotionContents { .. } => ItemComponentType::PotionContents,
            Self::WritableBookContent(_) => ItemComponentType::WritableBookContent,
            Self::WrittenBookContent { .. } => ItemComponentType::WrittenBookContent,
            Self::EntityData(_) => ItemComponentType::EntityData,
            Self::BucketEntityData(_) => ItemComponentType::BucketEntityData,
            Self::BlockEntityData { .. } => ItemComponentType::BlockEntityData,
            Self::OminousBottleAmplifier(_) => ItemComponentType::OminousBottleAmplifier,
            Self::Profile { .. } => ItemComponentType::Profile,
            Self::NoteBlockSound(_) => ItemComponentType::NoteBlockSound,
            Self::BannerPatterns(_) => ItemComponentType::BannerPatterns,
            Self::BaseColor(_) => ItemComponentType::BaseColor,
            Self::BlockState(_) => ItemComponentType::BlockState,
            Self::Raw { type_id, .. } => ItemComponentType::Custom(*type_id),
        }
    }

    /// Resolves the actual network component ID emitted on `version` (mapping `HideTooltip` -> `TooltipDisplay` on `>= 770`).
    pub const fn wire_protocol_id(&self, version: WorldVersion) -> Option<i32> {
        let p = version.protocol();
        match self {
            Self::HideTooltip | Self::HideAdditionalTooltip => {
                if p >= 770 {
                    ItemComponentType::TooltipDisplay.protocol_id(version)
                } else {
                    self.component_type().protocol_id(version)
                }
            }
            Self::TooltipDisplay { hide_tooltip, .. } => {
                if p >= 770 {
                    ItemComponentType::TooltipDisplay.protocol_id(version)
                } else if *hide_tooltip {
                    ItemComponentType::HideTooltip.protocol_id(version)
                } else {
                    None
                }
            }
            _ => self.component_type().protocol_id(version),
        }
    }

    /// Encodes `VarInt(component_id) + component_payload` for `1.20.5+` network slots, if supported on `version`.
    pub fn write_modern(&self, buf: &mut Vec<u8>, version: WorldVersion) {
        let Some(id) = self.wire_protocol_id(version) else {
            return;
        };
        let p = version.protocol();
        write_varint(buf, id);
        match self {
            Self::CustomData(entries) | Self::BucketEntityData(entries) => {
                buf.extend_from_slice(&encode_nbt_compound(entries, false));
            }
            Self::MaxStackSize(v)
            | Self::MaxDamage(v)
            | Self::Damage(v)
            | Self::Rarity(v)
            | Self::RepairCost(v)
            | Self::MapId(v)
            | Self::OminousBottleAmplifier(v)
            | Self::BaseColor(v) => {
                write_varint(buf, *v);
            }
            Self::CustomModelData(v) => {
                if p >= 769 {
                    write_varint(buf, 1);
                    buf.extend_from_slice(&(*v as f32).to_be_bytes());
                    write_varint(buf, 0);
                    write_varint(buf, 0);
                    write_varint(buf, 0);
                } else {
                    write_varint(buf, *v);
                }
            }
            Self::CustomModelDataFull {
                floats,
                flags,
                strings,
                colors,
            } => write_custom_model_data_full(buf, p, floats, flags, strings, colors),
            Self::Unbreakable(v) => {
                if p < 770 {
                    buf.push(u8::from(*v));
                }
            }
            Self::EnchantmentGlintOverride(v) => buf.push(u8::from(*v)),
            Self::CustomName(json) | Self::ItemName(json) => {
                write_chat_component(buf, json, version);
            }
            Self::ItemModel(ident) | Self::TooltipStyle(ident) | Self::NoteBlockSound(ident) => {
                write_string(buf, ident);
            }
            Self::Lore(lines) => {
                write_varint(buf, lines.len() as i32);
                for line in lines {
                    write_chat_component(buf, line, version);
                }
            }
            Self::Enchantments {
                entries,
                show_in_tooltip,
            }
            | Self::StoredEnchantments {
                entries,
                show_in_tooltip,
            } => {
                write_varint(buf, entries.len() as i32);
                for &(ench_id, level) in entries {
                    write_varint(buf, ench_id);
                    write_varint(buf, level);
                }
                if p < 770 {
                    buf.push(u8::from(*show_in_tooltip));
                }
            }
            Self::HideTooltip => {
                if p >= 770 {
                    buf.push(1);
                    write_varint(buf, 0);
                }
            }
            Self::HideAdditionalTooltip => {
                if p >= 770 {
                    buf.push(0);
                    write_additional_hidden_ids(buf, version);
                }
            }
            Self::TooltipDisplay {
                hide_tooltip,
                hidden_components,
            } => {
                if p >= 770 {
                    buf.push(u8::from(*hide_tooltip));
                    let ids: Vec<i32> = hidden_components
                        .iter()
                        .filter_map(|k| k.protocol_id(version))
                        .collect();
                    write_varint(buf, ids.len() as i32);
                    for cid in ids {
                        write_varint(buf, cid);
                    }
                }
            }
            Self::MapColor(rgb) => buf.extend_from_slice(&rgb.to_be_bytes()),
            Self::DyedColor {
                rgb,
                show_in_tooltip,
            } => {
                buf.extend_from_slice(&rgb.to_be_bytes());
                if p < 770 {
                    buf.push(u8::from(*show_in_tooltip));
                }
            }
            Self::PotionContents {
                potion_id,
                custom_color,
                custom_effects,
                custom_name,
            } => write_potion_contents(
                buf,
                p,
                *potion_id,
                *custom_color,
                custom_effects,
                custom_name.as_deref(),
            ),
            Self::WritableBookContent(pages) => {
                write_varint(buf, pages.len() as i32);
                for page in pages {
                    write_filterable_string(buf, page);
                }
            }
            Self::WrittenBookContent {
                title,
                author,
                generation,
                pages,
                resolved,
            } => {
                write_filterable_string(buf, title);
                write_string(buf, author);
                write_varint(buf, *generation);
                write_varint(buf, pages.len() as i32);
                for page in pages {
                    write_chat_component(buf, &page.raw, version);
                    match &page.filtered {
                        Some(f) => {
                            buf.push(1);
                            write_chat_component(buf, f, version);
                        }
                        None => buf.push(0),
                    }
                }
                buf.push(u8::from(*resolved));
            }
            Self::EntityData(entries) => write_entity_data(buf, version, entries),
            Self::BlockEntityData {
                block_entity_id,
                entries,
            } => write_block_entity_data(buf, version, block_entity_id, entries),
            Self::Profile {
                name,
                uuid,
                properties,
            } => write_profile(buf, p, name.as_deref(), *uuid, properties),
            Self::BannerPatterns(layers) => {
                write_varint(buf, layers.len() as i32);
                for layer in layers {
                    match layer.pattern_id {
                        Some(pid) => {
                            write_varint(buf, pid + 1);
                        }
                        None => {
                            write_varint(buf, 0);
                            write_string(buf, &layer.asset_id);
                            write_string(buf, &layer.translation_key);
                        }
                    }
                    write_varint(buf, layer.dye_color);
                }
            }
            Self::BlockState(props) => {
                write_varint(buf, props.len() as i32);
                for (k, v) in props {
                    write_string(buf, k);
                    write_string(buf, v);
                }
            }
            Self::Raw { payload, .. } => buf.extend_from_slice(payload),
        }
    }
}
