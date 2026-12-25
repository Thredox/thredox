use super::{try_fetch_mock, try_reset_mock, ScenarioOptions};
use crate::client::{
    connect_to_play, loopback_worker_ip, perform_slp_ping, run_active_play_traffic,
    run_idle_play_session, ClientTrafficCounters,
};
use crate::metrics::{sample_process_snapshot, LatencySummary, OsMonitor, ScenarioReport};
use anyhow::Result;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Barrier, Notify};
use tokio::time::{interval, sleep};

pub(super) async fn run_connection_storm(opts: &ScenarioOptions) -> Result<ScenarioReport> {
    let bots = opts.bots.unwrap_or(1000);
    let hold_secs = opts.duration_secs.unwrap_or(5);

    try_reset_mock(opts.mock_control_addr).await;
    let (_, idle_rss_kb, _) = sample_process_snapshot(&opts.proxy_target);
    let monitor = OsMonitor::start(opts.proxy_target.clone(), Some(idle_rss_kb));

    let counters = Arc::new(ClientTrafficCounters::default());
    let attempted = Arc::new(AtomicU64::new(0));
    let successful = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicU64::new(0));
    let connect_rtts = Arc::new(Mutex::new(Vec::<u64>::with_capacity(bots)));
    let stop_flag = Arc::new(AtomicBool::new(false));
    let barrier = Arc::new(Barrier::new(bots));

    let storm_start = Instant::now();
    let mut handles = Vec::with_capacity(bots);
    let active_joined = Arc::new(AtomicU64::new(0));
    let rate_interval_us = opts
        .rate
        .filter(|&r| r > 0)
        .map(|r| (1_000_000u64 / u64::from(r)).max(1));

    for id in 0..bots {
        if let Some(us) = rate_interval_us {
            sleep(Duration::from_micros(us)).await;
        }
        let target = opts.target;
        let proto = opts.protocol_version;
        let c = counters.clone();
        let att = attempted.clone();
        let succ = successful.clone();
        let fail = failed.clone();
        let rtts = connect_rtts.clone();
        let stop = stop_flag.clone();
        let b = barrier.clone();
        let joined = active_joined.clone();
        let local_ip = loopback_worker_ip(target, 3, id);

        handles.push(tokio::spawn(async move {
            if rate_interval_us.is_none() {
                b.wait().await;
            }
            att.fetch_add(1, Ordering::Relaxed);
            let username = format!("Storm_{id}");
            match connect_to_play(target, proto, &username, local_ip, &c).await {
                Ok((framed, lat_us)) => {
                    succ.fetch_add(1, Ordering::Relaxed);
                    joined.fetch_add(1, Ordering::Relaxed);
                    if let Ok(mut g) = rtts.lock() {
                        g.push(lat_us);
                    }
                    let _ = run_idle_play_session(framed, stop, c).await;
                }
                Err(_) => {
                    fail.fetch_add(1, Ordering::Relaxed);
                }
            }
        }));
    }

    let join_wait_secs = ((bots as u64) / 40).max(25);
    let join_wait_deadline = Instant::now() + Duration::from_secs(join_wait_secs);
    while Instant::now() < join_wait_deadline {
        let done = successful.load(Ordering::Relaxed) + failed.load(Ordering::Relaxed);
        if done >= bots as u64 {
            break;
        }
        sleep(Duration::from_millis(25)).await;
    }
    let storm_elapsed = storm_start.elapsed().as_secs_f64().max(0.001);

    // Hold joined players steady so OsMonitor captures settled Peak RSS.
    sleep(Duration::from_secs(hold_secs)).await;
    stop_flag.store(true, Ordering::Release);
    for h in handles {
        let _ = h.await;
    }

    let os = monitor.stop();
    let mock_stats = try_fetch_mock(opts.mock_control_addr).await;

    let att = attempted.load(Ordering::Relaxed);
    let succ = successful.load(Ordering::Relaxed);
    let fail = failed.load(Ordering::Relaxed);
    let pkts_total = counters.packets_sent.load(Ordering::Relaxed)
        + counters.packets_recv.load(Ordering::Relaxed);
    let bytes_total =
        counters.bytes_sent.load(Ordering::Relaxed) + counters.bytes_recv.load(Ordering::Relaxed);
    let wire_total = counters.wire_bytes_sent.load(Ordering::Relaxed)
        + counters.wire_bytes_recv.load(Ordering::Relaxed);
    let lat_vec = connect_rtts.lock().map(|g| g.clone()).unwrap_or_default();

    let (kb_gross, kb_net) = if succ > 0 && os.peak_rss_kb > 0 {
        let gross = os.peak_rss_kb as f64 / succ as f64;
        let net = os.peak_rss_kb.saturating_sub(idle_rss_kb) as f64 / succ as f64;
        (Some(gross), Some(net))
    } else {
        (None, None)
    };

    Ok(ScenarioReport {
        scenario: format!("{}-{}", opts.scenario.as_str(), bots),
        proxy_label: opts.proxy_label.clone(),
        target: opts.target.to_string(),
        protocol_version: opts.protocol_version,
        timestamp_unix_secs: ScenarioReport::now_unix_secs(),
        duration_secs: storm_elapsed,
        attempted: att,
        successful: succ,
        failed: fail,
        success_rate_pct: if att > 0 {
            (succ as f64 / att as f64) * 100.0
        } else {
            0.0
        },
        throughput_per_sec: succ as f64 / storm_elapsed,
        packets_total: pkts_total,
        packets_per_sec: pkts_total as f64 / storm_elapsed,
        bytes_total,
        mib_per_sec: (bytes_total as f64 / (1024.0 * 1024.0)) / storm_elapsed,
        wire_bytes_total: wire_total,
        wire_mib_per_sec: (wire_total as f64 / (1024.0 * 1024.0)) / storm_elapsed,
        latency: LatencySummary::from_micros(&lat_vec),
        os,
        kb_per_player_gross: kb_gross,
        kb_per_player_net: kb_net,
        forwarding_verified: mock_stats.as_ref().map(|s| s.forwarding_verified),
        forwarding_failed: mock_stats.as_ref().map(|s| s.forwarding_failed),
        ..Default::default()
    })
}

