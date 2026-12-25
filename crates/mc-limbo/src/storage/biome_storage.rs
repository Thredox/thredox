use crate::error::{LimboError, LimboResult};
use crate::storage::{BitStorage, PalettedContainer};
use crate::types::WorldVersion;

/// Number of 3D biome cells per 16x16x16 chunk section (`4 * 4 * 4`).
pub const SECTION_BIOME_COUNT: usize = 64;

/// Number of biome entries per chunk column on `1.15`–`1.17.1` (`4 * 64 * 4`).
pub const GRID_1024_BIOME_COUNT: usize = 1024;

/// Version-aware biome storage covering `1.7`–`26.3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BiomeStorage {
    /// `1.7.2`–`1.12.2`: 256 horizontal column bytes (`z * 16 + x`).
    Legacy256(Box<[u8; 256]>),
    /// `1.13`–`1.14.4`: 256 horizontal column `i32` IDs (`z * 16 + x`).
    Flat256(Box<[i32; 256]>),
    /// `1.15`–`1.17.1`: 1024 4x4x4 cells covering Y `0..256`.
    Grid1024(Vec<i32>),
    /// `1.18`–`26.3`: 4x4x4 paletted biome container per 16-block vertical section.
    Paletted118(BiomeStoragePaletted),
}

impl BiomeStorage {
    /// Writes column-level biome arrays (`1.7`–`1.17.1`). Returns an error for `1.18+` per-section storage.
    pub fn write_column_wire(&self, buf: &mut Vec<u8>, version: WorldVersion) -> LimboResult<()> {
        match self {
            Self::Legacy256(bytes) => {
                buf.extend_from_slice(bytes.as_slice());
                Ok(())
            }
            Self::Flat256(ids) => {
                for &id in ids.iter() {
                    buf.extend_from_slice(&id.to_be_bytes());
                }
                Ok(())
            }
            Self::Grid1024(ids) => {
                if version.protocol() >= 751 {
                    mc_protocol::write_varint(buf, ids.len() as i32);
                    for &id in ids {
                        mc_protocol::write_varint(buf, id);
                    }
                } else {
                    for &id in ids {
                        buf.extend_from_slice(&id.to_be_bytes());
                    }
                }
                Ok(())
            }
            Self::Paletted118(_) => Err(LimboError::Storage(
                "1.18+ biomes are encoded per chunk section, not at chunk column level".to_string(),
            )),
        }
    }
}

/// 4x4x4 paletted biome container used inside each `1.18+` chunk section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiomeStoragePaletted {
    version: WorldVersion,
    container: PalettedContainer,
}

impl BiomeStoragePaletted {
    /// Direct bits-per-entry threshold used for biome registries (`1.18`–`26.3`).
    pub const DIRECT_BITS: usize = 6;

    /// Creates a section biome container uniformly filled with `biome_id`.
    pub fn new(version: WorldVersion, biome_id: u32) -> Self {
        Self {
            version,
            container: PalettedContainer::SingleValue(biome_id),
        }
    }

    pub fn container(&self) -> &PalettedContainer {
        &self.container
    }

    /// Reads the biome registry ID at 4x4x4 cell coordinates `(x, y, z)` in `0..4`.
    pub fn get(&self, x: usize, y: usize, z: usize) -> LimboResult<u32> {
        let idx = biome_cell_index(x, y, z)?;
        self.get_at_index(idx)
    }

    /// Reads the biome registry ID at linear index `(y << 4) | (z << 2) | x`.
    pub fn get_at_index(&self, idx: usize) -> LimboResult<u32> {
        if idx >= SECTION_BIOME_COUNT {
            return Err(LimboError::Storage(format!(
                "biome index {idx} out of bounds ({SECTION_BIOME_COUNT})"
            )));
        }
        match &self.container {
            PalettedContainer::SingleValue(id) => Ok(*id),
            PalettedContainer::Indirect { palette, storage } => {
                let p_idx = storage.get(idx)? as usize;
                palette.get(p_idx).copied().ok_or_else(|| {
                    LimboError::Storage(format!("biome palette index {p_idx} out of range"))
                })
            }
            PalettedContainer::Direct { storage } => storage.get(idx),
        }
    }

