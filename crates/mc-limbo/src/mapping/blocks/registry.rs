use std::collections::HashMap;
use std::io::Read;
use std::sync::OnceLock;

use flate2::read::GzDecoder;

use super::VirtualBlock;

const BLOCKS_GZ: &[u8] = include_bytes!("../../../data/blocks_registry.bin.gz");
const ASSET_MAGIC: &[u8; 8] = b"THDXBLK1";
const STRING_MASK: u8 = 0xA5;

pub(crate) const FLAG_AIR: u8 = 0x01;
pub(crate) const FLAG_SOLID: u8 = 0x02;
pub(crate) const FLAG_MOTION_BLOCKING: u8 = 0x04;
pub(crate) const FLAG_FLUID: u8 = 0x08;

/// Metadata and canonical state range for a vanilla block across `1.7.2`–`26.3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockEntry {
    pub key: &'static str,
    pub is_air: bool,
    pub is_solid: bool,
    pub is_motion_blocking: bool,
    pub is_fluid: bool,
    pub base_state: u32,
    pub default_offset: u16,
    pub state_count: u16,
    pub(crate) axes_start: u32,
    pub(crate) axes_len: u8,
}

#[derive(Debug, Clone)]
struct BlockAxis {
    prop_id: u16,
    default_pos: u8,
    values: Vec<u16>,
}

/// Decoded vanilla block, blockstate property, and multi-version state lookup tables.
pub(crate) struct BlockRegistry {
    prop_names: Vec<&'static str>,
    val_names: Vec<&'static str>,
    blocks: Vec<BlockEntry>,
    by_name: HashMap<&'static str, u16>,
    axes: Vec<BlockAxis>,
    legacy_to_263: Vec<u32>,
    era_states: Vec<u16>,
    era_block_tables: Vec<OnceLock<Vec<u32>>>,
    num_states: usize,
}

struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn read_u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn read_u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

fn leak_string_pool(raw_masked: &[u8], expected_count: usize) -> Option<Vec<&'static str>> {
    let mut unmasked = Vec::with_capacity(raw_masked.len());
    for &b in raw_masked {
        unmasked.push(b ^ STRING_MASK);
    }

    // Extract lengths cleanly before allocating the single leaked UTF-8 text arena.
    let mut ranges = Vec::with_capacity(expected_count);
    let mut cur = 0usize;
    let mut flat_text = Vec::with_capacity(unmasked.len());
    for _ in 0..expected_count {
        let len = usize::from(*unmasked.get(cur)?);
        cur += 1;
        let end = cur.checked_add(len)?;
        let bytes = unmasked.get(cur..end)?;
        let start = flat_text.len();
        flat_text.extend_from_slice(bytes);
        ranges.push((start, flat_text.len()));
        cur = end;
    }
    if cur != unmasked.len() {
        return None;
    }
    let text = String::from_utf8(flat_text).ok()?;
    let leaked: &'static str = Box::leak(text.into_boxed_str());
    let mut out = Vec::with_capacity(expected_count);
    for (s, e) in ranges {
        out.push(leaked.get(s..e)?);
    }
    Some(out)
}

