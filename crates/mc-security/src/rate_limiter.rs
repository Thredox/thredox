use crate::error::SecurityError;
use dashmap::mapref::entry::Entry;
use dashmap::DashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use tracing::debug;

/// Default hard upper bound on concurrently tracked IP buckets in [`IpRateLimiter`].
pub const DEFAULT_MAX_TRACKED_IPS: usize = 65_536;
/// Default hard upper bound on concurrently tracked IPs in [`LoginRateLimiter`].
pub const DEFAULT_MAX_LOGIN_ENTRIES: usize = 65_536;
/// Soft threshold at which [`LoginRateLimiter`] begins periodic cooldown-gated pruning.
pub const DEFAULT_LOGIN_CLEANUP_THRESHOLD: usize = 10_000;
/// Minimum cooldown between full `DashMap::retain` sweeps to prevent O(N) eviction storms.
pub const MIN_EVICTION_COOLDOWN_MS: u64 = 1_000;
/// Default idle timeout used by capacity-triggered eviction in [`IpRateLimiter`].
pub const DEFAULT_AUTO_EVICT_IDLE: Duration = Duration::from_secs(60);

const NEVER_EVICTED: u64 = u64::MAX;

#[derive(Debug)]
struct CooldownGate {
    epoch: Instant,
    cooldown_ms: u64,
    last_eviction_ms: AtomicU64,
    eviction_runs: AtomicU64,
}

impl CooldownGate {
    fn new(cooldown_ms: u64) -> Self {
        Self {
            epoch: Instant::now(),
            cooldown_ms,
            last_eviction_ms: AtomicU64::new(NEVER_EVICTED),
            eviction_runs: AtomicU64::new(0),
        }
    }

    fn offset_ms(&self, now: Instant) -> u64 {
        (now.saturating_duration_since(self.epoch).as_millis() as u64).min(NEVER_EVICTED - 1)
    }

    fn try_acquire(&self, now: Instant) -> bool {
        let now_ms = self.offset_ms(now);
        loop {
            let prev = self.last_eviction_ms.load(Ordering::Acquire);
            if prev != NEVER_EVICTED && now_ms.saturating_sub(prev) < self.cooldown_ms {
                return false;
            }
            if self
                .last_eviction_ms
                .compare_exchange_weak(prev, now_ms, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return true;
            }
        }
    }

    fn mark_ran(&self, now: Instant) -> u64 {
        self.last_eviction_ms
            .store(self.offset_ms(now), Ordering::Release);
        self.eviction_runs.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn runs(&self) -> u64 {
        self.eviction_runs.load(Ordering::Relaxed)
    }
}

fn try_reserve_slot(slots: &AtomicUsize, max_entries: usize) -> bool {
    let mut current = slots.load(Ordering::Acquire);
    loop {
        if current >= max_entries {
            return false;
        }
        match slots.compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return true,
            Err(actual) => current = actual,
        }
    }
}

/// Token bucket algorithm state for an individual IP.
#[derive(Debug, Clone)]
pub struct TokenBucket {
    pub tokens: f64,
    pub capacity: f64,
    pub refill_rate: f64, // tokens per second
    pub last_refill: Instant,
    pub last_activity: Instant,
}

impl TokenBucket {
    pub fn new(capacity: f64, refill_rate: f64, now: Instant) -> Self {
        Self {
            tokens: capacity,
            capacity,
            refill_rate,
            last_refill: now,
            last_activity: now,
        }
    }

    /// Refills tokens based on elapsed wall-clock / virtual time.
    pub fn refill(&mut self, now: Instant) {
        if now > self.last_refill {
            let elapsed_secs = (now - self.last_refill).as_secs_f64();
            self.tokens = (self.tokens + elapsed_secs * self.refill_rate).min(self.capacity);
            self.last_refill = now;
        }
    }

