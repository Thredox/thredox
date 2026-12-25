use mc_protocol::{PacketRegistry, RawPacket};

pub fn parse_port_from_addr(addr: &str) -> u16 {
    addr.rsplit_once(':')
        .and_then(|(_, p)| p.parse().ok())
        .unwrap_or(25565)
}

/// Strips Minecraft color/formatting codes (§x and &x), control characters, and normalizes extraneous whitespace from kick reasons.
pub fn clean_kick_text(text: &str) -> String {
    let mut s = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if (c == '§' || c == '&')
            && chars
                .peek()
                .is_some_and(|next| next.is_ascii_alphanumeric())
        {
            chars.next(); // skip formatting code
        } else if !c.is_control() {
            s.push(c);
        }
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    words.join(" ")
}

/// Represents an intercepted player command and its cryptographic LastSeenMessages offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCommand {
    pub text: String,
    pub last_seen_offset: Option<i32>,
}

/// Extracts the `LastSeenMessages` offset from a 1.19.3+ `SessionPlayerCommandPacket`.
pub fn extract_session_command_last_seen_offset(
    pkt: &RawPacket,
    protocol_version: i32,
) -> Option<i32> {
    if protocol_version < 761
        || !PacketRegistry::is_serverbound_command_packet(pkt.id(), protocol_version)
    {
        return None;
    }

    let mut slice = &pkt.payload()[..];
    mc_protocol::read_string(&mut slice, 32767).ok()?;

    let session_cmd_id = if protocol_version >= 775 {
        0x08
    } else if protocol_version >= 771 {
        0x07
    } else if protocol_version >= 768 {
        0x06
    } else if protocol_version >= 766 {
        0x05
    } else {
        0x04
    };

    if pkt.id() != session_cmd_id || slice.len() < 16 {
        return None;
    }

    slice = &slice[16..]; // skip timestamp (8 bytes) + salt (8 bytes)
    let arg_count = mc_protocol::read_varint(&mut slice).ok()?;
    if arg_count < 0 || (arg_count as usize) > slice.len() / 257 {
        return None;
    }
    for _ in 0..arg_count {
        mc_protocol::read_string(&mut slice, 16).ok()?;
        if slice.len() < 256 {
            return None;
        }
        slice = &slice[256..];
    }
    mc_protocol::read_varint(&mut slice).ok()
}

/// Extracts player chat message or command text and signed chat offset from client packets across 1.7.x - 26.x
/// using the provided dynamic CommandRegistry.
pub fn parse_command_detailed(
    pkt: &RawPacket,
    protocol_version: i32,
    command_registry: &crate::command::CommandRegistry,
) -> Option<ParsedCommand> {
    if !PacketRegistry::is_serverbound_command_packet(pkt.id(), protocol_version) {
        return None;
    }

    let payload = pkt.payload();
    let mut slice = &payload[..];
    if let Ok(text) = mc_protocol::read_string(&mut slice, 32767) {
        let trimmed = text.trim();
        let last_seen_offset = extract_session_command_last_seen_offset(pkt, protocol_version);

        if protocol_version >= 759 {
            // 1.19+ PlayerCommand packets store the command string without leading '/'
            let cmd_name = trimmed.trim_start_matches('/');
            let first_word = cmd_name
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_lowercase();
            if command_registry.has_root(&first_word) {
                return Some(ParsedCommand {
                    text: format!("/{}", cmd_name),
                    last_seen_offset,
                });
            }
        } else {
            // Pre-1.19 (1.7.2 - 1.18.2): Commands are sent in ChatMessage packet and MUST start with '/'
            if trimmed.starts_with('/') {
                let cmd_name = trimmed.trim_start_matches('/');
                let first_word = cmd_name
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_lowercase();
                if command_registry.has_root(&first_word) {
                    return Some(ParsedCommand {
                        text: trimmed.to_string(),
                        last_seen_offset: None,
                    });
                }
            }
        }
    }
    None
}

/// Fallback variant of parse_command_detailed that uses standard built-in command roots.
pub fn parse_command_detailed_default(
    pkt: &RawPacket,
    protocol_version: i32,
) -> Option<ParsedCommand> {
    static DEFAULT_REGISTRY: std::sync::OnceLock<crate::command::CommandRegistry> =
        std::sync::OnceLock::new();
    let reg = DEFAULT_REGISTRY.get_or_init(crate::command::CommandRegistry::new);
    parse_command_detailed(pkt, protocol_version, reg)
}

/// Parses command text from client packet across 1.7.x - 26.x.
pub fn parse_command(pkt: &RawPacket, protocol_version: i32) -> Option<String> {
    parse_command_detailed_default(pkt, protocol_version).map(|p| p.text)
}
