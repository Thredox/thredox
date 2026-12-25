mod raw_packet;

pub use raw_packet::RawPacket;

use crate::compression::{compress, decompress_into};
use crate::error::ProtocolError;
use crate::varint::{peek_varint, read_varint, varint_size, write_varint};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use std::collections::HashSet;
use std::sync::Arc;
use tokio_util::codec::{Decoder, Encoder};

/// Network traffic direction for directional decompression safety limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PacketDirection {
    /// Packets originating from untrusted Minecraft clients toward the proxy (capped at 2 MiB).
    Serverbound,
    /// Packets originating from backend servers toward the proxy/client (capped at 8 MiB).
    #[default]
    Clientbound,
}

/// Minecraft Protocol Codec handling length-prefixed framing and optional Zlib compression.
#[derive(Debug, Clone)]
pub struct MinecraftCodec {
    direction: PacketDirection,
    compression_threshold: Option<i32>,
    compression_level: u32,
    max_packet_size: usize,
    max_decompressed_size: usize,
    scratch_buffer: Vec<u8>,
    passthrough_enabled: bool,
    intercept_ids: Option<Arc<HashSet<i32>>>,
    strict_compression_threshold: bool,
    leading_zero_bytes: usize,
}

impl MinecraftCodec {
    pub const DEFAULT_MAX_PACKET_SIZE: usize = 2 * 1024 * 1024; // 2 MiB
    pub const MAX_HANDSHAKE_PACKET_SIZE: usize = 32 * 1024; // 32 KiB
    pub const MAX_STATUS_PACKET_SIZE: usize = 4 * 1024; // 4 KiB
    pub const MAX_LOGIN_PACKET_SIZE: usize = 64 * 1024; // 64 KiB
    pub const MAX_LOGIN_PLUGIN_PACKET_SIZE: usize = 1024 * 1024; // 1 MiB
    pub const SERVERBOUND_MAX_DECOMPRESSED_SIZE: usize = 2 * 1024 * 1024; // 2 MiB
    pub const CLIENTBOUND_MAX_DECOMPRESSED_SIZE: usize = 8 * 1024 * 1024; // 8 MiB
    pub const DEFAULT_MAX_DECOMPRESSED_SIZE: usize = Self::CLIENTBOUND_MAX_DECOMPRESSED_SIZE;
    pub const MAX_LEADING_ZERO_BYTES: usize = 16;

    pub fn new() -> Self {
        Self::for_direction(PacketDirection::Clientbound)
    }

    /// Creates a codec using default directional decompression limits.
    pub fn for_direction(direction: PacketDirection) -> Self {
        let max_decompressed_size = match direction {
            PacketDirection::Serverbound => Self::SERVERBOUND_MAX_DECOMPRESSED_SIZE,
            PacketDirection::Clientbound => Self::CLIENTBOUND_MAX_DECOMPRESSED_SIZE,
        };
        Self {
            direction,
            compression_threshold: None,
            compression_level: 6,
            max_packet_size: Self::DEFAULT_MAX_PACKET_SIZE,
            max_decompressed_size,
            scratch_buffer: Vec::new(),
            passthrough_enabled: false,
            intercept_ids: None,
            strict_compression_threshold: true,
            leading_zero_bytes: 0,
        }
    }

    /// Creates a codec with explicit limits and `PacketDirection::Clientbound` defaults.
    pub fn with_limits(max_packet_size: usize, max_decompressed_size: usize) -> Self {
        Self::with_direction_and_limits(
            PacketDirection::Clientbound,
            max_packet_size,
            max_decompressed_size,
        )
    }

    /// Creates a codec enforcing `direction` upper bounds (`Serverbound` capped at 2 MiB).
    pub fn with_direction_and_limits(
        direction: PacketDirection,
        max_packet_size: usize,
        max_decompressed_size: usize,
    ) -> Self {
        let capped_decompressed = match direction {
            PacketDirection::Serverbound => {
                max_decompressed_size.min(Self::SERVERBOUND_MAX_DECOMPRESSED_SIZE)
            }
            PacketDirection::Clientbound => {
                max_decompressed_size.min(Self::CLIENTBOUND_MAX_DECOMPRESSED_SIZE)
            }
        };
        Self {
            direction,
            compression_threshold: None,
            compression_level: 6,
            max_packet_size,
            max_decompressed_size: capped_decompressed,
            scratch_buffer: Vec::new(),
            passthrough_enabled: false,
            intercept_ids: None,
            strict_compression_threshold: true,
            leading_zero_bytes: 0,
        }
    }

    pub fn direction(&self) -> PacketDirection {
        self.direction
    }

    pub fn max_packet_size(&self) -> usize {
        self.max_packet_size
    }

    pub fn set_max_packet_size(&mut self, max_packet_size: usize) {
        self.max_packet_size = max_packet_size;
    }

    pub fn max_decompressed_size(&self) -> usize {
        self.max_decompressed_size
    }

    pub fn scratch_buffer_capacity(&self) -> usize {
        self.scratch_buffer.capacity()
    }

    pub fn set_compression(&mut self, threshold: Option<i32>) {
        self.compression_threshold = threshold.filter(|&t| t >= 0);
    }

