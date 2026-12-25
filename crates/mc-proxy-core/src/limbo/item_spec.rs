use crate::text_component::TextComponent;
use mc_limbo::{ItemComponent, ItemStack, ProfileProperty, VirtualItem};
use serde_json::Value;
use uuid::Uuid;

/// Parses a plain item identifier or JSON item specification into `Option<ItemStack>`.
/// Returns `Ok(None)` for empty specs, `"air"`, `"none"`, or `"count": 0`.
pub fn parse_limbo_item_spec(spec: &str) -> Result<Option<ItemStack>, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("air")
        || trimmed.eq_ignore_ascii_case("minecraft:air")
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("null")
    {
        return Ok(None);
    }

    if !trimmed.starts_with('{') {
        let item = VirtualItem::from_name(trimmed);
        if item == VirtualItem::AIR {
            return Err(format!("unknown or air item spec `{trimmed}`"));
        }
        return Ok(Some(ItemStack::new(item, 1)));
    }

    let val: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("invalid item spec JSON: {e}"))?;
    let Some(obj) = val.as_object() else {
        return Err("item spec JSON must be an object".to_string());
    };

    let item_key = obj
        .get("item")
        .or_else(|| obj.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if item_key.is_empty()
        || item_key.eq_ignore_ascii_case("air")
        || item_key.eq_ignore_ascii_case("minecraft:air")
    {
        return Ok(None);
    }

    let count_u64 = obj.get("count").and_then(Value::as_u64).unwrap_or(1);
    if count_u64 == 0 {
        return Ok(None);
    }
    let count = count_u64.min(99) as u8;
    let item = VirtualItem::from_name(item_key);
    let mut stack = ItemStack::new(item, count);

    if let Some(legacy_data) = obj.get("legacy_data").and_then(Value::as_i64) {
        if let Ok(d) = i16::try_from(legacy_data) {
            stack.legacy_data = Some(d);
        }
    }

    if let Some(name) = obj
        .get("custom_name")
        .or_else(|| obj.get("name"))
        .and_then(Value::as_str)
    {
        stack = stack.with_component(ItemComponent::CustomName(component_json_str(name)));
    }
    if let Some(item_name) = obj.get("item_name").and_then(Value::as_str) {
        stack = stack.with_component(ItemComponent::ItemName(component_json_str(item_name)));
    }
    if let Some(lore_arr) = obj.get("lore").and_then(Value::as_array) {
        let lines: Vec<String> = lore_arr
            .iter()
            .filter_map(Value::as_str)
            .map(component_json_str)
            .collect();
        if !lines.is_empty() {
            stack = stack.with_component(ItemComponent::Lore(lines));
        }
    }
    if let Some(map_id) = obj.get("map_id").and_then(Value::as_i64) {
        if let Ok(id) = i32::try_from(map_id) {
            stack = stack.with_component(ItemComponent::MapId(id));
            if stack.legacy_data.is_none() {
                stack.legacy_data = i16::try_from(id).ok();
            }
        }
    }
    if let Some(glint) = obj
        .get("enchantment_glint")
        .or_else(|| obj.get("enchantment_glint_override"))
        .and_then(Value::as_bool)
    {
        stack = stack.with_component(ItemComponent::EnchantmentGlintOverride(glint));
    }
    if obj.get("hide_tooltip").and_then(Value::as_bool) == Some(true) {
        stack = stack.with_hide_tooltip();
    }
    if let Some(unbreakable) = obj.get("unbreakable").and_then(Value::as_bool) {
        stack = stack.with_component(ItemComponent::Unbreakable(unbreakable));
    }
    if let Some(cmd_val) = obj.get("custom_model_data") {
        stack = apply_custom_model_data(stack, cmd_val);
    }
    if let Some(rgb) = obj.get("dyed_color").and_then(Value::as_i64) {
        if let Ok(color) = i32::try_from(rgb) {
            stack = stack.with_component(ItemComponent::DyedColor {
                rgb: color,
                show_in_tooltip: true,
            });
        }
    }
    if let Some(damage) = obj.get("damage").and_then(Value::as_i64) {
        if let Ok(d) = i32::try_from(damage) {
            stack = stack.with_component(ItemComponent::Damage(d));
        }
    }
    if let Some(max_stack) = obj.get("max_stack_size").and_then(Value::as_i64) {
        if let Ok(m) = i32::try_from(max_stack) {
            stack = stack.with_component(ItemComponent::MaxStackSize(m));
        }
    }
    if let Some(cost) = obj.get("repair_cost").and_then(Value::as_i64) {
        if let Ok(c) = i32::try_from(cost) {
            stack = stack.with_repair_cost(c);
        }
    }
    if let Some(model) = obj.get("item_model").and_then(Value::as_str) {
        stack = stack.with_item_model(model);
    }
    if let Some(style) = obj.get("tooltip_style").and_then(Value::as_str) {
        stack = stack.with_tooltip_style(style);
    }
    if let Some(prof_val) = obj.get("profile") {
        stack = apply_profile_component(stack, prof_val);
    }

    Ok(Some(stack))
}

fn component_json_str(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') && serde_json::from_str::<Value>(trimmed).is_ok() {
        trimmed.to_string()
    } else {
        TextComponent::parse(raw).to_json_value(777).to_string()
    }
}

fn apply_custom_model_data(stack: ItemStack, val: &Value) -> ItemStack {
    if let Some(n) = val.as_i64() {
        if let Ok(v) = i32::try_from(n) {
            return stack.with_component(ItemComponent::CustomModelData(v));
        }
    }
    if let Some(obj) = val.as_object() {
        let floats = obj
            .get("floats")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_f64)
                    .map(|f| f as f32)
                    .collect()
            })
            .unwrap_or_default();
        let flags = obj
            .get("flags")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_bool).collect())
            .unwrap_or_default();
        let strings = obj
            .get("strings")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let colors = obj
            .get("colors")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_i64)
                    .filter_map(|c| i32::try_from(c).ok())
                    .collect()
            })
            .unwrap_or_default();
        return stack.with_component(ItemComponent::CustomModelDataFull {
            floats,
            flags,
            strings,
            colors,
        });
    }
    stack
}

fn apply_profile_component(stack: ItemStack, prof_val: &Value) -> ItemStack {
    if let Some(name_str) = prof_val.as_str() {
        return stack.with_profile(Some(name_str), None, Vec::new());
    }
    let Some(obj) = prof_val.as_object() else {
        return stack;
    };
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let uuid = obj
        .get("uuid")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
        .map(Uuid::into_bytes);
    let mut properties = Vec::new();
    if let Some(props_arr) = obj.get("properties").and_then(Value::as_array) {
        for p in props_arr {
            if let Some(po) = p.as_object() {
                if let (Some(n), Some(v)) = (
                    po.get("name").and_then(Value::as_str),
                    po.get("value").and_then(Value::as_str),
                ) {
                    let sig = po
                        .get("signature")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    properties.push(ProfileProperty {
                        name: n.to_string(),
                        value: v.to_string(),
                        signature: sig,
                    });
                }
            }
        }
    }
    if let Some(tex) = obj
        .get("texture")
        .or_else(|| obj.get("textures"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        let sig = obj
            .get("signature")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        properties.push(ProfileProperty {
            name: "textures".to_string(),
            value: tex.to_string(),
            signature: sig,
        });
    }
    stack.with_profile(name, uuid, properties)
}
