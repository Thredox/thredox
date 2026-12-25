mod thredox;

use super::{CommandAction, CommandEngine};
use crate::i18n::I18nCatalog;
use crate::permissions::CommandSource;
use crate::text_component::TextComponent;
use mc_config::ProxyConfig;

use std::path::{Path, PathBuf};

const CGROUP_FS_ROOT: &str = "/sys/fs/cgroup";
const PROC_SELF_CGROUP_PATH: &str = "/proc/self/cgroup";
const CGROUP_V2_MEMORY_FILE: &str = "memory.max";
const CGROUP_V1_MEMORY_SUBDIR: &str = "memory";
const CGROUP_V1_MEMORY_FILE: &str = "memory.limit_in_bytes";
const CGROUP_UNLIMITED_THRESHOLD_BYTES: u64 = 1u64 << 60;

/// Parses a Linux cgroup v2 `memory.max` value (`"max"` or byte count).
pub fn parse_cgroup_v2_memory_max(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("max") {
        return None;
    }
    match trimmed.parse::<u64>() {
        Ok(bytes) if bytes > 0 => Some(bytes),
        _ => None,
    }
}

/// Parses a Linux cgroup v1 `memory.limit_in_bytes` value, filtering out kernel unlimited sentinels.
pub fn parse_cgroup_v1_memory_limit(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.parse::<u64>() {
        Ok(bytes) if bytes > 0 && bytes < CGROUP_UNLIMITED_THRESHOLD_BYTES => Some(bytes),
        _ => None,
    }
}

/// Parses `/proc/self/cgroup` content and returns `(v2_rel_path, v1_memory_rel_path)`.
pub fn parse_proc_cgroup_paths(proc_cgroup: &str) -> (Option<String>, Option<String>) {
    let mut v2_path = None;
    let mut v1_memory_path = None;
    for line in proc_cgroup.lines() {
        let mut parts = line.splitn(3, ':');
        let Some(hierarchy_id) = parts.next() else {
            continue;
        };
        let Some(controllers) = parts.next() else {
            continue;
        };
        let Some(rel_path) = parts.next() else {
            continue;
        };
        let trimmed_path = rel_path.trim();
        if trimmed_path.is_empty() {
            continue;
        }
        if hierarchy_id.trim() == "0" && controllers.trim().is_empty() && v2_path.is_none() {
            v2_path = Some(trimmed_path.to_string());
        } else if v1_memory_path.is_none()
            && controllers
                .split(',')
                .any(|ctrl| ctrl.trim() == CGROUP_V1_MEMORY_SUBDIR)
        {
            v1_memory_path = Some(trimmed_path.to_string());
        }
    }
    (v2_path, v1_memory_path)
}

fn read_min_cgroup_limit_in_hierarchy<F>(
    cgroup_root: &Path,
    rel_path: &str,
    file_name: &str,
    parser: F,
) -> Option<u64>
where
    F: Fn(&str) -> Option<u64>,
{
    let components: Vec<&str> = rel_path
        .trim()
        .trim_start_matches('/')
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
        .collect();

    let mut min_limit: Option<u64> = None;
    for depth in (0..=components.len()).rev() {
        let mut dir: PathBuf = cgroup_root.to_path_buf();
        for seg in &components[..depth] {
            dir.push(seg);
        }
        if let Ok(raw) = std::fs::read_to_string(dir.join(file_name)) {
            if let Some(limit) = parser(&raw) {
                min_limit = Some(min_limit.map_or(limit, |cur| cur.min(limit)));
            }
        }
    }
    min_limit
}

/// Parses Pterodactyl's `SERVER_MEMORY` (specified in MiB) into bytes.
pub fn parse_server_memory_env(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.parse::<u64>() {
        Ok(mib) if mib > 0 => mib.checked_mul(1024 * 1024),
        _ => None,
    }
}

