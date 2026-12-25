use super::{
    TAG_BYTE, TAG_BYTE_ARRAY, TAG_COMPOUND, TAG_DOUBLE, TAG_END, TAG_FLOAT, TAG_INT, TAG_INT_ARRAY,
    TAG_LIST, TAG_LONG, TAG_LONG_ARRAY, TAG_SHORT, TAG_STRING,
};
use crate::error::ProtocolError;
use serde_json::Value;

const MAX_NBT_DEPTH: usize = 512;

/// Skips a complete anonymous network NBT tag (1-byte type header + payload).
pub fn skip_anonymous_nbt(buf: &mut &[u8]) -> Result<(), ProtocolError> {
    if buf.is_empty() {
        return Err(ProtocolError::Incomplete);
    }
    let tag_type = buf[0];
    *buf = &buf[1..];
    skip_nbt_payload_with_depth(buf, tag_type, 0)
}

/// Skips the payload of a single NBT tag in a byte stream.
pub fn skip_nbt_payload(buf: &mut &[u8], tag_type: u8) -> Result<(), ProtocolError> {
    skip_nbt_payload_with_depth(buf, tag_type, 0)
}

fn skip_nbt_payload_with_depth(
    buf: &mut &[u8],
    tag_type: u8,
    depth: usize,
) -> Result<(), ProtocolError> {
    if depth > MAX_NBT_DEPTH {
        return Err(ProtocolError::Incomplete);
    }
    match tag_type {
        TAG_END => Ok(()),
        TAG_BYTE => {
            if buf.is_empty() {
                return Err(ProtocolError::Incomplete);
            }
            *buf = &buf[1..];
            Ok(())
        }
        TAG_SHORT => {
            if buf.len() < 2 {
                return Err(ProtocolError::Incomplete);
            }
            *buf = &buf[2..];
            Ok(())
        }
        TAG_INT | TAG_FLOAT => {
            if buf.len() < 4 {
                return Err(ProtocolError::Incomplete);
            }
            *buf = &buf[4..];
            Ok(())
        }
        TAG_LONG | TAG_DOUBLE => {
            if buf.len() < 8 {
                return Err(ProtocolError::Incomplete);
            }
            *buf = &buf[8..];
            Ok(())
        }
        TAG_BYTE_ARRAY => {
            if buf.len() < 4 {
                return Err(ProtocolError::Incomplete);
            }
            let len = i32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
            *buf = &buf[4..];
            if len < 0 || buf.len() < len as usize {
                return Err(ProtocolError::Incomplete);
            }
            *buf = &buf[len as usize..];
            Ok(())
        }
        TAG_STRING => {
            if buf.len() < 2 {
                return Err(ProtocolError::Incomplete);
            }
            let len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
            *buf = &buf[2..];
            if buf.len() < len {
                return Err(ProtocolError::Incomplete);
            }
            *buf = &buf[len..];
            Ok(())
        }
        TAG_LIST => {
            if buf.len() < 5 {
                return Err(ProtocolError::Incomplete);
            }
            let elem_type = buf[0];
            let len = i32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]);
            *buf = &buf[5..];
            if len <= 0 {
                return Ok(());
            }
            if elem_type == TAG_END || (len as usize) > buf.len() {
                return Err(ProtocolError::Incomplete);
            }
            for _ in 0..len {
                skip_nbt_payload_with_depth(buf, elem_type, depth + 1)?;
            }
            Ok(())
        }
        TAG_COMPOUND => {
            loop {
                if buf.is_empty() {
                    return Err(ProtocolError::Incomplete);
                }
                let sub_type = buf[0];
                *buf = &buf[1..];
                if sub_type == TAG_END {
                    break;
                }
                if buf.len() < 2 {
                    return Err(ProtocolError::Incomplete);
                }
                let name_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
                *buf = &buf[2..];
                if buf.len() < name_len {
                    return Err(ProtocolError::Incomplete);
                }
                *buf = &buf[name_len..];
                skip_nbt_payload_with_depth(buf, sub_type, depth + 1)?;
            }
            Ok(())
        }
        TAG_INT_ARRAY => {
            if buf.len() < 4 {
                return Err(ProtocolError::Incomplete);
            }
            let len = i32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
            *buf = &buf[4..];
            if len < 0 || (len as usize).saturating_mul(4) > buf.len() {
                return Err(ProtocolError::Incomplete);
            }
            *buf = &buf[(len as usize) * 4..];
            Ok(())
        }
        TAG_LONG_ARRAY => {
            if buf.len() < 4 {
                return Err(ProtocolError::Incomplete);
            }
            let len = i32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
            *buf = &buf[4..];
            if len < 0 || (len as usize).saturating_mul(8) > buf.len() {
                return Err(ProtocolError::Incomplete);
            }
            *buf = &buf[(len as usize) * 8..];
            Ok(())
        }
        _ => Err(ProtocolError::Incomplete),
    }
}

