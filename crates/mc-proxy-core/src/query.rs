use crate::plugin::PluginManager;
use crate::registry::SessionRegistry;
use crate::text_component::TextComponent;
use arc_swap::ArcSwap;
use mc_config::ProxyConfig;
use mc_protocol::ProtocolVersion;
use rand::RngCore;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tracing::{info, warn};

const CHALLENGE_TTL: Duration = Duration::from_secs(30);
const MAX_CHALLENGE_ENTRIES: usize = 8192;

#[derive(Debug, Clone, Copy)]
struct ChallengeEntry {
    token: i32,
    issued_at: Instant,
}

/// Bounded, time-limited per-IP GS4 challenge token table preventing spoofing and memory floods.
#[derive(Debug, Default)]
pub struct QueryChallengeStore {
    entries: HashMap<IpAddr, ChallengeEntry>,
}

impl QueryChallengeStore {
    pub fn issue(&mut self, ip: IpAddr, now: Instant) -> i32 {
        self.prune_expired(now);
        if !self.entries.contains_key(&ip) && self.entries.len() >= MAX_CHALLENGE_ENTRIES {
            if let Some(oldest_ip) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.issued_at)
                .map(|(k, _)| *k)
            {
                self.entries.remove(&oldest_ip);
            }
        }
        let raw = rand::thread_rng().next_u32() & 0x7FFF_FFFF;
        let token = if raw == 0 { 1 } else { raw as i32 };
        self.entries.insert(
            ip,
            ChallengeEntry {
                token,
                issued_at: now,
            },
        );
        token
    }

    pub fn validate(&mut self, ip: IpAddr, token: i32, now: Instant) -> bool {
        self.prune_expired(now);
        self.entries
            .get(&ip)
            .is_some_and(|entry| entry.token == token && token > 0)
    }

    fn prune_expired(&mut self, now: Instant) {
        self.entries
            .retain(|_, entry| now.saturating_duration_since(entry.issued_at) < CHALLENGE_TTL);
    }
}

/// Live runtime sources backing GS4 UDP query responses.
#[derive(Clone)]
pub struct QueryRuntimeContext {
    registry: Option<Arc<SessionRegistry>>,
    plugin_manager: Option<Arc<PluginManager>>,
    fallback_online_count: Option<Arc<dyn Fn() -> usize + Send + Sync>>,
}

impl QueryRuntimeContext {
    pub fn new(registry: Arc<SessionRegistry>, plugin_manager: Arc<PluginManager>) -> Self {
        Self {
            registry: Some(registry),
            plugin_manager: Some(plugin_manager),
            fallback_online_count: None,
        }
    }

    fn online_count(&self) -> usize {
        if let Some(ref reg) = self.registry {
            reg.online_count()
        } else if let Some(ref cb) = self.fallback_online_count {
            cb()
        } else {
            0
        }
    }

    fn player_names(&self) -> Vec<String> {
        self.registry
            .as_ref()
            .map(|reg| reg.all_players().into_iter().map(|p| p.username).collect())
            .unwrap_or_default()
    }

    fn formatted_plugins(&self) -> String {
        let proxy_ver = env!("CARGO_PKG_VERSION");
        let Some(ref pm) = self.plugin_manager else {
            return format!("Thredox {proxy_ver}");
        };
        let list: Vec<String> = pm
            .loaded_plugins()
            .into_iter()
            .filter(|(name, _)| name != "thredox-core")
            .map(|(name, ver)| {
                if ver.is_empty() {
                    name
                } else {
                    format!("{name} {ver}")
                }
            })
            .collect();
        if list.is_empty() {
            format!("Thredox {proxy_ver}")
        } else {
            format!("Thredox {proxy_ver}: {}", list.join("; "))
        }
    }
}

/// Runs the GameSpy 4 (GS4) UDP query service using a simple player count closure.
pub async fn run_query_server(
    bind_addr: SocketAddr,
    config: Arc<ArcSwap<ProxyConfig>>,
    online_count: impl Fn() -> usize + Send + Sync + 'static,
) {
    let ctx = QueryRuntimeContext {
        registry: None,
        plugin_manager: None,
        fallback_online_count: Some(Arc::new(online_count)),
    };
    run_query_server_with_context(bind_addr, config, ctx).await;
}

/// Runs the GameSpy 4 (GS4) UDP query service backed by live `SessionRegistry` and `PluginManager`.
pub async fn run_query_server_with_context(
    bind_addr: SocketAddr,
    config: Arc<ArcSwap<ProxyConfig>>,
    context: QueryRuntimeContext,
) {
    let socket = match UdpSocket::bind(bind_addr).await {
        Ok(s) => s,
        Err(e) => {
            warn!(addr = %bind_addr, error = %e, "Failed to bind Query UDP socket");
            return;
        }
    };
    info!(bind_addr = %bind_addr, "GameSpy 4 (GS4) Query UDP listener active");

    let mut challenges = QueryChallengeStore::default();
    let mut buf = [0u8; 1024];
    loop {
        let (len, remote_addr) = match socket.recv_from(&mut buf).await {
            Ok(res) => res,
            Err(_) => break,
        };

        if let Some(resp) = handle_query_datagram(
            &buf[..len],
            remote_addr.ip(),
            bind_addr,
            &config.load(),
            &context,
            &mut challenges,
            Instant::now(),
        ) {
            let _ = socket.send_to(&resp, remote_addr).await;
        }
    }
}

