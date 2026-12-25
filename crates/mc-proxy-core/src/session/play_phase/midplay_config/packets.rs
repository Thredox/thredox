use super::MidPlayConfigOutcome;
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::session::config_phase::{log_clientbound_config_metadata, max_sb_config_id};
use crate::session::forge::config_bridge::{
    handle_clientbound_config_plugin_message, handle_config_cookie_links_and_transfer,
    handle_config_resource_and_known_packs, handle_serverbound_config_plugin_message,
    handle_serverbound_cookie_response, ConfigForwardAction,
};
use crate::session::play_phase::{BridgeContext, BridgeLoopState, BundleState};
use crate::session::resource_pack::record_pack_response_status;
use crate::session::{track_client_settings_with_event, SessionHandler};
use mc_protocol::{
    CodeOfConductAcceptPacket, ConnectionState, CustomClickActionPacket, MinecraftCodec,
    PacketRegistry, RawPacket, SelectKnownPacksPacket,
};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;
use tracing::debug;

pub(super) struct MidPlayConfigIds {
    pub(super) cfg_disconnect_id: i32,
    push_id_opt: Option<i32>,
    pop_id_opt: Option<i32>,
    resp_id_opt: Option<i32>,
    cookie_req_id: Option<i32>,
    cookie_store_id: Option<i32>,
    cookie_resp_id: Option<i32>,
    server_links_id: Option<i32>,
    transfer_cfg_id: Option<i32>,
    select_known_packs_cb: Option<i32>,
    select_known_packs_sb: Option<i32>,
    custom_click_id: Option<i32>,
    code_of_conduct_accept_id: Option<i32>,
    cfg_ka_cb: i32,
    cfg_ka_sb: i32,
    finish_cfg_id: i32,
    finish_ack_id: i32,
}

