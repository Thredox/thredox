use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::session::forge::config_bridge::{
    handle_clientbound_config_plugin_message, handle_config_cookie_links_and_transfer,
    handle_config_resource_and_known_packs, handle_serverbound_config_plugin_message,
    handle_serverbound_cookie_response, ConfigForwardAction,
};
use crate::session::resource_pack::record_pack_response_status;
use crate::session::ConnectionPacketLimiter;
use mc_protocol::{
    CodeOfConductAcceptPacket, CodeOfConductPacket, CustomClickActionPacket, DialogClearPacket,
    DialogShowPacket, MinecraftCodec, PacketRegistry, RawPacket, SelectKnownPacksPacket,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;
use tracing::warn;
use uuid::Uuid;

/// Time limits for a configuration transition between a client and a backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TransitionTimeouts {
    base_secs: u64,
}

impl TransitionTimeouts {
    /// Limits for callers that have no configuration: a 5 second base.
    pub(crate) const PRODUCTION: Self = Self { base_secs: 5 };

    /// Uses `handshake-timeout-secs` as the base, counting a zero setting as one second.
    pub(crate) fn from_handshake_timeout(secs: u64) -> Self {
        Self {
            base_secs: secs.max(1),
        }
    }

    /// Time the client has to acknowledge `StartConfiguration`.
    pub(crate) const fn client_ack(self) -> Duration {
        Duration::from_secs(self.base_secs)
    }

    /// Time the client has to acknowledge `FinishConfiguration`.
    pub(crate) const fn finish_ack(self) -> Duration {
        Duration::from_secs(self.base_secs * 2)
    }

    /// Upper bound for the whole bridge between client and backend.
    pub(crate) const fn overall(self) -> Duration {
        Duration::from_secs(self.base_secs * 4)
    }
}

#[cfg(test)]
mod transition_timeout_tests {
    use super::TransitionTimeouts;
    use std::time::Duration;

    #[test]
    fn default_setting_gives_the_production_limits() {
        let timeouts = TransitionTimeouts::from_handshake_timeout(5);
        assert_eq!(
            timeouts.client_ack(),
            TransitionTimeouts::PRODUCTION.client_ack()
        );
        assert_eq!(timeouts.finish_ack(), Duration::from_secs(10));
        assert_eq!(timeouts.overall(), Duration::from_secs(20));
    }

    #[test]
    fn zero_setting_falls_back_to_one_second() {
        assert_eq!(
            TransitionTimeouts::from_handshake_timeout(0).client_ack(),
            Duration::from_secs(1)
        );
    }
}

/// Extracts a clean human-readable kick reason from a Configuration `Disconnect` packet payload.
pub(crate) fn decode_config_disconnect_reason(payload: &[u8], protocol_version: i32) -> String {
    let raw_reason = if protocol_version >= 765 {
        mc_protocol::extract_text_from_nbt(payload)
            .unwrap_or_else(|| String::from_utf8_lossy(payload).to_string())
    } else {
        let mut s = payload;
        if let Ok(json_str) = mc_protocol::read_string(&mut s, 32767) {
            mc_protocol::extract_text_from_json(&json_str)
        } else {
            String::from_utf8_lossy(payload).to_string()
        }
    };
    raw_reason.trim().to_string()
}

/// Maximum valid serverbound packet ID in `Configuration` state for `protocol_version`.
pub(crate) fn max_sb_config_id(protocol_version: i32) -> i32 {
    if protocol_version >= 773 {
        0x09
    } else if protocol_version >= 771 {
        0x08
    } else if protocol_version >= 766 {
        0x07
    } else {
        0x05
    }
}

