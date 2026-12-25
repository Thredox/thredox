use arc_swap::ArcSwapOption;
use bytes::{Bytes, BytesMut};
use dashmap::DashMap;
use mc_config::ProxyConfig;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Default TTL for cached backend `ping-passthrough` SLP responses.
pub const DEFAULT_PING_PASSTHROUGH_TTL: Duration = Duration::from_millis(1500);
const MAX_PASSTHROUGH_CACHE_ENTRIES: usize = 2048;

#[derive(Debug, Clone)]
struct CachedStatusTemplate {
    part1: String,
    part2: String,
    part3: String,
    static_len: usize,
}

impl CachedStatusTemplate {
    fn build(cfg: &ProxyConfig, proto_sample: i32) -> Self {
        let desc_json = crate::text_component::TextComponent::parse(&cfg.status.motd)
            .to_json_value(proto_sample);
        let desc_str = desc_json.to_string();
        let favicon_str =
            serde_json::to_string(&cfg.status.favicon).unwrap_or_else(|_| "null".to_string());
        let version_name_str = serde_json::to_string(&cfg.status.version_name)
            .unwrap_or_else(|_| "\"1.7.x - 26.x\"".to_string());

        let part1 = format!(
            "{{\"description\":{desc_str},\"favicon\":{favicon_str},\"players\":{{\"max\":{},\"online\":",
            cfg.status.max_players
        );
        let part2 =
            format!(",\"sample\":[]}},\"version\":{{\"name\":{version_name_str},\"protocol\":");
        let part3 = if cfg.announce_forge {
            "},\"modinfo\":{\"type\":\"FML\",\"modList\":[]}}".to_string()
        } else {
            "}}".to_string()
        };
        let static_len = part1.len() + part2.len() + part3.len();
        Self {
            part1,
            part2,
            part3,
            static_len,
        }
    }

    fn render_packet_payload(&self, response_protocol: i32, online_count: usize) -> Bytes {
        let mut online_buf = [0u8; 24];
        let online_bytes =
            format_i64_ascii(online_count.min(i64::MAX as usize) as i64, &mut online_buf);
        let mut proto_buf = [0u8; 24];
        let proto_bytes = format_i64_ascii(i64::from(response_protocol), &mut proto_buf);

        let json_len = self.static_len + online_bytes.len() + proto_bytes.len();
        let varint_len = mc_protocol::varint_size(json_len as i32);
        let mut out = BytesMut::with_capacity(varint_len + json_len);
        mc_protocol::write_varint(&mut out, json_len as i32);
        out.extend_from_slice(self.part1.as_bytes());
        out.extend_from_slice(online_bytes);
        out.extend_from_slice(self.part2.as_bytes());
        out.extend_from_slice(proto_bytes);
        out.extend_from_slice(self.part3.as_bytes());
        out.freeze()
    }

    fn render_json_string(&self, response_protocol: i32, online_count: usize) -> String {
        let mut online_buf = [0u8; 24];
        let online_bytes =
            format_i64_ascii(online_count.min(i64::MAX as usize) as i64, &mut online_buf);
        let mut proto_buf = [0u8; 24];
        let proto_bytes = format_i64_ascii(i64::from(response_protocol), &mut proto_buf);

        let total = self.static_len + online_bytes.len() + proto_bytes.len();
        let mut out = String::with_capacity(total);
        out.push_str(&self.part1);
        out.push_str(std::str::from_utf8(online_bytes).unwrap_or("0"));
        out.push_str(&self.part2);
        out.push_str(std::str::from_utf8(proto_bytes).unwrap_or("777"));
        out.push_str(&self.part3);
        out
    }
}

#[inline]
fn format_i64_ascii(val: i64, buf: &mut [u8; 24]) -> &[u8] {
    let mut v = val.unsigned_abs();
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if val < 0 {
        i -= 1;
        buf[i] = b'-';
    }
    &buf[i..]
}

#[derive(Debug)]
struct CachedStatusPair {
    source_cfg: Arc<ProxyConfig>,
    modern: CachedStatusTemplate,
    legacy: CachedStatusTemplate,
}

impl CachedStatusPair {
    fn from_config(cfg: Arc<ProxyConfig>) -> Self {
        let modern = CachedStatusTemplate::build(&cfg, mc_protocol::ProtocolVersion::MAXIMUM);
        let legacy = CachedStatusTemplate::build(&cfg, 47);
        Self {
            source_cfg: cfg,
            modern,
            legacy,
        }
    }
}

#[derive(Debug, Clone)]
struct CachedPassthroughEntry {
    backend_json: Arc<serde_json::Value>,
    fetched_at: Instant,
}

