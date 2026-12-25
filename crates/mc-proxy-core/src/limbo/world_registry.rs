use dashmap::DashMap;
use mc_limbo::{
    load_world_file, BlockPos, Dimension, LimboError, LimboResult, Location, VirtualBlock,
    VirtualBlockEntity, VirtualWorld, WorldFileFormat,
};
use mc_protocol::nbt::NbtTag;
use mc_protocol::parse_nbt_compound;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

/// Maximum virtual worlds allowed simultaneously in the Limbo registry.
pub const MAX_LIMBO_WORLDS: usize = 64;
/// Maximum raw schematic payload size accepted by the Limbo API (`8 MiB`).
pub const MAX_LIMBO_SCHEMATIC_BYTES: usize = 8 * 1024 * 1024;
/// Maximum vertical height supported when creating a virtual world.
pub const MAX_LIMBO_WORLD_HEIGHT: i32 = 4096;
/// Maximum per-world Limbo commands permitted in `DeclareCommands`.
pub const MAX_LIMBO_WORLD_COMMANDS: usize = 64;

struct WorldEntry {
    world: Arc<VirtualWorld>,
    owner_plugin: Option<String>,
}

/// Thread-safe registry of bounded virtual worlds indexed by positive `world_id`.
/// Enforces world count and schematic byte quotas and tracks optional WASM plugin
/// ownership so hot-reload can reclaim leaked worlds deterministically.
pub struct LimboWorldRegistry {
    worlds: DashMap<i32, WorldEntry>,
    world_commands: DashMap<i32, Vec<String>>,
    create_lock: std::sync::Mutex<()>,
    next_world_id: AtomicI32,
    max_worlds: usize,
    max_schematic_bytes: usize,
}

impl Default for LimboWorldRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl LimboWorldRegistry {
    /// Creates a registry with default safety quotas (`MAX_LIMBO_WORLDS`, `MAX_LIMBO_SCHEMATIC_BYTES`).
    pub fn new() -> Self {
        Self::with_limits(MAX_LIMBO_WORLDS, MAX_LIMBO_SCHEMATIC_BYTES)
    }

    /// Creates a registry with explicit world count and schematic payload byte quotas.
    pub fn with_limits(max_worlds: usize, max_schematic_bytes: usize) -> Self {
        // The gauge is process-wide: registering it must not reset a count another registry has
        // already published (the session builds a placeholder manager after plugins load).
        metrics::gauge!("thredox_limbo_worlds").increment(0.0);
        Self {
            worlds: DashMap::new(),
            world_commands: DashMap::new(),
            create_lock: std::sync::Mutex::new(()),
            next_world_id: AtomicI32::new(1),
            max_worlds: max_worlds.max(1),
            max_schematic_bytes: max_schematic_bytes.max(1),
        }
    }

    /// Allocates and registers a new virtual world, enforcing world quota and vertical bounds.
    pub fn create_world(
        &self,
        dimension: Dimension,
        min_y: i32,
        height: i32,
        owner_plugin: Option<&str>,
    ) -> LimboResult<i32> {
        if height <= 0 || height > MAX_LIMBO_WORLD_HEIGHT || !(-2048..=2048).contains(&min_y) {
            return Err(LimboError::InvalidBounds(format!(
                "Invalid Limbo world vertical bounds min_y={min_y}, height={height}"
            )));
        }

        let spawn_y = (min_y + 64).clamp(min_y + 1, min_y + height - 2);
        let spawn = Location::new(0.5, f64::from(spawn_y), 0.5, 0.0, 0.0);
        let world = VirtualWorld::with_vertical_bounds(dimension, min_y, height, spawn)?;

        let _quota_guard = self.create_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.worlds.len() >= self.max_worlds {
            return Err(LimboError::LimitExceeded(format!(
                "Limbo world quota exceeded (max {})",
                self.max_worlds
            )));
        }

        let world_id = self.next_world_id.fetch_add(1, Ordering::SeqCst);
        if world_id <= 0 {
            return Err(LimboError::LimitExceeded(
                "Limbo world ID space exhausted".into(),
            ));
        }

        self.worlds.insert(
            world_id,
            WorldEntry {
                world: Arc::new(world),
                owner_plugin: owner_plugin.map(str::to_string),
            },
        );
        metrics::gauge!("thredox_limbo_worlds").set(self.worlds.len() as f64);
        Ok(world_id)
    }

