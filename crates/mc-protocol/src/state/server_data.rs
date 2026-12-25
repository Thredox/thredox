use crate::error::ProtocolError;
use crate::nbt::skip_anonymous_nbt;
use crate::string::{read_byte_array, read_string, write_string};
use crate::varint::write_varint;
use bytes::{Buf, BufMut, Bytes, BytesMut};

const DATA_URL_PNG_PREFIX: &str = "data:image/png;base64,";
const EMPTY_NBT_COMPOUND: [u8; 2] = [0x0A, 0x00];

/// Description field of `ServerDataPacket` across protocol versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerDataDescription {
    /// JSON TextComponent string (`1.19` - `1.20.2`, protocol `759..=764`).
    Json(String),
    /// Anonymous NBT TextComponent bytes (`1.20.3+`, protocol `>= 765`).
    AnonymousNbt(Bytes),
}

/// Server icon payload of `ServerDataPacket` across protocol versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerDataIcon {
    /// PNG base64 data URL (`1.19` - `1.19.3`, protocol `759..=761`).
    DataUrl(String),
    /// Raw PNG bytes (`1.19.4+`, protocol `>= 762`).
    RawBytes(Vec<u8>),
}

impl ServerDataIcon {
    /// Converts any icon representation into raw PNG bytes when valid.
    pub fn to_raw_bytes(&self) -> Option<Vec<u8>> {
        match self {
            Self::RawBytes(bytes) => Some(bytes.clone()),
            Self::DataUrl(url) => {
                let encoded = url
                    .strip_prefix(DATA_URL_PNG_PREFIX)
                    .unwrap_or(url.as_str());
                decode_base64(encoded)
            }
        }
    }

    /// Converts any icon representation into a `data:image/png;base64,...` string.
    pub fn to_data_url(&self) -> String {
        match self {
            Self::DataUrl(url) => url.clone(),
            Self::RawBytes(bytes) => format!("{DATA_URL_PNG_PREFIX}{}", encode_base64(bytes)),
        }
    }
}

/// Clientbound ServerData Play packet (`1.19+` / protocol `>= 759`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerDataPacket {
    pub description: Option<ServerDataDescription>,
    pub icon: Option<ServerDataIcon>,
    /// Legacy chat preview flag (`1.19` - `1.19.2`, protocol `759..=760`).
    pub previews_chat: bool,
    /// Secure chat enforcement flag (`1.19.1` - `1.20.4`, protocol `760..=765`).
    pub enforce_secure_chat: bool,
}

impl ServerDataPacket {
    pub fn decode(mut buf: Bytes, protocol: i32) -> Result<Self, ProtocolError> {
        if protocol < 759 {
            return Err(ProtocolError::Custom(format!(
                "ServerDataPacket unsupported for protocol {protocol}"
            )));
        }

        let description = if protocol >= 765 {
            let mut cursor = buf.as_ref();
            let before = cursor.len();
            skip_anonymous_nbt(&mut cursor)?;
            let consumed = before.saturating_sub(cursor.len());
            Some(ServerDataDescription::AnonymousNbt(buf.split_to(consumed)))
        } else if protocol >= 762 {
            Some(ServerDataDescription::Json(read_string(&mut buf, 262_144)?))
        } else {
            if buf.is_empty() {
                return Err(ProtocolError::Incomplete);
            }
            let has_desc = buf.get_u8() != 0;
            if has_desc {
                Some(ServerDataDescription::Json(read_string(&mut buf, 262_144)?))
            } else {
                None
            }
        };

        if buf.is_empty() {
            return Err(ProtocolError::Incomplete);
        }
        let has_icon = buf.get_u8() != 0;
        let icon = if has_icon {
            if protocol >= 762 {
                Some(ServerDataIcon::RawBytes(read_byte_array(
                    &mut buf, 1_048_576,
                )?))
            } else {
                Some(ServerDataIcon::DataUrl(read_string(&mut buf, 32_767)?))
            }
        } else {
            None
        };

        let previews_chat = if protocol < 761 {
            if buf.is_empty() {
                return Err(ProtocolError::Incomplete);
            }
            buf.get_u8() != 0
        } else {
            false
        };

        let enforce_secure_chat = if (760..=765).contains(&protocol) {
            if buf.is_empty() {
                return Err(ProtocolError::Incomplete);
            }
            buf.get_u8() != 0
        } else {
            false
        };

        Ok(Self {
            description,
            icon,
            previews_chat,
            enforce_secure_chat,
        })
    }

