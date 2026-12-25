use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::i18n::I18nCatalog;
use crate::registry::{
    AcquireSessionOutcome, PlayerInfo, PlayerSessionEvent, RegisteredSessionGuard, SessionRegistry,
};
use arc_swap::ArcSwap;
use mc_config::ProxyConfig;
use mc_protocol::forwarding::PlayerProfile;
use mc_protocol::{ConnectionState, MinecraftCodec};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::codec::Framed;
use tracing::{info, warn};

pub(super) async fn send_login_disconnect(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    protocol_version: i32,
    plain_reason: &str,
) {
    let styled = crate::text_component::TextComponent::styled("red", plain_reason);
    let kick =
        crate::session::create_disconnect_packet(ConnectionState::Login, protocol_version, &styled);
    let _ = futures_util::SinkExt::send(client_framed, kick).await;
    let _ = futures_util::SinkExt::flush(client_framed).await;
}

/// Checks if a replacement session queued a kick while this connection was still in `Login`.
pub(crate) async fn abort_if_kicked_before_login_success(
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    protocol_version: i32,
    session_rx: &mut mpsc::Receiver<PlayerSessionEvent>,
) -> Result<(), ProxyError> {
    while let Ok(ev) = session_rx.try_recv() {
        match ev {
            PlayerSessionEvent::Kick(reason) => {
                send_login_disconnect(client_framed, protocol_version, &reason).await;
                return Err(ProxyError::Disconnected(format!("Kicked: {reason}")));
            }
            PlayerSessionEvent::KickRaw(raw_json) => {
                let kick = crate::session::create_disconnect_packet_raw_json(
                    ConnectionState::Login,
                    protocol_version,
                    &raw_json,
                );
                let _ = futures_util::SinkExt::send(&mut *client_framed, kick).await;
                let _ = futures_util::SinkExt::flush(&mut *client_framed).await;
                return Err(ProxyError::Disconnected("Kicked by proxy".into()));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Atomically checks duplicate logins and reserves the session slot while the client
/// is still in `ConnectionState::Login` (before sending `LoginSuccess`).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn acquire_or_kick_login_session(
    config: &Arc<ArcSwap<ProxyConfig>>,
    registry: &Arc<SessionRegistry>,
    i18n: &I18nCatalog,
    new_client_locale: Option<&str>,
    client_framed: &mut Framed<DynamicStream<TcpStream>, MinecraftCodec>,
    profile: &PlayerProfile,
    client_addr: SocketAddr,
    protocol_version: i32,
    initial_server: &str,
) -> Result<(RegisteredSessionGuard, mpsc::Receiver<PlayerSessionEvent>), ProxyError> {
    let allow_kick_existing = {
        let cfg = config.load();
        cfg.online_mode && cfg.kick_existing_players
    };
    let info = PlayerInfo {
        uuid: profile.id,
        username: profile.name.clone(),
        current_server: initial_server.to_string(),
        client_addr,
        ping_ms: 0,
    };

    match registry.try_acquire_session(info, protocol_version, allow_kick_existing) {
        AcquireSessionOutcome::Acquired {
            session_id,
            session_rx,
        } => Ok((
            RegisteredSessionGuard::new(Arc::clone(registry), profile.id, session_id),
            session_rx,
        )),
        AcquireSessionOutcome::ReplacedExisting {
            session_id,
            session_rx,
            kicked_sender,
            kicked_locale,
        } => {
            info!(
                player = %profile.name,
                "Kicking duplicate existing session for newly connecting online-mode player"
            );
            if let Some(tx) = kicked_sender {
                let msg = i18n.tr(kicked_locale.as_deref(), "error.logged-in-elsewhere", &[]);
                if let Err(err) = tx.try_send(PlayerSessionEvent::Kick(msg)) {
                    warn!(
                        player = %profile.name,
                        error = %err,
                        "Failed delivering duplicate-session kick to bounded session queue"
                    );
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Ok((
                RegisteredSessionGuard::new(Arc::clone(registry), profile.id, session_id),
                session_rx,
            ))
        }
        AcquireSessionOutcome::AlreadyConnected => {
            warn!(
                player = %profile.name,
                "Rejecting duplicate player login in Login phase"
            );
            let reason = i18n.tr(new_client_locale, "error.already-connected-proxy", &[]);
            send_login_disconnect(client_framed, protocol_version, &reason).await;
            Err(ProxyError::Disconnected(
                "Player is already connected to proxy".into(),
            ))
        }
    }
}