/// Resolves container memory limit in bytes from cgroup v2, cgroup v1, or `SERVER_MEMORY`.
pub fn detect_container_memory_limit_bytes_from(
    cgroup_v2: Option<&str>,
    cgroup_v1: Option<&str>,
    server_memory_mb: Option<&str>,
) -> Option<u64> {
    if let Some(v2) = cgroup_v2.and_then(parse_cgroup_v2_memory_max) {
        return Some(v2);
    }
    if let Some(v1) = cgroup_v1.and_then(parse_cgroup_v1_memory_limit) {
        return Some(v1);
    }
    server_memory_mb.and_then(parse_server_memory_env)
}

/// Resolves the effective cgroup memory limit by walking `/proc/self/cgroup` subtrees under `cgroup_fs_root`.
pub fn detect_container_memory_limit_bytes_in(
    cgroup_fs_root: &Path,
    proc_cgroup: Option<&str>,
    server_memory_mb: Option<&str>,
) -> Option<u64> {
    let (v2_rel, v1_rel) = proc_cgroup
        .map(parse_proc_cgroup_paths)
        .unwrap_or((None, None));

    if let Some(v2_limit) = read_min_cgroup_limit_in_hierarchy(
        cgroup_fs_root,
        v2_rel.as_deref().unwrap_or("/"),
        CGROUP_V2_MEMORY_FILE,
        parse_cgroup_v2_memory_max,
    ) {
        return Some(v2_limit);
    }

    let v1_root = cgroup_fs_root.join(CGROUP_V1_MEMORY_SUBDIR);
    if let Some(v1_limit) = read_min_cgroup_limit_in_hierarchy(
        &v1_root,
        v1_rel.as_deref().unwrap_or("/"),
        CGROUP_V1_MEMORY_FILE,
        parse_cgroup_v1_memory_limit,
    ) {
        return Some(v1_limit);
    }

    server_memory_mb.and_then(parse_server_memory_env)
}

/// Detects the effective container memory limit in bytes from Linux cgroup v2/v1 or `SERVER_MEMORY`.
pub fn detect_container_memory_limit_bytes() -> Option<u64> {
    let proc_cgroup = std::fs::read_to_string(PROC_SELF_CGROUP_PATH).ok();
    let server_mem = std::env::var("SERVER_MEMORY").ok();
    detect_container_memory_limit_bytes_in(
        Path::new(CGROUP_FS_ROOT),
        proc_cgroup.as_deref(),
        server_mem.as_deref(),
    )
}

/// Snapshot of process resident and virtual memory usage in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessMemoryStats {
    pub rss_bytes: u64,
    pub virtual_bytes: u64,
}

/// Returns the current proxy process RSS and virtual memory usage in bytes.
pub fn current_process_memory_stats() -> ProcessMemoryStats {
    // sysinfo can fail to start on a platform it does not fully support.
    let Ok(mut sys) = sysinfo::System::new() else {
        return ProcessMemoryStats::default();
    };
    if let Ok(pid) = sysinfo::get_current_pid() {
        sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
        if let Some(proc_info) = sys.process(pid) {
            return ProcessMemoryStats {
                rss_bytes: proc_info.memory(),
                virtual_bytes: proc_info.virtual_memory(),
            };
        }
    }
    ProcessMemoryStats::default()
}

/// Returns the current proxy process RSS memory usage in bytes.
pub fn current_process_rss_bytes() -> u64 {
    current_process_memory_stats().rss_bytes
}

/// Updates Prometheus gauges for process RSS and container memory limit.
pub fn record_memory_metrics() {
    let rss_bytes = current_process_rss_bytes();
    metrics::gauge!("thredox_process_rss_bytes").set(rss_bytes as f64);
    let limit_bytes = detect_container_memory_limit_bytes().unwrap_or(0);
    metrics::gauge!("thredox_container_memory_limit_bytes").set(limit_bytes as f64);
}

/// Returns the total and the used system memory in bytes, or zeroes if it cannot be read.
fn system_memory_bytes() -> (u64, u64) {
    let Ok(mut sys) = sysinfo::System::new() else {
        return (0, 0);
    };
    sys.refresh_memory();
    (sys.total_memory(), sys.used_memory())
}

