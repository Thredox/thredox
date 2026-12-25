pub use crate::session::status_cache::{StatusJsonCache, DEFAULT_PING_PASSTHROUGH_TTL};

use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::registry::SessionRegistry;
use crate::router::Router;
use crate::session::ConnectionPacketLimiter;
use mc_config::ProxyConfig;
use mc_protocol::{
    HandshakePacket, MinecraftCodec, NextState, PingPacket, RawPacket, StatusResponsePacket,
};
use mc_security::clean_vhost;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::Framed;

pub fn parse_port_from_addr(addr: &str) -> u16 {
    addr.rsplit_once(':')
        .and_then(|(_, p)| p.parse().ok())
        .unwrap_or(25565)
}

/// Resolves the protocol number returned in Server List Ping responses.
/// Supported protocols (`4..=777`) are echoed so compatible clients display green ping bars;
/// `0` or unsupported client versions fall back to the configured protocol (or latest `777`).
pub fn resolve_status_response_protocol(client_protocol: i32, configured_fallback: i32) -> i32 {
    if (mc_protocol::ProtocolVersion::MINIMUM..=mc_protocol::ProtocolVersion::MAXIMUM)
        .contains(&client_protocol)
    {
        client_protocol
    } else if configured_fallback >= mc_protocol::ProtocolVersion::MINIMUM {
        configured_fallback
    } else {
        mc_protocol::ProtocolVersion::MAXIMUM
    }
}

