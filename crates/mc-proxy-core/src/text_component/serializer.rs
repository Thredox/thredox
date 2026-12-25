use super::colors::{
    legacy_ampersand_to_section_only, named_color_to_legacy_code, parse_hex_color,
    rgb_to_minecraft_hex,
};
use super::parser::{parse_input, SpanStyle, StyledSpan};
use super::TextComponent;
use serde_json::{json, Value};

fn nearest_legacy_code_for_rgb(r: u8, g: u8, b: u8) -> &'static str {
    const PALETTE: [(u8, u8, u8, &str); 16] = [
        (0, 0, 0, "0"),
        (0, 0, 170, "1"),
        (0, 170, 0, "2"),
        (0, 170, 170, "3"),
        (170, 0, 0, "4"),
        (170, 0, 170, "5"),
        (255, 170, 0, "6"),
        (170, 170, 170, "7"),
        (85, 85, 85, "8"),
        (85, 85, 255, "9"),
        (85, 255, 85, "a"),
        (85, 255, 255, "b"),
        (255, 85, 85, "c"),
        (255, 85, 255, "d"),
        (255, 255, 85, "e"),
        (255, 255, 255, "f"),
    ];
    let mut best_code = "f";
    let mut best_dist = u32::MAX;
    for (pr, pg, pb, code) in PALETTE {
        let dr = i32::from(r) - i32::from(pr);
        let dg = i32::from(g) - i32::from(pg);
        let db = i32::from(b) - i32::from(pb);
        let dist = (dr * dr + dg * dg + db * db) as u32;
        if dist < best_dist {
            best_dist = dist;
            best_code = code;
        }
    }
    best_code
}

/// Parsed representation of a MiniMessage / hex / legacy formatted string,
/// serializable into protocol-aware Minecraft JSON TextComponents without `§x` workarounds.
#[derive(Debug, Clone)]
pub struct ParsedTextComponent {
    pub(crate) raw: String,
    pub(crate) has_rich_tags: bool,
    pub(crate) spans: Vec<StyledSpan>,
}

impl ParsedTextComponent {
    pub(crate) fn raw_only(raw: String) -> Self {
        Self {
            raw,
            has_rich_tags: false,
            spans: Vec::new(),
        }
    }

    pub(crate) fn from_spans(raw: String, spans: Vec<StyledSpan>) -> Self {
        Self {
            raw,
            has_rich_tags: true,
            spans,
        }
    }

    /// Serializes to a Minecraft JSON TextComponent Value tailored to `protocol_version`.
    /// For 1.16+ (`>= 735`) with hex/MiniMessage tags, produces clean `#RRGGBB` JSON spans.
    /// For pre-1.16 (`< 735`), degrades hex colors to nearest legacy color codes.
    pub fn to_json_value(&self, protocol_version: i32) -> Value {
        if !self.has_rich_tags {
            return json!({ "text": TextComponent::to_legacy_string(&self.raw) });
        }

        if protocol_version < 735 {
            return json!({ "text": self.to_legacy_string_from_spans() });
        }

        let extra = self.to_json_spans();
        if extra.is_empty() {
            return json!({ "text": "" });
        }
        if extra.len() == 1 {
            return extra
                .into_iter()
                .next()
                .unwrap_or_else(|| json!({ "text": "" }));
        }

        json!({
            "text": "",
            "extra": extra
        })
    }

    /// Returns individual styled JSON component objects for appending into a parent `extra` list.
    pub fn to_json_extra_values(&self, protocol_version: i32) -> Vec<Value> {
        if !self.has_rich_tags {
            return vec![json!({ "text": TextComponent::to_legacy_string(&self.raw) })];
        }
        if protocol_version < 735 {
            return vec![json!({ "text": self.to_legacy_string_from_spans() })];
        }
        let extra = self.to_json_spans();
        if extra.is_empty() {
            vec![json!({ "text": "" })]
        } else {
            extra
        }
    }

