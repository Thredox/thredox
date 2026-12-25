#![allow(dead_code)]

use arc_swap::ArcSwap;
use mc_config::{ProxyConfig, RoutingConfig, ServerConfig};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

pub fn dist_wasm_path(file_name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins-examples/dist")
        .join(file_name)
}

pub fn make_test_config(
    servers: HashMap<String, ServerConfig>,
    try_servers: Vec<String>,
) -> Arc<ArcSwap<ProxyConfig>> {
    Arc::new(ArcSwap::from_pointee(ProxyConfig {
        servers,
        routing: RoutingConfig {
            try_servers,
            ..Default::default()
        },
        ..Default::default()
    }))
}

#[allow(clippy::too_many_arguments)]
pub async fn run_play_bridge(
    config: Arc<ArcSwap<ProxyConfig>>,
    router: Arc<mc_proxy_core::router::Router>,
    registry: Arc<mc_proxy_core::registry::SessionRegistry>,
    event_bus: Arc<mc_proxy_core::event::EventBus>,
    command_engine: Arc<mc_proxy_core::command::CommandEngine>,
    plugin_message_handler: Arc<mc_proxy_core::plugin_messaging::PluginMessageHandler>,
    plugin_manager: Arc<mc_proxy_core::plugin::PluginManager>,
    config_manager: Option<Arc<mc_config::ConfigManager>>,
    rsa_key: Arc<mc_protocol::RsaKeyManager>,
    mojang: Arc<mc_proxy_core::mojang::MojangClient>,
    client_framed: &mut tokio_util::codec::Framed<
        mc_proxy_core::crypto_stream::DynamicStream<tokio::net::TcpStream>,
        mc_protocol::MinecraftCodec,
    >,
    backend_framed: &mut tokio_util::codec::Framed<
        tokio::net::TcpStream,
        mc_protocol::MinecraftCodec,
    >,
    ctx: mc_proxy_core::session::play_phase::BridgeContext<'_>,
    session_rx: tokio::sync::mpsc::Receiver<mc_proxy_core::registry::PlayerSessionEvent>,
) -> Result<(), mc_proxy_core::error::ProxyError> {
    let rate_limiter = {
        let cfg_snap = config.load();
        Arc::new(mc_security::IpRateLimiter::new(
            cfg_snap.security.rate_limit_per_second,
            cfg_snap.security.rate_limit_burst,
        ))
    };
    let mut session_handler = mc_proxy_core::session::SessionHandler::new(
        config,
        router,
        registry,
        rsa_key,
        mojang,
        event_bus,
        plugin_manager,
        config_manager,
    )
    .with_i18n(command_engine.i18n().clone())
    .with_rate_limiter(rate_limiter);
    session_handler.command_engine = command_engine;
    session_handler.plugin_message_handler = plugin_message_handler;
    mc_proxy_core::session::play_phase::run_play_bridge_with_handler(
        Arc::new(session_handler),
        client_framed,
        backend_framed,
        ctx,
        session_rx,
    )
    .await
}
