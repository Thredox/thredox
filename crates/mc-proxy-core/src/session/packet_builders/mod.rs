pub mod bridging;
pub mod respawn;

pub use bridging::{
    bridge_server_data_packet, decode_serverbound_brand_payload, encode_registered_channels_packet,
    encode_serverbound_brand_packet, parse_client_settings_full, track_client_settings_packet,
    track_client_settings_with_event, track_serverbound_brand_and_channels, ParsedClientSettings,
};
pub use respawn::{create_respawn_from_join_game, create_respawn_packet};

use bytes::{BufMut, BytesMut};
use mc_protocol::{PacketRegistry, RawPacket};

/// Flips the dimension in JoinGame for pre-1.16 clients (1.7.2 - 1.15.2) to force chunk reload on same-dimension switch.
pub fn flip_legacy_joingame_dimension(
    join_payload: &[u8],
    protocol_version: i32,
) -> Option<Vec<u8>> {
    if protocol_version >= 735 {
        return None;
    }

    if protocol_version >= 108 {
        // 1.9.1 - 1.15.2: dimension is a 4-byte i32 at offset 5..9
        if join_payload.len() >= 9 {
            let mut vec = join_payload.to_vec();
            let current_dim = i32::from_be_bytes([vec[5], vec[6], vec[7], vec[8]]);
            let flipped = if current_dim == 0 { -1i32 } else { 0i32 };
            vec[5..9].copy_from_slice(&flipped.to_be_bytes());
            Some(vec)
        } else {
            None
        }
    } else {
        // 1.7.2 - 1.9: dimension is a 1-byte i8 at offset 5
        if join_payload.len() >= 6 {
            let mut vec = join_payload.to_vec();
            let current_dim = vec[5] as i8;
            let flipped: i8 = if current_dim == 0 { -1 } else { 0 };
            vec[5] = flipped as u8;
            Some(vec)
        } else {
            None
        }
    }
}

/// Flips the dimension field (first 4 bytes i32) of a legacy Pre-1.16 Respawn packet (`dim == 0 ? -1 : 0`)
/// for 3-packet safe server switching on Legacy Forge 1.7 - 1.8 clients.
pub fn flip_legacy_respawn_dimension(respawn_pkt: &RawPacket) -> RawPacket {
    let payload = respawn_pkt.payload();
    if payload.len() >= 4 {
        let mut flipped = payload.to_vec();
        let current_dim = i32::from_be_bytes([flipped[0], flipped[1], flipped[2], flipped[3]]);
        let target_dim = if current_dim == 0 { -1i32 } else { 0i32 };
        flipped[0..4].copy_from_slice(&target_dim.to_be_bytes());
        RawPacket::new(respawn_pkt.id(), flipped)
    } else {
        respawn_pkt.clone()
    }
}

/// Constructs a Clientbound Disconnect packet tailored to connection state and protocol version.
/// In Login state, Disconnect is always a JSON string. In Configuration and Play states, 1.20.3+ (>= 765)
/// uses Anonymous NBT TextComponents, while earlier versions use JSON strings.
pub fn create_disconnect_packet(
    state: mc_protocol::ConnectionState,
    protocol_version: i32,
    reason_text: &str,
) -> RawPacket {
    let json_val =
        crate::text_component::TextComponent::parse(reason_text).to_json_value(protocol_version);
    create_disconnect_packet_json(state, protocol_version, &json_val)
}

/// Constructs a Clientbound Disconnect packet from a raw JSON TextComponent string.
pub fn create_disconnect_packet_raw_json(
    state: mc_protocol::ConnectionState,
    protocol_version: i32,
    raw_json: &str,
) -> RawPacket {
    let val = serde_json::from_str::<serde_json::Value>(raw_json)
        .unwrap_or_else(|_| serde_json::json!({ "text": raw_json }));
    create_disconnect_packet_json(state, protocol_version, &val)
}

