#![forbid(unsafe_code)]

use thredox_sdk::config::{self, KeyValueConfig};
use thredox_sdk::limbo::{self, Dimension, GameMode, SchematicFormat, MAP_DIM, MAP_RGB_BYTES};
use thredox_sdk::{event, log, player, proxy, CommandSender, Plugin, PluginMeta, Uuid};

const DEFAULT_CONFIG: &str = "intercept_login=false\n";
const SPAWN_X: f64 = 0.5;
const SPAWN_Y: f64 = 64.0;
const SPAWN_Z: f64 = 0.5;
const PLATFORM_Y: i32 = 63;

/// Minimal pure Limbo API example plugin demonstrating world creation, block placement,
/// map delivery, login routing toggle, movement handling, and Play <-> Limbo transfers.
#[derive(Default)]
struct LimboExamplePlugin {
    world_id: i32,
    intercept_login: bool,
    map_pixels: Vec<u8>,
}

impl LimboExamplePlugin {
    fn build_platform_blocks(world_id: i32) -> usize {
        let mut placed = 0usize;
        for dx in -3i32..=3 {
            for dz in -3i32..=3 {
                let is_border = dx.abs() == 3 || dz.abs() == 3;
                let floor_block = if is_border {
                    "minecraft:glass"
                } else {
                    "minecraft:stone"
                };
                if limbo::set_block(world_id, dx, PLATFORM_Y, dz, floor_block) {
                    placed += 1;
                }
                if is_border
                    && limbo::set_block(world_id, dx, PLATFORM_Y + 1, dz, "minecraft:glass")
                {
                    placed += 1;
                }
            }
        }
        placed
    }

    fn build_demo_map_pixels() -> Vec<u8> {
        let mut rgb = vec![0u8; MAP_RGB_BYTES];
        for y in 0..MAP_DIM {
            for x in 0..MAP_DIM {
                let offset = (y * MAP_DIM + x) * 3;
                let border = !(4..MAP_DIM - 4).contains(&x) || !(4..MAP_DIM - 4).contains(&y);
                let checker = ((x / 16) + (y / 16)) % 2 == 0;
                if border {
                    rgb[offset] = 46;
                    rgb[offset + 1] = 204;
                    rgb[offset + 2] = 113;
                } else if checker {
                    rgb[offset] = 52;
                    rgb[offset + 1] = 152;
                    rgb[offset + 2] = 219;
                } else {
                    rgb[offset] = 236;
                    rgb[offset + 1] = 240;
                    rgb[offset + 2] = 241;
                }
            }
        }
        rgb
    }

    fn parse_bool_flag(raw: Option<&str>) -> bool {
        raw.map(str::trim).is_some_and(|v| {
            v.eq_ignore_ascii_case("true") || v == "1" || v.eq_ignore_ascii_case("yes")
        })
    }

    fn parse_schematic_format(file_name: &str) -> SchematicFormat {
        let lower = file_name.to_ascii_lowercase();
        if lower.ends_with(".nbt") {
            SchematicFormat::VanillaStructureNbt
        } else if lower.ends_with(".schematic") {
            SchematicFormat::MceditSchematic
        } else {
            SchematicFormat::SpongeSchem
        }
    }
}