impl BlockRegistry {
    fn decode() -> Option<Self> {
        let mut decoder = GzDecoder::new(BLOCKS_GZ);
        let mut raw = Vec::with_capacity(1_700_000);
        decoder.read_to_end(&mut raw).ok()?;

        let mut reader = BinReader::new(&raw);
        let magic = reader.take(8)?;
        if magic != ASSET_MAGIC {
            return None;
        }

        let num_props = usize::from(reader.read_u16()?);
        let num_vals = usize::from(reader.read_u16()?);
        let num_blocks = usize::from(reader.read_u16()?);
        let num_states = usize::try_from(reader.read_u32()?).ok()?;
        let num_eras = usize::from(reader.read_u8()?);
        let pool_len = usize::try_from(reader.read_u32()?).ok()?;

        let pool_masked = reader.take(pool_len)?;
        let mut strings = leak_string_pool(pool_masked, num_props + num_vals + num_blocks)?;
        let block_names = strings.split_off(num_props + num_vals);
        let val_names = strings.split_off(num_props);
        let prop_names = strings;

        let mut blocks = Vec::with_capacity(num_blocks);
        let mut by_name = HashMap::with_capacity(num_blocks);
        let mut axes = Vec::with_capacity(num_blocks * 2);
        let mut running_state = 0u32;

        for (idx, &key) in block_names.iter().enumerate() {
            let flags = reader.read_u8()?;
            let default_offset = reader.read_u16()?;
            let state_count = reader.read_u16()?;
            let num_axes = reader.read_u8()?;
            let axes_start = u32::try_from(axes.len()).ok()?;

            for _ in 0..num_axes {
                let prop_id = reader.read_u16()?;
                let default_pos = reader.read_u8()?;
                let nvals = usize::from(reader.read_u8()?);
                let mut values = Vec::with_capacity(nvals);
                for _ in 0..nvals {
                    values.push(reader.read_u16()?);
                }
                axes.push(BlockAxis {
                    prop_id,
                    default_pos,
                    values,
                });
            }

            let bare = key.strip_prefix("minecraft:").unwrap_or(key);
            by_name.insert(bare, u16::try_from(idx).ok()?);
            blocks.push(BlockEntry {
                key,
                is_air: (flags & FLAG_AIR) != 0,
                is_solid: (flags & FLAG_SOLID) != 0,
                is_motion_blocking: (flags & FLAG_MOTION_BLOCKING) != 0,
                is_fluid: (flags & FLAG_FLUID) != 0,
                base_state: running_state,
                default_offset,
                state_count,
                axes_start,
                axes_len: num_axes,
            });
            running_state = running_state.checked_add(u32::from(state_count))?;
        }
        if running_state as usize != num_states {
            return None;
        }

        let mut legacy_to_263 = Vec::with_capacity(4096);
        for _ in 0..4096 {
            legacy_to_263.push(reader.read_u32()?);
        }

        let total_cells = num_eras.checked_mul(num_states)?;
        let mut era_states = Vec::with_capacity(total_cells);
        for _ in 0..num_eras {
            let mut acc = 0u16;
            for _ in 0..num_states {
                let delta = reader.read_u16()?;
                acc = acc.wrapping_add(delta);
                era_states.push(acc);
            }
        }

        let era_block_tables = (0..num_eras).map(|_| OnceLock::new()).collect();
        Some(Self {
            prop_names,
            val_names,
            blocks,
            by_name,
            axes,
            legacy_to_263,
            era_states,
            era_block_tables,
            num_states,
        })
    }

    fn fallback_minimal() -> Self {
        let mut by_name = HashMap::new();
        by_name.insert("air", 0);
        by_name.insert("stone", 1);
        let blocks = vec![
            BlockEntry {
                key: "minecraft:air",
                is_air: true,
                is_solid: false,
                is_motion_blocking: false,
                is_fluid: false,
                base_state: 0,
                default_offset: 0,
                state_count: 1,
                axes_start: 0,
                axes_len: 0,
            },
            BlockEntry {
                key: "minecraft:stone",
                is_air: false,
                is_solid: true,
                is_motion_blocking: true,
                is_fluid: false,
                base_state: 1,
                default_offset: 0,
                state_count: 1,
                axes_start: 0,
                axes_len: 0,
            },
        ];
        Self {
            prop_names: Vec::new(),
            val_names: Vec::new(),
            blocks,
            by_name,
            axes: Vec::new(),
            legacy_to_263: vec![u32::MAX; 4096],
            era_states: Vec::new(),
            era_block_tables: Vec::new(),
            num_states: 2,
        }
    }

