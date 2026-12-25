use crate::error::{LimboError, LimboResult};
use crate::types::WorldVersion;

/// Tightly packed array allowing entries to span 64-bit word boundaries (`1.9`–`1.15.2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitStorageSpanning {
    data: Vec<u64>,
    bits_per_entry: usize,
    len: usize,
    mask: u64,
}

impl BitStorageSpanning {
    /// Allocates a spanning bit array for `len` entries of `bits_per_entry` bits (`1..=64`).
    pub fn new(bits_per_entry: usize, len: usize) -> LimboResult<Self> {
        validate_bit_params(bits_per_entry, len)?;
        let long_count = if len == 0 {
            0
        } else {
            ((len * bits_per_entry - 1) >> 6) + 1
        };
        Ok(Self {
            data: vec![0; long_count],
            bits_per_entry,
            len,
            mask: mask_for_bits(bits_per_entry),
        })
    }

    pub fn bits_per_entry(&self) -> usize {
        self.bits_per_entry
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_u64_slice(&self) -> &[u64] {
        &self.data
    }

    pub fn get(&self, index: usize) -> LimboResult<u32> {
        if index >= self.len {
            return Err(LimboError::Storage(format!(
                "spanning bit storage index {index} out of bounds ({})",
                self.len
            )));
        }
        let bit_index = index * self.bits_per_entry;
        let start_long = bit_index >> 6;
        let end_long = ((index + 1) * self.bits_per_entry - 1) >> 6;
        let bit_offset = bit_index & 63;
        let val = if start_long == end_long {
            (self.data[start_long] >> bit_offset) & self.mask
        } else {
            ((self.data[start_long] >> bit_offset) | (self.data[end_long] << (64 - bit_offset)))
                & self.mask
        };
        Ok(val as u32)
    }

    pub fn set(&mut self, index: usize, value: u32) -> LimboResult<()> {
        if index >= self.len {
            return Err(LimboError::Storage(format!(
                "spanning bit storage index {index} out of bounds ({})",
                self.len
            )));
        }
        let v = u64::from(value);
        if v > self.mask {
            return Err(LimboError::Storage(format!(
                "value {value} exceeds {}-bit mask",
                self.bits_per_entry
            )));
        }
        let bit_index = index * self.bits_per_entry;
        let start_long = bit_index >> 6;
        let end_long = ((index + 1) * self.bits_per_entry - 1) >> 6;
        let bit_offset = bit_index & 63;
        self.data[start_long] =
            (self.data[start_long] & !(self.mask << bit_offset)) | (v << bit_offset);
        if start_long != end_long {
            let spill_bits = 64 - bit_offset;
            let keep_shift = self.bits_per_entry - spill_bits;
            self.data[end_long] =
                ((self.data[end_long] >> keep_shift) << keep_shift) | (v >> spill_bits);
        }
        Ok(())
    }

    /// Re-packs all entries into a new `bits_per_entry` spanning storage.
    pub fn resized(&self, new_bits: usize) -> LimboResult<Self> {
        let mut next = Self::new(new_bits, self.len)?;
        for i in 0..self.len {
            let v = self.get(i)?;
            next.set(i, v)?;
        }
        Ok(next)
    }
}

/// Word-aligned bit array without entries crossing 64-bit boundaries (`1.16`–`26.3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitStorageAligned {
    data: Vec<u64>,
    bits_per_entry: usize,
    len: usize,
    values_per_long: usize,
    mask: u64,
}

impl BitStorageAligned {
    /// Allocates an aligned bit array for `len` entries of `bits_per_entry` bits (`1..=64`).
    pub fn new(bits_per_entry: usize, len: usize) -> LimboResult<Self> {
        validate_bit_params(bits_per_entry, len)?;
        let values_per_long = 64 / bits_per_entry;
        let long_count = if len == 0 {
            0
        } else {
            len.div_ceil(values_per_long)
        };
        Ok(Self {
            data: vec![0; long_count],
            bits_per_entry,
            len,
            values_per_long,
            mask: mask_for_bits(bits_per_entry),
        })
    }

