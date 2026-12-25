use mc_protocol::read_varint;

use crate::error::{LimboError, LimboResult};
use crate::types::WorldVersion;

const MAX_CLICK_CHANGED_SLOTS: i32 = 128;
const MAX_HASHED_COMPONENT_PATCHES: i32 = 256;

/// Decoded header of `ServerboundContainerClick` (`ClickWindow`, `1.7.2..=26.3`).
pub(crate) struct DecodedContainerClick {
    pub(crate) window_id: i32,
    pub(crate) state_id: i32,
    pub(crate) slot: i16,
    pub(crate) button: i8,
    pub(crate) mode: i32,
}

/// Decodes and validates `ServerboundContainerClick` across all protocol versions `4..=777`:
/// - `>= 770` (`1.21.5+ / 26.x`): `VarInt window_id` (`>= 768`), `VarInt state_id`, `i16 slot`, `i8 button`,
///   `VarInt mode`, `changed_slots` + `carried_item` as `HashedStack`
/// - `755..=769` (`1.17..=1.21.4`): `state_id` (`>= 756`), `changed_slots` map + `carried_item`
/// - `4..=754` (`1.7.2..=1.16.5`): `u8 window_id`, `i16 slot`, `i8 button`, `i16 action_num`,
///   `mode` (`i8` for `< 107`, `VarInt` for `>= 107`), clicked `Slot`
pub(crate) fn decode_container_click(
    cursor: &mut &[u8],
    version: WorldVersion,
) -> LimboResult<DecodedContainerClick> {
    let p = version.protocol();
    let window_id = if version.uses_1_21_2_movement() {
        read_varint(cursor)?
    } else {
        i32::from(read_u8(cursor)?)
    };
    let state_id = if p >= 756 { read_varint(cursor)? } else { 0 };
    let slot = read_i16(cursor)?;
    let button = read_u8(cursor)? as i8;
    if p < 755 {
        let _action_num = read_i16(cursor)?;
    }
    let mode = if p < 107 {
        i32::from(read_u8(cursor)? as i8)
    } else {
        read_varint(cursor)?
    };

    if p >= 770 {
        let changed_len = read_varint(cursor)?;
        if !(0..=MAX_CLICK_CHANGED_SLOTS).contains(&changed_len) {
            return Err(LimboError::InvalidPacket(format!(
                "changed_slots count {changed_len} out of bounds"
            )));
        }
        for _ in 0..changed_len {
            let _slot_idx = read_i16(cursor)?;
            skip_hashed_stack(cursor)?;
        }
        skip_hashed_stack(cursor)?;
    } else if p >= 755 {
        let changed_len = read_varint(cursor)?;
        if !(0..=MAX_CLICK_CHANGED_SLOTS).contains(&changed_len) {
            return Err(LimboError::InvalidPacket(format!(
                "changed_slots count {changed_len} out of bounds"
            )));
        }
        if p < 766 {
            for _ in 0..changed_len {
                let _slot_idx = read_i16(cursor)?;
                skip_legacy_or_v113_slot(cursor, p)?;
            }
            skip_legacy_or_v113_slot(cursor, p)?;
        } else if changed_len > 0 && cursor.len() < (changed_len as usize) * 3 {
            return Err(LimboError::InvalidPacket(
                "truncated 1.20.5+ changed_slots payload".to_string(),
            ));
        } else if cursor.is_empty() {
            return Err(LimboError::InvalidPacket(
                "missing carried_item slot in ContainerClick".to_string(),
            ));
        }
    } else {
        skip_legacy_or_v113_slot(cursor, p)?;
    }

    Ok(DecodedContainerClick {
        window_id,
        state_id,
        slot,
        button,
        mode,
    })
}

fn skip_hashed_stack(cursor: &mut &[u8]) -> LimboResult<()> {
    let present = read_u8(cursor)?;
    if present > 1 {
        return Err(LimboError::InvalidPacket(format!(
            "invalid HashedStack present boolean {present}"
        )));
    }
    if present == 0 {
        return Ok(());
    }
    let _item_id = read_varint(cursor)?;
    let _count = read_varint(cursor)?;

    let added = read_varint(cursor)?;
    if !(0..=MAX_HASHED_COMPONENT_PATCHES).contains(&added) {
        return Err(LimboError::InvalidPacket(format!(
            "HashedStack added components {added} out of bounds"
        )));
    }
    for _ in 0..added {
        let _comp_type = read_varint(cursor)?;
        let _hash = take_bytes(cursor, 4)?;
    }

    let removed = read_varint(cursor)?;
    if !(0..=MAX_HASHED_COMPONENT_PATCHES).contains(&removed) {
        return Err(LimboError::InvalidPacket(format!(
            "HashedStack removed components {removed} out of bounds"
        )));
    }
    for _ in 0..removed {
        let _comp_type = read_varint(cursor)?;
    }
    Ok(())
}