/// Constructs a Clientbound Disconnect packet from a `serde_json::Value` TextComponent.
pub fn create_disconnect_packet_json(
    state: mc_protocol::ConnectionState,
    protocol_version: i32,
    json_val: &serde_json::Value,
) -> RawPacket {
    let disc_id = PacketRegistry::clientbound_disconnect_for_state(state, protocol_version);
    if (state == mc_protocol::ConnectionState::Play
        || state == mc_protocol::ConnectionState::Configuration)
        && protocol_version >= 765
    {
        let nbt_bytes = mc_protocol::json_to_anonymous_nbt(json_val, protocol_version);
        RawPacket::new(disc_id, nbt_bytes)
    } else {
        let mut buf = BytesMut::new();
        mc_protocol::write_string(&mut buf, &json_val.to_string());
        RawPacket::new(disc_id, buf.freeze())
    }
}

/// Constructs a Clientbound System Chat Message packet tailored to client protocol version.
pub fn create_system_chat_packet(text: &str, protocol_version: i32) -> RawPacket {
    let json_val =
        crate::text_component::TextComponent::parse(text).to_json_value(protocol_version);
    create_system_chat_packet_json(&json_val, protocol_version)
}

/// Constructs a Clientbound System Chat Message packet from raw JSON value.
pub fn create_system_chat_packet_json(
    json_val: &serde_json::Value,
    protocol_version: i32,
) -> RawPacket {
    let packet_id = PacketRegistry::clientbound_system_chat(protocol_version);
    let mut buf = BytesMut::new();

    if protocol_version >= 765 {
        // 1.20.3+ (765+) uses Anonymous NBT component for system chat
        let nbt_bytes = mc_protocol::json_to_anonymous_nbt(json_val, protocol_version);
        buf.put_slice(&nbt_bytes);
        buf.put_u8(0); // overlay = false
    } else if protocol_version >= 760 {
        // 1.19.1 - 1.20.2: JSON String + overlay boolean
        let json_str = json_val.to_string();
        mc_protocol::write_string(&mut buf, &json_str);
        buf.put_u8(0); // overlay = false
    } else if protocol_version >= 47 {
        // 1.8 - 1.19: JSON String + Position byte (1 = System message)
        let json_str = json_val.to_string();
        mc_protocol::write_string(&mut buf, &json_str);
        buf.put_u8(1); // Position 1: System chat message
        if (735..=758).contains(&protocol_version) {
            // 1.16 - 1.18.2 carries sender UUID (16 bytes, nil for system)
            mc_protocol::write_uuid(&mut buf, uuid::Uuid::nil());
        }
    } else {
        // 1.7.2 - 1.7.10: JSON String only
        let json_str = json_val.to_string();
        mc_protocol::write_string(&mut buf, &json_str);
    }

    RawPacket::new(packet_id, buf.freeze())
}

/// Constructs a Clientbound TitleText packet tailored to protocol version (1.8 - 26.3).
pub fn create_title_text_packet(text: &str, protocol_version: i32) -> Option<RawPacket> {
    let packet_id = PacketRegistry::clientbound_title_text(protocol_version)?;
    let mut buf = BytesMut::new();
    let json_val =
        crate::text_component::TextComponent::parse(text).to_json_value(protocol_version);

    if protocol_version >= 755 {
        // 1.17+ discrete TitleText packet
        if protocol_version >= 765 {
            let nbt_bytes = mc_protocol::json_to_anonymous_nbt(&json_val, protocol_version);
            buf.put_slice(&nbt_bytes);
        } else {
            let json_str = json_val.to_string();
            mc_protocol::write_string(&mut buf, &json_str);
        }
    } else {
        // 1.8 - 1.16.5: Legacy Title packet with Action = 0 (SetTitle)
        mc_protocol::write_varint(&mut buf, 0);
        let json_str = json_val.to_string();
        mc_protocol::write_string(&mut buf, &json_str);
    }

    Some(RawPacket::new(packet_id, buf.freeze()))
}