    /// Decodes a `.schem`, `.schematic`, or `.nbt` buffer and pastes it into `world_id`.
    pub fn load_schematic(
        &self,
        world_id: i32,
        format: WorldFileFormat,
        bytes: &[u8],
        origin: BlockPos,
    ) -> LimboResult<()> {
        if !self.worlds.contains_key(&world_id) {
            return Err(LimboError::InvalidBounds(format!(
                "Unknown Limbo world_id {world_id}"
            )));
        }
        if bytes.len() > self.max_schematic_bytes {
            return Err(LimboError::LimitExceeded(format!(
                "Schematic payload {} bytes exceeds limit {} bytes",
                bytes.len(),
                self.max_schematic_bytes
            )));
        }
        let loaded = load_world_file(bytes, format)?;
        let mut entry = self.worlds.get_mut(&world_id).ok_or_else(|| {
            LimboError::InvalidBounds(format!("Unknown Limbo world_id {world_id}"))
        })?;
        loaded.paste_into(Arc::make_mut(&mut entry.world), origin, true, false)
    }

    /// Sets a block at `(x, y, z)` inside `world_id` from a canonical blockstate string.
    pub fn set_block(
        &self,
        world_id: i32,
        x: i32,
        y: i32,
        z: i32,
        block_spec: &str,
    ) -> LimboResult<()> {
        self.set_block_and_resolve(world_id, x, y, z, block_spec)
            .map(|_| ())
    }

    /// Sets a block at `(x, y, z)` inside `world_id`, invalidating only that chunk's cache entry,
    /// and returns the resolved `VirtualBlock` for single-block `BlockUpdate` delta broadcast.
    pub fn set_block_and_resolve(
        &self,
        world_id: i32,
        x: i32,
        y: i32,
        z: i32,
        block_spec: &str,
    ) -> LimboResult<VirtualBlock> {
        let mut entry = self.worlds.get_mut(&world_id).ok_or_else(|| {
            LimboError::InvalidBounds(format!("Unknown Limbo world_id {world_id}"))
        })?;
        let block = VirtualBlock::from_blockstate_str(block_spec);
        Arc::make_mut(&mut entry.world).set_block(x, y, z, block)?;
        Ok(block)
    }

    /// Attaches or replaces a block entity at `(x, y, z)` inside `world_id` using raw NBT or JSON compound bytes.
    pub fn set_block_entity(
        &self,
        world_id: i32,
        x: i32,
        y: i32,
        z: i32,
        block_entity_id: &str,
        nbt_or_json_bytes: &[u8],
    ) -> LimboResult<()> {
        let trimmed_id = block_entity_id.trim();
        if trimmed_id.is_empty() {
            return Err(LimboError::InvalidIdentifier(
                "block entity identifier must not be empty".into(),
            ));
        }
        let nbt = parse_block_entity_nbt(nbt_or_json_bytes)?;
        let mut entry = self.worlds.get_mut(&world_id).ok_or_else(|| {
            LimboError::InvalidBounds(format!("Unknown Limbo world_id {world_id}"))
        })?;
        Arc::make_mut(&mut entry.world)
            .set_block_entity(VirtualBlockEntity::new(x, y, z, trimmed_id, nbt))
    }

    /// Sets the biome at `(x, y, z)` inside `world_id`.
    pub fn set_biome(
        &self,
        world_id: i32,
        x: i32,
        y: i32,
        z: i32,
        biome_name: &str,
    ) -> LimboResult<()> {
        let mut entry = self.worlds.get_mut(&world_id).ok_or_else(|| {
            LimboError::InvalidBounds(format!("Unknown Limbo world_id {world_id}"))
        })?;
        Arc::make_mut(&mut entry.world).set_biome(x, y, z, biome_name)
    }

