#![forbid(unsafe_code)]

mod client;
mod metrics;
mod mock_backend;
mod scenarios;

use anyhow::{Context, Result};
use clap::Parser;
use metrics::ProcessTarget;
use mock_backend::{start_mock_backend, MockBackendConfig};
use scenarios::{execute_scenario, ScenarioKind, ScenarioOptions};
use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "mc-loadgen",
    version,
    about = "High-concurrency benchmark engine and ultra-fast async mock backend for Minecraft proxies"
)]
pub struct Cli {
    /// Run as standalone ultra-fast async Mock Minecraft Backend (1.20.4 / protocol 765)
    #[arg(long)]
    pub mock_backend: bool,

    /// Bind address for Mock Backend game server
    #[arg(long, default_value = "127.0.0.1:25599")]
    pub mock_bind: SocketAddr,

    /// Bind address for Mock Backend control/stats JSON endpoint
    #[arg(long, default_value = "127.0.0.1:25598")]
    pub mock_control: SocketAddr,

    /// Modern forwarding secret (used by --mock-backend)
    #[arg(long, default_value = "ThredoxForwardingSecret2026")]
    pub forwarding_secret: String,

    /// Compression threshold for Mock Backend (-1 disables)
    #[arg(long, default_value = "256")]
    pub compression_threshold: i32,

    /// Chunk packet interval in ms for PlayLoad_ connections in --mock-backend
    #[arg(long, default_value = "50")]
    pub mock_chunk_interval_ms: u64,

    /// KeepAlive packet interval in ms for PlayLoad_/Legit_ connections in --mock-backend
    #[arg(long, default_value = "100")]
    pub mock_keepalive_interval_ms: u64,

    /// Benchmark scenario to execute
    #[arg(long, value_enum)]
    pub scenario: Option<ScenarioKind>,

    /// Number of concurrent simulated player bots or workers (scenario default if omitted)
    #[arg(short, long)]
    pub bots: Option<usize>,

    /// Connection spawn rate override (bots per second)
    #[arg(short, long)]
    pub rate: Option<u32>,

    /// Duration of the stress/hold window in seconds (scenario default if omitted)
    #[arg(short, long)]
    pub duration: Option<u64>,

    /// Target proxy address
    #[arg(short, long, default_value = "127.0.0.1:25565")]
    pub target: SocketAddr,

    /// Minecraft protocol version to simulate (default 765 = 1.20.4)
    #[arg(long, default_value = "765")]
    pub protocol_version: i32,

    /// Name of proxy binary to monitor for RSS/CPU (used if --proxy-pid is omitted)
    #[arg(long, default_value = "thredox")]
    pub proxy_process_name: String,

    /// Exact PID of proxy process to monitor for RSS/CPU/Threads
    #[arg(long)]
    pub proxy_pid: Option<u32>,

    /// Proxy label for JSON report metadata (e.g. "thredox")
    #[arg(long, default_value = "proxy")]
    pub proxy_label: String,

    /// Executable path for cold-start scenario
    #[arg(long)]
    pub launch_cmd: Option<String>,

    /// Arguments passed to --launch-cmd (repeat flag for each arg)
    #[arg(long = "launch-arg", allow_hyphen_values = true)]
    pub launch_args: Vec<String>,

    /// Working directory for cold-start command
    #[arg(long)]
    pub launch_cwd: Option<PathBuf>,

    /// Readiness log substring awaited by cold-start scenario
    #[arg(long, default_value = "Done (")]
    pub ready_pattern: String,

    /// Number of cold-start launches to measure (median reported)
    #[arg(long, default_value = "3")]
    pub cold_start_runs: usize,

    /// Optional Mock Backend control address queried by scenarios for backend leak / RTT metrics
    #[arg(long)]
    pub mock_control_addr: Option<SocketAddr>,

    /// Warm-up workload kind when --scenario warmup is used (slp, login, play)
    #[arg(long, default_value = "play")]
    pub warmup_kind: String,

    /// Optional output path for JSON benchmark report
    #[arg(long)]
    pub json_out: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();

    if cli.mock_backend {
        let handle = start_mock_backend(MockBackendConfig {
            bind_addr: cli.mock_bind,
            control_addr: cli.mock_control,
            forwarding_secret: cli.forwarding_secret.into_bytes(),
            compression_threshold: cli.compression_threshold,
            chunk_interval_ms: cli.mock_chunk_interval_ms,
            keepalive_interval_ms: cli.mock_keepalive_interval_ms,
        })
        .await?;

        println!(
            "MockBackend ready on {} (control on {}, compression_threshold={})",
            handle.bind_addr, handle.control_addr, cli.compression_threshold
        );
        let _ = std::io::stdout().flush();

        let _ = tokio::signal::ctrl_c().await;
        handle.stop();
        return Ok(());
    }

    let scenario = cli.scenario.unwrap_or(ScenarioKind::ConnectionStorm);
    let proxy_target = cli
        .proxy_pid
        .map(ProcessTarget::Pid)
        .unwrap_or_else(|| ProcessTarget::Name(cli.proxy_process_name.clone()));

    let opts = ScenarioOptions {
        scenario,
        target: cli.target,
        protocol_version: cli.protocol_version,
        bots: cli.bots,
        rate: cli.rate,
        duration_secs: cli.duration,
        proxy_target,
        proxy_label: cli.proxy_label,
        launch_cmd: cli.launch_cmd,
        launch_args: cli.launch_args,
        launch_cwd: cli.launch_cwd,
        ready_pattern: cli.ready_pattern,
        mock_control_addr: cli.mock_control_addr,
        warmup_kind: cli.warmup_kind,
        cold_start_runs: cli.cold_start_runs,
    };

    let report = execute_scenario(opts).await?;
    report.print_human();

    if let Some(ref json_path) = cli.json_out {
        if let Some(parent) = json_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed creating parent directory for {:?}", json_path)
                })?;
            }
        }
        let json_str = serde_json::to_string_pretty(&report)?;
        std::fs::write(json_path, json_str)
            .with_context(|| format!("failed writing JSON report to {:?}", json_path))?;
        println!("Saved JSON benchmark report -> {}", json_path.display());
    }

    Ok(())
}