/// Constructs a Clientbound TitleSubtitle packet tailored to protocol version (1.8 - 26.3).
pub fn create_title_subtitle_packet(text: &str, protocol_version: i32) -> Option<RawPacket> {
    let json_val =
        crate::text_component::TextComponent::parse(text).to_json_value(protocol_version);
    if protocol_version >= 755 {
        let packet_id = PacketRegistry::clientbound_title_subtitle(protocol_version)?;
        let mut buf = BytesMut::new();
        if protocol_version >= 765 {
            let nbt_bytes = mc_protocol::json_to_anonymous_nbt(&json_val, protocol_version);
            buf.put_slice(&nbt_bytes);
        } else {
            let json_str = json_val.to_string();
            mc_protocol::write_string(&mut buf, &json_str);
        }
        Some(RawPacket::new(packet_id, buf.freeze()))
    } else if protocol_version >= 47 {
        // 1.8 - 1.16.5: Legacy Title packet with Action = 1 (SetSubtitle)
        let packet_id = PacketRegistry::clientbound_title_text(protocol_version)?;
        let mut buf = BytesMut::new();
        mc_protocol::write_varint(&mut buf, 1);
        let json_str = json_val.to_string();
        mc_protocol::write_string(&mut buf, &json_str);
        Some(RawPacket::new(packet_id, buf.freeze()))
    } else {
        None
    }
}

/// Constructs a Clientbound TitleTimes packet (fade_in, stay, fade_out in ticks) (1.8 - 26.3).
pub fn create_title_times_packet(
    fade_in: i32,
    stay: i32,
    fade_out: i32,
    protocol_version: i32,
) -> Option<RawPacket> {
    if protocol_version >= 755 {
        let packet_id = PacketRegistry::clientbound_title_times(protocol_version)?;
        let mut buf = BytesMut::new();
        buf.put_i32(fade_in);
        buf.put_i32(stay);
        buf.put_i32(fade_out);
        Some(RawPacket::new(packet_id, buf.freeze()))
    } else if protocol_version >= 47 {
        // 1.8 - 1.10.2: Action = 2 (SetTimes); 1.11 - 1.16.5 (315+): Action = 3 (SetTimes, after ActionBar=2)
        let packet_id = PacketRegistry::clientbound_title_text(protocol_version)?;
        let action = if protocol_version >= 315 { 3 } else { 2 };
        let mut buf = BytesMut::new();
        mc_protocol::write_varint(&mut buf, action);
        buf.put_i32(fade_in);
        buf.put_i32(stay);
        buf.put_i32(fade_out);
        Some(RawPacket::new(packet_id, buf.freeze()))
    } else {
        None
    }
}

/// Constructs a Clientbound ActionBar packet tailored to protocol version (1.8 - 26.3).
pub fn create_actionbar_packet(text: &str, protocol_version: i32) -> Option<RawPacket> {
    let json_val =
        crate::text_component::TextComponent::parse(text).to_json_value(protocol_version);
    if protocol_version >= 755 {
        let packet_id = PacketRegistry::clientbound_actionbar(protocol_version)?;
        let mut buf = BytesMut::new();
        if protocol_version >= 765 {
            let nbt_bytes = mc_protocol::json_to_anonymous_nbt(&json_val, protocol_version);
            buf.put_slice(&nbt_bytes);
        } else {
            let json_str = json_val.to_string();
            mc_protocol::write_string(&mut buf, &json_str);
        }
        Some(RawPacket::new(packet_id, buf.freeze()))
    } else if protocol_version >= 47 {
        // 1.8 - 1.16.5: Chat packet with position 2 (ActionBar)
        let packet_id = PacketRegistry::clientbound_system_chat(protocol_version);
        let mut buf = BytesMut::new();
        let json_str = json_val.to_string();
        mc_protocol::write_string(&mut buf, &json_str);
        buf.put_u8(2); // Position 2: Game Info (ActionBar)
        if (735..=758).contains(&protocol_version) {
            mc_protocol::write_uuid(&mut buf, uuid::Uuid::nil());
        }
        Some(RawPacket::new(packet_id, buf.freeze()))
    } else {
        None
    }
}

/// Constructs a Clientbound ClearTitles packet (1.8 - 26.3).
pub fn create_clear_titles_packet(reset_times: bool, protocol_version: i32) -> Option<RawPacket> {
    if protocol_version >= 755 {
        let packet_id = PacketRegistry::clientbound_title_clear(protocol_version)?;
        let mut buf = BytesMut::new();
        buf.put_u8(if reset_times { 1 } else { 0 });
        Some(RawPacket::new(packet_id, buf.freeze()))
    } else if protocol_version >= 47 {
        // 1.8 - 1.10.2: Hide = 3, Reset = 4; 1.11 - 1.16.5 (315+): Hide = 4, Reset = 5
        let packet_id = PacketRegistry::clientbound_title_text(protocol_version)?;
        let action = if protocol_version >= 315 {
            if reset_times {
                5
            } else {
                4
            }
        } else if reset_times {
            4
        } else {
            3
        };
        let mut buf = BytesMut::new();
        mc_protocol::write_varint(&mut buf, action);
        Some(RawPacket::new(packet_id, buf.freeze()))
    } else {
        None
    }
}

