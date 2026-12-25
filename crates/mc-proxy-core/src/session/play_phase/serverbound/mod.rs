pub mod chat;
pub mod commands;
pub mod signed_chat;
pub mod tab_complete;

pub use tab_complete::{
    generate_tab_completions, generate_tab_completions_for_source,
    generate_tab_completions_for_source_async,
};

use super::{BridgeContext, BridgeLoopState, BridgeStep, BundleState};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::session::resource_pack::record_pack_response_status;
use crate::session::state_tracker::SessionStateTracker;
use crate::session::{create_disconnect_packet, parse_command_detailed, SessionHandler};
use chat::handle_chat_and_session_packets;
use commands::handle_intercepted_command;
use mc_protocol::{ConnectionState, MinecraftCodec, PacketRegistry, ProtocolError, RawPacket};
use tab_complete::handle_tab_complete_request;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;
use tracing::{info, warn};

pub(super) async fn handle_client_packet(
    client_res: Option<Result<RawPacket, ProtocolError>>,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    state: &mut BridgeLoopState,
    bundle: &mut BundleState,
) -> Result<BridgeStep, ProxyError> {
    let protocol_version = ctx.protocol_version;
    let pkt = match client_res {
        Some(Ok(pkt)) => pkt,
        Some(Err(e)) => return Err(ProxyError::Protocol(e)),
        None => {
            info!(player = %ctx.profile.name, "Client disconnected cleanly");
            return Err(ProxyError::Disconnected(
                "Client disconnected cleanly".into(),
            ));
        }
    };

    metrics::counter!("packets_forwarded_total").increment(1);

    if !state.limiter.check_packet(&pkt) {
        warn!(player = %ctx.profile.name, "Client exceeded packet-limiter rate limit; kicking");
        let disc_state = if state.in_initial_config {
            ConnectionState::Configuration
        } else {
            ConnectionState::Play
        };
        let kick_msg = session_handler.i18n.tr(
            ctx.tracker.locale().as_deref(),
            "kick.packet-rate-limit",
            &[],
        );
        let kick_pkt = create_disconnect_packet(disc_state, protocol_version, &kick_msg);
        futures_util::SinkExt::send(client_framed, kick_pkt)
            .await
            .map_err(ProxyError::Protocol)?;
        return Err(ProxyError::Disconnected(
            "Exceeded packet rate limit".into(),
        ));
    }

    if state.in_initial_config {
        if pkt.id() == PacketRegistry::serverbound_config_client_settings(protocol_version) {
            crate::session::track_client_settings_with_event(
                ctx.tracker,
                Some(&session_handler.registry),
                &session_handler.event_bus,
                ctx.profile.id,
                pkt.payload(),
            )
            .await;
            if let Some(step) = super::send_backend_or_disconnect(backend_framed, pkt, ctx).await {
                return Ok(step);
            }
            return Ok(BridgeStep::Continue);
        }
        if pkt.id() == PacketRegistry::serverbound_config_plugin_message(protocol_version) {
            let Some(out_pkt) =
                crate::session::forge::config_bridge::handle_serverbound_config_plugin_message(
                    pkt,
                    protocol_version,
                    &ctx.current_server.name,
                    &session_handler.event_bus,
                    Some(ctx.tracker),
                    ctx.profile.id,
                )
                .await?
            else {
                return Ok(BridgeStep::Continue);
            };
            if let Some(step) =
                super::send_backend_or_disconnect(backend_framed, out_pkt, ctx).await
            {
                return Ok(step);
            }
            return Ok(BridgeStep::Continue);
        }
        if state.saw_backend_config {
            if Some(pkt.id()) == PacketRegistry::serverbound_cookie_response(protocol_version, true)
            {
                match crate::session::forge::config_bridge::handle_serverbound_cookie_response(
                    pkt,
                    &ctx.current_server.name,
                    backend_framed,
                    &session_handler.event_bus,
                    ctx.profile.id,
                )
                .await?
                {
                    crate::session::forge::config_bridge::ConfigForwardAction::Handled => {}
                    crate::session::forge::config_bridge::ConfigForwardAction::PassThrough(
                        out_pkt,
                    ) => {
                        if let Some(step) =
                            super::send_backend_or_disconnect(backend_framed, out_pkt, ctx).await
                        {
                            return Ok(step);
                        }
                    }
                }
                return Ok(BridgeStep::Continue);
            }
            if Some(pkt.id())
                == PacketRegistry::serverbound_resource_pack_response(protocol_version, true)
            {
                dispatch_and_track_resource_pack_response(&pkt, session_handler, ctx, true).await;
                if let Some(step) =
                    super::send_backend_or_disconnect(backend_framed, pkt, ctx).await
                {
                    return Ok(step);
                }
                return Ok(BridgeStep::Continue);
            }
            let max_sb_id = crate::session::config_phase::max_sb_config_id(protocol_version);
            if pkt.id() < 0 || pkt.id() > max_sb_id {
                return Ok(BridgeStep::Continue);
            }
            let finished_cfg =
                pkt.id() == PacketRegistry::serverbound_finish_configuration_ack(protocol_version);
            if finished_cfg {
                state.in_initial_config = false;
                bundle.in_config = false;
                backend_framed
                    .codec_mut()
                    .set_intercept_ids(Some(state.play_intercept_arc.clone()));
            }
            if let Some(step) = super::send_backend_or_disconnect(backend_framed, pkt, ctx).await {
                return Ok(step);
            }
            if finished_cfg {
                bundle.flush_pending(client_framed).await?;
            }
            return Ok(BridgeStep::Continue);
        }
        // Isolate initial Configuration state from Play handlers even before backend sends Config packets.
        return Ok(BridgeStep::Continue);
    }

    if let Some(step) = try_handle_cookie_response(&pkt, session_handler, ctx, backend_framed).await
    {
        return Ok(step);
    }

    track_client_settings_and_keepalive(&pkt, session_handler, ctx, state.in_initial_config).await;

    if crate::session::forge::handle_serverbound_plugin_message(
        &pkt,
        session_handler,
        ctx,
        client_framed,
        backend_framed,
    )
    .await?
    {
        return Ok(BridgeStep::Continue);
    }

    if let Some(step) = try_handle_serverbound_plugin_message(&pkt, session_handler, ctx).await {
        return Ok(step);
    }

    dispatch_and_track_resource_pack_response(&pkt, session_handler, ctx, false).await;

    let tab_req_id = PacketRegistry::serverbound_tab_complete_request(protocol_version);
    if pkt.id() == tab_req_id {
        if let Some(step) =
            handle_tab_complete_request(&pkt, session_handler, ctx, client_framed, state).await?
        {
            return Ok(step);
        }
    }

    if let Some(parsed) = parse_command_detailed(
        &pkt,
        protocol_version,
        session_handler.command_engine.command_registry(),
    ) {
        return handle_intercepted_command(
            &pkt,
            parsed,
            session_handler,
            ctx,
            client_framed,
            backend_framed,
            state,
            bundle,
        )
        .await;
    }

    if let Some(step) = handle_chat_and_session_packets(
        &pkt,
        session_handler,
        ctx,
        client_framed,
        backend_framed,
        bundle,
    )
    .await?
    {
        return Ok(step);
    }

    if Some(pkt.id()) == PacketRegistry::serverbound_player_loaded(protocol_version)
        && mc_protocol::ServerboundPlayerLoadedPacket::decode(pkt.payload().clone()).is_ok()
        && !ctx.tracker.is_player_loaded()
    {
        ctx.tracker.set_player_loaded(true);
        if session_handler.event_bus.has_listeners() {
            let mut loaded_ev = crate::event::ProxyEvent::PlayerLoaded {
                player_uuid: ctx.profile.id,
                server_name: ctx.current_server.name.clone(),
            };
            session_handler.event_bus.post(&mut loaded_ev).await;
        }
        tracing::debug!(
            player = %ctx.profile.name,
            server = %ctx.current_server.name,
            "Client reported world loaded (ServerboundPlayerLoaded)"
        );
    }

    if Some(pkt.id()) == PacketRegistry::serverbound_configuration_acknowledged(protocol_version) {
        return Ok(BridgeStep::Continue);
    }

    if let Some(step) = super::send_backend_or_disconnect(backend_framed, pkt, ctx).await {
        return Ok(step);
    }

    Ok(BridgeStep::Continue)
}

