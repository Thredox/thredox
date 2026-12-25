use mc_protocol::nbt::NbtTag;
use mc_protocol::read_varint;

use crate::error::{LimboError, LimboResult};
use crate::mapping::VirtualBlock;
use crate::schematic::nbt_io::{
    find_field, get_byte_array, get_compound, get_i16, get_i32, get_int_array, get_list, get_str,
};
use crate::schematic::{validate_volume, LoadedSchematic, WorldFileFormat};
use crate::types::BlockPos;
use crate::world::VirtualBlockEntity;

/// Parses a Sponge Schematic v2 (root `BlockData` + `Palette`) or v3 (`Schematic` + `Blocks` sub-compound).
pub fn parse_sponge_schem(root: &[(String, NbtTag)]) -> LimboResult<LoadedSchematic> {
    if find_field(root, "Width").is_some() && find_field(root, "BlockData").is_some() {
        parse_v2(root)
    } else if let Some(schematic) = get_compound(root, "Schematic") {
        if find_field(schematic, "Blocks").is_some() {
            parse_v3(schematic)
        } else {
            parse_v2(schematic)
        }
    } else {
        Err(LimboError::InvalidSchematic(
            "expected Sponge Schematic v2 (Width/BlockData) or v3 (Schematic/Blocks)".to_string(),
        ))
    }
}

fn parse_v2(root: &[(String, NbtTag)]) -> LimboResult<LoadedSchematic> {
    let (width, height, length, volume) = read_dims(root)?;
    let palette_entries =
        get_compound(root, "Palette").ok_or(LimboError::MissingField("Palette"))?;
    let palette = decode_palette(palette_entries)?;
    let block_data =
        get_byte_array(root, "BlockData").ok_or(LimboError::MissingField("BlockData"))?;
    let indices = decode_varint_indices(block_data, volume, palette.len())?;

    let offset = parse_offset(root);
    let block_entities = match get_list(root, "BlockEntities") {
        Some(items) => parse_block_entities(items, false)?,
        None => Vec::new(),
    };

    Ok(LoadedSchematic {
        format: WorldFileFormat::SpongeSchem,
        width,
        height,
        length,
        offset,
        palette,
        indices,
        block_entities,
    })
}

fn parse_v3(schematic: &[(String, NbtTag)]) -> LimboResult<LoadedSchematic> {
    let (width, height, length, volume) = read_dims(schematic)?;
    let blocks_tag = get_compound(schematic, "Blocks").ok_or(LimboError::MissingField("Blocks"))?;
    let palette_entries =
        get_compound(blocks_tag, "Palette").ok_or(LimboError::MissingField("Blocks.Palette"))?;
    let palette = decode_palette(palette_entries)?;
    let block_data =
        get_byte_array(blocks_tag, "Data").ok_or(LimboError::MissingField("Blocks.Data"))?;
    let indices = decode_varint_indices(block_data, volume, palette.len())?;

    let offset = parse_offset(schematic);
    let block_entities = match get_list(blocks_tag, "BlockEntities") {
        Some(items) => parse_block_entities(items, true)?,
        None => Vec::new(),
    };

    Ok(LoadedSchematic {
        format: WorldFileFormat::SpongeSchem,
        width,
        height,
        length,
        offset,
        palette,
        indices,
        block_entities,
    })
}

fn read_dims(entries: &[(String, NbtTag)]) -> LimboResult<(u32, u32, u32, usize)> {
    let w = get_i16(entries, "Width").ok_or(LimboError::MissingField("Width"))?;
    let h = get_i16(entries, "Height").ok_or(LimboError::MissingField("Height"))?;
    let l = get_i16(entries, "Length").ok_or(LimboError::MissingField("Length"))?;
    if w <= 0 || h <= 0 || l <= 0 {
        return Err(LimboError::InvalidSchematic(format!(
            "schematic dimensions ({w}, {h}, {l}) must be positive"
        )));
    }
    let volume = validate_volume(w as u32, h as u32, l as u32)?;
    Ok((w as u32, h as u32, l as u32, volume))
}

