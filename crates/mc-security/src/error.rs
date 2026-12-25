use std::net::IpAddr;
use thiserror::Error;

#[derive(Error, Debug, Clone, PartialEq, Eq)]
pub enum SecurityError {
    #[error("Rate limit exceeded for IP {ip}: {reason}")]
    RateLimitExceeded { ip: IpAddr, reason: String },

    #[error("Max concurrent connections ({max}) exceeded for IP {ip}")]
    MaxConnectionsExceeded { ip: IpAddr, max: u32 },

    #[error("Timeout during {stage} phase after {elapsed_secs}s")]
    Timeout {
        stage: &'static str,
        elapsed_secs: u64,
    },

    #[error("Packet size {actual} exceeds maximum allowed size {max}")]
    PacketSizeExceeded { max: usize, actual: usize },

    #[error("Suspicious connection rejected: {0}")]
    SuspiciousConnection(String),
}