async fn dispatch_and_track_resource_pack_response(
    pkt: &RawPacket,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    in_config: bool,
) {
    let protocol_version = ctx.protocol_version;
    let Some(resp_id) =
        PacketRegistry::serverbound_resource_pack_response(protocol_version, in_config)
    else {
        return;
    };
    if pkt.id() != resp_id {
        return;
    }

    let mut s = &pkt.payload()[..];
    let (pack_id, status, hash_opt) = if protocol_version >= 765 {
        let u = mc_protocol::read_uuid(&mut s).ok();
        let st = mc_protocol::read_varint(&mut s).unwrap_or(-1);
        (u, st, None)
    } else {
        let h = if protocol_version <= 110 {
            mc_protocol::read_string(&mut s, 40).ok()
        } else {
            None
        };
        let st = mc_protocol::read_varint(&mut s).unwrap_or(-1);
        (None, st, h)
    };

    if session_handler.event_bus.has_listeners() {
        let mut rp_ev = crate::event::ProxyEvent::ResourcePackResponse {
            player_uuid: ctx.profile.id,
            pack_id,
            status,
        };
        session_handler.event_bus.post(&mut rp_ev).await;
    }

    record_pack_response_status(
        &ctx.tracker.tracked_resource_packs,
        &ctx.tracker.resource_pack_hashes,
        &ctx.tracker.applied_pack_hashes,
        pack_id,
        hash_opt.as_deref(),
        status,
    );
}

