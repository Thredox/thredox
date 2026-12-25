mod codecs;
mod components;

pub(crate) use codecs::write_chat_component;
pub use components::{
    BannerPatternLayer, FilterableText, ItemComponent, PotionEffectEntry, ProfileProperty,
};

use std::io::Write;

use codecs::{legacy_pages_nbt, legacy_profile_nbt};
use flate2::write::GzEncoder;
use flate2::Compression;
use mc_protocol::nbt::{encode_nbt_compound, NbtTag, TAG_COMPOUND, TAG_STRING};
use mc_protocol::{write_varint, PacketRegistry, RawPacket};

use crate::error::LimboResult;
use crate::mapping::{ItemComponentType, VirtualItem};
use crate::types::WorldVersion;

/// Ordered collection of item data components (`added` + `removed` patches for `1.20.5+`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ItemComponentMap {
    pub added: Vec<ItemComponent>,
    pub removed: Vec<ItemComponentType>,
}

impl ItemComponentMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, component: ItemComponent) -> Self {
        self.added.push(component);
        self
    }

    pub fn push(&mut self, component: ItemComponent) {
        self.added.push(component);
    }

    pub fn remove_default(&mut self, kind: ItemComponentType) {
        self.removed.push(kind);
    }

    /// Writes `VarInt(added_len) + VarInt(removed_len)` followed by all modern component patches.
    pub fn write_modern(&self, buf: &mut Vec<u8>, version: WorldVersion) {
        let added_count = self
            .added
            .iter()
            .filter(|c| c.wire_protocol_id(version).is_some())
            .count();
        let removed_count = self
            .removed
            .iter()
            .filter(|k| k.protocol_id(version).is_some())
            .count();
        write_varint(buf, added_count as i32);
        write_varint(buf, removed_count as i32);
        for comp in &self.added {
            comp.write_modern(buf, version);
        }
        for kind in &self.removed {
            if let Some(id) = kind.protocol_id(version) {
                write_varint(buf, id);
            }
        }
    }

    /// Extracts map ID if present inside this component map.
    pub fn map_id(&self) -> Option<i32> {
        self.added.iter().find_map(|c| match c {
            ItemComponent::MapId(id) => Some(*id),
            _ => None,
        })
    }

    /// Converts known components into a legacy (`< 1.20.5`) NBT root compound, if any fields exist.
    pub fn to_legacy_nbt(&self) -> Option<Vec<(String, NbtTag)>> {
        self.to_legacy_nbt_for_version(WorldVersion::V1_20_3)
    }

    /// Converts known components into a version-appropriate legacy (`< 1.20.5`) NBT compound.
    pub fn to_legacy_nbt_for_version(
        &self,
        version: WorldVersion,
    ) -> Option<Vec<(String, NbtTag)>> {
        let mut root: Vec<(String, NbtTag)> = Vec::new();
        let mut display: Vec<(String, NbtTag)> = Vec::new();
        let mut hide_flags = 0i32;

        for comp in &self.added {
            match comp {
                ItemComponent::CustomData(entries) => root.extend(entries.iter().cloned()),
                ItemComponent::Damage(d) => root.push(("Damage".to_string(), NbtTag::Int(*d))),
                ItemComponent::Unbreakable(v) => {
                    root.push(("Unbreakable".to_string(), NbtTag::Byte(1)));
                    if !*v {
                        hide_flags |= 4;
                    }
                }
                ItemComponent::CustomModelData(v) => {
                    root.push(("CustomModelData".to_string(), NbtTag::Int(*v)));
                }
                ItemComponent::CustomModelDataFull { floats, .. } => {
                    let v = floats.first().map(|&f| f as i32).unwrap_or(0);
                    root.push(("CustomModelData".to_string(), NbtTag::Int(v)));
                }
                ItemComponent::MapId(id) => root.push(("map".to_string(), NbtTag::Int(*id))),
                ItemComponent::RepairCost(cost) => {
                    root.push(("RepairCost".to_string(), NbtTag::Int(*cost)));
                }
                ItemComponent::CustomName(json) => {
                    display.push(("Name".to_string(), NbtTag::String(json.clone())));
                }
                ItemComponent::Lore(lines) => {
                    let list = lines.iter().map(|s| NbtTag::String(s.clone())).collect();
                    display.push(("Lore".to_string(), NbtTag::List(TAG_STRING, list)));
                }
                ItemComponent::DyedColor {
                    rgb,
                    show_in_tooltip,
                } => {
                    display.push(("color".to_string(), NbtTag::Int(*rgb)));
                    if !*show_in_tooltip {
                        hide_flags |= 64;
                    }
                }
                ItemComponent::MapColor(rgb) => {
                    display.push(("MapColor".to_string(), NbtTag::Int(*rgb)));
                }
                ItemComponent::EnchantmentGlintOverride(true) => {
                    root.push((
                        "Enchantments".to_string(),
                        NbtTag::List(TAG_COMPOUND, Vec::new()),
                    ));
                }
                ItemComponent::HideTooltip => hide_flags |= 127,
                ItemComponent::HideAdditionalTooltip => hide_flags |= 32,
                ItemComponent::TooltipDisplay {
                    hide_tooltip: true, ..
                } => hide_flags |= 127,
                ItemComponent::Profile {
                    name,
                    uuid,
                    properties,
                } => {
                    root.push((
                        "SkullOwner".to_string(),
                        legacy_profile_nbt(name.as_deref(), *uuid, properties, version),
                    ));
                }
                ItemComponent::EntityData(entries) => {
                    root.push(("EntityTag".to_string(), NbtTag::Compound(entries.clone())));
                }
                ItemComponent::BlockEntityData {
                    block_entity_id,
                    entries,
                } => {
                    let mut be = entries.clone();
                    if !be.iter().any(|(k, _)| k == "id") {
                        be.push(("id".to_string(), NbtTag::String(block_entity_id.clone())));
                    }
                    root.push(("BlockEntityTag".to_string(), NbtTag::Compound(be)));
                }
                ItemComponent::WritableBookContent(pages) => {
                    root.push(("pages".to_string(), legacy_pages_nbt(pages)));
                }
                ItemComponent::WrittenBookContent {
                    title,
                    author,
                    generation,
                    pages,
                    resolved,
                } => {
                    root.push(("title".to_string(), NbtTag::String(title.raw.clone())));
                    root.push(("author".to_string(), NbtTag::String(author.clone())));
                    root.push(("generation".to_string(), NbtTag::Int(*generation)));
                    root.push((
                        "resolved".to_string(),
                        NbtTag::Byte(if *resolved { 1 } else { 0 }),
                    ));
                    root.push(("pages".to_string(), legacy_pages_nbt(pages)));
                }
                ItemComponent::PotionContents {
                    custom_color: Some(rgb),
                    ..
                } => {
                    root.push(("CustomPotionColor".to_string(), NbtTag::Int(*rgb)));
                }
                ItemComponent::BlockState(props) => {
                    let compound = props
                        .iter()
                        .map(|(k, v)| (k.clone(), NbtTag::String(v.clone())))
                        .collect();
                    root.push(("BlockStateTag".to_string(), NbtTag::Compound(compound)));
                }
                _ => {}
            }
        }
        if hide_flags != 0 {
            root.push(("HideFlags".to_string(), NbtTag::Int(hide_flags)));
        }
        if !display.is_empty() {
            root.push(("display".to_string(), NbtTag::Compound(display)));
        }
        (!root.is_empty()).then_some(root)
    }
}

