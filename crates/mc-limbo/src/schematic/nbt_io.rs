use std::io::Read;

use flate2::read::{GzDecoder, ZlibDecoder};
use mc_protocol::nbt::{
    NbtTag, TAG_BYTE, TAG_BYTE_ARRAY, TAG_COMPOUND, TAG_DOUBLE, TAG_END, TAG_FLOAT, TAG_INT,
    TAG_INT_ARRAY, TAG_LIST, TAG_LONG, TAG_LONG_ARRAY, TAG_SHORT, TAG_STRING,
};

use crate::error::{LimboError, LimboResult};

/// Maximum accepted compressed input size (`16 MiB`).
pub const MAX_COMPRESSED_BYTES: usize = 16 * 1024 * 1024;
/// Maximum accepted uncompressed NBT size (`32 MiB`) to guard against gzip bombs.
pub const MAX_UNCOMPRESSED_BYTES: usize = 32 * 1024 * 1024;
/// Maximum NBT container nesting depth.
pub const MAX_NBT_DEPTH: usize = 64;
/// Maximum elements inside a single NBT list or array.
pub const MAX_NBT_ELEMENTS: usize = 16 * 1024 * 1024;

/// Safely decompresses gzip/zlib NBT payloads or validates raw uncompressed NBT bytes
/// against `MAX_COMPRESSED_BYTES` and `MAX_UNCOMPRESSED_BYTES`.
pub fn decompress_nbt_bounded(raw: &[u8]) -> LimboResult<Vec<u8>> {
    if raw.len() > MAX_COMPRESSED_BYTES {
        return Err(LimboError::LimitExceeded(format!(
            "compressed schematic size {} exceeds cap {MAX_COMPRESSED_BYTES}",
            raw.len()
        )));
    }
    if raw.len() >= 2 && raw[0] == 0x1F && raw[1] == 0x8B {
        read_bounded(GzDecoder::new(raw))
    } else if raw.len() >= 2 && raw[0] == 0x78 && matches!(raw[1], 0x01 | 0x5E | 0x9C | 0xDA) {
        read_bounded(ZlibDecoder::new(raw))
    } else if raw.first() == Some(&TAG_COMPOUND) {
        if raw.len() > MAX_UNCOMPRESSED_BYTES {
            return Err(LimboError::LimitExceeded(format!(
                "uncompressed NBT size {} exceeds cap {MAX_UNCOMPRESSED_BYTES}",
                raw.len()
            )));
        }
        Ok(raw.to_vec())
    } else {
        Err(LimboError::InvalidSchematic(
            "input is neither gzip/zlib compressed nor a valid NBT root compound".to_string(),
        ))
    }
}

fn read_bounded<R: Read>(mut decoder: R) -> LimboResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let read = decoder.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        let next_len = out.len().saturating_add(read);
        if next_len > MAX_UNCOMPRESSED_BYTES {
            return Err(LimboError::LimitExceeded(format!(
                "decompressed schematic exceeded {MAX_UNCOMPRESSED_BYTES} byte limit"
            )));
        }
        out.extend_from_slice(&chunk[..read]);
    }
    Ok(out)
}

/// Decodes a full named root `TAG_Compound` from uncompressed NBT bytes.
pub fn decode_named_nbt_compound(bytes: &[u8]) -> LimboResult<(String, Vec<(String, NbtTag)>)> {
    let mut cursor = bytes;
    let tag_id = read_u8(&mut cursor)?;
    if tag_id != TAG_COMPOUND {
        return Err(LimboError::InvalidSchematic(format!(
            "expected root TAG_Compound (10), got {tag_id}"
        )));
    }
    let root_name = read_nbt_string(&mut cursor)?;
    let entries = read_compound_entries(&mut cursor, 0)?;
    Ok((root_name, entries))
}