    pub fn encode(&self, protocol: i32) -> Bytes {
        let mut buf = BytesMut::with_capacity(256);

        if protocol >= 765 {
            match &self.description {
                Some(ServerDataDescription::AnonymousNbt(nbt)) => buf.put_slice(nbt),
                Some(ServerDataDescription::Json(json_str)) => {
                    let val = serde_json::from_str::<serde_json::Value>(json_str)
                        .unwrap_or_else(|_| serde_json::json!({ "text": json_str }));
                    let nbt = crate::nbt::json_to_anonymous_nbt(&val, protocol);
                    buf.put_slice(&nbt);
                }
                None => buf.put_slice(&EMPTY_NBT_COMPOUND),
            }
        } else if protocol >= 762 {
            match &self.description {
                Some(ServerDataDescription::Json(s)) => {
                    write_string(&mut buf, s);
                }
                Some(ServerDataDescription::AnonymousNbt(nbt)) => {
                    let text = crate::nbt::extract_text_from_nbt(nbt).unwrap_or_default();
                    let json = serde_json::json!({ "text": text }).to_string();
                    write_string(&mut buf, &json);
                }
                None => {
                    write_string(&mut buf, "{\"text\":\"\"}");
                }
            }
        } else {
            match &self.description {
                Some(ServerDataDescription::Json(s)) => {
                    buf.put_u8(1);
                    write_string(&mut buf, s);
                }
                Some(ServerDataDescription::AnonymousNbt(nbt)) => {
                    buf.put_u8(1);
                    let text = crate::nbt::extract_text_from_nbt(nbt).unwrap_or_default();
                    let json = serde_json::json!({ "text": text }).to_string();
                    write_string(&mut buf, &json);
                }
                None => buf.put_u8(0),
            }
        }

        if protocol >= 762 {
            match self.icon.as_ref().and_then(ServerDataIcon::to_raw_bytes) {
                Some(raw) => {
                    buf.put_u8(1);
                    write_varint(&mut buf, raw.len() as i32);
                    buf.put_slice(&raw);
                }
                None => buf.put_u8(0),
            }
        } else {
            match &self.icon {
                Some(icon) => {
                    buf.put_u8(1);
                    write_string(&mut buf, &icon.to_data_url());
                }
                None => buf.put_u8(0),
            }
        }

        if protocol < 761 {
            buf.put_u8(u8::from(self.previews_chat));
        }
        if (760..=765).contains(&protocol) {
            buf.put_u8(u8::from(self.enforce_secure_chat));
        }

        buf.freeze()
    }
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::with_capacity(input.len());
    let mut padding = 0usize;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            padding += 1;
            vals.push(0u8);
            continue;
        }
        if padding > 0 {
            return None;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    if !vals.len().is_multiple_of(4) || padding > 2 {
        return None;
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    let mut offset = 0usize;
    while offset < vals.len() {
        let triple = ((vals[offset] as u32) << 18)
            | ((vals[offset + 1] as u32) << 12)
            | ((vals[offset + 2] as u32) << 6)
            | (vals[offset + 3] as u32);
        offset += 4;
        let is_last = offset == vals.len();
        out.push((triple >> 16) as u8);
        if !is_last || padding < 2 {
            out.push((triple >> 8) as u8);
        }
        if !is_last || padding == 0 {
            out.push(triple as u8);
        }
    }
    Some(out)
}
