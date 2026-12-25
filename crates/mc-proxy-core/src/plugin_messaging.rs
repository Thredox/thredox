use crate::registry::SessionRegistry;
use crate::router::Router;
use bytes::{BufMut, Bytes, BytesMut};
use mc_protocol::{
    encode_plugin_message_payload, read_java_utf, read_string, write_java_utf, write_string,
    ProtocolError, RawPacket,
};
use std::net::SocketAddr;
use std::sync::Arc;
use tracing::{debug, warn};
use uuid::Uuid;

pub const CHANNEL_BUNGEECORD: &str = "bungeecord:main";
pub const CHANNEL_BUNGEECORD_LEGACY: &str = "BungeeCord";
pub const CHANNEL_MINECRAFT_BRAND: &str = "minecraft:brand";
pub const CHANNEL_MC_BRAND: &str = "MC|Brand";

/// Returns the BungeeCord plugin messaging channel name for the given protocol version.
pub fn bungeecord_channel_for_protocol(protocol_version: i32) -> &'static str {
    if protocol_version >= 393 {
        CHANNEL_BUNGEECORD
    } else {
        CHANNEL_BUNGEECORD_LEGACY
    }
}

fn parse_server_host_port(address: &str) -> (String, u16) {
    if let Ok(sock) = address.parse::<SocketAddr>() {
        return (sock.ip().to_string(), sock.port());
    }
    if let Some((host, port_str)) = address.rsplit_once(':') {
        if let Ok(port) = port_str.parse::<u16>() {
            let clean_host = host.trim_start_matches('[').trim_end_matches(']');
            return (clean_host.to_string(), port);
        }
    }
    (address.to_string(), 25565)
}