pub(super) fn format_memory_summary_line(i18n: &I18nCatalog, loc: Option<&str>) -> String {
    let rss_bytes = current_process_rss_bytes();
    let rss_mb = format!("{:.1}", rss_bytes as f64 / (1024.0 * 1024.0));
    if let Some(limit_bytes) = detect_container_memory_limit_bytes() {
        let limit_mb = format!("{:.1}", limit_bytes as f64 / (1024.0 * 1024.0));
        let pct = format!("{:.1}", (rss_bytes as f64 / limit_bytes as f64) * 100.0);
        i18n.tr(
            loc,
            "command.thredox.info.memory-container",
            &[("rss", &rss_mb), ("limit", &limit_mb), ("pct", &pct)],
        )
    } else {
        let (total_bytes, _) = system_memory_bytes();
        let total_mb = format!("{:.1}", total_bytes as f64 / (1024.0 * 1024.0));
        i18n.tr(
            loc,
            "command.thredox.info.memory-system",
            &[("rss", &rss_mb), ("total", &total_mb)],
        )
    }
}

pub(super) fn format_heap_status_line(
    i18n: &I18nCatalog,
    loc: Option<&str>,
    active_sessions: usize,
    limbo_sessions: usize,
    limbo_worlds: usize,
) -> String {
    let mem = current_process_memory_stats();
    let rss_mb = format!("{:.1}", mem.rss_bytes as f64 / (1024.0 * 1024.0));
    let virt_mb = format!("{:.1}", mem.virtual_bytes as f64 / (1024.0 * 1024.0));
    let sessions_str = active_sessions.to_string();
    let limbo_sessions_str = limbo_sessions.to_string();
    let limbo_worlds_str = limbo_worlds.to_string();

    if let Some(limit_bytes) = detect_container_memory_limit_bytes() {
        let limit_mb = format!("{:.1}", limit_bytes as f64 / (1024.0 * 1024.0));
        let pct = format!("{:.1}", (mem.rss_bytes as f64 / limit_bytes as f64) * 100.0);
        i18n.tr(
            loc,
            "command.thredox.heap.container",
            &[
                ("rss", &rss_mb),
                ("virt", &virt_mb),
                ("limit", &limit_mb),
                ("pct", &pct),
                ("sessions", &sessions_str),
                ("limbo_sessions", &limbo_sessions_str),
                ("limbo_worlds", &limbo_worlds_str),
            ],
        )
    } else {
        let (total_bytes, used_bytes) = system_memory_bytes();
        let used_mb = format!("{:.1}", used_bytes as f64 / (1024.0 * 1024.0));
        let total_mb = format!("{:.1}", total_bytes as f64 / (1024.0 * 1024.0));
        i18n.tr(
            loc,
            "command.thredox.heap.system",
            &[
                ("rss", &rss_mb),
                ("virt", &virt_mb),
                ("used", &used_mb),
                ("total", &total_mb),
                ("sessions", &sessions_str),
                ("limbo_sessions", &limbo_sessions_str),
                ("limbo_worlds", &limbo_worlds_str),
            ],
        )
    }
}

impl CommandEngine {
    pub(super) fn cmd_reload(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if let Some(deny) = self.deny_if_missing_perm(
            source,
            loc,
            cfg,
            &["thredox.command.reload"],
            "command.no-permission-reload",
        ) {
            return deny;
        }
        CommandAction::ReloadConfig
    }

    pub(super) fn cmd_shutdown(
        &self,
        source: &CommandSource,
        loc: Option<&str>,
        args: &[&str],
        cfg: &ProxyConfig,
    ) -> CommandAction {
        if !source.is_console()
            && !self.plugin_manager.permission_manager().check_permission(
                source,
                "thredox.command.shutdown",
                cfg,
            )
        {
            return CommandAction::Reply(TextComponent::styled(
                "red",
                &self.i18n.tr(loc, "command.no-permission-shutdown", &[]),
            ));
        }

        let reason = if !args.is_empty() {
            Some(args.join(" "))
        } else {
            None
        };

        CommandAction::Shutdown { reason }
    }
}
