use crate::error::{LimboError, LimboResult};
use crate::storage::BitStorage;
use crate::types::WorldVersion;

/// Fixed 16x16x16 block storage for `1.7.2`–`1.8.9` storing `(block_id << 4) | (meta & 0xF)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockStorage17 {
    blocks: Box<[u16; 4096]>,
    non_air_count: u16,
}

impl BlockStorage17 {
    /// Creates an empty air-filled legacy section.
    pub fn new() -> Self {
        Self {
            blocks: Box::new([0; 4096]),
            non_air_count: 0,
        }
    }

    #[inline]
    pub fn non_air_count(&self) -> u16 {
        self.non_air_count
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.non_air_count == 0
    }

    /// Reads the raw 16-bit `(block_id << 4 | meta)` state at `(x, y, z)` in `0..16`.
    pub fn get(&self, x: usize, y: usize, z: usize) -> LimboResult<u16> {
        let idx = block_index(x, y, z)?;
        Ok(self.blocks[idx])
    }

    /// Sets the raw 16-bit `(block_id << 4 | meta)` state at `(x, y, z)` in `0..16`.
    pub fn set(&mut self, x: usize, y: usize, z: usize, state: u16) -> LimboResult<()> {
        let idx = block_index(x, y, z)?;
        let prev = self.blocks[idx];
        if (prev >> 4) == 0 && (state >> 4) != 0 {
            self.non_air_count = self.non_air_count.saturating_add(1);
        } else if (prev >> 4) != 0 && (state >> 4) == 0 {
            self.non_air_count = self.non_air_count.saturating_sub(1);
        }
        self.blocks[idx] = state;
        Ok(())
    }

    /// Encodes either pass `0` (4096 block ID bytes) or pass `1` (2048 metadata nibble bytes) for `1.7.x`.
    pub fn write_pass_1_7(&self, buf: &mut Vec<u8>, pass: u8) -> LimboResult<()> {
        match pass {
            0 => {
                buf.reserve(4096);
                for &raw in self.blocks.iter() {
                    buf.push(((raw >> 4) & 0xFF) as u8);
                }
                Ok(())
            }
            1 => {
                buf.reserve(2048);
                for pair in self.blocks.as_chunks::<2>().0 {
                    let lo = (pair[0] & 0x0F) as u8;
                    let hi = (pair[1] & 0x0F) as u8;
                    buf.push((hi << 4) | lo);
                }
                Ok(())
            }
            other => Err(LimboError::Storage(format!(
                "invalid 1.7 block storage pass {other}"
            ))),
        }
    }

    /// Encodes all 4096 entries as little-endian `u16` pairs (`8192` bytes) for `1.8.x`.
    pub fn write_1_8(&self, buf: &mut Vec<u8>) {
        buf.reserve(8192);
        for &raw in self.blocks.iter() {
            buf.extend_from_slice(&raw.to_le_bytes());
        }
    }
}

impl Default for BlockStorage17 {
    fn default() -> Self {
        Self::new()
    }
}

/// Palette representation shared between block and biome containers (`1.9`–`26.3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PalettedContainer {
    SingleValue(u32),
    Indirect {
        palette: Vec<u32>,
        storage: BitStorage,
    },
    Direct {
        storage: BitStorage,
    },
}

/// Version-aware paletted 16x16x16 block storage (`1.9`–`26.3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockStoragePaletted {
    version: WorldVersion,
    air_id: u32,
    non_air_count: u16,
    container: PalettedContainer,
}

impl BlockStoragePaletted {
    /// Creates an air-filled section in `SingleValue` mode.
    pub fn new(version: WorldVersion, air_id: u32) -> Self {
        Self {
            version,
            air_id,
            non_air_count: 0,
            container: PalettedContainer::SingleValue(air_id),
        }
    }

    /// Creates a uniformly filled section in `SingleValue` mode.
    pub fn filled(version: WorldVersion, state_id: u32, air_id: u32) -> Self {
        let non_air_count = if state_id == air_id { 0 } else { 4096 };
        Self {
            version,
            air_id,
            non_air_count,
            container: PalettedContainer::SingleValue(state_id),
        }
    }

    #[inline]
    pub fn non_air_count(&self) -> u16 {
        self.non_air_count
    }

    #[inline]
    pub fn version(&self) -> WorldVersion {
        self.version
    }

    #[inline]
    pub fn container(&self) -> &PalettedContainer {
        &self.container
    }

    /// Reads the global block state ID at section coordinates `(x, y, z)` in `0..16`.
    pub fn get(&self, x: usize, y: usize, z: usize) -> LimboResult<u32> {
        let idx = block_index(x, y, z)?;
        self.get_at_index(idx)
    }

    /// Reads the global block state ID at linear index `(y << 8) | (z << 4) | x`.
    pub fn get_at_index(&self, idx: usize) -> LimboResult<u32> {
        match &self.container {
            PalettedContainer::SingleValue(id) => {
                if idx >= 4096 {
                    return Err(LimboError::Storage(format!(
                        "section index {idx} out of bounds"
                    )));
                }
                Ok(*id)
            }
            PalettedContainer::Indirect { palette, storage } => {
                let palette_idx = storage.get(idx)? as usize;
                palette.get(palette_idx).copied().ok_or_else(|| {
                    LimboError::Storage(format!(
                        "palette index {palette_idx} missing from palette len {}",
                        palette.len()
                    ))
                })
            }
            PalettedContainer::Direct { storage } => storage.get(idx),
        }
    }

