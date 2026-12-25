use crate::error::ProxyError;
use arc_swap::ArcSwap;
use dashmap::DashMap;
use mc_config::{ForwardingMode, LoadBalancingMode, ProxyConfig};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tracing::warn;

/// State for an individual backend Minecraft server.
#[derive(Debug, Clone)]
pub struct BackendServer {
    pub name: String,
    pub address: String,
    pub restricted: bool,
    pub forwarding_mode: Option<ForwardingMode>,
    pub active_connections: Arc<AtomicUsize>,
    pub is_healthy: Arc<AtomicBool>,
}

impl BackendServer {
    pub fn new(
        name: String,
        address: String,
        restricted: bool,
        forwarding_mode: Option<ForwardingMode>,
    ) -> Self {
        Self {
            name,
            address,
            restricted,
            forwarding_mode,
            active_connections: Arc::new(AtomicUsize::new(0)),
            is_healthy: Arc::new(AtomicBool::new(true)),
        }
    }
}

/// Dynamic routing engine that handles forced-hosts, fallback lists and load balancing.
pub struct Router {
    config: Arc<ArcSwap<ProxyConfig>>,
    servers: Arc<DashMap<String, BackendServer>>,
    rr_counter: AtomicUsize,
}

impl Router {
    pub fn new(config: Arc<ArcSwap<ProxyConfig>>) -> Self {
        let servers = Arc::new(DashMap::new());
        let current_cfg = config.load();

        for (name, srv_cfg) in &current_cfg.servers {
            servers.insert(
                name.clone(),
                BackendServer::new(
                    name.clone(),
                    srv_cfg.address.clone(),
                    srv_cfg.restricted,
                    srv_cfg.forwarding_mode,
                ),
            );
        }

        Self {
            config,
            servers,
            rr_counter: AtomicUsize::new(0),
        }
    }

    pub fn config(&self) -> &Arc<ArcSwap<ProxyConfig>> {
        &self.config
    }

    /// Synchronizes internal server registry when configuration is hot-reloaded.
    pub fn sync_with_config(&self) -> Vec<String> {
        let current_cfg = self.config.load();

        // 1. Add or update existing servers
        for (name, srv_cfg) in &current_cfg.servers {
            self.servers
                .entry(name.clone())
                .and_modify(|s| {
                    s.address = srv_cfg.address.clone();
                    s.restricted = srv_cfg.restricted;
                    s.forwarding_mode = srv_cfg.forwarding_mode;
                })
                .or_insert_with(|| {
                    BackendServer::new(
                        name.clone(),
                        srv_cfg.address.clone(),
                        srv_cfg.restricted,
                        srv_cfg.forwarding_mode,
                    )
                });
        }

        // 2. Remove servers no longer present in config
        let mut removed = Vec::new();
        self.servers.retain(|name, _| {
            let keep = current_cfg.servers.contains_key(name);
            if !keep {
                removed.push(name.clone());
            }
            keep
        });
        removed
    }

    /// Resolves the candidate backend server list in priority order for a connecting player.
    pub fn resolve_candidates(&self, requested_host: &str) -> Vec<BackendServer> {
        let cfg = self.config.load();
        let mut candidates = Vec::new();

        // 1. Check forced-hosts (case-insensitive, strip modded suffix, port, or trailing dot)
        let clean_host = mc_security::clean_vhost(requested_host)
            .split(':')
            .next()
            .unwrap_or(requested_host)
            .trim_end_matches('.')
            .to_lowercase();

        if let Some(target_entry) = cfg.routing.forced_hosts.get(&clean_host) {
            for target_srv_name in target_entry.to_targets() {
                if let Some(srv) = self.servers.get(&target_srv_name) {
                    candidates.push(srv.clone());
                }
            }
        }

        // 2. Fallback to try_servers list
        let mut try_list: Vec<BackendServer> = cfg
            .routing
            .try_servers
            .iter()
            .filter_map(|name| self.servers.get(name).map(|s| s.clone()))
            .collect();

        // Apply Load Balancing if configured and there are multiple try servers
        if try_list.len() > 1 {
            match cfg.routing.load_balancing {
                LoadBalancingMode::RoundRobin => {
                    let idx = self.rr_counter.fetch_add(1, Ordering::Relaxed) % try_list.len();
                    try_list.rotate_left(idx);
                }
                LoadBalancingMode::LeastConnections => {
                    try_list.sort_by_key(|s| s.active_connections.load(Ordering::Relaxed));
                }
            }
        }

        for srv in try_list {
            if !candidates.iter().any(|c| c.name == srv.name) {
                candidates.push(srv);
            }
        }

        candidates
    }