/// Reads an entire NBT compound tag (including root TAG_COMPOUND header) and returns its raw byte slice.
pub fn read_nbt_compound_bytes(buf: &mut &[u8], is_named: bool) -> Result<Vec<u8>, ProtocolError> {
    if buf.is_empty() || buf[0] != TAG_COMPOUND {
        return Err(ProtocolError::Incomplete);
    }
    let orig = *buf;
    *buf = &buf[1..]; // skip tag_id (0x0A)
    if is_named {
        if buf.len() < 2 {
            return Err(ProtocolError::Incomplete);
        }
        let name_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
        *buf = &buf[2..];
        if buf.len() < name_len {
            return Err(ProtocolError::Incomplete);
        }
        *buf = &buf[name_len..];
    }
    loop {
        if buf.is_empty() {
            return Err(ProtocolError::Incomplete);
        }
        let sub_type = buf[0];
        *buf = &buf[1..];
        if sub_type == TAG_END {
            break;
        }
        if buf.len() < 2 {
            return Err(ProtocolError::Incomplete);
        }
        let name_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
        *buf = &buf[2..];
        if buf.len() < name_len {
            return Err(ProtocolError::Incomplete);
        }
        *buf = &buf[name_len..];
        skip_nbt_payload(buf, sub_type)?;
    }
    let consumed = orig.len() - buf.len();
    Ok(orig[..consumed].to_vec())
}

/// Recursively extracts readable plain text string from an NBT byte payload.
pub fn extract_text_from_nbt(mut buf: &[u8]) -> Option<String> {
    if buf.is_empty() {
        return None;
    }
    if buf[0] == TAG_COMPOUND {
        buf = &buf[1..];
    }
    let mut collected = Vec::new();
    while !buf.is_empty() {
        let sub_type = buf[0];
        buf = &buf[1..];
        if sub_type == TAG_END {
            break;
        }
        if buf.len() < 2 {
            break;
        }
        let name_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
        buf = &buf[2..];
        if buf.len() < name_len {
            break;
        }
        let name = String::from_utf8_lossy(&buf[..name_len]).to_string();
        buf = &buf[name_len..];

        if sub_type == TAG_STRING {
            if buf.len() < 2 {
                break;
            }
            let str_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
            buf = &buf[2..];
            if buf.len() < str_len {
                break;
            }
            let s = String::from_utf8_lossy(&buf[..str_len]).to_string();
            buf = &buf[str_len..];
            if (name == "text" || name == "translate" || name == "fallback") && !s.is_empty() {
                collected.push(s);
            }
        } else if sub_type == TAG_COMPOUND {
            if let Some(sub_text) = extract_text_from_nbt(buf) {
                if !sub_text.is_empty() {
                    collected.push(sub_text);
                }
            }
            let _ = skip_nbt_payload(&mut buf, TAG_COMPOUND);
        } else if sub_type == TAG_LIST {
            if buf.len() >= 5 {
                let elem_type = buf[0];
                let len = i32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]);
                buf = &buf[5..];
                if len > 0 && elem_type != TAG_END {
                    let capped = (len as usize).min(buf.len());
                    for _ in 0..capped {
                        if buf.is_empty() {
                            break;
                        }
                        if elem_type == TAG_COMPOUND {
                            if let Some(sub_text) = extract_text_from_nbt(buf) {
                                if !sub_text.is_empty() {
                                    collected.push(sub_text);
                                }
                            }
                            let _ = skip_nbt_payload(&mut buf, TAG_COMPOUND);
                        } else if elem_type == TAG_STRING {
                            if buf.len() >= 2 {
                                let str_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
                                buf = &buf[2..];
                                if buf.len() >= str_len {
                                    let s = String::from_utf8_lossy(&buf[..str_len]).to_string();
                                    buf = &buf[str_len..];
                                    if !s.is_empty() {
                                        collected.push(s);
                                    }
                                }
                            }
                        } else {
                            let _ = skip_nbt_payload(&mut buf, elem_type);
                        }
                    }
                }
            }
        } else {
            let _ = skip_nbt_payload(&mut buf, sub_type);
        }
    }

    if collected.is_empty() {
        None
    } else {
        Some(collected.join(""))
    }
}

