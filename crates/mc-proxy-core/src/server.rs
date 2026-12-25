use crate::error::ProxyError;
use crate::event::EventBus;
use crate::i18n::I18nCatalog;
use crate::mojang::MojangClient;
use crate::plugin::PluginManager;
use crate::registry::SessionRegistry;
use crate::router::Router;
use crate::scheduler::Scheduler;
use crate::session::SessionHandler;
use arc_swap::ArcSwap;
use mc_config::ProxyConfig;
use mc_protocol::RsaKeyManager;
use mc_security::{IpConnectionTracker, IpRateLimiter};
use socket2::{Domain, Socket, Type};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};
use tracing::instrument::WithSubscriber;
use tracing::{debug, info, warn};

const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
const DEFAULT_HAPROXY_HANDSHAKE_CONCURRENCY: usize = 4096;

/// Validates that `bytes` is a PNG image whose IHDR header declares exact 64x64 dimensions.
pub fn validate_server_icon_png(bytes: &[u8]) -> Result<(u32, u32), &'static str> {
    if bytes.len() < 24 || bytes[..8] != PNG_SIGNATURE {
        return Err("invalid PNG magic header");
    }
    let ihdr_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if ihdr_len != 13 || &bytes[12..16] != b"IHDR" {
        return Err("missing or malformed IHDR chunk");
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width != 64 || height != 64 {
        return Err("server-icon.png must be exactly 64x64 pixels");
    }
    Ok((width, height))
}

/// Loads and validates `server-icon.png` from `base_dir`, returning a data URI if valid.
pub fn load_validated_server_icon(base_dir: &std::path::Path) -> Option<String> {
    let icon_path = base_dir.join("server-icon.png");
    if !icon_path.exists() {
        return None;
    }
    match std::fs::read(&icon_path) {
        Ok(icon_bytes) => match validate_server_icon_png(&icon_bytes) {
            Ok(_) => {
                use base64::Engine;
                let b64 = base64::engine::general_purpose::STANDARD.encode(&icon_bytes);
                Some(format!("data:image/png;base64,{b64}"))
            }
            Err(reason) => {
                tracing::warn!(
                    path = %icon_path.display(),
                    reason = reason,
                    size = icon_bytes.len(),
                    "Rejecting invalid server-icon.png (must be a valid 64x64 PNG)"
                );
                None
            }
        },
        Err(e) => {
            tracing::warn!(
                path = %icon_path.display(),
                error = %e,
                "Failed reading server-icon.png"
            );
            None
        }
    }
}

/// Applies validated `server-icon.png` from `base_dir` when `status.favicon` is unset.
pub fn apply_server_icon_to_config(config: &Arc<ArcSwap<ProxyConfig>>, base_dir: &std::path::Path) {
    let current_cfg = config.load();
    if current_cfg.status.favicon.is_some() {
        return;
    }
    if let Some(favicon_uri) = load_validated_server_icon(base_dir) {
        let mut updated = (**current_cfg).clone();
        updated.status.favicon = Some(favicon_uri);
        config.store(Arc::new(updated));
    }
}

/// Hot-reloads configuration from `cm` and re-validates/applies `server-icon.png`.
/// Always stores a fresh `Arc<ProxyConfig>` so `StatusJsonCache` rebuilds cleanly.
pub fn reload_config_with_icon(
    cm: &mc_config::ConfigManager,
    base_dir: &std::path::Path,
) -> Result<Arc<ProxyConfig>, mc_config::ConfigError> {
    cm.reload()?;
    apply_server_icon_to_config(&cm.arc_swap(), base_dir);
    Ok(cm.get())
}

pub struct ProxyServer {
    config: Arc<ArcSwap<ProxyConfig>>,
    router: Arc<Router>,
    registry: Arc<SessionRegistry>,
    rate_limiter: Arc<IpRateLimiter>,
    connection_tracker: Arc<IpConnectionTracker>,
    rsa_key: Arc<RsaKeyManager>,
    mojang: Arc<MojangClient>,
    event_bus: Arc<EventBus>,
    scheduler: Arc<Scheduler>,
    plugin_manager: Arc<PluginManager>,
    wasm_manager: Arc<crate::wasm_plugin::WasmPluginManager>,
    wasm_ready_rx: watch::Receiver<bool>,
    config_manager: Option<Arc<mc_config::ConfigManager>>,
    i18n: Arc<I18nCatalog>,
    limbo_manager: Arc<crate::limbo::LimboManager>,
    shutdown_tx: watch::Sender<bool>,
    haproxy_handshake_semaphore: Arc<Semaphore>,
    proxy_session_id: uuid::Uuid,
}