    /// Sets sky light and/or block light (`0..=15`) at `(x, y, z)` inside `world_id`.
    pub fn set_light(
        &self,
        world_id: i32,
        x: i32,
        y: i32,
        z: i32,
        sky_light: Option<u8>,
        block_light: Option<u8>,
    ) -> LimboResult<()> {
        let mut entry = self.worlds.get_mut(&world_id).ok_or_else(|| {
            LimboError::InvalidBounds(format!("Unknown Limbo world_id {world_id}"))
        })?;
        Arc::make_mut(&mut entry.world).set_light(x, y, z, sky_light, block_light)
    }

    /// Sets uniform sky light (`0..=15`) across all chunks inside `world_id`.
    pub fn fill_sky_light(&self, world_id: i32, level: u8) -> LimboResult<()> {
        let mut entry = self.worlds.get_mut(&world_id).ok_or_else(|| {
            LimboError::InvalidBounds(format!("Unknown Limbo world_id {world_id}"))
        })?;
        Arc::make_mut(&mut entry.world).fill_sky_light(level)
    }

    /// Sets the default world time (`world_age`, `time_of_day`, `tick_day_time`) on `world_id`.
    pub fn set_world_time(
        &self,
        world_id: i32,
        world_age: i64,
        time_of_day: i64,
        tick_day_time: bool,
    ) -> LimboResult<()> {
        let mut entry = self.worlds.get_mut(&world_id).ok_or_else(|| {
            LimboError::InvalidBounds(format!("Unknown Limbo world_id {world_id}"))
        })?;
        Arc::make_mut(&mut entry.world).set_world_time(world_age, time_of_day, tick_day_time);
        Ok(())
    }

    /// Configures view distance (`2..=16`) for `world_id`, returning the clamped value.
    pub fn set_view_distance(&self, world_id: i32, chunks: u8) -> LimboResult<u8> {
        let mut entry = self.worlds.get_mut(&world_id).ok_or_else(|| {
            LimboError::InvalidBounds(format!("Unknown Limbo world_id {world_id}"))
        })?;
        Ok(Arc::make_mut(&mut entry.world).set_view_distance(chunks))
    }

    /// Configures default `disable_falling` policy for sessions entering `world_id`.
    pub fn set_disable_falling(&self, world_id: i32, disabled: bool) -> LimboResult<()> {
        let mut entry = self.worlds.get_mut(&world_id).ok_or_else(|| {
            LimboError::InvalidBounds(format!("Unknown Limbo world_id {world_id}"))
        })?;
        Arc::make_mut(&mut entry.world).set_disable_falling(disabled);
        Ok(())
    }

    /// Registers a command root dedicated to `world_id` (advertised in `DeclareCommands` for sessions in that world).
    pub fn register_world_command(&self, world_id: i32, command_name: &str) -> LimboResult<bool> {
        if !self.worlds.contains_key(&world_id) {
            return Err(LimboError::InvalidBounds(format!(
                "Unknown Limbo world_id {world_id}"
            )));
        }
        let normalized = normalize_world_command_name(command_name)?;
        let mut cmds = self.world_commands.entry(world_id).or_default();
        if cmds.iter().any(|c| c == &normalized) {
            return Ok(true);
        }
        if cmds.len() >= MAX_LIMBO_WORLD_COMMANDS {
            return Err(LimboError::LimitExceeded(format!(
                "Limbo world {world_id} exceeded command limit ({MAX_LIMBO_WORLD_COMMANDS})"
            )));
        }
        cmds.push(normalized);
        Ok(true)
    }

    /// Lists all Limbo-specific command names registered for `world_id`.
    pub fn world_commands(&self, world_id: i32) -> Vec<String> {
        self.world_commands
            .get(&world_id)
            .map(|v| v.clone())
            .unwrap_or_default()
    }

    /// Checks whether `command_name` (case-insensitive, with or without leading `/`) is registered on `world_id`.
    pub fn has_world_command(&self, world_id: i32, command_name: &str) -> bool {
        let norm = command_name
            .trim()
            .trim_start_matches('/')
            .to_ascii_lowercase();
        if norm.is_empty() {
            return false;
        }
        self.world_commands
            .get(&world_id)
            .is_some_and(|cmds| cmds.iter().any(|c| c == &norm))
    }

