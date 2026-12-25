use crate::error::ProtocolError;
use crate::forwarding::ProfileProperty;
use crate::string::{read_byte_array, read_string, write_string};
use crate::uuid_helper::{read_uuid, write_uuid};
use crate::varint::{read_varint, write_varint};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use uuid::Uuid;

/// Player public key carried in LoginStart packet (1.19 - 1.19.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerKey {
    pub expiry_epoch_ms: i64,
    pub public_key: Vec<u8>,
    pub signature: Vec<u8>,
}

impl PlayerKey {
    /// Converts this LoginStart player key into a Modern Forwarding v2/v3 key.
    pub fn to_forwarded_key(
        &self,
        signature_holder: Option<Uuid>,
    ) -> crate::forwarding::ForwardedPlayerKey {
        crate::forwarding::ForwardedPlayerKey {
            expires_at: self.expiry_epoch_ms,
            public_key: self.public_key.clone(),
            key_signature: self.signature.clone(),
            signature_holder,
        }
    }
}

/// Login Start Packet (ID: 0x00, State: Login).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginStartPacket {
    pub username: String,
    pub player_uuid: Option<Uuid>,
    pub player_key: Option<PlayerKey>,
}

impl LoginStartPacket {
    pub const PACKET_ID: i32 = 0x00;

    pub fn decode(buf: Bytes) -> Result<Self, ProtocolError> {
        Self::decode_versioned(buf, 765)
    }

    pub fn decode_versioned(mut buf: Bytes, protocol_version: i32) -> Result<Self, ProtocolError> {
        let username = read_string(&mut buf, 16)?;

        let mut player_key = None;
        if (759..=760).contains(&protocol_version) {
            if !buf.has_remaining() {
                return Err(ProtocolError::Incomplete);
            }
            let has_key = buf.get_u8() != 0;
            if has_key {
                if buf.remaining() < 8 {
                    return Err(ProtocolError::Incomplete);
                }
                let expiry = buf.get_i64();
                let key = read_byte_array(&mut buf, 4096)?;
                let signature = read_byte_array(&mut buf, 4096)?;

                player_key = Some(PlayerKey {
                    expiry_epoch_ms: expiry,
                    public_key: key,
                    signature,
                });
            }
        }

        let player_uuid = if protocol_version >= 764 && buf.remaining() >= 16 {
            Some(read_uuid(&mut buf)?)
        } else if (760..764).contains(&protocol_version) {
            if buf.has_remaining() {
                let has_uuid = buf.get_u8() != 0;
                if has_uuid {
                    Some(read_uuid(&mut buf)?)
                } else {
                    None
                }
            } else {
                None
            }
        } else if buf.remaining() >= 16 {
            Some(read_uuid(&mut buf)?)
        } else {
            None
        };

        Ok(Self {
            username,
            player_uuid,
            player_key,
        })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(32);
        write_string(&mut buf, &self.username);
        if let Some(ref key) = self.player_key {
            buf.put_u8(1);
            buf.put_i64(key.expiry_epoch_ms);
            write_varint(&mut buf, key.public_key.len() as i32);
            buf.put_slice(&key.public_key);
            write_varint(&mut buf, key.signature.len() as i32);
            buf.put_slice(&key.signature);
        }
        if let Some(uuid) = self.player_uuid {
            write_uuid(&mut buf, uuid);
        }
        buf.freeze()
    }

