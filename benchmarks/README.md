# Thredox — Independent Performance Benchmark Suite

This directory contains the `mc-loadgen` benchmarking tooling and raw measurement artifacts used to independently evaluate **Thredox** (`thredox`) against an asynchronous Mock Minecraft Backend without backend bottlenecks.

## Using `mc-loadgen`

### 1. Start the Mock Backend

Launch the Mock Backend server, which verifies Modern Forwarding v1 HMAC-SHA256 signatures, streams compressed chunks, and measures end-to-end KeepAlive RTT:

```bash
cargo run --release -p mc-loadgen -- --mock-backend --mock-bind 127.0.0.1:25599 --mock-control 127.0.0.1:25598 --forwarding-secret ThredoxForwardingSecret2026 --compression-threshold 256
```

### 2. Start the Proxy

Configure `proxy.toml` with `[forwarding] mode = "modern"`, the matching shared secret (`ThredoxForwardingSecret2026`), `[compression] threshold = 256`, `level = 6`, and backend address `127.0.0.1:25599`, then start Thredox:

```bash
cargo build --release --bin thredox
./target/release/thredox --config proxy.toml --plain-console
```

### 3. Run Benchmark Scenarios

```bash
# Cold Start (5 launches -> median startup time + Idle RSS)
cargo run --release -p mc-loadgen -- --scenario cold-start --cold-start-runs 5 --launch-cmd ./target/release/thredox --launch-arg --config --launch-arg proxy.toml --launch-arg --plain-console --proxy-label thredox

# SLP Flood (200 concurrent workers, 15 seconds)
cargo run --release -p mc-loadgen -- --scenario slp-flood --target 127.0.0.1:25565 --bots 200 --duration 15 --proxy-label thredox --json-out benchmarks/results/thredox_slp-flood.json

# Connection Storm (1,000 or 3,000 concurrent bots)
cargo run --release -p mc-loadgen -- --scenario connection-storm --target 127.0.0.1:25565 --bots 1000 --mock-control-addr 127.0.0.1:25598 --proxy-label thredox --json-out benchmarks/results/thredox_connection-storm-1000.json
cargo run --release -p mc-loadgen -- --scenario connection-storm --target 127.0.0.1:25565 --bots 3000 --mock-control-addr 127.0.0.1:25598 --proxy-label thredox --json-out benchmarks/results/thredox_connection-storm-3000.json

# Play Throughput (500 players, 20 seconds)
cargo run --release -p mc-loadgen -- --scenario play-throughput --target 127.0.0.1:25565 --bots 500 --duration 20 --mock-control-addr 127.0.0.1:25598 --proxy-label thredox --json-out benchmarks/results/thredox_play-throughput.json
```

## Standard Scenarios

| Scenario | Workload Profile | Key Metrics Collected |
| :--- | :--- | :--- |
| `cold-start` | N fresh launches + 0-player settle wait | Startup latency (ms), Idle RSS (MB), OS thread count |
| `slp-flood` | 200 concurrent workers, 15 s continuous SLP ping+pong | `pings/sec`, RTT `p50/p95/p99/p99.9`, success %, Peak RSS, CPU % |
| `connection-storm` | 1,000 / 3,000 concurrent bots joining Play simultaneously | `logins/sec`, success %, connect `p50/p95/p99`, Peak RSS, KB/player |
| `play-throughput` | 500 players, 20 s bidirectional chunks + KeepAlive + movement | `packets/sec`, `MiB/sec`, KeepAlive RTT `p50/p95/p99/p99.9/max`, Peak RSS, CPU % |

## Outputs

- `benchmarks/results/environment.json`: Hardware, OS, Rust toolchain, and shared benchmark parameters
- `benchmarks/results/thredox_<scenario>.json`: Raw per-run JSON benchmark reports
- `benchmarks/BENCHMARK_REPORT.md`: Analysis report compiled from raw measurements