/// Deserializes an NBT compound (anonymous or named) into a `serde_json::Value` representation.
pub fn parse_nbt_compound(mut buf: &[u8]) -> Result<Value, ProtocolError> {
    if buf.is_empty() {
        return Err(ProtocolError::Incomplete);
    }
    if buf[0] == TAG_COMPOUND {
        buf = &buf[1..];
    }
    parse_nbt_compound_payload_with_depth(&mut buf, 0)
}

fn parse_nbt_compound_payload_with_depth(
    buf: &mut &[u8],
    depth: usize,
) -> Result<Value, ProtocolError> {
    if depth > MAX_NBT_DEPTH {
        return Err(ProtocolError::Incomplete);
    }
    let mut map = serde_json::Map::new();
    while !buf.is_empty() {
        let tag_type = buf[0];
        *buf = &buf[1..];
        if tag_type == TAG_END {
            break;
        }
        if buf.len() < 2 {
            return Err(ProtocolError::Incomplete);
        }
        let name_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
        *buf = &buf[2..];
        if buf.len() < name_len {
            return Err(ProtocolError::Incomplete);
        }
        let name = String::from_utf8_lossy(&buf[..name_len]).to_string();
        *buf = &buf[name_len..];
        let val = parse_nbt_tag_value_with_depth(buf, tag_type, depth + 1)?;
        map.insert(name, val);
    }
    Ok(Value::Object(map))
}