    /// Encodes `LoginStart` conforming to the wire layout of `protocol_version` (`1.7.2`–`26.3`).
    pub fn encode_for_protocol(&self, protocol_version: i32) -> Bytes {
        let mut buf = BytesMut::with_capacity(64);
        write_string(&mut buf, &self.username);
        if (759..=760).contains(&protocol_version) {
            if let Some(ref key) = self.player_key {
                buf.put_u8(1);
                buf.put_i64(key.expiry_epoch_ms);
                write_varint(&mut buf, key.public_key.len() as i32);
                buf.put_slice(&key.public_key);
                write_varint(&mut buf, key.signature.len() as i32);
                buf.put_slice(&key.signature);
            } else {
                buf.put_u8(0);
            }
        }
        if protocol_version >= 764 {
            write_uuid(&mut buf, self.player_uuid.unwrap_or_else(Uuid::nil));
        } else if (760..764).contains(&protocol_version) {
            if let Some(uuid) = self.player_uuid {
                buf.put_u8(1);
                write_uuid(&mut buf, uuid);
            } else {
                buf.put_u8(0);
            }
        }
        buf.freeze()
    }
}

/// Set Compression Packet (ID: 0x03, State: Login, Server -> Client).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetCompressionPacket {
    pub threshold: i32,
}

impl SetCompressionPacket {
    pub const PACKET_ID: i32 = 0x03;

    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let threshold = read_varint(&mut buf)?;
        Ok(Self { threshold })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(5);
        write_varint(&mut buf, self.threshold);
        buf.freeze()
    }
}

/// Login Success Packet (ID: 0x02, State: Login, Server -> Client).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginSuccessPacket {
    pub uuid: Uuid,
    pub username: String,
    pub properties: Vec<ProfileProperty>,
    pub strict_error_handling: bool,
    pub session_id: Option<Uuid>,
}

fn decode_profile_properties(buf: &mut Bytes) -> Result<Vec<ProfileProperty>, ProtocolError> {
    let mut properties = Vec::new();
    if buf.has_remaining() {
        let prop_count = read_varint(buf)?;
        if (1..=1024).contains(&prop_count) {
            for _ in 0..prop_count {
                let name = read_string(buf, 32767)?;
                let value = read_string(buf, 32767)?;
                let has_signature = buf.has_remaining() && buf.get_u8() != 0;
                let signature = if has_signature {
                    Some(read_string(buf, 32767)?)
                } else {
                    None
                };
                properties.push(ProfileProperty {
                    name,
                    value,
                    signature,
                });
            }
        }
    }
    Ok(properties)
}

impl LoginSuccessPacket {
    pub const PACKET_ID: i32 = 0x02;

    pub fn new(uuid: Uuid, username: String, properties: Vec<ProfileProperty>) -> Self {
        Self {
            uuid,
            username,
            properties,
            strict_error_handling: true,
            session_id: None,
        }
    }

    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let uuid = read_uuid(&mut buf)?;
        let username = read_string(&mut buf, 16)?;
        let properties = decode_profile_properties(&mut buf)?;

        let mut strict_error_handling = true;
        let mut session_id = None;
        if buf.remaining() == 1 {
            strict_error_handling = buf.get_u8() != 0;
        } else if buf.remaining() == 16 {
            session_id = Some(read_uuid(&mut buf)?);
        } else if buf.remaining() >= 17 {
            strict_error_handling = buf.get_u8() != 0;
            session_id = Some(read_uuid(&mut buf)?);
        }

