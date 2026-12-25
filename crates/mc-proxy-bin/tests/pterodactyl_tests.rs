use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct ChildGuard {
    child: Option<Child>,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

fn extract_egg_done_marker(egg: &serde_json::Value) -> String {
    let startup_raw = egg["config"]["startup"]
        .as_str()
        .expect("PTDL_v2 config.startup must be a JSON string");
    let startup_json: serde_json::Value =
        serde_json::from_str(startup_raw).expect("config.startup must parse as valid JSON");
    startup_json["done"]
        .as_str()
        .expect("config.startup.done string")
        .to_string()
}

#[test]
fn test_pterodactyl_egg_json_schema_and_startup_line_match() {
    let egg_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("pterodactyl")
        .join("egg-thredox.json");
    let raw = std::fs::read_to_string(&egg_path).expect("read pterodactyl/egg-thredox.json");
    let egg: serde_json::Value =
        serde_json::from_str(&raw).expect("parse egg-thredox.json as valid JSON");

    assert_eq!(egg["meta"]["version"].as_str(), Some("PTDL_v2"));
    assert_eq!(egg["config"]["stop"].as_str(), Some("stop"));
    assert!(
        egg["author"].as_str().is_some_and(|a| a.contains('@')),
        "PTDL_v2 author must be a valid email address"
    );
    for cfg_key in ["files", "startup", "logs"] {
        let s = egg["config"][cfg_key]
            .as_str()
            .unwrap_or_else(|| panic!("PTDL_v2 config.{cfg_key} must be a JSON string"));
        let _: serde_json::Value = serde_json::from_str(s)
            .unwrap_or_else(|e| panic!("PTDL_v2 config.{cfg_key} invalid JSON: {e}"));
    }

    let install_script = egg["scripts"]["installation"]["script"]
        .as_str()
        .expect("installation script string");
    assert!(
        !install_script.trim().is_empty(),
        "scripts.installation.script cannot be empty"
    );
    assert!(install_script.contains("--init-only"));
    assert!(install_script.contains("DOWNLOAD_URL"));

    let done_marker = extract_egg_done_marker(&egg);
    assert!(!done_marker.trim().is_empty());

    // Verify thredox's actual startup line format matches Egg config.startup.done
    let sample_startup_line = format!(
        "INFO thredox: Done ({}ms)! Listening on {}",
        14, "0.0.0.0:25565"
    );
    assert!(
        sample_startup_line.contains(&done_marker),
        "startup line '{}' must match Egg config.startup.done '{}'",
        sample_startup_line,
        done_marker
    );

    let vars = egg["variables"]
        .as_array()
        .expect("variables must be an array");
    let required_env_vars = [
        "THREDOX_VERSION",
        "DOWNLOAD_URL",
        "GITHUB_REPO",
        "THREDOX_ONLINE_MODE",
        "THREDOX_FORWARDING_MODE",
        "THREDOX_FORWARDING_SECRET",
        "THREDOX_HAPROXY_PROTOCOL",
        "THREDOX_CONFIG_SWITCH_MODE",
        "THREDOX_METRICS_ENABLED",
        "THREDOX_METRICS_PORT",
        "THREDOX_LOG_LEVEL",
        "THREDOX_LOG_FORMAT",
        "THREDOX_MOTD",
        "THREDOX_MAX_PLAYERS",
    ];
    for req in required_env_vars {
        let var = vars
            .iter()
            .find(|v| v["env_variable"].as_str() == Some(req))
            .unwrap_or_else(|| panic!("Missing required Egg variable '{}'", req));
        assert!(
            !var["name"].as_str().unwrap_or("").is_empty(),
            "Egg variable '{}' missing name",
            req
        );
        assert!(
            !var["rules"].as_str().unwrap_or("").is_empty(),
            "Egg variable '{}' missing rules",
            req
        );
        assert_eq!(var["field_type"].as_str(), Some("text"));
    }
}

#[test]
fn test_pterodactyl_wings_simulated_lifecycle() {
    let egg_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("pterodactyl")
        .join("egg-thredox.json");
    let egg: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&egg_path).expect("read egg"))
            .expect("parse egg");
    let done_marker = extract_egg_done_marker(&egg);

    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let bin_path = env!("CARGO_BIN_EXE_thredox");

    // 0. Verify `--init-only` generates proxy.toml, forwarding.secret, plugins/, logs/, and 34 lang/*.toml files
    let init_status = Command::new(bin_path)
        .args(["--config", "proxy.toml", "--init-only"])
        .current_dir(temp_dir.path())
        .status()
        .expect("run thredox --init-only");
    assert!(init_status.success(), "--init-only must exit 0");
    assert!(temp_dir.path().join("proxy.toml").is_file());
    assert!(temp_dir.path().join("forwarding.secret").is_file());
    assert!(temp_dir.path().join("plugins").is_dir());
    assert!(temp_dir.path().join("logs").is_dir());
    assert!(temp_dir.path().join("lang").join("en_us.toml").is_file());
    assert!(temp_dir.path().join("lang").join("tr_tr.toml").is_file());
    let lang_count = std::fs::read_dir(temp_dir.path().join("lang"))
        .expect("read lang dir")
        .flatten()
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("toml"))
        .count();
    assert_eq!(lang_count, 34, "expected 34 extracted lang/*.toml files");
    let initial_secret =
        std::fs::read_to_string(temp_dir.path().join("forwarding.secret")).expect("read secret");
    assert!(initial_secret.trim().len() >= 24);

    let server_port = free_port();
    let metrics_port = free_port();

    let mut child = Command::new(bin_path)
        .args(["--config", "proxy.toml"])
        .current_dir(temp_dir.path())
        .env("P_SERVER_UUID", "test-wings-uuid")
        .env("SERVER_PORT", server_port.to_string())
        .env("SERVER_MEMORY", "512")
        .env("THREDOX_LOG_FORMAT", "pretty")
        .env("THREDOX_METRICS_PORT", metrics_port.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn thredox binary");

    let mut stdin = child.stdin.take().expect("take stdin");
    let stdout = child.stdout.take().expect("take stdout");
    let mut guard = ChildGuard { child: Some(child) };

    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });

    // 1. Wait for Pterodactyl Wings startup line ("Listening on")
    let mut started = false;
    let startup_deadline = Instant::now() + Duration::from_secs(10);
    let mut startup_lines = Vec::new();
    while Instant::now() < startup_deadline {
        let remaining = startup_deadline.saturating_duration_since(Instant::now());
        match line_rx.recv_timeout(remaining) {
            Ok(line) => {
                assert!(
                    !line.contains('\x1b') && !line.contains("thredox>"),
                    "Plain console output must not contain ANSI/rustyline garbage: {:?}",
                    line
                );
                let is_done =
                    line.contains(&done_marker) && line.contains(&format!(":{}", server_port));
                startup_lines.push(line);
                if is_done {
                    started = true;
                    break;
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        started,
        "Expected startup line containing '{}' and ':{}', got: {:?}",
        done_marker, server_port, startup_lines
    );

    // Verify forwarding.secret was preserved across boot and bootstrap artifacts exist
    assert!(temp_dir.path().join("proxy.toml").is_file());
    assert_eq!(
        std::fs::read_to_string(temp_dir.path().join("forwarding.secret")).expect("read secret"),
        initial_secret
    );
    assert!(temp_dir.path().join("plugins").is_dir());
    assert!(temp_dir.path().join("logs").is_dir());

    // Verify Prometheus /metrics exports container memory and process RSS gauges
    {
        use std::io::Read;
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", metrics_port))
            .expect("connect to metrics endpoint");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("set timeout");
        stream
            .write_all(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .expect("write HTTP GET /metrics");
        let mut metrics_body = String::new();
        stream
            .read_to_string(&mut metrics_body)
            .expect("read /metrics response");
        assert!(
            metrics_body.contains("thredox_process_rss_bytes"),
            "Expected thredox_process_rss_bytes in /metrics: {}",
            metrics_body
        );
        assert!(
            metrics_body.contains("thredox_container_memory_limit_bytes"),
            "Expected thredox_container_memory_limit_bytes in /metrics: {}",
            metrics_body
        );
    }

    // 2. Send `servers` command and verify clean response
    writeln!(stdin, "servers").expect("write servers");
    stdin.flush().expect("flush servers");

    let mut saw_servers = false;
    let cmd_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < cmd_deadline {
        let remaining = cmd_deadline.saturating_duration_since(Instant::now());
        match line_rx.recv_timeout(remaining) {
            Ok(line) => {
                assert!(
                    !line.contains('\x1b') && !line.contains("thredox>"),
                    "Console response must not contain ANSI/prompt garbage: {:?}",
                    line
                );
                if line.contains("Available Backend Servers") {
                    saw_servers = true;
                    break;
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        saw_servers,
        "Expected 'Available Backend Servers' on stdout"
    );

    // 3. Send `thredox heap` and verify memory response
    writeln!(stdin, "thredox heap").expect("write thredox heap");
    stdin.flush().expect("flush thredox heap");

    let mut saw_heap = false;
    let heap_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < heap_deadline {
        let remaining = heap_deadline.saturating_duration_since(Instant::now());
        match line_rx.recv_timeout(remaining) {
            Ok(line) => {
                assert!(
                    !line.contains('\x1b') && !line.contains("thredox>"),
                    "Heap response must not contain ANSI/prompt garbage: {:?}",
                    line
                );
                if line.contains("[Memory Status]") && line.contains("RSS:") {
                    saw_heap = true;
                    break;
                }
            }
            Err(_) => break,
        }
    }
    assert!(
        saw_heap,
        "Expected clean '[Memory Status] RSS: ...' on stdout"
    );

    // 4. Send `stop` and verify process exits cleanly with exit code 0
    writeln!(stdin, "stop").expect("write stop");
    stdin.flush().expect("flush stop");

    let mut child = guard.child.take().expect("take child for wait");
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    let exit_status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break status;
        }
        if Instant::now() >= wait_deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("Timed out waiting for thredox to exit after 'stop'");
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    assert!(
        exit_status.success(),
        "Expected exit code 0 on stop, got {:?}",
        exit_status
    );
}

#[test]
fn test_deploy_artifacts_valid_json_lf_line_endings_and_metrics_match() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");

    // 1. Verify LF line endings (zero CR bytes) across shell scripts, CI, and deploy configs
    let lf_files = [
        "docker/entrypoint.sh",
        "scripts/build-plugins.sh",
        "docker/Dockerfile",
        "docker/Dockerfile.pterodactyl",
        ".gitattributes",
        ".github/workflows/release.yml",
        "deploy/proxy.production.toml",
        "deploy/haproxy/haproxy.cfg",
        "deploy/systemd/thredox.service",
        "deploy/monitoring/prometheus.yml",
        "deploy/monitoring/alerts.yml",
        "deploy/monitoring/grafana-thredox-dashboard.json",
    ];
    for rel in lf_files {
        let bytes = std::fs::read(repo_root.join(rel))
            .unwrap_or_else(|e| panic!("failed reading {rel}: {e}"));
        assert!(
            !bytes.contains(&b'\r'),
            "File {rel} contains CRLF (\\r) bytes; must use LF only"
        );
    }

    // 2. Verify Dockerfiles enforce CRLF->LF protection and release workflow builds musl static targets
    let df_ptero = std::fs::read_to_string(repo_root.join("docker/Dockerfile.pterodactyl"))
        .expect("read Dockerfile.pterodactyl");
    assert!(df_ptero.contains("sed -i 's/\\r$//' /entrypoint.sh"));
    assert!(df_ptero.contains("chmod +x"));

    let release_yml = std::fs::read_to_string(repo_root.join(".github/workflows/release.yml"))
        .expect("read release.yml");
    assert!(release_yml.contains("x86_64-unknown-linux-musl"));
    assert!(release_yml.contains("aarch64-unknown-linux-musl"));
    assert!(release_yml.contains("thredox-linux-x86_64"));
    assert!(release_yml.contains("thredox-linux-aarch64"));
    assert!(release_yml.contains("SHA256SUMS.txt"));
    assert!(release_yml.contains("ldd"));

    // 3. Verify deploy/monitoring/grafana-thredox-dashboard.json is valid JSON & all metrics match real Thredox metrics
    let dash_raw =
        std::fs::read_to_string(repo_root.join("deploy/monitoring/grafana-thredox-dashboard.json"))
            .expect("read grafana dashboard");
    let dash: serde_json::Value =
        serde_json::from_str(&dash_raw).expect("parse grafana-thredox-dashboard.json");
    let panels = dash["panels"]
        .as_array()
        .expect("dashboard.panels must be an array");
    assert!(panels.len() >= 9, "expected >= 9 dashboard panels");

    let valid_thredox_metrics = [
        "active_connections",
        "connections_total",
        "rate_limited_connections_total",
        "packets_forwarded_total",
        "thredox_bytes_wire_in_total",
        "thredox_bytes_decompressed_in_total",
        "thredox_passthrough_frames_total",
        "thredox_packet_limiter_kicks_total",
        "thredox_server_switch_duration_seconds",
        "thredox_server_switch_duration_seconds_sum",
        "thredox_server_switch_duration_seconds_count",
        "thredox_process_rss_bytes",
        "thredox_container_memory_limit_bytes",
        "thredox_limbo_active_sessions",
        "backend_health_status",
    ];

    // Cross-check that every base metric actually appears in mc-proxy-core source
    let mut core_sources = String::new();
    for src_rel in [
        "crates/mc-proxy-core/src/command/admin/mod.rs",
        "crates/mc-proxy-core/src/health_check.rs",
        "crates/mc-proxy-core/src/limbo/mod.rs",
        "crates/mc-proxy-core/src/server.rs",
        "crates/mc-proxy-core/src/registry.rs",
        "crates/mc-proxy-core/src/session/switch/mod.rs",
        "crates/mc-proxy-core/src/session/limiter.rs",
        "crates/mc-proxy-core/src/session/play_phase/serverbound/mod.rs",
        "crates/mc-proxy-core/src/session/play_phase/clientbound/mod.rs",
    ] {
        core_sources.push_str(
            &std::fs::read_to_string(repo_root.join(src_rel))
                .unwrap_or_else(|e| panic!("read {src_rel}: {e}")),
        );
    }

    let mut matched_metrics = std::collections::HashSet::new();
    for panel in panels {
        let targets = panel["targets"].as_array().expect("panel targets array");
        assert!(!targets.is_empty(), "panel must have at least one target");
        for target in targets {
            let expr = target["expr"].as_str().expect("target expr string");
            let mut found_in_expr = false;
            for metric in valid_thredox_metrics {
                if expr.contains(metric) {
                    found_in_expr = true;
                    matched_metrics.insert(metric);
                    let base = metric
                        .strip_suffix("_sum")
                        .or_else(|| metric.strip_suffix("_count"))
                        .unwrap_or(metric);
                    assert!(
                        core_sources.contains(base),
                        "Metric {base} not found in mc-proxy-core source!"
                    );
                }
            }
            assert!(
                found_in_expr,
                "Dashboard expression '{expr}' does not reference a recognized Thredox metric"
            );
        }
    }
    assert!(
        matched_metrics.len() >= 15,
        "Dashboard should cover core Thredox metrics, matched only {:?}",
        matched_metrics
    );

    // 4. Verify deploy/proxy.production.toml parses & validates cleanly via bootstrap + ConfigManager
    let prod_toml = std::fs::read_to_string(repo_root.join("deploy/proxy.production.toml"))
        .expect("read deploy/proxy.production.toml");
    let tmp_dir = tempfile::tempdir().expect("tempdir");
    let tmp_cfg = tmp_dir.path().join("proxy.toml");
    std::fs::write(&tmp_cfg, &prod_toml).expect("write temp proxy.toml");

    let boot = mc_config::bootstrap_workspace(&tmp_cfg).expect("bootstrap prod config");
    assert!(boot.created_secret, "must generate forwarding.secret");
    let mgr = mc_config::ConfigManager::load_from_file(&tmp_cfg)
        .expect("deploy/proxy.production.toml must parse and validate cleanly");
    let cfg = mgr.get();
    assert!(cfg.online_mode);
    assert_eq!(
        cfg.routing.configuration_switch_mode,
        mc_config::ConfigurationSwitchMode::Strict
    );
    assert_eq!(cfg.security.connection_timeout_secs, 5);
    assert!(cfg.metrics.enabled);
}

#[test]
fn test_log_file_never_contains_ansi_escape_codes() {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let bin_path = env!("CARGO_BIN_EXE_thredox");
    let server_port = free_port();
    let metrics_port = free_port();

    let mut child = Command::new(bin_path)
        .args(["--config", "proxy.toml"])
        .current_dir(temp_dir.path())
        .env("SERVER_PORT", server_port.to_string())
        .env("THREDOX_METRICS_PORT", metrics_port.to_string())
        .env("THREDOX_CONSOLE_COLOR", "always")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn thredox with THREDOX_CONSOLE_COLOR=always");

    let mut stdin = child.stdin.take().expect("take stdin");
    let stdout = child.stdout.take().expect("take stdout");
    let mut guard = ChildGuard { child: Some(child) };

    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut saw_listening = false;
    let mut saw_ansi_on_stdout = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(line) = line_rx.recv_timeout(Duration::from_millis(500)) {
            if line.contains("\x1b[") {
                saw_ansi_on_stdout = true;
            }
            if line.contains("Listening on") && line.contains(&format!(":{server_port}")) {
                saw_listening = true;
                break;
            }
        }
    }
    assert!(saw_listening, "Proxy must finish starting up");

    writeln!(stdin, "servers").expect("write servers");
    writeln!(stdin, "thredox info").expect("write thredox info");
    writeln!(stdin, "stop").expect("write stop");
    stdin.flush().expect("flush stdin");

    while let Ok(line) = line_rx.recv_timeout(Duration::from_millis(400)) {
        if line.contains("\x1b[") {
            saw_ansi_on_stdout = true;
        }
    }

    let mut child = guard.child.take().expect("take child");
    let wait_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            assert!(status.success(), "Expected clean stop exit 0");
            break;
        }
        assert!(
            Instant::now() < wait_deadline,
            "Timed out waiting for proxy exit"
        );
        std::thread::sleep(Duration::from_millis(25));
    }

    assert!(
        saw_ansi_on_stdout,
        "Expected THREDOX_CONSOLE_COLOR=always to emit clean ANSI escapes to stdout"
    );

    let log_contents = std::fs::read_to_string(temp_dir.path().join("logs").join("latest.log"))
        .expect("read logs/latest.log");
    assert!(
        !log_contents.is_empty(),
        "logs/latest.log must not be empty"
    );
    assert!(
        !log_contents.contains("\x1b["),
        "logs/latest.log must NEVER contain ANSI escape codes: {log_contents}"
    );
    assert!(
        !log_contents.contains('\x1b'),
        "logs/latest.log must NEVER contain ESC bytes"
    );
    assert!(
        !log_contents.contains('§'),
        "logs/latest.log must NEVER contain raw § codes"
    );
}

#[test]
fn test_binary_startup_log_rotation_creates_valid_gzip_archives() {
    use flate2::read::GzDecoder;
    use std::io::Read;

    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let bin_path = env!("CARGO_BIN_EXE_thredox");

    for run_idx in 1..=3 {
        let server_port = free_port();
        let metrics_port = free_port();

        let mut child = Command::new(bin_path)
            .args(["--config", "proxy.toml", "--plain-console"])
            .current_dir(temp_dir.path())
            .env("SERVER_PORT", server_port.to_string())
            .env("THREDOX_METRICS_PORT", metrics_port.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("spawn run {run_idx}: {e}"));

        let mut stdin = child.stdin.take().expect("take stdin");
        let stdout = child.stdout.take().expect("take stdout");
        let mut guard = ChildGuard { child: Some(child) };

        let (line_tx, line_rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if line_tx.send(line).is_err() {
                    break;
                }
            }
        });

        let mut saw_listening = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(line) = line_rx.recv_timeout(Duration::from_millis(500)) {
                if line.contains("Listening on") && line.contains(&format!(":{server_port}")) {
                    saw_listening = true;
                    break;
                }
            }
        }
        assert!(saw_listening, "Run {run_idx} must finish starting up");

        writeln!(stdin, "stop").expect("write stop");
        stdin.flush().expect("flush stop");

        let mut child = guard.child.take().expect("take child");
        let wait_deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                assert!(status.success(), "Run {run_idx} must exit cleanly");
                break;
            }
            assert!(
                Instant::now() < wait_deadline,
                "Timed out waiting for run {run_idx} exit"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    let logs_dir = temp_dir.path().join("logs");
    assert!(logs_dir.join("latest.log").is_file());

    let mut gz_files: Vec<_> = std::fs::read_dir(&logs_dir)
        .expect("read logs dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".log.gz"))
        })
        .collect();
    gz_files.sort();

    assert_eq!(
        gz_files.len(),
        2,
        "Expected 2 archived .log.gz files after 3 starts, got: {gz_files:?}"
    );
    for gz in &gz_files {
        let file = std::fs::File::open(gz).expect("open gz");
        let mut decoder = GzDecoder::new(file);
        let mut text = String::new();
        decoder.read_to_string(&mut text).expect("gunzip archive");
        assert!(
            text.contains("Starting Thredox Proxy Server"),
            "Archived log {gz:?} must contain previous boot logs: {text}"
        );
    }
}