/// Logs optional clientbound Configuration metadata packets (`CustomReportDetails`, `Dialog*`, `CodeOfConduct`).
pub(crate) fn log_clientbound_config_metadata(
    pkt: &RawPacket,
    protocol_version: i32,
    target_server_name: &str,
) {
    let pkt_id = pkt.id();
    if Some(pkt_id) == PacketRegistry::clientbound_custom_report_details(protocol_version, true) {
        tracing::debug!(server = %target_server_name, "Received CustomReportDetails in config");
    }
    if Some(pkt_id) == PacketRegistry::clientbound_dialog_clear(protocol_version)
        && DialogClearPacket::decode(pkt.payload().clone()).is_ok()
    {
        tracing::debug!(server = %target_server_name, "Received DialogClear in config");
    }
    if Some(pkt_id) == PacketRegistry::clientbound_dialog_show(protocol_version) {
        if let Ok(dialog) = DialogShowPacket::decode(pkt.payload().clone(), true) {
            tracing::debug!(
                server = %target_server_name,
                dialog_id = dialog.id,
                "Received DialogShow in config"
            );
        }
    }
    if Some(pkt_id) == PacketRegistry::clientbound_code_of_conduct(protocol_version) {
        if let Ok(coc) = CodeOfConductPacket::decode(pkt.payload().clone()) {
            tracing::debug!(
                server = %target_server_name,
                len = coc.payload.len(),
                "Received CodeOfConduct in config"
            );
        }
    }
}

/// Runs the 1.20.2+ (protocol >= 764) Configuration phase bridge between client and backend.
/// Bridges registry sync, feature flags, known packs, cookies, and dialogs until JoinGame is reached.
#[allow(clippy::too_many_arguments)]
pub async fn bridge_configuration_phase(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    protocol_version: i32,
    target_server_name: &str,
    applied_pack_hashes: Arc<Mutex<HashSet<String>>>,
    tracked_resource_packs: Arc<Mutex<HashSet<Uuid>>>,
    event_bus: Arc<crate::event::EventBus>,
    player_uuid: Uuid,
    username: String,
    limiter_config: mc_config::PacketLimiterConfig,
) -> Result<RawPacket, ProxyError> {
    bridge_configuration_phase_full(
        client_framed,
        backend_framed,
        protocol_version,
        target_server_name,
        applied_pack_hashes,
        tracked_resource_packs,
        event_bus,
        player_uuid,
        username,
        limiter_config,
        None,
        None,
        None,
    )
    .await
}

/// Full Configuration phase bridge with session locale capture and localized rate-limit disconnect.
#[allow(clippy::too_many_arguments)]
pub async fn bridge_configuration_phase_full(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    protocol_version: i32,
    target_server_name: &str,
    applied_pack_hashes: Arc<Mutex<HashSet<String>>>,
    tracked_resource_packs: Arc<Mutex<HashSet<Uuid>>>,
    event_bus: Arc<crate::event::EventBus>,
    player_uuid: Uuid,
    username: String,
    limiter_config: mc_config::PacketLimiterConfig,
    registry: Option<&crate::registry::SessionRegistry>,
    tracker: Option<&crate::session::state_tracker::SessionStateTracker>,
    i18n: Option<&crate::i18n::I18nCatalog>,
) -> Result<RawPacket, ProxyError> {
    let mut client_in_config = true;
    let mut client_failed = false;
    bridge_configuration_phase_tracked(
        client_framed,
        backend_framed,
        protocol_version,
        target_server_name,
        applied_pack_hashes,
        tracked_resource_packs,
        event_bus,
        player_uuid,
        username,
        limiter_config,
        registry,
        tracker,
        i18n,
        &mut client_in_config,
        &mut client_failed,
        TransitionTimeouts::PRODUCTION,
    )
    .await
}

