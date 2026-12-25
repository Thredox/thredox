mod registry;

pub use registry::BlockEntry;

use registry::{block_registry, FLAG_AIR, FLAG_FLUID, FLAG_MOTION_BLOCKING, FLAG_SOLID};

use crate::types::WorldVersion;

/// Returns a slice of all built-in vanilla block descriptors (`1,286` canonical entries).
pub fn all_blocks() -> &'static [BlockEntry] {
    block_registry().blocks()
}

/// Finds a vanilla block entry by exact or unprefixed identifier.
pub fn find_block(key: &str) -> Option<&'static BlockEntry> {
    block_registry().find(key)
}

/// Version-aware block state handle covering all vanilla blocks across `1.7.2`–`26.3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VirtualBlock {
    Vanilla {
        canonical_state: u32,
        flags: u8,
    },
    Custom {
        is_air: bool,
        is_motion_blocking: bool,
        is_fluid: bool,
        legacy_17_state: u16,
        modern_state_id: u32,
    },
}

impl Default for VirtualBlock {
    fn default() -> Self {
        Self::AIR
    }
}

impl VirtualBlock {
    pub const AIR: Self = Self::Vanilla {
        canonical_state: 0,
        flags: FLAG_AIR,
    };
    pub const STONE: Self = Self::Vanilla {
        canonical_state: 1,
        flags: FLAG_SOLID | FLAG_MOTION_BLOCKING,
    };
    pub const BARRIER: Self = Self::Vanilla {
        canonical_state: 14381,
        flags: FLAG_SOLID | FLAG_MOTION_BLOCKING,
    };
    pub const GLASS: Self = Self::Vanilla {
        canonical_state: 661,
        flags: FLAG_MOTION_BLOCKING,
    };

    /// Constructs a block with explicit legacy `(id << 4 | meta)` and modern state IDs.
    pub const fn custom(
        is_air: bool,
        is_motion_blocking: bool,
        is_fluid: bool,
        legacy_17_state: u16,
        modern_state_id: u32,
    ) -> Self {
        Self::Custom {
            is_air,
            is_motion_blocking,
            is_fluid,
            legacy_17_state,
            modern_state_id,
        }
    }

    /// Resolves a blockstate string such as `minecraft:oak_stairs[facing=north]` or legacy alias.
    /// Unknown identifiers or malformed specs resolve safely to `minecraft:air`.
    pub fn from_blockstate_str(spec: &str) -> Self {
        block_registry().resolve_blockstate(spec)
    }

    /// Maps a pre-1.13 `(block_id << 4) | meta` integer from `.schematic` files.
    /// Unknown pre-1.13 block IDs resolve safely to `minecraft:air`.
    pub fn from_legacy_state(block_id: u16, meta: u8) -> Self {
        block_registry().resolve_legacy_state(block_id, meta)
    }

    #[inline]
    pub const fn is_air(&self) -> bool {
        match self {
            Self::Vanilla { flags, .. } => (*flags & FLAG_AIR) != 0,
            Self::Custom { is_air, .. } => *is_air,
        }
    }

    #[inline]
    pub const fn is_motion_blocking(&self) -> bool {
        match self {
            Self::Vanilla { flags, .. } => (*flags & FLAG_MOTION_BLOCKING) != 0,
            Self::Custom {
                is_motion_blocking, ..
            } => *is_motion_blocking,
        }
    }

    #[inline]
    pub const fn is_fluid(&self) -> bool {
        match self {
            Self::Vanilla { flags, .. } => (*flags & FLAG_FLUID) != 0,
            Self::Custom { is_fluid, .. } => *is_fluid,
        }
    }

    /// Returns the legacy `(block_id << 4) | meta` state for `1.7`–`1.8.9`.
    #[inline]
    pub fn legacy_state_id(&self, version: WorldVersion) -> u16 {
        match self {
            Self::Vanilla {
                canonical_state, ..
            } => {
                let v12 = block_registry().era_state(0, *canonical_state) as u16;
                downgrade_legacy_block(v12, version.protocol())
            }
            Self::Custom {
                legacy_17_state, ..
            } => *legacy_17_state,
        }
    }

    /// Returns the protocol block state ID for `1.9`–`26.3` (encoded into paletted containers).
    #[inline]
    pub fn protocol_state_id(&self, version: WorldVersion) -> u32 {
        match self {
            Self::Vanilla {
                canonical_state, ..
            } => {
                let p = version.protocol();
                if p < 393 {
                    let v12 = block_registry().era_state(0, *canonical_state) as u16;
                    return u32::from(downgrade_legacy_block(v12, p));
                }
                if p >= 777 {
                    return *canonical_state;
                }
                let era = modern_era_index(p);
                block_registry().era_state(era, *canonical_state)
            }
            Self::Custom {
                modern_state_id,
                legacy_17_state,
                ..
            } => {
                if version.is_legacy_flattening() {
                    u32::from(*legacy_17_state)
                } else {
                    *modern_state_id
                }
            }
        }
    }
}