impl MidPlayConfigIds {
    pub(super) fn new(proto: i32) -> Self {
        Self {
            cfg_disconnect_id: PacketRegistry::clientbound_disconnect_for_state(
                ConnectionState::Configuration,
                proto,
            ),
            push_id_opt: PacketRegistry::clientbound_resource_pack_push(proto, true),
            pop_id_opt: PacketRegistry::clientbound_resource_pack_pop(proto, true),
            resp_id_opt: PacketRegistry::serverbound_resource_pack_response(proto, true),
            cookie_req_id: PacketRegistry::clientbound_cookie_request(proto, true),
            cookie_store_id: PacketRegistry::clientbound_store_cookie(proto, true),
            cookie_resp_id: PacketRegistry::serverbound_cookie_response(proto, true),
            server_links_id: PacketRegistry::clientbound_server_links(proto, true),
            transfer_cfg_id: PacketRegistry::clientbound_transfer(proto, true),
            select_known_packs_cb: PacketRegistry::clientbound_select_known_packs(proto),
            select_known_packs_sb: PacketRegistry::serverbound_select_known_packs(proto),
            custom_click_id: PacketRegistry::serverbound_custom_click_action(proto),
            code_of_conduct_accept_id: PacketRegistry::serverbound_code_of_conduct_accept(proto),
            cfg_ka_cb: PacketRegistry::clientbound_config_keepalive(proto),
            cfg_ka_sb: if proto >= 766 { 0x04 } else { 0x03 },
            finish_cfg_id: PacketRegistry::clientbound_finish_configuration(proto),
            finish_ack_id: PacketRegistry::serverbound_finish_configuration_ack(proto),
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_midplay_backend_packet(
    pkt: RawPacket,
    ids: &MidPlayConfigIds,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    backend_sent_known_packs: &mut bool,
    finish_sent: &mut bool,
    finish_ack_deadline: &mut Option<tokio::time::Instant>,
) -> Result<(), ProxyError> {
    let proto = ctx.protocol_version;
    let target_name = &ctx.current_server.name;
    let pkt_id = pkt.id();

    if pkt_id == ids.cfg_ka_cb {
        let ka_id = crate::session::forge::read_keepalive_id(pkt.payload(), proto);
        ctx.tracker
            .pending_pings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ka_id, Instant::now());
    }

    let pkt = match handle_config_resource_and_known_packs(
        pkt,
        proto,
        target_name,
        backend_framed,
        &ctx.tracker.applied_pack_hashes,
        &ctx.tracker.tracked_resource_packs,
        &ctx.tracker.resource_pack_hashes,
        ids.push_id_opt,
        ids.pop_id_opt,
        ids.resp_id_opt,
        ids.select_known_packs_cb,
        backend_sent_known_packs,
    )
    .await?
    {
        ConfigForwardAction::Handled => return Ok(()),
        ConfigForwardAction::PassThrough(p) => p,
    };

    let pkt = match handle_config_cookie_links_and_transfer(
        pkt,
        target_name,
        client_framed,
        &session_handler.event_bus,
        ctx.profile.id,
        ids.cookie_req_id,
        ids.cookie_store_id,
        ids.server_links_id,
        ids.transfer_cfg_id,
    )
    .await?
    {
        ConfigForwardAction::Handled => return Ok(()),
        ConfigForwardAction::PassThrough(p) => p,
    };

    log_clientbound_config_metadata(&pkt, proto, target_name);

    if pkt_id == ids.finish_cfg_id {
        futures_util::SinkExt::send(&mut *client_framed, pkt)
            .await
            .map_err(ProxyError::Protocol)?;
        *finish_sent = true;
        *finish_ack_deadline = Some(tokio::time::Instant::now() + Duration::from_secs(10));
        return Ok(());
    }

    let Some(out_pkt) = handle_clientbound_config_plugin_message(
        pkt,
        proto,
        &session_handler.event_bus,
        ctx.profile.id,
    )
    .await?
    else {
        return Ok(());
    };
    futures_util::SinkExt::send(&mut *client_framed, out_pkt)
        .await
        .map_err(ProxyError::Protocol)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_midplay_client_packet(
    pkt: RawPacket,
    ids: &MidPlayConfigIds,
    session_handler: &SessionHandler,
    ctx: &BridgeContext<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    state: &BridgeLoopState,
    bundle: &mut BundleState,
    backend_sent_known_packs: bool,
    finish_sent: bool,
) -> Result<Option<MidPlayConfigOutcome>, ProxyError> {
    let proto = ctx.protocol_version;
    let target_name = &ctx.current_server.name;
    let pkt_id = pkt.id();

    if pkt_id == PacketRegistry::serverbound_config_client_settings(proto) {
        track_client_settings_with_event(
            ctx.tracker,
            Some(&session_handler.registry),
            &session_handler.event_bus,
            ctx.profile.id,
            pkt.payload(),
        )
        .await;
    }

    if pkt_id == ids.cfg_ka_sb {
        let ka_id = crate::session::forge::read_keepalive_id(pkt.payload(), proto);
        if let Some(sent_at) = ctx
            .tracker
            .pending_pings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&ka_id)
        {
            session_handler
                .registry
                .update_ping(&ctx.profile.id, sent_at.elapsed().as_millis() as u64);
        }
    }

    if Some(pkt_id) == ids.resp_id_opt {
        let mut s = &pkt.payload()[..];
        if let Ok(pack_uuid) = mc_protocol::read_uuid(&mut s) {
            let status = mc_protocol::read_varint(&mut s).unwrap_or(-1);
            record_pack_response_status(
                &ctx.tracker.tracked_resource_packs,
                &ctx.tracker.resource_pack_hashes,
                &ctx.tracker.applied_pack_hashes,
                Some(pack_uuid),
                None,
                status,
            );
            if session_handler.event_bus.has_listeners() {
                let mut rp_ev = crate::event::ProxyEvent::ResourcePackResponse {
                    player_uuid: ctx.profile.id,
                    pack_id: Some(pack_uuid),
                    status,
                };
                session_handler.event_bus.post(&mut rp_ev).await;
            }
        }
    }

    if pkt_id == PacketRegistry::serverbound_config_plugin_message(proto) {
        let Some(out_pkt) = handle_serverbound_config_plugin_message(
            pkt,
            proto,
            target_name,
            &session_handler.event_bus,
            Some(ctx.tracker),
            ctx.profile.id,
        )
        .await?
        else {
            return Ok(None);
        };
        return forward_or_backend_disconnect(backend_framed, out_pkt).await;
    }

    let pkt = if Some(pkt_id) == ids.cookie_resp_id {
        match handle_serverbound_cookie_response(
            pkt,
            target_name,
            backend_framed,
            &session_handler.event_bus,
            ctx.profile.id,
        )
        .await?
        {
            ConfigForwardAction::Handled => return Ok(None),
            ConfigForwardAction::PassThrough(p) => p,
        }
    } else {
        pkt
    };

    if Some(pkt_id) == ids.select_known_packs_sb
        && (!backend_sent_known_packs
            || SelectKnownPacksPacket::decode(pkt.payload().clone()).is_err())
    {
        debug!(server = %target_name, "Dropping stray or malformed SelectKnownPacks in mid-play configuration");
        return Ok(None);
    }

    if pkt_id < 0 || pkt_id > max_sb_config_id(proto) {
        debug!(server = %target_name, packet_id = pkt_id, "Dropping non-configuration packet in mid-play configuration");
        return Ok(None);
    }
    if Some(pkt_id) == ids.custom_click_id {
        let _ = CustomClickActionPacket::decode(pkt.payload().clone());
    }
    if Some(pkt_id) == ids.code_of_conduct_accept_id {
        let _ = CodeOfConductAcceptPacket::decode(pkt.payload().clone());
    }

    let finished = pkt_id == ids.finish_ack_id && finish_sent;
    if let Some(outcome) = forward_or_backend_disconnect(backend_framed, pkt).await? {
        return Ok(Some(outcome));
    }
    if finished {
        let _ = futures_util::SinkExt::flush(&mut *backend_framed).await;
        bundle.in_config = false;
        backend_framed
            .codec_mut()
            .set_intercept_ids(Some(state.play_intercept_arc.clone()));
        backend_framed.codec_mut().set_passthrough(true);
        bundle.flush_pending(client_framed).await?;
        return Ok(Some(MidPlayConfigOutcome::Completed));
    }
    Ok(None)
}

async fn forward_or_backend_disconnect(
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    pkt: RawPacket,
) -> Result<Option<MidPlayConfigOutcome>, ProxyError> {
    if futures_util::SinkExt::send(&mut *backend_framed, pkt)
        .await
        .is_err()
    {
        return Ok(Some(MidPlayConfigOutcome::BackendDisconnect {
            kick_reason: None,
            disconnect_pkt: None,
            err_msg: "Backend write failed during mid-play configuration",
        }));
    }
    Ok(None)
}
