use super::SwitchParams;
use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::session::resource_pack::{
    apply_resource_pack_pop, record_pack_response_status, record_pending_pack,
    send_already_applied_pack_responses,
};
use crate::session::{
    track_client_settings_with_event, track_serverbound_brand_and_channels, SessionHandler,
};
use bytes::{Bytes, BytesMut};
use mc_protocol::{
    ConnectionState, CookieRequestPacket, CookieResponsePacket, MinecraftCodec, PacketRegistry,
    RawPacket, StoreCookiePacket, TransferPacket,
};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use tracing::{debug, warn};

pub(super) struct InPlayConfigResult {
    pub(super) join_pkt: RawPacket,
    pub(super) post_join_packets: Vec<RawPacket>,
}

fn decode_disconnect_reason(payload: &[u8], proto: i32) -> String {
    let raw = if proto >= 765 {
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
    raw.trim().to_string()
}

pub(super) async fn switch_inplay_config(
    session: &SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    new_backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    params: &SwitchParams<'_>,
) -> Result<InPlayConfigResult, ProxyError> {
    let proto = params.protocol_version;
    let player_uuid = params.profile.id;
    let target_name = params.target_name;
    params.tracker.set_player_loaded(false);

    let join_id = PacketRegistry::clientbound_game_join(proto);
    let finish_cfg_id = PacketRegistry::clientbound_finish_configuration(proto);
    let finish_ack_id = PacketRegistry::serverbound_finish_configuration_ack(proto);
    let cfg_disc_id =
        PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Configuration, proto);
    let play_disc_id =
        PacketRegistry::clientbound_disconnect_for_state(ConnectionState::Play, proto);
    let select_known_packs_cb = PacketRegistry::clientbound_select_known_packs(proto);
    let select_known_packs_sb = PacketRegistry::serverbound_select_known_packs(proto);
    let cfg_push_id = PacketRegistry::clientbound_resource_pack_push(proto, true);
    let play_push_id = PacketRegistry::clientbound_resource_pack_push(proto, false);
    let cfg_pop_id = PacketRegistry::clientbound_resource_pack_pop(proto, true);
    let play_pop_id = PacketRegistry::clientbound_resource_pack_pop(proto, false);
    let cfg_rp_resp_id = PacketRegistry::serverbound_resource_pack_response(proto, true);
    let play_rp_resp_id = PacketRegistry::serverbound_resource_pack_response(proto, false);
    let cfg_cookie_req_id = PacketRegistry::clientbound_cookie_request(proto, true);
    let play_cookie_req_id = PacketRegistry::clientbound_cookie_request(proto, false);
    let cfg_cookie_store_id = PacketRegistry::clientbound_store_cookie(proto, true);
    let play_cookie_store_id = PacketRegistry::clientbound_store_cookie(proto, false);
    let cfg_cookie_resp_id = PacketRegistry::serverbound_cookie_response(proto, true);
    let play_cookie_resp_id = PacketRegistry::serverbound_cookie_response(proto, false);
    let cfg_transfer_id = PacketRegistry::clientbound_transfer(proto, true);
    let play_transfer_id = PacketRegistry::clientbound_transfer(proto, false);
    let cfg_ping_cb = PacketRegistry::clientbound_config_ping(proto);
    let cfg_ping_sb = PacketRegistry::serverbound_config_ping(proto);
    let cfg_ka_cb = PacketRegistry::clientbound_config_keepalive(proto);
    let cfg_ka_sb = if proto >= 766 { 0x04 } else { 0x03 };
    let registry_data_id = PacketRegistry::clientbound_registry_data(proto);
    let active_features_id = PacketRegistry::clientbound_active_features(proto);
    let cfg_tags_id = PacketRegistry::clientbound_update_tags_config(proto);
    let play_tags_id = PacketRegistry::clientbound_update_tags_play(proto);
    let play_cs_id = PacketRegistry::serverbound_client_settings(proto);
    let play_pm_id = PacketRegistry::serverbound_plugin_message(proto);

    let mut finished_config = false;
    let mut post_join_packets = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(ProxyError::Disconnected(
                "Backend did not send JoinGame".into(),
            ));
        }
        let slice = (deadline - now).min(Duration::from_millis(500));

        tokio::select! {
            res = timeout(slice, futures_util::StreamExt::next(new_backend_framed)) => {
                match res {
                    Ok(Some(Ok(pkt))) => {
                        let pkt_id = pkt.id();
                        if (!finished_config && pkt_id == cfg_disc_id)
                            || (finished_config && pkt_id == play_disc_id)
                        {
                            let clean = decode_disconnect_reason(pkt.payload(), proto);
                            warn!(target = target_name, reason = %clean, "Backend disconnected player during InPlay config transition");
                            return Err(ProxyError::BackendHandshakeFailed(clean));
                        }
                        if pkt_id == join_id {
                            return Ok(InPlayConfigResult { join_pkt: pkt, post_join_packets });
                        }
                        if Some(pkt_id) == select_known_packs_cb {
                            if let Some(sb_kp) = select_known_packs_sb {
                                let mut kp = BytesMut::new();
                                mc_protocol::write_varint(&mut kp, 0);
                                futures_util::SinkExt::send(new_backend_framed, RawPacket::new(sb_kp, kp.freeze()))
                                    .await
                                    .map_err(ProxyError::Protocol)?;
                            }
                        } else if pkt_id == finish_cfg_id {
                            finished_config = true;
                            futures_util::SinkExt::send(new_backend_framed, RawPacket::new(finish_ack_id, Bytes::new()))
                                .await
                                .map_err(ProxyError::Protocol)?;
                        } else if Some(pkt_id) == cfg_push_id {
                            handle_inplay_config_pack_push(&pkt, proto, params, client_framed, new_backend_framed, play_push_id, cfg_rp_resp_id).await?;
                        } else if Some(pkt_id) == cfg_pop_id {
                            apply_resource_pack_pop(
                                &params.tracker.tracked_resource_packs,
                                &params.tracker.resource_pack_hashes,
                                &params.tracker.applied_pack_hashes,
                                pkt.payload(),
                            );
                            if let Some(p_pop) = play_pop_id {
                                futures_util::SinkExt::send(
                                    &mut *client_framed,
                                    RawPacket::new(p_pop, pkt.payload().clone()),
                                )
                                .await
                                .map_err(ProxyError::Protocol)?;
                            }
                        } else if Some(pkt_id) == cfg_cookie_req_id {
                            if let (Some(p_req), Ok(req)) = (play_cookie_req_id, CookieRequestPacket::decode(pkt.payload().clone())) {
                                let mut ev = crate::event::ProxyEvent::CookieRequest {
                                    player_uuid,
                                    key: req.key.clone(),
                                    allowed: true,
                                };
                                session.event_bus.post(&mut ev).await;
                                if let crate::event::ProxyEvent::CookieRequest { allowed: true, key, .. } = ev {
                                    let payload = if key != req.key {
                                        CookieRequestPacket { key }.encode()
                                    } else {
                                        pkt.payload().clone()
                                    };
                                    futures_util::SinkExt::send(&mut *client_framed, RawPacket::new(p_req, payload))
                                        .await
                                        .map_err(ProxyError::Protocol)?;
                                }
                            }
                        } else if Some(pkt_id) == cfg_cookie_store_id {
                            if let (Some(p_store), Ok(st)) = (play_cookie_store_id, StoreCookiePacket::decode(pkt.payload().clone())) {
                                let mut ev = crate::event::ProxyEvent::StoreCookie {
                                    player_uuid,
                                    key: st.key.clone(),
                                    payload: st.payload.to_vec(),
                                    allowed: true,
                                };
                                session.event_bus.post(&mut ev).await;
                                if let crate::event::ProxyEvent::StoreCookie { allowed: true, key, payload, .. } = ev {
                                    let wire = if key != st.key || payload.as_slice() != &st.payload[..] {
                                        StoreCookiePacket { key, payload }.encode()
                                    } else {
                                        pkt.payload().clone()
                                    };
                                    futures_util::SinkExt::send(&mut *client_framed, RawPacket::new(p_store, wire))
                                        .await
                                        .map_err(ProxyError::Protocol)?;
                                }
                            }
                        } else if Some(pkt_id) == cfg_transfer_id {
                            if let (Some(p_tf), Ok(tf)) = (play_transfer_id, TransferPacket::decode(pkt.payload().clone())) {
                                let mut ev = crate::event::ProxyEvent::PreTransfer {
                                    player_uuid,
                                    host: tf.host.clone(),
                                    port: tf.port,
                                    allowed: true,
                                };
                                session.event_bus.post(&mut ev).await;
                                if let crate::event::ProxyEvent::PreTransfer { allowed: true, host, port, .. } = ev {
                                    let wire = if host != tf.host || port != tf.port {
                                        TransferPacket { host, port }.encode()
                                    } else {
                                        pkt.payload().clone()
                                    };
                                    futures_util::SinkExt::send(&mut *client_framed, RawPacket::new(p_tf, wire))
                                        .await
                                        .map_err(ProxyError::Protocol)?;
                                }
                            }
                        } else if pkt_id == cfg_ping_cb {
                            futures_util::SinkExt::send(new_backend_framed, RawPacket::new(cfg_ping_sb, pkt.payload().clone()))
                                .await
                                .map_err(ProxyError::Protocol)?;
                        } else if pkt_id == cfg_ka_cb {
                            futures_util::SinkExt::send(new_backend_framed, RawPacket::new(cfg_ka_sb, pkt.payload().clone()))
                                .await
                                .map_err(ProxyError::Protocol)?;
                        } else if pkt_id == registry_data_id || pkt_id == active_features_id {
                            let mut s = &pkt.payload()[..];
                            let id_name = mc_protocol::read_string(&mut s, 32767).ok();
                            debug!(target = target_name, packet_id = pkt_id, registry = ?id_name, "Consumed Configuration registry packet cleanly in InPlay mode");
                        } else if pkt_id == cfg_tags_id {
                            if let Some(p_tags) = play_tags_id {
                                post_join_packets.push(RawPacket::new(p_tags, pkt.payload().clone()));
                            }
                        }
                    }
                    Ok(Some(Err(e))) => return Err(ProxyError::Protocol(e)),
                    Ok(None) => return Err(ProxyError::Disconnected("Backend disconnected during configuration".into())),
                    Err(_) => {}
                }
            }
            c_res = futures_util::StreamExt::next(&mut *client_framed) => {
                match c_res {
                    Some(Ok(pkt)) => {
                        let pkt_id = pkt.id();
                        if Some(pkt_id) == play_cookie_resp_id {
                            if let (Some(c_resp), Ok(resp)) = (cfg_cookie_resp_id, CookieResponsePacket::decode(pkt.payload().clone())) {
                                let mut ev = crate::event::ProxyEvent::CookieReceive {
                                    player_uuid,
                                    key: resp.key.clone(),
                                    payload: resp.payload.clone().map(|p| p.to_vec()),
                                    allowed: true,
                                };
                                session.event_bus.post(&mut ev).await;
                                if let crate::event::ProxyEvent::CookieReceive { allowed: true, key, payload, .. } = ev {
                                    let wire = if key != resp.key || payload != resp.payload.map(|p| p.to_vec()) {
                                        CookieResponsePacket { key, payload }.encode()
                                    } else {
                                        pkt.payload().clone()
                                    };
                                    futures_util::SinkExt::send(new_backend_framed, RawPacket::new(c_resp, wire))
                                        .await
                                        .map_err(ProxyError::Protocol)?;
                                }
                            }
                        } else if Some(pkt_id) == play_rp_resp_id {
                            if let Some(c_rp) = cfg_rp_resp_id {
                                track_resource_pack_response(&pkt, proto, params, session).await;
                                futures_util::SinkExt::send(new_backend_framed, RawPacket::new(c_rp, pkt.payload().clone()))
                                    .await
                                    .map_err(ProxyError::Protocol)?;
                            }
                        } else if pkt_id == play_cs_id {
                            track_client_settings_with_event(params.tracker, Some(&session.registry), &session.event_bus, player_uuid, pkt.payload()).await;
                        } else if pkt_id == play_pm_id {
                            let mut s = &pkt.payload()[..];
                            if let Ok(ch) = mc_protocol::read_string(&mut s, 64) {
                                track_serverbound_brand_and_channels(params.tracker, &ch, s, proto);
                            }
                        }
                    }
                    Some(Err(e)) => return Err(ProxyError::Protocol(e)),
                    None => return Err(ProxyError::Disconnected("Client disconnected during InPlay switch".into())),
                }
            }
        }
    }
}

