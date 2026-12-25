use crate::error::ProtocolError;
use crate::string::{read_string, write_string};
use crate::uuid_helper::{read_uuid, write_uuid};
use crate::varint::{read_varint, write_varint};
use bytes::{Buf, BufMut, BytesMut};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

pub const MODERN_FORWARDING_CHANNEL: &str = "velocity:player_info";
pub const MODERN_FORWARDING_VERSION_DEFAULT: u32 = 1;
pub const MODERN_FORWARDING_VERSION_MAX: u32 = 4;

type HmacSha256 = Hmac<Sha256>;

/// A single property in a player's game profile (e.g., textures).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileProperty {
    pub name: String,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// A player profile sent across the proxy to the backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerProfile {
    pub id: Uuid,
    pub name: String,
    pub properties: Vec<ProfileProperty>,
}

/// An optional Mojang-signed player key forwarded to the backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardedPlayerKey {
    pub expires_at: i64,
    pub public_key: Vec<u8>,
    pub key_signature: Vec<u8>,
    pub signature_holder: Option<Uuid>,
}

/// The decoded data from a Modern Forwarding payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardedPlayerData {
    pub version: u32,
    pub client_address: String,
    pub profile: PlayerProfile,
    pub player_key: Option<ForwardedPlayerKey>,
}

/// Encodes and signs Modern Forwarding data.
/// Returns the full payload: `[32 bytes HMAC-SHA256 signature][serialized payload]`.
pub fn create_modern_forwarding_data(
    secret: &[u8],
    client_address: &str,
    profile: &PlayerProfile,
    version: u32,
) -> Result<Vec<u8>, ProtocolError> {
    create_modern_forwarding_data_ext(secret, client_address, profile, version, None)
}

/// Encodes and signs Modern Forwarding data supporting optional v2/v3 PlayerKey.
pub fn create_modern_forwarding_data_ext(
    secret: &[u8],
    client_address: &str,
    profile: &PlayerProfile,
    requested_version: u32,
    player_key: Option<&ForwardedPlayerKey>,
) -> Result<Vec<u8>, ProtocolError> {
    if !(1..=MODERN_FORWARDING_VERSION_MAX).contains(&requested_version) {
        return Err(ProtocolError::UnsupportedForwardingVersion(
            requested_version,
        ));
    }

    // Determine forwarding version based on available player key metadata.
    let actual_version = if requested_version > 1 {
        if requested_version >= 4 {
            4 // MODERN_LAZY_SESSION
        } else if let Some(key) = player_key {
            if requested_version >= 3 && key.signature_holder.is_some() {
                3 // MODERN_WITH_KEY_V2
            } else {
                2 // MODERN_WITH_KEY
            }
        } else {
            1 // Fallback to MODERN_DEFAULT when no player key is present
        }
    } else {
        1
    };

    let mut payload = BytesMut::with_capacity(512);

    write_varint(&mut payload, actual_version);
    write_string(&mut payload, client_address);
    write_uuid(&mut payload, profile.id);
    write_string(&mut payload, &profile.name);

    write_varint(&mut payload, profile.properties.len() as i32);
    for prop in &profile.properties {
        write_string(&mut payload, &prop.name);
        write_string(&mut payload, &prop.value);
        if let Some(ref sig) = prop.signature {
            payload.put_u8(1);
            write_string(&mut payload, sig);
        } else {
            payload.put_u8(0);
        }
    }

    if actual_version == 2 || actual_version == 3 {
        if let Some(key) = player_key {
            payload.put_i64(key.expires_at);
            write_varint(&mut payload, key.public_key.len() as i32);
            payload.put_slice(&key.public_key);
            write_varint(&mut payload, key.key_signature.len() as i32);
            payload.put_slice(&key.key_signature);

            if actual_version >= 3 {
                if let Some(holder) = key.signature_holder {
                    payload.put_u8(1);
                    write_uuid(&mut payload, holder);
                } else {
                    payload.put_u8(0);
                }
            }
        }
    }

    let mut mac = HmacSha256::new_from_slice(secret).map_err(|_| ProtocolError::HmacInvalid)?;
    mac.update(&payload);
    let signature = mac.finalize().into_bytes();

    let mut result = Vec::with_capacity(32 + payload.len());
    result.extend_from_slice(&signature);
    result.extend_from_slice(&payload);

    Ok(result)
}