fn skip_legacy_or_v113_slot(cursor: &mut &[u8], protocol: i32) -> LimboResult<()> {
    if protocol < 404 {
        let item_id = read_i16(cursor)?;
        if item_id < 0 {
            return Ok(());
        }
        let _count = read_u8(cursor)?;
        let _damage = read_i16(cursor)?;
        if protocol < 47 {
            let nbt_len = read_i16(cursor)?;
            if nbt_len > 0 {
                let _ = take_bytes(cursor, nbt_len as usize)?;
            }
        } else {
            skip_uncompressed_nbt_root(cursor, protocol < 764)?;
        }
    } else {
        let present = read_u8(cursor)?;
        if present == 0 {
            return Ok(());
        }
        let _item_id = read_varint(cursor)?;
        let _count = read_u8(cursor)?;
        skip_uncompressed_nbt_root(cursor, protocol < 764)?;
    }
    Ok(())
}

fn skip_uncompressed_nbt_root(cursor: &mut &[u8], named_root: bool) -> LimboResult<()> {
    let tag_type = read_u8(cursor)?;
    if tag_type == 0 {
        return Ok(());
    }
    if tag_type != 10 {
        return Err(LimboError::InvalidPacket(format!(
            "expected TAG_Compound or TAG_End in item NBT, got {tag_type}"
        )));
    }
    if named_root {
        let name_len = read_u16(cursor)? as usize;
        let _ = take_bytes(cursor, name_len)?;
    }
    skip_compound_body(cursor, 0)
}

fn skip_compound_body(cursor: &mut &[u8], depth: usize) -> LimboResult<()> {
    if depth > 32 {
        return Err(LimboError::InvalidPacket(
            "NBT nesting depth exceeded in item slot".to_string(),
        ));
    }
    loop {
        let tag_type = read_u8(cursor)?;
        if tag_type == 0 {
            return Ok(());
        }
        let name_len = read_u16(cursor)? as usize;
        let _ = take_bytes(cursor, name_len)?;
        skip_tag_payload(cursor, tag_type, depth + 1)?;
    }
}

fn skip_tag_payload(cursor: &mut &[u8], tag_type: u8, depth: usize) -> LimboResult<()> {
    if depth > 32 {
        return Err(LimboError::InvalidPacket(
            "NBT nesting depth exceeded in item slot".to_string(),
        ));
    }
    match tag_type {
        1 => {
            let _ = take_bytes(cursor, 1)?;
        }
        2 => {
            let _ = take_bytes(cursor, 2)?;
        }
        3 | 5 => {
            let _ = take_bytes(cursor, 4)?;
        }
        4 | 6 => {
            let _ = take_bytes(cursor, 8)?;
        }
        7 => {
            let len = read_i32_len(cursor)?;
            let _ = take_bytes(cursor, len)?;
        }
        8 => {
            let len = read_u16(cursor)? as usize;
            let _ = take_bytes(cursor, len)?;
        }
        9 => {
            let elem_type = read_u8(cursor)?;
            let count = read_i32_len(cursor)?;
            for _ in 0..count {
                skip_tag_payload(cursor, elem_type, depth + 1)?;
            }
        }
        10 => skip_compound_body(cursor, depth + 1)?,
        11 => {
            let len = read_i32_len(cursor)?;
            let _ = take_bytes(cursor, len.saturating_mul(4))?;
        }
        12 => {
            let len = read_i32_len(cursor)?;
            let _ = take_bytes(cursor, len.saturating_mul(8))?;
        }
        other => {
            return Err(LimboError::InvalidPacket(format!(
                "unknown NBT tag type {other} in item slot"
            )));
        }
    }
    Ok(())
}

pub(crate) fn read_u8(cursor: &mut &[u8]) -> LimboResult<u8> {
    let (&b, rest) = cursor
        .split_first()
        .ok_or_else(|| LimboError::InvalidPacket("unexpected EOF reading u8".to_string()))?;
    *cursor = rest;
    Ok(b)
}

fn read_u16(cursor: &mut &[u8]) -> LimboResult<u16> {
    let bytes: [u8; 2] = take_bytes(cursor, 2)?
        .try_into()
        .map_err(|_| LimboError::InvalidPacket("invalid u16 slice".to_string()))?;
    Ok(u16::from_be_bytes(bytes))
}

fn read_i16(cursor: &mut &[u8]) -> LimboResult<i16> {
    let bytes: [u8; 2] = take_bytes(cursor, 2)?
        .try_into()
        .map_err(|_| LimboError::InvalidPacket("invalid i16 slice".to_string()))?;
    Ok(i16::from_be_bytes(bytes))
}

fn read_i32_len(cursor: &mut &[u8]) -> LimboResult<usize> {
    let bytes: [u8; 4] = take_bytes(cursor, 4)?
        .try_into()
        .map_err(|_| LimboError::InvalidPacket("invalid i32 length slice".to_string()))?;
    let val = i32::from_be_bytes(bytes);
    if val < 0 {
        return Err(LimboError::InvalidPacket(format!(
            "negative NBT array/list length {val}"
        )));
    }
    Ok(val as usize)
}

fn take_bytes<'a>(cursor: &mut &'a [u8], len: usize) -> LimboResult<&'a [u8]> {
    if cursor.len() < len {
        return Err(LimboError::InvalidPacket(format!(
            "unexpected EOF reading {len} bytes (remaining {})",
            cursor.len()
        )));
    }
    let (head, rest) = cursor.split_at(len);
    *cursor = rest;
    Ok(head)
}
