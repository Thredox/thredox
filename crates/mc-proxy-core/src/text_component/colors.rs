pub(crate) fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let clean = s.trim().trim_start_matches('#');
    if clean.len() != 6 || !clean.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(clean.get(0..2)?, 16).ok()?;
    let g = u8::from_str_radix(clean.get(2..4)?, 16).ok()?;
    let b = u8::from_str_radix(clean.get(4..6)?, 16).ok()?;
    Some((r, g, b))
}

pub(crate) fn rgb_to_minecraft_hex(r: u8, g: u8, b: u8) -> String {
    format!(
        "§x§{:x}§{:x}§{:x}§{:x}§{:x}§{:x}",
        (r >> 4) & 0xF,
        r & 0xF,
        (g >> 4) & 0xF,
        g & 0xF,
        (b >> 4) & 0xF,
        b & 0xF
    )
}

pub(crate) fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r_prime, g_prime, b_prime) = if (0.0..60.0).contains(&h) {
        (c, x, 0.0)
    } else if (60.0..120.0).contains(&h) {
        (x, c, 0.0)
    } else if (120.0..180.0).contains(&h) {
        (0.0, c, x)
    } else if (180.0..240.0).contains(&h) {
        (0.0, x, c)
    } else if (240.0..300.0).contains(&h) {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    (
        ((r_prime + m) * 255.0).clamp(0.0, 255.0).round() as u8,
        ((g_prime + m) * 255.0).clamp(0.0, 255.0).round() as u8,
        ((b_prime + m) * 255.0).clamp(0.0, 255.0).round() as u8,
    )
}

pub(crate) fn legacy_code_to_named_color(code: char) -> Option<&'static str> {
    match code.to_ascii_lowercase() {
        '0' => Some("black"),
        '1' => Some("dark_blue"),
        '2' => Some("dark_green"),
        '3' => Some("dark_aqua"),
        '4' => Some("dark_red"),
        '5' => Some("dark_purple"),
        '6' => Some("gold"),
        '7' => Some("gray"),
        '8' => Some("dark_gray"),
        '9' => Some("blue"),
        'a' => Some("green"),
        'b' => Some("aqua"),
        'c' => Some("red"),
        'd' => Some("light_purple"),
        'e' => Some("yellow"),
        'f' => Some("white"),
        _ => None,
    }
}

pub(crate) fn named_color_to_legacy_code(name: &str) -> Option<&'static str> {
    match name {
        "black" => Some("0"),
        "dark_blue" => Some("1"),
        "dark_green" => Some("2"),
        "dark_aqua" => Some("3"),
        "dark_red" => Some("4"),
        "dark_purple" => Some("5"),
        "gold" => Some("6"),
        "gray" => Some("7"),
        "dark_gray" => Some("8"),
        "blue" => Some("9"),
        "green" => Some("a"),
        "aqua" => Some("b"),
        "red" => Some("c"),
        "light_purple" => Some("d"),
        "yellow" => Some("e"),
        "white" => Some("f"),
        _ => None,
    }
}

pub(crate) fn named_color_tag_to_name(tag: &str) -> Option<&'static str> {
    match tag {
        "<black>" => Some("black"),
        "<dark_blue>" => Some("dark_blue"),
        "<dark_green>" => Some("dark_green"),
        "<dark_aqua>" => Some("dark_aqua"),
        "<dark_red>" => Some("dark_red"),
        "<dark_purple>" => Some("dark_purple"),
        "<gold>" => Some("gold"),
        "<gray>" => Some("gray"),
        "<dark_gray>" => Some("dark_gray"),
        "<blue>" => Some("blue"),
        "<green>" => Some("green"),
        "<aqua>" => Some("aqua"),
        "<red>" => Some("red"),
        "<light_purple>" => Some("light_purple"),
        "<yellow>" => Some("yellow"),
        "<white>" => Some("white"),
        _ => None,
    }
}

pub(crate) fn is_closing_named_color_tag(tag: &str) -> bool {
    matches!(
        tag,
        "</black>"
            | "</dark_blue>"
            | "</dark_green>"
            | "</dark_aqua>"
            | "</dark_red>"
            | "</dark_purple>"
            | "</gold>"
            | "</gray>"
            | "</dark_gray>"
            | "</blue>"
            | "</green>"
            | "</aqua>"
            | "</red>"
            | "</light_purple>"
            | "</yellow>"
            | "</white>"
            | "</color>"
    )
}

pub(crate) fn has_rich_minimessage_tags(input: &str) -> bool {
    input.contains("<gradient:")
        || input.contains("<rainbow>")
        || input.contains("&#")
        || input.contains("<#")
        || input.contains("</#")
        || input.contains("<color:")
        || input.contains("</color>")
        || [
            "<black>",
            "<dark_blue>",
            "<dark_green>",
            "<dark_aqua>",
            "<dark_red>",
            "<dark_purple>",
            "<gold>",
            "<gray>",
            "<dark_gray>",
            "<blue>",
            "<green>",
            "<aqua>",
            "<red>",
            "<light_purple>",
            "<yellow>",
            "<white>",
            "<bold>",
            "<italic>",
            "<underlined>",
            "<strikethrough>",
            "<obfuscated>",
            "<reset>",
        ]
        .iter()
        .any(|t| input.contains(t))
}

pub(crate) fn legacy_ampersand_to_section_only(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if c == '&' {
            if let Some(&(_, next)) = chars.peek() {
                if next.is_ascii_hexdigit()
                    || matches!(
                        next,
                        'k' | 'l' | 'm' | 'n' | 'o' | 'r' | 'K' | 'L' | 'M' | 'N' | 'O' | 'R'
                    )
                {
                    chars.next();
                    out.push('§');
                    out.push(next.to_ascii_lowercase());
                    continue;
                }
            }
        }
        out.push(c);
    }
    out
}
