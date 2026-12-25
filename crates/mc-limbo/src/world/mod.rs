pub mod block_entity;
pub mod cache;
pub mod chunk;
pub mod partial;
pub mod snapshot;

use std::collections::HashMap;
use std::sync::Arc;

pub use block_entity::VirtualBlockEntity;
pub use cache::{PreparedChunk, PreparedChunkCache, PreparedChunkKey};
pub use chunk::{BlockSection, LightSection, VirtualChunk};
pub use partial::PartialChunkSnapshot;
pub use snapshot::ChunkSnapshot;

use crate::error::{LimboError, LimboResult};
use crate::mapping::{default_biome_for_dimension, lookup_biome, BiomeEntry, VirtualBlock};
use crate::types::{BlockPos, ChunkPos, Dimension, Location, WorldVersion};
use crate::world::cache::build_prepared_chunk;

/// In-memory virtual world containing chunks, block entities, biomes, time, and shared chunk packet cache.
#[derive(Debug, Clone)]
pub struct VirtualWorld {
    dimension: Dimension,
    min_y: i32,
    height: i32,
    default_biome: &'static BiomeEntry,
    default_sky_light: u8,
    spawn_location: Location,
    view_distance: u8,
    world_age: i64,
    time_of_day: i64,
    tick_day_time: bool,
    disable_falling: bool,
    void_revision: u64,
    chunks: HashMap<ChunkPos, VirtualChunk>,
    chunk_cache: PreparedChunkCache,
}

impl VirtualWorld {
    /// Safety cap for bulk region fills inside a single call (`width * height * depth`).
    pub const MAX_FILL_VOLUME: usize = 4_000_000;
    /// Default configured view distance (`4` chunks radius).
    pub const DEFAULT_VIEW_DISTANCE: u8 = 4;
    /// Minimum allowed Limbo view distance.
    pub const MIN_VIEW_DISTANCE: u8 = 2;
    /// Maximum allowed Limbo view distance.
    pub const MAX_VIEW_DISTANCE: u8 = 16;

    /// Creates an empty world using the dimension's default vertical bounds (`-64..320` Overworld, `0..256` Nether/End).
    pub fn new(dimension: Dimension, spawn_location: Location) -> LimboResult<Self> {
        let min_y = dimension.default_min_y();
        let height = dimension.default_height();
        Self::with_vertical_bounds(dimension, min_y, height, spawn_location)
    }

    /// Creates an empty world with explicit 16-block-aligned vertical bounds.
    pub fn with_vertical_bounds(
        dimension: Dimension,
        min_y: i32,
        height: i32,
        spawn_location: Location,
    ) -> LimboResult<Self> {
        if min_y % 16 != 0 || height <= 0 || height % 16 != 0 {
            return Err(LimboError::InvalidBounds(format!(
                "world min_y ({min_y}) and height ({height}) must be multiples of 16"
            )));
        }
        let default_biome = default_biome_for_dimension(&dimension);
        let default_sky_light = if dimension.has_skylight() { 15 } else { 0 };
        Ok(Self {
            dimension,
            min_y,
            height,
            default_biome,
            default_sky_light,
            spawn_location,
            view_distance: Self::DEFAULT_VIEW_DISTANCE,
            world_age: 0,
            time_of_day: 6_000,
            tick_day_time: false,
            disable_falling: false,
            void_revision: 1,
            chunks: HashMap::new(),
            chunk_cache: PreparedChunkCache::new(),
        })
    }

    /// Convenience constructor for an empty air void world with full brightness around `spawn_location`.
    pub fn void_world(dimension: Dimension, spawn_location: Location) -> LimboResult<Self> {
        let mut world = Self::new(dimension, spawn_location)?;
        let center = spawn_location.chunk_pos();
        for dx in -1..=1 {
            for dz in -1..=1 {
                let pos = ChunkPos::new(center.x + dx, center.z + dz);
                let chunk = VirtualChunk::new(
                    pos,
                    world.min_y,
                    world.height,
                    world.default_biome,
                    world.default_sky_light,
                )?;
                world.chunks.insert(pos, chunk);
            }
        }
        Ok(world)
    }

    #[inline]
    pub fn dimension(&self) -> &Dimension {
        &self.dimension
    }

    #[inline]
    pub const fn min_y(&self) -> i32 {
        self.min_y
    }