        Ok(Self {
            uuid,
            username,
            properties,
            strict_error_handling,
            session_id,
        })
    }

    pub fn decode_versioned(mut buf: Bytes, protocol_version: i32) -> Result<Self, ProtocolError> {
        let uuid = if protocol_version < 707 {
            let max_len = if protocol_version < 5 { 32 } else { 36 };
            let raw = read_string(&mut buf, max_len)?;
            Uuid::parse_str(&raw)
                .map_err(|e| ProtocolError::Custom(format!("Invalid UUID: {e}")))?
        } else {
            read_uuid(&mut buf)?
        };
        let username = read_string(&mut buf, 16)?;

        let properties = if protocol_version >= 759 {
            decode_profile_properties(&mut buf)?
        } else {
            Vec::new()
        };

        let mut strict_error_handling = true;
        let mut session_id = None;
        if (protocol_version == 766 || protocol_version == 767) && buf.has_remaining() {
            strict_error_handling = buf.get_u8() != 0;
        }
        if protocol_version >= 776 && buf.remaining() >= 16 {
            session_id = Some(read_uuid(&mut buf)?);
        }

        Ok(Self {
            uuid,
            username,
            properties,
            strict_error_handling,
            session_id,
        })
    }

    pub fn encode(&self) -> Bytes {
        self.encode_for_protocol(777)
    }

    /// Encodes LoginSuccess packet adapting wire format for legacy and modern protocol versions.
    /// - 1.7.2 - 1.7.5 (< 5): Undashed UUID String + Username
    /// - 1.7.6 - 1.15.x (5..707): Dashed UUID String + Username
    /// - 1.16.x - 1.18.2 (707..759): UUID 16-bytes + Username
    /// - 1.19+ (>= 759): UUID 16-bytes + Username + GameProfile Properties
    /// - 1.20.5 - 1.21.1 (766..=767): Appends strictErrorHandling (boolean)
    /// - 26.2+ (>= 776): Appends sessionId (UUID)
    pub fn encode_for_protocol(&self, protocol_version: i32) -> Bytes {
        let mut buf = BytesMut::with_capacity(128);

        if protocol_version < 5 {
            write_string(&mut buf, &self.uuid.simple().to_string());
            write_string(&mut buf, &self.username);
        } else if protocol_version < 707 {
            write_string(&mut buf, &self.uuid.to_string());
            write_string(&mut buf, &self.username);
        } else if protocol_version < 759 {
            write_uuid(&mut buf, self.uuid);
            write_string(&mut buf, &self.username);
        } else {
            write_uuid(&mut buf, self.uuid);
            write_string(&mut buf, &self.username);
            write_varint(&mut buf, self.properties.len() as i32);
            for prop in &self.properties {
                write_string(&mut buf, &prop.name);
                write_string(&mut buf, &prop.value);
                if let Some(ref sig) = prop.signature {
                    buf.put_u8(1);
                    write_string(&mut buf, sig);
                } else {
                    buf.put_u8(0);
                }
            }
            if protocol_version == 766 || protocol_version == 767 {
                buf.put_u8(if self.strict_error_handling { 1 } else { 0 });
            }
            if protocol_version >= 776 {
                write_uuid(&mut buf, self.session_id.unwrap_or_else(Uuid::new_v4));
            }
        }
        buf.freeze()
    }
}

/// Login Plugin Request Packet (ID: 0x04, State: Login, Server -> Client).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginPluginRequestPacket {
    pub message_id: i32,
    pub channel: String,
    pub data: Vec<u8>,
}

impl LoginPluginRequestPacket {
    pub const PACKET_ID: i32 = 0x04;

    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let message_id = read_varint(&mut buf)?;
        let channel = read_string(&mut buf, 32767)?;
        let mut data = vec![0u8; buf.remaining()];
        buf.copy_to_slice(&mut data);
        Ok(Self {
            message_id,
            channel,
            data,
        })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(32 + self.data.len());
        write_varint(&mut buf, self.message_id);
        write_string(&mut buf, &self.channel);
        buf.put_slice(&self.data);
        buf.freeze()
    }
}

/// Login Plugin Response Packet (ID: 0x02, State: Login, Client -> Server).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginPluginResponsePacket {
    pub message_id: i32,
    pub successful: bool,
    pub data: Vec<u8>,
}

impl LoginPluginResponsePacket {
    pub const PACKET_ID: i32 = 0x02;

    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let message_id = read_varint(&mut buf)?;
        if !buf.has_remaining() {
            return Err(ProtocolError::Incomplete);
        }
        let successful = buf.get_u8() != 0;
        let mut data = vec![0u8; buf.remaining()];
        buf.copy_to_slice(&mut data);
        Ok(Self {
            message_id,
            successful,
            data,
        })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(16 + self.data.len());
        write_varint(&mut buf, self.message_id);
        buf.put_u8(if self.successful { 1 } else { 0 });
        buf.put_slice(&self.data);
        buf.freeze()
    }
}
