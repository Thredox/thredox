use std::collections::HashMap;
use std::io::Read;
use std::sync::OnceLock;

use flate2::read::GzDecoder;

const ITEMS_GZ: &[u8] = include_bytes!("../../../data/items_registry.bin.gz");
const ASSET_MAGIC: &[u8; 8] = b"THDXITM1";
const STRING_MASK: u8 = 0xA5;

/// Metadata descriptor for a canonical vanilla item (`1.7.2`–`26.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ItemEntry {
    pub key: &'static str,
    pub canonical_id: u16,
    pub legacy_id: i32,
    pub legacy_data: i16,
}

/// Decoded vanilla item and entity protocol tables.
pub(crate) struct ItemRegistry {
    items: Vec<ItemEntry>,
    by_item_name: HashMap<&'static str, u16>,
    legacy_cols: Vec<u16>,
    modern_cols: Vec<u16>,
    legacy_rev: Vec<(u16, u16)>,
    entities: Vec<&'static str>,
    by_entity_name: HashMap<&'static str, u16>,
    entity_cols: Vec<u16>,
    num_items: usize,
    num_entities: usize,
}

struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn read_u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn read_u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

fn leak_string_pool(raw_masked: &[u8], expected_count: usize) -> Option<Vec<&'static str>> {
    let mut unmasked = Vec::with_capacity(raw_masked.len());
    for &b in raw_masked {
        unmasked.push(b ^ STRING_MASK);
    }
    let mut ranges = Vec::with_capacity(expected_count);
    let mut cur = 0usize;
    let mut flat_text = Vec::with_capacity(unmasked.len());
    for _ in 0..expected_count {
        let len = usize::from(*unmasked.get(cur)?);
        cur += 1;
        let end = cur.checked_add(len)?;
        let bytes = unmasked.get(cur..end)?;
        let start = flat_text.len();
        flat_text.extend_from_slice(bytes);
        ranges.push((start, flat_text.len()));
        cur = end;
    }
    if cur != unmasked.len() {
        return None;
    }
    let text = String::from_utf8(flat_text).ok()?;
    let leaked: &'static str = Box::leak(text.into_boxed_str());
    let mut out = Vec::with_capacity(expected_count);
    for (s, e) in ranges {
        out.push(leaked.get(s..e)?);
    }
    Some(out)
}

impl ItemRegistry {
    fn decode() -> Option<Self> {
        let mut decoder = GzDecoder::new(ITEMS_GZ);
        let mut raw = Vec::with_capacity(160_000);
        decoder.read_to_end(&mut raw).ok()?;

        let mut reader = BinReader::new(&raw);
        if reader.take(8)? != ASSET_MAGIC {
            return None;
        }

        let num_items = usize::from(reader.read_u16()?);
        let num_leg_eras = usize::from(reader.read_u8()?);
        let num_mod_eras = usize::from(reader.read_u8()?);
        let num_entities = usize::from(reader.read_u16()?);
        let num_ent_eras = usize::from(reader.read_u8()?);
        let pool_len = usize::try_from(reader.read_u32()?).ok()?;

        let pool_masked = reader.take(pool_len)?;
        let mut strings = leak_string_pool(pool_masked, num_items + num_entities)?;
        let entity_names = strings.split_off(num_items);
        let item_names = strings;

        let leg_total = num_leg_eras.checked_mul(num_items)?;
        let mut legacy_cols = Vec::with_capacity(leg_total);
        for _ in 0..leg_total {
            legacy_cols.push(reader.read_u16()?);
        }

        let mod_total = num_mod_eras.checked_mul(num_items)?;
        let mut modern_cols = Vec::with_capacity(mod_total);
        for _ in 0..num_mod_eras {
            let mut acc = 0u16;
            for _ in 0..num_items {
                let delta = reader.read_u16()?;
                acc = acc.wrapping_add(delta);
                modern_cols.push(acc);
            }
        }

        let num_rev = usize::from(reader.read_u16()?);
        let mut legacy_rev = Vec::with_capacity(num_rev);
        for _ in 0..num_rev {
            let packed = reader.read_u16()?;
            let cid = reader.read_u16()?;
            legacy_rev.push((packed, cid));
        }

        let ent_total = num_ent_eras.checked_mul(num_entities)?;
        let mut entity_cols = Vec::with_capacity(ent_total);
        for _ in 0..ent_total {
            entity_cols.push(reader.read_u16()?);
        }

        // Legacy 1.12 column is index 5 (last legacy column) when present.
        let v12_offset = num_leg_eras.saturating_sub(1).saturating_mul(num_items);
        let mut items = Vec::with_capacity(num_items);
        let mut by_item_name = HashMap::with_capacity(num_items);
        for (idx, &key) in item_names.iter().enumerate() {
            let cid = u16::try_from(idx).ok()?;
            let bare = key.strip_prefix("minecraft:").unwrap_or(key);
            by_item_name.insert(bare, cid);
            let packed = legacy_cols.get(v12_offset + idx).copied().unwrap_or(0);
            items.push(ItemEntry {
                key,
                canonical_id: cid,
                legacy_id: i32::from(packed >> 4),
                legacy_data: (packed & 0x0F) as i16,
            });
        }

        let mut by_entity_name = HashMap::with_capacity(num_entities);
        for (idx, &key) in entity_names.iter().enumerate() {
            let bare = key.strip_prefix("minecraft:").unwrap_or(key);
            by_entity_name.insert(bare, u16::try_from(idx).ok()?);
        }

        Some(Self {
            items,
            by_item_name,
            legacy_cols,
            modern_cols,
            legacy_rev,
            entities: entity_names,
            by_entity_name,
            entity_cols,
            num_items,
            num_entities,
        })
    }

