use thiserror::Error;

#[derive(Error, Debug)]
pub enum ProxyError {
    #[error("Protocol error: {0}")]
    Protocol(#[from] mc_protocol::ProtocolError),

    #[error("Security violation: {0}")]
    Security(#[from] mc_security::SecurityError),

    #[error("Configuration error: {0}")]
    Config(#[from] mc_config::ConfigError),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("No backend servers available")]
    NoAvailableBackend,

    #[error("Failed to connect to backend server '{server}': {reason}")]
    BackendConnectionFailed { server: String, reason: String },

    #[error("Backend handshake rejected: {0}")]
    BackendHandshakeFailed(String),

    #[error("Mojang authentication failed: {0}")]
    MojangAuthFailed(String),

    #[error("Server switch failed to '{target}': {reason}")]
    ServerSwitchFailed { target: String, reason: String },

    #[error("Client disconnected: {0}")]
    Disconnected(String),

    #[error("Internal channel closed")]
    ChannelClosed,
}