#[inline]
fn modern_era_index(p: i32) -> usize {
    if p < 401 {
        1 // 1.13
    } else if p < 477 {
        2 // 1.13.2
    } else if p < 573 {
        3 // 1.14
    } else if p < 735 {
        4 // 1.15
    } else if p < 751 {
        5 // 1.16
    } else if p < 755 {
        6 // 1.16.2
    } else if p < 759 {
        7 // 1.17 / 1.18
    } else if p < 761 {
        8 // 1.19
    } else if p < 762 {
        9 // 1.19.3
    } else if p < 763 {
        10 // 1.19.4
    } else if p < 764 {
        11 // 1.20
    } else if p < 765 {
        12 // 1.20.2
    } else if p < 766 {
        13 // 1.20.3
    } else if p < 768 {
        14 // 1.20.5 / 1.21
    } else if p < 769 {
        15 // 1.21.2
    } else if p < 770 {
        16 // 1.21.4
    } else if p < 771 {
        17 // 1.21.5
    } else if p < 773 {
        18 // 1.21.6 / 1.21.7
    } else if p < 775 {
        19 // 1.21.9 / 1.21.11
    } else if p < 776 {
        20 // 26.1
    } else {
        21 // 26.2
    }
}

/// Steps down `1.12.2` `(id << 4 | meta)` to older pre-1.13 clients (`1.7`–`1.11`).
fn downgrade_legacy_block(v12: u16, protocol: i32) -> u16 {
    if protocol >= 335 {
        return v12;
    }
    let (mut id, mut meta) = (v12 >> 4, v12 & 0x0F);
    if protocol < 335 {
        match id {
            235..=250 => {
                meta = id - 235;
                id = 159;
            }
            251 => id = 159,
            252 => id = 35,
            _ => {}
        }
    }
    if protocol < 315 {
        match id {
            218 => id = 23,
            219..=234 => {
                meta = id - 219;
                id = 159;
            }
            _ => {}
        }
    }
    if protocol < 210 {
        match id {
            213 => {
                id = 87;
                meta = 0;
            }
            214 | 215 => {
                id = 112;
                meta = 0;
            }
            216 => {
                id = 155;
                meta = 0;
            }
            217 => {
                id = 0;
                meta = 0;
            }
            _ => {}
        }
    }
    if protocol < 107 {
        match id {
            198 => {
                id = 50;
                meta = 5;
            }
            199 | 200 => {
                id = 159;
                meta = 10;
            }
            201 | 202 => {
                id = 155;
                meta = 0;
            }
            203 => id = 156,
            204 => {
                id = 43;
                meta = 7;
            }
            205 => {
                id = 44;
                meta = (meta & 0x08) | 7;
            }
            206 => {
                id = 121;
                meta = 0;
            }
            207 => id = 141,
            208 => {
                id = 2;
                meta = 0;
            }
            209 => {
                id = 119;
                meta = 0;
            }
            210 | 211 => {
                id = 137;
                meta = 0;
            }
            212 => {
                id = 79;
                meta = 0;
            }
            255 => {
                id = 137;
                meta = 0;
            }
            _ => {}
        }
    }
    if protocol < 47 {
        match id {
            1 | 3 | 12 => meta = 0,
            165 => {
                id = 35;
                meta = 5;
            }
            166 => {
                id = 20;
                meta = 0;
            }
            167 => id = 96,
            168 => {
                id = 98;
                meta = 0;
            }
            169 => {
                id = 89;
                meta = 0;
            }
            176 => id = 63,
            177 => id = 68,
            178 => id = 151,
            179 => {
                id = 24;
                meta = 0;
            }
            180 => id = 128,
            181 => {
                id = 43;
                meta = 1;
            }
            182 => {
                id = 44;
                meta = (meta & 0x08) | 1;
            }
            183..=187 => id = 107,
            188..=192 => {
                id = 85;
                meta = 0;
            }
            193..=197 => id = 64,
            _ => {}
        }
    }
    (id << 4) | (meta & 0x0F)
}

