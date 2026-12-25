use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::event::{with_event_player_uuid, EventBus, ProxyEvent};
use crate::session::resource_pack::{
    apply_resource_pack_pop, record_pending_pack, send_already_applied_pack_responses,
};
use crate::session::state_tracker::SessionStateTracker;
use bytes::BytesMut;
use mc_protocol::{
    CookieRequestPacket, CookieResponsePacket, MinecraftCodec, PacketRegistry, RawPacket,
    SelectKnownPacksPacket, StoreCookiePacket, TransferPacket,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;
use tracing::{debug, warn};
use uuid::Uuid;

/// Outcome when evaluating an intercepted Configuration packet before fallback forwarding.
pub enum ConfigForwardAction {
    Handled,
    PassThrough(RawPacket),
}

/// Checks whether a clientbound Config packet ID represents `SelectKnownPacks` without aliasing `26.3` IDs.
pub fn is_select_known_packs_packet(
    pkt_id: i32,
    select_known_packs_cb: Option<i32>,
    protocol_version: i32,
) -> bool {
    Some(pkt_id) == select_known_packs_cb
        || (protocol_version < 766 && (pkt_id == 0x0E || pkt_id == 0x0F))
}

/// Dispatches `ProxyEvent::PluginMessage` for Clientbound Configuration `CustomPayload` packets
/// (e.g. NeoForge `neoforge:*`, `fml:*`, `c:*`).
pub async fn handle_clientbound_config_plugin_message(
    pkt: RawPacket,
    protocol_version: i32,
    event_bus: &EventBus,
    player_uuid: Uuid,
) -> Result<Option<RawPacket>, ProxyError> {
    if pkt.id() != PacketRegistry::clientbound_config_plugin_message(protocol_version) {
        return Ok(Some(pkt));
    }
    if !event_bus.has_plugin_message_listeners() {
        return Ok(Some(pkt));
    }
    let mut slice = &pkt.payload()[..];
    let Ok(channel) = mc_protocol::read_string(&mut slice, 32_767) else {
        return Ok(Some(pkt));
    };
    let mut ev = ProxyEvent::PluginMessage {
        channel: channel.clone(),
        data: slice.to_vec(),
        cancelled: false,
    };
    with_event_player_uuid(player_uuid, event_bus.post(&mut ev)).await;
    match ev {
        ProxyEvent::PluginMessage {
            cancelled: true, ..
        } => Ok(None),
        ProxyEvent::PluginMessage {
            channel: new_ch,
            data: new_data,
            cancelled: false,
        } if new_ch != channel || new_data.as_slice() != slice => {
            let wire =
                mc_protocol::encode_plugin_message_payload(&new_ch, &new_data, protocol_version)?;
            Ok(Some(RawPacket::new(pkt.id(), wire)))
        }
        _ => Ok(Some(pkt)),
    }
}

/// Handles spoof prevention, channel/brand capture, and `ProxyEvent::PluginMessage` on
/// Serverbound Configuration `CustomPayload` packets (`neoforge:*`, `fml:*`, `c:*`, etc.).
pub async fn handle_serverbound_config_plugin_message(
    pkt: RawPacket,
    protocol_version: i32,
    target_server_name: &str,
    event_bus: &EventBus,
    tracker: Option<&SessionStateTracker>,
    player_uuid: Uuid,
) -> Result<Option<RawPacket>, ProxyError> {
    if pkt.id() != PacketRegistry::serverbound_config_plugin_message(protocol_version) {
        return Ok(Some(pkt));
    }
    let mut s = &pkt.payload()[..];
    let Ok(ch) = mc_protocol::read_string(&mut s, 32_767) else {
        return Ok(Some(pkt));
    };
    if ch.eq_ignore_ascii_case("bungeecord:main") || ch.eq_ignore_ascii_case("bungeecord") {
        warn!(
            server = %target_server_name,
            player_uuid = %player_uuid,
            channel = %ch,
            "Blocked client-originated BungeeCord plugin message during config phase"
        );
        return Ok(None);
    }

    if event_bus.has_plugin_message_listeners() {
        let mut ev = ProxyEvent::PluginMessage {
            channel: ch.clone(),
            data: s.to_vec(),
            cancelled: false,
        };
        with_event_player_uuid(player_uuid, event_bus.post(&mut ev)).await;
        match ev {
            ProxyEvent::PluginMessage {
                cancelled: true, ..
            } => return Ok(None),
            ProxyEvent::PluginMessage {
                channel: new_ch,
                data: new_data,
                ..
            } if new_ch != ch || new_data.as_slice() != s => {
                if new_ch.eq_ignore_ascii_case("bungeecord:main")
                    || new_ch.eq_ignore_ascii_case("bungeecord")
                {
                    return Ok(None);
                }
                let wire = mc_protocol::encode_plugin_message_payload(
                    &new_ch,
                    &new_data,
                    protocol_version,
                )?;
                if let Some(t) = tracker {
                    crate::session::track_serverbound_brand_and_channels(
                        t,
                        &new_ch,
                        &new_data,
                        protocol_version,
                    );
                }
                return Ok(Some(RawPacket::new(pkt.id(), wire)));
            }
            _ => {}
        }
    }

    if let Some(t) = tracker {
        crate::session::track_serverbound_brand_and_channels(t, &ch, s, protocol_version);
    }
    Ok(Some(pkt))
}

/// Handles Configuration resource pack push/pop/known-packs deduplication.
#[allow(clippy::too_many_arguments)]
pub async fn handle_config_resource_and_known_packs(
    pkt: RawPacket,
    protocol_version: i32,
    target_server_name: &str,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    applied_pack_hashes: &Arc<Mutex<HashSet<String>>>,
    tracked_resource_packs: &Arc<Mutex<HashSet<Uuid>>>,
    pack_hashes: &Arc<Mutex<HashMap<Uuid, String>>>,
    push_id_opt: Option<i32>,
    pop_id_opt: Option<i32>,
    resp_id_opt: Option<i32>,
    select_known_packs_cb: Option<i32>,
    backend_sent_known_packs: &mut bool,
) -> Result<ConfigForwardAction, ProxyError> {
    let pkt_id = pkt.id();
    if let Some(push_id) = push_id_opt {
        if protocol_version >= 765 && pkt_id == push_id && pkt.payload().len() >= 16 {
            let mut s = &pkt.payload()[..];
            if let Ok(pack_uuid) = mc_protocol::read_uuid(&mut s) {
                let _url = mc_protocol::read_string(&mut s, 32767).unwrap_or_default();
                let hash = mc_protocol::read_string(&mut s, 40).unwrap_or_default();
                let already_applied = {
                    let guard = applied_pack_hashes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    !hash.is_empty() && guard.contains(&hash)
                };
                if already_applied {
                    if let Some(resp_id) = resp_id_opt {
                        send_already_applied_pack_responses(backend_framed, resp_id, pack_uuid)
                            .await?;
                    }
                    return Ok(ConfigForwardAction::Handled);
                }
                record_pending_pack(tracked_resource_packs, pack_hashes, pack_uuid, hash);
            }
        }
    }

    if let Some(pop_id) = pop_id_opt {
        if pkt_id == pop_id {
            apply_resource_pack_pop(
                tracked_resource_packs,
                pack_hashes,
                applied_pack_hashes,
                pkt.payload(),
            );
        }
    }

    if is_select_known_packs_packet(pkt_id, select_known_packs_cb, protocol_version) {
        if protocol_version < 766 {
            let mut kp = BytesMut::new();
            mc_protocol::write_varint(&mut kp, 0);
            futures_util::SinkExt::send(backend_framed, RawPacket::new(0x07, kp.freeze()))
                .await
                .map_err(ProxyError::Protocol)?;
            return Ok(ConfigForwardAction::Handled);
        } else if let Ok(known_packs_pkt) = SelectKnownPacksPacket::decode(pkt.payload().clone()) {
            *backend_sent_known_packs = true;
            debug!(
                server = %target_server_name,
                packs_count = known_packs_pkt.packs.len(),
                "Received SelectKnownPacks from backend"
            );
        }
    }

    Ok(ConfigForwardAction::PassThrough(pkt))
}

/// Handles CookieRequest, StoreCookie, ServerLinks, and Transfer events in Configuration state.
#[allow(clippy::too_many_arguments)]
pub async fn handle_config_cookie_links_and_transfer(
    pkt: RawPacket,
    target_server_name: &str,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    event_bus: &EventBus,
    player_uuid: Uuid,
    cookie_req_id: Option<i32>,
    cookie_store_id: Option<i32>,
    server_links_id: Option<i32>,
    transfer_cfg_id: Option<i32>,
) -> Result<ConfigForwardAction, ProxyError> {
    let pkt_id = pkt.id();

    if Some(pkt_id) == cookie_req_id {
        if let Ok(req) = CookieRequestPacket::decode(pkt.payload().clone()) {
            debug!(server = %target_server_name, key = %req.key, "Received CookieRequest from backend in config");
            let mut ev = ProxyEvent::CookieRequest {
                player_uuid,
                key: req.key.clone(),
                allowed: true,
            };
            event_bus.post(&mut ev).await;
            if let ProxyEvent::CookieRequest { allowed, key, .. } = ev {
                if !allowed {
                    return Ok(ConfigForwardAction::Handled);
                }
                let out_pkt = if key != req.key {
                    RawPacket::new(pkt_id, CookieRequestPacket { key }.encode())
                } else {
                    pkt
                };
                futures_util::SinkExt::send(client_framed, out_pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
                return Ok(ConfigForwardAction::Handled);
            }
        }
    }

    if Some(pkt_id) == cookie_store_id {
        if let Ok(st) = StoreCookiePacket::decode(pkt.payload().clone()) {
            debug!(server = %target_server_name, key = %st.key, len = st.payload.len(), "Received StoreCookie from backend in config");
            let mut ev = ProxyEvent::StoreCookie {
                player_uuid,
                key: st.key.clone(),
                payload: st.payload.to_vec(),
                allowed: true,
            };
            event_bus.post(&mut ev).await;
            if let ProxyEvent::StoreCookie {
                allowed,
                key,
                payload,
                ..
            } = ev
            {
                if !allowed {
                    return Ok(ConfigForwardAction::Handled);
                }
                let out_pkt = if key != st.key || payload.as_slice() != &st.payload[..] {
                    RawPacket::new(pkt_id, StoreCookiePacket { key, payload }.encode())
                } else {
                    pkt
                };
                futures_util::SinkExt::send(client_framed, out_pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
                return Ok(ConfigForwardAction::Handled);
            }
        }
    }

    if Some(pkt_id) == server_links_id {
        if let Ok(links) = mc_protocol::ServerLinksPacket::decode(pkt.payload().clone()) {
            debug!(server = %target_server_name, links_count = links.links.len(), "Received ServerLinks in config");
            let mut ev = ProxyEvent::ServerLinks {
                player_uuid,
                allowed: true,
            };
            event_bus.post(&mut ev).await;
            if let ProxyEvent::ServerLinks { allowed: false, .. } = ev {
                return Ok(ConfigForwardAction::Handled);
            }
        }
    }

    if Some(pkt_id) == transfer_cfg_id {
        if let Ok(tf) = TransferPacket::decode(pkt.payload().clone()) {
            debug!(server = %target_server_name, host = %tf.host, port = tf.port, "Received TransferPacket in config");
            let mut ev = ProxyEvent::PreTransfer {
                player_uuid,
                host: tf.host.clone(),
                port: tf.port,
                allowed: true,
            };
            event_bus.post(&mut ev).await;
            if let ProxyEvent::PreTransfer {
                allowed,
                host,
                port,
                ..
            } = ev
            {
                if !allowed {
                    return Ok(ConfigForwardAction::Handled);
                }
                let out_pkt = if host != tf.host || port != tf.port {
                    RawPacket::new(pkt_id, TransferPacket { host, port }.encode())
                } else {
                    pkt
                };
                futures_util::SinkExt::send(client_framed, out_pkt)
                    .await
                    .map_err(ProxyError::Protocol)?;
                return Ok(ConfigForwardAction::Handled);
            }
        }
    }

    Ok(ConfigForwardAction::PassThrough(pkt))
}

/// Handles serverbound `CookieResponse` in Configuration state.
pub async fn handle_serverbound_cookie_response(
    pkt: RawPacket,
    target_server_name: &str,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    event_bus: &EventBus,
    player_uuid: Uuid,
) -> Result<ConfigForwardAction, ProxyError> {
    let pkt_id = pkt.id();
    let Ok(resp) = CookieResponsePacket::decode(pkt.payload().clone()) else {
        return Ok(ConfigForwardAction::PassThrough(pkt));
    };
    debug!(server = %target_server_name, key = %resp.key, "Client sent CookieResponse in config");
    let mut ev = ProxyEvent::CookieReceive {
        player_uuid,
        key: resp.key.clone(),
        payload: resp.payload.clone().map(|p| p.to_vec()),
        allowed: true,
    };
    event_bus.post(&mut ev).await;
    if let ProxyEvent::CookieReceive {
        allowed,
        key,
        payload,
        ..
    } = ev
    {
        if !allowed {
            return Ok(ConfigForwardAction::Handled);
        }
        let out_pkt = if key != resp.key || payload != resp.payload.map(|p| p.to_vec()) {
            RawPacket::new(pkt_id, CookieResponsePacket { key, payload }.encode())
        } else {
            pkt
        };
        futures_util::SinkExt::send(backend_framed, out_pkt)
            .await
            .map_err(ProxyError::Protocol)?;
        return Ok(ConfigForwardAction::Handled);
    }
    Ok(ConfigForwardAction::PassThrough(pkt))
}