    fn to_json_spans(&self) -> Vec<Value> {
        self.spans
            .iter()
            .map(|span| {
                let mut obj = serde_json::Map::new();
                obj.insert("text".to_string(), Value::String(span.text.clone()));
                if let Some(ref color) = span.style.color {
                    obj.insert("color".to_string(), Value::String(color.clone()));
                }
                if span.style.bold {
                    obj.insert("bold".to_string(), Value::Bool(true));
                }
                if span.style.italic {
                    obj.insert("italic".to_string(), Value::Bool(true));
                }
                if span.style.underlined {
                    obj.insert("underlined".to_string(), Value::Bool(true));
                }
                if span.style.strikethrough {
                    obj.insert("strikethrough".to_string(), Value::Bool(true));
                }
                if span.style.obfuscated {
                    obj.insert("obfuscated".to_string(), Value::Bool(true));
                }
                Value::Object(obj)
            })
            .collect()
    }

    fn to_legacy_string_from_spans(&self) -> String {
        let mut out = String::new();
        let mut active = SpanStyle::default();
        for span in &self.spans {
            if needs_legacy_reset(&active, &span.style) {
                out.push_str("§r");
                active = SpanStyle::default();
            }
            let mapped_color = span.style.color.as_deref().and_then(|c| {
                if let Some((r, g, b)) = parse_hex_color(c) {
                    Some(nearest_legacy_code_for_rgb(r, g, b).to_string())
                } else {
                    named_color_to_legacy_code(c).map(str::to_string)
                }
            });
            if mapped_color != active.color {
                if let Some(code) = mapped_color {
                    out.push('§');
                    out.push_str(&code);
                    active = SpanStyle {
                        color: Some(code),
                        ..SpanStyle::default()
                    };
                }
            }
            push_active_decorations(&mut out, &mut active, &span.style);
            out.push_str(&span.text);
        }
        out
    }
}

pub(crate) fn to_legacy_string_impl(input: &str) -> String {
    let parsed = parse_input(input);
    if !parsed.has_rich_tags {
        return legacy_ampersand_to_section_only(input);
    }

    let mut out = String::with_capacity(input.len() + 16);
    let mut active = SpanStyle::default();
    for span in &parsed.spans {
        if needs_legacy_reset(&active, &span.style) {
            out.push_str("§r");
            active = SpanStyle::default();
        }

        if span.style.color != active.color {
            if let Some(ref c) = span.style.color {
                if let Some((r, g, b)) = parse_hex_color(c) {
                    out.push_str(&rgb_to_minecraft_hex(r, g, b));
                } else if let Some(code) = named_color_to_legacy_code(c) {
                    out.push('§');
                    out.push_str(code);
                }
                // Setting a color in Minecraft legacy formatting implicitly clears decorations
                active = SpanStyle {
                    color: Some(c.clone()),
                    ..SpanStyle::default()
                };
            }
        }

        push_active_decorations(&mut out, &mut active, &span.style);
        out.push_str(&span.text);
    }
    out
}

fn needs_legacy_reset(active: &SpanStyle, target: &SpanStyle) -> bool {
    (active.bold && !target.bold)
        || (active.italic && !target.italic)
        || (active.underlined && !target.underlined)
        || (active.strikethrough && !target.strikethrough)
        || (active.obfuscated && !target.obfuscated)
        || (active.color.is_some() && target.color.is_none())
}

fn push_active_decorations(out: &mut String, active: &mut SpanStyle, target: &SpanStyle) {
    if target.bold && !active.bold {
        out.push_str("§l");
        active.bold = true;
    }
    if target.italic && !active.italic {
        out.push_str("§o");
        active.italic = true;
    }
    if target.underlined && !active.underlined {
        out.push_str("§n");
        active.underlined = true;
    }
    if target.strikethrough && !active.strikethrough {
        out.push_str("§m");
        active.strikethrough = true;
    }
    if target.obfuscated && !active.obfuscated {
        out.push_str("§k");
        active.obfuscated = true;
    }
}
