use std::sync::Arc;

use crate::error::{LimboError, LimboResult};
use crate::mapping::{BiomeEntry, VirtualBlock};
use crate::storage::{
    biome_storage::SECTION_BIOME_COUNT, BlockStorage17, BlockStoragePaletted, NibbleArray3D,
};
use crate::types::{ChunkPos, WorldVersion};
use crate::world::block_entity::VirtualBlockEntity;
use crate::world::partial::PartialChunkSnapshot;
use crate::world::snapshot::ChunkSnapshot;

/// 16x16x16 block section tracking non-air block count and mutation revision.
#[derive(Debug, Clone, Eq)]
pub struct BlockSection {
    blocks: Box<[VirtualBlock; 4096]>,
    non_air_count: u16,
    fluid_count: u16,
    revision: u64,
}

impl PartialEq for BlockSection {
    fn eq(&self, other: &Self) -> bool {
        self.non_air_count == other.non_air_count
            && self.fluid_count == other.fluid_count
            && self.blocks == other.blocks
    }
}

impl BlockSection {
    /// Creates an air-filled 16x16x16 section.
    pub fn new() -> Self {
        let filled = vec![VirtualBlock::AIR; 4096];
        let blocks = filled.into_boxed_slice().try_into().unwrap_or_else(|_| {
            // Length 4096 matches exact slice size; fallback unreachable.
            Box::new([const { VirtualBlock::AIR }; 4096])
        });
        Self {
            blocks,
            non_air_count: 0,
            fluid_count: 0,
            revision: 1,
        }
    }

    #[inline]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    #[inline]
    pub fn non_air_count(&self) -> u16 {
        self.non_air_count
    }

    #[inline]
    pub fn fluid_count(&self) -> u16 {
        self.fluid_count
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.non_air_count == 0
    }

    /// Reads the block at section coordinates `(x, y, z)` in `0..16`.
    pub fn get_block(&self, x: usize, y: usize, z: usize) -> LimboResult<&VirtualBlock> {
        let idx = section_index(x, y, z)?;
        Ok(&self.blocks[idx])
    }

    #[inline]
    pub(crate) fn raw_block(&self, idx: usize) -> &VirtualBlock {
        &self.blocks[idx]
    }

    /// Sets the block at section coordinates `(x, y, z)` in `0..16`, updating `non_air_count`.
    pub fn set_block(
        &mut self,
        x: usize,
        y: usize,
        z: usize,
        block: VirtualBlock,
    ) -> LimboResult<()> {
        let idx = section_index(x, y, z)?;
        let prev = &self.blocks[idx];
        if prev == &block {
            return Ok(());
        }
        if prev.is_air() && !block.is_air() {
            self.non_air_count = self.non_air_count.saturating_add(1);
        } else if !prev.is_air() && block.is_air() {
            self.non_air_count = self.non_air_count.saturating_sub(1);
        }
        if !prev.is_fluid() && block.is_fluid() {
            self.fluid_count = self.fluid_count.saturating_add(1);
        } else if prev.is_fluid() && !block.is_fluid() {
            self.fluid_count = self.fluid_count.saturating_sub(1);
        }
        self.blocks[idx] = block;
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    /// Converts this section into a legacy `1.7`–`1.8.9` `BlockStorage17`.
    pub fn to_storage_17(&self, version: WorldVersion) -> LimboResult<BlockStorage17> {
        let mut storage = BlockStorage17::new();
        if self.non_air_count == 0 {
            return Ok(storage);
        }
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    let block = &self.blocks[(y << 8) | (z << 4) | x];
                    if !block.is_air() {
                        storage.set(x, y, z, block.legacy_state_id(version))?;
                    }
                }
            }
        }
        Ok(storage)
    }

    /// Converts this section into a version-matched `BlockStoragePaletted` (`1.9`–`26.3`).
    pub fn to_storage_paletted(&self, version: WorldVersion) -> LimboResult<BlockStoragePaletted> {
        let air_id = VirtualBlock::AIR.protocol_state_id(version);
        let mut storage = BlockStoragePaletted::new(version, air_id);
        if self.non_air_count == 0 {
            return Ok(storage);
        }
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    let block = &self.blocks[(y << 8) | (z << 4) | x];
                    if !block.is_air() {
                        storage.set(x, y, z, block.protocol_state_id(version))?;
                    }
                }
            }
        }
        Ok(storage)
    }
}