    /// Writes a biome registry ID at 4x4x4 cell coordinates `(x, y, z)` in `0..4`.
    pub fn set(&mut self, x: usize, y: usize, z: usize, biome_id: u32) -> LimboResult<()> {
        let idx = biome_cell_index(x, y, z)?;
        self.set_at_index(idx, biome_id)
    }

    /// Writes a biome registry ID at linear index `0..64`.
    pub fn set_at_index(&mut self, idx: usize, biome_id: u32) -> LimboResult<()> {
        if idx >= SECTION_BIOME_COUNT {
            return Err(LimboError::Storage(format!(
                "biome index {idx} out of bounds ({SECTION_BIOME_COUNT})"
            )));
        }
        match &mut self.container {
            PalettedContainer::SingleValue(existing) => {
                if *existing == biome_id {
                    return Ok(());
                }
                let palette = vec![*existing, biome_id];
                let mut storage = BitStorage::new(self.version, 1, SECTION_BIOME_COUNT)?;
                storage.set(idx, 1)?;
                self.container = PalettedContainer::Indirect { palette, storage };
                Ok(())
            }
            PalettedContainer::Indirect { palette, storage } => {
                if let Some(pos) = palette.iter().position(|&id| id == biome_id) {
                    return storage.set(idx, pos as u32);
                }
                let bits = storage.bits_per_entry();
                let cap = 1usize << bits;
                if palette.len() < cap {
                    let pos = palette.len() as u32;
                    palette.push(biome_id);
                    return storage.set(idx, pos);
                }
                let next_bits = bits + 1;
                if next_bits <= 3 {
                    let mut resized = storage.resized(next_bits)?;
                    let pos = palette.len() as u32;
                    palette.push(biome_id);
                    resized.set(idx, pos)?;
                    *storage = resized;
                    Ok(())
                } else {
                    let mut direct =
                        BitStorage::new(self.version, Self::DIRECT_BITS, SECTION_BIOME_COUNT)?;
                    for cell in 0..SECTION_BIOME_COUNT {
                        let p_idx = storage.get(cell)? as usize;
                        let val = palette.get(p_idx).copied().ok_or_else(|| {
                            LimboError::Storage(format!(
                                "invalid biome palette entry {p_idx} during Direct promotion"
                            ))
                        })?;
                        direct.set(cell, val)?;
                    }
                    direct.set(idx, biome_id)?;
                    self.container = PalettedContainer::Direct { storage: direct };
                    Ok(())
                }
            }
            PalettedContainer::Direct { storage } => storage.set(idx, biome_id),
        }
    }

    /// Encodes the paletted 4x4x4 biome container for `ChunkDataWithLight`.
    pub fn write_wire(&self, buf: &mut Vec<u8>) {
        match &self.container {
            PalettedContainer::SingleValue(id) => {
                buf.push(0);
                mc_protocol::write_varint(buf, *id as i32);
                if !self.version.omits_long_array_length_prefix() {
                    mc_protocol::write_varint(buf, 0);
                }
            }
            PalettedContainer::Indirect { palette, storage } => {
                buf.push(storage.bits_per_entry() as u8);
                mc_protocol::write_varint(buf, palette.len() as i32);
                for &id in palette {
                    mc_protocol::write_varint(buf, id as i32);
                }
                storage.write_wire(buf, self.version);
            }
            PalettedContainer::Direct { storage } => {
                buf.push(storage.bits_per_entry() as u8);
                storage.write_wire(buf, self.version);
            }
        }
    }
}

#[inline]
fn biome_cell_index(x: usize, y: usize, z: usize) -> LimboResult<usize> {
    if x >= 4 || y >= 4 || z >= 4 {
        return Err(LimboError::InvalidBounds(format!(
            "biome cell coordinates ({x}, {y}, {z}) must be within 0..4"
        )));
    }
    Ok((y << 4) | (z << 2) | x)
}