impl ProxyServer {
    pub fn new(
        config: Arc<ArcSwap<ProxyConfig>>,
        router: Arc<Router>,
        registry: Arc<SessionRegistry>,
        mojang: Arc<MojangClient>,
    ) -> Result<Self, ProxyError> {
        Self::new_in_dir(
            config,
            router,
            registry,
            mojang,
            std::path::PathBuf::from("."),
        )
    }

    pub fn new_in_dir(
        config: Arc<ArcSwap<ProxyConfig>>,
        router: Arc<Router>,
        registry: Arc<SessionRegistry>,
        mojang: Arc<MojangClient>,
        base_dir: std::path::PathBuf,
    ) -> Result<Self, ProxyError> {
        let current_cfg = config.load();
        let rate_limiter = Arc::new(IpRateLimiter::new(
            current_cfg.security.rate_limit_per_second,
            current_cfg.security.rate_limit_burst,
        ));

        // Start eviction task for idle IP rate limit buckets to prevent memory leaks
        rate_limiter
            .clone()
            .spawn_eviction_task(Duration::from_secs(60), Duration::from_secs(300));

        let connection_tracker = Arc::new(IpConnectionTracker::new());
        let rsa_key = Arc::new(RsaKeyManager::generate()?);

        // Auto-load and validate 64x64 server-icon.png if present in base directory and favicon not explicitly configured
        apply_server_icon_to_config(&config, &base_dir);

        let event_bus = Arc::new(EventBus::new());
        let scheduler = Arc::new(Scheduler::new());
        let plugin_manager = Arc::new(PluginManager::new(event_bus.clone(), scheduler.clone()));
        let limbo_manager = Arc::new(crate::limbo::LimboManager::new());
        let plugins_dir = {
            let trimmed = current_cfg.plugins.directory.trim();
            let p = if trimmed.is_empty() {
                std::path::Path::new("plugins")
            } else {
                std::path::Path::new(trimmed)
            };
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                base_dir.join(p)
            }
        };
        let wasm_manager = Arc::new(crate::wasm_plugin::WasmPluginManager::new(
            plugins_dir,
            registry.clone(),
            router.clone(),
            event_bus.clone(),
            scheduler.clone(),
        ));
        wasm_manager.set_limbo_manager(limbo_manager.clone());
        wasm_manager.hook_limbo();

        let i18n = Arc::new(I18nCatalog::new(config.clone(), base_dir.clone()));

        let (wasm_ready_tx, wasm_ready_rx) = watch::channel(false);
        {
            let p_mgr = plugin_manager.clone();
            let w_mgr = wasm_manager.clone();
            tokio::spawn(async move {
                p_mgr.set_wasm_manager(w_mgr.clone());
                let loaded_count = w_mgr.load_plugins().await;
                if loaded_count > 0 {
                    w_mgr.hook_event_bus().await;
                }
                let _ = wasm_ready_tx.send(true);
            });
        }

        let (shutdown_tx, _) = watch::channel(false);