    fn fallback_minimal() -> Self {
        let mut by_item_name = HashMap::new();
        by_item_name.insert("air", 0);
        Self {
            items: vec![ItemEntry {
                key: "minecraft:air",
                canonical_id: 0,
                legacy_id: 0,
                legacy_data: 0,
            }],
            by_item_name,
            legacy_cols: Vec::new(),
            modern_cols: Vec::new(),
            legacy_rev: Vec::new(),
            entities: Vec::new(),
            by_entity_name: HashMap::new(),
            entity_cols: Vec::new(),
            num_items: 1,
            num_entities: 0,
        }
    }

    pub fn items(&self) -> &[ItemEntry] {
        &self.items
    }

    pub fn entry(&self, canonical_id: u16) -> Option<&ItemEntry> {
        self.items.get(usize::from(canonical_id))
    }

    pub fn find_canonical_by_name(&self, bare: &str) -> Option<u16> {
        self.by_item_name.get(bare).copied()
    }

    pub fn find_canonical_by_legacy(&self, id: i32, data: i16) -> Option<u16> {
        if id <= 0 || id >= 4096 || !(0..16).contains(&data) {
            return (id == 0).then_some(0);
        }
        let packed = ((id as u16) << 4) | (data as u16 & 0x0F);
        match self.legacy_rev.binary_search_by_key(&packed, |&(p, _)| p) {
            Ok(pos) => Some(self.legacy_rev[pos].1),
            Err(_) => {
                // Retry meta=0 if caller passed damage/durability or wildcard sub-value.
                if data != 0 {
                    let base = (id as u16) << 4;
                    if let Ok(pos) = self.legacy_rev.binary_search_by_key(&base, |&(p, _)| p) {
                        return Some(self.legacy_rev[pos].1);
                    }
                }
                None
            }
        }
    }

    pub fn legacy_packed(&self, era: usize, canonical_id: u16) -> u16 {
        let idx = era
            .saturating_mul(self.num_items)
            .saturating_add(usize::from(canonical_id));
        self.legacy_cols.get(idx).copied().unwrap_or(0)
    }

    pub fn modern_id(&self, era: usize, canonical_id: u16) -> i32 {
        let idx = era
            .saturating_mul(self.num_items)
            .saturating_add(usize::from(canonical_id));
        i32::from(self.modern_cols.get(idx).copied().unwrap_or(0))
    }

    pub fn entity_id(&self, key: &str, protocol: i32) -> Option<i32> {
        if protocol < 773 {
            return None;
        }
        let bare = key.trim().strip_prefix("minecraft:").unwrap_or(key.trim());
        let cid = *self.by_entity_name.get(bare)?;
        if protocol >= 777 {
            return self.entities.get(usize::from(cid)).map(|_| i32::from(cid));
        }
        let era: usize = match protocol {
            773 => 0, // 1.21.9
            774 => 1, // 1.21.11
            775 => 2, // 26.1
            _ => 3,   // 26.2 (776)
        };
        let idx = era
            .saturating_mul(self.num_entities)
            .saturating_add(usize::from(cid));
        let val = self.entity_cols.get(idx).copied().unwrap_or(u16::MAX);
        (val != u16::MAX).then_some(i32::from(val))
    }
}

pub(crate) fn item_registry() -> &'static ItemRegistry {
    static INSTANCE: OnceLock<ItemRegistry> = OnceLock::new();
    INSTANCE.get_or_init(|| ItemRegistry::decode().unwrap_or_else(ItemRegistry::fallback_minimal))
}