fn read_compound_entries(cursor: &mut &[u8], depth: usize) -> LimboResult<Vec<(String, NbtTag)>> {
    if depth > MAX_NBT_DEPTH {
        return Err(LimboError::LimitExceeded(
            "NBT compound nesting exceeds maximum depth".to_string(),
        ));
    }
    let mut entries = Vec::new();
    loop {
        let tag_id = read_u8(cursor)?;
        if tag_id == TAG_END {
            break;
        }
        let key = read_nbt_string(cursor)?;
        let val = read_payload(cursor, tag_id, depth + 1)?;
        entries.push((key, val));
    }
    Ok(entries)
}

fn read_payload(cursor: &mut &[u8], tag_id: u8, depth: usize) -> LimboResult<NbtTag> {
    if depth > MAX_NBT_DEPTH {
        return Err(LimboError::LimitExceeded(
            "NBT nesting exceeds maximum depth".to_string(),
        ));
    }
    match tag_id {
        TAG_BYTE => Ok(NbtTag::Byte(read_u8(cursor)? as i8)),
        TAG_SHORT => Ok(NbtTag::Short(i16::from_be_bytes(read_exact_array::<2>(
            cursor,
        )?))),
        TAG_INT => Ok(NbtTag::Int(i32::from_be_bytes(read_exact_array::<4>(
            cursor,
        )?))),
        TAG_LONG => Ok(NbtTag::Long(i64::from_be_bytes(read_exact_array::<8>(
            cursor,
        )?))),
        TAG_FLOAT => Ok(NbtTag::Float(f32::from_be_bytes(read_exact_array::<4>(
            cursor,
        )?))),
        TAG_DOUBLE => Ok(NbtTag::Double(f64::from_be_bytes(read_exact_array::<8>(
            cursor,
        )?))),
        TAG_BYTE_ARRAY => {
            let len = read_nonneg_len(cursor, 1)?;
            let slice = read_slice(cursor, len)?;
            Ok(NbtTag::ByteArray(slice.to_vec()))
        }
        TAG_STRING => Ok(NbtTag::String(read_nbt_string(cursor)?)),
        TAG_LIST => {
            let elem_type = read_u8(cursor)?;
            let len = read_nonneg_len(cursor, 1)?;
            let mut items = Vec::with_capacity(len.min(1024));
            for _ in 0..len {
                items.push(read_payload(cursor, elem_type, depth + 1)?);
            }
            Ok(NbtTag::List(elem_type, items))
        }
        TAG_COMPOUND => Ok(NbtTag::Compound(read_compound_entries(cursor, depth + 1)?)),
        TAG_INT_ARRAY => {
            let count = read_nonneg_len(cursor, 4)?;
            let byte_len = count * 4;
            let slice = read_slice(cursor, byte_len)?;
            let mut vals = Vec::with_capacity(count.min(4096));
            for chunk in slice.as_chunks::<4>().0 {
                vals.push(i32::from_be_bytes(*chunk));
            }
            Ok(NbtTag::IntArray(vals))
        }
        TAG_LONG_ARRAY => {
            let count = read_nonneg_len(cursor, 8)?;
            let byte_len = count * 8;
            let slice = read_slice(cursor, byte_len)?;
            let mut vals = Vec::with_capacity(count.min(4096));
            for chunk in slice.as_chunks::<8>().0 {
                vals.push(i64::from_be_bytes(*chunk));
            }
            Ok(NbtTag::LongArray(vals))
        }
        other => Err(LimboError::InvalidSchematic(format!(
            "unknown NBT tag type {other}"
        ))),
    }
}

fn read_nonneg_len(cursor: &mut &[u8], elem_bytes: usize) -> LimboResult<usize> {
    let raw = i32::from_be_bytes(read_exact_array::<4>(cursor)?);
    if raw < 0 {
        return Err(LimboError::InvalidSchematic(format!(
            "negative NBT array/list length {raw}"
        )));
    }
    let count = raw as usize;
    if count > MAX_NBT_ELEMENTS {
        return Err(LimboError::LimitExceeded(format!(
            "NBT array/list length {count} exceeds cap {MAX_NBT_ELEMENTS}"
        )));
    }
    let required = count
        .checked_mul(elem_bytes)
        .ok_or_else(|| LimboError::LimitExceeded("NBT array byte size overflow".to_string()))?;
    if cursor.len() < required {
        return Err(LimboError::InvalidSchematic(
            "unexpected EOF while reading NBT array/list".to_string(),
        ));
    }
    Ok(count)
}

