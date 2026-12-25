use crate::registry::SessionRegistry;
use crate::session::state_tracker::SessionStateTracker;
use bytes::{BufMut, Bytes, BytesMut};
use mc_protocol::{PacketRegistry, RawPacket};
use uuid::Uuid;

/// Decodes the brand string from a serverbound `minecraft:brand` / `MC|Brand` plugin message payload.
pub fn decode_serverbound_brand_payload(
    channel: &str,
    data: &[u8],
    protocol_version: i32,
) -> Option<String> {
    if channel != crate::plugin_messaging::CHANNEL_MINECRAFT_BRAND
        && channel != crate::plugin_messaging::CHANNEL_MC_BRAND
    {
        return None;
    }
    let brand = if protocol_version < 47 {
        if data.len() >= 2 {
            let declared_len = i16::from_be_bytes([data[0], data[1]]);
            if declared_len >= 0 {
                let raw = &data[2..];
                let slice = &raw[..raw.len().min(declared_len as usize)];
                let mut tmp = slice;
                mc_protocol::read_string(&mut tmp, 256)
                    .unwrap_or_else(|_| String::from_utf8_lossy(slice).to_string())
            } else {
                String::from_utf8_lossy(data).to_string()
            }
        } else {
            String::from_utf8_lossy(data).to_string()
        }
    } else {
        let mut tmp = data;
        mc_protocol::read_string(&mut tmp, 256)
            .unwrap_or_else(|_| String::from_utf8_lossy(data).to_string())
    };
    let trimmed = brand.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Encodes a serverbound `minecraft:brand` / `MC|Brand` plugin message packet for Config or Play state.
pub fn encode_serverbound_brand_packet(
    channel: &str,
    brand: &str,
    protocol_version: i32,
    is_config: bool,
) -> RawPacket {
    let id = if is_config {
        PacketRegistry::serverbound_config_plugin_message(protocol_version)
    } else {
        PacketRegistry::serverbound_plugin_message(protocol_version)
    };
    let effective_channel = if protocol_version >= 393 {
        if channel == crate::plugin_messaging::CHANNEL_MC_BRAND {
            crate::plugin_messaging::CHANNEL_MINECRAFT_BRAND
        } else {
            channel
        }
    } else {
        crate::plugin_messaging::CHANNEL_MC_BRAND
    };
    let mut buf = BytesMut::with_capacity(64);
    mc_protocol::write_string(&mut buf, effective_channel);
    if !is_config && protocol_version < 47 {
        let bytes = brand.as_bytes();
        let len = i16::try_from(bytes.len()).unwrap_or(i16::MAX);
        buf.put_i16(len);
        buf.put_slice(&bytes[..len as usize]);
    } else {
        mc_protocol::write_string(&mut buf, brand);
    }
    RawPacket::new(id, buf.freeze())
}

/// Encodes a serverbound `REGISTER` / `minecraft:register` plugin message packet if channels are non-empty.
pub fn encode_registered_channels_packet(
    channels: &[String],
    protocol_version: i32,
    is_config: bool,
) -> Option<RawPacket> {
    if channels.is_empty() {
        return None;
    }
    let id = if is_config {
        PacketRegistry::serverbound_config_plugin_message(protocol_version)
    } else {
        PacketRegistry::serverbound_plugin_message(protocol_version)
    };
    let reg_channel = if protocol_version >= 393 {
        "minecraft:register"
    } else {
        "REGISTER"
    };
    let mut buf = BytesMut::with_capacity(64);
    mc_protocol::write_string(&mut buf, reg_channel);
    for (i, ch) in channels.iter().enumerate() {
        if i > 0 {
            buf.put_u8(0);
        }
        buf.put_slice(ch.as_bytes());
    }
    Some(RawPacket::new(id, buf.freeze()))
}

/// Decoded fields from a `ClientSettings` / `ClientInformation` packet across `1.7.2` - `26.3`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedClientSettings {
    pub locale: String,
    pub view_distance: i8,
    pub chat_mode: i32,
    pub chat_colors: bool,
    pub skin_parts: u8,
    pub main_hand: i32,
    pub allow_server_listings: bool,
}

/// Parses `ClientSettings` / `ClientInformation` packet payload across `1.7.2` - `26.3`.
pub fn parse_client_settings_full(payload: &[u8]) -> Option<ParsedClientSettings> {
    let mut slice = payload;
    let raw_locale = mc_protocol::read_string(&mut slice, 16).ok()?;
    let trimmed = raw_locale.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let view_distance = slice.first().copied().map_or(8, |b| b as i8);
    if !slice.is_empty() {
        slice = &slice[1..];
    }
    let chat_mode = mc_protocol::read_varint(&mut slice).unwrap_or(0);
    let chat_colors = slice.first().is_none_or(|&b| b != 0);
    if !slice.is_empty() {
        slice = &slice[1..];
    }
    let skin_parts = slice.first().copied().unwrap_or(0x7F);
    if !slice.is_empty() {
        slice = &slice[1..];
    }
    let main_hand = mc_protocol::read_varint(&mut slice).unwrap_or(1);
    let allow_server_listings = if !slice.is_empty() {
        // Skip 1.17+ text filtering flag; 1.18+ (>= 757) encodes allow_server_listings next.
        slice = &slice[1..];
        slice.first().is_none_or(|&b| b != 0)
    } else {
        true
    };
    Some(ParsedClientSettings {
        locale: trimmed.to_string(),
        view_distance,
        chat_mode,
        chat_colors,
        skin_parts,
        main_hand,
        allow_server_listings,
    })
}

