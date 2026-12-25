mod storm_and_play;

use crate::client::{loopback_worker_ip, perform_slp_ping, ClientTrafficCounters};
use crate::metrics::{
    sample_process_snapshot, LatencySummary, MockBackendStats, OsMetricsSummary, OsMonitor,
    ProcessTarget, ScenarioReport,
};
use crate::mock_backend::{fetch_mock_stats, send_control_command};
use anyhow::{Context, Result};
use clap::ValueEnum;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use storm_and_play::{run_connection_storm, run_play_throughput, run_warmup};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::{Barrier, Notify};
use tokio::time::{sleep, timeout};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScenarioKind {
    ColdStart,
    SlpFlood,
    ConnectionStorm,
    PlayThroughput,
    Warmup,
}

impl ScenarioKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ColdStart => "cold-start",
            Self::SlpFlood => "slp-flood",
            Self::ConnectionStorm => "connection-storm",
            Self::PlayThroughput => "play-throughput",
            Self::Warmup => "warmup",
        }
    }
}

pub struct ScenarioOptions {
    pub scenario: ScenarioKind,
    pub target: SocketAddr,
    pub protocol_version: i32,
    pub bots: Option<usize>,
    pub rate: Option<u32>,
    pub duration_secs: Option<u64>,
    pub proxy_target: ProcessTarget,
    pub proxy_label: String,
    pub launch_cmd: Option<String>,
    pub launch_args: Vec<String>,
    pub launch_cwd: Option<PathBuf>,
    pub ready_pattern: String,
    pub mock_control_addr: Option<SocketAddr>,
    pub warmup_kind: String,
    pub cold_start_runs: usize,
}

pub(super) async fn try_reset_mock(addr: Option<SocketAddr>) {
    if let Some(ctrl) = addr {
        let _ = send_control_command(ctrl, "RESET").await;
    }
}

pub(super) async fn try_fetch_mock(addr: Option<SocketAddr>) -> Option<MockBackendStats> {
    match addr {
        Some(ctrl) => fetch_mock_stats(ctrl).await.ok(),
        None => None,
    }
}

pub async fn execute_scenario(opts: ScenarioOptions) -> Result<ScenarioReport> {
    match opts.scenario {
        ScenarioKind::ColdStart => run_cold_start(&opts).await,
        ScenarioKind::SlpFlood => run_slp_flood(&opts).await,
        ScenarioKind::ConnectionStorm => run_connection_storm(&opts).await,
        ScenarioKind::PlayThroughput => run_play_throughput(&opts).await,
        ScenarioKind::Warmup => run_warmup(&opts).await,
    }
}

async fn run_cold_start(opts: &ScenarioOptions) -> Result<ScenarioReport> {
    let launch_cmd = opts
        .launch_cmd
        .as_deref()
        .context("--launch-cmd is required for cold-start scenario")?;
    let runs = opts.cold_start_runs.max(1);
    let mut run_times_ms = Vec::with_capacity(runs);
    let mut last_os = OsMetricsSummary::default();

    for run_idx in 0..runs {
        for _ in 0..40 {
            if TcpStream::connect(opts.target).await.is_err() {
                break;
            }
            sleep(Duration::from_millis(100)).await;
        }

        let mut cmd = Command::new(launch_cmd);
        cmd.args(&opts.launch_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(ref cwd) = opts.launch_cwd {
            cmd.current_dir(cwd);
        }

        let start = Instant::now();
        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed spawning '{launch_cmd}' for cold-start"))?;
        let pid = child.id();

        let ready_seen = Arc::new(AtomicBool::new(false));
        let ready_notify = Arc::new(Notify::new());
        let pattern = opts.ready_pattern.clone();

        if let Some(stdout) = child.stdout.take() {
            let r_seen = ready_seen.clone();
            let r_notify = ready_notify.clone();
            let pat = pattern.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !r_seen.load(Ordering::Acquire) && line.contains(&pat) {
                        r_seen.store(true, Ordering::Release);
                        r_notify.notify_waiters();
                    }
                }
            });
        }

        if let Some(stderr) = child.stderr.take() {
            let r_seen = ready_seen.clone();
            let r_notify = ready_notify.clone();
            let pat = pattern;
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !r_seen.load(Ordering::Acquire) && line.contains(&pat) {
                        r_seen.store(true, Ordering::Release);
                        r_notify.notify_waiters();
                    }
                }
            });
        }

        let wait_result = timeout(Duration::from_secs(30), async {
            while !ready_seen.load(Ordering::Acquire) {
                ready_notify.notified().await;
            }
            let slp_counters = ClientTrafficCounters::default();
            loop {
                if perform_slp_ping(opts.target, opts.protocol_version, None, &slp_counters)
                    .await
                    .is_ok()
                {
                    break;
                }
                sleep(Duration::from_millis(2)).await;
            }
        })
        .await;

        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        if wait_result.is_err() {
            let _ = child.kill().await;
            anyhow::bail!(
                "Cold-start run {} timed out waiting for '{}' and SLP response on {}",
                run_idx + 1,
                opts.ready_pattern,
                opts.target
            );
        }

        run_times_ms.push(elapsed_ms);

        // On the final run, let process stabilize at 0 players and capture idle RSS/Threads.
        if run_idx + 1 == runs {
            let idle_wait_secs = opts.duration_secs.unwrap_or(2);
            let target = pid
                .map(ProcessTarget::Pid)
                .unwrap_or_else(|| opts.proxy_target.clone());
            let monitor = OsMonitor::start(target.clone(), None);
            if idle_wait_secs > 0 {
                sleep(Duration::from_secs(idle_wait_secs)).await;
            }
            let (_, settled_rss_kb, settled_threads) = sample_process_snapshot(&target);
            last_os = monitor.stop();
            if settled_rss_kb > 0 {
                last_os.idle_rss_kb = settled_rss_kb;
                last_os.idle_rss_mb = settled_rss_kb as f64 / 1024.0;
            }
            if settled_threads.is_some() {
                last_os.thread_count = settled_threads;
            }
        }

        let _ = child.kill().await;
        let _ = child.wait().await;
        sleep(Duration::from_millis(300)).await;
    }

    let mut sorted = run_times_ms.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let median_ms = sorted[sorted.len() / 2];
    let latencies_us: Vec<u64> = run_times_ms
        .iter()
        .map(|ms| (*ms * 1000.0) as u64)
        .collect();

    Ok(ScenarioReport {
        scenario: opts.scenario.as_str().to_string(),
        proxy_label: opts.proxy_label.clone(),
        target: opts.target.to_string(),
        protocol_version: opts.protocol_version,
        timestamp_unix_secs: ScenarioReport::now_unix_secs(),
        duration_secs: run_times_ms.iter().sum::<f64>() / 1000.0,
        startup_ms: Some(median_ms),
        startup_runs_ms: Some(run_times_ms),
        attempted: runs as u64,
        successful: runs as u64,
        failed: 0,
        success_rate_pct: 100.0,
        throughput_per_sec: if median_ms > 0.0 {
            1000.0 / median_ms
        } else {
            0.0
        },
        latency: LatencySummary::from_micros(&latencies_us),
        os: last_os,
        ..Default::default()
    })
}

