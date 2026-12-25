mod bungeecord;
pub mod modern_and_commands;
pub mod tracking;

pub use tracking::track_clientbound_play_packet;

use super::{BridgeContext, BridgeLoopState, BridgeStep, BundleState};
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::plugin_messaging::PluginMessageHandler;
use crate::session::forge::config_bridge::{
    handle_clientbound_config_plugin_message, handle_config_cookie_links_and_transfer,
    handle_config_resource_and_known_packs, ConfigForwardAction,
};
use crate::session::resource_pack::{apply_resource_pack_pop, record_pending_pack};
use crate::session::{clean_kick_text, SessionHandler};
use bungeecord::handle_bungeecord_message;
use bytes::BytesMut;
use mc_protocol::{ConnectionState, MinecraftCodec, PacketRegistry, ProtocolError, RawPacket};
use modern_and_commands::{handle_declare_commands, handle_modern_clientbound_packet};
use std::sync::atomic::Ordering;
use std::time::Instant;
use tokio::net::TcpStream;
use tokio_util::codec::Framed;
use tracing::warn;

pub(super) async fn handle_backend_packet(
    backend_res: Option<Result<RawPacket, ProtocolError>>,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    state: &mut BridgeLoopState,
    bundle: &mut BundleState,
) -> Result<BridgeStep, ProxyError> {
    let protocol_version = ctx.protocol_version;
    let pkt = match backend_res {
        Some(Ok(pkt)) => pkt,
        Some(Err(e)) => {
            warn!(server = %ctx.current_server.name, player = %ctx.profile.name, error = %e, "Backend connection error; attempting fallback");
            return Ok(BridgeStep::BackendDisconnect {
                custom_fallback: None,
                kick_reason: None,
                fallback_pkt: None,
                err_msg: "Backend connection error",
                limbo_world: None,
                limbo_message: None,
                cancel_fallback: false,
                kicked_event_posted: false,
                client_in_config: state.in_initial_config,
            });
        }
        None => {
            warn!(server = %ctx.current_server.name, player = %ctx.profile.name, "Backend server disconnected unexpectedly; checking fallback");
            return Ok(BridgeStep::BackendDisconnect {
                custom_fallback: None,
                kick_reason: None,
                fallback_pkt: None,
                err_msg: "Backend server disconnected",
                limbo_world: None,
                limbo_message: None,
                cancel_fallback: false,
                kicked_event_posted: false,
                client_in_config: state.in_initial_config,
            });
        }
    };

    if ctx.is_switching.load(Ordering::SeqCst) {
        return Ok(BridgeStep::Continue);
    }

    metrics::counter!("packets_forwarded_total").increment(1);
    metrics::counter!("thredox_bytes_wire_in_total").increment(pkt.wire_len() as u64);
    metrics::counter!("thredox_bytes_decompressed_in_total")
        .increment(pkt.metric_byte_len() as u64);
    if pkt.is_passthrough() {
        metrics::counter!("thredox_passthrough_frames_total").increment(1);
    }

    if state.in_initial_config {
        if pkt.id() == PacketRegistry::clientbound_game_join(protocol_version) {
            state.in_initial_config = false;
            bundle.in_config = false;
            backend_framed
                .codec_mut()
                .set_intercept_ids(Some(state.play_intercept_arc.clone()));
            if futures_util::SinkExt::send(client_framed, pkt)
                .await
                .is_err()
            {
                return Err(ProxyError::Disconnected("Client write failed".into()));
            }
            bundle.flush_pending(client_framed).await?;
            return Ok(BridgeStep::Continue);
        } else {
            state.saw_backend_config = true;
            let cfg_disc_id = PacketRegistry::clientbound_disconnect_for_state(
                ConnectionState::Configuration,
                protocol_version,
            );
            if pkt.id() == cfg_disc_id {
                let clean_reason = clean_kick_text(
                    &crate::session::config_phase::decode_config_disconnect_reason(
                        pkt.payload(),
                        protocol_version,
                    ),
                );
                return Ok(BridgeStep::BackendDisconnect {
                    custom_fallback: None,
                    kick_reason: Some(clean_reason),
                    fallback_pkt: Some(pkt),
                    err_msg: "Player kicked during initial configuration",
                    limbo_world: None,
                    limbo_message: None,
                    cancel_fallback: false,
                    kicked_event_posted: false,
                    client_in_config: true,
                });
            }

            let pkt = match handle_config_resource_and_known_packs(
                pkt,
                protocol_version,
                &ctx.current_server.name,
                backend_framed,
                &ctx.tracker.applied_pack_hashes,
                &ctx.tracker.tracked_resource_packs,
                &ctx.tracker.resource_pack_hashes,
                PacketRegistry::clientbound_resource_pack_push(protocol_version, true),
                PacketRegistry::clientbound_resource_pack_pop(protocol_version, true),
                PacketRegistry::serverbound_resource_pack_response(protocol_version, true),
                PacketRegistry::clientbound_select_known_packs(protocol_version),
                &mut state.saw_known_packs,
            )
            .await?
            {
                ConfigForwardAction::Handled => return Ok(BridgeStep::Continue),
                ConfigForwardAction::PassThrough(p) => p,
            };

            let pkt = match handle_config_cookie_links_and_transfer(
                pkt,
                &ctx.current_server.name,
                client_framed,
                &session_handler.event_bus,
                ctx.profile.id,
                PacketRegistry::clientbound_cookie_request(protocol_version, true),
                PacketRegistry::clientbound_store_cookie(protocol_version, true),
                PacketRegistry::clientbound_server_links(protocol_version, true),
                PacketRegistry::clientbound_transfer(protocol_version, true),
            )
            .await?
            {
                ConfigForwardAction::Handled => return Ok(BridgeStep::Continue),
                ConfigForwardAction::PassThrough(p) => p,
            };

            let Some(out_pkt) = handle_clientbound_config_plugin_message(
                pkt,
                protocol_version,
                &session_handler.event_bus,
                ctx.profile.id,
            )
            .await?
            else {
                return Ok(BridgeStep::Continue);
            };
            if futures_util::SinkExt::send(client_framed, out_pkt)
                .await
                .is_err()
            {
                return Err(ProxyError::Disconnected("Client write failed".into()));
            }
            return Ok(BridgeStep::Continue);
        }
    }

    if protocol_version >= 764
        && Some(pkt.id()) == PacketRegistry::clientbound_start_configuration(protocol_version)
    {
        bundle.flush_and_close_bundle(client_framed).await?;
        bundle.in_config = true;
        if futures_util::SinkExt::send(&mut *client_framed, pkt)
            .await
            .is_err()
            || futures_util::SinkExt::flush(client_framed).await.is_err()
        {
            return Err(ProxyError::Disconnected("Client write failed".into()));
        }
        ctx.tracker.set_player_loaded(false);
        ctx.tracker
            .bossbars
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        ctx.tracker
            .tracked_players
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        ctx.tracker.clear_tracked_scoreboard();
        return Ok(BridgeStep::EnterMidPlayConfig);
    }

    if Some(pkt.id()) == bundle.cb_bundle {
        bundle.in_bundle = !bundle.in_bundle;
        futures_util::SinkExt::send(&mut *client_framed, pkt).await?;
        if !bundle.in_bundle {
            bundle.flush_pending(client_framed).await?;
        }
        return Ok(BridgeStep::Continue);
    }

    if pkt.id()
        == PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, protocol_version)
    {
        return handle_backend_play_disconnect(pkt, session_handler, ctx, client_framed).await;
    }

    if pkt.id() == PacketRegistry::clientbound_keepalive(protocol_version) {
        let ka_id = crate::session::forge::read_keepalive_id(pkt.payload(), protocol_version);
        ctx.tracker
            .pending_pings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ka_id, Instant::now());
    }

    track_clientbound_play_packet(ctx.tracker, &pkt, protocol_version);

    if protocol_version < 764 && pkt.id() == PacketRegistry::clientbound_game_join(protocol_version)
    {
        if futures_util::SinkExt::send(client_framed, pkt)
            .await
            .is_err()
        {
            return Err(ProxyError::Disconnected("Client write failed".into()));
        }
        crate::session::forge::handle_play_initial_join_game(ctx, backend_framed).await?;
        return Ok(BridgeStep::Continue);
    }

    if let Some(step) = handle_resource_pack_push(&pkt, ctx, backend_framed).await {
        return Ok(step);
    }

    if let Some(pop_id) = PacketRegistry::clientbound_resource_pack_pop(protocol_version, false) {
        if pkt.id() == pop_id {
            apply_resource_pack_pop(
                &ctx.tracker.tracked_resource_packs,
                &ctx.tracker.resource_pack_hashes,
                &ctx.tracker.applied_pack_hashes,
                pkt.payload(),
            );
        }
    }

    if crate::session::forge::handle_clientbound_plugin_message(&pkt, ctx, client_framed).await? {
        return Ok(BridgeStep::Continue);
    }

    if let Some(step) =
        handle_bungeecord_message(&pkt, session_handler, ctx, backend_framed).await?
    {
        return Ok(step);
    }

    if handle_declare_commands(&pkt, session_handler, ctx, client_framed).await? {
        return Ok(BridgeStep::Continue);
    }

    if let Some(brand_pkt) = PluginMessageHandler::handle_clientbound_brand(&pkt, protocol_version)
    {
        futures_util::SinkExt::send(client_framed, brand_pkt).await?;
        return Ok(BridgeStep::Continue);
    }

    if handle_modern_clientbound_packet(&pkt, session_handler, ctx, client_framed).await? {
        return Ok(BridgeStep::Continue);
    }

    if futures_util::SinkExt::send(client_framed, pkt)
        .await
        .is_err()
    {
        return Err(ProxyError::Disconnected("Client write failed".into()));
    }
    Ok(BridgeStep::Continue)
}