        Ok(Self {
            config,
            router,
            registry,
            rate_limiter,
            connection_tracker,
            rsa_key,
            mojang,
            event_bus,
            scheduler,
            plugin_manager,
            wasm_manager,
            wasm_ready_rx,
            config_manager: None,
            i18n,
            limbo_manager,
            shutdown_tx,
            haproxy_handshake_semaphore: Arc::new(Semaphore::new(
                DEFAULT_HAPROXY_HANDSHAKE_CONCURRENCY,
            )),
            proxy_session_id: uuid::Uuid::new_v4(),
        })
    }

    /// Overrides the global maximum concurrent HAProxy header readers allowed simultaneously.
    pub fn with_haproxy_handshake_limit(mut self, max_concurrent: usize) -> Self {
        self.haproxy_handshake_semaphore = Arc::new(Semaphore::new(max_concurrent.max(1)));
        self
    }

    pub async fn wait_plugins_ready(&self) {
        let mut rx = self.wasm_ready_rx.clone();
        if !*rx.borrow() {
            let _ = rx.wait_for(|v| *v).await;
        }
    }

    pub fn with_config_manager(mut self, config_manager: Arc<mc_config::ConfigManager>) -> Self {
        self.config_manager = Some(config_manager);
        self
    }

    /// Attaches an external shutdown channel shared with CLI console and OS signal handlers.
    pub fn with_shutdown_sender(mut self, shutdown_tx: watch::Sender<bool>) -> Self {
        self.shutdown_tx = shutdown_tx;
        self
    }

    /// Returns a handle to the proxy shutdown sender.
    pub fn shutdown_sender(&self) -> &watch::Sender<bool> {
        &self.shutdown_tx
    }

    pub fn event_bus(&self) -> &Arc<EventBus> {
        &self.event_bus
    }

    pub fn scheduler(&self) -> &Arc<Scheduler> {
        &self.scheduler
    }

    pub fn plugin_manager(&self) -> &Arc<PluginManager> {
        &self.plugin_manager
    }

    pub fn wasm_manager(&self) -> &Arc<crate::wasm_plugin::WasmPluginManager> {
        &self.wasm_manager
    }

    pub fn i18n(&self) -> &Arc<I18nCatalog> {
        &self.i18n
    }

    pub fn limbo_manager(&self) -> &Arc<crate::limbo::LimboManager> {
        &self.limbo_manager
    }

    pub fn rate_limiter(&self) -> &Arc<IpRateLimiter> {
        &self.rate_limiter
    }

    /// Creates and configures a non-blocking TCP listener using `socket2` optimizations.
    pub fn create_listener(
        addr: SocketAddr,
        config: &ProxyConfig,
    ) -> Result<TcpListener, ProxyError> {
        let domain = match addr {
            SocketAddr::V4(_) => Domain::IPV4,
            SocketAddr::V6(_) => Domain::IPV6,
        };

        let socket = Socket::new(domain, Type::STREAM, None)?;
        socket.set_reuse_address(true)?;

        #[cfg(all(unix, not(target_os = "solaris")))]
        if config.enable_reuse_port {
            let _ = socket.set_reuse_port(true);
        }

        #[cfg(not(target_os = "linux"))]
        if config.tcp_fast_open {
            tracing::debug!(
                "TCP Fast Open is enabled in config but only supported on Linux kernel"
            );
        }

        socket.set_nonblocking(true)?;
        socket.set_tcp_nodelay(true)?;
        socket.bind(&addr.into())?;
        #[cfg(windows)]
        socket.listen(i32::MAX)?;
        #[cfg(not(windows))]
        socket.listen(4096)?;

        let std_listener: std::net::TcpListener = socket.into();
        #[cfg(target_os = "linux")]
        if config.tcp_fast_open {
            match std_listener.try_clone() {
                Ok(cloned) => {
                    if let Err(err) = tokio_tfo::TfoListener::from_std(cloned) {
                        tracing::warn!(
                            error = %err,
                            "Failed to enable TCP_FASTOPEN on listener socket"
                        );
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        "Failed to clone listener socket for TCP_FASTOPEN configuration"
                    );
                }
            }
        }
        let tokio_listener = TcpListener::from_std(std_listener)?;
        Ok(tokio_listener)
    }

    /// Primary server event loop: accepts incoming TCP connections, validates limits,
    /// and spawns asynchronous session tasks.
    pub async fn run(
        &self,
        listener: TcpListener,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> Result<(), ProxyError> {
        self.wait_plugins_ready().await;
        if self.event_bus.has_listeners() {
            let mut init_ev = crate::event::ProxyEvent::ProxyInitialize;
            self.event_bus.post(&mut init_ev).await;
        }

        let session_handler = Arc::new(
            SessionHandler::new(
                self.config.clone(),
                self.router.clone(),
                self.registry.clone(),
                self.rsa_key.clone(),
                self.mojang.clone(),
                self.event_bus.clone(),
                self.plugin_manager.clone(),
                self.config_manager.clone(),
            )
            .with_i18n(self.i18n.clone())
            .with_limbo_manager(self.limbo_manager.clone())
            .with_rate_limiter(self.rate_limiter.clone())
            .with_shutdown_tx(self.shutdown_tx.clone())
            .with_proxy_session_id(self.proxy_session_id),
        );

        let local_addr = listener.local_addr()?;
        info!(bind_addr = %local_addr, "Proxy server listening for incoming Minecraft connections");
        let mut internal_shutdown_rx = self.shutdown_tx.subscribe();

        loop {
            tokio::select! {
                biased;
                _ = wait_for_shutdown_signal(&mut shutdown_rx, &mut internal_shutdown_rx) => {
                    info!("Graceful shutdown signal received by proxy listener; stopping accept loop");
                    if self.event_bus.has_listeners() {
                        let mut shut_ev = crate::event::ProxyEvent::ProxyShutdown;
                        self.event_bus.post(&mut shut_ev).await;
                    }
                    self.plugin_manager.shutdown_plugins().await;
                    self.scheduler.cancel_all().await;
                    break;
                }
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((mut stream, mut client_addr)) => {
                            metrics::counter!("connections_total").increment(1);

                            let cfg_snap = self.config.load();
                            let max_per_ip = cfg_snap.security.max_connections_per_ip;
                            let haproxy_enabled = cfg_snap.haproxy_protocol;
                            let haproxy_trusted_proxies = cfg_snap.haproxy_trusted_proxies.clone();
                            let haproxy_timeout = Duration::from_secs(
                                cfg_snap.security.handshake_timeout_secs.max(1),
                            );
                            drop(cfg_snap);

                            if haproxy_enabled {
                                if !crate::haproxy::is_trusted_haproxy_peer(
                                    client_addr.ip(),
                                    &haproxy_trusted_proxies,
                                ) {
                                    debug!(
                                        peer = %client_addr.ip(),
                                        "Rejected HAProxy connection from untrusted peer IP"
                                    );
                                    drop(stream);
                                    continue;
                                }

                                // Bound concurrent HAProxy header readers globally rather than
                                // throttling the load-balancer peer IP via max_connections_per_ip.
                                let Ok(handshake_permit) =
                                    self.haproxy_handshake_semaphore.clone().try_acquire_owned()
                                else {
                                    debug!(
                                        peer = %client_addr.ip(),
                                        "Global HAProxy handshake concurrency quota exceeded; dropping"
                                    );
                                    drop(stream);
                                    continue;
                                };
                                let rate_limiter = self.rate_limiter.clone();
                                let connection_tracker = self.connection_tracker.clone();
                                let handler = session_handler.clone();
                                tokio::spawn(
                                    async move {
                                        let header_res = tokio::time::timeout(
                                            haproxy_timeout,
                                            crate::haproxy::read_haproxy_header(&mut stream),
                                        )
                                        .await;
                                        drop(handshake_permit);

                                        match header_res {
                                            Ok(Ok(Some(real_addr))) => client_addr = real_addr,
                                            Ok(Ok(None)) => {}
                                            Ok(Err(e)) => {
                                                debug!(peer = %client_addr, error = %e, "Invalid or truncated HAProxy header; dropping connection");
                                                drop(stream);
                                                return;
                                            }
                                            Err(_) => {
                                                debug!(peer = %client_addr, timeout_secs = haproxy_timeout.as_secs(), "HAProxy header read timed out; dropping connection");
                                                drop(stream);
                                                return;
                                            }
                                        }

                                        let Some(guard) = check_and_acquire_session(
                                            client_addr,
                                            &rate_limiter,
                                            &connection_tracker,
                                            max_per_ip,
                                        ) else {
                                            drop(stream);
                                            return;
                                        };
                                        let _connection_guard = guard;
                                        if let Err(e) =
                                            handler.handle_connection(stream, client_addr).await
                                        {
                                            debug!(client_addr = %client_addr, error = %e, "Session ended");
                                        }
                                    }
                                    .with_current_subscriber(),
                                );
                            } else {
                                let Some(guard) = check_and_acquire_session(
                                    client_addr,
                                    &self.rate_limiter,
                                    &self.connection_tracker,
                                    max_per_ip,
                                ) else {
                                    drop(stream);
                                    continue;
                                };

                                let handler = session_handler.clone();
                                tokio::spawn(
                                    async move {
                                        let _connection_guard = guard;
                                        if let Err(e) =
                                            handler.handle_connection(stream, client_addr).await
                                        {
                                            debug!(client_addr = %client_addr, error = %e, "Session ended");
                                        }
                                    }
                                    .with_current_subscriber(),
                                );
                            }
                        }
                        Err(e) => {
                            warn!(error = %e, "Error accepting TCP connection");
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

async fn wait_for_shutdown_signal(
    external_rx: &mut watch::Receiver<bool>,
    internal_rx: &mut watch::Receiver<bool>,
) {
    tokio::select! {
        _ = external_rx.wait_for(|v| *v) => {}
        _ = internal_rx.wait_for(|v| *v) => {}
    }
}

fn check_and_acquire_session(
    client_addr: SocketAddr,
    rate_limiter: &IpRateLimiter,
    connection_tracker: &IpConnectionTracker,
    max_per_ip: u32,
) -> Option<mc_security::ConnectionGuard> {
    let ip = client_addr.ip();
    if let Err(e) = rate_limiter.check(ip) {
        debug!(ip = %ip, error = %e, "Rate limit exceeded; dropping connection");
        metrics::counter!("rate_limited_connections_total").increment(1);
        return None;
    }

    match connection_tracker.acquire(ip, max_per_ip) {
        Ok(guard) => Some(guard),
        Err(e) => {
            debug!(ip = %ip, error = %e, "Max concurrent connections exceeded; dropping");
            None
        }
    }
}
