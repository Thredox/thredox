mod components;
mod registry;

pub use components::ItemComponentType;
pub use registry::ItemEntry;

use registry::item_registry;

use crate::types::WorldVersion;

/// Returns all canonical vanilla item descriptors (`1,658` entries covering `1.7.2`–`26.3`).
pub fn all_items() -> &'static [ItemEntry] {
    item_registry().items()
}

/// Resolves an entity type protocol ID for `1.21.9+` (`>= 773`) `TypedEntityData` components.
pub fn entity_protocol_id(entity_key: &str, version: WorldVersion) -> Option<i32> {
    item_registry().entity_id(entity_key, version.protocol())
}

/// Version-aware item identifier with full vanilla coverage (`1.7.2`–`26.3`) and optional override.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VirtualItem {
    Vanilla {
        canonical_id: u16,
    },
    Custom {
        modern_key: String,
        legacy_id: i32,
        legacy_data: i16,
        protocol_id: i32,
    },
}

impl Default for VirtualItem {
    fn default() -> Self {
        Self::AIR
    }
}

impl VirtualItem {
    pub const AIR: Self = Self::Vanilla { canonical_id: 0 };
    pub const STONE: Self = Self::Vanilla { canonical_id: 1 };
    pub const BARRIER: Self = Self::Vanilla { canonical_id: 577 };
    pub const PAPER: Self = Self::Vanilla { canonical_id: 1145 };
    pub const COMPASS: Self = Self::Vanilla { canonical_id: 1151 };
    pub const FILLED_MAP: Self = Self::Vanilla { canonical_id: 1238 };
    pub const PLAYER_HEAD: Self = Self::Vanilla { canonical_id: 1386 };
    pub const WRITTEN_BOOK: Self = Self::Vanilla { canonical_id: 1372 };

    /// Constructs a custom item mapping with explicit legacy and modern numeric IDs.
    pub fn custom(
        modern_key: impl Into<String>,
        legacy_id: i32,
        legacy_data: i16,
        protocol_id: i32,
    ) -> Self {
        Self::Custom {
            modern_key: modern_key.into(),
            legacy_id,
            legacy_data,
            protocol_id,
        }
    }

    /// Resolves a namespaced or unprefixed item ID, falling back safely to `minecraft:air`.
    pub fn from_name(name: &str) -> Self {
        let trimmed = name.trim();
        let bare = trimmed.strip_prefix("minecraft:").unwrap_or(trimmed);
        if bare.is_empty() {
            return Self::AIR;
        }
        let canonical = normalize_item_alias(bare);
        match item_registry().find_canonical_by_name(canonical) {
            Some(cid) => Self::Vanilla { canonical_id: cid },
            None => Self::AIR,
        }
    }

    /// Resolves a pre-1.13 numeric legacy item ID (`358` -> `filled_map`, etc.),
    /// falling back safely to `minecraft:air` if unknown.
    pub fn from_legacy_id(id: i32) -> Self {
        Self::from_legacy_id_data(id, 0)
    }

    /// Resolves a pre-1.13 numeric legacy `(item_id, damage/meta)` pair (`397:3` -> `player_head`),
    /// falling back safely to `minecraft:air` if unknown.
    pub fn from_legacy_id_data(id: i32, data: i16) -> Self {
        match item_registry().find_canonical_by_legacy(id, data) {
            Some(cid) => Self::Vanilla { canonical_id: cid },
            None => Self::AIR,
        }
    }

    /// Returns the namespaced item identifier.
    pub fn modern_key(&self) -> &str {
        match self {
            Self::Vanilla { canonical_id } => item_registry()
                .entry(*canonical_id)
                .map(|e| e.key)
                .unwrap_or("minecraft:air"),
            Self::Custom { modern_key, .. } => modern_key.as_str(),
        }
    }