/// Constructs a clientbound Player Info Remove packet for a single UUID.
pub fn create_player_remove_packet(uuid: &uuid::Uuid, protocol_version: i32) -> Option<RawPacket> {
    create_players_remove_packet(&[*uuid], protocol_version)
}

/// Constructs a clientbound `1.7.2`–`1.7.10` PlayerListItem (`0x38`) removal packet for a player username.
pub fn create_legacy_player_remove_packet(
    player_name: &str,
    protocol_version: i32,
) -> Option<RawPacket> {
    if protocol_version >= 47 || player_name.is_empty() {
        return None;
    }
    let pkt_id = PacketRegistry::clientbound_player_remove(protocol_version);
    let mut buf = BytesMut::with_capacity(32);
    mc_protocol::write_string(&mut buf, player_name);
    buf.put_u8(0); // online = false
    buf.put_i16(0); // ping = 0
    Some(RawPacket::new(pkt_id, buf.freeze()))
}

/// Constructs a clientbound Player Info Remove packet for multiple UUIDs (`>= 1.8`).
pub fn create_players_remove_packet(
    uuids: &[uuid::Uuid],
    protocol_version: i32,
) -> Option<RawPacket> {
    if uuids.is_empty() || protocol_version < 47 {
        return None;
    }

    if protocol_version >= 761 {
        // 1.19.3+ (761+) uses dedicated Player Info Remove packet
        let pkt_id = PacketRegistry::clientbound_player_remove(protocol_version);
        let mut buf = BytesMut::new();
        mc_protocol::write_varint(&mut buf, uuids.len() as i32);
        for u in uuids {
            mc_protocol::write_uuid(&mut buf, *u);
        }
        Some(RawPacket::new(pkt_id, buf.freeze()))
    } else {
        // Pre-1.19.3 (1.7.2 - 1.19.2) uses Player Info packet with action 4 (REMOVE_PLAYER)
        let pkt_id = PacketRegistry::clientbound_player_remove(protocol_version);
        let mut buf = BytesMut::new();
        mc_protocol::write_varint(&mut buf, 4); // Action 4 = REMOVE_PLAYER
        mc_protocol::write_varint(&mut buf, uuids.len() as i32);
        for u in uuids {
            mc_protocol::write_uuid(&mut buf, *u);
        }
        Some(RawPacket::new(pkt_id, buf.freeze()))
    }
}

/// Extracts the `locale` string (first field) from a `ClientSettings` / `ClientInformation` payload (1.7.2 - 26.3).
pub fn parse_client_settings_locale(payload: &[u8]) -> Option<String> {
    let mut slice = payload;
    let locale = mc_protocol::read_string(&mut slice, 16).ok()?;
    let trimmed = locale.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Encodes a serverbound `ClientSettings` / `ClientInformation` packet for Configuration or Play state.
pub fn encode_serverbound_client_settings(
    locale: &str,
    view_distance: i8,
    protocol: i32,
    is_config: bool,
) -> RawPacket {
    let id = if is_config {
        PacketRegistry::serverbound_config_client_settings(protocol)
    } else {
        PacketRegistry::serverbound_client_settings(protocol)
    };
    let mut buf = BytesMut::with_capacity(32);
    mc_protocol::write_string(&mut buf, locale);
    buf.put_i8(view_distance);
    mc_protocol::write_varint(&mut buf, 0); // Chat mode: enabled
    buf.put_u8(1); // Chat colors: true
    buf.put_u8(0x7F); // Displayed skin parts: all
    if protocol >= 107 {
        mc_protocol::write_varint(&mut buf, 1); // Main hand: right
    }
    if protocol >= 755 {
        buf.put_u8(0); // Enable text filtering: false
    }
    if protocol >= 757 {
        buf.put_u8(1); // Allow server listings: true
    }
    if protocol >= 768 {
        mc_protocol::write_varint(&mut buf, 0); // Particle status: all
    }
    RawPacket::new(id, buf.freeze())
}
