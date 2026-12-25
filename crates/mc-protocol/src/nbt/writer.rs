use super::{NbtTag, TAG_BYTE, TAG_COMPOUND, TAG_END, TAG_FLOAT, TAG_INT, TAG_LIST, TAG_STRING};
use bytes::{BufMut, BytesMut};
use serde_json::Value;

/// Serializes a JSON Text Component into a Minecraft Anonymous NBT TAG_Compound (1.20.3+ wire format).
/// Automatically normalizes `click_event` / `hover_event` according to Mojang codec schema:
/// - 1.21.5+ (protocol >= 770): `click_event` (with `command` for run/suggest command, `url`, `value`, `page`), `hover_event` (with `value` for show_text).
/// - 1.20.3 - 1.21.4 (protocol < 770): `clickEvent` (with `value`), `hoverEvent` (with `contents` for show_text).
pub fn json_to_anonymous_nbt(json_val: &Value, protocol_version: i32) -> Vec<u8> {
    let mut buf = BytesMut::with_capacity(256);
    buf.put_u8(TAG_COMPOUND); // Root compound (anonymous: no name length or name)

    match json_val {
        Value::Object(map) => {
            for (key, val) in map {
                write_named_tag(&mut buf, key, val, protocol_version);
            }
        }
        Value::String(s) => {
            write_string_tag(&mut buf, "text", s);
        }
        _ => {
            let s = json_val.to_string();
            write_string_tag(&mut buf, "text", &s);
        }
    }

    buf.put_u8(TAG_END);
    buf.to_vec()
}

