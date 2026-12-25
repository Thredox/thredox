# Thredox Pterodactyl Panel & Docker Guide

Thredox ships with native Pterodactyl Wings lifecycle support: automatic zero-config bootstrapping (`proxy.toml` + cryptographically random 32-byte `forwarding.secret`), automatic `SERVER_PORT` / `SERVER_IP` / `THREDOX_*` overrides across restarts and hot-reloads, ANSI-free plain web console mode (`P_SERVER_UUID` / `--plain-console`), immediate stdout flushing, deterministic startup detection (`Done (<ms>ms)! Listening on <bind>`), `SIGTERM` graceful player disconnect, rolling `logs/latest.log` + `.log.gz` archives, 34 editable `lang/*.toml` packs, and Linux cgroup v1/v2 + `SERVER_MEMORY` awareness.

---

## 1. Import the Egg in Pterodactyl Panel

1. Download [`pterodactyl/egg-thredox.json`](egg-thredox.json).
2. Open **Pterodactyl Admin Panel -> Nests**.
3. Select a nest (for example **Minecraft**) and click **Import Egg**.
4. Upload `egg-thredox.json` and click **Import**.

---

## 2. Create & Install a Thredox Server

1. Go to **Admin -> Servers -> Create New**.
2. Assign the server's primary **Allocation** (e.g., `0.0.0.0:25565`).
   - Wings automatically passes `SERVER_PORT` and `SERVER_IP`, which Thredox uses to override `bind` on boot and on `reload`/`SIGHUP`.
   - To force the exact `bind` inside `proxy.toml` instead, add `THREDOX_IGNORE_SERVER_PORT=true` in Startup/Environment.
3. Choose one of the three installation methods:
   - **GitHub Releases (Default):** Leave `Custom Download URL` empty, keep `Thredox Version = latest` (or a release tag like `v0.1.0`), and set `GitHub Repository` if using a fork.
   - **Private / Local Binary URL (`DOWNLOAD_URL`):** Set `Custom Download URL` to an internal HTTP server serving the compiled Linux binary (or `.tar.gz`), e.g. `http://192.168.1.10:8080/thredox-linux-x86_64`.
   - **Manual SFTP Upload:** After creating the server, upload your compiled `thredox` Linux binary to `/home/container/thredox` (`chmod +x`), then run `./thredox --config proxy.toml --init-only` (or simply start the server — Thredox auto-generates `proxy.toml`, `forwarding.secret`, `plugins/`, and `logs/` on first boot).

---

## 3. Sharing `forwarding.secret` with Backend Servers

On first boot (or `--init-only`), Thredox creates a random 32-byte `forwarding.secret` file in the server root (without overwriting an existing file) and references it in `proxy.toml`:

```toml
player-info-forwarding-mode = "modern"
forwarding-secret-file = "forwarding.secret"
```

Copy the exact contents of `/home/container/forwarding.secret` into your backend server's modern forwarding configuration:

- **Modern Forwarding (YAML config):**
  ```yaml
  proxies:
    modern-forwarding:
      enabled: true
      online-mode: true # Match THREDOX_ONLINE_MODE
      secret: "<paste contents of forwarding.secret>"
  ```
  (Set `enabled: true`, `online-mode`, and `secret` in the backend software's modern forwarding section — check your server engine's docs for the exact section key.)
- **TOML Backend Example:**
  ```toml
  [networking.proxy]
  enabled = true

  [networking.proxy.modern]
  enabled = true
  secret = "<paste contents of forwarding.secret>"
  ```
- Remember to keep `server.properties` `online-mode=false` on backend servers behind the proxy.
- If you prefer passing the secret via panel variable instead of `forwarding.secret`, fill in **Forwarding Secret (`THREDOX_FORWARDING_SECRET`)** in Startup settings. Leaving it empty uses `forwarding.secret` automatically.

---

## 4. Pterodactyl Docker Networking & Backends

When running Thredox and backend Minecraft servers inside separate Pterodactyl containers on the same Wings node:

- **Internal Docker Bridge / Allocation Routing:**
  - Containers on Pterodactyl's default `pterodactyl_nw` bridge (`172.18.0.0/16`) cannot reach each other via `127.0.0.1` because each container has its own loopback namespace.
  - Point entries under `[servers]` in `proxy.toml` (e.g., `lobby = "172.18.0.1:25569"`) to either the node's **Docker bridge gateway IP** (`172.18.0.1:<backend_port>`) or the node's **allocation IP** (`<node_ip>:<backend_port>`).
  - **Firewall Security:** Block direct public access to backend ports (`25566`, `25567`, etc.) via `ufw` / `iptables` (allow only traffic from `172.18.0.0/16` and localhost) so players cannot bypass the proxy and spoof forwarding packets.

---

## 5. HAProxy / TCPShield & Reverse Proxies

If you run HAProxy, TCPShield, or another L4 proxy in front of Thredox:

1. Set **HAProxy Protocol (`THREDOX_HAPROXY_PROTOCOL`)** to `true` in the Pterodactyl **Startup** tab.
2. Thredox parses incoming PROXY Protocol v1 and v2 headers and forwards the player's real IP address in modern forwarding and rate limiters.

---

## 6. Metrics, Memory Limits & Console Commands

- **Prometheus Metrics:** Enabled by default on `0.0.0.0:9090/metrics` (`THREDOX_METRICS_ENABLED=true`, `THREDOX_METRICS_PORT=9090`). Exports `thredox_process_rss_bytes`, `thredox_container_memory_limit_bytes`, `active_connections`, `connections_total`, `packets_forwarded_total`, `backend_health_status`, and `rate_limited_connections_total`.
- **Container Memory Awareness:** `/thredox heap` and `/thredox info` automatically read Linux cgroup v2 (`/sys/fs/cgroup/memory.max`), cgroup v1 (`/sys/fs/cgroup/memory/memory.limit_in_bytes`), and `SERVER_MEMORY`, reporting e.g. `RSS: 13.4 MB / Container Limit: 512.0 MB (2.6%)`.
- **Graceful Shutdown:** Sending `stop` in the Pterodactyl console or `SIGTERM` from Wings immediately stops accepting new connections, sends `DisconnectPacket` (`"Proxy shutting down"`) to online players, cancels scheduled WASM tasks, and exits cleanly with status code `0`.

---

## 7. Standalone Docker / Docker Compose

To run Thredox outside Pterodactyl with Docker Compose:

```bash
docker compose -f docker/docker-compose.yml up -d --build
```

Persistent configuration, `forwarding.secret`, `plugins/`, and `logs/` are stored in `/data`.