    pub fn blocks(&self) -> &[BlockEntry] {
        &self.blocks
    }

    pub fn index_of(&self, bare: &str) -> Option<u16> {
        self.by_name.get(bare).copied()
    }

    pub fn find(&self, key: &str) -> Option<&BlockEntry> {
        let bare = key.strip_prefix("minecraft:").unwrap_or(key);
        let idx = *self.by_name.get(bare)?;
        self.blocks.get(usize::from(idx))
    }

    pub fn era_state(&self, era: usize, canonical_state: u32) -> u32 {
        let idx = era
            .saturating_mul(self.num_states)
            .saturating_add(canonical_state as usize);
        u32::from(self.era_states.get(idx).copied().unwrap_or(0))
    }

    pub fn legacy_block_id(&self, block_idx: u16) -> Option<i32> {
        let entry = self.blocks.get(usize::from(block_idx))?;
        let end_state = entry.base_state + u32::from(entry.state_count);
        for block_id in 0..256 {
            let canon = self
                .legacy_to_263
                .get(block_id << 4)
                .copied()
                .unwrap_or(u32::MAX);
            if canon >= entry.base_state && canon < end_state {
                return i32::try_from(block_id).ok();
            }
        }
        None
    }

    pub fn era_block_id(&self, era: usize, block_idx: u16) -> Option<i32> {
        let entry = self.blocks.get(usize::from(block_idx))?;
        let sorted_states = self.era_block_tables.get(era)?.get_or_init(|| {
            let mut states: Vec<u32> = self
                .blocks
                .iter()
                .map(|b| self.era_state(era, b.base_state + u32::from(b.default_offset)))
                .collect();
            states.sort_unstable();
            states.dedup();
            states
        });
        let target = self.era_state(era, entry.base_state + u32::from(entry.default_offset));
        sorted_states
            .binary_search(&target)
            .ok()
            .and_then(|pos| i32::try_from(pos).ok())
    }

    pub fn resolve_blockstate(&self, spec: &str) -> VirtualBlock {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return VirtualBlock::AIR;
        }
        let (base_raw, props_raw) = match trimmed.split_once('[') {
            Some((name, rest)) => match rest.strip_suffix(']') {
                Some(inner) => (name.trim(), Some(inner.trim())),
                None => return VirtualBlock::AIR,
            },
            None => (trimmed, None),
        };

        let bare_in = base_raw.strip_prefix("minecraft:").unwrap_or(base_raw);
        if bare_in.is_empty() || base_raw.contains(']') {
            return VirtualBlock::AIR;
        }

        let (canonical_bare, forced_lit_true) = normalize_block_alias(bare_in, props_raw);
        let Some(&block_idx) = self.by_name.get(canonical_bare) else {
            return VirtualBlock::AIR;
        };
        let Some(entry) = self.blocks.get(usize::from(block_idx)) else {
            return VirtualBlock::AIR;
        };
        let flags = entry_flags(entry);

        if props_raw.is_none_or(str::is_empty) && !forced_lit_true {
            return VirtualBlock::Vanilla {
                canonical_state: entry.base_state + u32::from(entry.default_offset),
                flags,
            };
        }

        let ax_start = entry.axes_start as usize;
        let ax_end = ax_start + usize::from(entry.axes_len);
        let Some(block_axes) = self.axes.get(ax_start..ax_end) else {
            return VirtualBlock::AIR;
        };

        let mut positions = [0u8; 8];
        for (i, ax) in block_axes.iter().take(positions.len()).enumerate() {
            positions[i] = ax.default_pos;
        }
        if forced_lit_true {
            self.apply_property(block_axes, &mut positions, "lit", "true");
        }
        if let Some(props) = props_raw {
            let is_wall = canonical_bare.ends_with("_wall");
            for pair in props.split(',') {
                let pair = pair.trim();
                if pair.is_empty() {
                    continue;
                }
                let Some((k_raw, v_raw)) = pair.split_once('=') else {
                    return VirtualBlock::AIR;
                };
                let k = k_raw.trim();
                let mut v = v_raw.trim();
                if is_wall && matches!(k, "north" | "south" | "east" | "west") {
                    v = match v {
                        "true" => "low",
                        "false" => "none",
                        other => other,
                    };
                }
                self.apply_property(block_axes, &mut positions, k, v);
            }
        }