impl Default for BlockSection {
    fn default() -> Self {
        Self::new()
    }
}

/// Pair of block-light and sky-light 3D nibble buffers for one chunk light section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LightSection {
    pub block_light: NibbleArray3D,
    pub sky_light: NibbleArray3D,
}

impl Default for LightSection {
    fn default() -> Self {
        Self {
            block_light: NibbleArray3D::empty(),
            sky_light: NibbleArray3D::full_bright(),
        }
    }
}

/// Mutable 16x(height)x16 virtual chunk column containing block sections, biomes, lights, and block entities.
#[derive(Debug, Clone)]
pub struct VirtualChunk {
    pos: ChunkPos,
    min_y: i32,
    height: i32,
    revision: u64,
    populated: bool,
    sections: Vec<Option<BlockSection>>,
    section_revisions: Vec<u64>,
    lights: Vec<LightSection>,
    light_revisions: Vec<u64>,
    biomes: Vec<&'static BiomeEntry>,
    block_entities: Vec<VirtualBlockEntity>,
}

impl VirtualChunk {
    /// Creates an empty virtual chunk with `height / 16` vertical sections starting at `min_y`.
    pub fn new(
        pos: ChunkPos,
        min_y: i32,
        height: i32,
        default_biome: &'static BiomeEntry,
        sky_light_level: u8,
    ) -> LimboResult<Self> {
        if min_y % 16 != 0 || height <= 0 || height % 16 != 0 {
            return Err(LimboError::InvalidBounds(format!(
                "chunk min_y ({min_y}) and height ({height}) must align to 16-block sections"
            )));
        }
        let section_count = (height / 16) as usize;
        let light_template = LightSection {
            block_light: NibbleArray3D::empty(),
            sky_light: NibbleArray3D::filled(sky_light_level),
        };
        Ok(Self {
            pos,
            min_y,
            height,
            revision: 1,
            populated: false,
            sections: vec![None; section_count],
            section_revisions: vec![1; section_count],
            lights: vec![light_template; section_count + 2],
            light_revisions: vec![1; section_count + 2],
            biomes: vec![default_biome; section_count * SECTION_BIOME_COUNT],
            block_entities: Vec::new(),
        })
    }

    pub const fn pos(&self) -> ChunkPos {
        self.pos
    }

    pub const fn min_y(&self) -> i32 {
        self.min_y
    }

