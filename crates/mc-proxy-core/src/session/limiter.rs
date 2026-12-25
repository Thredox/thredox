use mc_config::PacketLimiterConfig;
use mc_protocol::RawPacket;
use std::time::{Duration, Instant};

/// Shared per-connection rate limiter enforcing pps, bps, and decompressed bps across Status, Login, Config, and Play stages.
#[derive(Debug, Clone)]
pub struct ConnectionPacketLimiter {
    pub config: PacketLimiterConfig,
    window_start: Instant,
    pps: u64,
    bps: u64,
    decompressed: u64,
}

impl ConnectionPacketLimiter {
    pub fn new(config: PacketLimiterConfig) -> Self {
        Self {
            config,
            window_start: Instant::now(),
            pps: 0,
            bps: 0,
            decompressed: 0,
        }
    }

    /// Records packet arrival and checks rate limits.
    /// Returns true if within limits, false if rate limits exceeded.
    pub fn check_packet(&mut self, pkt: &RawPacket) -> bool {
        if self.config.max_pps <= 0
            && self.config.max_bps <= 0
            && self.config.max_decompressed_bps <= 0
        {
            return true;
        }

        let interval = Duration::from_secs(self.config.interval_secs.max(1));
        if self.window_start.elapsed() >= interval {
            self.window_start = Instant::now();
            self.pps = 0;
            self.bps = 0;
            self.decompressed = 0;
        }

        self.pps += 1;
        self.bps += pkt.wire_len() as u64;
        self.decompressed += pkt.metric_byte_len() as u64;

        let interval_factor = self.config.interval_secs.max(1);

        let pps_exceeded = if self.config.max_pps > 0 {
            let max_p = (self.config.max_pps as u64).saturating_mul(interval_factor);
            self.pps > max_p
        } else {
            false
        };

        let bps_exceeded = if self.config.max_bps > 0 {
            let max_b = (self.config.max_bps as u64).saturating_mul(interval_factor);
            self.bps > max_b
        } else {
            false
        };

        let decomp_exceeded = if self.config.max_decompressed_bps > 0 {
            let max_d = (self.config.max_decompressed_bps as u64).saturating_mul(interval_factor);
            self.decompressed > max_d
        } else {
            false
        };

        if pps_exceeded || bps_exceeded || decomp_exceeded {
            metrics::counter!("thredox_packet_limiter_kicks_total").increment(1);
            false
        } else {
            true
        }
    }
}