async fn run_slp_flood(opts: &ScenarioOptions) -> Result<ScenarioReport> {
    let workers = opts.bots.unwrap_or(200);
    let duration_secs = opts.duration_secs.unwrap_or(15);

    let (_, idle_rss_kb, _) = sample_process_snapshot(&opts.proxy_target);
    let monitor = OsMonitor::start(opts.proxy_target.clone(), Some(idle_rss_kb));

    let counters = Arc::new(ClientTrafficCounters::default());
    let attempted = Arc::new(AtomicU64::new(0));
    let successful = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicU64::new(0));
    let rtts = Arc::new(Mutex::new(Vec::<u64>::with_capacity(65_536)));

    let start = Instant::now();
    let deadline = start + Duration::from_secs(duration_secs);
    let barrier = Arc::new(Barrier::new(workers));
    let mut handles = Vec::with_capacity(workers);

    for worker_id in 0..workers {
        let target = opts.target;
        let proto = opts.protocol_version;
        let c = counters.clone();
        let att = attempted.clone();
        let succ = successful.clone();
        let fail = failed.clone();
        let rtts_c = rtts.clone();
        let b = barrier.clone();
        let local_ip = loopback_worker_ip(target, 1, worker_id);

        handles.push(tokio::spawn(async move {
            b.wait().await;
            let mut local_rtts = Vec::with_capacity(512);
            while Instant::now() < deadline {
                att.fetch_add(1, Ordering::Relaxed);
                match perform_slp_ping(target, proto, local_ip, &c).await {
                    Ok(rtt_us) => {
                        succ.fetch_add(1, Ordering::Relaxed);
                        local_rtts.push(rtt_us);
                    }
                    Err(_) => {
                        fail.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            if let Ok(mut guard) = rtts_c.lock() {
                guard.extend_from_slice(&local_rtts);
            }
        }));
    }

    for h in handles {
        let _ = h.await;
    }

    let elapsed = start.elapsed().as_secs_f64().max(0.001);
    let os = monitor.stop();

    let att = attempted.load(Ordering::Relaxed);
    let succ = successful.load(Ordering::Relaxed);
    let fail = failed.load(Ordering::Relaxed);
    let pkts_total = counters.packets_sent.load(Ordering::Relaxed)
        + counters.packets_recv.load(Ordering::Relaxed);
    let bytes_total =
        counters.bytes_sent.load(Ordering::Relaxed) + counters.bytes_recv.load(Ordering::Relaxed);
    let wire_total = counters.wire_bytes_sent.load(Ordering::Relaxed)
        + counters.wire_bytes_recv.load(Ordering::Relaxed);
    let rtt_vec = rtts.lock().map(|g| g.clone()).unwrap_or_default();

    Ok(ScenarioReport {
        scenario: opts.scenario.as_str().to_string(),
        proxy_label: opts.proxy_label.clone(),
        target: opts.target.to_string(),
        protocol_version: opts.protocol_version,
        timestamp_unix_secs: ScenarioReport::now_unix_secs(),
        duration_secs: elapsed,
        attempted: att,
        successful: succ,
        failed: fail,
        success_rate_pct: if att > 0 {
            (succ as f64 / att as f64) * 100.0
        } else {
            0.0
        },
        throughput_per_sec: succ as f64 / elapsed,
        packets_total: pkts_total,
        packets_per_sec: pkts_total as f64 / elapsed,
        bytes_total,
        mib_per_sec: (bytes_total as f64 / (1024.0 * 1024.0)) / elapsed,
        wire_bytes_total: wire_total,
        wire_mib_per_sec: (wire_total as f64 / (1024.0 * 1024.0)) / elapsed,
        latency: LatencySummary::from_micros(&rtt_vec),
        os,
        ..Default::default()
    })
}
