use serde::{Deserialize, Serialize};

fn default_read_timeout() -> u64 {
    30
}

fn default_connection_timeout() -> u64 {
    5
}

/// Anti-DDoS, rate limiting and resource guard limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityConfig {
    pub max_connections_per_ip: u32,
    pub rate_limit_per_second: u32,
    pub rate_limit_burst: u32,
    /// Seconds a client has to send its first packet after connecting. It is also the base for
    /// the limits of a configuration transition (server switches and Limbo).
    pub handshake_timeout_secs: u64,
    pub login_timeout_secs: u64,
    #[serde(default = "default_connection_timeout")]
    pub connection_timeout_secs: u64,
    #[serde(default = "default_read_timeout")]
    pub read_timeout_secs: u64,
    pub max_packet_size: usize,
    pub max_decompressed_size: usize,
    /// Per-IP/user cooldown between login attempts in milliseconds (0 = disabled).
    #[serde(default)]
    pub login_ratelimit_ms: u64,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            max_connections_per_ip: 50,
            rate_limit_per_second: 15,
            rate_limit_burst: 30,
            handshake_timeout_secs: 5,
            login_timeout_secs: 10,
            connection_timeout_secs: 5,
            read_timeout_secs: 30,
            max_packet_size: 2 * 1024 * 1024,       // 2 MB
            max_decompressed_size: 8 * 1024 * 1024, // 8 MB
            login_ratelimit_ms: 0,
        }
    }
}

/// Per-connection packet and bandwidth limiter configuration (`[packet_limiter]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PacketLimiterConfig {
    #[serde(default = "default_limiter_interval")]
    pub interval_secs: u64,
    #[serde(default = "default_neg_one")]
    pub max_pps: i32,
    #[serde(default = "default_neg_one_i64")]
    pub max_bps: i64,
    #[serde(default = "default_max_decompressed_bps")]
    pub max_decompressed_bps: i64,
}

fn default_limiter_interval() -> u64 {
    7
}

fn default_neg_one() -> i32 {
    -1
}

fn default_neg_one_i64() -> i64 {
    -1
}

fn default_max_decompressed_bps() -> i64 {
    5 * 1024 * 1024 // 5 MB/s
}

impl Default for PacketLimiterConfig {
    fn default() -> Self {
        Self {
            interval_secs: 7,
            max_pps: -1,
            max_bps: -1,
            max_decompressed_bps: 5 * 1024 * 1024,
        }
    }
}
