use mc_protocol::nbt::{
    encode_nbt_compound, json_to_anonymous_nbt, NbtTag, TAG_COMPOUND, TAG_STRING,
};
use mc_protocol::{write_string, write_varint};

use super::components::{FilterableText, PotionEffectEntry, ProfileProperty};
use crate::mapping::{block_entity_protocol_id_for_version, entity_protocol_id, ItemComponentType};
use crate::types::WorldVersion;

pub(crate) fn write_custom_model_data_full(
    buf: &mut Vec<u8>,
    p: i32,
    floats: &[f32],
    flags: &[bool],
    strings: &[String],
    colors: &[i32],
) {
    if p >= 769 {
        write_varint(buf, floats.len() as i32);
        for &f in floats {
            buf.extend_from_slice(&f.to_be_bytes());
        }
        write_varint(buf, flags.len() as i32);
        for &b in flags {
            buf.push(u8::from(b));
        }
        write_varint(buf, strings.len() as i32);
        for s in strings {
            write_string(buf, s);
        }
        write_varint(buf, colors.len() as i32);
        for &c in colors {
            buf.extend_from_slice(&c.to_be_bytes());
        }
    } else {
        write_varint(buf, floats.first().map(|&f| f as i32).unwrap_or(0));
    }
}

pub(crate) fn write_additional_hidden_ids(buf: &mut Vec<u8>, version: WorldVersion) {
    const EXTRA: &[ItemComponentType] = &[
        ItemComponentType::PotionContents,
        ItemComponentType::WrittenBookContent,
        ItemComponentType::WritableBookContent,
        ItemComponentType::BannerPatterns,
        ItemComponentType::StoredEnchantments,
    ];
    let ids: Vec<i32> = EXTRA
        .iter()
        .filter_map(|k| k.protocol_id(version))
        .collect();
    write_varint(buf, ids.len() as i32);
    for cid in ids {
        write_varint(buf, cid);
    }
}

pub(crate) fn write_potion_contents(
    buf: &mut Vec<u8>,
    p: i32,
    potion_id: Option<i32>,
    custom_color: Option<i32>,
    effects: &[PotionEffectEntry],
    custom_name: Option<&str>,
) {
    match potion_id {
        Some(pid) => {
            buf.push(1);
            write_varint(buf, pid);
        }
        None => buf.push(0),
    }
    match custom_color {
        Some(rgb) => {
            buf.push(1);
            buf.extend_from_slice(&rgb.to_be_bytes());
        }
        None => buf.push(0),
    }
    write_varint(buf, effects.len() as i32);
    for eff in effects {
        write_varint(buf, eff.effect_id);
        write_varint(buf, eff.amplifier);
        write_varint(buf, eff.duration);
        buf.push(u8::from(eff.ambient));
        buf.push(u8::from(eff.show_particles));
        buf.push(u8::from(eff.show_icon));
        buf.push(0); // No nested hidden_effect.
    }
    if p >= 768 {
        match custom_name {
            Some(name) => {
                buf.push(1);
                write_string(buf, name);
            }
            None => buf.push(0),
        }
    }
}

pub(crate) fn write_entity_data(
    buf: &mut Vec<u8>,
    version: WorldVersion,
    entries: &[(String, NbtTag)],
) {
    if version.protocol() >= 773 {
        let entity_key = entries
            .iter()
            .find_map(|(k, v)| match (k.as_str(), v) {
                ("id", NbtTag::String(s)) => Some(s.as_str()),
                _ => None,
            })
            .unwrap_or("minecraft:pig");
        let type_id = entity_protocol_id(entity_key, version).unwrap_or(0);
        write_varint(buf, type_id);
        let filtered: Vec<(String, NbtTag)> =
            entries.iter().filter(|(k, _)| k != "id").cloned().collect();
        buf.extend_from_slice(&encode_nbt_compound(&filtered, false));
    } else {
        buf.extend_from_slice(&encode_nbt_compound(entries, false));
    }
}

pub(crate) fn write_block_entity_data(
    buf: &mut Vec<u8>,
    version: WorldVersion,
    block_entity_id: &str,
    entries: &[(String, NbtTag)],
) {
    if version.protocol() >= 773 {
        let type_id = block_entity_protocol_id_for_version(block_entity_id, version).unwrap_or(0);
        write_varint(buf, type_id);
        let filtered: Vec<(String, NbtTag)> =
            entries.iter().filter(|(k, _)| k != "id").cloned().collect();
        buf.extend_from_slice(&encode_nbt_compound(&filtered, false));
    } else {
        let mut with_id = entries.to_vec();
        if !with_id.iter().any(|(k, _)| k == "id") {
            with_id.push((
                "id".to_string(),
                NbtTag::String(block_entity_id.to_string()),
            ));
        }
        buf.extend_from_slice(&encode_nbt_compound(&with_id, false));
    }
}

