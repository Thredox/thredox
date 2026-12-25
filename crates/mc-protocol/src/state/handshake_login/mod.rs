mod encryption;
mod login;

pub use encryption::{EncryptionRequestPacket, EncryptionResponsePacket, EncryptionVerifyData};
pub use login::{
    LoginPluginRequestPacket, LoginPluginResponsePacket, LoginStartPacket, LoginSuccessPacket,
    PlayerKey, SetCompressionPacket,
};

use crate::error::ProtocolError;
use crate::string::{read_string, write_string};
use crate::varint::{read_varint, write_varint};
use bytes::{Buf, BufMut, Bytes, BytesMut};

/// Handshake NextState intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextState {
    Status = 1,
    Login = 2,
    Transfer = 3,
}

impl TryFrom<i32> for NextState {
    type Error = ProtocolError;

    fn try_from(val: i32) -> Result<Self, Self::Error> {
        match val {
            1 => Ok(NextState::Status),
            2 => Ok(NextState::Login),
            3 => Ok(NextState::Transfer),
            other => Err(ProtocolError::UnknownNextState(other)),
        }
    }
}

/// Initial Handshake Packet (ID: 0x00, State: Handshaking).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakePacket {
    pub protocol_version: i32,
    pub server_address: String,
    pub server_port: u16,
    pub next_state: NextState,
}

impl HandshakePacket {
    pub const PACKET_ID: i32 = 0x00;

    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let protocol_version = read_varint(&mut buf)?;
        // Allow 255-char hostname plus modded/forwarding suffix tokens (\0FML\0, \0FML2\0, \0FORGE\0).
        let server_address = read_string(&mut buf, 255 + 64)?;
        if buf.remaining() < 2 {
            return Err(ProtocolError::Incomplete);
        }
        let server_port = buf.get_u16();
        let next_state_raw = read_varint(&mut buf)?;
        let next_state = NextState::try_from(next_state_raw)?;

        Ok(Self {
            protocol_version,
            server_address,
            server_port,
            next_state,
        })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(32 + self.server_address.len());
        write_varint(&mut buf, self.protocol_version);
        write_string(&mut buf, &self.server_address);
        buf.put_u16(self.server_port);
        write_varint(&mut buf, self.next_state as i32);
        buf.freeze()
    }
}

/// Status Ping Request (ID: 0x01, State: Status).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PingPacket {
    pub timestamp: i64,
}

impl PingPacket {
    pub const PACKET_ID: i32 = 0x01;

    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        if buf.remaining() < 8 {
            return Err(ProtocolError::Incomplete);
        }
        let timestamp = buf.get_i64();
        Ok(Self { timestamp })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(8);
        buf.put_i64(self.timestamp);
        buf.freeze()
    }
}

/// Status Response (ID: 0x00, State: Status).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusResponsePacket {
    pub json_response: String,
}

impl StatusResponsePacket {
    pub const PACKET_ID: i32 = 0x00;

    pub fn decode(mut buf: Bytes) -> Result<Self, ProtocolError> {
        let json_response = read_string(&mut buf, 32767)?;
        Ok(Self { json_response })
    }

    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(self.json_response.len() + 5);
        write_string(&mut buf, &self.json_response);
        buf.freeze()
    }
}
