use mc_protocol::{write_string, write_varint, PacketRegistry, RawPacket};

use super::hud_packets::truncate_chars;
use crate::error::{LimboError, LimboResult};
use crate::item::{write_chat_component, write_empty_slot, ItemStack};
use crate::types::WorldVersion;

/// Encodes `ClientboundOpenScreen` for a chest menu (`1..=6` rows) across `1.7.2..=26.3`.
pub fn encode_open_screen(
    version: WorldVersion,
    window_id: i32,
    rows: u8,
    title_legacy: &str,
    title_json: &str,
) -> LimboResult<RawPacket> {
    if !(1..=6).contains(&rows) {
        return Err(LimboError::InvalidPacket(format!(
            "chest GUI rows must be between 1 and 6, got {rows}"
        )));
    }
    let p = version.protocol();
    let packet_id = PacketRegistry::clientbound_open_screen(p);
    let mut payload = Vec::with_capacity(96);

    if p >= 477 {
        // 1.14+ replaced string inventory types with MenuType registry IDs:
        // generic_9x1..generic_9x6 map deterministically to 0..=5 across 1.14..=26.3.
        write_varint(&mut payload, window_id);
        write_varint(&mut payload, i32::from(rows - 1));
        write_chat_component(&mut payload, title_json, version);
    } else if version.is_1_7() {
        payload.push(window_id as u8);
        payload.push(0); // InventoryType 0 = Chest
        write_string(&mut payload, truncate_chars(title_legacy, 32));
        payload.push(rows * 9);
        payload.push(1); // use_provided_title = true
    } else {
        payload.push(window_id as u8);
        write_string(&mut payload, "minecraft:chest");
        write_string(&mut payload, title_json);
        payload.push(rows * 9);
    }

    Ok(RawPacket::new(packet_id, payload))
}

/// Encodes `ClientboundContainerSetContent` (`WindowItems`) across `1.7.2..=26.3`.
pub fn encode_container_set_content(
    version: WorldVersion,
    window_id: i32,
    state_id: i32,
    slots: &[Option<ItemStack>],
) -> LimboResult<RawPacket> {
    let p = version.protocol();
    let packet_id = PacketRegistry::clientbound_container_set_content(p);
    let mut payload = Vec::with_capacity(64 + slots.len() * 8);

    if version.uses_1_21_2_movement() {
        write_varint(&mut payload, window_id);
    } else {
        payload.push(window_id as u8);
    }

    if p >= 756 {
        write_varint(&mut payload, state_id);
        write_varint(&mut payload, slots.len() as i32);
    } else {
        let len_i16 = i16::try_from(slots.len()).map_err(|_| {
            LimboError::InvalidPacket("container slot count exceeds i16 range".to_string())
        })?;
        payload.extend_from_slice(&len_i16.to_be_bytes());
    }

    for slot in slots {
        match slot {
            Some(item) => item.write_slot_data(&mut payload, version),
            None => write_empty_slot(&mut payload, version),
        }
    }

    if p >= 756 {
        write_empty_slot(&mut payload, version);
    }

    Ok(RawPacket::new(packet_id, payload))
}

/// Encodes `ClientboundContainerClose` across `1.7.2..=26.3`.
pub fn encode_container_close(version: WorldVersion, window_id: i32) -> RawPacket {
    let p = version.protocol();
    let packet_id = PacketRegistry::clientbound_container_close(p);
    let mut payload = Vec::with_capacity(5);
    if version.uses_1_21_2_movement() {
        write_varint(&mut payload, window_id);
    } else {
        payload.push(window_id as u8);
    }
    RawPacket::new(packet_id, payload)
}