    pub fn compression_threshold(&self) -> Option<i32> {
        self.compression_threshold
    }

    pub fn set_compression_level(&mut self, level: u32) {
        self.compression_level = level;
    }

    pub fn set_passthrough(&mut self, enabled: bool) {
        self.passthrough_enabled = enabled;
    }

    pub fn set_intercept_ids(&mut self, ids: Option<Arc<HashSet<i32>>>) {
        self.intercept_ids = ids;
    }

    pub fn set_strict_compression_threshold(&mut self, strict: bool) {
        self.strict_compression_threshold = strict;
    }

    fn check_packet_size(&self, packet_len: usize) -> Result<(), ProtocolError> {
        if packet_len > self.max_packet_size {
            return Err(ProtocolError::PacketTooLarge {
                max: self.max_packet_size,
                actual: packet_len,
            });
        }
        Ok(())
    }

    fn write_wire_frame(
        &self,
        wire_frame: &Bytes,
        dst: &mut BytesMut,
    ) -> Result<(), ProtocolError> {
        let packet_len = peek_varint(wire_frame)
            .ok()
            .and_then(|(len, _)| usize::try_from(len).ok())
            .unwrap_or(wire_frame.len());
        self.check_packet_size(packet_len)?;
        dst.reserve(wire_frame.len());
        dst.put_slice(wire_frame);
        Ok(())
    }

    fn encode_standard_payload(
        &self,
        id: i32,
        payload: &[u8],
        dst: &mut BytesMut,
    ) -> Result<(), ProtocolError> {
        let id_len = varint_size(id);
        let uncompressed_size = id_len + payload.len();
        match self.compression_threshold {
            None => {
                self.check_packet_size(uncompressed_size)?;
                dst.reserve(varint_size(uncompressed_size as i32) + uncompressed_size);
                write_varint(dst, uncompressed_size as i32);
                write_varint(dst, id);
                dst.put_slice(payload);
            }
            Some(threshold) => {
                if uncompressed_size < threshold as usize {
                    let packet_len = 1 + uncompressed_size;
                    self.check_packet_size(packet_len)?;
                    dst.reserve(varint_size(packet_len as i32) + packet_len);
                    write_varint(dst, packet_len as i32);
                    write_varint(dst, 0);
                    write_varint(dst, id);
                    dst.put_slice(payload);
                } else {
                    let mut uncompressed_buf = BytesMut::with_capacity(uncompressed_size);
                    write_varint(&mut uncompressed_buf, id);
                    uncompressed_buf.put_slice(payload);

                    let compressed = compress(&uncompressed_buf, self.compression_level)?;
                    let data_len_size = varint_size(uncompressed_size as i32);
                    let packet_len = data_len_size + compressed.len();
                    self.check_packet_size(packet_len)?;

                    dst.reserve(varint_size(packet_len as i32) + packet_len);
                    write_varint(dst, packet_len as i32);
                    write_varint(dst, uncompressed_size as i32);
                    dst.put_slice(&compressed);
                }
            }
        }
        Ok(())
    }
}

fn wire_frame_is_uncompressed(wire_frame: &[u8]) -> bool {
    peek_varint(wire_frame)
        .ok()
        .and_then(|(_, varint_len)| wire_frame.get(varint_len).copied())
        == Some(0)
}

impl Default for MinecraftCodec {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder for MinecraftCodec {
    type Item = RawPacket;
    type Error = ProtocolError;