    /// Resolves candidate backend servers filtered by `source`'s access permissions (`restricted = true`).
    pub fn resolve_candidates_for_source(
        &self,
        requested_host: &str,
        perm_mgr: &crate::permissions::PermissionManager,
        source: &crate::permissions::CommandSource,
    ) -> Vec<BackendServer> {
        let cfg = self.config.load();
        self.resolve_candidates(requested_host)
            .into_iter()
            .filter(|srv| perm_mgr.can_access_server(source, &srv.name, srv.restricted, &cfg))
            .collect()
    }

    /// Selects the best healthy backend server for the player.
    /// If fallback is enabled, prefers healthy servers over unhealthy ones.
    pub fn select_server(&self, requested_host: &str) -> Result<BackendServer, ProxyError> {
        let candidates = self.resolve_candidates(requested_host);
        if candidates.is_empty() {
            return Err(ProxyError::NoAvailableBackend);
        }

        let cfg = self.config.load();

        if cfg.routing.fallback_enabled {
            // First pass: try healthy servers
            for srv in &candidates {
                if srv.is_healthy.load(Ordering::Relaxed) {
                    return Ok(srv.clone());
                }
            }

            // Second pass: if all are marked unhealthy, attempt first anyway
            warn!(
                "All candidate backend servers are marked unhealthy; attempting primary fallback"
            );
            Ok(candidates[0].clone())
        } else {
            Ok(candidates[0].clone())
        }
    }

    /// Retrieves a specific backend server by its registered name.
    pub fn get_server(&self, name: &str) -> Option<BackendServer> {
        self.servers.get(name).map(|s| s.clone())
    }

    /// Returns a list of all registered backend servers.
    pub fn all_servers(&self) -> Vec<BackendServer> {
        self.servers.iter().map(|s| s.clone()).collect()
    }
}

/// Evacuates all online players from removed servers to an available fallback server.
pub fn evacuate_removed_servers(
    removed_servers: &[String],
    router: &Router,
    registry: &crate::registry::SessionRegistry,
) {
    evacuate_removed_servers_i18n(removed_servers, router, registry, None);
}

/// Evacuates all online players from removed servers using an optional shared [`crate::i18n::I18nCatalog`].
pub fn evacuate_removed_servers_i18n(
    removed_servers: &[String],
    router: &Router,
    registry: &crate::registry::SessionRegistry,
    i18n: Option<&crate::i18n::I18nCatalog>,
) {
    if removed_servers.is_empty() {
        return;
    }

    let fallback_i18n;
    let i18n = match i18n {
        Some(cat) => cat,
        None => {
            fallback_i18n = crate::i18n::I18nCatalog::from_config(router.config().clone());
            &fallback_i18n
        }
    };

    let cfg = router.config().load();
    let ordered_try: Vec<BackendServer> = cfg
        .routing
        .try_servers
        .iter()
        .filter(|name| !removed_servers.contains(*name))
        .filter_map(|name| router.get_server(name))
        .filter(|s| !s.restricted)
        .collect();
    let fallback_dest = ordered_try
        .iter()
        .find(|s| s.is_healthy.load(Ordering::Relaxed))
        .map(|s| s.name.clone())
        .or_else(|| {
            router
                .all_servers()
                .into_iter()
                .find(|s| {
                    !removed_servers.contains(&s.name)
                        && !s.restricted
                        && s.is_healthy.load(Ordering::Relaxed)
                })
                .map(|s| s.name)
        })
        .or_else(|| ordered_try.first().map(|s| s.name.clone()))
        .or_else(|| {
            router
                .all_servers()
                .into_iter()
                .find(|s| !removed_servers.contains(&s.name) && !s.restricted)
                .map(|s| s.name)
        });

    for srv_name in removed_servers {
        let players = registry.players_on_server(srv_name);
        for player in players {
            let player_locale = registry.get_locale(&player.uuid);
            if let Some(ref dest) = fallback_dest {
                tracing::info!(
                    player = %player.username,
                    from = %srv_name,
                    to = %dest,
                    "Evacuating player from removed server to fallback server"
                );
                let msg = crate::text_component::TextComponent::styled(
                    "yellow",
                    &i18n.tr(
                        player_locale.as_deref(),
                        "error.server-removed-reconnecting",
                        &[("server", srv_name), ("target", dest)],
                    ),
                );
                registry.send_to_username(
                    &player.username,
                    crate::registry::PlayerSessionEvent::SendMessage(msg),
                );
                registry.send_to_username(
                    &player.username,
                    crate::registry::PlayerSessionEvent::SwitchServer(dest.clone()),
                );
            } else {
                tracing::warn!(
                    player = %player.username,
                    from = %srv_name,
                    "Evacuating player from removed server but no fallback server available; disconnecting"
                );
                let kick_msg = crate::text_component::TextComponent::styled(
                    "red",
                    &i18n.tr(
                        player_locale.as_deref(),
                        "error.server-removed-no-fallback",
                        &[],
                    ),
                );
                registry.send_to_username(
                    &player.username,
                    crate::registry::PlayerSessionEvent::Kick(kick_msg),
                );
            }
        }
    }
}