    /// Writes a global block state ID at section coordinates `(x, y, z)` in `0..16`.
    pub fn set(&mut self, x: usize, y: usize, z: usize, state_id: u32) -> LimboResult<()> {
        let idx = block_index(x, y, z)?;
        let prev = self.get_at_index(idx)?;
        if prev == self.air_id && state_id != self.air_id {
            self.non_air_count = self.non_air_count.saturating_add(1);
        } else if prev != self.air_id && state_id == self.air_id {
            self.non_air_count = self.non_air_count.saturating_sub(1);
        }
        self.set_at_index(idx, state_id)
    }

    fn set_at_index(&mut self, idx: usize, state_id: u32) -> LimboResult<()> {
        match &mut self.container {
            PalettedContainer::SingleValue(existing) => {
                if *existing == state_id {
                    return Ok(());
                }
                let palette = vec![*existing, state_id];
                let mut storage = BitStorage::new(self.version, 4, 4096)?;
                storage.set(idx, 1)?;
                self.container = PalettedContainer::Indirect { palette, storage };
                Ok(())
            }
            PalettedContainer::Indirect { palette, storage } => {
                if let Some(pos) = palette.iter().position(|&entry| entry == state_id) {
                    return storage.set(idx, pos as u32);
                }
                let bits = storage.bits_per_entry();
                let capacity = 1usize << bits;
                if palette.len() < capacity {
                    let new_idx = palette.len() as u32;
                    palette.push(state_id);
                    return storage.set(idx, new_idx);
                }
                let next_bits = bits + 1;
                if next_bits <= 8 {
                    let mut resized = storage.resized(next_bits)?;
                    let new_idx = palette.len() as u32;
                    palette.push(state_id);
                    resized.set(idx, new_idx)?;
                    *storage = resized;
                    Ok(())
                } else {
                    let direct_bits = global_block_bits(self.version);
                    let mut direct = BitStorage::new(self.version, direct_bits, 4096)?;
                    for cell in 0..4096 {
                        let p_idx = storage.get(cell)? as usize;
                        let global_id = palette.get(p_idx).copied().ok_or_else(|| {
                            LimboError::Storage(format!(
                                "invalid palette entry {p_idx} during Direct promotion"
                            ))
                        })?;
                        direct.set(cell, global_id)?;
                    }
                    direct.set(idx, state_id)?;
                    self.container = PalettedContainer::Direct { storage: direct };
                    Ok(())
                }
            }
            PalettedContainer::Direct { storage } => storage.set(idx, state_id),
        }
    }

    /// Writes the paletted block section payload (`bits_per_entry + palette + packed longs`).
    pub fn write_wire(&self, buf: &mut Vec<u8>) -> LimboResult<()> {
        match &self.container {
            PalettedContainer::SingleValue(id) => {
                if self.version.uses_chunk_with_light() {
                    buf.push(0);
                    mc_protocol::write_varint(buf, *id as i32);
                    if !self.version.omits_long_array_length_prefix() {
                        mc_protocol::write_varint(buf, 0);
                    }
                } else {
                    // Versions before 1.18 do not accept 0-bit single-value containers on the wire.
                    buf.push(4);
                    mc_protocol::write_varint(buf, 1);
                    mc_protocol::write_varint(buf, *id as i32);
                    let zeros = BitStorage::new(self.version, 4, 4096)?;
                    zeros.write_wire(buf, self.version);
                }
                Ok(())
            }
            PalettedContainer::Indirect { palette, storage } => {
                buf.push(storage.bits_per_entry() as u8);
                mc_protocol::write_varint(buf, palette.len() as i32);
                for &state_id in palette {
                    mc_protocol::write_varint(buf, state_id as i32);
                }
                storage.write_wire(buf, self.version);
                Ok(())
            }
            PalettedContainer::Direct { storage } => {
                buf.push(storage.bits_per_entry() as u8);
                if self.version.is_legacy_flattening() {
                    mc_protocol::write_varint(buf, 0);
                }
                storage.write_wire(buf, self.version);
                Ok(())
            }
        }
    }
}

/// Global bits-per-entry used when block storage promotes past 8-bit indirect palettes.
pub const fn global_block_bits(version: WorldVersion) -> usize {
    if version.protocol() < 393 {
        13
    } else if version.protocol() < 753 {
        14
    } else {
        15
    }
}

#[inline]
fn block_index(x: usize, y: usize, z: usize) -> LimboResult<usize> {
    if x >= 16 || y >= 16 || z >= 16 {
        return Err(LimboError::InvalidBounds(format!(
            "section block coordinates ({x}, {y}, {z}) must be within 0..16"
        )));
    }
    Ok((y << 8) | (z << 4) | x)
}
