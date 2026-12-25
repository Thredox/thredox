use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LatencySummary {
    pub count: usize,
    pub min_us: u64,
    pub mean_us: f64,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub p999_us: u64,
    pub max_us: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub p999_ms: f64,
    pub max_ms: f64,
}

impl LatencySummary {
    pub fn from_micros(samples: &[u64]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let len = sorted.len();
        let sum: u128 = sorted.iter().map(|&v| u128::from(v)).sum();
        let mean_us = sum as f64 / len as f64;
        let min_us = sorted[0];
        let max_us = sorted[len - 1];
        let p50_us = percentile_sorted(&sorted, 50.0);
        let p95_us = percentile_sorted(&sorted, 95.0);
        let p99_us = percentile_sorted(&sorted, 99.0);
        let p999_us = percentile_sorted(&sorted, 99.9);

        Self {
            count: len,
            min_us,
            mean_us,
            p50_us,
            p95_us,
            p99_us,
            p999_us,
            max_us,
            p50_ms: p50_us as f64 / 1000.0,
            p95_ms: p95_us as f64 / 1000.0,
            p99_ms: p99_us as f64 / 1000.0,
            p999_ms: p999_us as f64 / 1000.0,
            max_ms: max_us as f64 / 1000.0,
        }
    }
}

fn percentile_sorted(sorted: &[u64], pct: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let clamped = pct.clamp(0.0, 100.0);
    let rank = ((clamped / 100.0) * (sorted.len() as f64 - 1.0)).ceil() as usize;
    let idx = rank.min(sorted.len() - 1);
    sorted[idx]
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OsMetricsSummary {
    pub pid: Option<u32>,
    pub process_name: String,
    pub samples: usize,
    pub idle_rss_kb: u64,
    pub idle_rss_mb: f64,
    pub peak_rss_kb: u64,
    pub peak_rss_mb: f64,
    pub avg_rss_mb: f64,
    pub avg_cpu_pct: f64,
    pub peak_cpu_pct: f64,
    pub avg_cpu_system_pct: f64,
    pub peak_cpu_system_pct: f64,
    pub logical_cpus: usize,
    pub thread_count: Option<usize>,
}

#[derive(Debug, Clone)]
pub enum ProcessTarget {
    Pid(u32),
    Name(String),
}

pub struct OsMonitor {
    stop_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<OsMetricsSummary>>,
}

impl OsMonitor {
    pub fn start(target: ProcessTarget, idle_rss_kb_hint: Option<u64>) -> Self {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_flag.clone();

        let handle =
            std::thread::spawn(move || run_os_monitor_loop(target, idle_rss_kb_hint, stop_clone));

        Self {
            stop_flag,
            handle: Some(handle),
        }
    }

    pub fn stop(mut self) -> OsMetricsSummary {
        self.stop_flag.store(true, Ordering::Release);
        match self.handle.take() {
            Some(h) => h.join().unwrap_or_default(),
            None => OsMetricsSummary::default(),
        }
    }
}

fn find_target_process<'a>(
    sys: &'a System,
    target: &ProcessTarget,
) -> Option<&'a sysinfo::Process> {
    match target {
        ProcessTarget::Pid(pid) => sys.process(Pid::from_u32(*pid)),
        ProcessTarget::Name(name) => {
            let needle = name.to_ascii_lowercase();
            sys.processes().values().find(|p| {
                let pname = p.name().to_string_lossy().to_ascii_lowercase();
                pname.contains(&needle)
            })
        }
    }
}

fn refresh_target(sys: &mut System, target: &ProcessTarget) {
    let kind = ProcessRefreshKind::nothing().with_memory().with_cpu();
    match target {
        ProcessTarget::Pid(pid) => {
            let pids = [Pid::from_u32(*pid)];
            sys.refresh_processes_specifics(ProcessesToUpdate::Some(&pids), true, kind);
        }
        ProcessTarget::Name(_) => {
            sys.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        }
    }
}