    #[inline]
    pub const fn height(&self) -> i32 {
        self.height
    }

    #[inline]
    pub const fn section_count(&self) -> usize {
        (self.height / 16) as usize
    }

    #[inline]
    pub const fn spawn_location(&self) -> Location {
        self.spawn_location
    }

    pub fn set_spawn_location(&mut self, location: Location) {
        self.spawn_location = location;
    }

    /// Configured world view distance (`2..=16`, default `4`).
    #[inline]
    pub const fn view_distance(&self) -> u8 {
        self.view_distance
    }

    /// Sets the world view distance, clamping to `2..=16`.
    pub fn set_view_distance(&mut self, chunks: u8) -> u8 {
        let clamped = chunks.clamp(Self::MIN_VIEW_DISTANCE, Self::MAX_VIEW_DISTANCE);
        self.view_distance = clamped;
        clamped
    }

    /// Returns `(world_age, time_of_day, tick_day_time)`.
    #[inline]
    pub const fn world_time(&self) -> (i64, i64, bool) {
        (self.world_age, self.time_of_day, self.tick_day_time)
    }

    /// Configures world time sent on join and updates.
    pub fn set_world_time(&mut self, world_age: i64, time_of_day: i64, tick_day_time: bool) {
        self.world_age = world_age;
        self.time_of_day = time_of_day;
        self.tick_day_time = tick_day_time;
    }

    /// Whether falling is disabled by default for sessions in this world.
    #[inline]
    pub const fn disable_falling(&self) -> bool {
        self.disable_falling
    }

    /// Enables or disables gravity/falling prevention by default for sessions entering this world.
    pub fn set_disable_falling(&mut self, disabled: bool) {
        self.disable_falling = disabled;
    }

    #[inline]
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// Number of encoded chunk variants stored in this world's shared packet cache.
    #[inline]
    pub fn cache_len(&self) -> usize {
        self.chunk_cache.len()
    }

    fn get_or_create_chunk_mut(&mut self, chunk_pos: ChunkPos) -> LimboResult<&mut VirtualChunk> {
        let min_y = self.min_y;
        let height = self.height;
        let default_biome = self.default_biome;
        let default_sky_light = self.default_sky_light;
        match self.chunks.entry(chunk_pos) {
            std::collections::hash_map::Entry::Occupied(entry) => Ok(entry.into_mut()),
            std::collections::hash_map::Entry::Vacant(vacant) => {
                let created =
                    VirtualChunk::new(chunk_pos, min_y, height, default_biome, default_sky_light)?;
                Ok(vacant.insert(created))
            }
        }
    }

    /// Ensures all 3x3 surrounding neighbor chunks exist so client lighting/meshing engines (such as Sodium) render edges cleanly.
    pub fn ensure_sodium_neighbors(&mut self, center: ChunkPos) -> LimboResult<()> {
        for dx in -1..=1 {
            for dz in -1..=1 {
                let neighbor = ChunkPos::new(center.x + dx, center.z + dz);
                if let std::collections::hash_map::Entry::Vacant(vacant) =
                    self.chunks.entry(neighbor)
                {
                    let created = VirtualChunk::new(
                        neighbor,
                        self.min_y,
                        self.height,
                        self.default_biome,
                        self.default_sky_light,
                    )?;
                    vacant.insert(created);
                }
            }
        }
        Ok(())
    }

    /// Sets a block at world coordinates `(x, y, z)`, creating its owning chunk and 3x3 neighbors on demand.
    pub fn set_block(&mut self, x: i32, y: i32, z: i32, block: VirtualBlock) -> LimboResult<()> {
        let pos = BlockPos::new(x, y, z);
        let chunk_pos = pos.chunk_pos();
        let before_rev = self
            .chunks
            .get(&chunk_pos)
            .map_or(0, VirtualChunk::revision);
        {
            let chunk = self.get_or_create_chunk_mut(chunk_pos)?;
            chunk.set_block(pos.local_x(), y, pos.local_z(), block)?;
        }
        if !block.is_air() {
            self.ensure_sodium_neighbors(chunk_pos)?;
        }
        let after_rev = self
            .chunks
            .get(&chunk_pos)
            .map_or(0, VirtualChunk::revision);
        if after_rev != before_rev {
            self.chunk_cache.invalidate_chunk(chunk_pos);
        }
        Ok(())
    }

