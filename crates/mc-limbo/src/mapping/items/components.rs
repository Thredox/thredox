use crate::types::WorldVersion;

/// Supported `1.20.5+` (`766`–`777`) item data component registry keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemComponentType {
    CustomData,
    MaxStackSize,
    MaxDamage,
    Damage,
    Unbreakable,
    CustomName,
    ItemName,
    ItemModel,
    Lore,
    Rarity,
    Enchantments,
    CanPlaceOn,
    CanBreak,
    AttributeModifiers,
    CustomModelData,
    HideAdditionalTooltip,
    HideTooltip,
    TooltipDisplay,
    RepairCost,
    CreativeSlotLock,
    EnchantmentGlintOverride,
    TooltipStyle,
    StoredEnchantments,
    DyedColor,
    MapColor,
    MapId,
    PotionContents,
    WritableBookContent,
    WrittenBookContent,
    EntityData,
    BucketEntityData,
    BlockEntityData,
    OminousBottleAmplifier,
    Profile,
    NoteBlockSound,
    BannerPatterns,
    BaseColor,
    BlockState,
    Custom(i32),
}

impl ItemComponentType {
    /// Returns the protocol registry ID in `minecraft:data_component_type` for `1.20.5+` (`>= 766`),
    /// or `None` when the component does not exist in the target protocol version
    /// (for example `map_color` removed in `26.3+`, or `hide_tooltip` replaced in `1.21.5+`).
    pub const fn protocol_id(self, version: WorldVersion) -> Option<i32> {
        let p = version.protocol();
        if p < 766 {
            return None;
        }
        match self {
            Self::Custom(id) => {
                if id >= 0 {
                    Some(id)
                } else {
                    None
                }
            }
            Self::CustomData => Some(0),
            Self::MaxStackSize => Some(1),
            Self::MaxDamage => Some(2),
            Self::Damage => Some(3),
            Self::Unbreakable => Some(4),
            Self::CustomName => Some(if p >= 774 { 6 } else { 5 }),
            Self::ItemName => Some(if p >= 774 { 9 } else { 6 }),
            Self::ItemModel => {
                if p >= 774 {
                    Some(10)
                } else if p >= 768 {
                    Some(7)
                } else {
                    None
                }
            }
            Self::Lore => Some(if p >= 774 {
                11
            } else if p >= 768 {
                8
            } else {
                7
            }),
            Self::Rarity => Some(if p >= 774 {
                12
            } else if p >= 768 {
                9
            } else {
                8
            }),
            Self::Enchantments => Some(if p >= 774 {
                13
            } else if p >= 768 {
                10
            } else {
                9
            }),
            Self::CanPlaceOn => Some(if p >= 774 {
                14
            } else if p >= 768 {
                11
            } else {
                10
            }),
            Self::CanBreak => Some(if p >= 774 {
                15
            } else if p >= 768 {
                12
            } else {
                11
            }),
            Self::AttributeModifiers => Some(if p >= 774 {
                16
            } else if p >= 768 {
                13
            } else {
                12
            }),
            Self::CustomModelData => Some(if p >= 774 {
                17
            } else if p >= 768 {
                14
            } else {
                13
            }),
            Self::HideAdditionalTooltip => {
                if p >= 770 {
                    None
                } else if p >= 768 {
                    Some(15)
                } else {
                    Some(14)
                }
            }
            Self::HideTooltip => {
                if p >= 770 {
                    None
                } else if p >= 768 {
                    Some(16)
                } else {
                    Some(15)
                }
            }
            Self::TooltipDisplay => {
                if p >= 774 {
                    Some(18)
                } else if p >= 770 {
                    Some(15)
                } else {
                    None
                }
            }
            Self::RepairCost => Some(if p >= 774 {
                19
            } else if p >= 770 {
                16
            } else if p >= 768 {
                17
            } else {
                16
            }),
            Self::CreativeSlotLock => Some(if p >= 774 {
                20
            } else if p >= 770 {
                17
            } else if p >= 768 {
                18
            } else {
                17
            }),
            Self::EnchantmentGlintOverride => Some(if p >= 774 {
                21
            } else if p >= 770 {
                18
            } else if p >= 768 {
                19
            } else {
                18
            }),
            Self::TooltipStyle => {
                if p >= 774 {
                    Some(35)
                } else if p >= 768 {
                    Some(31)
                } else {
                    None
                }
            }
            Self::StoredEnchantments => Some(if p >= 777 {
                45
            } else if p >= 775 {
                42
            } else if p >= 774 {
                41
            } else if p >= 770 {
                34
            } else if p >= 768 {
                33
            } else {
                23
            }),
            Self::DyedColor => Some(if p >= 777 {
                47
            } else if p >= 775 {
                44
            } else if p >= 774 {
                42
            } else if p >= 770 {
                35
            } else if p >= 768 {
                34
            } else {
                24
            }),
            Self::MapColor => {
                if p >= 777 {
                    None
                } else if p >= 775 {
                    Some(45)
                } else if p >= 774 {
                    Some(43)
                } else if p >= 770 {
                    Some(36)
                } else if p >= 768 {
                    Some(35)
                } else {
                    Some(25)
                }
            }
            Self::MapId => Some(if p >= 777 {
                48
            } else if p >= 775 {
                46
            } else if p >= 774 {
                44
            } else if p >= 770 {
                37
            } else if p >= 768 {
                36
            } else {
                26
            }),
            Self::PotionContents => Some(if p >= 777 {
                53
            } else if p >= 775 {
                51
            } else if p >= 774 {
                49
            } else if p >= 770 {
                42
            } else if p >= 768 {
                41
            } else {
                31
            }),
            Self::WritableBookContent => Some(if p >= 777 {
                56
            } else if p >= 775 {
                54
            } else if p >= 774 {
                52
            } else if p >= 770 {
                45
            } else if p >= 768 {
                43
            } else {
                33
            }),
            Self::WrittenBookContent => Some(if p >= 777 {
                57
            } else if p >= 775 {
                55
            } else if p >= 774 {
                53
            } else if p >= 770 {
                46
            } else if p >= 768 {
                44
            } else {
                34
            }),
            Self::EntityData => Some(if p >= 777 {
                60
            } else if p >= 775 {
                58
            } else if p >= 774 {
                56
            } else if p >= 770 {
                49
            } else if p >= 768 {
                47
            } else {
                37
            }),
            Self::BucketEntityData => Some(if p >= 777 {
                61
            } else if p >= 775 {
                59
            } else if p >= 774 {
                57
            } else if p >= 770 {
                50
            } else if p >= 768 {
                48
            } else {
                38
            }),
            Self::BlockEntityData => Some(if p >= 777 {
                62
            } else if p >= 775 {
                60
            } else if p >= 774 {
                58
            } else if p >= 770 {
                51
            } else if p >= 768 {
                49
            } else {
                39
            }),
            Self::OminousBottleAmplifier => Some(if p >= 777 {
                65
            } else if p >= 775 {
                63
            } else if p >= 774 {
                61
            } else if p >= 770 {
                54
            } else if p >= 768 {
                51
            } else {
                41
            }),
            Self::Profile => Some(if p >= 777 {
                72
            } else if p >= 775 {
                70
            } else if p >= 774 {
                68
            } else if p >= 770 {
                61
            } else if p >= 768 {
                57
            } else if p >= 767 {
                47
            } else {
                46
            }),
            Self::NoteBlockSound => Some(if p >= 777 {
                73
            } else if p >= 775 {
                71
            } else if p >= 774 {
                69
            } else if p >= 770 {
                62
            } else if p >= 768 {
                58
            } else if p >= 767 {
                48
            } else {
                47
            }),
            Self::BannerPatterns => Some(if p >= 777 {
                74
            } else if p >= 775 {
                72
            } else if p >= 774 {
                70
            } else if p >= 770 {
                63
            } else if p >= 768 {
                59
            } else if p >= 767 {
                49
            } else {
                48
            }),
            Self::BaseColor => Some(if p >= 777 {
                75
            } else if p >= 775 {
                73
            } else if p >= 774 {
                71
            } else if p >= 770 {
                64
            } else if p >= 768 {
                60
            } else if p >= 767 {
                50
            } else {
                49
            }),
            Self::BlockState => Some(if p >= 777 {
                78
            } else if p >= 775 {
                76
            } else if p >= 774 {
                74
            } else if p >= 770 {
                67
            } else if p >= 768 {
                63
            } else if p >= 767 {
                53
            } else {
                52
            }),
        }
    }
}