/// Verifies and decodes Modern Forwarding data.
pub fn verify_modern_forwarding_data(
    secret: &[u8],
    data: &[u8],
) -> Result<ForwardedPlayerData, ProtocolError> {
    if data.len() < 32 {
        return Err(ProtocolError::Incomplete);
    }

    let (signature, payload) = data.split_at(32);

    let mut mac = HmacSha256::new_from_slice(secret).map_err(|_| ProtocolError::HmacInvalid)?;
    mac.update(payload);
    mac.verify_slice(signature)
        .map_err(|_| ProtocolError::HmacInvalid)?;

    let mut buf = payload;

    let version = read_varint(&mut buf)? as u32;
    if !(1..=MODERN_FORWARDING_VERSION_MAX).contains(&version) {
        return Err(ProtocolError::UnsupportedForwardingVersion(version));
    }

    let client_address = read_string(&mut buf, 255)?;
    let player_id = read_uuid(&mut buf)?;
    let player_name = read_string(&mut buf, 16)?;

    let prop_count = read_varint(&mut buf)?;
    if !(0..=1024).contains(&prop_count) {
        return Err(ProtocolError::Incomplete);
    }

    let mut properties = Vec::with_capacity(prop_count as usize);
    for _ in 0..prop_count {
        let name = read_string(&mut buf, 32767)?;
        let value = read_string(&mut buf, 32767)?;
        if !buf.has_remaining() {
            return Err(ProtocolError::Incomplete);
        }
        let has_signature = buf.get_u8() != 0;
        let signature = if has_signature {
            Some(read_string(&mut buf, 32767)?)
        } else {
            None
        };
        properties.push(ProfileProperty {
            name,
            value,
            signature,
        });
    }

    let player_key = if (version == 2 || version == 3) && buf.has_remaining() {
        if buf.remaining() < 8 {
            return Err(ProtocolError::Incomplete);
        }
        let expires_at = buf.get_i64();
        let pub_len = read_varint(&mut buf)? as usize;
        if buf.remaining() < pub_len {
            return Err(ProtocolError::Incomplete);
        }
        let mut public_key = vec![0u8; pub_len];
        buf.copy_to_slice(&mut public_key);

        let sig_len = read_varint(&mut buf)? as usize;
        if buf.remaining() < sig_len {
            return Err(ProtocolError::Incomplete);
        }
        let mut key_signature = vec![0u8; sig_len];
        buf.copy_to_slice(&mut key_signature);

        let signature_holder = if version >= 3 && buf.has_remaining() {
            if buf.get_u8() != 0 {
                Some(read_uuid(&mut buf)?)
            } else {
                None
            }
        } else {
            None
        };

        Some(ForwardedPlayerKey {
            expires_at,
            public_key,
            key_signature,
            signature_holder,
        })
    } else {
        None
    };

    Ok(ForwardedPlayerData {
        version,
        client_address,
        profile: PlayerProfile {
            id: player_id,
            name: player_name,
            properties,
        },
        player_key,
    })
}

/// Formats legacy BungeeCord IP/UUID forwarding address.
fn split_legacy_forge_marker(server_address: &str) -> (&str, &str) {
    let Some(first_null) = server_address.find('\0') else {
        return (server_address, "");
    };
    let raw_vhost = &server_address[..first_null];
    let tail = &server_address[first_null..];
    let is_valid_marker = matches!(
        tail,
        "\0FML\0" | "\0FML2\0" | "\0FML3\0" | "\0FORGE" | "\0FORGE\0"
    ) || tail
        .strip_prefix("\0FORGE")
        .map(|rest| rest.strip_suffix('\0').unwrap_or(rest))
        .is_some_and(|digits| {
            !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
                && digits.parse::<u32>().is_ok()
        });
    if is_valid_marker {
        (raw_vhost, tail)
    } else {
        (raw_vhost, "")
    }
}

/// Format: `server_address\0client_ip\0uuid_undashed\0properties_json[forge_marker]`
pub fn create_legacy_forwarding_address(
    server_address: &str,
    client_ip: &str,
    profile: &PlayerProfile,
) -> String {
    let (raw_vhost, forge_marker) = split_legacy_forge_marker(server_address);
    let vhost = raw_vhost.trim_end_matches('.');

    let simple_uuid = profile.id.simple().to_string();
    let properties_json =
        serde_json::to_string(&profile.properties).unwrap_or_else(|_| "[]".to_string());

    format!(
        "{}\0{}\0{}\0{}{}",
        vhost, client_ip, simple_uuid, properties_json, forge_marker
    )
}

/// Formats BungeeGuard forwarding address by appending the token as a profile property.
pub fn create_bungeeguard_forwarding_address(
    server_address: &str,
    client_ip: &str,
    profile: &PlayerProfile,
    bungeeguard_token: &str,
) -> String {
    let mut updated_profile = profile.clone();
    updated_profile.properties.push(ProfileProperty {
        name: "bungeeguard-token".to_string(),
        value: bungeeguard_token.to_string(),
        signature: None,
    });
    create_legacy_forwarding_address(server_address, client_ip, &updated_profile)
}