    pub const fn height(&self) -> i32 {
        self.height
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub const fn is_populated(&self) -> bool {
        self.populated
    }

    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    fn bump_revision(&mut self) -> u64 {
        self.revision = self.revision.saturating_add(1);
        self.revision
    }

    /// Reads the block at world Y and chunk-local `(local_x, local_z)` (`0..16`).
    pub fn get_block(&self, local_x: usize, y: i32, local_z: usize) -> LimboResult<VirtualBlock> {
        let (sec_idx, local_y) = self.section_coords(y)?;
        match &self.sections[sec_idx] {
            Some(sec) => sec.get_block(local_x, local_y, local_z).cloned(),
            None => {
                let _ = section_index(local_x, local_y, local_z)?;
                Ok(VirtualBlock::AIR)
            }
        }
    }

    /// Writes a block at chunk-local `(local_x, local_z)` and world `y`.
    pub fn set_block(
        &mut self,
        local_x: usize,
        y: i32,
        local_z: usize,
        block: VirtualBlock,
    ) -> LimboResult<()> {
        let (sec_idx, local_y) = self.section_coords(y)?;
        if block.is_air() && self.sections[sec_idx].is_none() {
            let _ = section_index(local_x, local_y, local_z)?;
            return Ok(());
        }
        let sec = self.sections[sec_idx].get_or_insert_with(BlockSection::new);
        let before_sec_rev = sec.revision();
        sec.set_block(local_x, local_y, local_z, block)?;
        if sec.revision() != before_sec_rev {
            let rev = self.bump_revision();
            self.section_revisions[sec_idx] = rev;
            if !block.is_air() {
                self.populated = true;
            }
        }
        Ok(())
    }

    /// Sets the biome cell containing chunk-local `(local_x, y, local_z)`.
    pub fn set_biome(
        &mut self,
        local_x: usize,
        y: i32,
        local_z: usize,
        biome: &'static BiomeEntry,
    ) -> LimboResult<()> {
        if local_x >= 16 || local_z >= 16 {
            return Err(LimboError::InvalidBounds(format!(
                "local coordinates ({local_x}, {local_z}) must be within 0..16"
            )));
        }
        let (sec_idx, local_y) = self.section_coords(y)?;
        let cell_idx = ((local_y >> 2) << 4) | ((local_z >> 2) << 2) | (local_x >> 2);
        let slot = &mut self.biomes[sec_idx * SECTION_BIOME_COUNT + cell_idx];
        *slot = biome;
        let rev = self.bump_revision();
        self.section_revisions[sec_idx] = rev;
        self.populated = true;
        Ok(())
    }

    /// Reads the biome at chunk-local `(local_x, y, local_z)`.
    pub fn get_biome(
        &self,
        local_x: usize,
        y: i32,
        local_z: usize,
    ) -> LimboResult<&'static BiomeEntry> {
        if local_x >= 16 || local_z >= 16 {
            return Err(LimboError::InvalidBounds(format!(
                "local coordinates ({local_x}, {local_z}) must be within 0..16"
            )));
        }
        let (sec_idx, local_y) = self.section_coords(y)?;
        let cell_idx = ((local_y >> 2) << 4) | ((local_z >> 2) << 2) | (local_x >> 2);
        Ok(self.biomes[sec_idx * SECTION_BIOME_COUNT + cell_idx])
    }

    /// Inserts or replaces a block entity at its world position.
    pub fn set_block_entity(&mut self, entity: VirtualBlockEntity) -> LimboResult<()> {
        let (sec_idx, _) = self.section_coords(entity.y)?;
        if let Some(existing) = self
            .block_entities
            .iter_mut()
            .find(|be| be.x == entity.x && be.y == entity.y && be.z == entity.z)
        {
            *existing = entity;
        } else {
            self.block_entities.push(entity);
        }
        let rev = self.bump_revision();
        self.section_revisions[sec_idx] = rev;
        self.populated = true;
        Ok(())
    }

    /// Sets sky light level (`0..=15`) at chunk-local `(local_x, local_z)` and world `y`.
    pub fn set_sky_light(
        &mut self,
        local_x: usize,
        y: i32,
        local_z: usize,
        level: u8,
    ) -> LimboResult<()> {
        let (sec_idx, local_y) = self.section_coords(y)?;
        let light_idx = sec_idx + 1;
        self.lights[light_idx]
            .sky_light
            .set(local_x, local_y, local_z, level)?;
        let rev = self.bump_revision();
        self.light_revisions[light_idx] = rev;
        self.populated = true;
        Ok(())
    }

