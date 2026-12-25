#![forbid(unsafe_code)]

pub mod connection_limiter;
pub mod error;
pub mod filter;
pub mod mojang_key;
pub mod rate_limiter;
pub mod timeout;

pub use connection_limiter::{ConnectionGuard, IpConnectionTracker};
pub use error::SecurityError;
pub use filter::{clean_vhost, extract_forge_token, validate_handshake, validate_username};
pub use mojang_key::{
    format_v1_rsa_public_key_pem, verify_encryption_response_signature, verify_player_key,
    verify_player_key_not_expired, verify_player_key_with_root, YGGDRASIL_PUBLIC_KEY_DER,
};
pub use rate_limiter::{
    IpRateLimiter, LoginRateLimiter, TokenBucket, DEFAULT_AUTO_EVICT_IDLE,
    DEFAULT_LOGIN_CLEANUP_THRESHOLD, DEFAULT_MAX_LOGIN_ENTRIES, DEFAULT_MAX_TRACKED_IPS,
    MIN_EVICTION_COOLDOWN_MS,
};
pub use timeout::with_stage_timeout;