/// Configuration phase bridge reporting whether the client remains in Configuration and if client I/O failed.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn bridge_configuration_phase_tracked(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    protocol_version: i32,
    target_server_name: &str,
    applied_pack_hashes: Arc<Mutex<HashSet<String>>>,
    tracked_resource_packs: Arc<Mutex<HashSet<Uuid>>>,
    event_bus: Arc<crate::event::EventBus>,
    player_uuid: Uuid,
    _username: String,
    limiter_config: mc_config::PacketLimiterConfig,
    registry: Option<&crate::registry::SessionRegistry>,
    tracker: Option<&crate::session::state_tracker::SessionStateTracker>,
    i18n: Option<&crate::i18n::I18nCatalog>,
    client_in_config: &mut bool,
    client_failed: &mut bool,
    timeouts: TransitionTimeouts,
) -> Result<RawPacket, ProxyError> {
    *client_failed = false;
    let local_pack_hashes = Arc::new(Mutex::new(HashMap::<Uuid, String>::new()));
    let pack_hashes = tracker.map_or(&local_pack_hashes, |t| &t.resource_pack_hashes);
    let mut limiter = ConnectionPacketLimiter::new(limiter_config);
    let join_id = PacketRegistry::clientbound_game_join(protocol_version);
    let cfg_disconnect_id = PacketRegistry::clientbound_disconnect_for_state(
        mc_protocol::ConnectionState::Configuration,
        protocol_version,
    );
    let push_id_opt = PacketRegistry::clientbound_resource_pack_push(protocol_version, true);
    let pop_id_opt = PacketRegistry::clientbound_resource_pack_pop(protocol_version, true);
    let resp_id_opt = PacketRegistry::serverbound_resource_pack_response(protocol_version, true);

    let cookie_req_id = PacketRegistry::clientbound_cookie_request(protocol_version, true);
    let cookie_store_id = PacketRegistry::clientbound_store_cookie(protocol_version, true);
    let cookie_resp_id = PacketRegistry::serverbound_cookie_response(protocol_version, true);
    let server_links_id = PacketRegistry::clientbound_server_links(protocol_version, true);
    let transfer_cfg_id = PacketRegistry::clientbound_transfer(protocol_version, true);
    let select_known_packs_cb = PacketRegistry::clientbound_select_known_packs(protocol_version);
    let select_known_packs_sb = PacketRegistry::serverbound_select_known_packs(protocol_version);

    let custom_click_id = PacketRegistry::serverbound_custom_click_action(protocol_version);
    let code_of_conduct_accept_id =
        PacketRegistry::serverbound_code_of_conduct_accept(protocol_version);

    let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(protocol_version);
    let finish_ack_id = PacketRegistry::serverbound_finish_configuration_ack(protocol_version);

    let mut backend_sent_known_packs = false;
    let mut finish_sent = false;
    let mut client_acked_finish = false;
    let mut finish_ack_deadline: Option<tokio::time::Instant> = None;
    let start_time = tokio::time::Instant::now();
    let max_wait = timeouts.overall();
    let overall_deadline = start_time + max_wait;

    while start_time.elapsed() < max_wait {
        tokio::select! {
            _ = tokio::time::sleep_until(overall_deadline) => {
                return Err(ProxyError::Disconnected(
                    "Configuration transition timed out".into(),
                ));
            }
            _ = async {
                match finish_ack_deadline {
                    Some(dl) => tokio::time::sleep_until(dl).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                *client_failed = true;
                return Err(ProxyError::Disconnected(
                    "Client failed to acknowledge finish configuration in time".into(),
                ));
            }
            backend_pkt = futures_util::StreamExt::next(backend_framed) => {
                match backend_pkt {
                    Some(Ok(pkt)) => {
                        let pkt_id = pkt.id();

                        if pkt_id == cfg_disconnect_id {
                            let clean_reason =
                                decode_config_disconnect_reason(pkt.payload(), protocol_version);
                            warn!(server = %target_server_name, reason = %clean_reason, "Backend disconnected player during configuration transition");
                            return Err(ProxyError::BackendHandshakeFailed(clean_reason));
                        }

                        let pkt = match handle_config_resource_and_known_packs(
                            pkt,
                            protocol_version,
                            target_server_name,
                            backend_framed,
                            &applied_pack_hashes,
                            &tracked_resource_packs,
                            pack_hashes,
                            push_id_opt,
                            pop_id_opt,
                            resp_id_opt,
                            select_known_packs_cb,
                            &mut backend_sent_known_packs,
                        )
                        .await?
                        {
                            ConfigForwardAction::Handled => continue,
                            ConfigForwardAction::PassThrough(p) => p,
                        };

                        let pkt = match handle_config_cookie_links_and_transfer(
                            pkt,
                            target_server_name,
                            client_framed,
                            &event_bus,
                            player_uuid,
                            cookie_req_id,
                            cookie_store_id,
                            server_links_id,
                            transfer_cfg_id,
                        )
                        .await
                        {
                            Ok(ConfigForwardAction::Handled) => continue,
                            Ok(ConfigForwardAction::PassThrough(p)) => p,
                            Err(e) => {
                                *client_failed = true;
                                return Err(e);
                            }
                        };

                        log_clientbound_config_metadata(&pkt, protocol_version, target_server_name);

                        // Forward FinishConfiguration to client and track ACK without dropping
                        // in-flight KeepAlive/Pong/settings packets before the client's ACK arrives.
                        if pkt_id == finish_cfg_id {
                            if let Err(e) = futures_util::SinkExt::send(client_framed, pkt).await {
                                *client_failed = true;
                                return Err(ProxyError::Protocol(e));
                            }
                            finish_sent = true;
                            if !client_acked_finish {
                                finish_ack_deadline =
                                    Some(tokio::time::Instant::now() + timeouts.finish_ack());
                            }
                            continue;
                        }

                        if pkt_id == join_id {
                            *client_in_config = false;
                            return Ok(pkt);
                        }

                        let Some(out_pkt) = handle_clientbound_config_plugin_message(
                            pkt,
                            protocol_version,
                            &event_bus,
                            player_uuid,
                        )
                        .await?
                        else {
                            continue;
                        };

                        if let Err(e) = futures_util::SinkExt::send(client_framed, out_pkt).await {
                            *client_failed = true;
                            return Err(ProxyError::Protocol(e));
                        }
                    }
                    Some(Err(e)) => return Err(ProxyError::Protocol(e)),
                    None => return Err(ProxyError::Disconnected("Backend disconnected during configuration".into())),
                }
            }
            client_pkt = futures_util::StreamExt::next(client_framed) => {
                match client_pkt {
                    Some(Ok(pkt)) => {
                        let pkt_id = pkt.id();

                        // Enforce packet limiter in Configuration state
                        if !limiter.check_packet(&pkt) {
                            *client_failed = true;
                            let loc = tracker
                                .and_then(|t| t.locale())
                                .or_else(|| registry.and_then(|r| r.get_locale(&player_uuid)));
                            let msg = i18n.map_or_else(
                                || "§cExceeded packet rate limit.".to_string(),
                                |cat| cat.tr(loc.as_deref(), "kick.packet-rate-limit", &[]),
                            );
                            let kick_pkt = crate::session::create_disconnect_packet(
                                mc_protocol::ConnectionState::Configuration,
                                protocol_version,
                                &msg,
                            );
                            if let Err(e) = futures_util::SinkExt::send(client_framed, kick_pkt).await {
                                return Err(ProxyError::Protocol(e));
                            }
                            return Err(ProxyError::Disconnected("Exceeded packet rate limit".into()));
                        }

                        // Capture ClientInformation settings and locale in 1.20.2+ Configuration state
                        if pkt_id == PacketRegistry::serverbound_config_client_settings(protocol_version) {
                            if let Some(t) = tracker {
                                crate::session::track_client_settings_with_event(
                                    t,
                                    registry,
                                    &event_bus,
                                    player_uuid,
                                    pkt.payload(),
                                )
                                .await;
                            } else if let Some(parsed) = crate::session::parse_client_settings_full(pkt.payload()) {
                                if let Some(reg) = registry {
                                    reg.update_locale(&player_uuid, parsed.locale.clone());
                                    let allow_listings = if protocol_version < 757 {
                                        true
                                    } else {
                                        parsed.allow_server_listings
                                    };
                                    reg.update_allow_server_listings(&player_uuid, allow_listings);
                                }
                                if event_bus.has_listeners() {
                                    let mut ev = crate::event::ProxyEvent::PlayerSettingsChanged {
                                        player_uuid,
                                        locale: parsed.locale,
                                        view_distance: parsed.view_distance,
                                        chat_mode: parsed.chat_mode,
                                        chat_colors: parsed.chat_colors,
                                        skin_parts: parsed.skin_parts,
                                        main_hand: parsed.main_hand,
                                    };
                                    event_bus.post(&mut ev).await;
                                }
                            }
                        }

                        // Track resource pack responses and dispatch event in config phase
                        if let Some(resp_id) = resp_id_opt {
                            if pkt_id == resp_id {
                                let mut s = &pkt.payload()[..];
                                if let Ok(pack_uuid) = mc_protocol::read_uuid(&mut s) {
                                    let status = mc_protocol::read_varint(&mut s).unwrap_or(-1);
                                    record_pack_response_status(
                                        &tracked_resource_packs,
                                        pack_hashes,
                                        &applied_pack_hashes,
                                        Some(pack_uuid),
                                        None,
                                        status,
                                    );
                                    if event_bus.has_listeners() {
                                        let mut rp_ev = crate::event::ProxyEvent::ResourcePackResponse {
                                            player_uuid,
                                            pack_id: Some(pack_uuid),
                                            status,
                                        };
                                        event_bus.post(&mut rp_ev).await;
                                    }
                                }
                            }
                        }

                        // Handle clientbound-spoof prevention, brand/channel capture, and CustomPayload events
                        if pkt_id == PacketRegistry::serverbound_config_plugin_message(protocol_version) {
                            let Some(out_pkt) = handle_serverbound_config_plugin_message(
                                pkt,
                                protocol_version,
                                target_server_name,
                                &event_bus,
                                tracker,
                                player_uuid,
                            )
                            .await?
                            else {
                                continue;
                            };
                            futures_util::SinkExt::send(backend_framed, out_pkt)
                                .await
                                .map_err(ProxyError::Protocol)?;
                            continue;
                        }

                        // Cookie response in config state
                        let pkt = if Some(pkt_id) == cookie_resp_id {
                            match handle_serverbound_cookie_response(
                                pkt,
                                target_server_name,
                                backend_framed,
                                &event_bus,
                                player_uuid,
                            )
                            .await?
                            {
                                ConfigForwardAction::Handled => continue,
                                ConfigForwardAction::PassThrough(p) => p,
                            }
                        } else {
                            pkt
                        };

                        if Some(pkt_id) == select_known_packs_sb {
                            if !backend_sent_known_packs {
                                tracing::debug!(
                                    server = %target_server_name,
                                    "Dropping unexpected/stray SelectKnownPacks packet before backend request"
                                );
                                continue;
                            }
                            if let Ok(known_packs_resp) = SelectKnownPacksPacket::decode(pkt.payload().clone()) {
                                tracing::debug!(server = %target_server_name, packs_count = known_packs_resp.packs.len(), "Client responded with SelectKnownPacks in config");
                            } else {
                                tracing::debug!(
                                    server = %target_server_name,
                                    "Dropping malformed SelectKnownPacks packet in config phase"
                                );
                                continue;
                            }
                        }
                        let max_sb_id = max_sb_config_id(protocol_version);
                        if pkt_id < 0 || pkt_id > max_sb_id {
                            tracing::debug!(
                                server = %target_server_name,
                                packet_id = pkt_id,
                                "Dropping non-configuration packet ID during config transition"
                            );
                            continue;
                        }
                        if Some(pkt_id) == custom_click_id {
                            if let Ok(click) = CustomClickActionPacket::decode(pkt.payload().clone()) {
                                tracing::debug!(server = %target_server_name, len = click.payload.len(), "Client sent CustomClickAction in config");
                            }
                        }
                        if Some(pkt_id) == code_of_conduct_accept_id
                            && CodeOfConductAcceptPacket::decode(pkt.payload().clone()).is_ok()
                        {
                            tracing::debug!(server = %target_server_name, "Client sent CodeOfConductAccept in config");
                        }

                        if pkt_id == finish_ack_id && finish_sent {
                            client_acked_finish = true;
                            *client_in_config = false;
                            finish_ack_deadline = None;
                        }

                        // Forward client configuration packets to backend
                        futures_util::SinkExt::send(backend_framed, pkt).await
                            .map_err(ProxyError::Protocol)?;
                    }
                    Some(Err(e)) => {
                        *client_failed = true;
                        return Err(ProxyError::Protocol(e));
                    }
                    None => {
                        *client_failed = true;
                        return Err(ProxyError::Disconnected("Client disconnected during configuration".into()));
                    }
                }
            }
        }
    }

    Err(ProxyError::Disconnected(
        "Configuration transition timed out".into(),
    ))
}
