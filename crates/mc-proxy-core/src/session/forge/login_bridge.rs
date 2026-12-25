use crate::error::ProxyError;
use crate::event::{EventBus, ProxyEvent};
use crate::session::login::backend_connect::{BackendLoginParams, BackendLoginPhase};
use bytes::Bytes;
use mc_config::ForwardingMode;
use mc_protocol::forwarding::{
    create_modern_forwarding_data_ext, ForwardedPlayerKey, MODERN_FORWARDING_CHANNEL,
};
use mc_protocol::{
    ConnectionType, HandshakePacket, LoginPluginRequestPacket, LoginPluginResponsePacket,
    LoginStartPacket, MinecraftCodec, NextState, RawPacket, SetCompressionPacket,
    FML_HANDSHAKE_CHANNEL, FML_LOGIN_WRAPPER_CHANNEL,
};
use mc_security::clean_vhost;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use tracing::{debug, warn};

/// Maximum concurrent in-flight `LoginPluginRequest` entries tracked per login attempt.
pub const MAX_IN_FLIGHT_LOGIN_PLUGINS: usize = 64;

#[derive(Debug, Clone)]
pub struct PendingLoginPlugin {
    pub backend_id: i32,
    pub channel: String,
    pub created_at: Instant,
}

/// Bounded message-ID translation table for bidirectional Login plugin exchanges (`0x04` <-> `0x02`).
#[derive(Debug)]
pub struct LoginPluginBridgeTable {
    entries: HashMap<i32, PendingLoginPlugin>,
    next_alloc_id: i32,
    ttl: Duration,
}

impl LoginPluginBridgeTable {
    /// Creates an empty bridge table enforcing the given per-request expiration duration.
    pub fn new(ttl: Duration) -> Self {
        Self {
            entries: HashMap::new(),
            next_alloc_id: 1,
            ttl,
        }
    }

    /// Removes expired in-flight requests so stalled clients cannot leak memory.
    pub fn evict_expired(&mut self, now: Instant) -> Vec<PendingLoginPlugin> {
        let mut expired = Vec::new();
        self.entries.retain(|_, v| {
            if now.duration_since(v.created_at) > self.ttl {
                expired.push(v.clone());
                false
            } else {
                true
            }
        });
        expired
    }

    /// Registers a backend `message_id`, preserving it when free or allocating a collision-free proxy ID.
    pub fn register(&mut self, backend_id: i32, channel: String) -> Option<i32> {
        let now = Instant::now();
        self.evict_expired(now);
        if self.entries.len() >= MAX_IN_FLIGHT_LOGIN_PLUGINS {
            return None;
        }
        let proxy_id = if !self.entries.contains_key(&backend_id) {
            backend_id
        } else {
            let mut candidate = self.next_alloc_id;
            while self.entries.contains_key(&candidate) {
                candidate = candidate.wrapping_add(1);
            }
            self.next_alloc_id = candidate.wrapping_add(1);
            candidate
        };
        self.entries.insert(
            proxy_id,
            PendingLoginPlugin {
                backend_id,
                channel,
                created_at: now,
            },
        );
        Some(proxy_id)
    }

    /// Looks up and removes the pending entry matching the client's response ID.
    pub fn take(&mut self, proxy_id: i32) -> Option<PendingLoginPlugin> {
        self.entries.remove(&proxy_id)
    }