async fn handle_inplay_config_pack_push(
    pkt: &RawPacket,
    proto: i32,
    params: &SwitchParams<'_>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    new_backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    play_push_id: Option<i32>,
    cfg_rp_resp_id: Option<i32>,
) -> Result<(), ProxyError> {
    if proto >= 765 && pkt.payload().len() >= 16 {
        let mut s = &pkt.payload()[..];
        if let Ok(pack_uuid) = mc_protocol::read_uuid(&mut s) {
            let _url = mc_protocol::read_string(&mut s, 32767).unwrap_or_default();
            let hash = mc_protocol::read_string(&mut s, 40).unwrap_or_default();
            let already_applied = {
                let guard = params
                    .tracker
                    .applied_pack_hashes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                !hash.is_empty() && guard.contains(&hash)
            };
            if already_applied {
                if let Some(resp_id) = cfg_rp_resp_id {
                    send_already_applied_pack_responses(new_backend_framed, resp_id, pack_uuid)
                        .await?;
                }
                return Ok(());
            }
            record_pending_pack(
                &params.tracker.tracked_resource_packs,
                &params.tracker.resource_pack_hashes,
                pack_uuid,
                hash,
            );
        }
    }
    if let Some(p_push) = play_push_id {
        futures_util::SinkExt::send(
            &mut *client_framed,
            RawPacket::new(p_push, pkt.payload().clone()),
        )
        .await
        .map_err(ProxyError::Protocol)?;
    }
    Ok(())
}