fn run_os_monitor_loop(
    target: ProcessTarget,
    idle_rss_kb_hint: Option<u64>,
    stop_flag: Arc<AtomicBool>,
) -> OsMetricsSummary {
    // sysinfo can fail to start on a platform it does not fully support.
    let Ok(mut sys) = System::new() else {
        return OsMetricsSummary {
            logical_cpus: 1,
            ..Default::default()
        };
    };
    sys.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
    let logical_cpus = sys.cpus().len().max(1);

    // Prime initial sample for accurate CPU delta
    refresh_target(&mut sys, &target);
    let mut detected_pid = find_target_process(&sys, &target).map(|p| p.pid().as_u32());
    let proc_label = match &target {
        ProcessTarget::Pid(pid) => format!("pid:{pid}"),
        ProcessTarget::Name(n) => n.clone(),
    };

    let mut idle_rss_kb = idle_rss_kb_hint.unwrap_or(0);
    if idle_rss_kb == 0 {
        if let Some(p) = find_target_process(&sys, &target) {
            idle_rss_kb = p.memory() / 1024;
        }
    }

    let mut peak_rss_kb = idle_rss_kb;
    let mut rss_sum_kb: u128 = 0;
    let mut rss_samples: usize = 0;
    let mut cpu_sum: f64 = 0.0;
    let mut cpu_samples: usize = 0;
    let mut peak_cpu_pct: f64 = 0.0;
    let mut last_thread_count: Option<usize> = None;

    while !stop_flag.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(250));
        refresh_target(&mut sys, &target);

        if let Some(p) = find_target_process(&sys, &target) {
            if detected_pid.is_none() {
                detected_pid = Some(p.pid().as_u32());
            }
            let rss_kb = p.memory() / 1024;
            if idle_rss_kb == 0 && rss_kb > 0 {
                idle_rss_kb = rss_kb;
            }
            if rss_kb > peak_rss_kb {
                peak_rss_kb = rss_kb;
            }
            rss_sum_kb = rss_sum_kb.saturating_add(u128::from(rss_kb));
            rss_samples += 1;

            let cpu = f64::from(p.cpu_usage());
            if cpu.is_finite() {
                cpu_sum += cpu;
                cpu_samples += 1;
                if cpu > peak_cpu_pct {
                    peak_cpu_pct = cpu;
                }
            }

            if let Some(tasks) = p.tasks() {
                last_thread_count = Some(tasks.len());
            }
        }
    }

    if last_thread_count.is_none() {
        if let Some(pid) = detected_pid {
            last_thread_count = query_os_thread_count(pid);
        }
    }

    let avg_rss_kb = if rss_samples > 0 {
        (rss_sum_kb as f64) / (rss_samples as f64)
    } else {
        idle_rss_kb as f64
    };
    let avg_cpu_pct = if cpu_samples > 0 {
        cpu_sum / (cpu_samples as f64)
    } else {
        0.0
    };

    OsMetricsSummary {
        pid: detected_pid,
        process_name: proc_label,
        samples: rss_samples,
        idle_rss_kb,
        idle_rss_mb: idle_rss_kb as f64 / 1024.0,
        peak_rss_kb,
        peak_rss_mb: peak_rss_kb as f64 / 1024.0,
        avg_rss_mb: avg_rss_kb / 1024.0,
        avg_cpu_pct,
        peak_cpu_pct,
        avg_cpu_system_pct: avg_cpu_pct / logical_cpus as f64,
        peak_cpu_system_pct: peak_cpu_pct / logical_cpus as f64,
        logical_cpus,
        thread_count: last_thread_count,
    }
}

pub fn sample_process_snapshot(target: &ProcessTarget) -> (Option<u32>, u64, Option<usize>) {
    let Ok(mut sys) = System::new() else {
        return (None, 0, None);
    };
    refresh_target(&mut sys, target);
    if let Some(p) = find_target_process(&sys, target) {
        let pid = p.pid().as_u32();
        let rss_kb = p.memory() / 1024;
        let threads = p
            .tasks()
            .map(|t| t.len())
            .or_else(|| query_os_thread_count(pid));
        (Some(pid), rss_kb, threads)
    } else {
        (None, 0, None)
    }
}

#[cfg(target_os = "windows")]
fn query_os_thread_count(pid: u32) -> Option<usize> {
    let cmd = format!("(Get-Process -Id {pid} -ErrorAction SilentlyContinue).Threads.Count");
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", &cmd])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.trim().parse::<usize>().ok()
}

