pub mod command_parser;
pub mod config_phase;
pub mod forge;
pub mod handshake;
pub mod limiter;
pub mod login;
pub mod packet_builders;
pub mod play_phase;
pub(crate) mod resource_pack;
pub mod state_tracker;
pub mod status;
pub mod status_cache;
pub mod switch;

pub use command_parser::{
    clean_kick_text, extract_session_command_last_seen_offset, parse_command,
    parse_command_detailed, parse_command_detailed_default, parse_port_from_addr, ParsedCommand,
};
pub use limiter::ConnectionPacketLimiter;
pub use login::{BackendLoginParams, BackendLoginPhase};
pub use packet_builders::{
    bridge_server_data_packet, create_actionbar_packet, create_clear_titles_packet,
    create_disconnect_packet, create_disconnect_packet_json, create_disconnect_packet_raw_json,
    create_legacy_player_remove_packet, create_player_remove_packet, create_players_remove_packet,
    create_respawn_from_join_game, create_respawn_packet, create_system_chat_packet,
    create_system_chat_packet_json, create_title_subtitle_packet, create_title_text_packet,
    create_title_times_packet, decode_serverbound_brand_payload, encode_registered_channels_packet,
    encode_serverbound_brand_packet, encode_serverbound_client_settings,
    flip_legacy_joingame_dimension, flip_legacy_respawn_dimension, parse_client_settings_full,
    parse_client_settings_locale, track_client_settings_packet, track_client_settings_with_event,
    track_serverbound_brand_and_channels, ParsedClientSettings,
};
pub use play_phase::serverbound::signed_chat::{
    build_chat_acknowledgement, parse_serverbound_player_chat, ChatSessionTracker,
    ParsedPlayerChat, SignedChatDecision, SignedChatGuard, SignedChatPolicy,
};
pub use play_phase::track_clientbound_play_packet;
pub use switch::SwitchParams;

use crate::command::CommandEngine;
use crate::error::ProxyError;
use crate::i18n::I18nCatalog;
use crate::mojang::MojangClient;
use crate::plugin_messaging::PluginMessageHandler;
use crate::registry::SessionRegistry;
use crate::router::Router;
use arc_swap::ArcSwap;
use mc_config::ProxyConfig;
use mc_protocol::RsaKeyManager;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpStream;

pub struct SessionHandler {
    pub config: Arc<ArcSwap<ProxyConfig>>,
    pub router: Arc<Router>,
    pub registry: Arc<SessionRegistry>,
    pub rsa_key: Arc<RsaKeyManager>,
    pub mojang: Arc<MojangClient>,
    pub command_engine: Arc<CommandEngine>,
    pub plugin_message_handler: Arc<PluginMessageHandler>,
    pub event_bus: Arc<crate::event::EventBus>,
    pub plugin_manager: Arc<crate::plugin::PluginManager>,
    pub config_manager: Option<Arc<mc_config::ConfigManager>>,
    pub i18n: Arc<I18nCatalog>,
    pub status_cache: Arc<status::StatusJsonCache>,
    pub login_rate_limiter: Arc<mc_security::LoginRateLimiter>,
    pub rate_limiter: Arc<mc_security::IpRateLimiter>,
    pub limbo_manager: Arc<crate::limbo::LimboManager>,
    pub shutdown_tx: tokio::sync::watch::Sender<bool>,
    pub proxy_session_id: uuid::Uuid,
}

