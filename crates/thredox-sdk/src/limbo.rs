pub use crate::limbo_hud::{
    close_inventory, open_inventory, open_inventory_specs, remove_boss_bar, remove_resource_pack,
    remove_scoreboard, send_boss_bar, send_resource_pack, set_scoreboard, update_boss_bar,
    BossBarColor, BossBarDivision,
};
pub use crate::limbo_item::LimboItem;

use crate::macros_events::set_explicit_generic_subscription;
use crate::{ffi, Uuid};

/// Virtual dimension type for creating Limbo worlds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum Dimension {
    Overworld = 0,
    Nether = -1,
    TheEnd = 1,
}

/// Player gamemode used when spawning into a virtual Limbo world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum GameMode {
    Survival = 0,
    Creative = 1,
    Adventure = 2,
    Spectator = 3,
}

/// Supported world schematic binary container formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum SchematicFormat {
    SpongeSchem = 0,
    MceditSchematic = 1,
    VanillaStructureNbt = 2,
}

/// Width and height of a standard Minecraft map frame in pixels (`128`).
pub const MAP_DIM: usize = 128;
/// Total pixel count in a standard Minecraft `128x128` map frame.
pub const MAP_PIXELS: usize = MAP_DIM * MAP_DIM;
/// Expected RGB buffer byte length (`128 * 128 * 3`) for `send_map`.
pub const MAP_RGB_BYTES: usize = MAP_PIXELS * 3;
/// Expected RGBA buffer byte length (`128 * 128 * 4`) for `send_map`.
pub const MAP_RGBA_BYTES: usize = MAP_PIXELS * 4;

/// Allocates a new virtual Limbo world on the proxy host and returns its positive `world_id`.
/// Returns `None` if quotas or vertical bounds validation fail.
pub fn create_world(dimension: Dimension, min_y: i32, height: i32) -> Option<i32> {
    if height <= 0 || height % 16 != 0 || min_y % 16 != 0 {
        return None;
    }
    let id = ffi::host_limbo_create_world(dimension as i32, min_y, height);
    if id > 0 {
        Some(id)
    } else {
        None
    }
}

/// Parses a `.schem`, `.schematic`, or `.nbt` structure buffer and pastes it into `world_id`.
pub fn load_schematic(
    world_id: i32,
    format: SchematicFormat,
    bytes: &[u8],
    origin_x: i32,
    origin_y: i32,
    origin_z: i32,
) -> bool {
    if world_id <= 0 || bytes.is_empty() {
        return false;
    }
    ffi::host_limbo_load_schematic(world_id, format as i32, bytes, origin_x, origin_y, origin_z)
}

/// Sets a single block at `(x, y, z)` inside `world_id` using a canonical blockstate spec
/// (e.g. `"minecraft:stone"` or `"minecraft:oak_stairs[facing=north]"`).
pub fn set_block(world_id: i32, x: i32, y: i32, z: i32, block: &str) -> bool {
    if world_id <= 0 || block.trim().is_empty() {
        return false;
    }
    ffi::host_limbo_set_block(world_id, x, y, z, block)
}

/// Destroys a previously created virtual world owned by this plugin.
pub fn destroy_world(world_id: i32) -> bool {
    if world_id <= 0 {
        return false;
    }
    ffi::host_limbo_destroy_world(world_id)
}

/// Attaches a block entity at `(x, y, z)` in `world_id` with an optional raw NBT or JSON compound buffer.
pub fn set_block_entity(
    world_id: i32,
    x: i32,
    y: i32,
    z: i32,
    block_entity_id: &str,
    nbt_or_json: &[u8],
) -> bool {
    if world_id <= 0 || block_entity_id.trim().is_empty() || nbt_or_json.len() > 256 * 1024 {
        return false;
    }
    ffi::host_limbo_set_block_entity(world_id, x, y, z, block_entity_id, nbt_or_json)
}

