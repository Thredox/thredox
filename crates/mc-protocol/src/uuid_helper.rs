use crate::error::ProtocolError;
use bytes::{Buf, BufMut};
use md5::{Digest, Md5};
use uuid::Uuid;

/// Reads a 128-bit UUID (16 bytes, big-endian) from the buffer.
pub fn read_uuid<B: Buf>(buf: &mut B) -> Result<Uuid, ProtocolError> {
    if buf.remaining() < 16 {
        return Err(ProtocolError::Incomplete);
    }
    let u = buf.get_u128();
    Ok(Uuid::from_u128(u))
}

/// Writes a 128-bit UUID (16 bytes, big-endian) to the buffer.
pub fn write_uuid<B: BufMut>(buf: &mut B, val: Uuid) {
    buf.put_u128(val.as_u128());
}

/// Generates an offline-mode UUID from a player's username.
/// Conforms to Java's `UUID.nameUUIDFromBytes(("OfflinePlayer:" + username).getBytes(UTF_8))`.
pub fn offline_player_uuid(username: &str) -> Uuid {
    let payload = format!("OfflinePlayer:{username}");
    let mut hasher = Md5::new();
    hasher.update(payload.as_bytes());
    let mut hash = hasher.finalize();

    // Version 3 (bits 4-7 of byte 6 set to 0011)
    hash[6] = (hash[6] & 0x0f) | 0x30;
    // IETF variant (bits 6-7 of byte 8 set to 10)
    hash[8] = (hash[8] & 0x3f) | 0x80;

    Uuid::from_bytes(hash.into())
}
