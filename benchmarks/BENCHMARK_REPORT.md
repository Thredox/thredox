# Thredox — Independent Performance Benchmark Report

> **Verification Policy:** Every metric in this report comes from real-time Linux measurements produced by `mc-loadgen` and stored in the raw `thredox_*.json` files under [`benchmarks/results/`](results/). Each scenario was executed in an isolated loopback environment (`RLIMIT_NOFILE = 65535`) across **2 independent repeats**; no figures are estimated or extrapolated.

---

## 1. Test Environment & Configuration

| Component | Value |
| :--- | :--- |
| **CPU** | Intel(R) Xeon(R) CPU E5-2698 v4 @ 2.20GHz (4 vCPU) |
| **System Memory (RAM)** | 7.8 GiB (`Swap: 0B`) |
| **Operating System** | Debian GNU/Linux 13 (`trixie`), Linux `6.12.107+deb13-cloud-amd64` (`x86_64`) |
| **Rust Toolchain** | `rustc 1.100.0 (0ef1bc386 2026-11-09)` (`--release`, `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`) |
| **Thredox Binary** | `target/release/thredox` (`--plain-console`, `AsyncDualWriter`, lazy `MinecraftCodec`, `StatusJsonCache`, zero-`peek` handshake, `EventBus` fast-path, `SOMAXCONN` backlog) |
| **Mock Backend** | `mc-loadgen --mock-backend` (`127.0.0.1:25599`, control `127.0.0.1:25598`, `listen(4096)` backlog, pre-compressed 16 KiB chunk passthrough frames) |
| **Proxy Configuration** | `127.0.0.1:25565`, Protocol `765` (Minecraft `1.20.4`), `online_mode = false`, `compression.threshold = 256`, `compression.level = 6`, Modern Forwarding (`forwarding.mode = "modern"`), `connection_timeout_secs = 5`, `packet_limiter.max_decompressed_bps = 5242880`, `RLIMIT_NOFILE = 65535` |

*(Note: All CPU % readings use `sysinfo` multi-core scaling [0–400%]; normalized system CPU percentages are listed alongside them.)*

---

## 2. Linux Performance Results (M1–M7 — 2-Repeat Median & Best)

### Summary Table

| Metric & Scenario | Primary Metric (2-Repeat Median) | Best Run | Sub-Metrics (Median) |
| :--- | ---: | ---: | :--- |
| **M1. Cold Start** *(2×5 runs -> first SLP PONG)* | **180.11 ms** *(10-run median: **180.93 ms**)* | **174.35 ms** *(single: **166.27 ms**)* | Success: **100.00%** (10/10) · `10` threads |
| **M2. Idle RAM** *(5 s after boot, 0 players)* | **13.38 MB** | **13.32 MB** | Post-warmup 0-player RSS: **16.77 MB** |
| **M3. SLP Ping Flood** *(200 workers, 15 s)* | **16,141.7 ops/s** (**242,224** replies) | **16,278.8 ops/s** (**244,277** replies) | Success: **100.00%** · **80,708.6 pkts/s** · `p50`/`p95`/`p99`: **11.69 / 19.57 / 25.25 ms** · Peak RSS: **19.22 MB** |
| **M4. 1,000 Connection Storm** *(Modern Forwarding + Play)* | **1,851.6 conn/s** (**0.54 s** total) | **1,894.5 conn/s** (**0.53 s** total) | Success: **100.00%** (1,000/1,000 HMAC verified) · `p50`/`p95`/`p99`: **378.61 / 460.45 / 492.32 ms** · Peak RSS: **55.04 MB** (**38.56 KB/player net**) |
| **M5. 3,000 Connection Storm** *(Modern Forwarding + Play)* | **2,470.8 conn/s** (**1.22 s** total) | **2,603.1 conn/s** (**1.15 s** total) | Success: **100.00%** (3,000/3,000 HMAC verified) · `p50`/`p95`/`p99`: **799.00 / 1,036.81 / 1,092.86 ms** · Peak RSS: **150.61 MB** (**33.36 KB/player net**) |
| **M6. 500-Player Play Throughput** *(20 s, 20 Hz chunk + KA)* | **29,502.1 pkts/s** (**590,116** packets) | **29,558.7 pkts/s** (**591,214** packets) | Bandwidth: **155.84 MiB/s payload** (**38.53 MiB/s wire**) · KeepAlive `p50`/`p95`/`p99`: **5.46 / 65.47 / 216.79 ms** · Peak RSS: **150.46 MB** |
| **M7. Post-Storm Idle RSS** *(+5 s after disconnect)* | **52.87 MB** *(after 1K)* / **146.81 MB** *(after 3K)* | **51.03 MB** *(1K)* / **144.89 MB** *(3K)* | Reusable allocator arenas with zero crashes or leaks |

---

## 3. Per-Scenario Raw Run Details