impl SessionHandler {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: Arc<ArcSwap<ProxyConfig>>,
        router: Arc<Router>,
        registry: Arc<SessionRegistry>,
        rsa_key: Arc<RsaKeyManager>,
        mojang: Arc<MojangClient>,
        event_bus: Arc<crate::event::EventBus>,
        plugin_manager: Arc<crate::plugin::PluginManager>,
        config_manager: Option<Arc<mc_config::ConfigManager>>,
    ) -> Self {
        let i18n = Arc::new(I18nCatalog::from_config(config.clone()));
        let command_engine = Arc::new(
            CommandEngine::new(
                config.clone(),
                router.clone(),
                registry.clone(),
                plugin_manager.clone(),
            )
            .with_i18n(i18n.clone()),
        );
        let plugin_message_handler =
            Arc::new(PluginMessageHandler::new(router.clone(), registry.clone()));
        let rate_limiter = {
            let cfg_snap = config.load();
            Arc::new(mc_security::IpRateLimiter::new(
                cfg_snap.security.rate_limit_per_second,
                cfg_snap.security.rate_limit_burst,
            ))
        };
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        Self {
            config,
            router,
            registry,
            rsa_key,
            mojang,
            command_engine,
            plugin_message_handler,
            event_bus,
            plugin_manager,
            config_manager,
            i18n,
            status_cache: Arc::new(status::StatusJsonCache::new()),
            login_rate_limiter: Arc::new(mc_security::LoginRateLimiter::new()),
            rate_limiter,
            limbo_manager: Arc::new(crate::limbo::LimboManager::new()),
            shutdown_tx,
            proxy_session_id: uuid::Uuid::new_v4(),
        }
    }

    fn rebuild_command_engine(&mut self) {
        self.command_engine = Arc::new(
            CommandEngine::new(
                self.config.clone(),
                self.router.clone(),
                self.registry.clone(),
                self.plugin_manager.clone(),
            )
            .with_i18n(self.i18n.clone())
            .with_limbo_manager(self.limbo_manager.clone()),
        );
    }

    pub fn with_limbo_manager(mut self, limbo_manager: Arc<crate::limbo::LimboManager>) -> Self {
        self.limbo_manager = limbo_manager;
        self.rebuild_command_engine();
        self
    }

    pub fn with_i18n(mut self, i18n: Arc<I18nCatalog>) -> Self {
        self.i18n = i18n;
        self.rebuild_command_engine();
        self
    }

    pub fn with_rate_limiter(mut self, rate_limiter: Arc<mc_security::IpRateLimiter>) -> Self {
        self.rate_limiter = rate_limiter;
        self
    }

    pub fn with_shutdown_tx(mut self, shutdown_tx: tokio::sync::watch::Sender<bool>) -> Self {
        self.shutdown_tx = shutdown_tx;
        self
    }

    pub fn with_proxy_session_id(mut self, proxy_session_id: uuid::Uuid) -> Self {
        self.proxy_session_id = proxy_session_id;
        self
    }

    /// Triggers graceful shutdown across the owning `ProxyServer` listener and background tasks.
    pub fn trigger_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Evaluates whether a player may self-connect or fail over to `server`.
    pub fn can_player_access_server(
        &self,
        uuid: uuid::Uuid,
        username: &str,
        protocol_version: i32,
        server: &crate::router::BackendServer,
    ) -> bool {
        if !server.restricted {
            return true;
        }
        let cfg = self.config.load();
        let source = crate::permissions::CommandSource::Player {
            uuid,
            username: username.to_string(),
            current_server: String::new(),
            protocol_version,
        };
        self.plugin_manager.permission_manager().can_access_server(
            &source,
            &server.name,
            server.restricted,
            &cfg,
        )
    }

    /// Non-blocking async variant of [`Self::can_player_access_server`].
    pub async fn can_player_access_server_async(
        &self,
        uuid: uuid::Uuid,
        username: &str,
        protocol_version: i32,
        server: &crate::router::BackendServer,
    ) -> bool {
        if !server.restricted {
            return true;
        }
        let cfg = self.config.load();
        let source = crate::permissions::CommandSource::Player {
            uuid,
            username: username.to_string(),
            current_server: String::new(),
            protocol_version,
        };
        self.plugin_manager
            .permission_manager()
            .can_access_server_async(&source, &server.name, server.restricted, &cfg)
            .await
    }

    /// Primary entry point for an accepted client TCP connection.
    pub async fn handle_connection(
        self: Arc<Self>,
        client_stream: TcpStream,
        client_addr: SocketAddr,
    ) -> Result<(), ProxyError> {
        handshake::handle_handshake(self, client_stream, client_addr).await
    }

    pub async fn login_to_backend(
        &self,
        backend_framed: &mut tokio_util::codec::Framed<TcpStream, mc_protocol::MinecraftCodec>,
        params: BackendLoginParams<'_>,
    ) -> Result<(), ProxyError> {
        login::login_to_backend_stream(&self.config, backend_framed, params).await
    }
}
