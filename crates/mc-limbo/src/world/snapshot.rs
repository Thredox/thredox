use std::collections::HashMap;
use std::sync::Arc;

use crate::error::{LimboError, LimboResult};
use crate::mapping::{biome_id_for_version, BiomeEntry};
use crate::storage::{
    biome_storage::SECTION_BIOME_COUNT, BiomeStorage, BiomeStoragePaletted, BitStorage,
};
use crate::types::{ChunkPos, WorldVersion};
use crate::world::block_entity::VirtualBlockEntity;
use crate::world::chunk::{BlockSection, LightSection};

/// Immutable, `Arc`-shared snapshot of a virtual chunk column safe for zero-copy multi-player sends.
#[derive(Debug, Clone)]
pub struct ChunkSnapshot {
    inner: Arc<ChunkSnapshotInner>,
}

#[derive(Debug)]
struct ChunkSnapshotInner {
    pos: ChunkPos,
    min_y: i32,
    height: i32,
    sections: Vec<Option<Arc<BlockSection>>>,
    lights: Vec<LightSection>,
    biomes: Vec<&'static BiomeEntry>,
    block_entities: Vec<VirtualBlockEntity>,
    world_surface: [u16; 256],
    motion_blocking: [u16; 256],
    legacy_world_surface: [u16; 256],
    legacy_motion_blocking: [u16; 256],
}

impl ChunkSnapshot {
    pub(crate) fn from_parts(
        pos: ChunkPos,
        min_y: i32,
        height: i32,
        sections: Vec<Option<Arc<BlockSection>>>,
        lights: Vec<LightSection>,
        biomes: Vec<&'static BiomeEntry>,
        block_entities: Vec<VirtualBlockEntity>,
    ) -> Self {
        let (world_surface, motion_blocking) = compute_heightmaps(&sections);
        let (legacy_world_surface, legacy_motion_blocking) =
            compute_legacy_heightmaps(min_y, &sections);
        Self {
            inner: Arc::new(ChunkSnapshotInner {
                pos,
                min_y,
                height,
                sections,
                lights,
                biomes,
                block_entities,
                world_surface,
                motion_blocking,
                legacy_world_surface,
                legacy_motion_blocking,
            }),
        }
    }

    #[inline]
    pub fn pos(&self) -> ChunkPos {
        self.inner.pos
    }

    #[inline]
    pub fn min_y(&self) -> i32 {
        self.inner.min_y
    }

    #[inline]
    pub fn height(&self) -> i32 {
        self.inner.height
    }

    #[inline]
    pub fn section_count(&self) -> usize {
        self.inner.sections.len()
    }

    #[inline]
    pub fn sections(&self) -> &[Option<Arc<BlockSection>>] {
        &self.inner.sections
    }

    #[inline]
    pub fn lights(&self) -> &[LightSection] {
        &self.inner.lights
    }

    #[inline]
    pub fn biomes(&self) -> &[&'static BiomeEntry] {
        &self.inner.biomes
    }

    #[inline]
    pub fn block_entities(&self) -> &[VirtualBlockEntity] {
        &self.inner.block_entities
    }

    #[inline]
    pub fn world_surface_heights(&self) -> &[u16; 256] {
        &self.inner.world_surface
    }

    #[inline]
    pub fn motion_blocking_heights(&self) -> &[u16; 256] {
        &self.inner.motion_blocking
    }

    /// Encodes heightmap bit-packed words (`WORLD_SURFACE` and `MOTION_BLOCKING`) for `version`.
    pub fn encode_heightmap_longs(
        &self,
        version: WorldVersion,
    ) -> LimboResult<(Vec<u64>, Vec<u64>)> {
        let (surface, blocking, bits) = if version.uses_chunk_with_light() {
            let max_h = (self.inner.height.max(1) as u32) + 1;
            let needed = (u32::BITS - (max_h - 1).leading_zeros()) as usize;
            (
                &self.inner.world_surface,
                &self.inner.motion_blocking,
                needed.max(9),
            )
        } else {
            (
                &self.inner.legacy_world_surface,
                &self.inner.legacy_motion_blocking,
                9usize,
            )
        };
        let max_val = (1u32 << bits) - 1;
        let mut ws = BitStorage::new(version, bits, 256)?;
        let mut mb = BitStorage::new(version, bits, 256)?;
        for i in 0..256 {
            ws.set(i, u32::from(surface[i]).min(max_val))?;
            mb.set(i, u32::from(blocking[i]).min(max_val))?;
        }
        Ok((ws.as_u64_slice().to_vec(), mb.as_u64_slice().to_vec()))
    }

    /// Builds a `1.18+` paletted 4x4x4 biome container for section index `sec_idx`.
    pub fn section_biome_storage(
        &self,
        sec_idx: usize,
        version: WorldVersion,
    ) -> LimboResult<BiomeStoragePaletted> {
        let base = sec_idx * SECTION_BIOME_COUNT;
        if base + SECTION_BIOME_COUNT > self.inner.biomes.len() {
            return Err(LimboError::InvalidBounds(format!(
                "section index {sec_idx} out of biome slice bounds"
            )));
        }
        let first_id = biome_id_for_version(self.inner.biomes[base], version);
        let mut storage = BiomeStoragePaletted::new(version, first_id);
        for cell in 0..SECTION_BIOME_COUNT {
            let id = biome_id_for_version(self.inner.biomes[base + cell], version);
            storage.set_at_index(cell, id)?;
        }
        Ok(storage)
    }