#[cfg(not(target_os = "windows"))]
fn query_os_thread_count(_pid: u32) -> Option<usize> {
    None
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MockBackendStats {
    pub total_accepted: u64,
    pub bot_connections_leaked: u64,
    pub legit_connections: u64,
    pub play_load_connections: u64,
    pub forwarding_verified: u64,
    pub forwarding_failed: u64,
    pub packets_in: u64,
    pub packets_out: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub keepalive_rtts_us: Vec<u64>,
    pub legit_keepalive_rtts_us: Vec<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScenarioReport {
    pub scenario: String,
    pub proxy_label: String,
    pub target: String,
    pub protocol_version: i32,
    pub timestamp_unix_secs: u64,
    pub duration_secs: f64,
    pub startup_ms: Option<f64>,
    pub startup_runs_ms: Option<Vec<f64>>,
    pub attempted: u64,
    pub successful: u64,
    pub failed: u64,
    pub success_rate_pct: f64,
    pub throughput_per_sec: f64,
    pub packets_total: u64,
    pub packets_per_sec: f64,
    pub bytes_total: u64,
    pub mib_per_sec: f64,
    pub wire_bytes_total: u64,
    pub wire_mib_per_sec: f64,
    pub latency: LatencySummary,
    pub keepalive_rtt: Option<LatencySummary>,
    pub os: OsMetricsSummary,
    pub kb_per_player_gross: Option<f64>,
    pub kb_per_player_net: Option<f64>,
    pub legit_players_total: Option<u64>,
    pub legit_players_survived: Option<u64>,
    pub legit_survival_rate_pct: Option<f64>,
    pub forwarding_verified: Option<u64>,
    pub forwarding_failed: Option<u64>,
}

impl ScenarioReport {
    pub fn now_unix_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    pub fn print_human(&self) {
        println!("\n============================================================");
        println!(
            "  BENCHMARK RESULT: {} [{}]",
            self.scenario, self.proxy_label
        );
        println!("============================================================");
        println!("Duration:             {:.2} s", self.duration_secs);
        if let Some(ms) = self.startup_ms {
            println!("Cold Start (median):  {:.2} ms", ms);
            if let Some(ref runs) = self.startup_runs_ms {
                println!("Cold Start Runs (ms): {:?}", runs);
            }
        }
        println!(
            "Operations:           {} attempted | {} ok | {} failed ({:.2}%)",
            self.attempted, self.successful, self.failed, self.success_rate_pct
        );
        println!(
            "Throughput:           {:.1} ops/s | {:.0} pkts/s | {:.2} MiB/s payload ({:.2} MiB/s wire)",
            self.throughput_per_sec, self.packets_per_sec, self.mib_per_sec, self.wire_mib_per_sec
        );
        if self.latency.count > 0 {
            println!(
                "Primary Latency (ms): p50={:.3} | p95={:.3} | p99={:.3} | p99.9={:.3} | max={:.3} (n={})",
                self.latency.p50_ms,
                self.latency.p95_ms,
                self.latency.p99_ms,
                self.latency.p999_ms,
                self.latency.max_ms,
                self.latency.count
            );
        }
        if let Some(ref ka) = self.keepalive_rtt {
            if ka.count > 0 {
                println!(
                    "KeepAlive RTT (ms):   p50={:.3} | p95={:.3} | p99={:.3} | p99.9={:.3} | max={:.3} (n={})",
                    ka.p50_ms, ka.p95_ms, ka.p99_ms, ka.p999_ms, ka.max_ms, ka.count
                );
            }
        }
        println!(
            "Process OS Metrics:   Idle RSS={:.2} MB | Peak RSS={:.2} MB | Avg CPU={:.1}% (sys {:.1}%) | Peak CPU={:.1}% (sys {:.1}%) | Threads={:?}",
            self.os.idle_rss_mb,
            self.os.peak_rss_mb,
            self.os.avg_cpu_pct,
            self.os.avg_cpu_system_pct,
            self.os.peak_cpu_pct,
            self.os.peak_cpu_system_pct,
            self.os.thread_count
        );
        if let (Some(gross), Some(net)) = (self.kb_per_player_gross, self.kb_per_player_net) {
            println!(
                "Memory / Player:      {:.2} KB/player gross | {:.2} KB/player net (delta above idle)",
                gross, net
            );
        }
        if let Some(surv) = self.legit_survival_rate_pct {
            println!(
                "Legit Survival:       {}/{} ({:.2}%)",
                self.legit_players_survived.unwrap_or(0),
                self.legit_players_total.unwrap_or(0),
                surv
            );
        }
        if let (Some(v), Some(f)) = (self.forwarding_verified, self.forwarding_failed) {
            println!("Modern Forwarding:    verified={} | failed={}", v, f);
        }
        println!("============================================================\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_latency_percentiles_exact() {
        let samples: Vec<u64> = (1..=1000).collect();
        let summary = LatencySummary::from_micros(&samples);
        assert_eq!(summary.count, 1000);
        assert_eq!(summary.min_us, 1);
        assert_eq!(summary.max_us, 1000);
        assert_eq!(summary.p50_us, 501);
        assert_eq!(summary.p95_us, 951);
        assert_eq!(summary.p99_us, 991);
        assert_eq!(summary.p999_us, 1000);
        assert!((summary.mean_us - 500.5).abs() < 0.01);
    }

    #[test]
    fn test_latency_empty() {
        let summary = LatencySummary::from_micros(&[]);
        assert_eq!(summary.count, 0);
        assert_eq!(summary.p99_us, 0);
    }
}
