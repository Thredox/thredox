use crate::error::ProtocolError;
use crate::string::{read_string, write_string};
use crate::varint::{read_varint, write_varint};
use bytes::{Buf, BufMut, Bytes, BytesMut};

/// Decodes a length-prefixed byte array (2-byte big-endian i16 for < 1.8, VarInt for >= 1.8).
fn read_length_prefixed_bytes(
    buf: &mut Bytes,
    protocol_version: i32,
) -> Result<Vec<u8>, ProtocolError> {
    let len = if protocol_version < 47 {
        if buf.remaining() < 2 {
            return Err(ProtocolError::Incomplete);
        }
        i32::from(buf.get_i16())
    } else {
        read_varint(buf)?
    };
    if len < 0 || buf.remaining() < len as usize {
        return Err(ProtocolError::Incomplete);
    }
    let mut out = vec![0u8; len as usize];
    buf.copy_to_slice(&mut out);
    Ok(out)
}

/// Encodes a length-prefixed byte array (2-byte big-endian i16 for < 1.8, VarInt for >= 1.8).
fn write_length_prefixed_bytes(buf: &mut BytesMut, bytes: &[u8], protocol_version: i32) {
    if protocol_version < 47 {
        let len = i16::try_from(bytes.len()).unwrap_or(i16::MAX);
        buf.put_i16(len);
        buf.put_slice(&bytes[..(len as usize).min(bytes.len())]);
    } else {
        write_varint(buf, bytes.len() as i32);
        buf.put_slice(bytes);
    }
}

/// Encryption Request Packet (ID: 0x01, State: Login, Server -> Client).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptionRequestPacket {
    pub server_id: String,
    pub public_key: Vec<u8>,
    pub verify_token: Vec<u8>,
    pub should_authenticate: bool,
}

impl EncryptionRequestPacket {
    pub const PACKET_ID: i32 = 0x01;

    pub fn decode(buf: Bytes) -> Result<Self, ProtocolError> {
        Self::decode_inner(buf, 766, true)
    }

    /// Decodes EncryptionRequest according to Minecraft protocol version.
    /// Versions `< 47` (1.7.x) use 2-byte big-endian byte-array lengths;
    /// versions `>= 766` (1.20.5+) append `should_authenticate`.
    pub fn decode_versioned(buf: Bytes, protocol_version: i32) -> Result<Self, ProtocolError> {
        Self::decode_inner(buf, protocol_version, false)
    }

    fn decode_inner(
        mut buf: Bytes,
        protocol_version: i32,
        optional_should_authenticate: bool,
    ) -> Result<Self, ProtocolError> {
        let server_id = read_string(&mut buf, 20)?;
        let public_key = read_length_prefixed_bytes(&mut buf, protocol_version)?;
        let verify_token = read_length_prefixed_bytes(&mut buf, protocol_version)?;

        let should_authenticate = if optional_should_authenticate {
            if buf.has_remaining() {
                buf.get_u8() != 0
            } else {
                true
            }
        } else if protocol_version >= 766 {
            if !buf.has_remaining() {
                return Err(ProtocolError::Incomplete);
            }
            buf.get_u8() != 0
        } else {
            true
        };

        Ok(Self {
            server_id,
            public_key,
            verify_token,
            should_authenticate,
        })
    }

    pub fn encode(&self) -> Bytes {
        self.encode_for_protocol(766)
    }

    /// Encodes EncryptionRequest according to Minecraft protocol version.
    /// In Minecraft `< 1.8` (`protocol < 47`), byte arrays use 16-bit big-endian lengths.
    /// In Minecraft `< 1.20.5` (`protocol < 766`), `should_authenticate` is NOT sent.
    /// In Minecraft `>= 1.20.5` (`protocol >= 766`), a boolean byte is appended.
    pub fn encode_for_protocol(&self, protocol_version: i32) -> Bytes {
        let mut buf = BytesMut::with_capacity(64 + self.public_key.len() + self.verify_token.len());
        write_string(&mut buf, &self.server_id);
        write_length_prefixed_bytes(&mut buf, &self.public_key, protocol_version);
        write_length_prefixed_bytes(&mut buf, &self.verify_token, protocol_version);
        if protocol_version >= 766 {
            buf.put_u8(if self.should_authenticate { 1 } else { 0 });
        }
        buf.freeze()
    }
}

