use crate::crypto_stream::DynamicStream;
use crate::error::ProxyError;
use crate::router::BackendServer;
use arc_swap::ArcSwap;
use mc_config::ProxyConfig;
use mc_protocol::forwarding::{ForwardedPlayerKey, PlayerProfile};
use mc_protocol::{HandshakePacket, MinecraftCodec};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_util::codec::Framed;
use tracing::warn;

/// Explicit client connection phase when negotiating Login with a backend server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendLoginPhase {
    /// Client socket is currently in Login state and may answer unknown LoginPluginRequests.
    InitialLogin,
    /// Client socket is already in Play/Configuration state during a backend-to-backend switch.
    InPlaySwitch,
    /// Client socket is inside a virtual Limbo Play session transitioning onto a backend.
    LimboSwitch,
}

pub struct BackendLoginParams<'a> {
    pub handshake: &'a HandshakePacket,
    pub profile: &'a PlayerProfile,
    pub server: &'a BackendServer,
    pub client_addr: SocketAddr,
    pub timeout_dur: Duration,
    pub client_phase: BackendLoginPhase,
    pub is_switch: bool,
    pub forge_token: Option<String>,
    pub client_framed: Option<&'a mut Framed<DynamicStream<TcpStream>, MinecraftCodec>>,
}

pub(crate) async fn connect_backend_candidates(
    candidates: &[BackendServer],
    connect_timeout: Duration,
) -> Option<(BackendServer, TcpStream)> {
    let connect_deadline = tokio::time::Instant::now() + connect_timeout;
    for candidate in candidates {
        for attempt in 0..12u32 {
            let remaining = connect_deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                warn!(server = %candidate.name, address = %candidate.address, "Timed out connecting to backend candidate");
                break;
            }
            match timeout(remaining, TcpStream::connect(&candidate.address)).await {
                Ok(Ok(s)) => {
                    let _ = s.set_nodelay(true);
                    return Some((candidate.clone(), s));
                }
                Ok(Err(e))
                    if attempt < 11
                        && matches!(
                            e.kind(),
                            std::io::ErrorKind::AddrInUse
                                | std::io::ErrorKind::AddrNotAvailable
                                | std::io::ErrorKind::ConnectionReset
                                | std::io::ErrorKind::ConnectionAborted
                        ) =>
                {
                    let backoff_ms = u64::from((attempt + 1) * 5).min(50);
                    tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                }
                Ok(Err(e)) => {
                    warn!(server = %candidate.name, address = %candidate.address, error = %e, "Failed connecting to backend candidate");
                    break;
                }
                Err(_) => {
                    warn!(server = %candidate.name, address = %candidate.address, "Timed out connecting to backend candidate");
                    break;
                }
            }
        }
    }
    None
}

/// Performs handshake, login start, and Forwarding with a backend server.
pub async fn login_to_backend_stream(
    config: &Arc<ArcSwap<ProxyConfig>>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    params: BackendLoginParams<'_>,
) -> Result<(), ProxyError> {
    login_to_backend_stream_with_key(config, backend_framed, params, None).await
}

/// Executes the backend Login sequence with optional 1.19–1.19.2 `ForwardedPlayerKey` (v2/v3).
pub async fn login_to_backend_stream_with_key(
    config: &Arc<ArcSwap<ProxyConfig>>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    params: BackendLoginParams<'_>,
    player_key: Option<&ForwardedPlayerKey>,
) -> Result<(), ProxyError> {
    login_to_backend_stream_with_events(config, backend_framed, params, player_key, None).await
}

/// Executes the backend Login sequence with optional `ForwardedPlayerKey` and `EventBus` hooks.
pub async fn login_to_backend_stream_with_events(
    config: &Arc<ArcSwap<ProxyConfig>>,
    backend_framed: &mut Framed<TcpStream, MinecraftCodec>,
    params: BackendLoginParams<'_>,
    player_key: Option<&ForwardedPlayerKey>,
    event_bus: Option<&crate::event::EventBus>,
) -> Result<(), ProxyError> {
    let cfg = config.load();
    let forwarding_mode = params.server.forwarding_mode.unwrap_or(cfg.forwarding.mode);
    let forwarding_secret = cfg.forwarding.secret.clone();
    let compression_level = cfg.compression.level;
    let max_packet_size = cfg.security.max_packet_size;
    drop(cfg);

    crate::session::forge::login_bridge::run_backend_login_loop_with_limit(
        forwarding_mode,
        &forwarding_secret,
        compression_level,
        backend_framed,
        params,
        player_key,
        event_bus,
        Some(max_packet_size),
    )
    .await
}
