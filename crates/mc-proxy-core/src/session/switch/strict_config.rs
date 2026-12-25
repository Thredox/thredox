use super::SwitchParams;
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::router::BackendServer;
use crate::session::config_phase::TransitionTimeouts;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{
    create_disconnect_packet, encode_registered_channels_packet, encode_serverbound_brand_packet,
    SessionHandler,
};
use bytes::Bytes;
use mc_protocol::{ConnectionState, MinecraftCodec, PacketRegistry, RawPacket};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::Framed;

/// Replays registered channels, client brand, and cached ClientSettings to `backend_framed` in Configuration state.
pub(super) async fn replay_config_client_state(
    tracker: &SessionStateTracker,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    proto: i32,
) -> Result<(), mc_protocol::ProtocolError> {
    let channels = tracker.registered_channels_snapshot();
    if let Some(ch_pkt) = encode_registered_channels_packet(&channels, proto, true) {
        futures_util::SinkExt::send(&mut *backend_framed, ch_pkt).await?;
    }
    if let Some((ch, brand)) = tracker.client_brand() {
        let brand_pkt = encode_serverbound_brand_packet(&ch, &brand, proto, true);
        futures_util::SinkExt::send(&mut *backend_framed, brand_pkt).await?;
    }
    if let Some(settings_payload) = tracker.client_settings() {
        let cs_id = PacketRegistry::serverbound_config_client_settings(proto);
        futures_util::SinkExt::send(
            &mut *backend_framed,
            RawPacket::new(cs_id, settings_payload),
        )
        .await?;
    }
    Ok(())
}

/// Replays ClientSettings, registered channels, and client brand to `backend_framed` in Play state.
pub(crate) async fn replay_play_client_state(
    tracker: &SessionStateTracker,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    proto: i32,
) -> Result<(), ProxyError> {
    if let Some(settings_payload) = tracker.client_settings() {
        let cs_id = PacketRegistry::serverbound_client_settings(proto);
        futures_util::SinkExt::send(
            &mut *backend_framed,
            RawPacket::new(cs_id, settings_payload),
        )
        .await
        .map_err(ProxyError::Protocol)?;
    }
    let channels = tracker.registered_channels_snapshot();
    if let Some(ch_pkt) = encode_registered_channels_packet(&channels, proto, false) {
        futures_util::SinkExt::send(&mut *backend_framed, ch_pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    }
    if let Some((ch, brand)) = tracker.client_brand() {
        let brand_pkt = encode_serverbound_brand_packet(&ch, &brand, proto, false);
        futures_util::SinkExt::send(&mut *backend_framed, brand_pkt)
            .await
            .map_err(ProxyError::Protocol)?;
    }
    Ok(())
}

/// Tracks client protocol state and error semantics across a server switch or failover chain.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SwitchExecutionState {
    pub client_in_config: bool,
    pub disconnect_on_error: bool,
    pub client_failed: bool,
}

impl Default for SwitchExecutionState {
    fn default() -> Self {
        Self {
            client_in_config: false,
            disconnect_on_error: true,
            client_failed: false,
        }
    }
}