fn read_nbt_string(cursor: &mut &[u8]) -> LimboResult<String> {
    let len = u16::from_be_bytes(read_exact_array::<2>(cursor)?) as usize;
    let slice = read_slice(cursor, len)?;
    Ok(String::from_utf8_lossy(slice).into_owned())
}

fn read_u8(cursor: &mut &[u8]) -> LimboResult<u8> {
    let (&b, rest) = cursor
        .split_first()
        .ok_or_else(|| LimboError::InvalidSchematic("unexpected EOF in NBT stream".to_string()))?;
    *cursor = rest;
    Ok(b)
}

fn read_slice<'a>(cursor: &mut &'a [u8], len: usize) -> LimboResult<&'a [u8]> {
    if cursor.len() < len {
        return Err(LimboError::InvalidSchematic(
            "unexpected EOF while slicing NBT bytes".to_string(),
        ));
    }
    let (head, rest) = cursor.split_at(len);
    *cursor = rest;
    Ok(head)
}

fn read_exact_array<const N: usize>(cursor: &mut &[u8]) -> LimboResult<[u8; N]> {
    let slice = read_slice(cursor, N)?;
    slice
        .try_into()
        .map_err(|_| LimboError::InvalidSchematic("exact NBT byte array mismatch".to_string()))
}

/// Finds a named field inside a compound entry slice.
pub fn find_field<'a>(entries: &'a [(String, NbtTag)], key: &str) -> Option<&'a NbtTag> {
    entries
        .iter()
        .find_map(|(k, v)| if k == key { Some(v) } else { None })
}

pub fn get_i16(entries: &[(String, NbtTag)], key: &str) -> Option<i16> {
    match find_field(entries, key)? {
        NbtTag::Short(v) => Some(*v),
        NbtTag::Int(v) => i16::try_from(*v).ok(),
        NbtTag::Byte(v) => Some(i16::from(*v)),
        _ => None,
    }
}

pub fn get_i32(entries: &[(String, NbtTag)], key: &str) -> Option<i32> {
    match find_field(entries, key)? {
        NbtTag::Int(v) => Some(*v),
        NbtTag::Short(v) => Some(i32::from(*v)),
        NbtTag::Byte(v) => Some(i32::from(*v)),
        _ => None,
    }
}

pub fn get_str<'a>(entries: &'a [(String, NbtTag)], key: &str) -> Option<&'a str> {
    match find_field(entries, key)? {
        NbtTag::String(s) => Some(s.as_str()),
        _ => None,
    }
}

pub fn get_byte_array<'a>(entries: &'a [(String, NbtTag)], key: &str) -> Option<&'a [u8]> {
    match find_field(entries, key)? {
        NbtTag::ByteArray(b) => Some(b.as_slice()),
        _ => None,
    }
}

pub fn get_int_array<'a>(entries: &'a [(String, NbtTag)], key: &str) -> Option<&'a [i32]> {
    match find_field(entries, key)? {
        NbtTag::IntArray(a) => Some(a.as_slice()),
        _ => None,
    }
}

pub fn get_compound<'a>(
    entries: &'a [(String, NbtTag)],
    key: &str,
) -> Option<&'a [(String, NbtTag)]> {
    match find_field(entries, key)? {
        NbtTag::Compound(c) => Some(c.as_slice()),
        _ => None,
    }
}

pub fn get_list<'a>(entries: &'a [(String, NbtTag)], key: &str) -> Option<&'a [NbtTag]> {
    match find_field(entries, key)? {
        NbtTag::List(_, items) => Some(items.as_slice()),
        _ => None,
    }
}
