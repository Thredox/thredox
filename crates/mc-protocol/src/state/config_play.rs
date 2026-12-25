use crate::error::ProtocolError;
use crate::string::{read_string, write_string};
use crate::varint::{read_varint, write_varint};
use bytes::{Buf, BufMut, Bytes, BytesMut};

/// Disconnect Packet for Login / Configuration / Play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisconnectPacket {
    pub reason_json: String,
}

impl DisconnectPacket {
    pub fn new(reason_text: &str) -> Self {
        let json = serde_json::json!({ "text": reason_text }).to_string();
        Self { reason_json: json }
    }

    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let reason_json = read_string(&mut buf, 32767)?;
        Ok(Self { reason_json })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(self.reason_json.len() + 5);
        write_string(&mut buf, &self.reason_json);
        buf.freeze()
    }
}

/// Transfer packet instructing client to reconnect to another host/port (1.20.5+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferPacket {
    pub host: String,
    pub port: u16,
}

impl TransferPacket {
    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let host = read_string(&mut buf, 255)?;
        let port = read_varint(&mut buf)? as u16;
        Ok(Self { host, port })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(self.host.len() + 10);
        write_string(&mut buf, &self.host);
        write_varint(&mut buf, self.port as i32);
        buf.freeze()
    }
}

/// Cookie Request packet (1.20.5+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieRequestPacket {
    pub key: String,
}

impl CookieRequestPacket {
    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let key = read_string(&mut buf, 32767)?;
        Ok(Self { key })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(self.key.len() + 5);
        write_string(&mut buf, &self.key);
        buf.freeze()
    }
}

/// Cookie Response packet (1.20.5+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CookieResponsePacket {
    pub key: String,
    pub payload: Option<Vec<u8>>,
}

impl CookieResponsePacket {
    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let key = read_string(&mut buf, 32767)?;
        if !buf.has_remaining() {
            return Err(ProtocolError::Incomplete);
        }
        let has_payload = buf.get_u8() != 0;
        let payload = if has_payload {
            let len = read_varint(&mut buf)? as usize;
            if buf.remaining() < len {
                return Err(ProtocolError::Incomplete);
            }
            let mut data = vec![0u8; len];
            buf.copy_to_slice(&mut data);
            Some(data)
        } else {
            None
        };
        Ok(Self { key, payload })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(self.key.len() + 16);
        write_string(&mut buf, &self.key);
        if let Some(ref data) = self.payload {
            buf.put_u8(1);
            write_varint(&mut buf, data.len() as i32);
            buf.put_slice(data);
        } else {
            buf.put_u8(0);
        }
        buf.freeze()
    }
}

/// Store Cookie packet (1.20.5+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreCookiePacket {
    pub key: String,
    pub payload: Vec<u8>,
}

impl StoreCookiePacket {
    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let key = read_string(&mut buf, 32767)?;
        let len = read_varint(&mut buf)? as usize;
        if buf.remaining() < len {
            return Err(ProtocolError::Incomplete);
        }
        let mut payload = vec![0u8; len];
        buf.copy_to_slice(&mut payload);
        Ok(Self { key, payload })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(self.key.len() + self.payload.len() + 10);
        write_string(&mut buf, &self.key);
        write_varint(&mut buf, self.payload.len() as i32);
        buf.put_slice(&self.payload);
        buf.freeze()
    }
}

/// A single entry in ServerLinks packet (1.21+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerLinkEntry {
    pub is_built_in: bool,
    pub built_in_type: i32,
    pub custom_label_json: Option<String>,
    pub url: String,
}

/// Server Links packet (1.21+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerLinksPacket {
    pub links: Vec<ServerLinkEntry>,
}