    /// Returns pre-1.13 legacy item metadata (`damage` field) for `1.12.2` baseline.
    pub fn legacy_data(&self) -> i16 {
        match self {
            Self::Vanilla { canonical_id } => item_registry()
                .entry(*canonical_id)
                .map(|e| e.legacy_data)
                .unwrap_or(0),
            Self::Custom { legacy_data, .. } => *legacy_data,
        }
    }

    /// Returns pre-1.13 legacy item metadata adjusted for older clients (`1.7`–`1.12.2`).
    pub fn legacy_data_for_version(&self, version: WorldVersion) -> i16 {
        match self {
            Self::Vanilla { canonical_id } => {
                let era = legacy_era_index(version.protocol());
                (item_registry().legacy_packed(era, *canonical_id) & 0x0F) as i16
            }
            Self::Custom { legacy_data, .. } => *legacy_data,
        }
    }

    /// Returns the network item ID for the given client `WorldVersion`.
    pub fn id_for_version(&self, version: WorldVersion) -> i32 {
        match self {
            Self::Vanilla { canonical_id } => {
                let p = version.protocol();
                if p < 393 {
                    let era = legacy_era_index(p);
                    return i32::from(item_registry().legacy_packed(era, *canonical_id) >> 4);
                }
                if p >= 777 {
                    return i32::from(*canonical_id);
                }
                let era = modern_item_era_index(p);
                item_registry().modern_id(era, *canonical_id)
            }
            Self::Custom {
                legacy_id,
                protocol_id,
                ..
            } => {
                if version.is_legacy_flattening() {
                    *legacy_id
                } else {
                    *protocol_id
                }
            }
        }
    }
}

#[inline]
fn legacy_era_index(p: i32) -> usize {
    if p < 47 {
        0 // 1.7
    } else if p < 107 {
        1 // 1.8
    } else if p < 210 {
        2 // 1.9
    } else if p < 315 {
        3 // 1.10
    } else if p < 335 {
        4 // 1.11
    } else {
        5 // 1.12
    }
}

#[inline]
fn modern_item_era_index(p: i32) -> usize {
    if p < 401 {
        0 // 1.13
    } else if p < 477 {
        1 // 1.13.2
    } else if p < 573 {
        2 // 1.14
    } else if p < 735 {
        3 // 1.15
    } else if p < 751 {
        4 // 1.16
    } else if p < 755 {
        5 // 1.16.2
    } else if p < 757 {
        6 // 1.17
    } else if p < 759 {
        7 // 1.18
    } else if p < 761 {
        8 // 1.19
    } else if p < 762 {
        9 // 1.19.3
    } else if p < 763 {
        10 // 1.19.4
    } else if p < 765 {
        11 // 1.20 / 1.20.2
    } else if p < 766 {
        12 // 1.20.3
    } else if p < 767 {
        13 // 1.20.5
    } else if p < 768 {
        14 // 1.21
    } else if p < 769 {
        15 // 1.21.2
    } else if p < 770 {
        16 // 1.21.4
    } else if p < 771 {
        17 // 1.21.5
    } else if p < 772 {
        18 // 1.21.6
    } else if p < 773 {
        19 // 1.21.7
    } else if p < 774 {
        20 // 1.21.9
    } else if p < 775 {
        21 // 1.21.11
    } else if p < 776 {
        22 // 26.1
    } else {
        23 // 26.2
    }
}

fn normalize_item_alias(bare: &str) -> &str {
    match bare {
        "sign" => "oak_sign",
        "cactus_green" => "green_dye",
        "dandelion_yellow" => "yellow_dye",
        "rose_red" => "red_dye",
        "grass" => "short_grass",
        "grass_path" => "dirt_path",
        "chain" => "iron_chain",
        "scute" => "turtle_scute",
        "zombie_pigman_spawn_egg" => "zombified_piglin_spawn_egg",
        "pottery_shard_archer" => "archer_pottery_sherd",
        "pottery_shard_arms_up" => "arms_up_pottery_sherd",
        "pottery_shard_prize" => "prize_pottery_sherd",
        "pottery_shard_skull" => "skull_pottery_sherd",
        other => other,
    }
}