    /// Synchronizes bucket capacity and refill rate after a hot-reload configuration update.
    pub fn sync_limits(&mut self, capacity: f64, refill_rate: f64, now: Instant) {
        self.refill(now);
        if (self.capacity - capacity).abs() > f64::EPSILON {
            if capacity > self.capacity {
                self.tokens = (self.tokens + (capacity - self.capacity)).min(capacity);
            } else {
                self.tokens = self.tokens.min(capacity);
            }
            self.capacity = capacity;
        }
        self.refill_rate = refill_rate;
    }

    /// Attempts to consume `count` tokens.
    pub fn try_consume(&mut self, now: Instant, count: f64) -> bool {
        self.last_activity = now;
        self.refill(now);
        if self.tokens >= count {
            self.tokens -= count;
            true
        } else {
            false
        }
    }
}

/// Thread-safe IP rate limiter backed by `DashMap` with a hard memory cap and cooldown-gated eviction.
#[derive(Debug)]
pub struct IpRateLimiter {
    buckets: DashMap<IpAddr, TokenBucket>,
    tracked_slots: AtomicUsize,
    max_entries: usize,
    auto_evict_idle: Duration,
    eviction_gate: CooldownGate,
    refill_rate_per_sec: AtomicU32,
    burst_capacity: AtomicU32,
}

impl IpRateLimiter {
    /// Creates an [`IpRateLimiter`] with [`DEFAULT_MAX_TRACKED_IPS`] capacity.
    pub fn new(refill_rate_per_sec: u32, burst_capacity: u32) -> Self {
        Self::with_max_entries(refill_rate_per_sec, burst_capacity, DEFAULT_MAX_TRACKED_IPS)
    }

    /// Creates an [`IpRateLimiter`] enforcing a custom hard `max_entries` cap.
    pub fn with_max_entries(
        refill_rate_per_sec: u32,
        burst_capacity: u32,
        max_entries: usize,
    ) -> Self {
        Self {
            buckets: DashMap::new(),
            tracked_slots: AtomicUsize::new(0),
            max_entries,
            auto_evict_idle: DEFAULT_AUTO_EVICT_IDLE,
            eviction_gate: CooldownGate::new(MIN_EVICTION_COOLDOWN_MS),
            refill_rate_per_sec: AtomicU32::new(refill_rate_per_sec),
            burst_capacity: AtomicU32::new(burst_capacity),
        }
    }

    /// Overrides the idle duration used during capacity-triggered auto-eviction.
    pub fn with_auto_evict_idle(mut self, max_idle: Duration) -> Self {
        self.auto_evict_idle = max_idle;
        self
    }

    /// Returns the hard upper bound on tracked IP buckets.
    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    /// Returns the total number of eviction scans executed.
    pub fn eviction_runs(&self) -> u64 {
        self.eviction_gate.runs()
    }

    /// Returns the currently active `(rate_limit_per_second, rate_limit_burst)` configuration.
    pub fn current_limits(&self) -> (u32, u32) {
        (
            self.refill_rate_per_sec.load(Ordering::Acquire),
            self.burst_capacity.load(Ordering::Acquire),
        )
    }

    /// Atomically updates rate and burst limits and syncs active IP buckets on hot-reload.
    pub fn update_limits(&self, refill_rate_per_sec: u32, burst_capacity: u32) {
        self.refill_rate_per_sec
            .store(refill_rate_per_sec, Ordering::Release);
        self.burst_capacity.store(burst_capacity, Ordering::Release);
        let now = Instant::now();
        let capacity = burst_capacity as f64;
        let refill_rate = refill_rate_per_sec as f64;
        for mut entry in self.buckets.iter_mut() {
            entry.sync_limits(capacity, refill_rate, now);
        }
    }

    fn consume_from_bucket(
        ip: IpAddr,
        bucket: &mut TokenBucket,
        now: Instant,
        rate_u32: u32,
        burst_u32: u32,
    ) -> Result<(), SecurityError> {
        let capacity = burst_u32 as f64;
        let refill_rate = rate_u32 as f64;
        bucket.sync_limits(capacity, refill_rate, now);
        if bucket.try_consume(now, 1.0) {
            Ok(())
        } else {
            Err(SecurityError::RateLimitExceeded {
                ip,
                reason: format!(
                    "Burst capacity ({burst_u32}) exhausted, refill rate is {rate_u32}/sec"
                ),
            })
        }
    }