/// High-level virtual inventory stack supporting both legacy NBT and `1.20.5+` data components.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemStack {
    pub item: VirtualItem,
    pub count: u8,
    pub legacy_data: Option<i16>,
    pub legacy_nbt: Option<Vec<(String, NbtTag)>>,
    pub components: ItemComponentMap,
}

impl ItemStack {
    /// Creates a basic stack with `count` items.
    pub fn new(item: VirtualItem, count: u8) -> Self {
        Self {
            item,
            count,
            legacy_data: None,
            legacy_nbt: None,
            components: ItemComponentMap::new(),
        }
    }

    /// Creates a `filled_map` item bound to `map_id`, styled cleanly across `1.7.2`–`26.3`.
    pub fn filled_map(map_id: i32, custom_name_json: Option<&str>) -> Self {
        let mut components = ItemComponentMap::new().with(ItemComponent::MapId(map_id));
        if let Some(name) = custom_name_json {
            components.push(ItemComponent::CustomName(name.to_string()));
        }
        Self {
            item: VirtualItem::FILLED_MAP,
            count: 1,
            legacy_data: i16::try_from(map_id).ok(),
            legacy_nbt: None,
            components,
        }
    }

    pub fn with_component(mut self, component: ItemComponent) -> Self {
        self.components.push(component);
        self
    }

    pub fn with_legacy_nbt(mut self, entries: Vec<(String, NbtTag)>) -> Self {
        self.legacy_nbt = Some(entries);
        self
    }

    pub fn with_profile(
        self,
        name: Option<impl Into<String>>,
        uuid: Option<[u8; 16]>,
        properties: Vec<ProfileProperty>,
    ) -> Self {
        self.with_component(ItemComponent::Profile {
            name: name.map(Into::into),
            uuid,
            properties,
        })
    }

    pub fn with_profile_texture(
        self,
        name: Option<impl Into<String>>,
        uuid: Option<[u8; 16]>,
        texture_base64: impl Into<String>,
        signature: Option<String>,
    ) -> Self {
        self.with_profile(
            name,
            uuid,
            vec![ProfileProperty {
                name: "textures".to_string(),
                value: texture_base64.into(),
                signature,
            }],
        )
    }

    pub fn with_hide_tooltip(self) -> Self {
        self.with_component(ItemComponent::HideTooltip)
    }

