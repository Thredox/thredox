use crate::error::SecurityError;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use rsa::pkcs1v15::{Signature, VerifyingKey};
use rsa::pkcs8::DecodePublicKey;
use rsa::sha2::Sha256;
use rsa::signature::Verifier;
use rsa::PublicKey;
use sha1::Sha1;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub static YGGDRASIL_PUBLIC_KEY_DER: &[u8] =
    include_bytes!("../resources/yggdrasil_session_pubkey.der");

/// Verifies that a player public key expiry timestamp has not elapsed.
pub fn verify_player_key_not_expired(expiry_epoch_ms: i64) -> Result<(), SecurityError> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| SecurityError::SuspiciousConnection(e.to_string()))?
        .as_millis() as i64;

    if expiry_epoch_ms < now_ms {
        return Err(SecurityError::SuspiciousConnection(
            "multiplayer.disconnect.invalid_public_key_signature".to_string(),
        ));
    }

    Ok(())
}

/// Verifies a 1.19-1.19.2 chat-signed `EncryptionResponse` signature (`SHA256withRSA`)
/// over `(verify_token || salt.to_be_bytes())` using the player's DER public key.
pub fn verify_encryption_response_signature(
    public_key_der: &[u8],
    verify_token: &[u8],
    salt: i64,
    signature: &[u8],
) -> Result<(), SecurityError> {
    let player_pubkey = PublicKey::from_public_key_der(public_key_der).map_err(|_| {
        SecurityError::SuspiciousConnection("multiplayer.disconnect.invalid_public_key".to_string())
    })?;
    let verifying_key = VerifyingKey::<Sha256>::new(player_pubkey);

    let mut payload = Vec::with_capacity(verify_token.len() + 8);
    payload.extend_from_slice(verify_token);
    payload.extend_from_slice(&salt.to_be_bytes());

    let sig = Signature::try_from(signature).map_err(|_| {
        SecurityError::SuspiciousConnection(
            "multiplayer.disconnect.invalid_public_key_signature".to_string(),
        )
    })?;

    verifying_key.verify(&payload, &sig).map_err(|_| {
        SecurityError::SuspiciousConnection(
            "multiplayer.disconnect.invalid_public_key_signature".to_string(),
        )
    })?;

    Ok(())
}

/// Formats an X.509 DER RSA public key as Mojang V1 MIME PEM (`76`-character `\n`-wrapped lines).
pub fn format_v1_rsa_public_key_pem(public_key_der: &[u8]) -> String {
    let b64 = STANDARD.encode(public_key_der);
    let wrapped = b64
        .as_bytes()
        .chunks(76)
        .filter_map(|chunk| std::str::from_utf8(chunk).ok())
        .collect::<Vec<_>>()
        .join("\n");
    format!("-----BEGIN RSA PUBLIC KEY-----\n{wrapped}\n-----END RSA PUBLIC KEY-----\n")
}

/// Verifies a 1.19+ player public key RSA-4096 signature against Mojang's root Yggdrasil session key.
pub fn verify_player_key(
    player_uuid: Option<&Uuid>,
    public_key_der: &[u8],
    expiry_epoch_ms: i64,
    signature: &[u8],
    is_v1: bool,
) -> Result<(), SecurityError> {
    verify_player_key_with_root(
        YGGDRASIL_PUBLIC_KEY_DER,
        player_uuid,
        public_key_der,
        expiry_epoch_ms,
        signature,
        is_v1,
    )
}

/// Verifies a 1.19+ player public key RSA signature against a caller-supplied DER root public key.
pub fn verify_player_key_with_root(
    root_pubkey_der: &[u8],
    player_uuid: Option<&Uuid>,
    public_key_der: &[u8],
    expiry_epoch_ms: i64,
    signature: &[u8],
    is_v1: bool,
) -> Result<(), SecurityError> {
    verify_player_key_not_expired(expiry_epoch_ms)?;

    // 2. Parse root Yggdrasil session public key (RSA X.509 DER)
    let root_pubkey = PublicKey::from_public_key_der(root_pubkey_der).map_err(|e| {
        SecurityError::SuspiciousConnection(format!("Failed to parse root key: {e}"))
    })?;
    let verifying_key = VerifyingKey::<Sha1>::new(root_pubkey);

    // 3. Prepare payload to verify
    let to_verify = if is_v1 {
        // V1 (1.19): expires + 76-char line-wrapped MIME PEM-encoded key
        let pem = format_v1_rsa_public_key_pem(public_key_der);
        format!("{expiry_epoch_ms}{pem}").into_bytes()
    } else {
        // V2 (1.19.1+): UUID msb (8) + UUID lsb (8) + expiry (8) + key_der
        let uuid = player_uuid.ok_or_else(|| {
            SecurityError::SuspiciousConnection(
                "multiplayer.disconnect.invalid_public_key".to_string(),
            )
        })?;
        let mut buf = Vec::with_capacity(24 + public_key_der.len());
        buf.extend_from_slice(&uuid.as_u128().to_be_bytes());
        buf.extend_from_slice(&expiry_epoch_ms.to_be_bytes());
        buf.extend_from_slice(public_key_der);
        buf
    };

    let sig = Signature::try_from(signature).map_err(|_| {
        SecurityError::SuspiciousConnection("multiplayer.disconnect.invalid_public_key".to_string())
    })?;

    verifying_key.verify(&to_verify, &sig).map_err(|_| {
        SecurityError::SuspiciousConnection("multiplayer.disconnect.invalid_public_key".to_string())
    })?;

    Ok(())
}