    /// Checks if a request from the given IP is allowed under the rate limit.
    /// Consumes 1 token if permitted; otherwise returns `Err(SecurityError::RateLimitExceeded)`.
    /// Existing tracked IPs always continue operating normally; when the table reaches `max_entries`,
    /// idle buckets are pruned at most once per cooldown and excess foreign IPs fail closed.
    pub fn check(&self, ip: IpAddr) -> Result<(), SecurityError> {
        let now = Instant::now();
        let (rate_u32, burst_u32) = self.current_limits();

        if let Some(mut entry) = self.buckets.get_mut(&ip) {
            return Self::consume_from_bucket(ip, &mut entry, now, rate_u32, burst_u32);
        }

        if !try_reserve_slot(&self.tracked_slots, self.max_entries) {
            if self.eviction_gate.try_acquire(now) {
                self.clean_expired_at(now, self.auto_evict_idle);
            }
            if !try_reserve_slot(&self.tracked_slots, self.max_entries) {
                return Err(SecurityError::RateLimitExceeded {
                    ip,
                    reason: format!(
                        "Rate limiter capacity ({}) reached; rejecting uncached IP",
                        self.max_entries
                    ),
                });
            }
        }

        match self.buckets.entry(ip) {
            Entry::Occupied(mut entry) => {
                self.tracked_slots.fetch_sub(1, Ordering::AcqRel);
                Self::consume_from_bucket(ip, entry.get_mut(), now, rate_u32, burst_u32)
            }
            Entry::Vacant(vacant) => {
                let mut bucket = TokenBucket::new(burst_u32 as f64, rate_u32 as f64, now);
                let allowed = bucket.try_consume(now, 1.0);
                vacant.insert(bucket);
                if allowed {
                    Ok(())
                } else {
                    Err(SecurityError::RateLimitExceeded {
                        ip,
                        reason: format!(
                            "Burst capacity ({burst_u32}) exhausted, refill rate is {rate_u32}/sec"
                        ),
                    })
                }
            }
        }
    }

    fn clean_expired_at(&self, now: Instant, max_idle: Duration) -> usize {
        self.eviction_gate.mark_ran(now);
        let (rate_u32, burst_u32) = self.current_limits();
        let capacity = burst_u32 as f64;
        let refill_rate = rate_u32 as f64;
        let mut evicted = 0usize;

        self.buckets.retain(|_ip, bucket| {
            bucket.sync_limits(capacity, refill_rate, now);
            let is_full = (bucket.tokens - bucket.capacity).abs() < f64::EPSILON;
            let is_idle = now.duration_since(bucket.last_activity) >= max_idle;

            if is_full && is_idle {
                evicted += 1;
                false
            } else {
                true
            }
        });

        if evicted > 0 {
            self.tracked_slots.fetch_sub(evicted, Ordering::AcqRel);
            debug!(
                evicted_count = evicted,
                "Evicted idle rate limiter IP buckets"
            );
        }
        evicted
    }

    /// Evicts idle token buckets that have remained at full capacity for `max_idle` duration.
    /// Prevents memory leaks under distributed IP scanning / botnet churn.
    pub fn clean_expired(&self, max_idle: Duration) -> usize {
        self.clean_expired_at(Instant::now(), max_idle)
    }

    /// Returns the number of currently tracked IPs.
    pub fn tracked_count(&self) -> usize {
        self.buckets.len()
    }

    /// Spawns an asynchronous background task to periodically evict idle entries.
    pub fn spawn_eviction_task(
        self: Arc<Self>,
        interval: Duration,
        max_idle: Duration,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            loop {
                ticker.tick().await;
                self.clean_expired(max_idle);
            }
        })
    }
}

/// Cooldown tracker enforcing `login_ratelimit_ms` between login attempts per client IP
/// with a hard entry cap and cooldown-gated eviction to prevent O(N) retain storms.
#[derive(Debug)]
pub struct LoginRateLimiter {
    last_login_by_ip: DashMap<IpAddr, Instant>,
    tracked_slots: AtomicUsize,
    max_entries: usize,
    cleanup_threshold: usize,
    eviction_gate: CooldownGate,
}

