use super::colors::{
    has_rich_minimessage_tags, hsv_to_rgb, is_closing_named_color_tag, legacy_code_to_named_color,
    named_color_tag_to_name, named_color_to_legacy_code, parse_hex_color,
};
use super::serializer::ParsedTextComponent;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SpanStyle {
    pub(crate) color: Option<String>,
    pub(crate) bold: bool,
    pub(crate) italic: bool,
    pub(crate) underlined: bool,
    pub(crate) strikethrough: bool,
    pub(crate) obfuscated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StyledSpan {
    pub(crate) text: String,
    pub(crate) style: SpanStyle,
}

fn has_legacy_section_codes(input: &str) -> bool {
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '§' {
            if let Some(&next) = chars.peek() {
                let lc = next.to_ascii_lowercase();
                if legacy_code_to_named_color(next).is_some()
                    || matches!(lc, 'l' | 'o' | 'n' | 'm' | 'k' | 'r' | 'x')
                {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn parse_input(input: &str) -> ParsedTextComponent {
    let has_rich = has_rich_minimessage_tags(input);
    let has_section = !has_rich && has_legacy_section_codes(input);

    if !has_rich && !has_section {
        return ParsedTextComponent::raw_only(input.to_string());
    }

    let mut spans: Vec<StyledSpan> = Vec::new();
    let mut style = SpanStyle::default();
    if has_rich {
        parse_rich_slice(input, &mut style, &mut spans);
    } else {
        parse_legacy_section_slice(input, &mut style, &mut spans);
    }

    // Merge adjacent spans that share the exact same style
    let mut merged: Vec<StyledSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            if last.style == span.style {
                last.text.push_str(&span.text);
                continue;
            }
        }
        merged.push(span);
    }

    ParsedTextComponent::from_spans(input.to_string(), merged)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagKind {
    Color,
    Bold,
    Italic,
    Underlined,
    Strikethrough,
    Obfuscated,
}

#[derive(Debug, Clone)]
enum TagFrame {
    Color(Option<String>),
    Flag(TagKind, bool),
}

fn pop_tag_frame(
    stack: &mut Vec<TagFrame>,
    kind: TagKind,
    style: &mut SpanStyle,
    tag_color: &mut Option<String>,
) {
    let found_idx = stack.iter().rposition(|f| match (f, kind) {
        (TagFrame::Color(_), TagKind::Color) => true,
        (TagFrame::Flag(k, _), target) => *k == target,
        _ => false,
    });
    if let Some(idx) = found_idx {
        match stack.remove(idx) {
            TagFrame::Color(prev_c) => {
                *tag_color = prev_c.clone();
                style.color = prev_c;
            }
            TagFrame::Flag(TagKind::Bold, prev) => style.bold = prev,
            TagFrame::Flag(TagKind::Italic, prev) => style.italic = prev,
            TagFrame::Flag(TagKind::Underlined, prev) => style.underlined = prev,
            TagFrame::Flag(TagKind::Strikethrough, prev) => style.strikethrough = prev,
            TagFrame::Flag(TagKind::Obfuscated, prev) => style.obfuscated = prev,
            TagFrame::Flag(TagKind::Color, _) => {}
        }
    } else if kind == TagKind::Color {
        *tag_color = None;
        style.color = None;
    } else {
        match kind {
            TagKind::Bold => style.bold = false,
            TagKind::Italic => style.italic = false,
            TagKind::Underlined => style.underlined = false,
            TagKind::Strikethrough => style.strikethrough = false,
            TagKind::Obfuscated => style.obfuscated = false,
            TagKind::Color => {}
        }
    }
}

fn flush_buf(buf: &mut String, style: &SpanStyle, out: &mut Vec<StyledSpan>) {
    if !buf.is_empty() {
        out.push(StyledSpan {
            text: std::mem::take(buf),
            style: style.clone(),
        });
    }
}

fn try_parse_gradient_tag(
    rest: &str,
    current_buf: &mut String,
    style: &SpanStyle,
    spans: &mut Vec<StyledSpan>,
) -> Option<usize> {
    if !rest.starts_with("<gradient:") {
        return None;
    }
    let tag_end = rest.find('>')?;
    let stops_raw = &rest["<gradient:".len()..tag_end];
    let stops: Vec<(u8, u8, u8)> = stops_raw.split(':').filter_map(parse_hex_color).collect();
    if stops.len() < 2 {
        return None;
    }
    let after = &rest[tag_end + 1..];
    let close_rel = after.find("</gradient>")?;
    flush_buf(current_buf, style, spans);

    let inner = &after[..close_rel];
    let chars: Vec<char> = inner.chars().collect();
    let total = chars.len();
    let segs = stops.len() - 1;
    for (i, ch) in chars.into_iter().enumerate() {
        let t_all = if total <= 1 {
            0.0
        } else {
            i as f32 / (total - 1) as f32
        };
        let scaled = t_all * segs as f32;
        let seg_idx = (scaled.floor() as usize).min(segs - 1);
        let local_t = scaled - seg_idx as f32;
        let c1 = stops[seg_idx];
        let c2 = stops[seg_idx + 1];
        let r = (c1.0 as f32 + (c2.0 as f32 - c1.0 as f32) * local_t).round() as u8;
        let g = (c1.1 as f32 + (c2.1 as f32 - c1.1 as f32) * local_t).round() as u8;
        let b = (c1.2 as f32 + (c2.2 as f32 - c1.2 as f32) * local_t).round() as u8;
        let mut char_style = style.clone();
        char_style.color = Some(format!("#{r:02x}{g:02x}{b:02x}"));
        spans.push(StyledSpan {
            text: ch.to_string(),
            style: char_style,
        });
    }
    Some(tag_end + 1 + close_rel + "</gradient>".len())
}

fn try_parse_rainbow_tag(
    rest: &str,
    current_buf: &mut String,
    style: &SpanStyle,
    spans: &mut Vec<StyledSpan>,
) -> Option<usize> {
    let after = rest.strip_prefix("<rainbow>")?;
    let close_rel = after.find("</rainbow>")?;
    flush_buf(current_buf, style, spans);

    let inner = &after[..close_rel];
    let chars: Vec<char> = inner.chars().collect();
    let total = chars.len().max(1);
    for (i, ch) in chars.into_iter().enumerate() {
        let h = (i as f32 / total as f32) * 360.0;
        let (r, g, b) = hsv_to_rgb(h, 1.0, 1.0);
        let mut char_style = style.clone();
        char_style.color = Some(format!("#{r:02x}{g:02x}{b:02x}"));
        spans.push(StyledSpan {
            text: ch.to_string(),
            style: char_style,
        });
    }
    Some("<rainbow>".len() + close_rel + "</rainbow>".len())
}

fn try_parse_angle_tag(
    rest: &str,
    current_buf: &mut String,
    style: &mut SpanStyle,
    spans: &mut Vec<StyledSpan>,
    tag_stack: &mut Vec<TagFrame>,
    active_tag_color: &mut Option<String>,
) -> Option<usize> {
    if !rest.starts_with('<') {
        return None;
    }
    let close_rel = rest.find('>')?;
    let tag = &rest[..=close_rel];

    if tag.starts_with("<#") && tag.len() == 9 {
        if let Some((r, g, b)) = tag.get(1..8).and_then(parse_hex_color) {
            flush_buf(current_buf, style, spans);
            tag_stack.push(TagFrame::Color(active_tag_color.clone()));
            let hex = format!("#{r:02x}{g:02x}{b:02x}");
            *active_tag_color = Some(hex.clone());
            style.color = Some(hex);
            return Some(close_rel + 1);
        }
    }
    if tag.starts_with("</#")
        && tag.len() == 10
        && tag.get(2..9).and_then(parse_hex_color).is_some()
    {
        flush_buf(current_buf, style, spans);
        pop_tag_frame(tag_stack, TagKind::Color, style, active_tag_color);
        return Some(close_rel + 1);
    }
    if let Some(color_arg) = tag
        .strip_prefix("<color:")
        .and_then(|s| s.strip_suffix('>'))
    {
        let clean_arg = color_arg.trim();
        let resolved = if let Some((r, g, b)) = parse_hex_color(clean_arg) {
            Some(format!("#{r:02x}{g:02x}{b:02x}"))
        } else if named_color_to_legacy_code(clean_arg).is_some() {
            Some(clean_arg.to_string())
        } else {
            None
        };
        if let Some(c) = resolved {
            flush_buf(current_buf, style, spans);
            tag_stack.push(TagFrame::Color(active_tag_color.clone()));
            *active_tag_color = Some(c.clone());
            style.color = Some(c);
            return Some(close_rel + 1);
        }
    }
    if tag.starts_with("<click:")
        || tag == "</click>"
        || tag.starts_with("<hover:")
        || tag == "</hover>"
    {
        return Some(close_rel + 1);
    }
    if let Some(named) = named_color_tag_to_name(tag) {
        flush_buf(current_buf, style, spans);
        tag_stack.push(TagFrame::Color(active_tag_color.clone()));
        *active_tag_color = Some(named.to_string());
        style.color = Some(named.to_string());
        return Some(close_rel + 1);
    }
    if is_closing_named_color_tag(tag) {
        flush_buf(current_buf, style, spans);
        pop_tag_frame(tag_stack, TagKind::Color, style, active_tag_color);
        return Some(close_rel + 1);
    }

    let matched = apply_style_flag_tag(tag, current_buf, style, spans, tag_stack, active_tag_color);
    if matched {
        Some(close_rel + 1)
    } else {
        None
    }
}

fn apply_style_flag_tag(
    tag: &str,
    current_buf: &mut String,
    style: &mut SpanStyle,
    spans: &mut Vec<StyledSpan>,
    tag_stack: &mut Vec<TagFrame>,
    active_tag_color: &mut Option<String>,
) -> bool {
    match tag {
        "<bold>" => {
            flush_buf(current_buf, style, spans);
            tag_stack.push(TagFrame::Flag(TagKind::Bold, style.bold));
            style.bold = true;
            true
        }
        "</bold>" => {
            flush_buf(current_buf, style, spans);
            pop_tag_frame(tag_stack, TagKind::Bold, style, active_tag_color);
            true
        }
        "<italic>" => {
            flush_buf(current_buf, style, spans);
            tag_stack.push(TagFrame::Flag(TagKind::Italic, style.italic));
            style.italic = true;
            true
        }
        "</italic>" => {
            flush_buf(current_buf, style, spans);
            pop_tag_frame(tag_stack, TagKind::Italic, style, active_tag_color);
            true
        }
        "<underlined>" => {
            flush_buf(current_buf, style, spans);
            tag_stack.push(TagFrame::Flag(TagKind::Underlined, style.underlined));
            style.underlined = true;
            true
        }
        "</underlined>" => {
            flush_buf(current_buf, style, spans);
            pop_tag_frame(tag_stack, TagKind::Underlined, style, active_tag_color);
            true
        }
        "<strikethrough>" => {
            flush_buf(current_buf, style, spans);
            tag_stack.push(TagFrame::Flag(TagKind::Strikethrough, style.strikethrough));
            style.strikethrough = true;
            true
        }
        "</strikethrough>" => {
            flush_buf(current_buf, style, spans);
            pop_tag_frame(tag_stack, TagKind::Strikethrough, style, active_tag_color);
            true
        }
        "<obfuscated>" => {
            flush_buf(current_buf, style, spans);
            tag_stack.push(TagFrame::Flag(TagKind::Obfuscated, style.obfuscated));
            style.obfuscated = true;
            true
        }
        "</obfuscated>" => {
            flush_buf(current_buf, style, spans);
            pop_tag_frame(tag_stack, TagKind::Obfuscated, style, active_tag_color);
            true
        }
        "<reset>" => {
            flush_buf(current_buf, style, spans);
            tag_stack.clear();
            *active_tag_color = None;
            *style = SpanStyle::default();
            true
        }
        _ => false,
    }
}

fn try_parse_legacy_code(
    rest: &str,
    current_buf: &mut String,
    style: &mut SpanStyle,
    spans: &mut Vec<StyledSpan>,
    active_tag_color: &Option<String>,
) -> Option<usize> {
    try_parse_legacy_code_with_mode(rest, current_buf, style, spans, active_tag_color, true)
}

fn try_parse_legacy_code_with_mode(
    rest: &str,
    current_buf: &mut String,
    style: &mut SpanStyle,
    spans: &mut Vec<StyledSpan>,
    active_tag_color: &Option<String>,
    allow_ampersand: bool,
) -> Option<usize> {
    let starts_valid = rest.starts_with('§') || (allow_ampersand && rest.starts_with('&'));
    if !starts_valid || rest.len() < 2 {
        return None;
    }
    let mut it = rest.chars();
    let prefix = it.next()?;
    let code = it.next()?;
    let step = prefix.len_utf8() + code.len_utf8();

    if code.eq_ignore_ascii_case(&'x') {
        let mut hex = String::with_capacity(6);
        let mut hex_len = 0usize;
        let mut valid = true;
        for _ in 0..6 {
            let (Some(p), Some(h)) = (it.next(), it.next()) else {
                valid = false;
                break;
            };
            if !(p == '§' || (allow_ampersand && p == '&')) || !h.is_ascii_hexdigit() {
                valid = false;
                break;
            }
            hex.push(h.to_ascii_lowercase());
            hex_len += p.len_utf8() + h.len_utf8();
        }
        if valid {
            flush_buf(current_buf, style, spans);
            *style = SpanStyle {
                color: Some(format!("#{hex}")),
                ..SpanStyle::default()
            };
            return Some(step + hex_len);
        }
    }

    if let Some(named) = legacy_code_to_named_color(code) {
        flush_buf(current_buf, style, spans);
        *style = SpanStyle {
            color: Some(named.to_string()),
            ..SpanStyle::default()
        };
        return Some(step);
    }

    match code.to_ascii_lowercase() {
        'l' => {
            flush_buf(current_buf, style, spans);
            style.bold = true;
            Some(step)
        }
        'o' => {
            flush_buf(current_buf, style, spans);
            style.italic = true;
            Some(step)
        }
        'n' => {
            flush_buf(current_buf, style, spans);
            style.underlined = true;
            Some(step)
        }
        'm' => {
            flush_buf(current_buf, style, spans);
            style.strikethrough = true;
            Some(step)
        }
        'k' => {
            flush_buf(current_buf, style, spans);
            style.obfuscated = true;
            Some(step)
        }
        'r' => {
            flush_buf(current_buf, style, spans);
            *style = SpanStyle {
                color: active_tag_color.clone(),
                ..SpanStyle::default()
            };
            Some(step)
        }
        _ => None,
    }
}

fn parse_legacy_section_slice(input: &str, style: &mut SpanStyle, spans: &mut Vec<StyledSpan>) {
    let mut pos = 0usize;
    let mut current_buf = String::new();
    while pos < input.len() {
        let rest = &input[pos..];
        if let Some(consumed) =
            try_parse_legacy_code_with_mode(rest, &mut current_buf, style, spans, &None, false)
        {
            pos += consumed;
            continue;
        }
        if let Some(ch) = rest.chars().next() {
            current_buf.push(ch);
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    flush_buf(&mut current_buf, style, spans);
}

fn parse_rich_slice(input: &str, style: &mut SpanStyle, spans: &mut Vec<StyledSpan>) {
    let mut pos = 0usize;
    let mut current_buf = String::new();
    let mut tag_stack: Vec<TagFrame> = Vec::new();
    let mut active_tag_color: Option<String> = None;

    while pos < input.len() {
        let rest = &input[pos..];

        if let Some(consumed) = try_parse_gradient_tag(rest, &mut current_buf, style, spans) {
            pos += consumed;
            continue;
        }
        if let Some(consumed) = try_parse_rainbow_tag(rest, &mut current_buf, style, spans) {
            pos += consumed;
            continue;
        }
        if let Some(consumed) = try_parse_angle_tag(
            rest,
            &mut current_buf,
            style,
            spans,
            &mut tag_stack,
            &mut active_tag_color,
        ) {
            pos += consumed;
            continue;
        }
        if let Some(hex_slice) = rest.get(2..8).filter(|_| rest.starts_with("&#")) {
            if let Some((r, g, b)) = parse_hex_color(hex_slice) {
                flush_buf(&mut current_buf, style, spans);
                style.color = Some(format!("#{r:02x}{g:02x}{b:02x}"));
                pos += 8;
                continue;
            }
        }
        if let Some(consumed) =
            try_parse_legacy_code(rest, &mut current_buf, style, spans, &active_tag_color)
        {
            pos += consumed;
            continue;
        }

        if let Some(ch) = rest.chars().next() {
            current_buf.push(ch);
            pos += ch.len_utf8();
        } else {
            break;
        }
    }

    flush_buf(&mut current_buf, style, spans);
}
