use crate::macros_events::escape_json;
use std::fmt::Write;

/// Fluent item specification builder supporting vanilla items and `DataComponent` metadata (`1.7.2`–`26.3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimboItem {
    item: String,
    count: u8,
    legacy_data: Option<i16>,
    custom_name: Option<String>,
    item_name: Option<String>,
    lore: Vec<String>,
    map_id: Option<i32>,
    enchantment_glint: Option<bool>,
    hide_tooltip: bool,
    unbreakable: Option<bool>,
    custom_model_data: Option<i32>,
    dyed_color: Option<i32>,
    damage: Option<i32>,
    max_stack_size: Option<i32>,
    repair_cost: Option<i32>,
    item_model: Option<String>,
    tooltip_style: Option<String>,
    profile_name: Option<String>,
    profile_uuid: Option<String>,
    profile_texture: Option<String>,
    profile_signature: Option<String>,
}

impl LimboItem {
    /// Creates an item builder for `item_id` (e.g. `"minecraft:player_head"`, `"compass"`).
    pub fn new(item_id: impl Into<String>) -> Self {
        Self {
            item: item_id.into(),
            count: 1,
            legacy_data: None,
            custom_name: None,
            item_name: None,
            lore: Vec::new(),
            map_id: None,
            enchantment_glint: None,
            hide_tooltip: false,
            unbreakable: None,
            custom_model_data: None,
            dyed_color: None,
            damage: None,
            max_stack_size: None,
            repair_cost: None,
            item_model: None,
            tooltip_style: None,
            profile_name: None,
            profile_uuid: None,
            profile_texture: None,
            profile_signature: None,
        }
    }

    pub fn count(mut self, count: u8) -> Self {
        self.count = count.clamp(1, 99);
        self
    }

    pub fn legacy_data(mut self, data: i16) -> Self {
        self.legacy_data = Some(data);
        self
    }

    pub fn custom_name(mut self, name: impl Into<String>) -> Self {
        self.custom_name = Some(name.into());
        self
    }

    pub fn item_name(mut self, name: impl Into<String>) -> Self {
        self.item_name = Some(name.into());
        self
    }

    pub fn lore(mut self, lines: &[&str]) -> Self {
        self.lore = lines.iter().map(|s| (*s).to_string()).collect();
        self
    }

    pub fn map_id(mut self, map_id: i32) -> Self {
        self.map_id = Some(map_id);
        self
    }

    pub fn enchantment_glint(mut self, glint: bool) -> Self {
        self.enchantment_glint = Some(glint);
        self
    }

    pub fn hide_tooltip(mut self, hide: bool) -> Self {
        self.hide_tooltip = hide;
        self
    }

    pub fn unbreakable(mut self, unbreakable: bool) -> Self {
        self.unbreakable = Some(unbreakable);
        self
    }

    pub fn custom_model_data(mut self, value: i32) -> Self {
        self.custom_model_data = Some(value);
        self
    }

    pub fn dyed_color(mut self, rgb: i32) -> Self {
        self.dyed_color = Some(rgb);
        self
    }

    pub fn damage(mut self, damage: i32) -> Self {
        self.damage = Some(damage);
        self
    }

    pub fn max_stack_size(mut self, max_stack: i32) -> Self {
        self.max_stack_size = Some(max_stack);
        self
    }

    pub fn repair_cost(mut self, cost: i32) -> Self {
        self.repair_cost = Some(cost);
        self
    }

    pub fn item_model(mut self, model: impl Into<String>) -> Self {
        self.item_model = Some(model.into());
        self
    }

    pub fn tooltip_style(mut self, style: impl Into<String>) -> Self {
        self.tooltip_style = Some(style.into());
        self
    }

    pub fn profile_name(mut self, name: impl Into<String>) -> Self {
        self.profile_name = Some(name.into());
        self
    }

    pub fn profile_texture(
        mut self,
        texture_base64: impl Into<String>,
        signature: Option<&str>,
    ) -> Self {
        self.profile_texture = Some(texture_base64.into());
        self.profile_signature = signature.map(str::to_string);
        self
    }

    pub fn profile_uuid(mut self, uuid_str: impl Into<String>) -> Self {
        self.profile_uuid = Some(uuid_str.into());
        self
    }

    /// Serializes this item configuration into the host JSON specification format.
    pub fn to_spec_json(&self) -> String {
        let mut out = String::with_capacity(128);
        let _ = write!(
            out,
            "{{\"item\":\"{}\",\"count\":{}",
            escape_json(&self.item),
            self.count
        );
        if let Some(d) = self.legacy_data {
            let _ = write!(out, ",\"legacy_data\":{d}");
        }
        if let Some(ref name) = self.custom_name {
            let _ = write!(out, ",\"custom_name\":\"{}\"", escape_json(name));
        }
        if let Some(ref name) = self.item_name {
            let _ = write!(out, ",\"item_name\":\"{}\"", escape_json(name));
        }
        if !self.lore.is_empty() {
            out.push_str(",\"lore\":[");
            for (idx, line) in self.lore.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                let _ = write!(out, "\"{}\"", escape_json(line));
            }
            out.push(']');
        }
        if let Some(id) = self.map_id {
            let _ = write!(out, ",\"map_id\":{id}");
        }
        if let Some(glint) = self.enchantment_glint {
            let _ = write!(out, ",\"enchantment_glint\":{glint}");
        }
        if self.hide_tooltip {
            out.push_str(",\"hide_tooltip\":true");
        }
        if let Some(u) = self.unbreakable {
            let _ = write!(out, ",\"unbreakable\":{u}");
        }
        if let Some(cmd) = self.custom_model_data {
            let _ = write!(out, ",\"custom_model_data\":{cmd}");
        }
        if let Some(rgb) = self.dyed_color {
            let _ = write!(out, ",\"dyed_color\":{rgb}");
        }
        if let Some(dmg) = self.damage {
            let _ = write!(out, ",\"damage\":{dmg}");
        }
        if let Some(ms) = self.max_stack_size {
            let _ = write!(out, ",\"max_stack_size\":{ms}");
        }
        if let Some(rc) = self.repair_cost {
            let _ = write!(out, ",\"repair_cost\":{rc}");
        }
        if let Some(ref model) = self.item_model {
            let _ = write!(out, ",\"item_model\":\"{}\"", escape_json(model));
        }
        if let Some(ref style) = self.tooltip_style {
            let _ = write!(out, ",\"tooltip_style\":\"{}\"", escape_json(style));
        }
        if self.profile_name.is_some()
            || self.profile_uuid.is_some()
            || self.profile_texture.is_some()
        {
            out.push_str(",\"profile\":{");
            let mut first = true;
            if let Some(ref name) = self.profile_name {
                let _ = write!(out, "\"name\":\"{}\"", escape_json(name));
                first = false;
            }
            if let Some(ref u) = self.profile_uuid {
                if !first {
                    out.push(',');
                }
                let _ = write!(out, "\"uuid\":\"{}\"", escape_json(u));
                first = false;
            }
            if let Some(ref tex) = self.profile_texture {
                if !first {
                    out.push(',');
                }
                let _ = write!(out, "\"texture\":\"{}\"", escape_json(tex));
                if let Some(ref sig) = self.profile_signature {
                    let _ = write!(out, ",\"signature\":\"{}\"", escape_json(sig));
                }
            }
            out.push('}');
        }
        out.push('}');
        out
    }
}