impl Default for LoginRateLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl LoginRateLimiter {
    /// Creates an empty login cooldown tracker with [`DEFAULT_MAX_LOGIN_ENTRIES`] capacity.
    pub fn new() -> Self {
        Self::with_max_entries(DEFAULT_MAX_LOGIN_ENTRIES)
    }

    /// Creates a login cooldown tracker enforcing a custom hard `max_entries` cap.
    pub fn with_max_entries(max_entries: usize) -> Self {
        Self {
            last_login_by_ip: DashMap::new(),
            tracked_slots: AtomicUsize::new(0),
            max_entries,
            cleanup_threshold: DEFAULT_LOGIN_CLEANUP_THRESHOLD.min(max_entries),
            eviction_gate: CooldownGate::new(MIN_EVICTION_COOLDOWN_MS),
        }
    }

    /// Returns the hard upper bound on tracked login IPs.
    pub fn max_entries(&self) -> usize {
        self.max_entries
    }

    /// Returns the number of currently tracked login IPs.
    pub fn tracked_count(&self) -> usize {
        self.last_login_by_ip.len()
    }

    /// Returns the total number of cooldown-gated cleanup scans executed.
    pub fn eviction_runs(&self) -> u64 {
        self.eviction_gate.runs()
    }

    fn evict_expired_with_cooldown(&self, now: Instant, cooldown: Duration) {
        if !self.eviction_gate.try_acquire(now) {
            return;
        }
        self.eviction_gate.mark_ran(now);
        let mut evicted = 0usize;
        self.last_login_by_ip.retain(|_, ts| {
            if now.saturating_duration_since(*ts) >= cooldown {
                evicted += 1;
                false
            } else {
                true
            }
        });
        if evicted > 0 {
            self.tracked_slots.fetch_sub(evicted, Ordering::AcqRel);
        }
    }

    /// Checks whether `ip` has waited at least `cooldown` since its last login attempt.
    /// Records the attempt timestamp when permitted.
    pub fn check_and_record(&self, ip: IpAddr, cooldown: Duration) -> Result<(), SecurityError> {
        if cooldown.is_zero() {
            return Ok(());
        }
        let now = Instant::now();

        if let Some(mut entry) = self.last_login_by_ip.get_mut(&ip) {
            let elapsed = now.saturating_duration_since(*entry);
            if elapsed < cooldown {
                let remaining_ms = cooldown.saturating_sub(elapsed).as_millis();
                return Err(SecurityError::RateLimitExceeded {
                    ip,
                    reason: format!("Logging in too fast (retry after {remaining_ms}ms cooldown)"),
                });
            }
            *entry = now;
            return Ok(());
        }

        if self.tracked_slots.load(Ordering::Acquire) >= self.cleanup_threshold {
            self.evict_expired_with_cooldown(now, cooldown);
        }

        if !try_reserve_slot(&self.tracked_slots, self.max_entries) {
            self.evict_expired_with_cooldown(now, cooldown);
            if !try_reserve_slot(&self.tracked_slots, self.max_entries) {
                return Err(SecurityError::RateLimitExceeded {
                    ip,
                    reason: format!(
                        "Login rate limiter capacity ({}) reached; try again shortly",
                        self.max_entries
                    ),
                });
            }
        }

        match self.last_login_by_ip.entry(ip) {
            Entry::Occupied(mut entry) => {
                self.tracked_slots.fetch_sub(1, Ordering::AcqRel);
                let elapsed = now.saturating_duration_since(*entry.get());
                if elapsed < cooldown {
                    let remaining_ms = cooldown.saturating_sub(elapsed).as_millis();
                    return Err(SecurityError::RateLimitExceeded {
                        ip,
                        reason: format!(
                            "Logging in too fast (retry after {remaining_ms}ms cooldown)"
                        ),
                    });
                }
                *entry.get_mut() = now;
                Ok(())
            }
            Entry::Vacant(vacant) => {
                vacant.insert(now);
                Ok(())
            }
        }
    }
}