/// Resolves a block entity registry ID for `1.18+` chunk packets across protocol versions (`757`–`777`).
pub fn block_entity_protocol_id_for_version(modern_id: &str, version: WorldVersion) -> Option<i32> {
    const MAX_PROTO: i32 = i32::MAX;
    const BLOCK_ENTITIES: &[(&str, i32, i32)] = &[
        ("furnace", 0, MAX_PROTO),
        ("chest", 0, MAX_PROTO),
        ("trapped_chest", 0, MAX_PROTO),
        ("ender_chest", 0, MAX_PROTO),
        ("jukebox", 0, MAX_PROTO),
        ("dispenser", 0, MAX_PROTO),
        ("dropper", 0, MAX_PROTO),
        ("sign", 0, MAX_PROTO),
        ("hanging_sign", 761, MAX_PROTO),
        ("mob_spawner", 0, MAX_PROTO),
        ("creaking_heart", 768, MAX_PROTO),
        ("piston", 0, MAX_PROTO),
        ("brewing_stand", 0, MAX_PROTO),
        ("enchanting_table", 0, MAX_PROTO),
        ("end_portal", 0, MAX_PROTO),
        ("beacon", 0, MAX_PROTO),
        ("skull", 0, MAX_PROTO),
        ("daylight_detector", 0, MAX_PROTO),
        ("hopper", 0, MAX_PROTO),
        ("comparator", 0, MAX_PROTO),
        ("banner", 0, MAX_PROTO),
        ("structure_block", 0, MAX_PROTO),
        ("end_gateway", 0, MAX_PROTO),
        ("command_block", 0, MAX_PROTO),
        ("shulker_box", 0, MAX_PROTO),
        ("bed", 0, 776),
        ("conduit", 0, MAX_PROTO),
        ("barrel", 0, MAX_PROTO),
        ("smoker", 0, MAX_PROTO),
        ("blast_furnace", 0, MAX_PROTO),
        ("lectern", 0, MAX_PROTO),
        ("bell", 0, MAX_PROTO),
        ("jigsaw", 0, MAX_PROTO),
        ("campfire", 0, MAX_PROTO),
        ("beehive", 0, MAX_PROTO),
        ("sculk_sensor", 0, MAX_PROTO),
        ("calibrated_sculk_sensor", 763, MAX_PROTO),
        ("sculk_catalyst", 759, MAX_PROTO),
        ("sculk_shrieker", 759, MAX_PROTO),
        ("chiseled_bookshelf", 761, MAX_PROTO),
        ("shelf", 773, MAX_PROTO),
        ("brushable_block", 762, MAX_PROTO),
        ("decorated_pot", 762, MAX_PROTO),
        ("crafter", 765, MAX_PROTO),
        ("trial_spawner", 765, MAX_PROTO),
        ("vault", 766, MAX_PROTO),
        ("test_block", 770, MAX_PROTO),
        ("test_instance_block", 770, MAX_PROTO),
        ("copper_golem_statue", 773, MAX_PROTO),
        ("potent_sulfur", 776, MAX_PROTO),
    ];

    let bare = modern_id.strip_prefix("minecraft:").unwrap_or(modern_id);
    let canonical = match bare {
        "sign" | "oak_sign" | "oak_wall_sign" => "sign",
        "hanging_sign" | "oak_hanging_sign" | "oak_wall_hanging_sign" => "hanging_sign",
        "mob_spawner" | "spawner" => "mob_spawner",
        "skull" | "player_head" | "skeleton_skull" => "skull",
        "lit_furnace" => "furnace",
        "suspicious_sand" | "suspicious_gravel" => "brushable_block",
        other => other,
    };
    let p = version.protocol();
    BLOCK_ENTITIES
        .iter()
        .filter(|&&(_, min_p, max_p)| p >= min_p && p < max_p)
        .enumerate()
        .find(|&(_, &(key, _, _))| key == canonical)
        .and_then(|(idx, _)| i32::try_from(idx).ok())
}

/// Resolves the protocol block registry ID (`minecraft:block`) for `key` at `version`.
pub fn block_registry_id_for_version(key: &str, version: WorldVersion) -> Option<i32> {
    let reg = block_registry();
    let bare = key.strip_prefix("minecraft:").unwrap_or(key);
    let block_idx = reg.index_of(bare)?;
    let p = version.protocol();
    if p < 393 {
        return reg.legacy_block_id(block_idx);
    }
    if p >= 777 {
        return Some(i32::from(block_idx));
    }
    reg.era_block_id(modern_era_index(p), block_idx)
}

/// Resolves a block entity registry ID for baseline `1.19` chunk packets.
pub fn block_entity_protocol_id(modern_id: &str) -> Option<i32> {
    block_entity_protocol_id_for_version(modern_id, WorldVersion::V1_19)
}