    /// Reads the block at `(x, y, z)`, returning `VirtualBlock::AIR` for ungenerated chunks.
    pub fn get_block(&self, x: i32, y: i32, z: i32) -> LimboResult<VirtualBlock> {
        if y < self.min_y || y >= self.min_y + self.height {
            return Err(LimboError::InvalidBounds(format!(
                "world Y={y} outside [{}..{})",
                self.min_y,
                self.min_y + self.height
            )));
        }
        let pos = BlockPos::new(x, y, z);
        match self.chunks.get(&pos.chunk_pos()) {
            Some(chunk) => chunk.get_block(pos.local_x(), y, pos.local_z()),
            None => Ok(VirtualBlock::AIR),
        }
    }

    /// Sets the biome at world coordinates `(x, y, z)` using a canonical or legacy biome name.
    pub fn set_biome(&mut self, x: i32, y: i32, z: i32, biome_name: &str) -> LimboResult<()> {
        let pos = BlockPos::new(x, y, z);
        let chunk_pos = pos.chunk_pos();
        let entry = lookup_biome(biome_name);
        {
            let chunk = self.get_or_create_chunk_mut(chunk_pos)?;
            chunk.set_biome(pos.local_x(), y, pos.local_z(), entry)?;
        }
        self.ensure_sodium_neighbors(chunk_pos)?;
        self.chunk_cache.invalidate_chunk(chunk_pos);
        Ok(())
    }

    /// Attaches or replaces a block entity at its world coordinates.
    pub fn set_block_entity(&mut self, entity: VirtualBlockEntity) -> LimboResult<()> {
        let pos = BlockPos::new(entity.x, entity.y, entity.z);
        let chunk_pos = pos.chunk_pos();
        {
            let chunk = self.get_or_create_chunk_mut(chunk_pos)?;
            chunk.set_block_entity(entity)?;
        }
        self.ensure_sodium_neighbors(chunk_pos)?;
        self.chunk_cache.invalidate_chunk(chunk_pos);
        Ok(())
    }

    /// Sets sky light and/or block light levels (`0..=15`) at world coordinates `(x, y, z)`.
    pub fn set_light(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        sky_light: Option<u8>,
        block_light: Option<u8>,
    ) -> LimboResult<()> {
        let pos = BlockPos::new(x, y, z);
        let chunk_pos = pos.chunk_pos();
        let (lx, lz) = (pos.local_x(), pos.local_z());
        {
            let chunk = self.get_or_create_chunk_mut(chunk_pos)?;
            if let Some(sky) = sky_light {
                chunk.set_sky_light(lx, y, lz, sky)?;
            }
            if let Some(block) = block_light {
                chunk.set_block_light(lx, y, lz, block)?;
            }
        }
        if sky_light.is_some() || block_light.is_some() {
            self.ensure_sodium_neighbors(chunk_pos)?;
            self.chunk_cache.invalidate_chunk(chunk_pos);
        }
        Ok(())
    }

    /// Fills an inclusive axis-aligned region `[a..=b]` with `block`.
    pub fn fill_region(
        &mut self,
        a: BlockPos,
        b: BlockPos,
        block: &VirtualBlock,
    ) -> LimboResult<()> {
        let min_x = a.x.min(b.x);
        let max_x = a.x.max(b.x);
        let min_y = a.y.min(b.y);
        let max_y = a.y.max(b.y);
        let min_z = a.z.min(b.z);
        let max_z = a.z.max(b.z);

        let dx = i128::from(max_x) - i128::from(min_x) + 1;
        let dy = i128::from(max_y) - i128::from(min_y) + 1;
        let dz = i128::from(max_z) - i128::from(min_z) + 1;
        let volume = dx * dy * dz;
        if volume > Self::MAX_FILL_VOLUME as i128 {
            return Err(LimboError::LimitExceeded(format!(
                "fill_region volume {volume} exceeds limit {}",
                Self::MAX_FILL_VOLUME
            )));
        }

        for x in min_x..=max_x {
            for y in min_y..=max_y {
                for z in min_z..=max_z {
                    self.set_block(x, y, z, *block)?;
                }
            }
        }
        Ok(())
    }

