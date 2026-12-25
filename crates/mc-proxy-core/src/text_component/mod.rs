pub mod ansi;
pub mod colors;
pub mod parser;
pub mod serializer;

pub use serializer::ParsedTextComponent;

use serde_json::{json, Value};

/// Formats text supporting legacy formatting codes (`&`, `§`), Hex codes (`&#RRGGBB`, `<#RRGGBB>`),
/// gradients, rainbows, and MiniMessage-like tags into Minecraft JSON Text Components.
pub struct TextComponent;

impl TextComponent {
    /// Converts input text with formatting tags to a raw string replacing `&` with `§`
    /// and parsing MiniMessage tags (gradients, rainbow, hex, styles) cleanly with nested scope support.
    pub fn to_legacy_string(input: &str) -> String {
        serializer::to_legacy_string_impl(input)
    }

    /// Parses MiniMessage tags (`<gradient:...>`, `<rainbow>`, `<#RRGGBB>`, `&#RRGGBB`, `<red>`, `<bold>`)
    /// and legacy formatting codes into a structured `ParsedTextComponent`.
    pub fn parse(input: &str) -> ParsedTextComponent {
        parser::parse_input(input)
    }

    /// Wraps a localized message in a MiniMessage color/style tag cleanly (code-side Adventure style).
    pub fn styled(tag: &str, text: &str) -> String {
        if tag.is_empty() {
            return text.to_string();
        }
        format!("<{tag}>{text}</{tag}>")
    }

    /// Converts a JSON TextComponent (as returned by `CommandAction::ReplyJson`) into a console-ready
    /// string (ANSI SGR if `ansi_enabled`, plain text otherwise) without leaking `§` codes.
    pub fn json_to_console_string(val: &Value, ansi_enabled: bool) -> String {
        ansi::json_to_console_string_impl(val, ansi_enabled)
    }

    /// Creates a translatable text component with parameters.
    pub fn translatable(key: &str, with: Vec<Value>) -> Value {
        if with.is_empty() {
            json!({ "translate": key })
        } else {
            json!({ "translate": key, "with": with })
        }
    }

    /// Creates a simple translatable text component without parameters.
    pub fn translatable_text(key: &str) -> Value {
        json!({ "translate": key })
    }

    /// Converts input text into a Minecraft Text Component JSON, parsing click/hover tags if present.
    pub fn to_json(input: &str) -> Value {
        Self::to_json_versioned(input, 765)
    }

    /// Converts input text into a Minecraft Text Component JSON for a specific protocol version.
    pub fn to_json_versioned(input: &str, protocol_version: i32) -> Value {
        let click_info = extract_tag_action_value(input, "<click:");
        let hover_info = extract_tag_action_value(input, "<hover:");

        let legacy = Self::to_legacy_string(input);

        if click_info.is_none() && hover_info.is_none() {
            return json!({ "text": legacy });
        }

        let mut obj = serde_json::Map::new();
        obj.insert("text".to_string(), Value::String(legacy));

        if let Some((action, val)) = click_info {
            insert_click_event(&mut obj, action, val, protocol_version);
        }

        if let Some((action, val)) = hover_info {
            insert_hover_event(&mut obj, action, val, protocol_version);
        }

        Value::Object(obj)
    }

    /// Creates a clickable, hoverable server entry for `/server` command in chat (defaults to modern 26.3).
    pub fn clickable_server_button(
        server_name: &str,
        is_current: bool,
        player_count: usize,
    ) -> Value {
        Self::clickable_server_button_versioned(server_name, is_current, player_count, 777)
    }

    /// Creates a version-aware clickable, hoverable server entry for `/server` command in chat.
    pub fn clickable_server_button_versioned(
        server_name: &str,
        is_current: bool,
        player_count: usize,
        protocol_version: i32,
    ) -> Value {
        let online_label = if player_count == 1 {
            format!("{player_count} player online")
        } else {
            format!("{player_count} players online")
        };
        let hover_text = if is_current {
            format!("Currently connected to this server\n{online_label}")
        } else {
            format!("Click to connect to this server\n{online_label}")
        };
        Self::clickable_server_button_localized(
            server_name,
            is_current,
            &hover_text,
            protocol_version,
        )
    }

    /// Creates a localized, protocol-aware clickable/hoverable server button for `/server`
    /// (`green` for current server, `gray` + click action for others).
    pub fn clickable_server_button_localized(
        server_name: &str,
        is_current: bool,
        hover_text: &str,
        protocol_version: i32,
    ) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("text".to_string(), Value::String(server_name.to_string()));
        obj.insert(
            "color".to_string(),
            Value::String(if is_current { "green" } else { "gray" }.to_string()),
        );

