pub mod clientbound;
pub mod events;
pub(super) mod midplay_config;
pub mod serverbound;

pub use clientbound::track_clientbound_play_packet;
pub use serverbound::{
    generate_tab_completions, generate_tab_completions_for_source,
    generate_tab_completions_for_source_async,
};

use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::registry::PlayerSessionEvent;
use crate::router::BackendServer;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{ConnectionPacketLimiter, SessionHandler};
use bytes::Bytes;
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{ConnectionState, MinecraftCodec, PacketRegistry, RawPacket};
use std::collections::{HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use tracing::warn;

pub struct BridgeContext<'a> {
    pub current_server: &'a mut BackendServer,
    pub profile: &'a PlayerProfile,
    pub client_addr: SocketAddr,
    pub protocol_version: i32,
    pub is_switching: Arc<AtomicBool>,
    pub tracker: &'a SessionStateTracker,
    pub forge_token: Option<String>,
}

#[derive(Clone)]
pub(super) struct CachedPlayInterceptSets {
    pub(super) play_intercept: Arc<HashSet<i32>>,
    pub(super) init_config_intercept: Arc<HashSet<i32>>,
    pub(super) legacy_client_intercept: Option<Arc<HashSet<i32>>>,
}

pub(super) fn get_cached_play_intercept_sets(protocol_version: i32) -> CachedPlayInterceptSets {
    static CACHE: std::sync::OnceLock<dashmap::DashMap<i32, CachedPlayInterceptSets>> =
        std::sync::OnceLock::new();
    let map = CACHE.get_or_init(dashmap::DashMap::new);
    if let Some(existing) = map.get(&protocol_version) {
        return existing.clone();
    }

    let cb_bundle = PacketRegistry::clientbound_bundle_delimiter(protocol_version);
    let mut intercept_ids = HashSet::new();
    intercept_ids.insert(PacketRegistry::clientbound_disconnect_for_state(
        ConnectionState::Play,
        protocol_version,
    ));
    intercept_ids.insert(PacketRegistry::clientbound_keepalive(protocol_version));
    intercept_ids.insert(PacketRegistry::clientbound_plugin_message(protocol_version));
    if let Some(id) = PacketRegistry::clientbound_declare_commands(protocol_version) {
        intercept_ids.insert(id);
    }
    if let Some(id) = cb_bundle {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_bossbar(protocol_version) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_resource_pack_push(protocol_version, false) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_resource_pack_pop(protocol_version, false) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_header_and_footer(protocol_version) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_cookie_request(protocol_version, false) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_store_cookie(protocol_version, false) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_transfer(protocol_version, false) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_server_links(protocol_version, false) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_custom_report_details(protocol_version, false) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_server_data(protocol_version) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_post_effects(protocol_version, false) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_player_chat_completion(protocol_version) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_dialog_clear_for_state(protocol_version, false) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_dialog_show_for_state(protocol_version, false) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_start_configuration(protocol_version) {
        intercept_ids.insert(id);
    }

    intercept_ids.insert(PacketRegistry::clientbound_player_remove(protocol_version));
    if protocol_version >= 761 {
        intercept_ids.insert(PacketRegistry::clientbound_player_info_update(
            protocol_version,
        ));
    }

    if let Some(id) = PacketRegistry::clientbound_scoreboard_objective(protocol_version) {
        intercept_ids.insert(id);
    }
    if let Some(id) = PacketRegistry::clientbound_scoreboard_teams(protocol_version) {
        intercept_ids.insert(id);
    }
    if protocol_version < 764 {
        intercept_ids.insert(PacketRegistry::clientbound_game_join(protocol_version));
    }

    let legacy_client_intercept = if protocol_version < 764 {
        let mut client_intercept_ids = HashSet::new();
        client_intercept_ids.insert(PacketRegistry::serverbound_client_settings(
            protocol_version,
        ));
        Some(Arc::new(client_intercept_ids))
    } else {
        None
    };

    let mut init_intercept = intercept_ids.clone();
    init_intercept.insert(PacketRegistry::clientbound_game_join(protocol_version));
    if protocol_version >= 764 {
        init_intercept.insert(PacketRegistry::clientbound_finish_configuration(
            protocol_version,
        ));
        if let Some(kp_id) = PacketRegistry::clientbound_select_known_packs(protocol_version) {
            init_intercept.insert(kp_id);
        }
        init_intercept.insert(PacketRegistry::clientbound_active_features(
            protocol_version,
        ));
        init_intercept.insert(PacketRegistry::clientbound_registry_data(protocol_version));
        init_intercept.insert(PacketRegistry::clientbound_update_tags_config(
            protocol_version,
        ));
        init_intercept.insert(PacketRegistry::clientbound_config_plugin_message(
            protocol_version,
        ));
        init_intercept.insert(PacketRegistry::clientbound_config_keepalive(
            protocol_version,
        ));
        init_intercept.insert(PacketRegistry::clientbound_config_ping(protocol_version));
        init_intercept.insert(PacketRegistry::clientbound_disconnect_for_state(
            ConnectionState::Configuration,
            protocol_version,
        ));
        if let Some(ck_id) = PacketRegistry::clientbound_cookie_request(protocol_version, true) {
            init_intercept.insert(ck_id);
        }
        for opt_id in [
            PacketRegistry::clientbound_resource_pack_push(protocol_version, true),
            PacketRegistry::clientbound_resource_pack_pop(protocol_version, true),
            PacketRegistry::clientbound_store_cookie(protocol_version, true),
            PacketRegistry::clientbound_server_links(protocol_version, true),
            PacketRegistry::clientbound_transfer(protocol_version, true),
            PacketRegistry::clientbound_custom_report_details(protocol_version, true),
            PacketRegistry::clientbound_post_effects(protocol_version, true),
            PacketRegistry::clientbound_dialog_clear_for_state(protocol_version, true),
            PacketRegistry::clientbound_dialog_show_for_state(protocol_version, true),
            PacketRegistry::clientbound_code_of_conduct(protocol_version),
        ]
        .into_iter()
        .flatten()
        {
            init_intercept.insert(opt_id);
        }
    }

    let entry = CachedPlayInterceptSets {
        play_intercept: Arc::new(intercept_ids),
        init_config_intercept: Arc::new(init_intercept),
        legacy_client_intercept,
    };
    map.insert(protocol_version, entry.clone());
    entry
}

/// Maximum number of proxy-originated packets buffered while a client is inside a bundle or configuration phase.
pub const MAX_PENDING_PROXY_PACKETS: usize = 256;

pub(super) struct BundleState {
    pub(super) cb_bundle: Option<i32>,
    pub(super) in_bundle: bool,
    pub(super) in_config: bool,
    pub(super) pending_proxy_packets: VecDeque<RawPacket>,
}

impl BundleState {
    pub(super) fn new(cb_bundle: Option<i32>, in_config: bool) -> Self {
        Self {
            cb_bundle,
            in_bundle: false,
            in_config,
            pending_proxy_packets: VecDeque::new(),
        }
    }

    pub(super) fn try_queue_packet(&mut self, pkt: RawPacket) -> bool {
        if self.pending_proxy_packets.len() >= MAX_PENDING_PROXY_PACKETS {
            warn!(
                queued = self.pending_proxy_packets.len(),
                limit = MAX_PENDING_PROXY_PACKETS,
                in_bundle = self.in_bundle,
                in_config = self.in_config,
                "Pending proxy packet queue limit reached; rejecting excess packet injection"
            );
            return false;
        }
        self.pending_proxy_packets.push_back(pkt);
        true
    }

    pub(super) async fn send_or_queue(
        &mut self,
        client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
        pkt: RawPacket,
    ) -> Result<(), ProxyError> {
        if self.in_bundle || self.in_config {
            let _ = self.try_queue_packet(pkt);
        } else {
            futures_util::SinkExt::send(client_framed, pkt)
                .await
                .map_err(ProxyError::Protocol)?;
        }
        Ok(())
    }

    pub(super) async fn flush_pending(
        &mut self,
        client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    ) -> Result<(), ProxyError> {
        if self.in_bundle || self.in_config {
            return Ok(());
        }
        while let Some(pending) = self.pending_proxy_packets.pop_front() {
            futures_util::SinkExt::send(&mut *client_framed, pending)
                .await
                .map_err(ProxyError::Protocol)?;
        }
        Ok(())
    }

    pub(super) async fn flush_and_close_bundle(
        &mut self,
        client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    ) -> Result<(), ProxyError> {
        if self.in_bundle {
            if let Some(b_id) = self.cb_bundle {
                futures_util::SinkExt::send(
                    &mut *client_framed,
                    RawPacket::new(b_id, Bytes::new()),
                )
                .await
                .map_err(ProxyError::Protocol)?;
            }
            self.in_bundle = false;
            if !self.in_config {
                self.flush_pending(client_framed).await?;
            }
        }
        Ok(())
    }
}

pub(super) struct BridgeLoopState {
    pub(super) in_initial_config: bool,
    pub(super) saw_backend_config: bool,
    pub(super) saw_known_packs: bool,
    pub(super) play_intercept_arc: Arc<HashSet<i32>>,
    pub(super) limiter: ConnectionPacketLimiter,
    pub(super) last_command_time: Instant,
    pub(super) failed_command_attempts: u32,
    pub(super) last_tab_complete_time: Instant,
    pub(super) failed_tab_attempts: u32,
}

pub(super) enum BridgeStep {
    Continue,
    SwitchServer(String),
    ReloadConfig,
    EnterMidPlayConfig,
    EnterLimbo {
        world_id: i32,
        spawn: mc_limbo::Location,
        gamemode: mc_limbo::GameMode,
        entry_message: Option<String>,
    },
    BackendDisconnect {
        custom_fallback: Option<String>,
        kick_reason: Option<String>,
        fallback_pkt: Option<RawPacket>,
        err_msg: &'static str,
        limbo_world: Option<i32>,
        limbo_message: Option<String>,
        cancel_fallback: bool,
        kicked_event_posted: bool,
        client_in_config: bool,
    },
}

/// Forwards a packet to the backend stream, returning a failover step if the backend socket dropped mid-write.
pub(super) async fn send_backend_or_disconnect(
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    pkt: RawPacket,
    ctx: &BridgeContext<'_>,
) -> Option<BridgeStep> {
    if let Err(err) = futures_util::SinkExt::send(backend_framed, pkt).await {
        warn!(
            server = %ctx.current_server.name,
            player = %ctx.profile.name,
            error = %err,
            "Backend write failed; attempting fallback"
        );
        return Some(BridgeStep::BackendDisconnect {
            custom_fallback: None,
            kick_reason: None,
            fallback_pkt: None,
            err_msg: "Backend write failed",
            limbo_world: None,
            limbo_message: None,
            cancel_fallback: false,
            kicked_event_posted: false,
            client_in_config: false,
        });
    }
    None
}

pub async fn run_play_bridge_with_handler(
    session_handler: Arc<SessionHandler>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    mut ctx: BridgeContext<'_>,
    mut session_rx: mpsc::Receiver<PlayerSessionEvent>,
) -> Result<(), ProxyError> {
    let protocol_version = ctx.protocol_version;
    let cb_bundle = PacketRegistry::clientbound_bundle_delimiter(protocol_version);
    let in_initial_config = protocol_version >= 764 && !ctx.tracker.is_already_in_play();
    let mut bundle = BundleState::new(cb_bundle, in_initial_config);

    let intercept_sets = get_cached_play_intercept_sets(protocol_version);
    if let Some(ref client_intercept) = intercept_sets.legacy_client_intercept {
        client_framed
            .codec_mut()
            .set_intercept_ids(Some(client_intercept.clone()));
    }

    let play_intercept_arc = intercept_sets.play_intercept;

    if in_initial_config {
        backend_framed
            .codec_mut()
            .set_intercept_ids(Some(intercept_sets.init_config_intercept));
    } else {
        backend_framed
            .codec_mut()
            .set_intercept_ids(Some(play_intercept_arc.clone()));
    }
    backend_framed.codec_mut().set_passthrough(true);

    let cfg = session_handler.config.load();
    let read_timeout = match cfg.security.read_timeout_secs {
        0 => None,
        secs => Some(Duration::from_secs(secs)),
    };
    let limiter = ConnectionPacketLimiter::new(cfg.packet_limiter.clone());
    drop(cfg);

    let past = Instant::now()
        .checked_sub(Duration::from_secs(10))
        .unwrap_or_else(Instant::now);
    let mut state = BridgeLoopState {
        in_initial_config,
        saw_backend_config: false,
        saw_known_packs: false,
        play_intercept_arc,
        limiter,
        last_command_time: past,
        failed_command_attempts: 0,
        last_tab_complete_time: past,
        failed_tab_attempts: 0,
    };

    loop {
        let select_fut = async {
            tokio::select! {
                event = session_rx.recv() => {
                    events::handle_session_event(
                        event,
                        &session_handler,
                        &ctx,
                        client_framed,
                        backend_framed,
                        &mut bundle,
                    ).await
                }
                client_res = futures_util::StreamExt::next(client_framed) => {
                    serverbound::handle_client_packet(
                        client_res,
                        &session_handler,
                        &ctx,
                        client_framed,
                        backend_framed,
                        &mut state,
                        &mut bundle,
                    ).await
                }
                backend_res = futures_util::StreamExt::next(backend_framed) => {
                    clientbound::handle_backend_packet(
                        backend_res,
                        &session_handler,
                        &ctx,
                        client_framed,
                        backend_framed,
                        &mut state,
                        &mut bundle,
                    ).await
                }
            }
        };

        let step = match read_timeout {
            Some(dur) => match timeout(dur, select_fut).await {
                Ok(inner_res) => inner_res?,
                Err(_) => {
                    warn!(player = %ctx.profile.name, "Play bridge read timeout; disconnecting idle session");
                    return Ok(());
                }
            },
            None => select_fut.await?,
        };

        events::execute_bridge_step(
            step,
            &session_handler,
            &mut ctx,
            client_framed,
            backend_framed,
            &mut state,
            &mut bundle,
            &mut session_rx,
        )
        .await?;
    }
}
