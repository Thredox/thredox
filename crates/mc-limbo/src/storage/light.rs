use std::sync::Arc;

use crate::error::{LimboError, LimboResult};

/// 16x16x16 packed half-byte lighting buffer (`4096` nibbles = `2048` bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NibbleArray3D {
    data: Box<[u8; 2048]>,
}

impl NibbleArray3D {
    /// Byte length of one 16x16x16 nibble array.
    pub const BYTE_LEN: usize = 2048;

    /// Creates a nibble array filled uniformly with a 4-bit value (`0..=15`).
    pub fn filled(nibble: u8) -> Self {
        let clamped = nibble & 0x0F;
        let byte = (clamped << 4) | clamped;
        Self {
            data: Box::new([byte; Self::BYTE_LEN]),
        }
    }

    /// Creates a completely dark lighting section (`0x00` for every voxel).
    pub fn empty() -> Self {
        Self::filled(0)
    }

    /// Creates a full-brightness lighting section (`0xFF`, level 15 for every voxel).
    pub fn full_bright() -> Self {
        Self::filled(15)
    }

    /// Constructs a nibble array from an exact 2048-byte buffer.
    pub fn from_bytes(bytes: [u8; Self::BYTE_LEN]) -> Self {
        Self {
            data: Box::new(bytes),
        }
    }

    /// Reads a 4-bit value at `(x, y, z)` in `0..16` with `y | z | x` ordering.
    pub fn get(&self, x: usize, y: usize, z: usize) -> LimboResult<u8> {
        let idx = coord_index(x, y, z)?;
        let byte = self.data[idx >> 1];
        if idx & 1 == 0 {
            Ok(byte & 0x0F)
        } else {
            Ok((byte >> 4) & 0x0F)
        }
    }

    /// Sets a 4-bit value (`0..=15`) at `(x, y, z)` in `0..16`.
    pub fn set(&mut self, x: usize, y: usize, z: usize, value: u8) -> LimboResult<()> {
        if value > 15 {
            return Err(LimboError::Storage(format!(
                "nibble light value {value} exceeds 15"
            )));
        }
        let idx = coord_index(x, y, z)?;
        let byte_idx = idx >> 1;
        if idx & 1 == 0 {
            self.data[byte_idx] = (self.data[byte_idx] & 0xF0) | (value & 0x0F);
        } else {
            self.data[byte_idx] = (self.data[byte_idx] & 0x0F) | ((value & 0x0F) << 4);
        }
        Ok(())
    }

    /// Returns the raw 2048-byte packed slice.
    pub fn as_bytes(&self) -> &[u8; Self::BYTE_LEN] {
        &self.data
    }

    /// Shared immutable full-bright byte template (`2048` bytes of `0xFF`).
    pub fn shared_full_bright() -> Arc<[u8; Self::BYTE_LEN]> {
        Arc::new([0xFF; Self::BYTE_LEN])
    }

    /// Shared immutable empty byte template (`2048` bytes of `0x00`).
    pub fn shared_empty() -> Arc<[u8; Self::BYTE_LEN]> {
        Arc::new([0x00; Self::BYTE_LEN])
    }
}

impl Default for NibbleArray3D {
    fn default() -> Self {
        Self::empty()
    }
}

#[inline]
fn coord_index(x: usize, y: usize, z: usize) -> LimboResult<usize> {
    if x >= 16 || y >= 16 || z >= 16 {
        return Err(LimboError::InvalidBounds(format!(
            "section coordinates ({x}, {y}, {z}) must be within 0..16"
        )));
    }
    Ok((y << 8) | (z << 4) | x)
}