pub(super) async fn run_play_throughput(opts: &ScenarioOptions) -> Result<ScenarioReport> {
    let bots = opts.bots.unwrap_or(250);
    let duration_secs = opts.duration_secs.unwrap_or(20);

    let (_, idle_rss_kb, _) = sample_process_snapshot(&opts.proxy_target);
    let counters = Arc::new(ClientTrafficCounters::default());
    let start_notify = Arc::new(Notify::new());
    let started_flag = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::new(AtomicBool::new(false));
    let joined_count = Arc::new(AtomicU64::new(0));
    let failed_count = Arc::new(AtomicU64::new(0));
    let survived_count = Arc::new(AtomicU64::new(0));

    let mut handles = Vec::with_capacity(bots);
    let mut spawn_tick = interval(Duration::from_millis(5));
    for id in 0..bots {
        spawn_tick.tick().await;
        let target = opts.target;
        let proto = opts.protocol_version;
        let c = counters.clone();
        let sn = start_notify.clone();
        let sf = started_flag.clone();
        let stop = stop_flag.clone();
        let joined = joined_count.clone();
        let fail = failed_count.clone();
        let surv = survived_count.clone();
        let local_ip = loopback_worker_ip(target, 4, id);

        handles.push(tokio::spawn(async move {
            let username = format!("PlayLoad_{id}");
            match connect_to_play(target, proto, &username, local_ip, &c).await {
                Ok((framed, _)) => {
                    joined.fetch_add(1, Ordering::Relaxed);
                    if run_active_play_traffic(framed, id, sn, sf, stop, c).await {
                        surv.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Err(_) => {
                    fail.fetch_add(1, Ordering::Relaxed);
                }
            }
        }));
    }

    let wait_deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < wait_deadline {
        let done = joined_count.load(Ordering::Relaxed) + failed_count.load(Ordering::Relaxed);
        if done >= bots as u64 {
            break;
        }
        sleep(Duration::from_millis(25)).await;
    }

    try_reset_mock(opts.mock_control_addr).await;
    counters.reset();

    let monitor = OsMonitor::start(opts.proxy_target.clone(), Some(idle_rss_kb));
    let bench_start = Instant::now();
    started_flag.store(true, Ordering::Release);
    start_notify.notify_waiters();

    sleep(Duration::from_secs(duration_secs)).await;
    stop_flag.store(true, Ordering::Release);
    let elapsed = bench_start.elapsed().as_secs_f64().max(0.001);

    for h in handles {
        let _ = h.await;
    }

    let os = monitor.stop();
    let mock_stats = try_fetch_mock(opts.mock_control_addr).await;

    let joined = joined_count.load(Ordering::Relaxed);
    let survived = survived_count.load(Ordering::Relaxed);
    let fail = failed_count.load(Ordering::Relaxed) + joined.saturating_sub(survived);

    let pkts_total = counters.packets_sent.load(Ordering::Relaxed)
        + counters.packets_recv.load(Ordering::Relaxed);
    let bytes_total =
        counters.bytes_sent.load(Ordering::Relaxed) + counters.bytes_recv.load(Ordering::Relaxed);
    let wire_total = counters.wire_bytes_sent.load(Ordering::Relaxed)
        + counters.wire_bytes_recv.load(Ordering::Relaxed);

    let ka_summary = mock_stats
        .as_ref()
        .map(|s| LatencySummary::from_micros(&s.keepalive_rtts_us))
        .unwrap_or_default();

    Ok(ScenarioReport {
        scenario: opts.scenario.as_str().to_string(),
        proxy_label: opts.proxy_label.clone(),
        target: opts.target.to_string(),
        protocol_version: opts.protocol_version,
        timestamp_unix_secs: ScenarioReport::now_unix_secs(),
        duration_secs: elapsed,
        attempted: bots as u64,
        successful: survived,
        failed: fail,
        success_rate_pct: if bots > 0 {
            (survived as f64 / bots as f64) * 100.0
        } else {
            0.0
        },
        throughput_per_sec: pkts_total as f64 / elapsed,
        packets_total: pkts_total,
        packets_per_sec: pkts_total as f64 / elapsed,
        bytes_total,
        mib_per_sec: (bytes_total as f64 / (1024.0 * 1024.0)) / elapsed,
        wire_bytes_total: wire_total,
        wire_mib_per_sec: (wire_total as f64 / (1024.0 * 1024.0)) / elapsed,
        latency: ka_summary.clone(),
        keepalive_rtt: Some(ka_summary),
        os,
        forwarding_verified: mock_stats.as_ref().map(|s| s.forwarding_verified),
        forwarding_failed: mock_stats.as_ref().map(|s| s.forwarding_failed),
        ..Default::default()
    })
}

pub(super) async fn run_warmup(opts: &ScenarioOptions) -> Result<ScenarioReport> {
    let duration_secs = opts.duration_secs.unwrap_or(10);
    let kind = opts.warmup_kind.to_ascii_lowercase();
    let start = Instant::now();
    let deadline = start + Duration::from_secs(duration_secs);
    let counters = Arc::new(ClientTrafficCounters::default());
    let stop_flag = Arc::new(AtomicBool::new(false));
    let mut ops = 0u64;

    if kind == "slp" {
        let workers = opts.bots.unwrap_or(16);
        let mut handles = Vec::with_capacity(workers);
        for w in 0..workers {
            let target = opts.target;
            let proto = opts.protocol_version;
            let c = counters.clone();
            let ip = loopback_worker_ip(target, 5, w);
            handles.push(tokio::spawn(async move {
                let mut count = 0u64;
                while Instant::now() < deadline {
                    if perform_slp_ping(target, proto, ip, &c).await.is_ok() {
                        count += 1;
                    }
                    sleep(Duration::from_millis(2)).await;
                }
                count
            }));
        }
        for h in handles {
            ops += h.await.unwrap_or(0);
        }
    } else if kind == "login" {
        let workers = opts.bots.unwrap_or(16);
        let mut handles = Vec::with_capacity(workers);
        for w in 0..workers {
            let target = opts.target;
            let proto = opts.protocol_version;
            let c = counters.clone();
            let ip = loopback_worker_ip(target, 6, w);
            handles.push(tokio::spawn(async move {
                let mut count = 0u64;
                let mut seq = 0u64;
                while Instant::now() < deadline {
                    seq += 1;
                    let name = format!("Warm_{w}_{seq}");
                    if let Ok((framed, _)) = connect_to_play(target, proto, &name, ip, &c).await {
                        count += 1;
                        sleep(Duration::from_millis(20)).await;
                        drop(framed);
                    }
                    sleep(Duration::from_millis(180)).await;
                }
                count
            }));
        }
        for h in handles {
            ops += h.await.unwrap_or(0);
        }
    } else {
        let workers = opts.bots.unwrap_or(64);
        let sn = Arc::new(Notify::new());
        let sf = Arc::new(AtomicBool::new(true));
        let mut handles = Vec::with_capacity(workers);
        for w in 0..workers {
            let target = opts.target;
            let proto = opts.protocol_version;
            let c = counters.clone();
            let sn_c = sn.clone();
            let sf_c = sf.clone();
            let stop_c = stop_flag.clone();
            let ip = loopback_worker_ip(target, 7, w);
            handles.push(tokio::spawn(async move {
                let name = format!("PlayLoad_Warm_{w}");
                if let Ok((framed, _)) = connect_to_play(target, proto, &name, ip, &c).await {
                    let _ = run_active_play_traffic(framed, w, sn_c, sf_c, stop_c, c).await;
                    1u64
                } else {
                    0u64
                }
            }));
        }
        sleep(Duration::from_secs(duration_secs)).await;
        stop_flag.store(true, Ordering::Release);
        for h in handles {
            ops += h.await.unwrap_or(0);
        }
    }

    sleep(Duration::from_millis(500)).await;
    try_reset_mock(opts.mock_control_addr).await;

    let elapsed = start.elapsed().as_secs_f64().max(0.001);
    Ok(ScenarioReport {
        scenario: format!("warmup-{}", kind),
        proxy_label: opts.proxy_label.clone(),
        target: opts.target.to_string(),
        protocol_version: opts.protocol_version,
        timestamp_unix_secs: ScenarioReport::now_unix_secs(),
        duration_secs: elapsed,
        attempted: ops,
        successful: ops,
        success_rate_pct: 100.0,
        throughput_per_sec: ops as f64 / elapsed,
        ..Default::default()
    })
}
