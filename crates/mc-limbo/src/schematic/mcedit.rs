use mc_protocol::nbt::NbtTag;

use crate::error::{LimboError, LimboResult};
use crate::mapping::VirtualBlock;
use crate::schematic::nbt_io::{get_byte_array, get_i16, get_i32, get_list, get_str};
use crate::schematic::{validate_volume, LoadedSchematic, WorldFileFormat};
use crate::types::BlockPos;
use crate::world::VirtualBlockEntity;

/// Parses a legacy MCEdit `.schematic` NBT compound (`Blocks`, optional `AddBlocks`, `Data`, `TileEntities`).
pub fn parse_mcedit_schematic(root: &[(String, NbtTag)]) -> LimboResult<LoadedSchematic> {
    let w = get_i16(root, "Width").ok_or(LimboError::MissingField("Width"))?;
    let h = get_i16(root, "Height").ok_or(LimboError::MissingField("Height"))?;
    let l = get_i16(root, "Length").ok_or(LimboError::MissingField("Length"))?;
    if w <= 0 || h <= 0 || l <= 0 {
        return Err(LimboError::InvalidSchematic(format!(
            "MCEdit schematic dimensions ({w}, {h}, {l}) must be positive"
        )));
    }
    let width = w as u32;
    let height = h as u32;
    let length = l as u32;
    let volume = validate_volume(width, height, length)?;

    let blocks = get_byte_array(root, "Blocks").ok_or(LimboError::MissingField("Blocks"))?;
    if blocks.len() < volume {
        return Err(LimboError::InvalidSchematic(format!(
            "MCEdit Blocks array len {} smaller than volume {volume}",
            blocks.len()
        )));
    }
    let add_blocks = get_byte_array(root, "AddBlocks").unwrap_or(&[]);
    let data = get_byte_array(root, "Data").unwrap_or(&[]);

    // Deduplicate seen (block_id << 4 | meta) into a compact palette.
    let mut palette: Vec<VirtualBlock> = Vec::new();
    let mut lookup: std::collections::HashMap<u16, u32> = std::collections::HashMap::new();
    let mut indices = Vec::with_capacity(volume);

    for (i, &low_byte) in blocks.iter().enumerate().take(volume) {
        let low = u16::from(low_byte);
        let extra = match add_blocks.get(i >> 1) {
            Some(&byte) if (i & 1) == 0 => u16::from(byte & 0x0F) << 8,
            Some(&byte) => u16::from(byte & 0xF0) << 4,
            None => 0,
        };
        let block_id = low | extra;
        let meta = data.get(i).copied().unwrap_or(0) & 0x0F;
        let combined = (block_id << 4) | u16::from(meta);
        let p_idx = match lookup.get(&combined) {
            Some(&idx) => idx,
            None => {
                let idx = palette.len() as u32;
                palette.push(VirtualBlock::from_legacy_state(block_id, meta));
                lookup.insert(combined, idx);
                idx
            }
        };
        indices.push(p_idx);
    }

    let ox = get_i32(root, "WEOffsetX").unwrap_or(0);
    let oy = get_i32(root, "WEOffsetY").unwrap_or(0);
    let oz = get_i32(root, "WEOffsetZ").unwrap_or(0);

    let mut block_entities = Vec::new();
    if let Some(tiles) = get_list(root, "TileEntities") {
        for item in tiles {
            let NbtTag::Compound(fields) = item else {
                continue;
            };
            let Some(x) = get_i32(fields, "x") else {
                continue;
            };
            let Some(y) = get_i32(fields, "y") else {
                continue;
            };
            let Some(z) = get_i32(fields, "z") else {
                continue;
            };
            let raw_id = get_str(fields, "id").unwrap_or("minecraft:sign");
            let modern_id = normalize_legacy_tile_id(raw_id);
            let payload = fields
                .iter()
                .filter(|(k, _)| !matches!(k.as_str(), "id" | "x" | "y" | "z"))
                .cloned()
                .collect();
            block_entities.push(VirtualBlockEntity::new(x, y, z, modern_id, payload));
        }
    }

    Ok(LoadedSchematic {
        format: WorldFileFormat::McEditSchematic,
        width,
        height,
        length,
        offset: BlockPos::new(ox, oy, oz),
        palette,
        indices,
        block_entities,
    })
}

fn normalize_legacy_tile_id(raw: &str) -> String {
    match raw {
        "Sign" => "minecraft:sign".to_string(),
        "Chest" => "minecraft:chest".to_string(),
        "Skull" => "minecraft:skull".to_string(),
        "Furnace" => "minecraft:furnace".to_string(),
        "Banner" => "minecraft:banner".to_string(),
        "MobSpawner" => "minecraft:mob_spawner".to_string(),
        "Hopper" => "minecraft:hopper".to_string(),
        "Beacon" => "minecraft:beacon".to_string(),
        other if other.starts_with("minecraft:") => other.to_string(),
        other => format!("minecraft:{}", other.to_ascii_lowercase()),
    }
}