/// Processes one GS4 UDP request datagram, enforcing challenge tokens and dynamic runtime stats.
pub fn handle_query_datagram(
    packet: &[u8],
    remote_ip: IpAddr,
    bind_addr: SocketAddr,
    cfg: &ProxyConfig,
    context: &QueryRuntimeContext,
    challenges: &mut QueryChallengeStore,
    now: Instant,
) -> Option<Vec<u8>> {
    if packet.len() < 7 || packet[0] != 0xFE || packet[1] != 0xFD {
        return None;
    }

    let packet_type = packet[2];
    let session_id = i32::from_be_bytes([packet[3], packet[4], packet[5], packet[6]]);

    match packet_type {
        // 0x09: Handshake / Challenge request
        0x09 => {
            let token = challenges.issue(remote_ip, now);
            let token_str = format!("{token}\0");
            let mut resp = Vec::with_capacity(5 + token_str.len());
            resp.push(0x09);
            resp.extend_from_slice(&session_id.to_be_bytes());
            resp.extend_from_slice(token_str.as_bytes());
            Some(resp)
        }
        // 0x00: Stat request (Basic: 11 bytes, Full: 15 bytes)
        0x00 => {
            if packet.len() != 11 && packet.len() != 15 {
                return None;
            }
            let challenge_token = i32::from_be_bytes([packet[7], packet[8], packet[9], packet[10]]);
            if !challenges.validate(remote_ip, challenge_token, now) {
                return None;
            }

            let is_full = packet.len() == 15;
            let current_players = context.online_count();
            let max_players = cfg.status.max_players;
            let motd_plain = TextComponent::to_ansi_string(&cfg.status.motd, false);
            let map_name = cfg.query.map.as_str();
            let plugins_str = if cfg.query.show_plugins {
                context.formatted_plugins()
            } else {
                String::new()
            };

            let configured_bind = cfg.bind_address.parse::<SocketAddr>().ok();
            let host_port = configured_bind
                .filter(|addr| addr.port() > 0)
                .map_or_else(|| bind_addr.port(), |addr| addr.port());
            let host_ip = configured_bind
                .map_or_else(|| bind_addr.ip().to_string(), |addr| addr.ip().to_string());

            if is_full {
                let mut resp = Vec::with_capacity(512);
                resp.push(0x00);
                resp.extend_from_slice(&session_id.to_be_bytes());
                resp.extend_from_slice(b"splitnum\0\x80\0");

                let num_players_str = current_players.to_string();
                let max_players_str = max_players.to_string();
                let host_port_str = host_port.to_string();

                let kvs = [
                    ("hostname", motd_plain.as_str()),
                    ("gametype", "SMP"),
                    ("game_id", "MINECRAFT"),
                    ("version", ProtocolVersion::SUPPORTED_VERSION_STRING),
                    ("plugins", plugins_str.as_str()),
                    ("map", map_name),
                    ("numplayers", num_players_str.as_str()),
                    ("maxplayers", max_players_str.as_str()),
                    ("hostport", host_port_str.as_str()),
                    ("hostip", host_ip.as_str()),
                ];

                for (k, v) in kvs {
                    resp.extend_from_slice(k.as_bytes());
                    resp.push(0x00);
                    resp.extend_from_slice(v.as_bytes());
                    resp.push(0x00);
                }
                resp.push(0x00); // End of KVs
                resp.extend_from_slice(b"\x01player_\0\0");
                for name in context.player_names() {
                    resp.extend_from_slice(name.as_bytes());
                    resp.push(0x00);
                }
                resp.push(0x00); // End of player list
                Some(resp)
            } else {
                let mut resp = Vec::with_capacity(128);
                resp.push(0x00);
                resp.extend_from_slice(&session_id.to_be_bytes());
                resp.extend_from_slice(motd_plain.as_bytes());
                resp.push(0x00);
                resp.extend_from_slice(b"SMP\0");
                resp.extend_from_slice(map_name.as_bytes());
                resp.push(0x00);
                resp.extend_from_slice(current_players.to_string().as_bytes());
                resp.push(0x00);
                resp.extend_from_slice(max_players.to_string().as_bytes());
                resp.push(0x00);
                resp.extend_from_slice(&host_port.to_le_bytes());
                resp.extend_from_slice(host_ip.as_bytes());
                resp.push(0x00);
                Some(resp)
            }
        }
        _ => None,
    }
}
