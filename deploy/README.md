# Thredox Production Deployment Guide

This directory contains production-ready configurations for running **Thredox** (`musl` static Linux builds, Pterodactyl Wings, Docker Compose, Linux `systemd`, HAProxy PROXY Protocol v2, Prometheus, and Grafana).

---

## 1. Pterodactyl Panel Deployment (Zero-Setup)

1. Import [`pterodactyl/egg-thredox.json`](../pterodactyl/egg-thredox.json) under **Admin -> Nests -> Import Egg**.
2. Create a server using either:
   - `ghcr.io/thredox/thredox-yolks:debian` (pre-configured Thredox Yolks image), or
   - `ghcr.io/pterodactyl/yolks:debian` (works directly thanks to static `musl` release binaries with zero `GLIBC` version dependency).
3. On installation, the Egg downloads `thredox-linux-x86_64` or `thredox-linux-aarch64` and runs `./thredox --config proxy.toml --init-only` to generate `proxy.toml`, a random 32-byte `forwarding.secret`, `plugins/`, `logs/`, and all 34 `lang/*.toml` files.
4. Copy `forwarding.secret` into your backend server's modern forwarding configuration (`secret: ...`).

---

## 2. Docker Compose Deployment

From the repository root:

```bash
docker compose -f docker/docker-compose.yml up -d --build
```

- Uses `docker/Dockerfile` (multi-stage static `musl` builder -> minimal Debian Bookworm runtime).
- Persistent configuration, `forwarding.secret`, `plugins/`, and `logs/` are mounted at `/data`.
- Bundled Prometheus scrapes `thredox:9090/metrics` automatically on port `9091`.

---

## 3. Linux Bare-Metal `systemd` + Static `musl` Binary

### Install Binary & Config

```bash
sudo useradd --system --home-dir /srv/thredox --create-home --shell /usr/sbin/nologin thredox
curl -fSL https://github.com/thredox/thredox/releases/latest/download/thredox-linux-x86_64 -o /tmp/thredox
sudo install -m 0755 -o thredox -g thredox /tmp/thredox /srv/thredox/thredox
sudo cp deploy/proxy.production.toml /srv/thredox/proxy.toml
sudo chown -R thredox:thredox /srv/thredox

# Generate forwarding.secret (never overwrites if it already exists)
sudo -u thredox /srv/thredox/thredox --config /srv/thredox/proxy.toml --init-only
```

### Enable & Start Service

```bash
sudo cp deploy/systemd/thredox.service /etc/systemd/system/thredox.service
sudo systemctl daemon-reload
sudo systemctl enable --now thredox
sudo journalctl -u thredox -f
```

### Live Configuration & WASM Plugin Reload (`SIGHUP` / `/thredox reload`)

Thredox supports zero-downtime hot-reloading without kicking active players:

- **Via systemd / Unix `SIGHUP`:**
  ```bash
  sudo systemctl reload thredox
  # or directly: kill -HUP $(pidof thredox)
  ```
- **Via console or in-game command (requires `thredox.command.reload`):**
  ```text
  /thredox reload
  ```
Both reload `proxy.toml`, re-apply environment overrides, synchronize router targets (evacuating players from removed servers), and reload WASM plugins in `plugins/`.

---

## 4. HAProxy L4 Reverse Proxy (PROXY Protocol v2)

To place HAProxy in front of Thredox while preserving real player IPs and blocking Layer-4 floods before they reach the proxy:

1. In `/srv/thredox/proxy.toml`, set:
   ```toml
   bind = "127.0.0.1:25570"
   [advanced]
   haproxy-protocol = true
   ```
2. Ensure backend port `25570` is NOT exposed publicly (only `25565` on HAProxy should be open in `ufw`/`nftables`).
3. Install HAProxy configuration and restart:
   ```bash
   sudo cp deploy/haproxy/haproxy.cfg /etc/haproxy/haproxy.cfg
   sudo haproxy -c -f /etc/haproxy/haproxy.cfg
   sudo systemctl restart haproxy
   ```

---

## 5. Prometheus & Grafana Monitoring

1. Point Prometheus at `deploy/monitoring/prometheus.yml` (includes alert rules from `deploy/monitoring/alerts.yml`).
   - For bare-metal `systemd`, target `127.0.0.1:9090`.
   - For Docker Compose, target `thredox:9090` and update `[metrics].bind = "0.0.0.0:9090"`.
2. In Grafana, go to **Dashboards -> Import**, upload [`deploy/monitoring/grafana-thredox-dashboard.json`](monitoring/grafana-thredox-dashboard.json), and select your Prometheus datasource.

### Exported Metrics Covered by the Dashboard & Alerts

- `active_connections`, `connections_total`, `rate_limited_connections_total`
- `thredox_process_rss_bytes`, `thredox_container_memory_limit_bytes`
- `packets_forwarded_total`, `thredox_passthrough_frames_total`
- `thredox_bytes_wire_in_total`, `thredox_bytes_decompressed_in_total`
- `thredox_packet_limiter_kicks_total`
- `thredox_server_switch_duration_seconds` (`quantile="0.5|0.95|0.99"`, `_sum`, `_count`)
- `backend_health_status`