async fn handle_backend_play_disconnect(
    pkt: RawPacket,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
) -> Result<BridgeStep, ProxyError> {
    let protocol_version = ctx.protocol_version;
    let raw_reason = if protocol_version >= 765 {
        mc_protocol::extract_text_from_nbt(pkt.payload())
            .unwrap_or_else(|| String::from_utf8_lossy(pkt.payload()).to_string())
    } else {
        let mut s = &pkt.payload()[..];
        if let Ok(json_str) = mc_protocol::read_string(&mut s, 32767) {
            mc_protocol::extract_text_from_json(&json_str)
        } else {
            String::from_utf8_lossy(pkt.payload()).to_string()
        }
    };
    let clean_reason = clean_kick_text(&raw_reason);

    warn!(
        server = %ctx.current_server.name,
        player = %ctx.profile.name,
        reason = %clean_reason,
        "Player kicked from backend; attempting fallback without disconnecting client"
    );

    let mut kick_ev = crate::event::ProxyEvent::KickedFromServer {
        player_uuid: ctx.profile.id,
        server_name: ctx.current_server.name.clone(),
        kick_reason: clean_reason.clone(),
        fallback_server: None,
        limbo_world: None,
        limbo_message: None,
        cancel_fallback: false,
    };
    session_handler.event_bus.post(&mut kick_ev).await;

    let (cancel_fallback, custom_fallback, limbo_world, limbo_message) = match kick_ev {
        crate::event::ProxyEvent::KickedFromServer {
            cancel_fallback,
            fallback_server,
            limbo_world,
            limbo_message,
            ..
        } => (cancel_fallback, fallback_server, limbo_world, limbo_message),
        _ => (false, None, None, None),
    };

    let has_valid_limbo = limbo_world.is_some_and(|wid| {
        wid > 0
            && session_handler
                .limbo_manager
                .worlds()
                .get_world(wid)
                .is_some()
    });

    if cancel_fallback && !has_valid_limbo {
        futures_util::SinkExt::send(client_framed, pkt)
            .await
            .map_err(ProxyError::Protocol)?;
        return Ok(BridgeStep::Continue);
    }

    Ok(BridgeStep::BackendDisconnect {
        custom_fallback,
        kick_reason: Some(clean_reason),
        fallback_pkt: Some(pkt),
        err_msg: "Player kicked from backend",
        limbo_world,
        limbo_message,
        cancel_fallback,
        kicked_event_posted: true,
        client_in_config: false,
    })
}

