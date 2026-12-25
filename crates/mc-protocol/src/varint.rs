use crate::error::ProtocolError;
use bytes::{Buf, BufMut};

/// Peeks a VarInt from a slice without modifying it.
/// Returns (value, bytes_consumed) on success.
pub fn peek_varint(slice: &[u8]) -> Result<(i32, usize), ProtocolError> {
    let mut result: i32 = 0;
    let mut shift: u32 = 0;

    for (i, &byte) in slice.iter().enumerate() {
        if i >= 5 {
            return Err(ProtocolError::VarIntTooBig);
        }
        result |= ((byte & 0x7F) as i32) << shift;
        if (byte & 0x80) == 0 {
            return Ok((result, i + 1));
        }
        shift += 7;
    }

    if slice.len() >= 5 {
        Err(ProtocolError::VarIntTooBig)
    } else {
        Err(ProtocolError::Incomplete)
    }
}

/// Reads a VarInt from a buffer, advancing the cursor.
pub fn read_varint<B: Buf>(buf: &mut B) -> Result<i32, ProtocolError> {
    if let Ok((val, len)) = peek_varint(buf.chunk()) {
        buf.advance(len);
        return Ok(val);
    }

    let mut result: i32 = 0;
    let mut shift: u32 = 0;

    for i in 0..5 {
        if !buf.has_remaining() {
            return Err(ProtocolError::Incomplete);
        }
        let byte = buf.get_u8();
        result |= ((byte & 0x7F) as i32) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
        if i == 4 {
            return Err(ProtocolError::VarIntTooBig);
        }
    }

    Err(ProtocolError::VarIntTooBig)
}

/// Writes a VarInt to a buffer. Returns the number of bytes written.
pub fn write_varint<B: BufMut>(buf: &mut B, val: i32) -> usize {
    let mut u = val as u32;
    let mut written = 0;
    loop {
        let mut byte = (u & 0x7F) as u8;
        u >>= 7;
        if u != 0 {
            byte |= 0x80;
        }
        buf.put_u8(byte);
        written += 1;
        if u == 0 {
            break written;
        }
    }
}

/// Calculates the size in bytes of a VarInt when encoded.
#[inline]
pub fn varint_size(val: i32) -> usize {
    let mut u = val as u32;
    let mut size = 0;
    loop {
        size += 1;
        u >>= 7;
        if u == 0 {
            break size;
        }
    }
}

/// Peeks a VarLong from a slice without modifying it.
/// Returns (value, bytes_consumed) on success.
pub fn peek_varlong(slice: &[u8]) -> Result<(i64, usize), ProtocolError> {
    let mut result: i64 = 0;
    let mut shift: u32 = 0;

    for (i, &byte) in slice.iter().enumerate() {
        if i >= 10 {
            return Err(ProtocolError::VarLongTooBig);
        }
        result |= ((byte & 0x7F) as i64) << shift;
        if (byte & 0x80) == 0 {
            return Ok((result, i + 1));
        }
        shift += 7;
    }

    if slice.len() >= 10 {
        Err(ProtocolError::VarLongTooBig)
    } else {
        Err(ProtocolError::Incomplete)
    }
}

/// Reads a VarLong from a buffer, advancing the cursor.
pub fn read_varlong<B: Buf>(buf: &mut B) -> Result<i64, ProtocolError> {
    if let Ok((val, len)) = peek_varlong(buf.chunk()) {
        buf.advance(len);
        return Ok(val);
    }

    let mut result: i64 = 0;
    let mut shift: u32 = 0;

    for i in 0..10 {
        if !buf.has_remaining() {
            return Err(ProtocolError::Incomplete);
        }
        let byte = buf.get_u8();
        result |= ((byte & 0x7F) as i64) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
        if i == 9 {
            return Err(ProtocolError::VarLongTooBig);
        }
    }

    Err(ProtocolError::VarLongTooBig)
}

/// Writes a VarLong to a buffer. Returns the number of bytes written.
pub fn write_varlong<B: BufMut>(buf: &mut B, val: i64) -> usize {
    let mut u = val as u64;
    let mut written = 0;
    loop {
        let mut byte = (u & 0x7F) as u8;
        u >>= 7;
        if u != 0 {
            byte |= 0x80;
        }
        buf.put_u8(byte);
        written += 1;
        if u == 0 {
            break written;
        }
    }
}

/// Calculates the size in bytes of a VarLong when encoded.
#[inline]
pub fn varlong_size(val: i64) -> usize {
    let mut u = val as u64;
    let mut size = 0;
    loop {
        size += 1;
        u >>= 7;
        if u == 0 {
            break size;
        }
    }
}