fn parse_nbt_tag_value_with_depth(
    buf: &mut &[u8],
    tag_type: u8,
    depth: usize,
) -> Result<Value, ProtocolError> {
    if depth > MAX_NBT_DEPTH {
        return Err(ProtocolError::Incomplete);
    }
    match tag_type {
        TAG_BYTE => {
            if buf.is_empty() {
                return Err(ProtocolError::Incomplete);
            }
            let b = buf[0];
            *buf = &buf[1..];
            Ok(Value::from(b))
        }
        TAG_SHORT => {
            if buf.len() < 2 {
                return Err(ProtocolError::Incomplete);
            }
            let s = i16::from_be_bytes([buf[0], buf[1]]);
            *buf = &buf[2..];
            Ok(Value::from(s))
        }
        TAG_INT => {
            if buf.len() < 4 {
                return Err(ProtocolError::Incomplete);
            }
            let i = i32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
            *buf = &buf[4..];
            Ok(Value::from(i))
        }
        TAG_LONG => {
            if buf.len() < 8 {
                return Err(ProtocolError::Incomplete);
            }
            let l = i64::from_be_bytes([
                buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
            ]);
            *buf = &buf[8..];
            Ok(Value::from(l))
        }
        TAG_FLOAT => {
            if buf.len() < 4 {
                return Err(ProtocolError::Incomplete);
            }
            let f = f32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]);
            *buf = &buf[4..];
            Ok(Value::from(f))
        }
        TAG_DOUBLE => {
            if buf.len() < 8 {
                return Err(ProtocolError::Incomplete);
            }
            let d = f64::from_be_bytes([
                buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
            ]);
            *buf = &buf[8..];
            Ok(Value::from(d))
        }
        TAG_STRING => {
            if buf.len() < 2 {
                return Err(ProtocolError::Incomplete);
            }
            let str_len = u16::from_be_bytes([buf[0], buf[1]]) as usize;
            *buf = &buf[2..];
            if buf.len() < str_len {
                return Err(ProtocolError::Incomplete);
            }
            let s = String::from_utf8_lossy(&buf[..str_len]).to_string();
            *buf = &buf[str_len..];
            Ok(Value::String(s))
        }
        TAG_LIST => {
            if buf.len() < 5 {
                return Err(ProtocolError::Incomplete);
            }
            let elem_type = buf[0];
            let len = i32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]);
            *buf = &buf[5..];
            let mut list = Vec::new();
            if len > 0 {
                if elem_type == TAG_END || (len as usize) > buf.len() {
                    return Err(ProtocolError::Incomplete);
                }
                list.reserve((len as usize).min(4096));
                for _ in 0..len {
                    list.push(parse_nbt_tag_value_with_depth(buf, elem_type, depth + 1)?);
                }
            }
            Ok(Value::Array(list))
        }
        TAG_COMPOUND => parse_nbt_compound_payload_with_depth(buf, depth + 1),
        _ => {
            skip_nbt_payload_with_depth(buf, tag_type, depth + 1)?;
            Ok(Value::Null)
        }
    }
}

/// Extracts plain text from a JSON Text Component, resolving translations and arguments.
pub fn extract_text_from_json(json_str: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(json_str) {
        extract_text_from_value(&val)
    } else {
        json_str.to_string()
    }
}

/// Helper function to extract text recursively from a serde_json Value.
pub fn extract_text_from_value(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Object(map) => {
            let mut out = String::new();
            if let Some(Value::String(t)) = map.get("text") {
                out.push_str(t);
            } else if let Some(Value::String(trans)) = map.get("translate") {
                let with_args = if let Some(Value::Array(args)) = map.get("with") {
                    args.iter().map(extract_text_from_value).collect::<Vec<_>>()
                } else {
                    Vec::new()
                };

                let rendered = match trans.as_str() {
                    "multiplayer.disconnect.outdated_client" => {
                        let ver = with_args.first().cloned().unwrap_or_default();
                        if ver.is_empty() {
                            "Outdated client!".to_string()
                        } else {
                            format!("Outdated client! Please use {ver}")
                        }
                    }
                    "multiplayer.disconnect.outdated_server" => {
                        let ver = with_args.first().cloned().unwrap_or_default();
                        if ver.is_empty() {
                            "Outdated server!".to_string()
                        } else {
                            format!("Outdated server! I'm still on {ver}")
                        }
                    }
                    "multiplayer.disconnect.incompatible" => {
                        let ver = with_args.first().cloned().unwrap_or_default();
                        if ver.is_empty() {
                            "Incompatible client!".to_string()
                        } else {
                            format!("Incompatible client! Please use {ver}")
                        }
                    }
                    other => {
                        if with_args.is_empty() {
                            other.to_string()
                        } else {
                            format!("{other}: {}", with_args.join(", "))
                        }
                    }
                };
                out.push_str(&rendered);
            }

            if let Some(Value::Array(extra)) = map.get("extra") {
                for item in extra {
                    out.push_str(&extract_text_from_value(item));
                }
            }

            if out.is_empty() {
                val.to_string()
            } else {
                out
            }
        }
        Value::Array(arr) => {
            let mut out = String::new();
            for item in arr {
                out.push_str(&extract_text_from_value(item));
            }
            out
        }
        _ => val.to_string(),
    }
}