    pub fn with_tooltip_display(
        self,
        hide_tooltip: bool,
        hidden_components: Vec<ItemComponentType>,
    ) -> Self {
        self.with_component(ItemComponent::TooltipDisplay {
            hide_tooltip,
            hidden_components,
        })
    }

    pub fn with_repair_cost(self, cost: i32) -> Self {
        self.with_component(ItemComponent::RepairCost(cost))
    }

    pub fn with_item_model(self, model: impl Into<String>) -> Self {
        self.with_component(ItemComponent::ItemModel(model.into()))
    }

    pub fn with_tooltip_style(self, style: impl Into<String>) -> Self {
        self.with_component(ItemComponent::TooltipStyle(style.into()))
    }

    pub fn with_entity_data(self, entries: Vec<(String, NbtTag)>) -> Self {
        self.with_component(ItemComponent::EntityData(entries))
    }

    pub fn with_written_book(
        self,
        title: impl Into<String>,
        author: impl Into<String>,
        pages: Vec<String>,
    ) -> Self {
        self.with_component(ItemComponent::WrittenBookContent {
            title: FilterableText::new(title),
            author: author.into(),
            generation: 0,
            pages: pages.into_iter().map(FilterableText::new).collect(),
            resolved: true,
        })
    }

    pub fn with_writable_book(self, pages: Vec<String>) -> Self {
        self.with_component(ItemComponent::WritableBookContent(
            pages.into_iter().map(FilterableText::new).collect(),
        ))
    }

    /// Encodes the Slot data wire payload for `version`.
    pub fn write_slot_data(&self, buf: &mut Vec<u8>, version: WorldVersion) {
        let item_id = self.item.id_for_version(version);
        if version.uses_item_components() {
            if item_id == 0 || self.count == 0 {
                write_varint(buf, 0);
            } else {
                write_varint(buf, i32::from(self.count));
                write_varint(buf, item_id);
                self.components.write_modern(buf, version);
            }
            return;
        }

        let present = item_id > 0 && self.count > 0;
        let pre_1_13_2 = version.protocol() < 404;
        if pre_1_13_2 {
            if !present {
                buf.extend_from_slice(&(-1i16).to_be_bytes());
                return;
            }
            buf.extend_from_slice(&(item_id as i16).to_be_bytes());
        } else {
            buf.push(u8::from(present));
            if !present {
                return;
            }
            write_varint(buf, item_id);
        }

        buf.push(self.count);

        if version.is_legacy_flattening() {
            let dmg = self
                .legacy_data
                .or_else(|| {
                    self.components
                        .map_id()
                        .and_then(|id| i16::try_from(id).ok())
                })
                .unwrap_or_else(|| self.item.legacy_data_for_version(version));
            buf.extend_from_slice(&dmg.to_be_bytes());
        }

        let nbt_entries = self
            .legacy_nbt
            .clone()
            .or_else(|| self.components.to_legacy_nbt_for_version(version));
        match nbt_entries {
            None => {
                if version.is_1_7() {
                    buf.extend_from_slice(&(-1i16).to_be_bytes());
                } else {
                    buf.push(0);
                }
            }
            Some(entries) => {
                let is_named = !version.has_configuration_state();
                let encoded = encode_nbt_compound(&entries, is_named);
                if version.is_1_7() {
                    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
                    if encoder.write_all(&encoded).is_ok() {
                        if let Ok(gzipped) = encoder.finish() {
                            if let Ok(len) = i16::try_from(gzipped.len()) {
                                buf.extend_from_slice(&len.to_be_bytes());
                                buf.extend_from_slice(&gzipped);
                                return;
                            }
                        }
                    }
                    buf.extend_from_slice(&(-1i16).to_be_bytes());
                } else {
                    buf.extend_from_slice(&encoded);
                }
            }
        }
    }
}

/// Encodes an empty slot wire representation for `version`.
pub fn write_empty_slot(buf: &mut Vec<u8>, version: WorldVersion) {
    if version.uses_item_components() {
        write_varint(buf, 0);
    } else if version.protocol() < 404 {
        buf.extend_from_slice(&(-1i16).to_be_bytes());
    } else {
        buf.push(0);
    }
}

/// Encodes a complete `ContainerSetSlot` (`SetSlot`) `RawPacket` for `1.7.2`–`26.3`.
pub fn encode_set_slot_packet(
    version: WorldVersion,
    window_id: i32,
    state_id: i32,
    slot: i16,
    stack: Option<&ItemStack>,
) -> LimboResult<RawPacket> {
    let mut payload = Vec::with_capacity(64);
    if version.uses_1_21_2_movement() {
        write_varint(&mut payload, window_id);
    } else {
        payload.push(window_id as u8);
    }
    if version.protocol() >= 756 {
        write_varint(&mut payload, state_id);
    }
    payload.extend_from_slice(&slot.to_be_bytes());
    match stack {
        Some(item) => item.write_slot_data(&mut payload, version),
        None => write_empty_slot(&mut payload, version),
    }
    let packet_id = PacketRegistry::clientbound_set_slot(version.protocol());
    Ok(RawPacket::new(packet_id, payload))
}
