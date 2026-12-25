# Thredox on Pterodactyl

Thredox runs on a Pterodactyl Wings node. On first start it creates `proxy.toml`, a random 32-byte `forwarding.secret`, and the `plugins/` and `logs/` folders. It takes its bind address from the server allocation and prints plain text for the web console. The panel marks the server as started when Thredox logs `Done (<ms>ms)! Listening on <bind>`.

---

## 1. Import the Egg

1. Download [`pterodactyl/egg-thredox.json`](egg-thredox.json).
2. Open **Pterodactyl Admin Panel → Nests**.
3. Select a nest (for example **Minecraft**) and click **Import Egg**.
4. Upload `egg-thredox.json` and click **Import**.

---

## 2. Create and Install a Server

1. Go to **Admin → Servers → Create New**.
2. Assign the server's primary **Allocation** (for example `0.0.0.0:25565`).
   - Wings passes the allocation to Thredox as `SERVER_PORT` and `SERVER_IP`. Thredox uses them for `bind` at startup and after every reload or `SIGHUP`.
   - To use the `bind` from `proxy.toml` instead, set `THREDOX_IGNORE_SERVER_PORT=true` in the Startup/Environment settings.
3. Choose how the binary is installed:
   - **GitHub Releases (default):** leave `Custom Download URL` empty and keep `Thredox Version` at `latest`, or name a release tag such as `v0.1.0`. Set `GitHub Repository` if you use a fork.
   - **Own download URL (`DOWNLOAD_URL`):** point it at an HTTP server that serves the Linux binary or a `.tar.gz` of it, for example `http://192.168.1.10:8080/thredox-linux-x86_64`.
   - **Manual upload:** upload the Linux binary to `/home/container/thredox` over SFTP and make it executable (`chmod +x`). Thredox creates `proxy.toml`, `forwarding.secret`, `plugins/` and `logs/` on first start, or right away with `./thredox --config proxy.toml --init-only`.

---

## 3. Share `forwarding.secret` with the Backend Servers

On first start (or with `--init-only`) Thredox creates `forwarding.secret` in the server root with 32 random bytes. An existing file is left alone. `proxy.toml` points to it:

```toml
player-info-forwarding-mode = "modern"
forwarding-secret-file = "forwarding.secret"
```

Copy the full contents of `/home/container/forwarding.secret` into the modern forwarding settings of each backend server:

- **YAML example:**
  ```yaml
  proxies:
    modern-forwarding:
      enabled: true
      online-mode: true # Match THREDOX_ONLINE_MODE
      secret: "<paste contents of forwarding.secret>"
  ```
- **TOML example:**
  ```toml
  [networking.proxy]
  enabled = true

  [networking.proxy.modern]
  enabled = true
  secret = "<paste contents of forwarding.secret>"
  ```
- The section names differ between server software. Check its documentation for the modern forwarding settings.
- Keep `online-mode=false` in `server.properties` on backend servers behind the proxy.
- To pass the secret as a panel variable instead, fill in **Forwarding Secret** (`THREDOX_FORWARDING_SECRET`) in the Startup settings. When it is empty, `forwarding.secret` is used.

---

## 4. Docker Networking and Backend Servers

Thredox and the backend servers usually run in separate Pterodactyl containers on the same Wings node. Each container has its own loopback interface, so `127.0.0.1` inside the Thredox container does not reach the other containers. In `[servers]` of `proxy.toml`, use one of these instead:

- The node's **Docker bridge gateway IP**, for example `lobby = "172.18.0.1:25566"`. Pterodactyl's default `pterodactyl_nw` bridge is `172.18.0.0/16`, so its gateway is `172.18.0.1`.
- The node's **allocation IP**, written as `<node_ip>:<backend_port>`.

Block the backend ports from public access with `ufw` or `iptables`, allowing only `172.18.0.0/16` and localhost. Otherwise players can connect around the proxy and spoof forwarding packets.

---

## 5. HAProxy, TCPShield and Other Proxies in Front

If HAProxy, TCPShield or another L4 proxy sits in front of Thredox:

1. Set **HAProxy Protocol** (`THREDOX_HAPROXY_PROTOCOL`) to `true` in the **Startup** tab.
2. Thredox reads the PROXY Protocol v1 and v2 headers and uses the player's real IP address for modern forwarding and rate limiting.

---

## 6. Metrics, Memory Limits, Logs and Console

- **Prometheus metrics:** on by default at `0.0.0.0:9090/metrics` (`THREDOX_METRICS_ENABLED`, `THREDOX_METRICS_PORT`). The metrics are `thredox_process_rss_bytes`, `thredox_container_memory_limit_bytes`, `active_connections`, `connections_total`, `packets_forwarded_total`, `backend_health_status` and `rate_limited_connections_total`.
- **Memory limits:** `/thredox heap` and `/thredox info` read the limit from Linux cgroup v2 (`/sys/fs/cgroup/memory.max`), cgroup v1 (`/sys/fs/cgroup/memory/memory.limit_in_bytes`) or `SERVER_MEMORY`, for example `RSS: 13.4 MB / Container Limit: 512.0 MB (2.6%)`.
- **Logs:** the current log is `logs/latest.log`. Older logs are kept as `.log.gz` archives.
- **Language packs:** every language is an editable `lang/<locale>.toml` file.
- **Stopping:** `stop` in the console or `SIGTERM` from Wings stops new connections, disconnects online players with the message "Proxy shutting down", cancels scheduled plugin tasks and exits with status code `0`.

---

## 7. Standalone Docker

To run Thredox outside Pterodactyl with Docker Compose, run this from the repository root:

```bash
docker compose -f docker/docker-compose.yml up -d --build
```

The config, `forwarding.secret`, `plugins/` and `logs/` are stored in `/data`.
