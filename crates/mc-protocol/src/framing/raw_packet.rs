use crate::compression::decompress;
use crate::error::ProtocolError;
use crate::varint::{peek_varint, read_varint, varint_size};
use bytes::Bytes;

use super::MinecraftCodec;

/// A raw Minecraft packet containing its ID and payload bytes.
/// Supports both Standard decoded packets and Zero-Copy Passthrough wire frames.
#[derive(Debug, Clone, Eq)]
pub enum RawPacket {
    Standard {
        id: i32,
        payload: Bytes,
        raw_wire_frame: Option<Bytes>,
        uncompressed_len: Option<usize>,
    },
    Passthrough {
        id: i32,
        wire_len: usize,
        uncompressed_len: usize,
        raw_wire_frame: Bytes,
    },
}

impl PartialEq for RawPacket {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Standard {
                    id: id1,
                    payload: p1,
                    ..
                },
                Self::Standard {
                    id: id2,
                    payload: p2,
                    ..
                },
            ) => id1 == id2 && p1 == p2,
            (
                Self::Passthrough {
                    id: id1,
                    raw_wire_frame: f1,
                    ..
                },
                Self::Passthrough {
                    id: id2,
                    raw_wire_frame: f2,
                    ..
                },
            ) => id1 == id2 && f1 == f2,
            _ => false,
        }
    }
}

impl RawPacket {
    pub fn new(id: i32, payload: impl Into<Bytes>) -> Self {
        Self::Standard {
            id,
            payload: payload.into(),
            raw_wire_frame: None,
            uncompressed_len: None,
        }
    }

    pub fn with_raw_frame(id: i32, payload: impl Into<Bytes>, raw_wire_frame: Bytes) -> Self {
        Self::Standard {
            id,
            payload: payload.into(),
            raw_wire_frame: Some(raw_wire_frame),
            uncompressed_len: None,
        }
    }

    pub fn passthrough(
        id: i32,
        wire_len: usize,
        uncompressed_len: usize,
        raw_wire_frame: Bytes,
    ) -> Self {
        Self::Passthrough {
            id,
            wire_len,
            uncompressed_len,
            raw_wire_frame,
        }
    }

    #[inline]
    pub fn id(&self) -> i32 {
        match self {
            Self::Standard { id, .. } | Self::Passthrough { id, .. } => *id,
        }
    }

    #[inline]
    pub fn payload(&self) -> &Bytes {
        static EMPTY: Bytes = Bytes::new();
        match self {
            Self::Standard { payload, .. } => payload,
            Self::Passthrough { .. } => &EMPTY,
        }
    }

    #[inline]
    pub fn raw_wire_frame(&self) -> Option<&Bytes> {
        match self {
            Self::Standard { raw_wire_frame, .. } => raw_wire_frame.as_ref(),
            Self::Passthrough { raw_wire_frame, .. } => Some(raw_wire_frame),
        }
    }

    #[inline]
    pub fn is_passthrough(&self) -> bool {
        matches!(self, Self::Passthrough { .. })
    }

    /// Returns the total encoded wire frame byte length (length VarInt + body).
    #[inline]
    pub fn wire_len(&self) -> usize {
        match self {
            Self::Passthrough { wire_len, .. } => *wire_len,
            Self::Standard {
                id,
                payload,
                raw_wire_frame,
                ..
            } => raw_wire_frame.as_ref().map_or_else(
                || {
                    let body = varint_size(*id) + payload.len();
                    varint_size(body as i32) + body
                },
                Bytes::len,
            ),
        }
    }

    /// Returns logical uncompressed payload bytes (never 0 for non-empty frames, including passthrough).
    #[inline]
    pub fn metric_byte_len(&self) -> usize {
        match self {
            Self::Passthrough {
                uncompressed_len,
                raw_wire_frame,
                ..
            } => {
                if *uncompressed_len > 0 {
                    *uncompressed_len
                } else {
                    raw_wire_frame.len()
                }
            }
            Self::Standard {
                id,
                payload,
                uncompressed_len,
                ..
            } => uncompressed_len.unwrap_or_else(|| varint_size(*id) + payload.len()),
        }
    }

    /// Decompresses a wire frame payload enforcing `max_decompressed_size`.
    pub fn decompress_payload_from_wire_with_limit(
        wire_frame: &Bytes,
        max_decompressed_size: usize,
    ) -> Result<Bytes, ProtocolError> {
        let mut slice = &wire_frame[..];
        let (_pkt_len, varint_len) = peek_varint(slice)?;
        slice = &slice[varint_len..];
        let data_len = read_varint(&mut slice)?;
        if data_len <= 0 {
            let _id = read_varint(&mut slice)?;
            return Ok(Bytes::copy_from_slice(slice));
        }
        let decompressed = decompress(slice, data_len as usize, max_decompressed_size)?;
        let mut decomp_slice = &decompressed[..];
        let id = read_varint(&mut decomp_slice)?;
        let id_len = varint_size(id);
        Ok(Bytes::from(decompressed).slice(id_len..))
    }

    pub fn decompress_payload_from_wire(wire_frame: &Bytes) -> Result<Bytes, ProtocolError> {
        Self::decompress_payload_from_wire_with_limit(
            wire_frame,
            MinecraftCodec::CLIENTBOUND_MAX_DECOMPRESSED_SIZE,
        )
    }
}