impl Plugin for LimboExamplePlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "thredox-limbo-example",
            name: "Thredox Limbo Example",
            version: env!("CARGO_PKG_VERSION"),
            author: "Thredox Contributors",
            description: "Minimal pure Limbo API usage example (/limbo, /leave, config toggle)",
        }
    }

    fn on_load(&mut self) {
        let cfg = KeyValueConfig::read_or_create("config.txt", DEFAULT_CONFIG);
        self.intercept_login = Self::parse_bool_flag(cfg.get("intercept_login"));
        self.map_pixels = Self::build_demo_map_pixels();

        if let Some(world_id) = limbo::create_world(Dimension::Overworld, -64, 384) {
            self.world_id = world_id;
            let loaded_schem = cfg
                .get("schematic")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_some_and(|file_name| {
                    let ox = cfg
                        .get("origin_x")
                        .and_then(|v| v.trim().parse::<i32>().ok())
                        .unwrap_or(-8);
                    let oy = cfg
                        .get("origin_y")
                        .and_then(|v| v.trim().parse::<i32>().ok())
                        .unwrap_or(PLATFORM_Y);
                    let oz = cfg
                        .get("origin_z")
                        .and_then(|v| v.trim().parse::<i32>().ok())
                        .unwrap_or(-8);
                    let fmt = Self::parse_schematic_format(file_name);
                    if let Some(bytes) = config::read_bytes(file_name) {
                        limbo::load_schematic(world_id, fmt, &bytes, ox, oy, oz)
                    } else {
                        false
                    }
                });
            let count = if loaded_schem {
                1
            } else {
                Self::build_platform_blocks(world_id)
            };
            log::info(&format!(
                "Created Limbo example world {} (blocks/schem={}, schematic={}, intercept_login={})",
                world_id, count, loaded_schem, self.intercept_login
            ));
        } else {
            log::warn("Failed allocating Limbo example world");
        }

        proxy::register_command("limbo");
        proxy::register_command("leave");
    }

    fn on_unload(&mut self) {
        if self.world_id > 0 {
            let _ = limbo::destroy_world(self.world_id);
            self.world_id = 0;
        }
    }

    fn on_login_limbo_register(&mut self, _player: Uuid, _username: &str) -> i32 {
        if self.intercept_login && self.world_id > 0 {
            self.world_id
        } else {
            0
        }
    }

    fn on_limbo_spawn(&mut self, player: Uuid, world_id: i32) {
        if world_id <= 0 {
            return;
        }
        if !self.map_pixels.is_empty() {
            let _ = limbo::send_map(player, 36, &self.map_pixels);
        }
        player::send_message(
            player,
            "§bWelcome to the Thredox Limbo example world! Type /leave or 'leave' to continue.",
        );
    }

    fn on_limbo_move(
        &mut self,
        player: Uuid,
        _x: f64,
        y: f64,
        _z: f64,
        _yaw: f32,
        _pitch: f32,
        _on_ground: bool,
    ) {
        if y < 16.0 {
            let _ = limbo::teleport(player, SPAWN_X, SPAWN_Y, SPAWN_Z, 0.0, 0.0);
        }
    }

    fn on_limbo_chat(&mut self, player: Uuid, message: &str) {
        if message.trim().eq_ignore_ascii_case("leave") {
            let _ = limbo::release_to_server(player, None);
        }
    }

    fn on_command(&mut self, sender: CommandSender, cmd: &str, args: &[&str]) {
        let CommandSender::Player(uuid) = sender else {
            event::reply("§cThis command can only be executed by a connected player.");
            return;
        };

        match cmd {
            "limbo" => {
                if self.world_id <= 0 {
                    event::reply("§cNo Limbo example world is currently available.");
                    return;
                }
                if args
                    .first()
                    .is_some_and(|arg| arg.eq_ignore_ascii_case("tp"))
                {
                    let _ = limbo::teleport(uuid, SPAWN_X + 1.0, SPAWN_Y, SPAWN_Z + 1.0, 90.0, 0.0);
                    return;
                }
                if !limbo::spawn_player(
                    uuid,
                    self.world_id,
                    SPAWN_X,
                    SPAWN_Y,
                    SPAWN_Z,
                    0.0,
                    0.0,
                    GameMode::Adventure,
                ) {
                    event::reply("§cUnable to transfer into Limbo.");
                }
            }
            "leave" => {
                let target = args.first().copied();
                if !limbo::release_to_server(uuid, target) {
                    event::reply("§eYou are not currently inside a Limbo session.");
                }
            }
            _ => {}
        }
    }
}

thredox_sdk::export_plugin!(LimboExamplePlugin);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_demo_map_dimensions_and_config_flags() {
        let pixels = LimboExamplePlugin::build_demo_map_pixels();
        assert_eq!(pixels.len(), MAP_RGB_BYTES);
        assert!(LimboExamplePlugin::parse_bool_flag(Some("true")));
        assert!(LimboExamplePlugin::parse_bool_flag(Some("1")));
        assert!(!LimboExamplePlugin::parse_bool_flag(Some("false")));
        assert!(!LimboExamplePlugin::parse_bool_flag(None));
        assert_eq!(
            LimboExamplePlugin::parse_schematic_format("lobby.schem"),
            SchematicFormat::SpongeSchem
        );
        assert_eq!(
            LimboExamplePlugin::parse_schematic_format("spawn.nbt"),
            SchematicFormat::VanillaStructureNbt
        );
    }
}
