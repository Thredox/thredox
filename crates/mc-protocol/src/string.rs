use crate::error::ProtocolError;
use crate::varint::{read_varint, write_varint};
use bytes::{Buf, BufMut};

fn read_length_prefixed_bytes<B: Buf>(
    buf: &mut B,
    max_bytes: usize,
    reported_max: usize,
) -> Result<Vec<u8>, ProtocolError> {
    let byte_len = read_varint(buf)?;
    if byte_len < 0 {
        return Err(ProtocolError::StringTooLong {
            max: reported_max,
            actual: usize::MAX,
        });
    }
    let byte_len = byte_len as usize;

    if byte_len > max_bytes {
        return Err(ProtocolError::StringTooLong {
            max: reported_max,
            actual: byte_len,
        });
    }

    if buf.remaining() < byte_len {
        return Err(ProtocolError::Incomplete);
    }

    let mut bytes = vec![0u8; byte_len];
    buf.copy_to_slice(&mut bytes);
    Ok(bytes)
}

/// Reads a VarInt-length-prefixed raw byte array up to `max_len` bytes.
pub fn read_byte_array<B: Buf>(buf: &mut B, max_len: usize) -> Result<Vec<u8>, ProtocolError> {
    read_length_prefixed_bytes(buf, max_len, max_len)
}

/// Reads a UTF-8 string prefixed with its VarInt byte length.
/// Enforces a maximum character count.
pub fn read_string<B: Buf>(buf: &mut B, max_chars: usize) -> Result<String, ProtocolError> {
    // A UTF-8 character is at most 4 bytes, so byte_len cannot exceed max_chars * 4
    let bytes = read_length_prefixed_bytes(buf, max_chars.saturating_mul(4), max_chars)?;
    let s = std::str::from_utf8(&bytes)?.to_string();
    let char_count = s.chars().count();
    if char_count > max_chars {
        return Err(ProtocolError::StringTooLong {
            max: max_chars,
            actual: char_count,
        });
    }

    Ok(s)
}

/// Writes a UTF-8 string prefixed with its VarInt byte length.
pub fn write_string<B: BufMut>(buf: &mut B, val: &str) -> usize {
    let bytes = val.as_bytes();
    let varint_bytes = write_varint(buf, bytes.len() as i32);
    buf.put_slice(bytes);
    varint_bytes + bytes.len()
}

/// Reads a Java `DataInput.readUTF` string (`u16` big-endian byte length prefix + UTF-8 bytes).
pub fn read_java_utf<B: Buf>(buf: &mut B) -> Result<String, ProtocolError> {
    if buf.remaining() < 2 {
        return Err(ProtocolError::Incomplete);
    }
    let byte_len = usize::from(buf.get_u16());
    if buf.remaining() < byte_len {
        return Err(ProtocolError::Incomplete);
    }
    let mut bytes = vec![0u8; byte_len];
    buf.copy_to_slice(&mut bytes);
    Ok(std::str::from_utf8(&bytes)?.to_string())
}

/// Writes a Java `DataOutput.writeUTF` string (`u16` big-endian byte length prefix + UTF-8 bytes).
pub fn write_java_utf<B: BufMut>(buf: &mut B, val: &str) -> Result<usize, ProtocolError> {
    let bytes = val.as_bytes();
    if bytes.len() > usize::from(u16::MAX) {
        return Err(ProtocolError::StringTooLong {
            max: usize::from(u16::MAX),
            actual: bytes.len(),
        });
    }
    buf.put_u16(bytes.len() as u16);
    buf.put_slice(bytes);
    Ok(2 + bytes.len())
}