    /// Downsamples the 3D biome cells to the pre-1.15 256-entry 2D column layout.
    pub fn column_biomes_legacy(&self, version: WorldVersion) -> BiomeStorage {
        let mut out_bytes = [0u8; 256];
        let mut out_i32 = [0i32; 256];
        let mut counts: HashMap<i32, usize> = HashMap::with_capacity(8);

        for x in (0..16).step_by(4) {
            for z in (0..16).step_by(4) {
                counts.clear();
                for sec_offset in 0..16 {
                    let Some(sec_idx) = self.legacy_section_source_index(sec_offset) else {
                        continue;
                    };
                    if let Some(base) = sec_idx.checked_mul(SECTION_BIOME_COUNT) {
                        if let Some(entry) =
                            self.inner.biomes.get(base + ((z >> 2) << 2) + (x >> 2))
                        {
                            let id = biome_id_for_version(entry, version) as i32;
                            *counts.entry(id).or_insert(0) += 1;
                        }
                    }
                }
                let dominant = counts
                    .iter()
                    .max_by_key(|(_, &c)| c)
                    .map(|(&id, _)| id)
                    .unwrap_or(1);
                for dx in 0..4 {
                    for dz in 0..4 {
                        let idx = ((z + dz) << 4) + (x + dx);
                        out_bytes[idx] = dominant as u8;
                        out_i32[idx] = dominant;
                    }
                }
            }
        }
        if version.is_legacy_flattening() {
            BiomeStorage::Legacy256(Box::new(out_bytes))
        } else {
            BiomeStorage::Flat256(Box::new(out_i32))
        }
    }

    /// Extracts the 1024-entry 4x4x4 biome array (`1.15`–`1.17.1`, Y `0..256`).
    pub fn column_biomes_1024(&self, version: WorldVersion) -> BiomeStorage {
        let default_id = self
            .inner
            .biomes
            .first()
            .map(|b| biome_id_for_version(b, version) as i32)
            .unwrap_or(1);
        let mut out = vec![default_id; 1024];
        for sec_offset in 0..16 {
            let Some(sec_idx) = self.legacy_section_source_index(sec_offset) else {
                continue;
            };
            let src_base = sec_idx * SECTION_BIOME_COUNT;
            let dst_base = sec_offset * SECTION_BIOME_COUNT;
            if src_base + SECTION_BIOME_COUNT <= self.inner.biomes.len() {
                for cell in 0..SECTION_BIOME_COUNT {
                    out[dst_base + cell] =
                        biome_id_for_version(self.inner.biomes[src_base + cell], version) as i32;
                }
            }
        }
        BiomeStorage::Grid1024(out)
    }

    /// Maps a pre-1.18 `Y = 0..256` section index (`0..16`) to this snapshot's section index.
    #[inline]
    pub fn legacy_section_source_index(&self, legacy_sec: usize) -> Option<usize> {
        legacy_section_source_index(self.inner.min_y, legacy_sec)
    }

    /// Computes legacy section bitmask covering sections starting at `y = 0..256`.
    pub fn legacy_section_mask(&self) -> u32 {
        let mut mask = 0u32;
        for bit in 0..16 {
            if let Some(src_idx) = self.legacy_section_source_index(bit) {
                if let Some(Some(_)) = self.inner.sections.get(src_idx) {
                    mask |= 1u32 << bit;
                }
            }
        }
        mask
    }
}

fn legacy_section_source_index(min_y: i32, legacy_sec: usize) -> Option<usize> {
    let idx = (legacy_sec as i32) - min_y.div_euclid(16);
    if idx >= 0 {
        Some(idx as usize)
    } else {
        None
    }
}

fn scan_section_heightmaps(
    sec: &BlockSection,
    base_y: u16,
    world_surface: &mut [u16; 256],
    motion_blocking: &mut [u16; 256],
) {
    for local_y in 0..16 {
        let h = base_y + local_y as u16 + 1;
        for local_z in 0..16 {
            for local_x in 0..16 {
                let block = sec.raw_block((local_y << 8) | (local_z << 4) | local_x);
                let col = local_x + (local_z << 4);
                if !block.is_air() {
                    world_surface[col] = h;
                }
                if block.is_motion_blocking() {
                    motion_blocking[col] = h;
                }
            }
        }
    }
}

fn compute_heightmaps(sections: &[Option<Arc<BlockSection>>]) -> ([u16; 256], [u16; 256]) {
    let mut world_surface = [0u16; 256];
    let mut motion_blocking = [0u16; 256];
    for (sec_idx, maybe_sec) in sections.iter().enumerate() {
        let Some(sec) = maybe_sec else {
            continue;
        };
        scan_section_heightmaps(
            sec,
            (sec_idx * 16) as u16,
            &mut world_surface,
            &mut motion_blocking,
        );
    }
    (world_surface, motion_blocking)
}

fn compute_legacy_heightmaps(
    min_y: i32,
    sections: &[Option<Arc<BlockSection>>],
) -> ([u16; 256], [u16; 256]) {
    let mut world_surface = [0u16; 256];
    let mut motion_blocking = [0u16; 256];
    for bit in 0..16 {
        let Some(src_idx) = legacy_section_source_index(min_y, bit) else {
            continue;
        };
        let Some(Some(sec)) = sections.get(src_idx) else {
            continue;
        };
        scan_section_heightmaps(
            sec,
            (bit * 16) as u16,
            &mut world_surface,
            &mut motion_blocking,
        );
    }
    (world_surface, motion_blocking)
}
