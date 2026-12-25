pub mod mcedit;
pub mod nbt_io;
pub mod schem;
pub mod structure;

use crate::error::{LimboError, LimboResult};
use crate::mapping::VirtualBlock;
use crate::schematic::nbt_io::{decode_named_nbt_compound, decompress_nbt_bounded, find_field};
use crate::types::BlockPos;
use crate::world::{VirtualBlockEntity, VirtualWorld};

/// Maximum block volume allowed in a single loaded schematic (`width * height * length`).
pub const MAX_SCHEMATIC_VOLUME: usize = 4_000_000;

/// Supported schematic / world file formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorldFileFormat {
    Auto,
    SpongeSchem,
    McEditSchematic,
    VanillaStructure,
}

/// Decoded schematic structure ready for bounded placement into a `VirtualWorld`.
#[derive(Debug, Clone)]
pub struct LoadedSchematic {
    pub format: WorldFileFormat,
    pub width: u32,
    pub height: u32,
    pub length: u32,
    pub offset: BlockPos,
    pub palette: Vec<VirtualBlock>,
    pub indices: Vec<u32>,
    pub block_entities: Vec<VirtualBlockEntity>,
}

impl LoadedSchematic {
    /// Reads the block at schematic-local coordinates `(x, y, z)`.
    pub fn block_at(&self, x: u32, y: u32, z: u32) -> LimboResult<&VirtualBlock> {
        if x >= self.width || y >= self.height || z >= self.length {
            return Err(LimboError::InvalidBounds(format!(
                "schematic coordinates ({x}, {y}, {z}) out of bounds ({}, {}, {})",
                self.width, self.height, self.length
            )));
        }
        let idx =
            ((y as usize * self.length as usize) + z as usize) * self.width as usize + x as usize;
        let palette_idx = self.indices.get(idx).copied().ok_or_else(|| {
            LimboError::InvalidSchematic("schematic index buffer truncated".to_string())
        })?;
        self.palette.get(palette_idx as usize).ok_or_else(|| {
            LimboError::InvalidSchematic("schematic palette index out of bounds".to_string())
        })
    }

    /// Pastes blocks and block entities into `world` anchored at `origin` (`origin + offset` when `apply_offset`).
    pub fn paste_into(
        &self,
        world: &mut VirtualWorld,
        origin: BlockPos,
        apply_offset: bool,
        paste_air: bool,
    ) -> LimboResult<()> {
        let base_x = origin.x + if apply_offset { self.offset.x } else { 0 };
        let base_y = origin.y + if apply_offset { self.offset.y } else { 0 };
        let base_z = origin.z + if apply_offset { self.offset.z } else { 0 };

        for y in 0..self.height {
            for z in 0..self.length {
                for x in 0..self.width {
                    let block = self.block_at(x, y, z)?;
                    if !paste_air && block.is_air() {
                        continue;
                    }
                    world.set_block(
                        base_x + x as i32,
                        base_y + y as i32,
                        base_z + z as i32,
                        *block,
                    )?;
                }
            }
        }

        for be in &self.block_entities {
            let mut shifted = be.clone();
            shifted.x += base_x;
            shifted.y += base_y;
            shifted.z += base_z;
            world.set_block_entity(shifted)?;
        }

        Ok(())
    }
}

/// Loads and validates a gzip/zlib/uncompressed `.schem`, `.schematic`, or `.nbt` world file.
pub fn load_world_file(bytes: &[u8], format: WorldFileFormat) -> LimboResult<LoadedSchematic> {
    let uncompressed = decompress_nbt_bounded(bytes)?;
    let (_root_name, root_entries) = decode_named_nbt_compound(&uncompressed)?;

    match format {
        WorldFileFormat::SpongeSchem => schem::parse_sponge_schem(&root_entries),
        WorldFileFormat::McEditSchematic => mcedit::parse_mcedit_schematic(&root_entries),
        WorldFileFormat::VanillaStructure => structure::parse_structure_nbt(&root_entries),
        WorldFileFormat::Auto => {
            if find_field(&root_entries, "Blocks").is_some()
                && find_field(&root_entries, "Width").is_some()
            {
                mcedit::parse_mcedit_schematic(&root_entries)
            } else if find_field(&root_entries, "palette").is_some()
                && find_field(&root_entries, "blocks").is_some()
            {
                structure::parse_structure_nbt(&root_entries)
            } else {
                schem::parse_sponge_schem(&root_entries)
            }
        }
    }
}

/// Validates schematic volume bounds before allocating palette index arrays.
pub fn validate_volume(width: u32, height: u32, length: u32) -> LimboResult<usize> {
    let volume = (width as usize)
        .checked_mul(height as usize)
        .and_then(|v| v.checked_mul(length as usize))
        .ok_or_else(|| LimboError::LimitExceeded("schematic volume overflow".to_string()))?;
    if volume > MAX_SCHEMATIC_VOLUME {
        return Err(LimboError::LimitExceeded(format!(
            "schematic volume {volume} exceeds safety limit {MAX_SCHEMATIC_VOLUME}"
        )));
    }
    Ok(volume)
}