pub(crate) fn write_profile(
    buf: &mut Vec<u8>,
    p: i32,
    name: Option<&str>,
    uuid: Option<[u8; 16]>,
    properties: &[ProfileProperty],
) {
    if p >= 773 {
        match (name, uuid) {
            (Some(n), Some(u)) => {
                buf.push(1); // Static/complete ResolvableProfile.
                buf.extend_from_slice(&u);
                write_string(buf, n);
                write_profile_properties(buf, properties);
            }
            _ => {
                buf.push(0); // Partial ResolvableProfile.
                write_opt_string(buf, name);
                write_opt_uuid(buf, uuid);
                write_profile_properties(buf, properties);
            }
        }
        // PlayerSkin.Patch: body, cape, elytra, model_type (all absent).
        buf.extend_from_slice(&[0, 0, 0, 0]);
    } else {
        write_opt_string(buf, name);
        write_opt_uuid(buf, uuid);
        write_profile_properties(buf, properties);
    }
}

fn write_profile_properties(buf: &mut Vec<u8>, properties: &[ProfileProperty]) {
    write_varint(buf, properties.len() as i32);
    for prop in properties {
        write_string(buf, &prop.name);
        write_string(buf, &prop.value);
        write_opt_string(buf, prop.signature.as_deref());
    }
}

fn write_opt_string(buf: &mut Vec<u8>, val: Option<&str>) {
    match val {
        Some(s) => {
            buf.push(1);
            write_string(buf, s);
        }
        None => buf.push(0),
    }
}

fn write_opt_uuid(buf: &mut Vec<u8>, val: Option<[u8; 16]>) {
    match val {
        Some(u) => {
            buf.push(1);
            buf.extend_from_slice(&u);
        }
        None => buf.push(0),
    }
}

pub(crate) fn write_filterable_string(buf: &mut Vec<u8>, val: &FilterableText) {
    write_string(buf, &val.raw);
    write_opt_string(buf, val.filtered.as_deref());
}

pub(crate) fn write_chat_component(buf: &mut Vec<u8>, json: &str, version: WorldVersion) {
    if version.protocol() >= 765 {
        let val = serde_json::from_str::<serde_json::Value>(json)
            .unwrap_or_else(|_| serde_json::Value::String(json.to_string()));
        let nbt = json_to_anonymous_nbt(&val, version.protocol());
        buf.extend_from_slice(&nbt);
    } else {
        write_string(buf, json);
    }
}

pub(crate) fn legacy_profile_nbt(
    name: Option<&str>,
    uuid: Option<[u8; 16]>,
    properties: &[ProfileProperty],
    version: WorldVersion,
) -> NbtTag {
    let mut owner = Vec::new();
    if let Some(n) = name {
        owner.push(("Name".to_string(), NbtTag::String(n.to_string())));
    }
    if let Some(u) = uuid {
        if version.protocol() >= 735 {
            let ints = vec![
                i32::from_be_bytes([u[0], u[1], u[2], u[3]]),
                i32::from_be_bytes([u[4], u[5], u[6], u[7]]),
                i32::from_be_bytes([u[8], u[9], u[10], u[11]]),
                i32::from_be_bytes([u[12], u[13], u[14], u[15]]),
            ];
            owner.push(("Id".to_string(), NbtTag::IntArray(ints)));
        } else {
            owner.push(("Id".to_string(), NbtTag::String(format_uuid(&u))));
        }
    }
    if !properties.is_empty() {
        let tex_list: Vec<NbtTag> = properties
            .iter()
            .filter(|p| p.name == "textures")
            .map(|p| {
                let mut entries = vec![("Value".to_string(), NbtTag::String(p.value.clone()))];
                if let Some(sig) = &p.signature {
                    entries.push(("Signature".to_string(), NbtTag::String(sig.clone())));
                }
                NbtTag::Compound(entries)
            })
            .collect();
        if !tex_list.is_empty() {
            owner.push((
                "Properties".to_string(),
                NbtTag::Compound(vec![(
                    "textures".to_string(),
                    NbtTag::List(TAG_COMPOUND, tex_list),
                )]),
            ));
        }
    }
    NbtTag::Compound(owner)
}

fn format_uuid(u: &[u8; 16]) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        u[0], u[1], u[2], u[3], u[4], u[5], u[6], u[7],
        u[8], u[9], u[10], u[11], u[12], u[13], u[14], u[15]
    )
}

pub(crate) fn legacy_pages_nbt(pages: &[FilterableText]) -> NbtTag {
    let list = pages
        .iter()
        .map(|p| NbtTag::String(p.raw.clone()))
        .collect::<Vec<_>>();
    NbtTag::List(TAG_STRING, list)
}