async fn try_handle_cookie_response(
    pkt: &RawPacket,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
) -> Option<BridgeStep> {
    let protocol_version = ctx.protocol_version;
    let cookie_resp_id = PacketRegistry::serverbound_cookie_response(protocol_version, false)?;
    if pkt.id() != cookie_resp_id {
        return None;
    }
    let Ok(resp) = mc_protocol::CookieResponsePacket::decode(pkt.payload().clone()) else {
        return None;
    };
    let mut ev = crate::event::ProxyEvent::CookieReceive {
        player_uuid: ctx.profile.id,
        key: resp.key.clone(),
        payload: resp.payload.clone().map(|p| p.to_vec()),
        allowed: true,
    };
    session_handler.event_bus.post(&mut ev).await;
    if let crate::event::ProxyEvent::CookieReceive {
        allowed,
        key,
        payload,
        ..
    } = ev
    {
        if !allowed {
            return Some(BridgeStep::Continue);
        }
        let out_pkt = if key != resp.key || payload != resp.payload.map(|p| p.to_vec()) {
            let new_resp = mc_protocol::CookieResponsePacket { key, payload };
            RawPacket::new(pkt.id(), new_resp.encode())
        } else {
            pkt.clone()
        };
        if let Some(step) = super::send_backend_or_disconnect(backend_framed, out_pkt, ctx).await {
            return Some(step);
        }
        return Some(BridgeStep::Continue);
    }
    None
}

async fn track_client_settings_and_keepalive(
    pkt: &RawPacket,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    in_initial_config: bool,
) {
    let protocol_version = ctx.protocol_version;
    if !in_initial_config
        && pkt.id() == PacketRegistry::serverbound_client_settings(protocol_version)
    {
        crate::session::track_client_settings_with_event(
            ctx.tracker,
            Some(&session_handler.registry),
            &session_handler.event_bus,
            ctx.profile.id,
            pkt.payload(),
        )
        .await;
    }

    if pkt.id() == PacketRegistry::serverbound_keepalive(protocol_version) {
        let ka_id = crate::session::forge::read_keepalive_id(pkt.payload(), protocol_version);
        if let Some(sent_time) = ctx
            .tracker
            .pending_pings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ka_id)
        {
            let ping = sent_time.elapsed().as_millis() as u64;
            session_handler.registry.update_ping(&ctx.profile.id, ping);
        }
    }
}

fn is_bungeecord_channel(channel: &str) -> bool {
    channel.eq_ignore_ascii_case("bungeecord:main") || channel.eq_ignore_ascii_case("bungeecord")
}

pub(crate) async fn process_serverbound_play_plugin_message(
    pkt: &RawPacket,
    session_handler: &SessionHandler,
    player_uuid: uuid::Uuid,
    player_name: &str,
    protocol_version: i32,
    tracker: &SessionStateTracker,
) -> Option<bool> {
    if pkt.id() != PacketRegistry::serverbound_plugin_message(protocol_version) {
        return None;
    }
    let mut s = &pkt.payload()[..];
    let channel = mc_protocol::read_string(&mut s, 32_767).ok()?;
    if session_handler.config.load().bungee_plugin_message_channel
        && is_bungeecord_channel(&channel)
    {
        tracing::warn!(
            player = %player_name,
            channel = %channel,
            "Blocked client-originated BungeeCord plugin message spoof attempt"
        );
        return Some(false);
    }
    let mut owned_event_result: Option<(String, Vec<u8>)> = None;
    if session_handler.event_bus.has_plugin_message_listeners() {
        let mut pm_ev = crate::event::ProxyEvent::PluginMessage {
            channel: channel.clone(),
            data: s.to_vec(),
            cancelled: false,
        };
        crate::event::with_event_player_uuid(
            player_uuid,
            session_handler.event_bus.post(&mut pm_ev),
        )
        .await;
        match pm_ev {
            crate::event::ProxyEvent::PluginMessage {
                cancelled: true, ..
            } => return Some(false),
            crate::event::ProxyEvent::PluginMessage {
                channel: ch,
                data: d,
                ..
            } => {
                owned_event_result = Some((ch, d));
            }
            _ => {}
        }
    }
    let (effective_channel, effective_data): (&str, &[u8]) = match &owned_event_result {
        Some((ch, d)) => (ch.as_str(), d.as_slice()),
        None => (channel.as_str(), s),
    };
    if session_handler.config.load().bungee_plugin_message_channel
        && is_bungeecord_channel(effective_channel)
    {
        tracing::warn!(
            player = %player_name,
            channel = %effective_channel,
            "Blocked plugin-rewritten serverbound BungeeCord plugin message"
        );
        return Some(false);
    }

    crate::session::track_serverbound_brand_and_channels(
        tracker,
        effective_channel,
        effective_data,
        protocol_version,
    );
    Some(true)
}

async fn try_handle_serverbound_plugin_message(
    pkt: &RawPacket,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
) -> Option<BridgeStep> {
    match process_serverbound_play_plugin_message(
        pkt,
        session_handler,
        ctx.profile.id,
        &ctx.profile.name,
        ctx.protocol_version,
        ctx.tracker,
    )
    .await
    {
        Some(false) => Some(BridgeStep::Continue),
        _ => None,
    }
}
