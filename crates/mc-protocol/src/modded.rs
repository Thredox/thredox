use crate::error::ProtocolError;
use crate::forwarding::{PlayerProfile, ProfileProperty};
use crate::string::{read_string, write_string};
use bytes::{Buf, BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};

/// Legacy 1.8 - 1.12.2 Forge handshake hostname token appended after the host.
pub const LEGACY_FML_HANDSHAKE_TOKEN: &str = "\0FML\0";
/// Modern Forge 1.13 - 1.17.1 handshake hostname token.
pub const MODERN_FML2_HANDSHAKE_TOKEN: &str = "\0FML2\0";
/// Modern Forge 1.18 - 1.20.1 handshake hostname token.
pub const MODERN_FML3_HANDSHAKE_TOKEN: &str = "\0FML3\0";
/// Modern Forge 1.20.2+ token prefix inside null-delimited handshake segments.
pub const MODERN_FORGE_TOKEN: &str = "FORGE";
/// Default Modern Forge / NeoForge 1.20.2+ handshake hostname marker.
pub const MODERN_FORGE_HANDSHAKE_TOKEN: &str = "\0FORGE\0";

/// Plugin channel used by Legacy Forge 1.7 - 1.12.2 Play-phase handshakes.
pub const FML_LEGACY_HANDSHAKE_CHANNEL: &str = "FML|HS";
/// Plugin channel used by Modern Forge 1.13 - 1.20.1 Login-phase handshakes.
pub const FML_LOGIN_WRAPPER_CHANNEL: &str = "fml:loginwrapper";
/// Inner/modern Forge handshake channel.
pub const FML_HANDSHAKE_CHANNEL: &str = "fml:handshake";

/// Single mod entry reported in Legacy Forge `ModList` and Status `modinfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModEntry {
    #[serde(rename = "modid")]
    pub id: String,
    pub version: String,
}

/// Server List Ping and session mod metadata matching Minecraft / Forge JSON schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModInfo {
    #[serde(rename = "type")]
    pub mod_type: String,
    #[serde(rename = "modList")]
    pub mod_list: Vec<ModEntry>,
}

impl ModInfo {
    /// Default FML Server List Ping payload (`{"type":"FML","modList":[]}`).
    pub fn default_fml() -> Self {
        Self {
            mod_type: "FML".to_string(),
            mod_list: Vec::new(),
        }
    }

    /// Creates a `ModInfo` record with `"FML"` type and the given mod list.
    pub fn new_fml(mod_list: Vec<ModEntry>) -> Self {
        Self {
            mod_type: "FML".to_string(),
            mod_list,
        }
    }
}

/// Captured client mod list from Legacy Forge `FML|HS` `ModList`.
pub type ClientModList = Vec<ModEntry>;

/// Client connection classification extracted from Handshake server address & protocol version.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ModdedClientKind {
    #[default]
    Vanilla,
    LegacyForge,
    ModernForge {
        marker: String,
    },
}

/// Standard connection classification type alias.
pub type ConnectionType = ModdedClientKind;

impl ModdedClientKind {
    /// Parses a raw Handshake `server_address` and `protocol_version` into `(clean_vhost, ConnectionType)`.
    /// Strips trailing SRV dots and any null-delimited forwarding/modded suffix from `clean_vhost`
    /// while validating only legitimate Forge/FML/NeoForge handshake markers.
    pub fn parse_handshake_address(
        raw_server_address: &str,
        protocol_version: i32,
    ) -> (String, Self) {
        let mut parts = raw_server_address.split('\0');
        let raw_host = parts.next().unwrap_or(raw_server_address);
        let clean_host = raw_host.trim_end_matches('.').to_string();

        let Some(null_idx) = raw_server_address.find('\0') else {
            return (clean_host, Self::Vanilla);
        };
        let tail = &raw_server_address[null_idx..];

        let detected = Self::detect_marker_in_tail(tail, protocol_version);
        (clean_host, detected)
    }

    fn detect_marker_in_tail(tail: &str, protocol_version: i32) -> Self {
        let segments: Vec<&str> = tail.split('\0').skip(1).collect();
        for (idx, seg) in segments.iter().enumerate() {
            let has_trailing_null = idx + 1 < segments.len();
            if *seg == "FML" && protocol_version < 393 {
                return Self::LegacyForge;
            }
            if *seg == "FML2" && protocol_version >= 393 {
                return Self::ModernForge {
                    marker: MODERN_FML2_HANDSHAKE_TOKEN.to_string(),
                };
            }
            if *seg == "FML3" && protocol_version >= 393 {
                return Self::ModernForge {
                    marker: MODERN_FML3_HANDSHAKE_TOKEN.to_string(),
                };
            }
            if let Some(rest) = seg.strip_prefix(MODERN_FORGE_TOKEN) {
                if protocol_version >= 764
                    && (rest.is_empty()
                        || (rest.bytes().all(|b| b.is_ascii_digit())
                            && rest.parse::<u32>().is_ok()))
                {
                    let marker = if has_trailing_null {
                        format!("\0{seg}\0")
                    } else {
                        format!("\0{seg}")
                    };
                    return Self::ModernForge { marker };
                }
            }
        }
        Self::Vanilla
    }

    /// Reconstructs a `ConnectionType` from an extracted token string (with or without leading `\0`).
    pub fn from_token_and_protocol(token: &str, protocol_version: i32) -> Option<Self> {
        let normalized_tail = if token.starts_with('\0') {
            token.to_string()
        } else {
            format!("\0{token}")
        };
        let kind = Self::detect_marker_in_tail(&normalized_tail, protocol_version);
        if kind.is_modded() {
            Some(kind)
        } else {
            None
        }
    }