    pub fn bits_per_entry(&self) -> usize {
        self.bits_per_entry
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_u64_slice(&self) -> &[u64] {
        &self.data
    }

    pub fn get(&self, index: usize) -> LimboResult<u32> {
        if index >= self.len {
            return Err(LimboError::Storage(format!(
                "aligned bit storage index {index} out of bounds ({})",
                self.len
            )));
        }
        let cell = index / self.values_per_long;
        let offset = (index - cell * self.values_per_long) * self.bits_per_entry;
        Ok(((self.data[cell] >> offset) & self.mask) as u32)
    }

    pub fn set(&mut self, index: usize, value: u32) -> LimboResult<()> {
        if index >= self.len {
            return Err(LimboError::Storage(format!(
                "aligned bit storage index {index} out of bounds ({})",
                self.len
            )));
        }
        let v = u64::from(value);
        if v > self.mask {
            return Err(LimboError::Storage(format!(
                "value {value} exceeds {}-bit mask",
                self.bits_per_entry
            )));
        }
        let cell = index / self.values_per_long;
        let offset = (index - cell * self.values_per_long) * self.bits_per_entry;
        self.data[cell] = (self.data[cell] & !(self.mask << offset)) | (v << offset);
        Ok(())
    }

    /// Re-packs all entries into a new `bits_per_entry` aligned storage.
    pub fn resized(&self, new_bits: usize) -> LimboResult<Self> {
        let mut next = Self::new(new_bits, self.len)?;
        for i in 0..self.len {
            let v = self.get(i)?;
            next.set(i, v)?;
        }
        Ok(next)
    }
}

/// Version-dispatched bit storage (`Spanning` before `1.16`, `Aligned` on `1.16+`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BitStorage {
    Spanning(BitStorageSpanning),
    Aligned(BitStorageAligned),
}

impl BitStorage {
    /// Creates an appropriate bit storage layout for the given `WorldVersion`.
    pub fn new(version: WorldVersion, bits_per_entry: usize, len: usize) -> LimboResult<Self> {
        if version.uses_aligned_bit_storage() {
            Ok(Self::Aligned(BitStorageAligned::new(bits_per_entry, len)?))
        } else {
            Ok(Self::Spanning(BitStorageSpanning::new(
                bits_per_entry,
                len,
            )?))
        }
    }

    pub fn bits_per_entry(&self) -> usize {
        match self {
            Self::Spanning(s) => s.bits_per_entry(),
            Self::Aligned(a) => a.bits_per_entry(),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Spanning(s) => s.len(),
            Self::Aligned(a) => a.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn as_u64_slice(&self) -> &[u64] {
        match self {
            Self::Spanning(s) => s.as_u64_slice(),
            Self::Aligned(a) => a.as_u64_slice(),
        }
    }

    pub fn get(&self, index: usize) -> LimboResult<u32> {
        match self {
            Self::Spanning(s) => s.get(index),
            Self::Aligned(a) => a.get(index),
        }
    }

    pub fn set(&mut self, index: usize, value: u32) -> LimboResult<()> {
        match self {
            Self::Spanning(s) => s.set(index, value),
            Self::Aligned(a) => a.set(index, value),
        }
    }

    pub fn resized(&self, new_bits: usize) -> LimboResult<Self> {
        match self {
            Self::Spanning(s) => Ok(Self::Spanning(s.resized(new_bits)?)),
            Self::Aligned(a) => Ok(Self::Aligned(a.resized(new_bits)?)),
        }
    }

    /// Writes the backing 64-bit words to `buf`, adding a `VarInt` length prefix prior to `1.21.5`.
    pub fn write_wire(&self, buf: &mut Vec<u8>, version: WorldVersion) {
        let data = self.as_u64_slice();
        if !version.omits_long_array_length_prefix() {
            mc_protocol::write_varint(buf, data.len() as i32);
        }
        for word in data {
            buf.extend_from_slice(&word.to_be_bytes());
        }
    }
}

fn validate_bit_params(bits_per_entry: usize, len: usize) -> LimboResult<()> {
    if !(1..=32).contains(&bits_per_entry) {
        return Err(LimboError::Storage(format!(
            "bits_per_entry must be in 1..=32, got {bits_per_entry}"
        )));
    }
    if len == 0 {
        return Err(LimboError::Storage(
            "bit storage entry count must be greater than zero".to_string(),
        ));
    }
    Ok(())
}

const fn mask_for_bits(bits: usize) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}