/// Sets the biome at `(x, y, z)` inside `world_id` (e.g. `"minecraft:the_end"` or `"plains"`).
pub fn set_biome(world_id: i32, x: i32, y: i32, z: i32, biome: &str) -> bool {
    if world_id <= 0 || biome.trim().is_empty() {
        return false;
    }
    ffi::host_limbo_set_biome(world_id, x, y, z, biome)
}

/// Sets sky and/or block light levels (`0..=15`) at `(x, y, z)` inside `world_id`.
pub fn set_light(
    world_id: i32,
    x: i32,
    y: i32,
    z: i32,
    sky_light: Option<u8>,
    block_light: Option<u8>,
) -> bool {
    if world_id <= 0 || sky_light.is_some_and(|v| v > 15) || block_light.is_some_and(|v| v > 15) {
        return false;
    }
    let sky = sky_light.map_or(-1, i32::from);
    let block = block_light.map_or(-1, i32::from);
    ffi::host_limbo_set_light(world_id, x, y, z, sky, block)
}

/// Fills uniform sky light (`0..=15`) across all chunks inside `world_id`.
pub fn fill_sky_light(world_id: i32, level: u8) -> bool {
    if world_id <= 0 || level > 15 {
        return false;
    }
    ffi::host_limbo_fill_sky_light(world_id, i32::from(level))
}

/// Sets default `world_age` and `time_of_day` for players entering `world_id`.
pub fn set_world_time(world_id: i32, world_age: i64, time_of_day: i64) -> bool {
    if world_id <= 0 {
        return false;
    }
    ffi::host_limbo_set_world_time(world_id, world_age, time_of_day)
}

/// Configures `view_distance` (`2..=16`) for `world_id`.
pub fn set_view_distance(world_id: i32, chunks: u8) -> bool {
    if world_id <= 0 || chunks == 0 {
        return false;
    }
    ffi::host_limbo_set_view_distance(world_id, i32::from(chunks))
}

/// Configures whether falling is allowed by default in `world_id`.
pub fn set_world_falling(world_id: i32, allow_falling: bool) -> bool {
    if world_id <= 0 {
        return false;
    }
    ffi::host_limbo_set_world_falling(world_id, allow_falling)
}

/// Registers a Limbo-specific command for `world_id` (injected into `DeclareCommands` and routed to `on_limbo_command`).
pub fn register_command(world_id: i32, name: &str) -> bool {
    let trimmed = name.trim().trim_start_matches('/');
    if world_id <= 0 || trimmed.is_empty() || trimmed.len() > 64 {
        return false;
    }
    ffi::host_limbo_register_command(world_id, trimmed)
}

/// Moves an online player into `world_id` (either transferring from a backend or switching Limbo worlds).
#[allow(clippy::too_many_arguments)]
pub fn spawn_player(
    player: Uuid,
    world_id: i32,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    gamemode: GameMode,
) -> bool {
    if world_id <= 0
        || !x.is_finite()
        || !y.is_finite()
        || !z.is_finite()
        || !yaw.is_finite()
        || !pitch.is_finite()
    {
        return false;
    }
    ffi::host_limbo_spawn_player(
        player.as_bytes(),
        world_id,
        x,
        y,
        z,
        yaw,
        pitch,
        gamemode as i32,
    )
}

/// Releases an active Limbo player onto `target_server` (or the proxy's default route if `None`).
pub fn release_to_server(player: Uuid, target_server: Option<&str>) -> bool {
    let normalized = target_server.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed)
        }
    });
    ffi::host_limbo_release_to_server(player.as_bytes(), normalized)
}

/// Teleports a player currently inside Limbo to `(x, y, z, yaw, pitch)`.
pub fn teleport(player: Uuid, x: f64, y: f64, z: f64, yaw: f32, pitch: f32) -> bool {
    if !x.is_finite() || !y.is_finite() || !z.is_finite() || !yaw.is_finite() || !pitch.is_finite()
    {
        return false;
    }
    ffi::host_limbo_teleport(player.as_bytes(), x, y, z, yaw, pitch)
}