#[cfg(unix)]
#[test]
fn test_plain_console_with_open_stdin_exits_quickly_on_sigterm() {
    let temp_dir = tempfile::tempdir().expect("create temp dir");
    let bin_path = env!("CARGO_BIN_EXE_thredox");
    let server_port = free_port();
    let metrics_port = free_port();

    let mut child = Command::new(bin_path)
        .args(["--config", "proxy.toml", "--plain-console"])
        .current_dir(temp_dir.path())
        .env("SERVER_PORT", server_port.to_string())
        .env("THREDOX_METRICS_PORT", metrics_port.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn thredox with open piped stdin");

    // Keep the write end of stdin open intentionally without sending EOF or commands.
    let _open_stdin = child.stdin.take().expect("keep stdin open");
    let stdout = child.stdout.take().expect("take stdout");
    let pid = child.id();
    let mut guard = ChildGuard { child: Some(child) };

    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if line_tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut saw_listening = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Ok(line) = line_rx.recv_timeout(Duration::from_millis(500)) {
            if line.contains("Listening on") && line.contains(&format!(":{server_port}")) {
                saw_listening = true;
                break;
            }
        }
    }
    assert!(saw_listening, "Proxy must finish starting up");

    let kill_status = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .expect("send SIGTERM to thredox");
    assert!(kill_status.success(), "kill -TERM must succeed");

    let mut child = guard.child.take().expect("take child");
    let wait_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            assert!(
                status.success(),
                "Expected clean SIGTERM exit 0 with open stdin, got {status:?}"
            );
            break;
        }
        assert!(
            Instant::now() < wait_deadline,
            "Proxy hung waiting for open stdin reader after SIGTERM"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(_open_stdin);
}