/// Handles Server List Ping (Status and Ping/Pong), adapting to client version from 1.7.x to 26.x.
#[allow(clippy::too_many_arguments)]
pub async fn handle_status(
    config: &Arc<ProxyConfig>,
    router: &Router,
    registry: &SessionRegistry,
    event_bus: &crate::event::EventBus,
    status_cache: &StatusJsonCache,
    mut framed: Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    client_addr: SocketAddr,
    client_protocol: i32,
    raw_vhost: &str,
) -> Result<(), ProxyError> {
    let status_limit = config
        .security
        .max_packet_size
        .min(MinecraftCodec::MAX_STATUS_PACKET_SIZE);
    framed.codec_mut().set_max_packet_size(status_limit);

    let mut limiter = ConnectionPacketLimiter::new(config.packet_limiter.clone());
    let timeout_dur = Duration::from_secs(config.security.handshake_timeout_secs);

    let raw_req = match timeout(timeout_dur, futures_util::StreamExt::next(&mut framed)).await {
        Ok(Some(Ok(pkt))) => {
            if !limiter.check_packet(&pkt) {
                return Err(ProxyError::Disconnected(
                    "Exceeded packet rate limit".into(),
                ));
            }
            pkt
        }
        Ok(Some(Err(e))) => return Err(ProxyError::Protocol(e)),
        Ok(None) => return Ok(()),
        Err(_) => return Ok(()),
    };

    if raw_req.id() == 0x00 {
        let response_protocol =
            resolve_status_response_protocol(client_protocol, config.status.protocol_version);

        if config.show_ping_requests {
            let client_ip = if config.enable_player_address_logging {
                client_addr.to_string()
            } else {
                "<ip address withheld>".into()
            };
            tracing::info!(
                client = %client_ip,
                protocol = response_protocol,
                "Status ping request received"
            );
        }

        let has_listeners = event_bus.has_listeners();
        let response_payload = if !has_listeners
            && config.ping_passthrough.is_disabled()
            && !config.sample_players_in_ping
        {
            status_cache.render_cached_packet_payload(
                config,
                response_protocol,
                registry.online_count(),
            )
        } else {
            let vhost_cleaned = clean_vhost(raw_vhost);
            let (motd_str, max_p, sample_list) = if has_listeners {
                let mut ping_ev = crate::event::ProxyEvent::ProxyPing {
                    motd: config.status.motd.clone(),
                    max_players: config.status.max_players,
                    online_players: registry.online_count(),
                    sample_players: Vec::new(),
                };
                event_bus.post(&mut ping_ev).await;
                match ping_ev {
                    crate::event::ProxyEvent::ProxyPing {
                        motd,
                        max_players,
                        sample_players,
                        ..
                    } => (motd, max_players, sample_players),
                    _ => (
                        config.status.motd.clone(),
                        config.status.max_players,
                        Vec::new(),
                    ),
                }
            } else {
                (
                    config.status.motd.clone(),
                    config.status.max_players,
                    Vec::new(),
                )
            };

            let json_resp = if !config.ping_passthrough.is_disabled() {
                if let Some(passthrough_json) = fetch_backend_ping_with_cache(
                    config,
                    router,
                    registry,
                    Some(status_cache),
                    response_protocol,
                    &motd_str,
                    max_p,
                    &sample_list,
                    vhost_cleaned,
                )
                .await
                {
                    passthrough_json
                } else {
                    format_local_status_json(
                        config,
                        registry,
                        response_protocol,
                        &motd_str,
                        max_p,
                        &sample_list,
                    )
                }
            } else {
                format_local_status_json(
                    config,
                    registry,
                    response_protocol,
                    &motd_str,
                    max_p,
                    &sample_list,
                )
            };

            StatusResponsePacket {
                json_response: json_resp,
            }
            .encode()
        };

        // Temporarily allow outbound StatusResponse payloads carrying a 64x64 favicon (> 4 KiB)
        // while restoring the tight inbound limit immediately before reading PingRequest.
        framed
            .codec_mut()
            .set_max_packet_size(config.security.max_packet_size);
        let send_res = futures_util::SinkExt::send(
            &mut framed,
            RawPacket::new(StatusResponsePacket::PACKET_ID, response_payload),
        )
        .await;
        framed.codec_mut().set_max_packet_size(status_limit);
        send_res?;
    }

    match timeout(timeout_dur, futures_util::StreamExt::next(&mut framed)).await {
        Ok(Some(Ok(ping_raw))) => {
            if !limiter.check_packet(&ping_raw) {
                return Err(ProxyError::Disconnected(
                    "Exceeded packet rate limit".into(),
                ));
            }
            if ping_raw.id() == PingPacket::PACKET_ID {
                let pong_payload = if ping_raw.payload().len() == 8 {
                    ping_raw.payload().clone()
                } else {
                    let ping = PingPacket::decode(ping_raw.payload().clone())?;
                    ping.encode()
                };
                futures_util::SinkExt::send(
                    &mut framed,
                    RawPacket::new(PingPacket::PACKET_ID, pong_payload),
                )
                .await?;
            }
        }
        Ok(Some(Err(e @ mc_protocol::ProtocolError::PacketTooLarge { .. }))) => {
            return Err(ProxyError::Protocol(e));
        }
        _ => {}
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn fetch_backend_ping(
    cfg: &ProxyConfig,
    router: &Router,
    registry: &SessionRegistry,
    client_protocol: i32,
    motd: &str,
    max_players: i32,
    sample: &[(String, uuid::Uuid)],
    vhost: &str,
) -> Option<String> {
    fetch_backend_ping_with_cache(
        cfg,
        router,
        registry,
        None,
        client_protocol,
        motd,
        max_players,
        sample,
        vhost,
    )
    .await
}

/// Fetches backend Server List Ping metadata using an optional short-lived shared TTL cache.
#[allow(clippy::too_many_arguments)]
pub async fn fetch_backend_ping_with_cache(
    cfg: &ProxyConfig,
    router: &Router,
    registry: &SessionRegistry,
    status_cache: Option<&StatusJsonCache>,
    client_protocol: i32,
    motd: &str,
    max_players: i32,
    sample: &[(String, uuid::Uuid)],
    vhost: &str,
) -> Option<String> {
    if cfg.ping_passthrough.is_disabled() {
        return None;
    }

    let candidates = router.resolve_candidates(vhost);
    for candidate in &candidates {
        if let Some(cache) = status_cache {
            if let Some(cached) = cache.get_passthrough(&candidate.address, client_protocol) {
                return merge_backend_ping_json(
                    cfg,
                    registry,
                    client_protocol,
                    motd,
                    max_players,
                    sample,
                    &cached,
                );
            }
            let inflight = cache.inflight_lock(&candidate.address, client_protocol);
            let _guard = inflight.lock().await;
            if let Some(cached) = cache.get_passthrough(&candidate.address, client_protocol) {
                return merge_backend_ping_json(
                    cfg,
                    registry,
                    client_protocol,
                    motd,
                    max_players,
                    sample,
                    &cached,
                );
            }
            if let Some(backend_json) =
                query_backend_status_json(&candidate.address, client_protocol).await
            {
                let backend_arc = Arc::new(backend_json);
                cache.insert_passthrough(
                    &candidate.address,
                    client_protocol,
                    Arc::clone(&backend_arc),
                );
                return merge_backend_ping_json(
                    cfg,
                    registry,
                    client_protocol,
                    motd,
                    max_players,
                    sample,
                    &backend_arc,
                );
            }
        } else if let Some(backend_json) =
            query_backend_status_json(&candidate.address, client_protocol).await
        {
            return merge_backend_ping_json(
                cfg,
                registry,
                client_protocol,
                motd,
                max_players,
                sample,
                &backend_json,
            );
        }
    }

    None
}

async fn query_backend_status_json(
    server_addr: &str,
    client_protocol: i32,
) -> Option<serde_json::Value> {
    let stream = timeout(Duration::from_millis(500), TcpStream::connect(server_addr))
        .await
        .ok()?
        .ok()?;
    let codec = MinecraftCodec::new();
    let mut framed = Framed::new(stream, codec);

    let hs = HandshakePacket {
        protocol_version: client_protocol,
        server_address: clean_vhost(server_addr).to_string(),
        server_port: parse_port_from_addr(server_addr),
        next_state: NextState::Status,
    };
    futures_util::SinkExt::send(
        &mut framed,
        RawPacket::new(HandshakePacket::PACKET_ID, hs.encode()),
    )
    .await
    .ok()?;
    futures_util::SinkExt::send(&mut framed, RawPacket::new(0x00, bytes::Bytes::new()))
        .await
        .ok()?;

    let resp_pkt = timeout(
        Duration::from_millis(600),
        futures_util::StreamExt::next(&mut framed),
    )
    .await
    .ok()??
    .ok()?;
    if resp_pkt.id() != 0x00 {
        return None;
    }
    let status_resp = StatusResponsePacket::decode(resp_pkt.payload().clone()).ok()?;
    serde_json::from_str(&status_resp.json_response).ok()
}

fn merge_backend_ping_json(
    cfg: &ProxyConfig,
    registry: &SessionRegistry,
    client_protocol: i32,
    motd: &str,
    max_players: i32,
    sample: &[(String, uuid::Uuid)],
    backend_json: &serde_json::Value,
) -> Option<String> {
    let mut local = serde_json::from_str::<serde_json::Value>(&format_local_status_json(
        cfg,
        registry,
        client_protocol,
        motd,
        max_players,
        sample,
    ))
    .ok()?;

    if cfg.ping_passthrough.pass_description() {
        if let Some(desc) = backend_json.get("description") {
            local["description"] = desc.clone();
        }
    }
    if cfg.ping_passthrough.pass_version() {
        if let Some(ver) = backend_json.get("version") {
            local["version"] = ver.clone();
        }
    }
    if cfg.ping_passthrough.pass_players() {
        if let Some(players) = backend_json.get("players") {
            local["players"] = players.clone();
        }
    }
    if cfg.ping_passthrough.pass_favicon() {
        if let Some(fav) = backend_json.get("favicon") {
            local["favicon"] = fav.clone();
        }
    }
    if cfg.ping_passthrough.pass_modinfo() {
        if let Some(mods) = backend_json.get("modinfo") {
            local["modinfo"] = mods.clone();
        }
        if let Some(forge_data) = backend_json.get("forgeData") {
            local["forgeData"] = forge_data.clone();
        }
    }

    Some(local.to_string())
}

pub fn format_local_status_json(
    cfg: &ProxyConfig,
    registry: &SessionRegistry,
    response_protocol: i32,
    motd: &str,
    max_players: i32,
    sample: &[(String, uuid::Uuid)],
) -> String {
    let sample_json: Vec<serde_json::Value> = if !sample.is_empty() {
        sample
            .iter()
            .map(|(name, id)| serde_json::json!({ "name": name, "id": id.to_string() }))
            .collect()
    } else if cfg.sample_players_in_ping {
        registry
            .sampleable_players()
            .into_iter()
            .take(10)
            .map(|p| serde_json::json!({ "name": p.username, "id": p.uuid.to_string() }))
            .collect()
    } else {
        Vec::new()
    };

    let mut root = serde_json::json!({
        "version": {
            "name": cfg.status.version_name,
            "protocol": response_protocol
        },
        "players": {
            "max": max_players,
            "online": registry.online_count(),
            "sample": sample_json
        },
        "description": crate::text_component::TextComponent::parse(motd).to_json_value(response_protocol),
        "favicon": cfg.status.favicon
    });

    if cfg.announce_forge {
        root["modinfo"] = serde_json::to_value(mc_protocol::ModInfo::default_fml())
            .unwrap_or_else(|_| serde_json::json!({ "type": "FML", "modList": [] }));
    }

    root.to_string()
}