async fn handle_resource_pack_push(
    pkt: &RawPacket,
    ctx: &BridgeContext<'_>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
) -> Option<BridgeStep> {
    let protocol_version = ctx.protocol_version;
    if protocol_version < 765 {
        return None;
    }
    let push_id = PacketRegistry::clientbound_resource_pack_push(protocol_version, false)?;
    if pkt.id() != push_id || pkt.payload().len() < 16 {
        return None;
    }
    let mut s = &pkt.payload()[..];
    let Ok(pack_uuid) = mc_protocol::read_uuid(&mut s) else {
        return None;
    };
    let _url = mc_protocol::read_string(&mut s, 32767).unwrap_or_default();
    let hash = mc_protocol::read_string(&mut s, 40).unwrap_or_default();
    let already_applied = {
        let guard = ctx
            .tracker
            .applied_pack_hashes
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        !hash.is_empty() && guard.contains(&hash)
    };

    if already_applied {
        if let Some(resp_id) =
            PacketRegistry::serverbound_resource_pack_response(protocol_version, false)
        {
            for st in [3, 0] {
                let mut b = BytesMut::new();
                mc_protocol::write_uuid(&mut b, pack_uuid);
                mc_protocol::write_varint(&mut b, st);
                if let Some(step) = super::send_backend_or_disconnect(
                    backend_framed,
                    RawPacket::new(resp_id, b.freeze()),
                    ctx,
                )
                .await
                {
                    return Some(step);
                }
            }
        }
        return Some(BridgeStep::Continue);
    }

    record_pending_pack(
        &ctx.tracker.tracked_resource_packs,
        &ctx.tracker.resource_pack_hashes,
        pack_uuid,
        hash,
    );
    None
}