/// Sends a `128x128` RGB (`49152`), RGBA (`65536`), or raw palette (`16384`) pixel buffer
/// as a filled map placed in container `slot` (`0..=45`, where `36..=44` are hotbar slots and `45` is offhand).
pub fn send_map(player: Uuid, slot: i16, pixels: &[u8]) -> bool {
    if !(0..=45).contains(&slot) {
        return false;
    }
    let valid_len = pixels.len() == MAP_RGB_BYTES
        || pixels.len() == MAP_RGBA_BYTES
        || pixels.len() == MAP_PIXELS;
    if !valid_len {
        return false;
    }
    ffi::host_limbo_send_map(player.as_bytes(), i32::from(slot), pixels)
}

/// Registers (or clears when `world_id <= 0`) a kick-to-Limbo redirect rule.
/// Pass `player = None` for a global default kick rule or `Some(uuid)` for a specific player.
pub fn set_on_kick_limbo(player: Option<Uuid>, world_id: i32, message: Option<&str>) -> bool {
    let uuid_bytes = player.as_ref().map(|u| u.as_bytes());
    ffi::host_limbo_set_on_kick(uuid_bytes, world_id, message)
}

/// Redirects the current `on_kicked_from_server` event into virtual Limbo `world_id`.
pub fn redirect_to_limbo(world_id: u32, message: Option<&str>) -> bool {
    match message {
        Some(msg) => crate::event::redirect_to_limbo_with_message(world_id, msg),
        None => crate::event::redirect_to_limbo(world_id),
    }
}

/// Advances the multi-plugin Login Limbo chain to the next registered plugin world, or releases to backend if last.
pub fn pass_login(player: Uuid) -> bool {
    ffi::host_limbo_pass_login(player.as_bytes())
}

/// Updates an active Limbo player's `GameMode` live.
pub fn set_game_mode(player: Uuid, gamemode: GameMode) -> bool {
    ffi::host_limbo_set_game_mode(player.as_bytes(), gamemode as i32)
}

/// Enables or disables gravity/falling (`false` locks player mid-air with `fly_speed = 0`).
pub fn set_falling(player: Uuid, allow_falling: bool) -> bool {
    ffi::host_limbo_set_falling(player.as_bytes(), allow_falling)
}

/// Convenience helper disabling falling for `player`.
pub fn disable_falling(player: Uuid) -> bool {
    set_falling(player, false)
}

/// Convenience helper restoring normal falling physics for `player`.
pub fn enable_falling(player: Uuid) -> bool {
    set_falling(player, true)
}

/// Sends an explicit `PlayerAbilities` packet (`flags`, `flying_speed`, `fov_modifier`).
pub fn send_abilities(player: Uuid, flags: u8, flying_speed: f32, fov_modifier: f32) -> bool {
    if !flying_speed.is_finite() || !fov_modifier.is_finite() {
        return false;
    }
    ffi::host_limbo_send_abilities(player.as_bytes(), flags, flying_speed, fov_modifier)
}

/// Sends an updated `TimeUpdate` packet to `player` inside Limbo.
pub fn send_world_time(
    player: Uuid,
    world_age: i64,
    time_of_day: i64,
    tick_day_time: bool,
) -> bool {
    ffi::host_limbo_send_world_time(player.as_bytes(), world_age, time_of_day, tick_day_time)
}

/// Sets or clears a virtual inventory `slot` (`0..=45`) using a fluent `LimboItem` builder (`None` clears).
pub fn set_slot_item(player: Uuid, slot: i16, item: Option<&LimboItem>) -> bool {
    if !(0..=45).contains(&slot) {
        return false;
    }
    match item {
        Some(builder) => ffi::host_limbo_set_slot_item(
            player.as_bytes(),
            i32::from(slot),
            &builder.to_spec_json(),
        ),
        None => ffi::host_limbo_set_slot_item(player.as_bytes(), i32::from(slot), ""),
    }
}