/// Lock-free / wait-free Server List Ping JSON cache invalidated automatically on config hot-reload,
/// combined with a short-lived TTL cache for backend `ping-passthrough` responses.
pub struct StatusJsonCache {
    inner: ArcSwapOption<CachedStatusPair>,
    passthrough: DashMap<(String, i32), CachedPassthroughEntry>,
    inflight: DashMap<(String, i32), Arc<tokio::sync::Mutex<()>>>,
    passthrough_ttl: Duration,
}

impl Default for StatusJsonCache {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusJsonCache {
    /// Creates a status cache with the default 1500 ms backend ping-passthrough TTL.
    pub fn new() -> Self {
        Self::with_passthrough_ttl(DEFAULT_PING_PASSTHROUGH_TTL)
    }

    /// Creates a status cache with a custom backend ping-passthrough TTL (`0` disables caching).
    pub fn with_passthrough_ttl(passthrough_ttl: Duration) -> Self {
        Self {
            inner: ArcSwapOption::from(None),
            passthrough: DashMap::new(),
            inflight: DashMap::new(),
            passthrough_ttl,
        }
    }

    fn get_or_build(&self, cfg: &Arc<ProxyConfig>) -> Arc<CachedStatusPair> {
        let guard = self.inner.load();
        if let Some(ref cached) = *guard {
            if Arc::ptr_eq(&cached.source_cfg, cfg) {
                return Arc::clone(cached);
            }
        }
        let rebuilt = Arc::new(CachedStatusPair::from_config(Arc::clone(cfg)));
        self.inner.store(Some(Arc::clone(&rebuilt)));
        rebuilt
    }

    pub fn render_cached_packet_payload(
        &self,
        cfg: &Arc<ProxyConfig>,
        response_protocol: i32,
        online_count: usize,
    ) -> Bytes {
        let pair = self.get_or_build(cfg);
        let tmpl = if response_protocol >= 735 {
            &pair.modern
        } else {
            &pair.legacy
        };
        tmpl.render_packet_payload(response_protocol, online_count)
    }

    pub fn render_cached_json(
        &self,
        cfg: &Arc<ProxyConfig>,
        response_protocol: i32,
        online_count: usize,
    ) -> String {
        let pair = self.get_or_build(cfg);
        let tmpl = if response_protocol >= 735 {
            &pair.modern
        } else {
            &pair.legacy
        };
        tmpl.render_json_string(response_protocol, online_count)
    }

    /// Returns a fresh cached backend SLP JSON payload for `(server_addr, protocol_version)` if within TTL.
    pub fn get_passthrough(
        &self,
        server_addr: &str,
        protocol_version: i32,
    ) -> Option<Arc<serde_json::Value>> {
        if self.passthrough_ttl.is_zero() {
            return None;
        }
        let key = (server_addr.to_string(), protocol_version);
        if let Some(entry) = self.passthrough.get(&key) {
            if entry.fetched_at.elapsed() < self.passthrough_ttl {
                return Some(Arc::clone(&entry.backend_json));
            }
        }
        self.passthrough
            .remove_if(&key, |_, v| v.fetched_at.elapsed() >= self.passthrough_ttl);
        None
    }

    /// Stores a backend SLP JSON payload under `(server_addr, protocol_version)` for the configured TTL.
    pub fn insert_passthrough(
        &self,
        server_addr: &str,
        protocol_version: i32,
        backend_json: Arc<serde_json::Value>,
    ) {
        if self.passthrough_ttl.is_zero() {
            return;
        }
        if self.passthrough.len() >= MAX_PASSTHROUGH_CACHE_ENTRIES {
            let ttl = self.passthrough_ttl;
            self.passthrough.retain(|_, v| v.fetched_at.elapsed() < ttl);
            if self.passthrough.len() >= MAX_PASSTHROUGH_CACHE_ENTRIES {
                return;
            }
        }
        self.passthrough.insert(
            (server_addr.to_string(), protocol_version),
            CachedPassthroughEntry {
                backend_json,
                fetched_at: Instant::now(),
            },
        );
    }

    /// Returns a per-key mutex to coalesce concurrent cold-cache backend SLP dials.
    pub fn inflight_lock(
        &self,
        server_addr: &str,
        protocol_version: i32,
    ) -> Arc<tokio::sync::Mutex<()>> {
        if self.inflight.len() >= MAX_PASSTHROUGH_CACHE_ENTRIES {
            self.inflight.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
        let key = (server_addr.to_string(), protocol_version);
        Arc::clone(
            &self
                .inflight
                .entry(key)
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }
}
