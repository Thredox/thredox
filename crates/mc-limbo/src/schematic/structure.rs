use mc_protocol::nbt::NbtTag;

use crate::error::{LimboError, LimboResult};
use crate::mapping::VirtualBlock;
use crate::schematic::nbt_io::{get_compound, get_i32, get_list, get_str};
use crate::schematic::{validate_volume, LoadedSchematic, WorldFileFormat};
use crate::types::BlockPos;
use crate::world::VirtualBlockEntity;

/// Parses a Vanilla `.nbt` Structure file (`size`, `palette`, `blocks`).
pub fn parse_structure_nbt(root: &[(String, NbtTag)]) -> LimboResult<LoadedSchematic> {
    let size_list = get_list(root, "size").ok_or(LimboError::MissingField("size"))?;
    if size_list.len() < 3 {
        return Err(LimboError::InvalidSchematic(
            "structure `size` list must contain 3 integers".to_string(),
        ));
    }
    let sx = tag_as_i32(&size_list[0])?;
    let sy = tag_as_i32(&size_list[1])?;
    let sz = tag_as_i32(&size_list[2])?;
    if sx <= 0 || sy <= 0 || sz <= 0 {
        return Err(LimboError::InvalidSchematic(format!(
            "structure size ({sx}, {sy}, {sz}) must be positive"
        )));
    }
    let width = sx as u32;
    let height = sy as u32;
    let length = sz as u32;
    let volume = validate_volume(width, height, length)?;

    let palette_list = get_list(root, "palette").ok_or(LimboError::MissingField("palette"))?;
    if palette_list.is_empty() {
        return Err(LimboError::InvalidSchematic(
            "structure palette cannot be empty".to_string(),
        ));
    }

    let mut palette = Vec::with_capacity(palette_list.len() + 1);
    let mut palette_names = Vec::with_capacity(palette_list.len() + 1);
    for item in palette_list {
        let NbtTag::Compound(fields) = item else {
            return Err(LimboError::InvalidSchematic(
                "structure palette entry must be a TAG_Compound".to_string(),
            ));
        };
        let (name_key, props_key) = if get_str(fields, "id").is_some() {
            ("id", "properties")
        } else {
            ("Name", "Properties")
        };
        let raw_name = get_str(fields, name_key).ok_or(LimboError::MissingField("Name"))?;
        let spec = format_blockstate_spec(raw_name, get_compound(fields, props_key));
        palette.push(VirtualBlock::from_blockstate_str(&spec));
        palette_names.push(raw_name.to_string());
    }

    let air_palette_idx = palette.len() as u32;
    palette.push(VirtualBlock::AIR);

    let mut indices = vec![air_palette_idx; volume];
    let mut block_entities = Vec::new();
    let blocks_list = get_list(root, "blocks").ok_or(LimboError::MissingField("blocks"))?;

    for entry in blocks_list {
        let NbtTag::Compound(fields) = entry else {
            return Err(LimboError::InvalidSchematic(
                "structure blocks entry must be a TAG_Compound".to_string(),
            ));
        };
        let pos_list = get_list(fields, "pos").ok_or(LimboError::MissingField("pos"))?;
        if pos_list.len() < 3 {
            return Err(LimboError::InvalidSchematic(
                "structure block `pos` list must contain 3 integers".to_string(),
            ));
        }
        let x = tag_as_i32(&pos_list[0])?;
        let y = tag_as_i32(&pos_list[1])?;
        let z = tag_as_i32(&pos_list[2])?;
        if x < 0 || y < 0 || z < 0 || x >= sx || y >= sy || z >= sz {
            return Err(LimboError::InvalidSchematic(format!(
                "structure block pos ({x}, {y}, {z}) exceeds bounds ({sx}, {sy}, {sz})"
            )));
        }
        let state_idx = get_i32(fields, "state").ok_or(LimboError::MissingField("state"))?;
        if state_idx < 0 || (state_idx as usize) >= palette_names.len() {
            return Err(LimboError::InvalidSchematic(format!(
                "structure block state {state_idx} out of palette bounds ({})",
                palette_names.len()
            )));
        }

        let flat_idx = ((y as usize * length as usize) + z as usize) * width as usize + x as usize;
        indices[flat_idx] = state_idx as u32;

        if let Some(nbt_entries) = get_compound(fields, "nbt") {
            if !nbt_entries.is_empty() {
                let be_id = get_str(nbt_entries, "id")
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| palette_names[state_idx as usize].clone());
                let payload = nbt_entries
                    .iter()
                    .filter(|(k, _)| k != "id")
                    .cloned()
                    .collect();
                block_entities.push(VirtualBlockEntity::new(x, y, z, be_id, payload));
            }
        }
    }

    Ok(LoadedSchematic {
        format: WorldFileFormat::VanillaStructure,
        width,
        height,
        length,
        offset: BlockPos::default(),
        palette,
        indices,
        block_entities,
    })
}

fn tag_as_i32(tag: &NbtTag) -> LimboResult<i32> {
    match tag {
        NbtTag::Int(v) => Ok(*v),
        NbtTag::Short(v) => Ok(i32::from(*v)),
        NbtTag::Byte(v) => Ok(i32::from(*v)),
        _ => Err(LimboError::InvalidSchematic(
            "expected integer tag in structure coordinates/size".to_string(),
        )),
    }
}

fn format_blockstate_spec(name: &str, props: Option<&[(String, NbtTag)]>) -> String {
    let Some(fields) = props else {
        return name.to_string();
    };
    if fields.is_empty() {
        return name.to_string();
    }
    let mut parts = Vec::with_capacity(fields.len());
    for (k, v) in fields {
        if let NbtTag::String(s) = v {
            parts.push(format!("{k}={s}"));
        }
    }
    format!("{name}[{}]", parts.join(","))
}
