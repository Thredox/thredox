# Thredox Deployment Guide

This directory has the files for running Thredox with Pterodactyl Wings, Docker Compose, a Linux `systemd` service, HAProxy (PROXY Protocol v2) and Prometheus with Grafana. The Linux builds are static `musl` binaries.

---

## 1. Pterodactyl

1. Import [`pterodactyl/egg-thredox.json`](../pterodactyl/egg-thredox.json) under **Admin → Nests → Import Egg**.
2. Create a server with one of these images:
   - `ghcr.io/thredox/thredox-yolks:debian` (the Thredox image), or
   - `ghcr.io/pterodactyl/yolks:debian` (the standard Pterodactyl image; the static binary runs on it without extra packages).
3. During installation the egg downloads `thredox-linux-x86_64` or `thredox-linux-aarch64` and runs `./thredox --config proxy.toml --init-only`. This creates `proxy.toml`, a random 32-byte `forwarding.secret`, `plugins/`, `logs/` and the `lang/*.toml` files.
4. Copy `forwarding.secret` into the modern forwarding settings of your backend servers (`secret: ...`).

The setup guide is in [`pterodactyl/README.md`](../pterodactyl/README.md).

---

## 2. Docker Compose

From the repository root:

```bash
docker compose -f docker/docker-compose.yml up -d --build
```

- `docker/Dockerfile` builds the static `musl` binary and copies it onto a minimal Debian Bookworm image.
- The config, `forwarding.secret`, `plugins/` and `logs/` are mounted at `/data`.
- The bundled Prometheus scrapes `thredox:9090/metrics` and serves its own interface on port `9091`.

---

## 3. Linux with `systemd` and the Static Binary

### Install the Binary and Config

```bash
sudo useradd --system --home-dir /srv/thredox --create-home --shell /usr/sbin/nologin thredox
curl -fSL https://github.com/thredox/thredox/releases/latest/download/thredox-linux-x86_64 -o /tmp/thredox
sudo install -m 0755 -o thredox -g thredox /tmp/thredox /srv/thredox/thredox
sudo cp deploy/proxy.production.toml /srv/thredox/proxy.toml
sudo chown -R thredox:thredox /srv/thredox

# Creates forwarding.secret. An existing file is not overwritten.
sudo -u thredox /srv/thredox/thredox --config /srv/thredox/proxy.toml --init-only
```

### Enable and Start the Service

```bash
sudo cp deploy/systemd/thredox.service /etc/systemd/system/thredox.service
sudo systemctl daemon-reload
sudo systemctl enable --now thredox
sudo journalctl -u thredox -f
```

### Reload the Configuration and Plugins

Thredox reloads without a restart, and connected players stay connected:

- **Through systemd** (`SIGHUP`):
  ```bash
  sudo systemctl reload thredox
  # or directly: kill -HUP $(pidof thredox)
  ```
- **Through the console or in game** (needs the `thredox.command.reload` permission):
  ```text
  /thredox reload
  ```

Both read `proxy.toml` again, apply the environment overrides again, update the backend server list (players on a removed server are moved to another one) and reload the WASM plugins in `plugins/`.

---

## 4. HAProxy in Front of Thredox (PROXY Protocol v2)

Put HAProxy in front of Thredox to pass the player's real IP address to the proxy and to drop unwanted connections before they reach it.

1. In `/srv/thredox/proxy.toml`, set:
   ```toml
   bind = "127.0.0.1:25570"
   [advanced]
   haproxy-protocol = true
   ```
2. Do not expose port `25570` publicly. Only `25565` on HAProxy needs to be open in `ufw`/`nftables`.
3. Install the HAProxy configuration and restart it:
   ```bash
   sudo cp deploy/haproxy/haproxy.cfg /etc/haproxy/haproxy.cfg
   sudo haproxy -c -f /etc/haproxy/haproxy.cfg
   sudo systemctl restart haproxy
   ```

---

## 5. Prometheus and Grafana

1. Point Prometheus at `deploy/monitoring/prometheus.yml`. It includes the alert rules from `deploy/monitoring/alerts.yml`.
   - For a `systemd` service, target `127.0.0.1:9090`.
   - For Docker Compose, target `thredox:9090` and set `[metrics].bind = "0.0.0.0:9090"`.
2. In Grafana, go to **Dashboards → Import**, upload [`deploy/monitoring/grafana-thredox-dashboard.json`](monitoring/grafana-thredox-dashboard.json) and select your Prometheus datasource.

### Metrics Used by the Dashboard and Alerts

- `active_connections`, `connections_total`, `rate_limited_connections_total`
- `thredox_process_rss_bytes`, `thredox_container_memory_limit_bytes`
- `packets_forwarded_total`, `thredox_passthrough_frames_total`
- `thredox_bytes_wire_in_total`, `thredox_bytes_decompressed_in_total`
- `thredox_packet_limiter_kicks_total`
- `thredox_server_switch_duration_seconds` (`quantile="0.5|0.95|0.99"`, `_sum`, `_count`)
- `backend_health_status`