        if !is_current {
            if protocol_version >= 770 {
                obj.insert(
                    "click_event".to_string(),
                    json!({
                        "action": "run_command",
                        "command": format!("/server {server_name}")
                    }),
                );
            } else {
                obj.insert(
                    "clickEvent".to_string(),
                    json!({
                        "action": "run_command",
                        "value": format!("/server {server_name}")
                    }),
                );
            }
        }

        let hover_val = Self::parse(hover_text).to_json_value(protocol_version);
        if protocol_version >= 770 {
            obj.insert(
                "hover_event".to_string(),
                json!({
                    "action": "show_text",
                    "value": hover_val
                }),
            );
        } else {
            obj.insert(
                "hoverEvent".to_string(),
                json!({
                    "action": "show_text",
                    "contents": hover_val
                }),
            );
        }

        Value::Object(obj)
    }

    /// Strips any ANSI CSI escape sequences (`\x1b[...`) from a byte slice cleanly (UTF-8 safe).
    pub fn strip_ansi_bytes(bytes: &[u8]) -> Vec<u8> {
        ansi::strip_ansi_bytes_impl(bytes)
    }

    /// Strips any ANSI CSI escape sequences (`\x1b[...`) from a string.
    pub fn strip_ansi_escapes(input: &str) -> String {
        ansi::strip_ansi_escapes_impl(input)
    }

    /// Converts Minecraft legacy (`§`/`&`), hex (`§x...`, `&#RRGGBB`, `<#RRGGBB>`), and MiniMessage tags
    /// into clean terminal ANSI SGR codes when `ansi_enabled == true`, or strips all formatting completely
    /// when `ansi_enabled == false` (guaranteeing 0 `§` and 0 `\x1b`).
    pub fn to_ansi_string(input: &str, ansi_enabled: bool) -> String {
        ansi::to_ansi_string_impl(input, ansi_enabled)
    }

    /// Strips Minecraft color codes (`§[0-9a-fk-or]` and `§x(§[0-9a-f]){6}`) for clean plain text logging.
    pub fn strip_color_codes(input: &str) -> String {
        ansi::strip_color_codes_impl(input)
    }
}

fn extract_tag_action_value(input: &str, prefix: &str) -> Option<(String, String)> {
    let start = input.find(prefix)?;
    let end_rel = input[start..].find('>')?;
    let tag = &input[start + prefix.len()..start + end_rel];
    let parts: Vec<&str> = tag.splitn(2, ':').collect();
    if parts.len() != 2 {
        return None;
    }
    let action = parts[0].trim();
    let val = parts[1]
        .trim()
        .trim_start_matches('\'')
        .trim_end_matches('\'')
        .trim_start_matches('"')
        .trim_end_matches('"');
    Some((action.to_string(), val.to_string()))
}

fn insert_click_event(
    obj: &mut serde_json::Map<String, Value>,
    action: String,
    val: String,
    protocol_version: i32,
) {
    if protocol_version >= 770 {
        let mut c_map = serde_json::Map::new();
        c_map.insert("action".to_string(), Value::String(action.clone()));
        if action == "run_command" || action == "suggest_command" {
            c_map.insert("command".to_string(), Value::String(val));
        } else if action == "open_url" {
            c_map.insert("url".to_string(), Value::String(val));
        } else {
            c_map.insert("value".to_string(), Value::String(val));
        }
        obj.insert("click_event".to_string(), Value::Object(c_map));
    } else {
        let mut c_map = serde_json::Map::new();
        c_map.insert("action".to_string(), Value::String(action));
        c_map.insert("value".to_string(), Value::String(val));
        obj.insert("clickEvent".to_string(), Value::Object(c_map));
    }
}

fn insert_hover_event(
    obj: &mut serde_json::Map<String, Value>,
    action: String,
    val: String,
    protocol_version: i32,
) {
    let hover_text_obj = json!({ "text": val });
    if protocol_version >= 770 {
        let mut h_map = serde_json::Map::new();
        h_map.insert("action".to_string(), Value::String(action));
        h_map.insert("value".to_string(), hover_text_obj);
        obj.insert("hover_event".to_string(), Value::Object(h_map));
    } else {
        let mut h_map = serde_json::Map::new();
        h_map.insert("action".to_string(), Value::String(action));
        h_map.insert("contents".to_string(), hover_text_obj);
        obj.insert("hoverEvent".to_string(), Value::Object(h_map));
    }
}
