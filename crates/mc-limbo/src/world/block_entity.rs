use mc_protocol::nbt::{encode_nbt_compound, NbtTag};
use mc_protocol::write_varint;

use crate::error::{LimboError, LimboResult};
use crate::mapping::block_entity_protocol_id_for_version;
use crate::types::WorldVersion;

/// Virtual block entity attached to a world block coordinate (e.g. sign, chest, skull, banner).
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualBlockEntity {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub modern_id: String,
    pub custom_type_id: Option<i32>,
    pub nbt: Vec<(String, NbtTag)>,
}

impl VirtualBlockEntity {
    /// Creates a block entity entry with optional NBT payload entries.
    pub fn new(
        x: i32,
        y: i32,
        z: i32,
        modern_id: impl Into<String>,
        nbt: Vec<(String, NbtTag)>,
    ) -> Self {
        Self {
            x,
            y,
            z,
            modern_id: modern_id.into(),
            custom_type_id: None,
            nbt,
        }
    }

    /// Attaches an explicit registry ID override for `1.18+` block entity serialization.
    pub fn with_type_id(mut self, type_id: i32) -> Self {
        self.custom_type_id = Some(type_id);
        self
    }

    /// Resolves the numeric block entity registry ID for `version`.
    pub fn protocol_type_id(&self, version: WorldVersion) -> LimboResult<i32> {
        if let Some(id) = self.custom_type_id {
            return Ok(id);
        }
        block_entity_protocol_id_for_version(&self.modern_id, version).ok_or_else(|| {
            LimboError::InvalidIdentifier(format!(
                "unsupported block entity identifier `{}`",
                self.modern_id
            ))
        })
    }

    /// Encodes this block entity entry for `ChunkData` (`1.9.4+`) or `ChunkDataWithLight` (`1.18+`).
    pub fn encode_chunk_entry(&self, buf: &mut Vec<u8>, version: WorldVersion) -> LimboResult<()> {
        if version.uses_chunk_with_light() {
            let packed_xz = (((self.x & 15) << 4) | (self.z & 15)) as u8;
            buf.push(packed_xz);
            buf.extend_from_slice(&(self.y as i16).to_be_bytes());
            let type_id = self
                .custom_type_id
                .or_else(|| block_entity_protocol_id_for_version(&self.modern_id, version))
                .unwrap_or(0);
            write_varint(buf, type_id);
            let is_named = !version.has_configuration_state();
            let encoded = encode_nbt_compound(&self.nbt, is_named);
            buf.extend_from_slice(&encoded);
        } else {
            let mut entries = Vec::with_capacity(self.nbt.len() + 4);
            for (k, v) in &self.nbt {
                if !matches!(k.as_str(), "id" | "x" | "y" | "z") {
                    entries.push((k.clone(), v.clone()));
                }
            }
            entries.push(("id".to_string(), NbtTag::String(self.modern_id.clone())));
            entries.push(("x".to_string(), NbtTag::Int(self.x)));
            entries.push(("y".to_string(), NbtTag::Int(self.y)));
            entries.push(("z".to_string(), NbtTag::Int(self.z)));
            let is_named = !version.has_configuration_state();
            let encoded = encode_nbt_compound(&entries, is_named);
            buf.extend_from_slice(&encoded);
        }
        Ok(())
    }
}
