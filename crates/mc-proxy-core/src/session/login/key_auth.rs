use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use mc_protocol::forwarding::ForwardedPlayerKey;
use mc_protocol::{
    ConnectionState, EncryptionResponsePacket, EncryptionVerifyData, HandshakePacket,
    LoginStartPacket, MinecraftCodec,
};
use mc_security::{
    verify_encryption_response_signature, verify_player_key_not_expired,
    verify_player_key_with_root, SecurityError, YGGDRASIL_PUBLIC_KEY_DER,
};
use tokio::net::TcpStream;
use tokio_util::codec::Framed;

async fn send_login_security_error(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    protocol_version: i32,
    display_reason: &str,
    translate_key: Option<&str>,
    err: SecurityError,
) -> ProxyError {
    let kick_pkt = if let Some(key) = translate_key {
        crate::session::create_disconnect_packet_json(
            ConnectionState::Login,
            protocol_version,
            &serde_json::json!({ "translate": key }),
        )
    } else {
        let msg = crate::text_component::TextComponent::styled("red", display_reason);
        crate::session::create_disconnect_packet(ConnectionState::Login, protocol_version, &msg)
    };
    if let Err(e) = futures_util::SinkExt::send(client_framed, kick_pkt).await {
        return ProxyError::Protocol(e);
    }
    ProxyError::Security(err)
}

/// Validates a client's response to `EncryptionRequest` (either RSA verify_token or 1.19-1.19.2 signed salt).
pub(super) async fn verify_encryption_response_auth(
    session: &crate::session::SessionHandler,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: &HandshakePacket,
    login_start: &LoginStartPacket,
    verify_token: &[u8; 4],
    enc_resp: &EncryptionResponsePacket,
) -> Result<(), ProxyError> {
    match &enc_resp.verify_data {
        EncryptionVerifyData::VerifyToken(encrypted_token) => {
            let Ok(decrypted_token) = session.rsa_key.decrypt(encrypted_token) else {
                let reason = session.i18n.tr(None, "error.invalid-verify-token", &[]);
                return Err(send_login_security_error(
                    client_framed,
                    handshake.protocol_version,
                    &reason,
                    None,
                    SecurityError::SuspiciousConnection("Invalid verify token encoding".into()),
                )
                .await);
            };
            if decrypted_token != verify_token {
                let reason = session.i18n.tr(None, "error.invalid-verify-token", &[]);
                return Err(send_login_security_error(
                    client_framed,
                    handshake.protocol_version,
                    &reason,
                    None,
                    SecurityError::SuspiciousConnection("Invalid verify token received".into()),
                )
                .await);
            }
            Ok(())
        }
        EncryptionVerifyData::MessageSignature { salt, signature } => {
            if !(759..=760).contains(&handshake.protocol_version) {
                return Err(send_login_security_error(
                    client_framed,
                    handshake.protocol_version,
                    "Unexpected chat-signed EncryptionResponse",
                    None,
                    SecurityError::SuspiciousConnection(
                        "Unexpected chat-signed EncryptionResponse".into(),
                    ),
                )
                .await);
            }

            let Some(ref player_key) = login_start.player_key else {
                let reason = "multiplayer.disconnect.missing_public_key";
                return Err(send_login_security_error(
                    client_framed,
                    handshake.protocol_version,
                    reason,
                    Some(reason),
                    SecurityError::SuspiciousConnection(reason.into()),
                )
                .await);
            };

            if let Err(e) = verify_player_key_not_expired(player_key.expiry_epoch_ms) {
                let err_str = e.to_string();
                return Err(send_login_security_error(
                    client_framed,
                    handshake.protocol_version,
                    &err_str,
                    None,
                    e,
                )
                .await);
            }

            if let Err(e) = verify_encryption_response_signature(
                &player_key.public_key,
                verify_token,
                *salt,
                signature,
            ) {
                let err_str = e.to_string();
                return Err(send_login_security_error(
                    client_framed,
                    handshake.protocol_version,
                    &err_str,
                    None,
                    e,
                )
                .await);
            }

            Ok(())
        }
    }
}

pub(super) async fn resolve_and_verify_player_key(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: &HandshakePacket,
    login_start: &LoginStartPacket,
    holder_uuid: Option<uuid::Uuid>,
    profile_id: uuid::Uuid,
    force_key_auth: bool,
) -> Result<Option<ForwardedPlayerKey>, ProxyError> {
    resolve_and_verify_player_key_with_root(
        YGGDRASIL_PUBLIC_KEY_DER,
        client_framed,
        handshake,
        login_start,
        holder_uuid,
        profile_id,
        force_key_auth,
    )
    .await
}

/// Validates a `1.19`–`1.19.2` `LoginStart` player public key against `root_pubkey_der`,
/// disconnecting on failure when `force_key_auth` is enabled and stripping unverified keys
/// when disabled so forged or expired keys are never forwarded.
pub async fn resolve_and_verify_player_key_with_root(
    root_pubkey_der: &[u8],
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    handshake: &HandshakePacket,
    login_start: &LoginStartPacket,
    holder_uuid: Option<uuid::Uuid>,
    profile_id: uuid::Uuid,
    force_key_auth: bool,
) -> Result<Option<ForwardedPlayerKey>, ProxyError> {
    if !(759..=760).contains(&handshake.protocol_version) {
        return Ok(None);
    }

    let Some(ref key) = login_start.player_key else {
        if force_key_auth {
            let reason = "multiplayer.disconnect.missing_public_key";
            return Err(send_login_security_error(
                client_framed,
                handshake.protocol_version,
                reason,
                Some(reason),
                SecurityError::SuspiciousConnection(reason.into()),
            )
            .await);
        }
        return Ok(None);
    };

    let is_v1 = handshake.protocol_version == 759;
    if let Err(e) = verify_player_key_with_root(
        root_pubkey_der,
        holder_uuid.as_ref().or(login_start.player_uuid.as_ref()),
        &key.public_key,
        key.expiry_epoch_ms,
        &key.signature,
        is_v1,
    ) {
        if force_key_auth {
            let err_str = e.to_string();
            return Err(send_login_security_error(
                client_framed,
                handshake.protocol_version,
                &err_str,
                None,
                e,
            )
            .await);
        }
        tracing::debug!(
            player = %login_start.username,
            protocol = handshake.protocol_version,
            "Stripping unverified or expired player_key from forwarding payload (force_key_authentication = false)"
        );
        return Ok(None);
    }

    let holder = if handshake.protocol_version >= 760 {
        Some(profile_id)
    } else {
        None
    };
    Ok(Some(key.to_forwarded_key(holder)))
}