    /// Returns true if any plugin request is currently awaiting a client response.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Builds the backend Handshake `server_address` preserving forwarding fields and modded tokens.
pub fn build_backend_handshake_address(
    clean_address: &str,
    player_ip: &str,
    params: &BackendLoginParams<'_>,
    forwarding_mode: ForwardingMode,
    forwarding_secret: &str,
) -> String {
    let conn_type = params
        .forge_token
        .as_deref()
        .and_then(|t| ConnectionType::from_token_and_protocol(t, params.handshake.protocol_version))
        .unwrap_or_else(|| {
            ConnectionType::parse_handshake_address(
                &params.handshake.server_address,
                params.handshake.protocol_version,
            )
            .1
        });
    let effective_suffix = conn_type.marker().map(str::to_string);
    let address_with_marker = match &effective_suffix {
        Some(marker) => format!("{clean_address}{marker}"),
        None => clean_address.to_string(),
    };

    let adjusted_profile = conn_type.add_game_profile_tokens_if_required(
        params.profile,
        forwarding_mode == ForwardingMode::LegacyBungee,
    );

    match forwarding_mode {
        ForwardingMode::LegacyBungee => mc_protocol::create_legacy_forwarding_address(
            &address_with_marker,
            player_ip,
            &adjusted_profile,
        ),
        ForwardingMode::BungeeGuard => mc_protocol::create_bungeeguard_forwarding_address(
            &address_with_marker,
            player_ip,
            &adjusted_profile,
            forwarding_secret,
        ),
        ForwardingMode::Modern | ForwardingMode::None => address_with_marker,
    }
}

/// Executes the backend Login sequence with optional `EventBus` dispatching and concurrent
/// `LoginPluginRequest` <-> `LoginPluginResponse` bridging during `InitialLogin`.
pub async fn run_backend_login_loop(
    forwarding_mode: ForwardingMode,
    forwarding_secret: &str,
    compression_level: u32,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    params: BackendLoginParams<'_>,
    player_key: Option<&ForwardedPlayerKey>,
    event_bus: Option<&EventBus>,
) -> Result<(), ProxyError> {
    run_backend_login_loop_with_limit(
        forwarding_mode,
        forwarding_secret,
        compression_level,
        backend_framed,
        params,
        player_key,
        event_bus,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_backend_login_loop_with_limit(
    forwarding_mode: ForwardingMode,
    forwarding_secret: &str,
    compression_level: u32,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    mut params: BackendLoginParams<'_>,
    player_key: Option<&ForwardedPlayerKey>,
    event_bus: Option<&EventBus>,
    client_max_packet_size: Option<usize>,
) -> Result<(), ProxyError> {
    let clean_address = clean_vhost(&params.handshake.server_address).to_string();
    let player_ip = params.client_addr.ip().to_string();
    let server_address = build_backend_handshake_address(
        &clean_address,
        &player_ip,
        &params,
        forwarding_mode,
        forwarding_secret,
    );

    let backend_handshake = HandshakePacket {
        protocol_version: params.handshake.protocol_version,
        server_address,
        server_port: crate::session::parse_port_from_addr(&params.server.address),
        next_state: NextState::Login,
    };
    futures_util::SinkExt::feed(
        backend_framed,
        RawPacket::new(HandshakePacket::PACKET_ID, backend_handshake.encode()),
    )
    .await?;

    let backend_login_start = LoginStartPacket {
        username: params.profile.name.clone(),
        player_uuid: if params.handshake.protocol_version >= 760 {
            Some(params.profile.id)
        } else {
            None
        },
        player_key: None,
    };
    futures_util::SinkExt::send(
        backend_framed,
        RawPacket::new(
            LoginStartPacket::PACKET_ID,
            backend_login_start.encode_for_protocol(params.handshake.protocol_version),
        ),
    )
    .await?;

    let mut bridge_table = LoginPluginBridgeTable::new(params.timeout_dur);
    let mut saw_fml_login_on_switch = false;
    let deadline = tokio::time::Instant::now() + params.timeout_dur;
    let mut login_done = false;

    while !login_done {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(ProxyError::Security(mc_security::SecurityError::Timeout {
                stage: "BackendLogin",
                elapsed_secs: params.timeout_dur.as_secs(),
            }));
        }

        // Flush responses to expired in-flight requests if any expired.
        for expired in bridge_table.evict_expired(Instant::now()) {
            send_unsuccessful_login_plugin_response(backend_framed, expired.backend_id).await?;
        }

        let poll_client = params.client_phase == BackendLoginPhase::InitialLogin
            && !params.is_switch
            && !bridge_table.is_empty()
            && params.client_framed.is_some();

        let remaining = deadline
            .saturating_duration_since(now)
            .min(Duration::from_millis(500));

        tokio::select! {
            b_res = timeout(remaining, futures_util::StreamExt::next(backend_framed)) => {
                let backend_pkt = match b_res {
                    Ok(Some(Ok(pkt))) => pkt,
                    Ok(Some(Err(e))) => return Err(ProxyError::Protocol(e)),
                    Ok(None) => {
                        if saw_fml_login_on_switch {
                            return Err(ProxyError::BackendHandshakeFailed(
                                "Cannot switch into Forge 1.13-1.20.1 backend from Play state (FML2/FML3 login handshake unsupported after login)".into(),
                            ));
                        }
                        return Err(ProxyError::Disconnected("Backend closed during login".into()));
                    }
                    Err(_) => continue,
                };

                match backend_pkt.id() {
                    0x00 => {
                        let clean_reason = decode_login_disconnect_reason(backend_pkt.payload());
                        warn!(server = %params.server.name, reason = %clean_reason, "Backend server rejected player login");
                        if saw_fml_login_on_switch && clean_reason.is_empty() {
                            return Err(ProxyError::BackendHandshakeFailed(
                                "Cannot switch into Forge 1.13-1.20.1 backend from Play state (FML2/FML3 login handshake unsupported after login)".into(),
                            ));
                        }
                        return Err(ProxyError::BackendHandshakeFailed(clean_reason));
                    }
                    0x01 => {
                        return Err(ProxyError::BackendHandshakeFailed(
                            "Backend requested offline/online encryption; ensure server is in offline/bungee mode".into(),
                        ));
                    }
                    0x02 => {
                        login_done = true;
                    }
                    0x03 => {
                        let comp = SetCompressionPacket::decode(backend_pkt.payload().clone())?;
                        if comp.threshold >= 0 {
                            backend_framed.codec_mut().set_compression(Some(comp.threshold));
                            backend_framed.codec_mut().set_compression_level(compression_level);
                        }
                    }
                    0x04 => {
                        let blocked_fml = handle_login_plugin_request(
                            backend_framed,
                            &backend_pkt,
                            forwarding_mode,
                            forwarding_secret,
                            &mut params,
                            player_key,
                            event_bus,
                            &mut bridge_table,
                            client_max_packet_size,
                        )
                        .await?;
                        if blocked_fml {
                            saw_fml_login_on_switch = true;
                        }
                    }
                    _ => {}
                }
            }
            c_res = async {
                match params.client_framed.as_deref_mut() {
                    Some(client) if poll_client => futures_util::StreamExt::next(client).await,
                    _ => std::future::pending().await,
                }
            } => {
                match c_res {
                    Some(Ok(c_pkt)) => {
                        if c_pkt.id() == LoginPluginResponsePacket::PACKET_ID {
                            if let Ok(resp) = LoginPluginResponsePacket::decode(c_pkt.payload().clone()) {
                                if let Some(pending) = bridge_table.take(resp.message_id) {
                                    let mapped = LoginPluginResponsePacket {
                                        message_id: pending.backend_id,
                                        successful: resp.successful,
                                        data: resp.data,
                                    };
                                    futures_util::SinkExt::send(
                                        backend_framed,
                                        RawPacket::new(LoginPluginResponsePacket::PACKET_ID, mapped.encode()),
                                    )
                                    .await?;
                                }
                            }
                        }
                    }
                    Some(Err(e)) => return Err(ProxyError::Protocol(e)),
                    None => {
                        return Err(ProxyError::Disconnected(
                            "Client closed waiting for LoginPluginResponse".into(),
                        ));
                    }
                }
            }
        }
    }

    if params.handshake.protocol_version >= 764 {
        futures_util::SinkExt::send(backend_framed, RawPacket::new(0x03, Bytes::new())).await?;
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn handle_login_plugin_request(
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    backend_pkt: &RawPacket,
    forwarding_mode: ForwardingMode,
    forwarding_secret: &str,
    params: &mut BackendLoginParams<'_>,
    player_key: Option<&ForwardedPlayerKey>,
    event_bus: Option<&EventBus>,
    bridge_table: &mut LoginPluginBridgeTable,
    client_max_packet_size: Option<usize>,
) -> Result<bool, ProxyError> {
    let req = LoginPluginRequestPacket::decode(backend_pkt.payload().clone())?;
    if req.channel == MODERN_FORWARDING_CHANNEL {
        if forwarding_mode == ForwardingMode::Modern {
            let fwd_data =
                build_modern_forwarding_payload(forwarding_secret, params, player_key, &req.data)?;
            send_login_plugin_response(backend_framed, req.message_id, true, fwd_data).await?;
        } else {
            send_unsuccessful_login_plugin_response(backend_framed, req.message_id).await?;
        }
        return Ok(false);
    }

    if params.client_phase != BackendLoginPhase::InitialLogin || params.is_switch {
        // Client is already in Play or Limbo state; never forward LoginPluginRequest (0x04) to client.
        let is_fml_login = req.channel == FML_LOGIN_WRAPPER_CHANNEL
            || req.channel == FML_HANDSHAKE_CHANNEL
            || req.channel.starts_with("fml:");
        send_unsuccessful_login_plugin_response(backend_framed, req.message_id).await?;
        return Ok(is_fml_login);
    }

    if let Some(bus) = event_bus {
        if bus.has_listeners() {
            let mut ev = ProxyEvent::LoginPluginMessage {
                player_uuid: params.profile.id,
                username: params.profile.name.clone(),
                server_name: params.server.name.clone(),
                channel: req.channel.clone(),
                data: req.data.clone(),
                sequence_id: req.message_id,
                response: None,
            };
            bus.post(&mut ev).await;
            if let ProxyEvent::LoginPluginMessage {
                response: Some(reply_data),
                ..
            } = ev
            {
                send_login_plugin_response(backend_framed, req.message_id, true, reply_data)
                    .await?;
                return Ok(false);
            }
        }
    }

    if let Some(client) = params.client_framed.as_deref_mut() {
        let Some(proxy_id) = bridge_table.register(req.message_id, req.channel.clone()) else {
            warn!(
                server = %params.server.name,
                channel = %req.channel,
                "In-flight LoginPluginRequest table reached limit; rejecting request"
            );
            send_unsuccessful_login_plugin_response(backend_framed, req.message_id).await?;
            return Ok(false);
        };
        // Widen client frame limit to the vanilla 1 MiB LoginPluginResponse ceiling only when
        // custom LoginPluginRequest bridging (e.g. Modern Forge FML2/FML3) is actually active.
        let login_plugin_limit = client_max_packet_size
            .map_or(MinecraftCodec::MAX_LOGIN_PLUGIN_PACKET_SIZE, |cfg_max| {
                cfg_max.min(MinecraftCodec::MAX_LOGIN_PLUGIN_PACKET_SIZE)
            });
        if client.codec().max_packet_size() < login_plugin_limit {
            client.codec_mut().set_max_packet_size(login_plugin_limit);
        }
        debug!(
            channel = %req.channel,
            backend_id = req.message_id,
            proxy_id = proxy_id,
            "Bridging backend LoginPluginRequest to client"
        );
        let mapped_req = LoginPluginRequestPacket {
            message_id: proxy_id,
            channel: req.channel,
            data: req.data,
        };
        futures_util::SinkExt::send(
            client,
            RawPacket::new(LoginPluginRequestPacket::PACKET_ID, mapped_req.encode()),
        )
        .await?;
    } else {
        send_unsuccessful_login_plugin_response(backend_framed, req.message_id).await?;
    }

    Ok(false)
}

fn build_modern_forwarding_payload(
    forwarding_secret: &str,
    params: &BackendLoginParams<'_>,
    player_key: Option<&ForwardedPlayerKey>,
    req_data: &[u8],
) -> Result<Vec<u8>, ProxyError> {
    let requested_version = if !req_data.is_empty() {
        let mut s = req_data;
        mc_protocol::read_varint(&mut s).unwrap_or(1)
    } else {
        1
    };
    let req_u32 = requested_version.clamp(1, 4) as u32;
    let forwarding_version = if req_u32 >= 4 && params.handshake.protocol_version >= 764 {
        4
    } else if player_key.is_some() && req_u32 >= 2 {
        if req_u32 >= 3 && params.handshake.protocol_version >= 760 {
            3
        } else {
            2
        }
    } else {
        1
    };
    let client_ip_str = params.client_addr.ip().to_string();
    Ok(create_modern_forwarding_data_ext(
        forwarding_secret.as_bytes(),
        &client_ip_str,
        params.profile,
        forwarding_version,
        player_key,
    )?)
}

async fn send_login_plugin_response(
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    message_id: i32,
    successful: bool,
    data: Vec<u8>,
) -> Result<(), ProxyError> {
    let resp = LoginPluginResponsePacket {
        message_id,
        successful,
        data,
    };
    futures_util::SinkExt::send(
        backend_framed,
        RawPacket::new(LoginPluginResponsePacket::PACKET_ID, resp.encode()),
    )
    .await?;
    Ok(())
}

async fn send_unsuccessful_login_plugin_response(
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    message_id: i32,
) -> Result<(), ProxyError> {
    send_login_plugin_response(backend_framed, message_id, false, Vec::new()).await
}

fn decode_login_disconnect_reason(payload: &[u8]) -> String {
    let mut s = payload;
    let raw_str = if let Ok(str_val) = mc_protocol::read_string(&mut s, 32767) {
        str_val
    } else if let Some(nbt_text) = mc_protocol::extract_text_from_nbt(payload) {
        nbt_text
    } else {
        String::from_utf8_lossy(payload).to_string()
    };
    mc_protocol::extract_text_from_json(&raw_str)
        .trim()
        .to_string()
}