async fn track_resource_pack_response(
    pkt: &RawPacket,
    proto: i32,
    params: &SwitchParams<'_>,
    session: &SessionHandler,
) {
    let mut s = &pkt.payload()[..];
    let (pack_id, status, legacy_hash) = if proto >= 765 {
        let u = mc_protocol::read_uuid(&mut s).ok();
        let st = mc_protocol::read_varint(&mut s).unwrap_or(-1);
        (u, st, None)
    } else {
        let h = if proto <= 110 {
            mc_protocol::read_string(&mut s, 40).ok()
        } else {
            None
        };
        (None, mc_protocol::read_varint(&mut s).unwrap_or(-1), h)
    };
    record_pack_response_status(
        &params.tracker.tracked_resource_packs,
        &params.tracker.resource_pack_hashes,
        &params.tracker.applied_pack_hashes,
        pack_id,
        legacy_hash.as_deref(),
        status,
    );
    if session.event_bus.has_listeners() {
        let mut rp_ev = crate::event::ProxyEvent::ResourcePackResponse {
            player_uuid: params.profile.id,
            pack_id,
            status,
        };
        session.event_bus.post(&mut rp_ev).await;
    }
}

pub(super) async fn switch_pre_1_20_2_play_with_events(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    backend_framed: Option<&mut Framed<TcpStream, MinecraftCodec>>,
    new_backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    params: &SwitchParams<'_>,
    event_bus: Option<&crate::event::EventBus>,
) -> Result<(), ProxyError> {
    crate::session::forge::do_safe_legacy_forge_switch(
        client_framed,
        backend_framed,
        new_backend_framed,
        params,
        event_bus,
    )
    .await
}
