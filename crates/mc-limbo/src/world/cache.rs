use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use bytes::{BufMut, Bytes, BytesMut};
use mc_protocol::{compress, varint_size, write_varint, RawPacket};

use crate::error::LimboResult;
use crate::packets::encode_chunk_data;
use crate::types::{ChunkPos, WorldVersion};
use crate::world::{ChunkSnapshot, VirtualWorld};

/// Key identifying an encoded chunk packet variant inside `PreparedChunkCache`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PreparedChunkKey {
    pub pos: ChunkPos,
    pub protocol: i32,
    pub compression_threshold: Option<i32>,
}

/// Shared encoded chunk packet plus pre-compressed wire frame (`RawPacket::Standard` zero-copy).
#[derive(Debug, Clone)]
pub struct PreparedChunk {
    pub revision: u64,
    pub packet_id: i32,
    pub payload: Bytes,
    pub wire_frame: Option<Bytes>,
    pub uncompressed_len: usize,
}

impl PreparedChunk {
    /// Converts this shared cache entry into a `RawPacket` ready for `MinecraftCodec` emission.
    pub fn to_raw_packet(&self) -> RawPacket {
        RawPacket::Standard {
            id: self.packet_id,
            payload: self.payload.clone(),
            raw_wire_frame: self.wire_frame.clone(),
            uncompressed_len: Some(self.uncompressed_len),
        }
    }
}

/// Thread-safe cache of encoded chunk packets shared across concurrent Limbo sessions.
#[derive(Debug)]
pub struct PreparedChunkCache {
    entries: Arc<RwLock<HashMap<PreparedChunkKey, Arc<PreparedChunk>>>>,
}

impl Clone for PreparedChunkCache {
    fn clone(&self) -> Self {
        Self {
            entries: Arc::clone(&self.entries),
        }
    }
}

impl Default for PreparedChunkCache {
    fn default() -> Self {
        Self::new()
    }
}

impl PreparedChunkCache {
    /// Maximum cached `(chunk, protocol, threshold)` entries retained per `VirtualWorld`.
    pub const MAX_ENTRIES: usize = 8192;

    /// Creates an empty shared chunk cache.
    pub fn new() -> Self {
        Self {
            entries: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Returns a cached entry if present and matching `expected_revision`.
    pub fn get_if_fresh(
        &self,
        key: PreparedChunkKey,
        expected_revision: u64,
    ) -> Option<Arc<PreparedChunk>> {
        let guard = self.entries.read().unwrap_or_else(|e| e.into_inner());
        guard
            .get(&key)
            .filter(|entry| entry.revision == expected_revision)
            .cloned()
    }

    /// Inserts or updates an encoded chunk packet entry, keeping total size bounded.
    pub fn insert(&self, key: PreparedChunkKey, entry: Arc<PreparedChunk>) {
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= Self::MAX_ENTRIES && !guard.contains_key(&key) {
            // Retain only half of existing entries when capacity is reached to avoid unbounded growth.
            let target = Self::MAX_ENTRIES / 2;
            let keys_to_drop: Vec<PreparedChunkKey> = guard
                .keys()
                .take(guard.len().saturating_sub(target))
                .copied()
                .collect();
            for old_key in keys_to_drop {
                guard.remove(&old_key);
            }
        }
        guard.insert(key, entry);
    }

    /// Removes all cached variants for a single chunk coordinate.
    pub fn invalidate_chunk(&self, pos: ChunkPos) {
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        guard.retain(|k, _| k.pos != pos);
    }

    /// Clears all cached entries (used after global updates such as `fill_sky_light`).
    pub fn clear(&self) {
        let mut guard = self.entries.write().unwrap_or_else(|e| e.into_inner());
        guard.clear();
    }

    /// Alias for `clear` matching explicit cache invalidation terminology.
    pub fn invalidate_all(&self) {
        self.clear();
    }

    /// Returns the number of cached chunk variants currently held.
    pub fn len(&self) -> usize {
        self.entries.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Returns true when the cache holds no entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Encodes `snapshot` and optionally builds its compressed wire frame for zero-copy sharing.
pub(crate) fn build_prepared_chunk(
    snapshot: &ChunkSnapshot,
    world: &VirtualWorld,
    revision: u64,
    version: WorldVersion,
    compression_threshold: Option<i32>,
    compression_level: u32,
) -> LimboResult<Arc<PreparedChunk>> {
    let raw = encode_chunk_data(snapshot, world, version)?;
    let packet_id = raw.id();
    let payload = raw.payload().clone();
    let id_len = varint_size(packet_id);
    let uncompressed_len = id_len + payload.len();

    let wire_frame = if let Some(threshold) = compression_threshold.filter(|&t| t >= 0) {
        if uncompressed_len >= threshold as usize {
            let mut uncompressed_buf = Vec::with_capacity(uncompressed_len);
            write_varint(&mut uncompressed_buf, packet_id);
            uncompressed_buf.extend_from_slice(&payload);
            if let Ok(compressed) = compress(&uncompressed_buf, compression_level) {
                let data_len_size = varint_size(uncompressed_len as i32);
                let packet_len = data_len_size + compressed.len();
                let mut framed =
                    BytesMut::with_capacity(varint_size(packet_len as i32) + packet_len);
                write_varint(&mut framed, packet_len as i32);
                write_varint(&mut framed, uncompressed_len as i32);
                framed.put_slice(&compressed);
                Some(framed.freeze())
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    Ok(Arc::new(PreparedChunk {
        revision,
        packet_id,
        payload,
        wire_frame,
        uncompressed_len,
    }))
}
