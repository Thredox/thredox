# Thredox WASM Plugin SDK (`thredox-sdk`)

Safe, zero-boilerplate Rust SDK for building sandboxed **Thredox Proxy** WebAssembly plugins (`ABI v1`) compiled to `wasm32-unknown-unknown`.

Plugins built with `thredox-sdk` run inside Thredox's `wasmi` fuel-metered sandbox (`#![forbid(unsafe_code)]` in plugin crates) with hot-reload support (`/thredox reload`) and per-plugin config isolation (`plugins/<plugin_id>/`).

---

## Quick Start: 25-Line "Hello World + `/hub`" Plugin

`Cargo.toml`:
```toml
[package]
name = "hello-hub"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
thredox-sdk = { path = "../../crates/thredox-sdk" }
```

`src/lib.rs`:
```rust
#![forbid(unsafe_code)]

use thredox_sdk::{event, log, player, proxy, CommandSender, Plugin, PluginMeta};

#[derive(Default)]
struct HelloHubPlugin;

impl Plugin for HelloHubPlugin {
    fn meta(&self) -> PluginMeta {
        PluginMeta {
            id: "hello-hub",
            name: "Hello Hub",
            version: "1.0.0",
            author: "YourName",
            description: "Sends a greeting and provides /hub",
        }
    }

    fn on_load(&mut self) {
        proxy::register_command("hub");
        log::info("HelloHub loaded!");
    }

    fn on_command(&mut self, sender: CommandSender, _cmd: &str, _args: &[&str]) {
        match sender {
            CommandSender::Console => event::reply("Only players can use /hub."),
            CommandSender::Player(uuid) => {
                player::switch_server(uuid, "lobby");
                event::reply("§aTeleporting you to the hub!");
            }
        }
    }
}

thredox_sdk::export_plugin!(HelloHubPlugin);
```

---

## Building for `wasm32-unknown-unknown`

Install the WASM target once:
```bash
rustup target add wasm32-unknown-unknown
```

Compile your plugin in release mode:
```bash
cargo build --target wasm32-unknown-unknown --release
```

Copy the resulting `.wasm` file from `target/wasm32-unknown-unknown/release/<crate_name>.wasm` into your Thredox server's `plugins/` folder and run `/thredox reload` (or restart Thredox).

---

## SDK & Host ABI v1 API Reference

