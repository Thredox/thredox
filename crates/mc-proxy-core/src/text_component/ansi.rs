use super::TextComponent;
use serde_json::Value;

pub(crate) fn json_to_console_string_impl(val: &Value, ansi_enabled: bool) -> String {
    let tagged = json_value_to_minimessage(val);
    to_ansi_string_impl(&tagged, ansi_enabled)
}

pub(crate) fn strip_ansi_bytes_impl(bytes: &[u8]) -> Vec<u8> {
    if !bytes.contains(&0x1B) {
        return bytes.to_vec();
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1B {
            if i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                i += 2;
                while i < bytes.len() {
                    let b = bytes[i];
                    i += 1;
                    if (0x40..=0x7E).contains(&b) {
                        break;
                    }
                }
                continue;
            }
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

pub(crate) fn strip_ansi_escapes_impl(input: &str) -> String {
    if !input.contains('\x1b') {
        return input.to_string();
    }
    let clean = strip_ansi_bytes_impl(input.as_bytes());
    String::from_utf8_lossy(&clean).into_owned()
}

pub(crate) fn to_ansi_string_impl(input: &str, ansi_enabled: bool) -> String {
    let legacy = TextComponent::to_legacy_string(input);
    let sanitized = strip_ansi_escapes_impl(&legacy);

    if !ansi_enabled {
        return strip_section_codes(&sanitized);
    }

    let mut out = String::with_capacity(sanitized.len() + 32);
    let mut chars = sanitized.char_indices().peekable();
    let mut emitted_ansi = false;
    let mut decor_active = false;

    while let Some((idx, ch)) = chars.next() {
        if ch == '§' {
            if let Some(&(_, next_ch)) = chars.peek() {
                if next_ch == 'x' || next_ch == 'X' {
                    let rest = &sanitized[idx..];
                    if let Some((r, g, b, consumed_chars)) = parse_section_hex_sequence(rest) {
                        for _ in 0..consumed_chars {
                            chars.next();
                        }
                        if decor_active {
                            out.push_str("\x1b[0;");
                            decor_active = false;
                        } else {
                            out.push_str("\x1b[");
                        }
                        out.push_str(&format!("38;2;{r};{g};{b}m"));
                        emitted_ansi = true;
                        continue;
                    }
                }

                let lower = next_ch.to_ascii_lowercase();
                if let Some(sgr) = legacy_code_to_ansi_fg(lower) {
                    chars.next();
                    if decor_active {
                        out.push_str("\x1b[0;");
                        decor_active = false;
                    } else {
                        out.push_str("\x1b[");
                    }
                    out.push_str(sgr);
                    out.push('m');
                    emitted_ansi = true;
                    continue;
                }
                match lower {
                    'l' => {
                        chars.next();
                        out.push_str("\x1b[1m");
                        decor_active = true;
                        emitted_ansi = true;
                        continue;
                    }
                    'o' => {
                        chars.next();
                        out.push_str("\x1b[3m");
                        decor_active = true;
                        emitted_ansi = true;
                        continue;
                    }
                    'n' => {
                        chars.next();
                        out.push_str("\x1b[4m");
                        decor_active = true;
                        emitted_ansi = true;
                        continue;
                    }
                    'm' => {
                        chars.next();
                        out.push_str("\x1b[9m");
                        decor_active = true;
                        emitted_ansi = true;
                        continue;
                    }
                    'k' => {
                        chars.next();
                        continue;
                    }
                    'r' => {
                        chars.next();
                        out.push_str("\x1b[0m");
                        decor_active = false;
                        emitted_ansi = true;
                        continue;
                    }
                    _ => {}
                }
            }
            // Drop any dangling/stray section sign so '§' never leaks to console
            continue;
        }
        out.push(ch);
    }

    if emitted_ansi && !out.ends_with("\x1b[0m") {
        out.push_str("\x1b[0m");
    }
    out
}

/// Strips `§` legacy and `§x§r§r§g§g§b§b` hex formatting sequences without touching literal `&` in text.
fn strip_section_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '§' {
            if let Some(&(_, next_ch)) = chars.peek() {
                if next_ch == 'x' || next_ch == 'X' {
                    let rest = &input[idx..];
                    if let Some((_, _, _, consumed_chars)) = parse_section_hex_sequence(rest) {
                        for _ in 0..consumed_chars {
                            chars.next();
                        }
                        continue;
                    }
                }
                let lower = next_ch.to_ascii_lowercase();
                if lower.is_ascii_hexdigit() || matches!(lower, 'k' | 'l' | 'm' | 'n' | 'o' | 'r') {
                    chars.next();
                    continue;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

pub(crate) fn strip_color_codes_impl(input: &str) -> String {
    let mut chars = input.chars().peekable();
    let mut out = String::with_capacity(input.len());

    while let Some(c) = chars.next() {
        if c == '§' || c == '&' {
            if let Some(&next) = chars.peek() {
                if next == 'x' || next == 'X' {
                    // Skip §x§r§r§g§g§b§b hex sequence (14 chars total: 7 § and 7 hex chars)
                    chars.next(); // consume 'x'
                    let mut hex_parts = 0;
                    while hex_parts < 6 {
                        if let Some(&p) = chars.peek() {
                            if p == '§' || p == '&' {
                                chars.next();
                                if let Some(&h) = chars.peek() {
                                    if h.is_ascii_hexdigit() {
                                        chars.next();
                                        hex_parts += 1;
                                        continue;
                                    }
                                }
                            }
                        }
                        break;
                    }
                    continue;
                } else if next.is_ascii_hexdigit()
                    || matches!(
                        next,
                        'k' | 'l' | 'm' | 'n' | 'o' | 'r' | 'K' | 'L' | 'M' | 'N' | 'O' | 'R'
                    )
                {
                    chars.next();
                    continue;
                }
            }
        }
        out.push(c);
    }

    out
}

fn legacy_code_to_ansi_fg(code: char) -> Option<&'static str> {
    match code {
        '0' => Some("30"),
        '1' => Some("34"),
        '2' => Some("32"),
        '3' => Some("36"),
        '4' => Some("31"),
        '5' => Some("35"),
        '6' => Some("33"),
        '7' => Some("37"),
        '8' => Some("90"),
        '9' => Some("94"),
        'a' => Some("92"),
        'b' => Some("96"),
        'c' => Some("91"),
        'd' => Some("95"),
        'e' => Some("93"),
        'f' => Some("97"),
        _ => None,
    }
}

fn parse_section_hex_sequence(rest: &str) -> Option<(u8, u8, u8, usize)> {
    let mut it = rest.chars();
    if it.next()? != '§' {
        return None;
    }
    let x = it.next()?;
    if x != 'x' && x != 'X' {
        return None;
    }
    let mut digits = [0u8; 6];
    for slot in &mut digits {
        if it.next()? != '§' {
            return None;
        }
        let d = it.next()?;
        let val = d.to_digit(16)? as u8;
        *slot = val;
    }
    let r = (digits[0] << 4) | digits[1];
    let g = (digits[2] << 4) | digits[3];
    let b = (digits[4] << 4) | digits[5];
    // Consumed after the initial '§': 'x' (1) + 6 * ('§' + digit) (12) = 13 chars
    Some((r, g, b, 13))
}

fn json_value_to_minimessage(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.to_string();
    }
    if let Some(arr) = val.as_array() {
        return arr.iter().map(json_value_to_minimessage).collect();
    }
    let Some(obj) = val.as_object() else {
        return String::new();
    };
    let color = obj.get("color").and_then(|v| v.as_str());
    let bold = obj.get("bold").and_then(|v| v.as_bool()).unwrap_or(false);
    let italic = obj.get("italic").and_then(|v| v.as_bool()).unwrap_or(false);
    let underlined = obj
        .get("underlined")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let strikethrough = obj
        .get("strikethrough")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let obfuscated = obj
        .get("obfuscated")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut inner = String::new();
    if let Some(text) = obj.get("text").and_then(|v| v.as_str()) {
        inner.push_str(text);
    }
    if let Some(extra) = obj.get("extra").and_then(|v| v.as_array()) {
        for item in extra {
            inner.push_str(&json_value_to_minimessage(item));
        }
    }

    let mut wrapped = inner;
    if bold {
        wrapped = format!("<bold>{wrapped}</bold>");
    }
    if italic {
        wrapped = format!("<italic>{wrapped}</italic>");
    }
    if underlined {
        wrapped = format!("<underlined>{wrapped}</underlined>");
    }
    if strikethrough {
        wrapped = format!("<strikethrough>{wrapped}</strikethrough>");
    }
    if obfuscated {
        wrapped = format!("<obfuscated>{wrapped}</obfuscated>");
    }
    if let Some(c) = color {
        wrapped = format!("<{c}>{wrapped}</{c}>");
    }
    wrapped
}