impl ServerLinksPacket {
    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let count_i = read_varint(&mut buf)?;
        if count_i < 0 {
            return Err(ProtocolError::Incomplete);
        }
        let count = count_i as usize;
        if count.saturating_mul(2) > buf.remaining() {
            return Err(ProtocolError::Incomplete);
        }
        let mut links = Vec::with_capacity(count);
        for _ in 0..count {
            if !buf.has_remaining() {
                return Err(ProtocolError::Incomplete);
            }
            let is_built_in = buf.get_u8() != 0;
            let (built_in_type, custom_label_json) = if is_built_in {
                (read_varint(&mut buf)?, None)
            } else {
                (0, Some(read_string(&mut buf, 32767)?))
            };
            let url = read_string(&mut buf, 32767)?;
            links.push(ServerLinkEntry {
                is_built_in,
                built_in_type,
                custom_label_json,
                url,
            });
        }
        Ok(Self { links })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(64);
        write_varint(&mut buf, self.links.len() as i32);
        for link in &self.links {
            buf.put_u8(if link.is_built_in { 1 } else { 0 });
            if link.is_built_in {
                write_varint(&mut buf, link.built_in_type);
            } else if let Some(ref label) = link.custom_label_json {
                write_string(&mut buf, label);
            } else {
                write_string(&mut buf, "{\"text\":\"\"}");
            }
            write_string(&mut buf, &link.url);
        }
        buf.freeze()
    }
}

/// A single known pack entry (1.20.5+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownPackEntry {
    pub namespace: String,
    pub id: String,
    pub version: String,
}

/// SelectKnownPacks packet (1.20.5+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectKnownPacksPacket {
    pub packs: Vec<KnownPackEntry>,
}

impl SelectKnownPacksPacket {
    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let count_i = read_varint(&mut buf)?;
        if count_i < 0 {
            return Err(ProtocolError::Incomplete);
        }
        let count = count_i as usize;
        if count.saturating_mul(3) > buf.remaining() {
            return Err(ProtocolError::Incomplete);
        }
        let mut packs = Vec::with_capacity(count);
        for _ in 0..count {
            let namespace = read_string(&mut buf, 32767)?;
            let id = read_string(&mut buf, 32767)?;
            let version = read_string(&mut buf, 32767)?;
            packs.push(KnownPackEntry {
                namespace,
                id,
                version,
            });
        }
        Ok(Self { packs })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(64);
        write_varint(&mut buf, self.packs.len() as i32);
        for pack in &self.packs {
            write_string(&mut buf, &pack.namespace);
            write_string(&mut buf, &pack.id);
            write_string(&mut buf, &pack.version);
        }
        buf.freeze()
    }
}

/// DialogShow packet (1.21.6+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogShowPacket {
    pub id: i32,
    pub nbt_data: Bytes,
}

impl DialogShowPacket {
    pub fn decode(mut buf: Bytes, is_config: bool) -> Result<Self, ProtocolError> {
        let id = if is_config { 0 } else { read_varint(&mut buf)? };
        let nbt_data = if is_config || id == 0 {
            buf
        } else {
            Bytes::new()
        };
        Ok(Self { id, nbt_data })
    }

    pub fn encode(&self, is_config: bool) -> Bytes {
        let mut buf = BytesMut::new();
        if !is_config {
            write_varint(&mut buf, self.id);
        }
        if is_config || self.id == 0 {
            buf.put_slice(&self.nbt_data);
        }
        buf.freeze()
    }
}

/// DialogClear packet (1.21.6+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialogClearPacket;

impl DialogClearPacket {
    pub fn decode(_buf: Bytes) -> Result<Self, ProtocolError> {
        Ok(Self)
    }

    pub fn encode(&self) -> Bytes {
        Bytes::new()
    }
}

/// Serverbound CustomClickAction packet (1.21.6+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomClickActionPacket {
    pub payload: Bytes,
}

impl CustomClickActionPacket {
    pub fn decode(buf: Bytes) -> Result<Self, ProtocolError> {
        Ok(Self { payload: buf })
    }

    pub fn encode(&self) -> Bytes {
        self.payload.clone()
    }
}

/// Clientbound CodeOfConduct packet (1.21.9+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeOfConductPacket {
    pub payload: Bytes,
}

impl CodeOfConductPacket {
    pub fn decode(buf: Bytes) -> Result<Self, ProtocolError> {
        Ok(Self { payload: buf })
    }

    pub fn encode(&self) -> Bytes {
        self.payload.clone()
    }
}

/// Serverbound CodeOfConductAccept packet (1.21.9+).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeOfConductAcceptPacket;

impl CodeOfConductAcceptPacket {
    pub fn decode(_buf: Bytes) -> Result<Self, ProtocolError> {
        Ok(Self)
    }

    pub fn encode(&self) -> Bytes {
        Bytes::new()
    }
}