    /// Sets block light level (`0..=15`) at chunk-local `(local_x, local_z)` and world `y`.
    pub fn set_block_light(
        &mut self,
        local_x: usize,
        y: i32,
        local_z: usize,
        level: u8,
    ) -> LimboResult<()> {
        let (sec_idx, local_y) = self.section_coords(y)?;
        let light_idx = sec_idx + 1;
        self.lights[light_idx]
            .block_light
            .set(local_x, local_y, local_z, level)?;
        let rev = self.bump_revision();
        self.light_revisions[light_idx] = rev;
        self.populated = true;
        Ok(())
    }

    /// Sets uniform sky light across all light sections (`0..=15`).
    pub fn fill_sky_light(&mut self, level: u8) -> LimboResult<()> {
        if level > 15 {
            return Err(LimboError::Storage(format!(
                "sky light level {level} exceeds 15"
            )));
        }
        let filled = NibbleArray3D::filled(level);
        for light in &mut self.lights {
            light.sky_light = filled.clone();
        }
        let rev = self.bump_revision();
        self.light_revisions.fill(rev);
        Ok(())
    }

    /// Sets uniform block light across all light sections (`0..=15`).
    pub fn fill_block_light(&mut self, level: u8) -> LimboResult<()> {
        if level > 15 {
            return Err(LimboError::Storage(format!(
                "block light level {level} exceeds 15"
            )));
        }
        let filled = NibbleArray3D::filled(level);
        for light in &mut self.lights {
            light.block_light = filled.clone();
        }
        let rev = self.bump_revision();
        self.light_revisions.fill(rev);
        Ok(())
    }

    /// Builds a partial delta snapshot containing only sections and lights mutated after `since_revision`.
    pub fn partial_snapshot(&self, since_revision: u64) -> PartialChunkSnapshot {
        let mut dirty_sections = Vec::new();
        for (idx, (&sec_rev, maybe_sec)) in self
            .section_revisions
            .iter()
            .zip(self.sections.iter())
            .enumerate()
        {
            if sec_rev > since_revision {
                let sec = match maybe_sec {
                    Some(existing) => Arc::new(existing.clone()),
                    None => Arc::new(BlockSection::new()),
                };
                dirty_sections.push((idx, sec));
            }
        }
        let mut dirty_lights = Vec::new();
        for (idx, (&light_rev, light)) in self
            .light_revisions
            .iter()
            .zip(self.lights.iter())
            .enumerate()
        {
            if light_rev > since_revision {
                dirty_lights.push((idx, light.clone()));
            }
        }
        PartialChunkSnapshot::from_parts(
            self.pos,
            self.min_y,
            self.height,
            self.revision,
            since_revision,
            dirty_sections,
            dirty_lights,
        )
    }

    /// Freezes this chunk into an immutable zero-copy `ChunkSnapshot` shareable via `Arc`.
    pub fn snapshot(&self) -> LimboResult<ChunkSnapshot> {
        let sections: Vec<Option<Arc<BlockSection>>> = self
            .sections
            .iter()
            .map(|opt| opt.as_ref().map(|sec| Arc::new(sec.clone())))
            .collect();

        Ok(ChunkSnapshot::from_parts(
            self.pos,
            self.min_y,
            self.height,
            sections,
            self.lights.clone(),
            self.biomes.clone(),
            self.block_entities.clone(),
        ))
    }

    fn section_coords(&self, y: i32) -> LimboResult<(usize, usize)> {
        if y < self.min_y || y >= self.min_y + self.height {
            return Err(LimboError::InvalidBounds(format!(
                "world Y={y} outside chunk range [{}..{})",
                self.min_y,
                self.min_y + self.height
            )));
        }
        let rel = y - self.min_y;
        Ok(((rel >> 4) as usize, (rel & 15) as usize))
    }
}

#[inline]
fn section_index(x: usize, y: usize, z: usize) -> LimboResult<usize> {
    if x >= 16 || y >= 16 || z >= 16 {
        return Err(LimboError::InvalidBounds(format!(
            "section coordinates ({x}, {y}, {z}) must be within 0..16"
        )));
    }
    Ok((y << 8) | (z << 4) | x)
}