    /// Sets uniform sky light (`0..=15`) across existing chunks and updates default sky light for void chunks.
    pub fn fill_sky_light(&mut self, level: u8) -> LimboResult<()> {
        if level > 15 {
            return Err(LimboError::Storage(format!(
                "sky light level {level} exceeds 15"
            )));
        }
        self.default_sky_light = level;
        self.void_revision = self.void_revision.saturating_add(1);
        for chunk in self.chunks.values_mut() {
            chunk.fill_sky_light(level)?;
        }
        self.chunk_cache.clear();
        Ok(())
    }

    /// Returns the mutation revision of chunk `(chunk_x, chunk_z)`, or `void_revision` if ungenerated.
    pub fn chunk_revision(&self, chunk_x: i32, chunk_z: i32) -> u64 {
        self.chunks
            .get(&ChunkPos::new(chunk_x, chunk_z))
            .map_or(self.void_revision, VirtualChunk::revision)
    }

    /// Returns true if chunk `(chunk_x, chunk_z)` contains non-empty blocks, custom biomes, block entities, or light edits.
    pub fn is_chunk_populated(&self, chunk_x: i32, chunk_z: i32) -> bool {
        self.chunks
            .get(&ChunkPos::new(chunk_x, chunk_z))
            .is_some_and(VirtualChunk::is_populated)
    }

    /// Lists all populated chunk coordinates in the world.
    pub fn populated_chunk_positions(&self) -> Vec<ChunkPos> {
        self.chunks
            .values()
            .filter(|c| c.is_populated())
            .map(VirtualChunk::pos)
            .collect()
    }

    /// Builds a partial delta snapshot containing sections and lights modified after `since_revision`.
    pub fn partial_chunk_snapshot(
        &self,
        chunk_x: i32,
        chunk_z: i32,
        since_revision: u64,
    ) -> Option<PartialChunkSnapshot> {
        self.chunks
            .get(&ChunkPos::new(chunk_x, chunk_z))
            .map(|chunk| chunk.partial_snapshot(since_revision))
    }

    /// Builds an immutable `Arc`-backed snapshot for chunk `(chunk_x, chunk_z)`, if loaded.
    pub fn snapshot_chunk(&self, chunk_x: i32, chunk_z: i32) -> LimboResult<Option<ChunkSnapshot>> {
        match self.chunks.get(&ChunkPos::new(chunk_x, chunk_z)) {
            Some(chunk) => Ok(Some(chunk.snapshot()?)),
            None => Ok(None),
        }
    }

    /// Builds an immutable snapshot for `(chunk_x, chunk_z)`, synthesizing an empty void chunk if absent.
    pub fn snapshot_or_void(&self, pos: ChunkPos) -> LimboResult<ChunkSnapshot> {
        match self.chunks.get(&pos) {
            Some(chunk) => chunk.snapshot(),
            None => VirtualChunk::new(
                pos,
                self.min_y,
                self.height,
                self.default_biome,
                self.default_sky_light,
            )?
            .snapshot(),
        }
    }

    /// Builds immutable snapshots for all chunks currently loaded in the world.
    pub fn snapshot_all_chunks(&self) -> LimboResult<Vec<ChunkSnapshot>> {
        let mut out = Vec::with_capacity(self.chunks.len());
        for chunk in self.chunks.values() {
            out.push(chunk.snapshot()?);
        }
        Ok(out)
    }

    /// Returns a shared encoded chunk packet (with pre-compressed wire frame if applicable), caching hits by `(pos, protocol, threshold, revision)`.
    pub fn prepared_chunk_packet(
        &self,
        pos: ChunkPos,
        version: WorldVersion,
        compression_threshold: Option<i32>,
        compression_level: u32,
    ) -> LimboResult<Arc<PreparedChunk>> {
        let rev = self.chunk_revision(pos.x, pos.z);
        let key = PreparedChunkKey {
            pos,
            protocol: version.protocol(),
            compression_threshold,
        };
        if let Some(cached) = self.chunk_cache.get_if_fresh(key, rev) {
            return Ok(cached);
        }
        let snapshot = self.snapshot_or_void(pos)?;
        let built = build_prepared_chunk(
            &snapshot,
            self,
            rev,
            version,
            compression_threshold,
            compression_level,
        )?;
        self.chunk_cache.insert(key, Arc::clone(&built));
        Ok(built)
    }
}