pub(crate) async fn switch_strict_config(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    new_backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    target_server: &BackendServer,
    params: &SwitchParams<'_>,
    limiter_cfg: mc_config::PacketLimiterConfig,
    loc: Option<&str>,
) -> Result<RawPacket, ProxyError> {
    let mut state = SwitchExecutionState::default();
    switch_strict_config_tracked(
        session,
        client_framed,
        new_backend_framed,
        target_server,
        params,
        limiter_cfg,
        loc,
        &mut state,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn switch_strict_config_tracked(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    new_backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    target_server: &BackendServer,
    params: &SwitchParams<'_>,
    limiter_cfg: mc_config::PacketLimiterConfig,
    loc: Option<&str>,
    state: &mut SwitchExecutionState,
) -> Result<RawPacket, ProxyError> {
    let proto = params.protocol_version;
    let target_name = params.target_name;
    let timeouts = TransitionTimeouts::from_handshake_timeout(
        session.config.load().security.handshake_timeout_secs,
    );

    if !state.client_in_config {
        // Strict Mode (Vanilla standard): Reconfigure client via StartConfiguration -> AcknowledgeConfiguration -> bridge -> FinishConfiguration
        let start_cfg_id =
            PacketRegistry::clientbound_start_configuration(proto).ok_or_else(|| {
                ProxyError::Protocol(mc_protocol::ProtocolError::Custom(
                    "Unsupported StartConfiguration protocol".into(),
                ))
            })?;
        if let Err(e) =
            futures_util::SinkExt::send(client_framed, RawPacket::new(start_cfg_id, Bytes::new()))
                .await
        {
            state.client_failed = true;
            return Err(ProxyError::Protocol(e));
        }
        state.client_in_config = true;

        let ack_cfg_id =
            PacketRegistry::serverbound_configuration_acknowledged(proto).ok_or_else(|| {
                ProxyError::Protocol(mc_protocol::ProtocolError::Custom(
                    "Unsupported AcknowledgeConfiguration protocol".into(),
                ))
            })?;
        let ack_timeout = timeouts.client_ack();
        let deadline = tokio::time::Instant::now() + ack_timeout;
        let mut client_acked = false;
        while tokio::time::Instant::now() < deadline {
            match timeout(
                Duration::from_millis(1000),
                futures_util::StreamExt::next(client_framed),
            )
            .await
            {
                Ok(Some(Ok(pkt))) => {
                    if pkt.id() == ack_cfg_id {
                        client_acked = true;
                        break;
                    }
                }
                Ok(Some(Err(e))) => {
                    state.client_failed = true;
                    return Err(ProxyError::Protocol(e));
                }
                Ok(None) => {
                    state.client_failed = true;
                    return Err(ProxyError::Disconnected(
                        "Client disconnected waiting for acknowledge configuration".into(),
                    ));
                }
                Err(_) => {}
            }
        }
        if !client_acked {
            state.client_failed = true;
            return Err(ProxyError::Disconnected(
                "Client failed to acknowledge configuration in time".into(),
            ));
        }
    }

    params.tracker.set_player_loaded(false);

    // Synchronize client-side registered channels, brand, and settings to new backend in Config state
    if let Err(e) = replay_config_client_state(params.tracker, new_backend_framed, proto).await {
        if state.disconnect_on_error && !state.client_failed {
            let err_str = e.to_string();
            let kick_msg = session.i18n.tr(
                loc,
                "error.cant-connect",
                &[("server", target_name), ("reason", &err_str)],
            );
            let kick = create_disconnect_packet(ConnectionState::Configuration, proto, &kick_msg);
            let _ = futures_util::SinkExt::send(client_framed, kick).await;
        }
        return Err(ProxyError::Protocol(e));
    }

    match crate::session::config_phase::bridge_configuration_phase_tracked(
        client_framed,
        new_backend_framed,
        proto,
        &target_server.name,
        params.tracker.applied_pack_hashes.clone(),
        params.tracker.tracked_resource_packs.clone(),
        session.event_bus.clone(),
        params.profile.id,
        params.profile.name.clone(),
        limiter_cfg,
        Some(&session.registry),
        Some(params.tracker),
        Some(&session.i18n),
        &mut state.client_in_config,
        &mut state.client_failed,
        timeouts,
    )
    .await
    {
        Ok(pkt) => {
            params.tracker.clear_tracked_scoreboard();
            Ok(pkt)
        }
        Err(e) => {
            if state.disconnect_on_error && !state.client_failed {
                let err_str = e.to_string();
                let kick_msg = session.i18n.tr(
                    loc,
                    "error.cant-connect",
                    &[("server", target_name), ("reason", &err_str)],
                );
                let kick =
                    create_disconnect_packet(ConnectionState::Configuration, proto, &kick_msg);
                let _ = futures_util::SinkExt::send(client_framed, kick).await;
            }
            Err(e)
        }
    }
}