fn read_forwarded_payload(buf: &mut &[u8]) -> Option<Vec<u8>> {
    if buf.len() < 2 {
        return None;
    }
    let data_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
    *buf = &buf[2..];
    if buf.len() < data_len {
        return None;
    }
    let payload = buf[..data_len].to_vec();
    *buf = &buf[data_len..];
    Some(payload)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginMessageAction {
    ForwardToServer {
        target: String,
        channel: String,
        data: Vec<u8>,
    },
    ForwardToPlayer {
        player_name: String,
        channel: String,
        data: Vec<u8>,
    },
    RespondToBackend(RawPacket),
    ConnectPlayer {
        target_server: String,
    },
    ConnectOtherPlayer {
        player_name: String,
        target_server: String,
    },
    KickPlayer {
        player_name: String,
        reason: String,
    },
    KickPlayerRaw {
        player_name: String,
        json_reason: String,
    },
    SendMessage {
        player_name: String,
        message: String,
    },
    SendMessageRaw {
        player_name: String,
        json: String,
    },
    None,
}

pub struct PluginMessageHandler {
    router: Arc<Router>,
    registry: Arc<SessionRegistry>,
}

impl PluginMessageHandler {
    pub fn new(router: Arc<Router>, registry: Arc<SessionRegistry>) -> Self {
        Self { router, registry }
    }

    /// Rewrites clientbound brand packet so F3 shows proxy identity (`1.7` uses `i16` length + UTF-8; `1.8+` uses VarInt string).
    pub fn handle_clientbound_brand(
        packet: &RawPacket,
        protocol_version: i32,
    ) -> Option<RawPacket> {
        if packet.id() == 0x00 {
            return None;
        }
        let payload = packet.payload();
        let mut slice = &payload[..];
        let channel = read_string(&mut slice, 64).ok()?;
        if channel != CHANNEL_MINECRAFT_BRAND && channel != CHANNEL_MC_BRAND {
            return None;
        }
        let brand = if protocol_version < 47 {
            if slice.len() >= 2 {
                let declared_len = i16::from_be_bytes([slice[0], slice[1]]) as usize;
                let data = &slice[2..];
                let raw_data = if declared_len <= data.len() {
                    &data[..declared_len]
                } else {
                    data
                };
                let mut tmp = raw_data;
                if let Ok(s) = read_string(&mut tmp, 256) {
                    s
                } else {
                    String::from_utf8_lossy(raw_data).to_string()
                }
            } else {
                String::from_utf8_lossy(slice).to_string()
            }
        } else {
            read_string(&mut slice, 256).ok()?
        };
        let proxy_brand = format!("Thredox <- {}", brand);
        let mut buf = BytesMut::new();
        write_string(&mut buf, &channel);
        if protocol_version < 47 {
            let bytes = proxy_brand.as_bytes();
            let len = i16::try_from(bytes.len()).unwrap_or(i16::MAX);
            buf.put_i16(len);
            buf.put_slice(&bytes[..len as usize]);
        } else {
            write_string(&mut buf, &proxy_brand);
        }
        Some(RawPacket::new(packet.id(), buf.freeze()))
    }

    /// Handles incoming backend-to-proxy plugin messages on BungeeCord channels.
    ///
    /// All BungeeCord subchannel strings use Java `DataInput.readUTF` / `DataOutput.writeUTF`
    /// (`u16` big-endian length prefix + UTF-8 bytes), and backend responses adapt channel naming
    /// (`"BungeeCord"` for `< 393`, `"bungeecord:main"` for `>= 393`) and `< 47` `i16` length framing.
    pub fn handle_bungeecord_message(
        &self,
        player_uuid: &Uuid,
        player_name: &str,
        current_server: &str,
        protocol_version: i32,
        packet_id: i32,
        data: &[u8],
    ) -> PluginMessageAction {
        let mut buf = data;
        let subchannel = match read_java_utf(&mut buf) {
            Ok(s) => s,
            Err(_) => return PluginMessageAction::None,
        };

        debug!(subchannel = %subchannel, player = %player_name, "Processing BungeeCord plugin message");

        match subchannel.as_str() {
            "Connect" => {
                if let Ok(target) = read_java_utf(&mut buf) {
                    return PluginMessageAction::ConnectPlayer {
                        target_server: target,
                    };
                }
            }
            "ConnectOther" => {
                if let (Ok(p_name), Ok(target)) = (read_java_utf(&mut buf), read_java_utf(&mut buf))
                {
                    return PluginMessageAction::ConnectOtherPlayer {
                        player_name: p_name,
                        target_server: target,
                    };
                }
            }
            "GetPlayerServer" => {
                if let Ok(target_name) = read_java_utf(&mut buf) {
                    if let Some(target) = self.registry.get_by_username(&target_name) {
                        return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                            write_java_utf(out, "GetPlayerServer")?;
                            write_java_utf(out, &target.username)?;
                            write_java_utf(out, &target.current_server)?;
                            Ok(())
                        });
                    }
                }
            }
            "IP" => {
                if let Some(player) = self.registry.get_by_uuid(player_uuid) {
                    let host = player.client_addr.ip().to_string();
                    let port = player.client_addr.port() as i32;
                    return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                        write_java_utf(out, "IP")?;
                        write_java_utf(out, &host)?;
                        out.put_i32(port);
                        Ok(())
                    });
                }
            }
            "PlayerCount" => {
                if let Ok(target) = read_java_utf(&mut buf) {
                    if target == "ALL" {
                        let count = self.registry.online_count() as i32;
                        return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                            write_java_utf(out, "PlayerCount")?;
                            write_java_utf(out, "ALL")?;
                            out.put_i32(count);
                            Ok(())
                        });
                    }
                    if let Some(srv) = self.router.get_server(&target) {
                        let count = self.registry.players_on_server(&srv.name).len() as i32;
                        return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                            write_java_utf(out, "PlayerCount")?;
                            write_java_utf(out, &srv.name)?;
                            out.put_i32(count);
                            Ok(())
                        });
                    }
                }
            }
            "PlayerList" => {
                if let Ok(target) = read_java_utf(&mut buf) {
                    if target == "ALL" {
                        let joined = self
                            .registry
                            .all_players()
                            .into_iter()
                            .map(|p| p.username)
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                            write_java_utf(out, "PlayerList")?;
                            write_java_utf(out, "ALL")?;
                            write_java_utf(out, &joined)?;
                            Ok(())
                        });
                    }
                    if let Some(srv) = self.router.get_server(&target) {
                        let joined = self
                            .registry
                            .players_on_server(&srv.name)
                            .into_iter()
                            .map(|p| p.username)
                            .collect::<Vec<_>>()
                            .join(", ");
                        return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                            write_java_utf(out, "PlayerList")?;
                            write_java_utf(out, &srv.name)?;
                            write_java_utf(out, &joined)?;
                            Ok(())
                        });
                    }
                }
            }
            "GetServers" => {
                let joined = self
                    .router
                    .all_servers()
                    .into_iter()
                    .map(|s| s.name)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                    write_java_utf(out, "GetServers")?;
                    write_java_utf(out, &joined)?;
                    Ok(())
                });
            }
            "GetServer" => {
                return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                    write_java_utf(out, "GetServer")?;
                    write_java_utf(out, current_server)?;
                    Ok(())
                });
            }
            "UUID" => {
                let undashed = player_uuid.simple().to_string();
                return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                    write_java_utf(out, "UUID")?;
                    write_java_utf(out, &undashed)?;
                    Ok(())
                });
            }
            "UUIDOther" => {
                if let Ok(target_name) = read_java_utf(&mut buf) {
                    if let Some(target) = self.registry.get_by_username(&target_name) {
                        let undashed = target.uuid.simple().to_string();
                        return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                            write_java_utf(out, "UUIDOther")?;
                            write_java_utf(out, &target.username)?;
                            write_java_utf(out, &undashed)?;
                            Ok(())
                        });
                    }
                }
            }
            "IPOther" => {
                if let Ok(target_name) = read_java_utf(&mut buf) {
                    if let Some(target) = self.registry.get_by_username(&target_name) {
                        let host = target.client_addr.ip().to_string();
                        let port = target.client_addr.port() as i32;
                        return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                            write_java_utf(out, "IPOther")?;
                            write_java_utf(out, &target.username)?;
                            write_java_utf(out, &host)?;
                            out.put_i32(port);
                            Ok(())
                        });
                    }
                }
            }
            "ServerIP" => {
                if let Ok(target_server) = read_java_utf(&mut buf) {
                    if let Some(srv) = self.router.get_server(&target_server) {
                        let (host, port) = parse_server_host_port(&srv.address);
                        return Self::respond_bungeecord(protocol_version, packet_id, |out| {
                            write_java_utf(out, "ServerIP")?;
                            write_java_utf(out, &srv.name)?;
                            write_java_utf(out, &host)?;
                            out.put_u16(port);
                            Ok(())
                        });
                    }
                }
            }
            "Forward" => {
                if let (Ok(target_server), Ok(channel)) =
                    (read_java_utf(&mut buf), read_java_utf(&mut buf))
                {
                    if let Some(forward_data) = read_forwarded_payload(&mut buf) {
                        return PluginMessageAction::ForwardToServer {
                            target: target_server,
                            channel,
                            data: forward_data,
                        };
                    }
                }
            }
            "ForwardToPlayer" => {
                if let (Ok(target_player), Ok(channel)) =
                    (read_java_utf(&mut buf), read_java_utf(&mut buf))
                {
                    if let Some(forward_data) = read_forwarded_payload(&mut buf) {
                        return PluginMessageAction::ForwardToPlayer {
                            player_name: target_player,
                            channel,
                            data: forward_data,
                        };
                    }
                }
            }
            "Message" => {
                if let (Ok(p_name), Ok(msg)) = (read_java_utf(&mut buf), read_java_utf(&mut buf)) {
                    return PluginMessageAction::SendMessage {
                        player_name: p_name,
                        message: msg,
                    };
                }
            }
            "MessageRaw" => {
                if let (Ok(p_name), Ok(raw_json)) =
                    (read_java_utf(&mut buf), read_java_utf(&mut buf))
                {
                    return PluginMessageAction::SendMessageRaw {
                        player_name: p_name,
                        json: raw_json,
                    };
                }
            }
            "KickPlayer" => {
                if let (Ok(p_name), Ok(reason)) = (read_java_utf(&mut buf), read_java_utf(&mut buf))
                {
                    return PluginMessageAction::KickPlayer {
                        player_name: p_name,
                        reason,
                    };
                }
            }
            "KickPlayerRaw" => {
                if let (Ok(p_name), Ok(raw_json)) =
                    (read_java_utf(&mut buf), read_java_utf(&mut buf))
                {
                    return PluginMessageAction::KickPlayerRaw {
                        player_name: p_name,
                        json_reason: raw_json,
                    };
                }
            }
            _ => {}
        }

        PluginMessageAction::None
    }

    fn respond_bungeecord<F>(
        protocol_version: i32,
        packet_id: i32,
        write_fn: F,
    ) -> PluginMessageAction
    where
        F: FnOnce(&mut BytesMut) -> Result<(), ProtocolError>,
    {
        let mut resp_data = BytesMut::new();
        if let Err(err) = write_fn(&mut resp_data) {
            warn!(error = %err, "Failed to encode BungeeCord response payload");
            return PluginMessageAction::None;
        }
        let channel = bungeecord_channel_for_protocol(protocol_version);
        match Self::create_plugin_msg_packet(
            protocol_version,
            packet_id,
            channel,
            resp_data.freeze(),
        ) {
            Some(pkt) => PluginMessageAction::RespondToBackend(pkt),
            None => PluginMessageAction::None,
        }
    }

    fn create_plugin_msg_packet(
        protocol_version: i32,
        packet_id: i32,
        channel: &str,
        data: Bytes,
    ) -> Option<RawPacket> {
        let payload = match encode_plugin_message_payload(channel, &data, protocol_version) {
            Ok(bytes) => bytes,
            Err(err) => {
                warn!(
                    channel = %channel,
                    protocol_version,
                    error = %err,
                    "Failed to encode BungeeCord plugin message frame"
                );
                return None;
            }
        };
        Some(RawPacket::new(packet_id, payload))
    }
}
