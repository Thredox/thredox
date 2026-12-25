# Thredox

[![CI](https://github.com/Thredox/thredox/actions/workflows/ci.yml/badge.svg)](https://github.com/Thredox/thredox/actions/workflows/ci.yml) [![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-blue.svg)](LICENSE)

Thredox is a Minecraft reverse proxy written in Rust. Players connect to the proxy, and the proxy routes them to your backend servers, so they can move between servers without disconnecting. Clients from Minecraft 1.7.2 to 26.3 are supported.

## Features

- **Many client versions, one port.** Clients from 1.7.2 to 26.3 (protocol 4–777) connect to the same proxy.
- **Authentication.** Online-mode login through Mojang session servers, or offline mode.
- **Backend routing.** Server switching, fallback, forced hosts, and load balancing across backends.
- **Player forwarding.** `modern`, `bungeeguard`, `legacy`, or `none`.
- **Modded clients.** Forge and NeoForge login handshakes are supported.
- **Built-in protection.** Login rate limiting, connection limits, timeouts, and command rate limits.
- **Plugins.** Sandboxed WebAssembly plugins written in Rust with [`thredox-sdk`](crates/thredox-sdk/README.md).
- **Limbo.** Players can wait in a lightweight virtual world without a backend server.
- **Translations.** Console and in-game messages ship in 34 languages and follow each player's client language.
- **Operations.** Prometheus metrics, GS4 query, HAProxy PROXY protocol, log rotation, and hot reload of the config and plugins.

## Requirements

- Rust (stable)
- A C compiler and CMake, which the TLS library needs to build

Building plugins or running the tests also needs the `wasm32-unknown-unknown` target:

```bash
rustup target add wasm32-unknown-unknown
```

## Build

```bash
cargo build --release --bin thredox
```

The binary is written to `target/release/thredox`.

## Quick start

```bash
# 1. Create the default proxy.toml, forwarding.secret, plugins/ and logs/
./target/release/thredox --init-only

# 2. Add your backend servers to proxy.toml (see below)

# 3. Start the proxy on port 25565
./target/release/thredox
```

Backend servers are listed under `[servers]` in `proxy.toml`:

```toml
[servers]
lobby = "127.0.0.1:25566"
survival = "127.0.0.1:25567"

# Servers tried in order when a player logs in or loses their connection
try = ["lobby"]
```

By default no player information is forwarded to the backends (`player-info-forwarding-mode = "none"`). To enable modern forwarding, set the mode to `"modern"`, copy the contents of `forwarding.secret` into each backend's forwarding settings, and set `online-mode=false` in each backend's `server.properties`. All other options are explained in `proxy.toml` itself.

Run `thredox --help` for all command-line options.

## Docker

```bash
docker compose -f docker/docker-compose.yml up -d --build
```

This exposes port `25565` (proxy), `25577/udp` (query) and `9090` (metrics). The config, `forwarding.secret`, plugins and logs are stored in the `/data` volume. More setup notes are in [`deploy/README.md`](deploy/README.md).

## Pterodactyl

An importable egg and a setup guide are in [`pterodactyl/`](pterodactyl/README.md).

## Plugins

Plugins are WebAssembly modules written in Rust with [`thredox-sdk`](crates/thredox-sdk/README.md). Example plugins are in [`plugins-examples/`](plugins-examples) and can all be built at once:

```bash
./scripts/build-plugins.sh    # Windows: scripts\build-plugins.ps1
```

Copy the `.wasm` files from `plugins-examples/dist/` into your server's `plugins/` folder and run `/reload`.

## Commands

| Command | Description |
| :--- | :--- |
| `/server [name]` | List the servers, or switch to one |
| `/servers` | List the backends with their status and player counts |
| `/glist` | Show online player counts |
| `/find <player>` | Show which server a player is on |
| `/send <players> <server>` | Move players to another server |
| `/alert <message>` | Send a message to all players |
| `/transfer <players> <host> <port>` | Send players to another proxy (1.20.5+) |
| `/reload` | Reload the config and plugins |
| `/thredox` | Status, uptime, plugins and memory (`/tdx`) |
| `/shutdown` | Disconnect everyone and stop the proxy |

## Project layout

| Path | Contents |
| :--- | :--- |
| `crates/mc-protocol` | Minecraft protocol: packets, NBT, encryption, compression, forwarding |
| `crates/mc-config` | `proxy.toml` schema, validation and hot reload |
| `crates/mc-security` | Rate limiting, connection limits, validation |
| `crates/mc-proxy-core` | Proxy server, sessions, commands, plugins, translations |
| `crates/mc-limbo` | Virtual limbo world |
| `crates/thredox-sdk` | Plugin SDK |
| `crates/mc-proxy-bin` | The `thredox` binary |
| `crates/mc-loadgen` | Load generator and mock backend for benchmarks |
| `plugins-examples` | Example plugins |
| `tests` | Integration tests |
| `benchmarks` | Benchmark results |
| `fuzz` | Fuzz targets |
| `docker`, `deploy`, `pterodactyl` | Container and hosting files |

## Contributing

Contributions are welcome. Read [`CONTRIBUTING.md`](CONTRIBUTING.md) before opening a pull request, and report security issues as described in [`SECURITY.md`](SECURITY.md).

## License

Thredox is licensed under the [GNU General Public License v3.0](LICENSE).