fn write_click_event_compound(buf: &mut BytesMut, name: &str, val: &Value, protocol_version: i32) {
    buf.put_u8(TAG_COMPOUND);
    put_nbt_string(buf, name);
    if let Value::Object(map) = val {
        let action = map.get("action").and_then(|v| v.as_str()).unwrap_or("");
        write_string_tag(buf, "action", action);
        if protocol_version >= 770 {
            match action {
                "run_command" | "suggest_command" => {
                    let cmd = map
                        .get("command")
                        .or_else(|| map.get("value"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    write_string_tag(buf, "command", cmd);
                }
                "open_url" => {
                    let url = map
                        .get("url")
                        .or_else(|| map.get("value"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    write_string_tag(buf, "url", url);
                }
                "copy_to_clipboard" => {
                    let v = map
                        .get("value")
                        .or_else(|| map.get("command"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    write_string_tag(buf, "value", v);
                }
                "change_page" => {
                    let page = map
                        .get("page")
                        .and_then(|v| v.as_i64())
                        .or_else(|| {
                            map.get("value")
                                .and_then(|v| v.as_str())
                                .and_then(|s| s.parse::<i64>().ok())
                        })
                        .unwrap_or(1);
                    buf.put_u8(TAG_INT);
                    put_nbt_string(buf, "page");
                    buf.put_i32(page as i32);
                }
                _ => {
                    let v = map
                        .get("value")
                        .or_else(|| map.get("command"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    write_string_tag(buf, "value", v);
                }
            }
        } else {
            // Protocol < 770 (1.20.3 - 1.21.4): always write "value"
            let v = map
                .get("value")
                .or_else(|| map.get("command"))
                .or_else(|| map.get("url"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            write_string_tag(buf, "value", v);
        }
    }
    buf.put_u8(TAG_END);
}

fn write_hover_event_compound(buf: &mut BytesMut, name: &str, val: &Value, protocol_version: i32) {
    buf.put_u8(TAG_COMPOUND);
    put_nbt_string(buf, name);
    if let Value::Object(map) = val {
        let action = map
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("show_text");
        write_string_tag(buf, "action", action);
        if action == "show_text" {
            let content = map.get("value").or_else(|| map.get("contents"));
            let tag_name = if protocol_version >= 770 {
                "value"
            } else {
                "contents"
            };
            if let Some(c) = content {
                write_named_tag(buf, tag_name, c, protocol_version);
            }
        } else {
            for (k, v) in map {
                if k != "action" {
                    write_named_tag(buf, k, v, protocol_version);
                }
            }
        }
    }
    buf.put_u8(TAG_END);
}

fn get_value_tag_type(val: &Value) -> u8 {
    match val {
        Value::String(_) => TAG_STRING,
        Value::Object(_) => TAG_COMPOUND,
        Value::Bool(_) => TAG_BYTE,
        Value::Number(n) => {
            if n.is_i64() {
                TAG_INT
            } else {
                TAG_FLOAT
            }
        }
        Value::Array(_) => TAG_LIST,
        _ => TAG_STRING,
    }
}

fn write_named_tag(buf: &mut BytesMut, name: &str, val: &Value, protocol_version: i32) {
    if name == "clickEvent" || name == "click_event" {
        let mapped_name = if protocol_version >= 770 {
            "click_event"
        } else {
            "clickEvent"
        };
        write_click_event_compound(buf, mapped_name, val, protocol_version);
        return;
    }
    if name == "hoverEvent" || name == "hover_event" {
        let mapped_name = if protocol_version >= 770 {
            "hover_event"
        } else {
            "hoverEvent"
        };
        write_hover_event_compound(buf, mapped_name, val, protocol_version);
        return;
    }

    match val {
        Value::String(s) => {
            write_string_tag(buf, name, s);
        }
        Value::Bool(b) => {
            buf.put_u8(TAG_BYTE);
            put_nbt_string(buf, name);
            buf.put_u8(if *b { 1 } else { 0 });
        }
        Value::Number(num) => {
            if let Some(i) = num.as_i64() {
                buf.put_u8(TAG_INT);
                put_nbt_string(buf, name);
                buf.put_i32(i as i32);
            } else if let Some(f) = num.as_f64() {
                buf.put_u8(TAG_FLOAT);
                put_nbt_string(buf, name);
                buf.put_f32(f as f32);
            }
        }
        Value::Object(sub_map) => {
            buf.put_u8(TAG_COMPOUND);
            put_nbt_string(buf, name);
            for (k, v) in sub_map {
                write_named_tag(buf, k, v, protocol_version);
            }
            buf.put_u8(TAG_END);
        }
        Value::Array(arr) => {
            buf.put_u8(TAG_LIST);
            put_nbt_string(buf, name);
            write_list_body(buf, arr, protocol_version);
        }
        Value::Null => {}
    }
}

fn write_list_body(buf: &mut BytesMut, arr: &[Value], protocol_version: i32) {
    if arr.is_empty() {
        buf.put_u8(TAG_END);
        buf.put_i32(0);
        return;
    }
    let first_tag = get_value_tag_type(&arr[0]);
    let is_homogeneous = arr.iter().all(|item| get_value_tag_type(item) == first_tag);

    if is_homogeneous {
        buf.put_u8(first_tag);
        buf.put_i32(arr.len() as i32);
        for item in arr {
            write_unnamed_tag(buf, item, first_tag, protocol_version);
        }
    } else {
        // Heterogeneous lists must be promoted to TAG_COMPOUND to satisfy NBT list homogeneity.
        buf.put_u8(TAG_COMPOUND);
        buf.put_i32(arr.len() as i32);
        for item in arr {
            match item {
                Value::Object(map) => {
                    for (k, v) in map {
                        write_named_tag(buf, k, v, protocol_version);
                    }
                    buf.put_u8(TAG_END);
                }
                Value::String(s) => {
                    write_string_tag(buf, "text", s);
                    buf.put_u8(TAG_END);
                }
                other => {
                    let s = other.to_string();
                    write_string_tag(buf, "text", &s);
                    buf.put_u8(TAG_END);
                }
            }
        }
    }
}

fn write_unnamed_tag(buf: &mut BytesMut, val: &Value, tag_type: u8, protocol_version: i32) {
    match tag_type {
        TAG_STRING => {
            let s = val.as_str().unwrap_or("");
            let b = s.as_bytes();
            buf.put_u16(b.len() as u16);
            buf.put_slice(b);
        }
        TAG_BYTE => {
            buf.put_u8(if val.as_bool().unwrap_or(false) { 1 } else { 0 });
        }
        TAG_INT => {
            buf.put_i32(val.as_i64().unwrap_or(0) as i32);
        }
        TAG_FLOAT => {
            buf.put_f32(val.as_f64().unwrap_or(0.0) as f32);
        }
        TAG_LIST => {
            if let Value::Array(arr) = val {
                write_list_body(buf, arr, protocol_version);
            } else {
                buf.put_u8(TAG_END);
                buf.put_i32(0);
            }
        }
        TAG_COMPOUND => {
            if let Value::Object(sub) = val {
                for (k, v) in sub {
                    write_named_tag(buf, k, v, protocol_version);
                }
            }
            buf.put_u8(TAG_END);
        }
        _ => {}
    }
}

fn write_string_tag(buf: &mut BytesMut, name: &str, text: &str) {
    buf.put_u8(TAG_STRING);
    put_nbt_string(buf, name);
    let bytes = text.as_bytes();
    buf.put_u16(bytes.len() as u16);
    buf.put_slice(bytes);
}

fn put_nbt_string(buf: &mut BytesMut, s: &str) {
    let bytes = s.as_bytes();
    buf.put_u16(bytes.len() as u16);
    buf.put_slice(bytes);
}

/// Encodes a root `TAG_Compound` NBT value in either named (`is_named = true`, pre-1.20.2)
/// or anonymous (`is_named = false`, 1.20.2+) wire format.
pub fn encode_nbt_compound(entries: &[(String, NbtTag)], is_named: bool) -> Vec<u8> {
    let mut buf = BytesMut::with_capacity(256);
    buf.put_u8(TAG_COMPOUND);
    if is_named {
        buf.put_u16(0);
    }
    for (k, v) in entries {
        write_typed_named(&mut buf, k, v);
    }
    buf.put_u8(TAG_END);
    buf.to_vec()
}

/// Encodes any typed NBT value as a root anonymous NBT payload (`1.20.2+` wire format).
pub fn encode_anonymous_nbt(tag: &NbtTag) -> Vec<u8> {
    let mut buf = BytesMut::with_capacity(128);
    buf.put_u8(tag.tag_id());
    write_typed_payload(&mut buf, tag);
    buf.to_vec()
}

fn write_typed_named(buf: &mut BytesMut, name: &str, tag: &NbtTag) {
    buf.put_u8(tag.tag_id());
    put_nbt_string(buf, name);
    write_typed_payload(buf, tag);
}

fn write_typed_payload(buf: &mut BytesMut, tag: &NbtTag) {
    match tag {
        NbtTag::Byte(b) => buf.put_i8(*b),
        NbtTag::Short(s) => buf.put_i16(*s),
        NbtTag::Int(i) => buf.put_i32(*i),
        NbtTag::Long(l) => buf.put_i64(*l),
        NbtTag::Float(f) => buf.put_f32(*f),
        NbtTag::Double(d) => buf.put_f64(*d),
        NbtTag::ByteArray(bytes) => {
            buf.put_i32(bytes.len().min(i32::MAX as usize) as i32);
            buf.put_slice(bytes);
        }
        NbtTag::String(s) => {
            let bytes = s.as_bytes();
            let len = bytes.len().min(u16::MAX as usize) as u16;
            buf.put_u16(len);
            buf.put_slice(&bytes[..len as usize]);
        }
        NbtTag::List(elem_type, items) => {
            let effective_type = if items.is_empty() {
                *elem_type
            } else {
                items[0].tag_id()
            };
            buf.put_u8(effective_type);
            buf.put_i32(items.len() as i32);
            for item in items {
                write_typed_payload(buf, item);
            }
        }
        NbtTag::Compound(entries) => {
            for (k, v) in entries {
                write_typed_named(buf, k, v);
            }
            buf.put_u8(TAG_END);
        }
        NbtTag::IntArray(vals) => {
            buf.put_i32(vals.len().min(i32::MAX as usize) as i32);
            for v in vals {
                buf.put_i32(*v);
            }
        }
        NbtTag::LongArray(vals) => {
            buf.put_i32(vals.len().min(i32::MAX as usize) as i32);
            for v in vals {
                buf.put_i64(*v);
            }
        }
    }
}
