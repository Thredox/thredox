use crate::{ffi, OnlinePlayer, Uuid};

pub fn online_count() -> usize {
    ffi::host_online_count().max(0) as usize
}

pub fn online_players() -> Vec<OnlinePlayer> {
    let raw = ffi::host_online_players();
    let Ok(s) = core::str::from_utf8(&raw) else {
        return Vec::new();
    };
    parse_online_players_json(s)
}

pub fn broadcast(message: &str) {
    ffi::host_broadcast(message);
}

pub fn register_command(name: &str) -> bool {
    ffi::host_register_command(name)
}

pub(crate) fn parse_online_players_json(input: &str) -> Vec<OnlinePlayer> {
    parse_json_string_objects(input)
        .into_iter()
        .filter_map(|fields| {
            let mut uuid_opt: Option<Uuid> = None;
            let mut username = String::new();
            let mut server = String::new();
            for (key, val) in fields {
                match key.as_str() {
                    "uuid" => uuid_opt = Uuid::parse_str(&val),
                    "username" => username = val,
                    "server" => server = val,
                    _ => {}
                }
            }
            uuid_opt.map(|uuid| OnlinePlayer {
                uuid,
                username,
                server,
            })
        })
        .collect()
}

pub(crate) fn parse_json_string_objects(input: &str) -> Vec<Vec<(String, String)>> {
    let mut result = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;

    fn skip_ws(bytes: &[u8], i: &mut usize) {
        while *i < bytes.len() && bytes[*i].is_ascii_whitespace() {
            *i += 1;
        }
    }

    fn parse_json_string(bytes: &[u8], i: &mut usize) -> Option<String> {
        skip_ws(bytes, i);
        if *i >= bytes.len() || bytes[*i] != b'"' {
            return None;
        }
        *i += 1;
        let mut out = String::new();
        while *i < bytes.len() {
            let b = bytes[*i];
            if b == b'"' {
                *i += 1;
                return Some(out);
            }
            if b == b'\\' {
                *i += 1;
                if *i >= bytes.len() {
                    return None;
                }
                match bytes[*i] {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'u' => {
                        if *i + 4 < bytes.len() {
                            if let Ok(hex_str) = core::str::from_utf8(&bytes[*i + 1..*i + 5]) {
                                if let Ok(code) = u32::from_str_radix(hex_str, 16) {
                                    if let Some(ch) = char::from_u32(code) {
                                        out.push(ch);
                                    }
                                }
                            }
                            *i += 4;
                        }
                    }
                    other => out.push(other as char),
                }
                *i += 1;
            } else {
                let start = *i;
                while *i < bytes.len() && bytes[*i] != b'"' && bytes[*i] != b'\\' {
                    *i += 1;
                }
                if let Ok(chunk) = core::str::from_utf8(&bytes[start..*i]) {
                    out.push_str(chunk);
                }
            }
        }
        None
    }

    skip_ws(bytes, &mut i);
    if i >= bytes.len() || bytes[i] != b'[' {
        return result;
    }
    i += 1;

    while i < bytes.len() {
        skip_ws(bytes, &mut i);
        if i >= bytes.len() || bytes[i] == b']' {
            break;
        }
        if bytes[i] == b',' {
            i += 1;
            continue;
        }
        if bytes[i] != b'{' {
            break;
        }
        i += 1;

        let mut fields = Vec::new();
        while i < bytes.len() {
            skip_ws(bytes, &mut i);
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b'}' {
                i += 1;
                break;
            }
            if bytes[i] == b',' {
                i += 1;
                continue;
            }
            let Some(key) = parse_json_string(bytes, &mut i) else {
                break;
            };
            skip_ws(bytes, &mut i);
            if i >= bytes.len() || bytes[i] != b':' {
                break;
            }
            i += 1;
            let Some(val) = parse_json_string(bytes, &mut i) else {
                break;
            };
            fields.push((key, val));
        }
        result.push(fields);
    }

    result
}