/// Verification payload carried in `EncryptionResponsePacket`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncryptionVerifyData {
    /// Standard encrypted verify token (all supported versions, or 1.19-1.19.2 without chat key).
    VerifyToken(Vec<u8>),
    /// 1.19-1.19.2 chat-key salt and RSA signature over `(verify_token || salt.to_be_bytes())`.
    MessageSignature { salt: i64, signature: Vec<u8> },
}

/// Encryption Response Packet (ID: 0x01, State: Login, Client -> Server).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptionResponsePacket {
    pub shared_secret: Vec<u8>,
    pub verify_data: EncryptionVerifyData,
}

impl EncryptionResponsePacket {
    pub const PACKET_ID: i32 = 0x01;

    /// Constructs a standard verify-token `EncryptionResponsePacket`.
    pub fn with_verify_token(shared_secret: Vec<u8>, verify_token: Vec<u8>) -> Self {
        Self {
            shared_secret,
            verify_data: EncryptionVerifyData::VerifyToken(verify_token),
        }
    }

    /// Constructs a 1.19-1.19.2 chat-signed `EncryptionResponsePacket`.
    pub fn with_message_signature(shared_secret: Vec<u8>, salt: i64, signature: Vec<u8>) -> Self {
        Self {
            shared_secret,
            verify_data: EncryptionVerifyData::MessageSignature { salt, signature },
        }
    }

    /// Returns the encrypted verify token slice when `verify_data` is `VerifyToken`.
    pub fn verify_token(&self) -> Option<&[u8]> {
        match &self.verify_data {
            EncryptionVerifyData::VerifyToken(token) => Some(token),
            EncryptionVerifyData::MessageSignature { .. } => None,
        }
    }

    pub fn decode(buf: Bytes) -> Result<Self, ProtocolError> {
        Self::decode_versioned(buf, 766)
    }

    /// Decodes EncryptionResponse according to Minecraft protocol version.
    /// Handles 1.7.x (`< 47`) 16-bit lengths and 1.19-1.19.2 (`759..=760`)
    /// `has_verify_token` flag (`VerifyToken` vs `MessageSignature { salt, signature }`).
    pub fn decode_versioned(mut buf: Bytes, protocol_version: i32) -> Result<Self, ProtocolError> {
        let shared_secret = read_length_prefixed_bytes(&mut buf, protocol_version)?;

        let verify_data = if (759..=760).contains(&protocol_version) {
            if !buf.has_remaining() {
                return Err(ProtocolError::Incomplete);
            }
            let has_verify_token = buf.get_u8() != 0;
            if has_verify_token {
                EncryptionVerifyData::VerifyToken(read_length_prefixed_bytes(
                    &mut buf,
                    protocol_version,
                )?)
            } else {
                if buf.remaining() < 8 {
                    return Err(ProtocolError::Incomplete);
                }
                let salt = buf.get_i64();
                let signature = read_length_prefixed_bytes(&mut buf, protocol_version)?;
                EncryptionVerifyData::MessageSignature { salt, signature }
            }
        } else {
            EncryptionVerifyData::VerifyToken(read_length_prefixed_bytes(
                &mut buf,
                protocol_version,
            )?)
        };

        Ok(Self {
            shared_secret,
            verify_data,
        })
    }

    pub fn encode(&self) -> Bytes {
        self.encode_for_protocol(766)
    }

    /// Encodes EncryptionResponse according to Minecraft protocol version.
    /// Handles 1.7.x (`< 47`) 16-bit lengths and 1.19-1.19.2 (`759..=760`)
    /// `has_verify_token` prefix for both `VerifyToken` and `MessageSignature`.
    pub fn encode_for_protocol(&self, protocol_version: i32) -> Bytes {
        let extra_len = match &self.verify_data {
            EncryptionVerifyData::VerifyToken(token) => token.len(),
            EncryptionVerifyData::MessageSignature { signature, .. } => 8 + signature.len(),
        };
        let mut buf = BytesMut::with_capacity(32 + self.shared_secret.len() + extra_len);
        write_length_prefixed_bytes(&mut buf, &self.shared_secret, protocol_version);
        match &self.verify_data {
            EncryptionVerifyData::VerifyToken(token) => {
                if (759..=760).contains(&protocol_version) {
                    buf.put_u8(1);
                }
                write_length_prefixed_bytes(&mut buf, token, protocol_version);
            }
            EncryptionVerifyData::MessageSignature { salt, signature } => {
                if (759..=760).contains(&protocol_version) {
                    buf.put_u8(0);
                    buf.put_i64(*salt);
                }
                write_length_prefixed_bytes(&mut buf, signature, protocol_version);
            }
        }
        buf.freeze()
    }
}