/// Sets a virtual inventory `slot` (`0..=45`) from a raw item identifier or JSON component spec.
pub fn set_slot_spec(player: Uuid, slot: i16, spec: &str) -> bool {
    if !(0..=45).contains(&slot) {
        return false;
    }
    ffi::host_limbo_set_slot_item(player.as_bytes(), i32::from(slot), spec)
}

/// Sends a map canvas with explicit `map_id` (`< 0` allocates automatically), optionally setting `slot` (`-1` skips slot).
pub fn send_map_with_item(player: Uuid, map_id: i32, slot: i16, pixels: &[u8]) -> bool {
    if slot != -1 && !(0..=45).contains(&slot) {
        return false;
    }
    let valid_len = pixels.len() == MAP_RGB_BYTES
        || pixels.len() == MAP_RGBA_BYTES
        || pixels.len() == MAP_PIXELS;
    if !valid_len {
        return false;
    }
    ffi::host_limbo_send_map_with_item(player.as_bytes(), map_id, i32::from(slot), pixels)
}

/// Writes a bounded Play-state wire packet (`payload.len() <= 256 KiB`) directly to `player` in Limbo.
pub fn write_packet(player: Uuid, packet_id: i32, payload: &[u8]) -> bool {
    if packet_id < 0 || payload.len() > 256 * 1024 {
        return false;
    }
    ffi::host_limbo_write_packet(player.as_bytes(), packet_id, payload)
}

/// Subscribes or unsubscribes this plugin to `Plugin::on_limbo_generic_packet`.
pub fn subscribe_generic_packets(enabled: bool) -> bool {
    set_explicit_generic_subscription(enabled);
    ffi::host_limbo_subscribe_generic(enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sdk_limbo_validation_guards() {
        let player = Uuid::from_bytes([7u8; 16]);
        assert!(create_world(Dimension::Overworld, -63, 384).is_none());
        assert!(create_world(Dimension::Overworld, 0, 0).is_none());
        assert!(!set_block(0, 0, 64, 0, "minecraft:stone"));
        assert!(!set_block(1, 0, 64, 0, "   "));
        assert!(!load_schematic(
            1,
            SchematicFormat::SpongeSchem,
            &[],
            0,
            0,
            0
        ));
        assert!(!destroy_world(-1));
        assert!(!spawn_player(
            player,
            0,
            0.0,
            64.0,
            0.0,
            0.0,
            0.0,
            GameMode::Adventure
        ));
        assert!(!spawn_player(
            player,
            1,
            f64::NAN,
            64.0,
            0.0,
            0.0,
            0.0,
            GameMode::Adventure
        ));
        assert!(!teleport(player, 0.0, f64::INFINITY, 0.0, 0.0, 0.0));
        assert!(!send_map(player, -1, &[0u8; MAP_RGB_BYTES]));
        assert!(!send_map(player, 46, &[0u8; MAP_RGB_BYTES]));
        assert!(!send_map(player, 36, &[0u8; 128]));
        assert!(!set_light(1, 0, 64, 0, Some(16), None));
        assert!(!set_biome(1, 0, 64, 0, "  "));
        assert!(!fill_sky_light(1, 16));
        assert!(!set_view_distance(1, 0));
        assert!(!register_command(1, "///"));
        assert!(!send_abilities(player, 0x06, f32::NAN, 0.1));
        assert!(!write_packet(player, -1, &[1, 2]));
        assert!(!write_packet(player, 1, &vec![0u8; 256 * 1024 + 1]));
        assert!(!send_map_with_item(player, 1, -2, &[0u8; MAP_PIXELS]));

        let head = LimboItem::new("minecraft:player_head")
            .custom_name("&bSelect Node")
            .lore(&["&7Click to connect"])
            .profile_texture("ZXhhbXBsZQ==", Some("c2ln"))
            .enchantment_glint(true)
            .hide_tooltip(true)
            .to_spec_json();
        assert!(head.contains("\"item\":\"minecraft:player_head\""));
        assert!(head.contains("\"texture\":\"ZXhhbXBsZQ==\""));
        assert!(head.contains("\"hide_tooltip\":true"));
    }
}