    fn decode(&mut self, src: &mut BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        if src.is_empty() {
            return Ok(None);
        }

        // Skip up to 16 consecutive leading 0x00 preamble bytes; reject zero-byte floods.
        let zero_run = src.iter().take_while(|&&b| b == 0).count();
        if zero_run > 0 {
            self.leading_zero_bytes = self.leading_zero_bytes.saturating_add(zero_run);
            src.advance(zero_run);
            if self.leading_zero_bytes > Self::MAX_LEADING_ZERO_BYTES {
                return Err(ProtocolError::InvalidPreamble(self.leading_zero_bytes));
            }
            if src.is_empty() {
                return Ok(None);
            }
        }
        self.leading_zero_bytes = 0;

        // 1. Peek packet length (VarInt)
        let (packet_len, varint_len) = match peek_varint(src) {
            Ok(res) => res,
            Err(ProtocolError::Incomplete) => return Ok(None),
            Err(e) => return Err(e),
        };

        if packet_len < 0 {
            return Err(ProtocolError::PacketTooLarge {
                max: self.max_packet_size,
                actual: usize::MAX,
            });
        }

        let packet_len_usize = packet_len as usize;
        if packet_len_usize > self.max_packet_size {
            return Err(ProtocolError::PacketTooLarge {
                max: self.max_packet_size,
                actual: packet_len_usize,
            });
        }

        // 2. Check if entire packet is available
        let total_frame_len = varint_len + packet_len_usize;
        if src.len() < total_frame_len {
            src.reserve(total_frame_len - src.len());
            return Ok(None);
        }

        // 3. Extract the full wire frame for zero-copy passthrough
        let raw_wire_frame = src.split_to(total_frame_len).freeze();
        let mut packet_data = &raw_wire_frame[varint_len..];

        // 4. Handle Compression
        match self.compression_threshold {
            None => {
                let packet_id = read_varint(&mut packet_data)?;
                let payload = if packet_data.is_empty() {
                    Bytes::new()
                } else {
                    raw_wire_frame.slice_ref(packet_data)
                };
                Ok(Some(RawPacket::Standard {
                    id: packet_id,
                    payload,
                    raw_wire_frame: None,
                    uncompressed_len: None,
                }))
            }
            Some(threshold) => {
                let data_len = read_varint(&mut packet_data)?;
                if data_len < 0 {
                    return Err(ProtocolError::DecompressionError(
                        "Negative data length".into(),
                    ));
                }

                if data_len == 0 {
                    let uncompressed_len = packet_data.len();
                    if self.strict_compression_threshold && uncompressed_len >= threshold as usize {
                        return Err(ProtocolError::InvalidCompression(format!(
                            "Uncompressed size {uncompressed_len} is not less than threshold {threshold}"
                        )));
                    }
                    let packet_id = read_varint(&mut packet_data)?;
                    let is_intercepted = self
                        .intercept_ids
                        .as_ref()
                        .is_some_and(|set| set.contains(&packet_id));

                    if self.passthrough_enabled && !is_intercepted {
                        Ok(Some(RawPacket::Passthrough {
                            id: packet_id,
                            wire_len: total_frame_len,
                            uncompressed_len,
                            raw_wire_frame,
                        }))
                    } else {
                        let payload = if packet_data.is_empty() {
                            Bytes::new()
                        } else {
                            raw_wire_frame.slice_ref(packet_data)
                        };
                        Ok(Some(RawPacket::Standard {
                            id: packet_id,
                            payload,
                            raw_wire_frame: Some(raw_wire_frame),
                            uncompressed_len: Some(uncompressed_len),
                        }))
                    }
                } else {
                    let uncompressed_len = data_len as usize;
                    if self.strict_compression_threshold && uncompressed_len < threshold as usize {
                        return Err(ProtocolError::InvalidCompression(format!(
                            "Uncompressed size {uncompressed_len} is less than threshold {threshold}"
                        )));
                    }
                    decompress_into(
                        packet_data,
                        uncompressed_len,
                        self.max_decompressed_size,
                        &mut self.scratch_buffer,
                    )?;

                    let mut decompressed_slice = &self.scratch_buffer[..];
                    let packet_id = read_varint(&mut decompressed_slice)?;
                    let id_len = varint_size(packet_id);

                    let is_intercepted = self
                        .intercept_ids
                        .as_ref()
                        .is_some_and(|set| set.contains(&packet_id));

                    if self.passthrough_enabled && !is_intercepted {
                        Ok(Some(RawPacket::Passthrough {
                            id: packet_id,
                            wire_len: total_frame_len,
                            uncompressed_len,
                            raw_wire_frame,
                        }))
                    } else {
                        let payload = Bytes::copy_from_slice(&self.scratch_buffer[id_len..]);
                        Ok(Some(RawPacket::Standard {
                            id: packet_id,
                            payload,
                            raw_wire_frame: Some(raw_wire_frame),
                            uncompressed_len: Some(uncompressed_len),
                        }))
                    }
                }
            }
        }
    }
}

impl Encoder<RawPacket> for MinecraftCodec {
    type Error = ProtocolError;

    fn encode(&mut self, item: RawPacket, dst: &mut BytesMut) -> Result<(), Self::Error> {
        match item {
            RawPacket::Passthrough {
                id,
                wire_len: _,
                uncompressed_len,
                raw_wire_frame,
            } => {
                if let Some(threshold) = self.compression_threshold {
                    let is_uncomp_wire = wire_frame_is_uncompressed(&raw_wire_frame);
                    let can_reuse_wire = if is_uncomp_wire {
                        uncompressed_len < threshold as usize
                    } else {
                        uncompressed_len >= threshold as usize
                    };
                    if can_reuse_wire {
                        return self.write_wire_frame(&raw_wire_frame, dst);
                    }
                }
                let payload = RawPacket::decompress_payload_from_wire_with_limit(
                    &raw_wire_frame,
                    self.max_decompressed_size,
                )?;
                self.encode_standard_payload(id, &payload, dst)
            }
            RawPacket::Standard {
                id,
                payload,
                raw_wire_frame,
                uncompressed_len,
            } => {
                if let Some(ref wire_frame) = raw_wire_frame {
                    if let Some(threshold) = self.compression_threshold {
                        let is_uncomp_wire = wire_frame_is_uncompressed(wire_frame);
                        let can_reuse_wire = match uncompressed_len {
                            Some(u) if is_uncomp_wire => u < threshold as usize,
                            Some(u) => u >= threshold as usize,
                            None => !is_uncomp_wire,
                        };
                        if can_reuse_wire {
                            return self.write_wire_frame(wire_frame, dst);
                        }
                    }
                }
                self.encode_standard_payload(id, &payload, dst)
            }
        }
    }
}