/// Updates cached `ClientSettings`, locale, and server-listings privacy flag across `1.7.2` - `26.3`.
pub fn track_client_settings_packet(
    tracker: &SessionStateTracker,
    registry: Option<&SessionRegistry>,
    player_uuid: Uuid,
    payload: &Bytes,
) {
    tracker.set_client_settings(payload.clone());
    if let Some(parsed) = parse_client_settings_full(payload) {
        tracker.set_locale(parsed.locale.clone());
        if let Some(reg) = registry {
            reg.update_locale(&player_uuid, parsed.locale);
            let allow_listings = match reg.get_protocol_version(&player_uuid) {
                Some(proto) if proto < 757 => true,
                _ => parsed.allow_server_listings,
            };
            reg.update_allow_server_listings(&player_uuid, allow_listings);
        }
    } else if let Some(loc) = super::parse_client_settings_locale(payload) {
        tracker.set_locale(loc.clone());
        if let Some(reg) = registry {
            reg.update_locale(&player_uuid, loc);
        }
    }
}

/// Updates cached `ClientSettings` and posts `ProxyEvent::PlayerSettingsChanged` when listeners exist.
pub async fn track_client_settings_with_event(
    tracker: &SessionStateTracker,
    registry: Option<&SessionRegistry>,
    event_bus: &crate::event::EventBus,
    player_uuid: Uuid,
    payload: &Bytes,
) {
    track_client_settings_packet(tracker, registry, player_uuid, payload);
    if !event_bus.has_listeners() {
        return;
    }
    if let Some(parsed) = parse_client_settings_full(payload) {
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

/// Updates tracked `REGISTER` / `UNREGISTER` channels and client brand from serverbound plugin messages.
pub fn track_serverbound_brand_and_channels(
    tracker: &SessionStateTracker,
    channel: &str,
    data: &[u8],
    protocol_version: i32,
) {
    if channel == "minecraft:register" || channel == "REGISTER" {
        let channels_str = String::from_utf8_lossy(data);
        let mut guard = tracker
            .clientside_channels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for c in channels_str.split('\0').filter(|c| !c.is_empty()) {
            guard.insert(c.to_string());
        }
    } else if channel == "minecraft:unregister" || channel == "UNREGISTER" {
        let channels_str = String::from_utf8_lossy(data);
        let mut guard = tracker
            .clientside_channels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for c in channels_str.split('\0').filter(|c| !c.is_empty()) {
            guard.remove(c);
        }
    } else if let Some(brand) = decode_serverbound_brand_payload(channel, data, protocol_version) {
        tracker.set_client_brand(channel.to_string(), brand);
    }
}

/// Bridges a backend `ClientboundServerData` packet while enforcing proxy MOTD, favicon, and secure chat policy.
pub fn bridge_server_data_packet(
    pkt: &RawPacket,
    cfg: &mc_config::ProxyConfig,
    protocol_version: i32,
) -> Option<RawPacket> {
    let pkt_id = PacketRegistry::clientbound_server_data(protocol_version)?;
    if pkt.id() != pkt_id {
        return None;
    }
    let decoded =
        mc_protocol::ServerDataPacket::decode(pkt.payload().clone(), protocol_version).ok()?;

    let description = if cfg.ping_passthrough.pass_description() {
        decoded.description
    } else {
        let json_val = crate::text_component::TextComponent::parse(&cfg.status.motd)
            .to_json_value(protocol_version);
        if protocol_version >= 765 {
            let nbt = mc_protocol::json_to_anonymous_nbt(&json_val, protocol_version);
            Some(mc_protocol::ServerDataDescription::AnonymousNbt(
                Bytes::from(nbt),
            ))
        } else {
            Some(mc_protocol::ServerDataDescription::Json(
                json_val.to_string(),
            ))
        }
    };

    let icon = if cfg.ping_passthrough.pass_favicon() {
        decoded.icon
    } else {
        cfg.status
            .favicon
            .as_ref()
            .map(|url| mc_protocol::ServerDataIcon::DataUrl(url.clone()))
    };

    let bridged = mc_protocol::ServerDataPacket {
        description,
        icon,
        previews_chat: decoded.previews_chat,
        enforce_secure_chat: decoded.enforce_secure_chat,
    };
    Some(RawPacket::new(pkt_id, bridged.encode(protocol_version)))
}