fn decode_palette(entries: &[(String, NbtTag)]) -> LimboResult<Vec<VirtualBlock>> {
    if entries.is_empty() {
        return Err(LimboError::InvalidSchematic(
            "schematic Palette cannot be empty".to_string(),
        ));
    }
    let mut max_idx = 0usize;
    let mut parsed = Vec::with_capacity(entries.len());
    for (block_state, tag) in entries {
        let NbtTag::Int(idx) = tag else {
            return Err(LimboError::InvalidSchematic(format!(
                "palette entry `{block_state}` must map to TAG_Int"
            )));
        };
        if *idx < 0 {
            return Err(LimboError::InvalidSchematic(format!(
                "negative palette index {idx} for `{block_state}`"
            )));
        }
        let u_idx = *idx as usize;
        if u_idx >= entries.len().saturating_add(4096) {
            return Err(LimboError::InvalidSchematic(format!(
                "sparse palette index {u_idx} exceeds reasonable palette table bounds"
            )));
        }
        max_idx = max_idx.max(u_idx);
        parsed.push((u_idx, VirtualBlock::from_blockstate_str(block_state)));
    }

    let mut palette = vec![VirtualBlock::AIR; max_idx + 1];
    for (idx, block) in parsed {
        palette[idx] = block;
    }
    Ok(palette)
}

fn decode_varint_indices(data: &[u8], volume: usize, palette_len: usize) -> LimboResult<Vec<u32>> {
    let mut cursor = data;
    let mut indices = Vec::with_capacity(volume);
    for pos in 0..volume {
        let raw = read_varint(&mut cursor).map_err(|_| {
            LimboError::InvalidSchematic(format!(
                "truncated VarInt BlockData stream at block {pos}/{volume}"
            ))
        })?;
        if raw < 0 || (raw as usize) >= palette_len {
            return Err(LimboError::InvalidSchematic(format!(
                "block palette index {raw} out of bounds ({palette_len}) at offset {pos}"
            )));
        }
        indices.push(raw as u32);
    }
    Ok(indices)
}

fn parse_offset(entries: &[(String, NbtTag)]) -> BlockPos {
    if let Some(arr) = get_int_array(entries, "Offset") {
        if arr.len() >= 3 {
            return BlockPos::new(arr[0], arr[1], arr[2]);
        }
    }
    if let Some(meta) = get_compound(entries, "Metadata") {
        if let (Some(x), Some(y), Some(z)) = (
            get_i32(meta, "WEOffsetX"),
            get_i32(meta, "WEOffsetY"),
            get_i32(meta, "WEOffsetZ"),
        ) {
            return BlockPos::new(x, y, z);
        }
    }
    BlockPos::default()
}

fn parse_block_entities(items: &[NbtTag], v3_nested: bool) -> LimboResult<Vec<VirtualBlockEntity>> {
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let NbtTag::Compound(fields) = item else {
            return Err(LimboError::InvalidSchematic(
                "BlockEntities entry must be a TAG_Compound".to_string(),
            ));
        };
        let pos = get_int_array(fields, "Pos").ok_or(LimboError::MissingField("Pos"))?;
        if pos.len() < 3 {
            return Err(LimboError::InvalidSchematic(
                "BlockEntity Pos int array must have 3 elements".to_string(),
            ));
        }
        let id = get_str(fields, "Id")
            .or_else(|| get_str(fields, "id"))
            .unwrap_or("minecraft:sign")
            .to_string();

        let payload = if v3_nested {
            get_compound(fields, "Data").unwrap_or(&[]).to_vec()
        } else {
            fields
                .iter()
                .filter(|(k, _)| !matches!(k.as_str(), "Pos" | "Id" | "id"))
                .cloned()
                .collect()
        };
        out.push(VirtualBlockEntity::new(pos[0], pos[1], pos[2], id, payload));
    }
    Ok(out)
}
