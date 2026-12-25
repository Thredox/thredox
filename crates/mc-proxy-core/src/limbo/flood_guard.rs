use mc_protocol::RawPacket;
use std::time::{Duration, Instant};

/// Strict per-session packet and byte flood limiter enforced while a player is inside Limbo.
#[derive(Debug, Clone)]
pub struct LimboPacketLimiter {
    window_start: Instant,
    window_duration: Duration,
    max_pps: u64,
    max_wire_bps: u64,
    max_decomp_bps: u64,
    max_single_packet_bytes: usize,
    pps: u64,
    wire_bytes: u64,
    decomp_bytes: u64,
}

impl Default for LimboPacketLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl LimboPacketLimiter {
    /// Default packet ceiling per second inside Limbo (safe headroom above 20 TPS interaction).
    pub const DEFAULT_MAX_PPS: u64 = 160;
    /// Default compressed/raw wire byte ceiling per second inside Limbo (`128 KiB/s`).
    pub const DEFAULT_MAX_WIRE_BPS: u64 = 128 * 1024;
    /// Default decompressed payload byte ceiling per second inside Limbo (`256 KiB/s`).
    pub const DEFAULT_MAX_DECOMP_BPS: u64 = 256 * 1024;
    /// Default single-packet payload limit inside Limbo (`32 KiB`).
    pub const DEFAULT_MAX_SINGLE_PACKET_BYTES: usize = 32 * 1024;

    /// Creates a `LimboPacketLimiter` using default production thresholds.
    pub fn new() -> Self {
        Self::with_limits(
            Duration::from_secs(1),
            Self::DEFAULT_MAX_PPS,
            Self::DEFAULT_MAX_WIRE_BPS,
            Self::DEFAULT_MAX_DECOMP_BPS,
            Self::DEFAULT_MAX_SINGLE_PACKET_BYTES,
        )
    }

    /// Creates a `LimboPacketLimiter` with explicit per-window thresholds (used in tests or strict profiles).
    pub fn with_limits(
        window_duration: Duration,
        max_pps: u64,
        max_wire_bps: u64,
        max_decomp_bps: u64,
        max_single_packet_bytes: usize,
    ) -> Self {
        Self {
            window_start: Instant::now(),
            window_duration: window_duration.max(Duration::from_millis(50)),
            max_pps,
            max_wire_bps,
            max_decomp_bps,
            max_single_packet_bytes,
            pps: 0,
            wire_bytes: 0,
            decomp_bytes: 0,
        }
    }

    /// Validates an incoming Play packet inside Limbo. Returns `false` when flood thresholds are breached.
    pub fn check_packet(&mut self, pkt: &RawPacket) -> bool {
        let single_len = pkt.metric_byte_len().max(pkt.payload().len());
        if self.max_single_packet_bytes > 0 && single_len > self.max_single_packet_bytes {
            metrics::counter!("thredox_limbo_flood_kicks_total").increment(1);
            return false;
        }

        if self.window_start.elapsed() >= self.window_duration {
            self.window_start = Instant::now();
            self.pps = 0;
            self.wire_bytes = 0;
            self.decomp_bytes = 0;
        }

        self.pps = self.pps.saturating_add(1);
        self.wire_bytes = self.wire_bytes.saturating_add(pkt.wire_len() as u64);
        self.decomp_bytes = self
            .decomp_bytes
            .saturating_add(pkt.metric_byte_len() as u64);

        let over_pps = self.max_pps > 0 && self.pps > self.max_pps;
        let over_wire = self.max_wire_bps > 0 && self.wire_bytes > self.max_wire_bps;
        let over_decomp = self.max_decomp_bps > 0 && self.decomp_bytes > self.max_decomp_bps;

        if over_pps || over_wire || over_decomp {
            metrics::counter!("thredox_limbo_flood_kicks_total").increment(1);
            false
        } else {
            true
        }
    }
}