| Module | Function / Type | Description |
|---|---|---|
| `thredox_sdk` | `Plugin`, `PluginMeta`, `export_plugin!` | Core lifecycle trait, metadata JSON (`abi_version = 1`), and FFI macro |
| `thredox_sdk` | `CommandSender`, `PermissionResult`, `KickResult`, `KickAction`, `PingSamplePlayer`, `LimboItem`, `Uuid`, `OnlinePlayer` | Command source (`Console` / `Player`), permission & kick results, SLP samples, Limbo item builder, and UUID helpers |
| `log` | `trace`, `debug`, `info`, `warn`, `error` | Structured host logging tagged with plugin name |
| `proxy` | `online_count`, `online_players`, `broadcast`, `register_command` | Query online players, broadcast messages, register dynamic commands |
| `player` | `send_message`, `send_title`, `send_actionbar`, `switch_server`, `transfer_external`, `kick`, `current_server`, `has_permission`, `protocol_version` | Interact with online players, switch backend servers, check permissions, and query protocol versions |
| `event` | `cancel`, `deny_login`, `set_ping_motd`, `set_ping_max_players`, `set_ping_online_players`, `clear_ping_sample_players`, `add_ping_sample_player`, `ping_sample_players`, `redirect_server`, `redirect_to_limbo`, `redirect_to_limbo_with_message`, `reply`, `disconnect_reason`, `is_chat_signed`, `tab_suggestions`, `add_tab_suggestion`, `remove_tab_suggestion`, `clear_tab_suggestions`, `set_tab_suggestions`, `set_cookie_key`, `set_cookie_payload` | Mutate `PreLogin`, `ProxyPing`, `ServerPreConnect`, Limbo redirects, command replies, tab completions, and cookie/disconnect events |
| `scheduler` | `schedule_once`, `schedule_repeating`, `cancel_task` | Schedule delayed or repeating callbacks (`on_scheduled_task`) |
| `config` | `read_file`, `write_file`, `read_bytes`, `write_bytes`, `KeyValueConfig` | Sandboxed file I/O jailed to `plugins/<plugin_id>/` (max 256 KiB, traversal blocked) |
| `limbo` | `create_world`, `load_schematic`, `set_block`, `set_block_entity`, `set_biome`, `set_light`, `fill_sky_light`, `set_world_time`, `set_view_distance`, `set_world_falling`, `register_command`, `set_on_kick_limbo`, `destroy_world`, `redirect_to_limbo`, `pass_login`, `spawn_player`, `release_to_server`, `teleport`, `set_game_mode`, `set_falling`, `disable_falling`, `enable_falling`, `send_abilities`, `send_world_time`, `set_slot_item`, `set_slot_spec`, `send_map`, `send_map_with_item`, `write_packet`, `subscribe_generic_packets` | Virtual Limbo world management, schematic loading (`SpongeSchem`, `MceditSchematic`, `VanillaStructureNbt`), lighting/biomes/block entities, player transfers, inventory slots, raw packets, and `128x128` filled maps (`MAP_RGB_BYTES`, `MAP_RGBA_BYTES`, `MAP_PIXELS`, `LimboItem`) |

### `Plugin` Trait Hooks

In addition to `meta`, `on_load`, `on_unload`, `on_proxy_initialize`, `on_proxy_shutdown`, `on_connection_handshake`, `on_pre_login`, `on_login`, `on_post_login`, `on_proxy_ping`, `on_player_configuration`, `on_server_pre_connect`, `on_disconnect`, `on_disconnect_reason`, `on_command`, `on_command_execute`, `on_tab_complete`, `on_permission_check`, and `on_scheduled_task`, plugins can implement:

- **Proxy / Session Hooks:** `on_server_connected(player, server)`, `on_kicked_from_server(player, server, reason)`, `on_kicked_from_server_result(player, server, reason)`, `on_player_chat(player, message)`, `on_plugin_message(player, channel, data)`, `on_resource_pack_response`, `on_cookie_request`, `on_cookie_response`, `on_store_cookie`, `on_server_links`, `on_player_settings_changed`, `on_player_loaded`, `on_pre_transfer(player, host, port)`
- **Limbo Lifecycle Hooks:** `on_login_limbo_register(player, username) -> i32` (return a positive `world_id` to capture a connecting player into virtual Limbo, or `0` to continue normal backend routing), `on_limbo_spawn(player, world_id)`, `on_limbo_chat(player, message)`, `on_limbo_command`, `on_limbo_move(player, x, y, z, yaw, pitch, on_ground)`, `on_limbo_teleport`, `on_limbo_ground`, `on_limbo_generic_packet`, `on_limbo_disconnect(player)`

---

## Security & Sandbox Guarantees

- **Path Jail:** `config::read_file` / `write_file` strictly isolate every plugin to `plugins/<plugin_id>/`. Any key containing `..`, `/`, `\`, `:`, leading `.`, or absolute paths is immediately rejected (`-1`) with a security warning on the host.
- **File Limit:** Config files are capped at `256 KiB` and symlinks are rejected.
- **Fuel Metering:** Each hook invocation runs inside a deterministic `wasmi` fuel budget (`2,000,000` instructions) so infinite loops cannot stall the proxy.
- **Clean Hot-Reload:** `/thredox reload` invokes `on_unload`, cancels all plugin scheduler tasks, unregisters plugin commands, and loads fresh `.wasm` modules with zero duplicate triggers.