    /// Destroys a virtual world, optionally restricting removal to `owner_filter`.
    pub fn destroy_world(&self, world_id: i32, owner_filter: Option<&str>) -> bool {
        let removed = self
            .worlds
            .remove_if(&world_id, |_, entry| match owner_filter {
                Some(owner) => entry.owner_plugin.as_deref() == Some(owner),
                None => true,
            })
            .is_some();
        if removed {
            self.world_commands.remove(&world_id);
            metrics::gauge!("thredox_limbo_worlds").set(self.worlds.len() as f64);
        }
        removed
    }

    /// Destroys all virtual worlds created by `owner` (used during WASM plugin hot-reload).
    pub fn destroy_worlds_by_owner(&self, owner: &str) -> usize {
        let keys: Vec<i32> = self
            .worlds
            .iter()
            .filter(|entry| entry.owner_plugin.as_deref() == Some(owner))
            .map(|entry| *entry.key())
            .collect();
        let mut removed = 0usize;
        for id in keys {
            if self.destroy_world(id, Some(owner)) {
                removed += 1;
            }
        }
        removed
    }

    /// Returns an immutable `Arc` snapshot of the virtual world for `world_id`.
    pub fn get_world(&self, world_id: i32) -> Option<Arc<VirtualWorld>> {
        self.worlds
            .get(&world_id)
            .map(|entry| Arc::clone(&entry.world))
    }

    /// Returns the number of registered virtual worlds.
    pub fn world_count(&self) -> usize {
        self.worlds.len()
    }

    /// Returns the configured maximum schematic payload byte limit.
    pub const fn max_schematic_bytes(&self) -> usize {
        self.max_schematic_bytes
    }

    /// Returns the configured maximum world quota.
    pub const fn max_worlds(&self) -> usize {
        self.max_worlds
    }
}

fn normalize_world_command_name(raw: &str) -> LimboResult<String> {
    let trimmed = raw.trim().trim_start_matches('/').to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b':')
        })
    {
        return Err(LimboError::InvalidIdentifier(format!(
            "invalid Limbo command name `{raw}`"
        )));
    }
    Ok(trimmed)
}

fn parse_block_entity_nbt(bytes: &[u8]) -> LimboResult<Vec<(String, NbtTag)>> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let val = if bytes.first() == Some(&b'{') {
        serde_json::from_slice::<serde_json::Value>(bytes)
            .map_err(|e| LimboError::Storage(format!("invalid JSON block entity payload: {e}")))?
    } else {
        parse_nbt_compound(bytes)
            .map_err(|e| LimboError::Storage(format!("invalid NBT block entity payload: {e}")))?
    };
    let Some(obj) = val.as_object() else {
        return Err(LimboError::Storage(
            "block entity payload must decode to an object/compound".into(),
        ));
    };
    Ok(obj
        .iter()
        .map(|(k, v)| (k.clone(), json_value_to_nbt(v)))
        .collect())
}

fn json_value_to_nbt(val: &serde_json::Value) -> NbtTag {
    match val {
        serde_json::Value::Bool(b) => NbtTag::Byte(i8::from(*b)),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if let Ok(i32_val) = i32::try_from(i) {
                    NbtTag::Int(i32_val)
                } else {
                    NbtTag::Long(i)
                }
            } else {
                NbtTag::Double(n.as_f64().unwrap_or(0.0))
            }
        }
        serde_json::Value::String(s) => NbtTag::String(s.clone()),
        serde_json::Value::Array(arr) => {
            let mut elem_tag = mc_protocol::nbt::TAG_STRING;
            if let Some(first) = arr.first() {
                elem_tag = match first {
                    serde_json::Value::Object(_) => mc_protocol::nbt::TAG_COMPOUND,
                    serde_json::Value::Number(n) if n.is_i64() => mc_protocol::nbt::TAG_INT,
                    serde_json::Value::Bool(_) => mc_protocol::nbt::TAG_BYTE,
                    _ => mc_protocol::nbt::TAG_STRING,
                };
            }
            let items = arr.iter().map(json_value_to_nbt).collect();
            NbtTag::List(elem_tag, items)
        }
        serde_json::Value::Object(map) => {
            let entries = map
                .iter()
                .map(|(k, v)| (k.clone(), json_value_to_nbt(v)))
                .collect();
            NbtTag::Compound(entries)
        }
        serde_json::Value::Null => NbtTag::Byte(0),
    }
}
