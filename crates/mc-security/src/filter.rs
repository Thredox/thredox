use crate::error::SecurityError;

/// Extracts clean virtual host from raw handshake server_address,
/// stripping any trailing dots or Forge / FML tokens after `\0`.
pub fn clean_vhost(server_address: &str) -> &str {
    let clean = server_address.split('\0').next().unwrap_or(server_address);
    clean.trim_end_matches('.')
}

/// Extracts the raw Forge/FML token segment after `\0` if present in the handshake server_address.
pub fn extract_forge_token(server_address: &str) -> Option<&str> {
    let mut parts = server_address.splitn(2, '\0');
    let _ = parts.next();
    parts.next().filter(|s| !s.is_empty())
}

/// Validates inbound handshake parameters for security and exploit filtering.
/// Supports both vanilla and modded clients (Forge/FML/NeoForge).
pub fn validate_handshake(
    server_address: &str,
    server_port: u16,
    protocol_version: i32,
) -> Result<(), SecurityError> {
    // 1. Check address length
    if server_address.is_empty() {
        return Err(SecurityError::SuspiciousConnection(
            "Empty server address in handshake".to_string(),
        ));
    }

    let cleaned = clean_vhost(server_address);
    if cleaned.len() > 255 {
        return Err(SecurityError::SuspiciousConnection(
            "Server address exceeds 255 characters".to_string(),
        ));
    }

    // 2. Port check
    if server_port == 0 {
        return Err(SecurityError::SuspiciousConnection(
            "Invalid target port 0 in handshake".to_string(),
        ));
    }

    // 3. Protocol version sanity check
    if !(0..=10_000).contains(&protocol_version) {
        return Err(SecurityError::SuspiciousConnection(format!(
            "Protocol version {protocol_version} is out of realistic range"
        )));
    }

    Ok(())
}

/// Validates player username against Minecraft naming specifications:
/// 1 to 16 characters, only ASCII alphanumeric and underscores `[a-zA-Z0-9_]`.
pub fn validate_username(username: &str) -> Result<(), SecurityError> {
    if username.is_empty() || username.len() > 16 {
        return Err(SecurityError::SuspiciousConnection(format!(
            "Username length ({}) is invalid (must be 1-16)",
            username.len()
        )));
    }

    let is_valid = username
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_');

    if !is_valid {
        return Err(SecurityError::SuspiciousConnection(format!(
            "Username '{username}' contains invalid characters (must match [a-zA-Z0-9_])"
        )));
    }

    Ok(())
}