        let mut offset = 0usize;
        for (i, ax) in block_axes.iter().take(positions.len()).enumerate() {
            offset = offset * ax.values.len() + usize::from(positions[i]);
        }
        let state = entry.base_state + u32::try_from(offset).unwrap_or(0);
        VirtualBlock::Vanilla {
            canonical_state: state,
            flags,
        }
    }

    fn apply_property(
        &self,
        block_axes: &[BlockAxis],
        positions: &mut [u8; 8],
        key: &str,
        val: &str,
    ) {
        for (ax_i, ax) in block_axes.iter().take(positions.len()).enumerate() {
            if self.prop_names.get(usize::from(ax.prop_id)) == Some(&key) {
                for (pos, &val_id) in ax.values.iter().enumerate() {
                    if self.val_names.get(usize::from(val_id)) == Some(&val) {
                        positions[ax_i] = pos as u8;
                        return;
                    }
                }
                return;
            }
        }
    }

    pub fn resolve_legacy_state(&self, block_id: u16, meta: u8) -> VirtualBlock {
        if block_id >= 256 {
            return VirtualBlock::AIR;
        }
        let slot = (usize::from(block_id) << 4) | usize::from(meta & 0x0F);
        let canonical = self.legacy_to_263.get(slot).copied().unwrap_or(u32::MAX);
        if canonical == u32::MAX {
            return VirtualBlock::AIR;
        }
        let idx = self
            .blocks
            .partition_point(|b| b.base_state <= canonical)
            .saturating_sub(1);
        let flags = self.blocks.get(idx).map(entry_flags).unwrap_or(FLAG_AIR);
        VirtualBlock::Vanilla {
            canonical_state: canonical,
            flags,
        }
    }
}

fn entry_flags(entry: &BlockEntry) -> u8 {
    let mut f = 0u8;
    if entry.is_air {
        f |= FLAG_AIR;
    }
    if entry.is_solid {
        f |= FLAG_SOLID;
    }
    if entry.is_motion_blocking {
        f |= FLAG_MOTION_BLOCKING;
    }
    if entry.is_fluid {
        f |= FLAG_FLUID;
    }
    f
}

fn normalize_block_alias<'a>(bare: &'a str, props_raw: Option<&str>) -> (&'a str, bool) {
    match bare {
        "grass" => ("short_grass", false),
        "grass_path" => ("dirt_path", false),
        "chain" => ("iron_chain", false),
        "sign" | "standing_sign" => ("oak_sign", false),
        "wall_sign" => ("oak_wall_sign", false),
        "flowing_water" => ("water", false),
        "flowing_lava" => ("lava", false),
        "skull" => ("player_head", false),
        "lit_furnace" => ("furnace", true),
        "lit_redstone_lamp" => ("redstone_lamp", true),
        "double_stone_slab" => ("smooth_stone", false),
        "cauldron" => {
            if let Some(props) = props_raw {
                for pair in props.split(',') {
                    if let Some((k, v)) = pair.split_once('=') {
                        if k.trim() == "level" && v.trim() != "0" {
                            return ("water_cauldron", false);
                        }
                    }
                }
            }
            ("cauldron", false)
        }
        other => (other, false),
    }
}

pub(crate) fn block_registry() -> &'static BlockRegistry {
    static INSTANCE: OnceLock<BlockRegistry> = OnceLock::new();
    INSTANCE.get_or_init(|| BlockRegistry::decode().unwrap_or_else(BlockRegistry::fallback_minimal))
}