    /// Returns the wire handshake marker (always starting with `\0`) if modded.
    pub fn marker(&self) -> Option<&str> {
        match self {
            Self::Vanilla => None,
            Self::LegacyForge => Some(LEGACY_FML_HANDSHAKE_TOKEN),
            Self::ModernForge { marker } => Some(marker.as_str()),
        }
    }

    /// Returns true if this connection uses Legacy 1.7-1.12.2 Forge (`\0FML\0`).
    pub fn is_legacy_forge(&self) -> bool {
        matches!(self, Self::LegacyForge)
    }

    /// Returns true if this connection uses Modern Forge / NeoForge (`FML2`, `FML3`, `FORGE`).
    pub fn is_modern_forge(&self) -> bool {
        matches!(self, Self::ModernForge { .. })
    }

    /// Returns true if this connection is standard Vanilla.
    pub fn is_vanilla(&self) -> bool {
        matches!(self, Self::Vanilla)
    }

    /// Returns true if any Forge/NeoForge marker was detected.
    pub fn is_modded(&self) -> bool {
        !self.is_vanilla()
    }

    /// Returns true when a connection on `1.7.x` (`protocol <= 5`) could be an unmarked 1.7 Forge client.
    pub fn is_undetermined_17(&self, protocol_version: i32) -> bool {
        self.is_vanilla() && protocol_version <= 5
    }

    /// Appends the modded marker (if any) to an already-cleaned hostname.
    pub fn append_to_clean_host(&self, clean_host: &str) -> String {
        match self.marker() {
            Some(m) => format!("{clean_host}{m}"),
            None => clean_host.to_string(),
        }
    }

    /// Adds connection-type-specific GameProfile properties when required by forwarding mode.
    /// Under legacy forwarding, appends `forgeClient = "true"` for Legacy Forge clients.
    pub fn add_game_profile_tokens_if_required(
        &self,
        profile: &PlayerProfile,
        is_legacy_forwarding: bool,
    ) -> PlayerProfile {
        if !self.is_legacy_forge() || !is_legacy_forwarding {
            return profile.clone();
        }
        let mut updated = profile.clone();
        if !updated.properties.iter().any(|p| p.name == "forgeClient") {
            updated.properties.push(ProfileProperty {
                name: "forgeClient".to_string(),
                value: "true".to_string(),
                signature: None,
            });
        }
        updated
    }
}

/// Reads a Minecraft 1.7.x Forge extended short (`u16` low with `0x8000` flag + optional `u8` high).
pub fn read_extended_forge_short(buf: &mut &[u8]) -> Result<usize, ProtocolError> {
    if buf.remaining() < 2 {
        return Err(ProtocolError::Incomplete);
    }
    let mut low = u32::from(buf.get_u16());
    let mut high = 0u32;
    if (low & 0x8000) != 0 {
        low &= 0x7FFF;
        if !buf.has_remaining() {
            return Err(ProtocolError::Incomplete);
        }
        high = u32::from(buf.get_u8());
    }
    Ok((((high & 0xFF) << 15) | low) as usize)
}

/// Writes a Minecraft 1.7.x Forge extended short (2 bytes when `< 0x8000`, 3 bytes up to `0x7FFFFF`).
pub fn write_extended_forge_short(buf: &mut BytesMut, len: usize) -> Result<(), ProtocolError> {
    if len > 0x7F_FFFF {
        return Err(ProtocolError::PacketTooLarge {
            max: 0x7F_FFFF,
            actual: len,
        });
    }
    let mut low = (len & 0x7FFF) as u16;
    let high = ((len & 0x7F_8000) >> 15) as u8;
    if high != 0 {
        low |= 0x8000;
    }
    buf.put_u16(low);
    if high != 0 {
        buf.put_u8(high);
    }
    Ok(())
}

/// Decodes a Play/Config `PluginMessage` payload into `(channel, data_slice)` across `1.7.2`–`26.3` without copying data.
pub fn decode_plugin_message_view(
    payload: &[u8],
    protocol_version: i32,
) -> Result<(String, &[u8]), ProtocolError> {
    let mut slice = payload;
    let channel = read_string(&mut slice, 32_767)?;
    let data = if protocol_version < 47 {
        let len = read_extended_forge_short(&mut slice)?;
        if slice.len() < len {
            return Err(ProtocolError::Incomplete);
        }
        &slice[..len]
    } else {
        slice
    };
    Ok((channel, data))
}

/// Decodes a Play/Config `PluginMessage` payload into `(channel, data)` across `1.7.2`–`26.3`.
pub fn decode_plugin_message_payload(
    payload: &[u8],
    protocol_version: i32,
) -> Result<(String, Bytes), ProtocolError> {
    let (channel, data) = decode_plugin_message_view(payload, protocol_version)?;
    Ok((channel, Bytes::copy_from_slice(data)))
}

/// Encodes a Play/Config `PluginMessage` payload `(channel, data)` adapting `1.7.x` length prefixing.
pub fn encode_plugin_message_payload(
    channel: &str,
    data: &[u8],
    protocol_version: i32,
) -> Result<Bytes, ProtocolError> {
    let mut buf = BytesMut::with_capacity(channel.len() + data.len() + 8);
    write_string(&mut buf, channel);
    if protocol_version < 47 {
        write_extended_forge_short(&mut buf, data.len())?;
    }
    buf.put_slice(data);
    Ok(buf.freeze())
}