### M1. `cold-start` (5 Launches × 2 Repeats -> First Valid SLP Response)
- **Repeat 1:** `[179.49, 185.88, 185.49, 200.75, 190.94] ms` -> Median **185.88 ms**, Idle RSS **13.73 MB**, `10` OS threads.
- **Repeat 2:** `[175.45, 182.37, 173.16, 166.27, 174.35] ms` -> Median **174.35 ms**, Idle RSS **13.69 MB**, `10` OS threads.

### M2. Idle RAM (`VmRSS`, 0 Players)
- Standalone proxy process sampled at 5 s `VmRSS`: Repeat 1 **13.32 MB**, Repeat 2 **13.43 MB** -> Median **13.38 MB**.

### M3. `slp-flood` (200 Concurrent Workers, 15 Seconds)
- **Repeat 1:** `240,172 / 240,172` (100.00%, 0 errors), `16,004.7 ops/s`, `80,023.3 pkts/s`, `3.10 MiB/s` payload (`3.33 MiB/s` wire), RTT `p50=11.73 ms`, `p95=20.00 ms`, `p99=25.89 ms`, `p99.9=37.79 ms`, `max=89.42 ms`, Peak RSS **19.14 MB**, Avg CPU **149.3%** (`37.3% sys`).
- **Repeat 2:** `244,277 / 244,277` (100.00%, 0 errors), `16,278.8 ops/s`, `81,393.9 pkts/s`, `3.15 MiB/s` payload (`3.38 MiB/s` wire), RTT `p50=11.65 ms`, `p95=19.14 ms`, `p99=24.62 ms`, `p99.9=34.54 ms`, `max=66.31 ms`, Peak RSS **19.30 MB**, Avg CPU **145.3%** (`36.3% sys`).

### M4. `connection-storm` (1,000 Bots, Modern Forwarding + Play Login)
- **Repeat 1:** `0.55 s`, `1,000/1,000` (100.00%, 1,000 HMAC verified), `1,808.8 conn/s`, `23,514.3 pkts/s`, `p50=386.55 ms`, `p95=474.72 ms`, `p99=514.21 ms`, Peak RSS **54.73 MB** (**38.20 KB/player net**, `56.04 KB` gross).
- **Repeat 2:** `0.53 s`, `1,000/1,000` (100.00%, 1,000 HMAC verified), `1,894.5 conn/s`, `24,628.0 pkts/s`, `p50=370.68 ms`, `p95=446.18 ms`, `p99=470.43 ms`, Peak RSS **55.36 MB** (**38.92 KB/player net**, `56.68 KB` gross).

### M5. `connection-storm` (3,000 Bots, Modern Forwarding + Play Login)
- **Repeat 1:** `1.15 s`, `3,000/3,000` (100.00%, 3,000 HMAC verified), `2,603.1 conn/s`, `33,839.7 pkts/s`, `p50=766.17 ms`, `p95=968.71 ms`, `p99=1,020.30 ms`, Peak RSS **150.40 MB** (**33.92 KB/player net**, `51.34 KB` gross).
- **Repeat 2:** `1.28 s`, `3,000/3,000` (100.00%, 3,000 HMAC verified), `2,338.5 conn/s`, `30,400.5 pkts/s`, `p50=831.82 ms`, `p95=1,104.92 ms`, `p99=1,165.42 ms`, Peak RSS **150.82 MB** (**32.81 KB/player net**, `51.48 KB` gross).

### M6. `play-throughput` (500 Active Players, 20 Seconds, 20 Hz 16 KiB Chunks + KeepAlive + Movement)
- **Repeat 1:** `500/500` survived, `589,017` packets (`29,445.5 pkts/s`), `155.55 MiB/s` payload (`38.45 MiB/s` wire), KeepAlive RTT (`n=99,958`): `p50=6.69 ms`, `p95=72.12 ms`, `p99=191.60 ms`, `p99.9=316.11 ms`, `max=425.18 ms`, Peak RSS **152.41 MB**, Avg CPU **171.5%** (`42.9% sys`).
- **Repeat 2:** `500/500` survived, `591,214` packets (`29,558.7 pkts/s`), `156.14 MiB/s` payload (`38.60 MiB/s` wire), KeepAlive RTT (`n=99,944`): `p50=4.24 ms`, `p95=58.81 ms`, `p99=241.99 ms`, `p99.9=521.05 ms`, `max=787.77 ms`, Peak RSS **148.52 MB**, Avg CPU **166.9%** (`41.7% sys`).

### M7. Post-Storm Idle RAM (+5 s after disconnect, `VmRSS`)
- After 1,000 Storm (+5 s): Repeat 1 **51.03 MB**, Repeat 2 **54.71 MB** -> Median **52.87 MB**.
- After 3,000 Storm (+5 s): Repeat 1 **148.73 MB**, Repeat 2 **144.89 MB** -> Median **146.81 MB**.

---

## 4. Reproducibility

All raw JSON outputs live under `benchmarks/results/` (`environment.json` and `thredox_*.json`). Use the `mc-loadgen` commands in [`benchmarks/README.md`](README.md) to reproduce these runs.
