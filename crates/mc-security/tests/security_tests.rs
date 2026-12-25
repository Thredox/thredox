use mc_security::{
    validate_handshake, validate_username, with_stage_timeout, IpConnectionTracker, IpRateLimiter,
    SecurityError, TokenBucket,
};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{advance, pause, Instant};

#[tokio::test]
async fn test_token_bucket_burst_and_refill() {
    pause(); // Determinist virtual time control

    let now = Instant::now();
    // Capacity 5, refill rate 2 tokens per second
    let mut bucket = TokenBucket::new(5.0, 2.0, now);

    // 1. Consume full capacity (5 tokens)
    for _ in 0..5 {
        assert!(bucket.try_consume(Instant::now(), 1.0));
    }

    // 2. 6th attempt should fail immediately
    assert!(!bucket.try_consume(Instant::now(), 1.0));

    // 3. Advance virtual time by 1 second -> should refill 2 tokens
    advance(Duration::from_secs(1)).await;
    assert!(bucket.try_consume(Instant::now(), 1.0));
    assert!(bucket.try_consume(Instant::now(), 1.0));
    assert!(!bucket.try_consume(Instant::now(), 1.0));

    // 4. Advance virtual time by 10 seconds -> should cap at capacity (5 tokens)
    advance(Duration::from_secs(10)).await;
    for _ in 0..5 {
        assert!(bucket.try_consume(Instant::now(), 1.0));
    }
    assert!(!bucket.try_consume(Instant::now(), 1.0));
}

#[tokio::test]
async fn test_ip_rate_limiter_enforcement_and_isolation() {
    pause();

    let limiter = IpRateLimiter::new(2, 3); // 2/sec refill, 3 burst
    let ip1 = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1));
    let ip2 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));

    // IP1 exhausts its burst (3)
    assert!(limiter.check(ip1).is_ok());
    assert!(limiter.check(ip1).is_ok());
    assert!(limiter.check(ip1).is_ok());
    assert!(matches!(
        limiter.check(ip1),
        Err(SecurityError::RateLimitExceeded { .. })
    ));

    // IP2 should still have its full burst available (isolation)
    assert!(limiter.check(ip2).is_ok());
    assert!(limiter.check(ip2).is_ok());
    assert!(limiter.check(ip2).is_ok());
    assert!(matches!(
        limiter.check(ip2),
        Err(SecurityError::RateLimitExceeded { .. })
    ));

    // Advance virtual time by 1s -> IP1 should get 2 tokens
    advance(Duration::from_secs(1)).await;
    assert!(limiter.check(ip1).is_ok());
    assert!(limiter.check(ip1).is_ok());
    assert!(matches!(
        limiter.check(ip1),
        Err(SecurityError::RateLimitExceeded { .. })
    ));
}

#[tokio::test]
async fn test_ip_rate_limiter_eviction() {
    pause();

    let limiter = IpRateLimiter::new(5, 5);
    let ip = IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1));

    // Create entry
    assert!(limiter.check(ip).is_ok());
    assert_eq!(limiter.tracked_count(), 1);

    // Advance time so bucket refills to max capacity (5) and becomes idle
    advance(Duration::from_secs(60)).await;

    // Evict entries idle for > 30s
    let evicted = limiter.clean_expired(Duration::from_secs(30));
    assert_eq!(evicted, 1);
    assert_eq!(limiter.tracked_count(), 0);
}

#[test]
fn test_ip_connection_tracker_limits_and_raii_guard() {
    let tracker = IpConnectionTracker::new();
    let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50));
    let max_connections = 2;

    // 1. Acquire up to limit
    let guard1 = tracker.acquire(ip, max_connections).expect("acquire 1");
    assert_eq!(tracker.count_for(ip), 1);

    let guard2 = tracker.acquire(ip, max_connections).expect("acquire 2");
    assert_eq!(tracker.count_for(ip), 2);

    // 2. 3rd attempt must be rejected
    let err = tracker.acquire(ip, max_connections).unwrap_err();
    assert_eq!(
        err,
        SecurityError::MaxConnectionsExceeded {
            ip,
            max: max_connections
        }
    );

    // 3. Drop one guard -> slot freed
    drop(guard1);
    assert_eq!(tracker.count_for(ip), 1);

    let _guard3 = tracker.acquire(ip, max_connections).expect("acquire 3");
    assert_eq!(tracker.count_for(ip), 2);

    // 4. Drop all guards -> IP removed from map (no memory leak)
    drop(guard2);
    drop(_guard3);
    assert_eq!(tracker.count_for(ip), 0);
    assert_eq!(tracker.active_ips_count(), 0);
}

#[tokio::test]
async fn test_connection_limiter_concurrent_drop_no_toctou() {
    let tracker = Arc::new(IpConnectionTracker::new());
    let ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));

    // Spawn 50 concurrent tasks acquiring and dropping guards rapidly
    let mut handles = Vec::new();
    for _ in 0..50 {
        let t = tracker.clone();
        handles.push(tokio::spawn(async move {
            for _ in 0..20 {
                if let Ok(guard) = t.acquire(ip, 100) {
                    tokio::task::yield_now().await;
                    drop(guard);
                }
            }
        }));
    }

    for h in handles {
        h.await.unwrap();
    }

    assert_eq!(tracker.count_for(ip), 0);
    assert_eq!(tracker.active_ips_count(), 0);
}

#[tokio::test]
async fn test_with_stage_timeout() {
    pause();

    // 1. Fast completion
    let fast_op = async { Ok::<i32, SecurityError>(42) };
    let result = with_stage_timeout("Handshake", Duration::from_secs(5), fast_op).await;
    assert_eq!(result, Ok(42));

    // 2. Timeout expiration
    let slow_op = async {
        tokio::time::sleep(Duration::from_secs(10)).await;
        Ok::<i32, SecurityError>(100)
    };
    let slow_task = tokio::spawn(with_stage_timeout("Login", Duration::from_secs(3), slow_op));
    advance(Duration::from_secs(4)).await;

    let res = slow_task.await.expect("join");
    assert_eq!(
        res,
        Err(SecurityError::Timeout {
            stage: "Login",
            elapsed_secs: 3
        })
    );
}

#[test]
fn test_handshake_and_username_filters() {
    // Valid handshake (vanilla and modded Forge/FML/NeoForge)
    assert!(validate_handshake("mc.example.com", 25565, 765).is_ok());
    assert!(validate_handshake("mc.example.com\0FML\0", 25565, 765).is_ok());

    // Suspicious handshakes
    assert!(validate_handshake("", 25565, 765).is_err());
    assert!(validate_handshake(&"a".repeat(256), 25565, 765).is_err());
    assert!(validate_handshake("mc.example.com", 0, 765).is_err());
    assert!(validate_handshake("mc.example.com", 25565, -1).is_err());

    // Valid usernames
    assert!(validate_username("Notch").is_ok());
    assert!(validate_username("Alex_123").is_ok());
    assert!(validate_username("x").is_ok());

    // Invalid usernames
    assert!(validate_username("").is_err());
    assert!(validate_username(&"a".repeat(17)).is_err());
    assert!(validate_username("Steve ").is_err());
    assert!(validate_username("Player!").is_err());
    assert!(validate_username("User@Name").is_err());
}

#[test]
fn test_player_key_expiry_and_encryption_sig_malformed_inputs() {
    use mc_security::{verify_encryption_response_signature, verify_player_key_not_expired};
    use std::time::{SystemTime, UNIX_EPOCH};

    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    assert!(verify_player_key_not_expired(now_ms + 60_000).is_ok());
    assert!(verify_player_key_not_expired(1_000).is_err());

    // Malformed DER public key is cleanly rejected without panicking
    let err =
        verify_encryption_response_signature(&[0xFF, 0x00, 0xAA], &[1, 2, 3, 4], 42, &[0x11; 128]);
    assert!(err.is_err());
}

#[test]
fn test_v1_pem_76_char_line_wrapping() {
    use mc_security::format_v1_rsa_public_key_pem;

    // 294 bytes DER mimics an RSA-2048 SubjectPublicKeyInfo (392 Base64 chars -> 5x76 + 1x12 lines)
    let sample_der = vec![0x30u8; 294];
    let pem = format_v1_rsa_public_key_pem(&sample_der);
    let lines: Vec<&str> = pem.lines().collect();
    assert_eq!(lines[0], "-----BEGIN RSA PUBLIC KEY-----");
    assert_eq!(
        *lines.last().expect("footer"),
        "-----END RSA PUBLIC KEY-----"
    );
    let body_lines = &lines[1..lines.len() - 1];
    assert_eq!(body_lines.len(), 6);
    for (i, line) in body_lines.iter().enumerate() {
        if i + 1 < body_lines.len() {
            assert_eq!(line.len(), 76, "MIME line {i} must be 76 chars");
        } else {
            assert_eq!(line.len(), 12);
        }
    }
    assert!(pem.ends_with("-----END RSA PUBLIC KEY-----\n"));
}

#[tokio::test]
async fn test_ip_rate_limiter_update_limits_hot_reload() {
    pause();

    let limiter = IpRateLimiter::new(1, 1);
    let ip1 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10));
    let ip2 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 11));

    assert_eq!(limiter.current_limits(), (1, 1));
    assert!(limiter.check(ip1).is_ok());
    assert!(limiter.check(ip1).is_err());

    // Reload to higher burst (5) and refill rate (10/s)
    limiter.update_limits(10, 5);
    assert_eq!(limiter.current_limits(), (10, 5));

    // Existing IP gains burst capacity delta (+4) and new IP gets full 5
    for _ in 0..4 {
        assert!(limiter.check(ip1).is_ok());
    }
    assert!(limiter.check(ip1).is_err());

    for _ in 0..5 {
        assert!(limiter.check(ip2).is_ok());
    }
    assert!(limiter.check(ip2).is_err());

    // Advance 1s -> 10/s refills back to cap (5)
    advance(Duration::from_secs(1)).await;
    for _ in 0..5 {
        assert!(limiter.check(ip1).is_ok());
    }
    assert!(limiter.check(ip1).is_err());

    // Reload down to tighter burst (1)
    limiter.update_limits(1, 1);
    assert_eq!(limiter.current_limits(), (1, 1));
    let ip3 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 12));
    assert!(limiter.check(ip3).is_ok());
    assert!(limiter.check(ip3).is_err());
}

#[tokio::test]
async fn test_ip_rate_limiter_hard_cap_and_cooldown_eviction() {
    use mc_security::{DEFAULT_MAX_TRACKED_IPS, MIN_EVICTION_COOLDOWN_MS};

    pause();

    assert_eq!(DEFAULT_MAX_TRACKED_IPS, 65_536);
    assert_eq!(MIN_EVICTION_COOLDOWN_MS, 1_000);

    let max_entries = 64usize;
    let limiter = IpRateLimiter::with_max_entries(10, 5, max_entries)
        .with_auto_evict_idle(Duration::from_secs(10));
    assert_eq!(limiter.max_entries(), max_entries);

    let existing_ip = IpAddr::V4(Ipv4Addr::new(10, 10, 0, 1));
    assert!(limiter.check(existing_ip).is_ok());

    // Flood 200 distinct IPs rapidly at t=0: table must never exceed max_entries
    // and uncached IPs beyond capacity must fail closed without allocating.
    let mut allowed_count = 1usize; // existing_ip already allowed
    let mut rejected_count = 0usize;
    for idx in 1..200u32 {
        let ip = IpAddr::V4(Ipv4Addr::from(0x0A14_0000u32 + idx));
        match limiter.check(ip) {
            Ok(()) => allowed_count += 1,
            Err(SecurityError::RateLimitExceeded { .. }) => rejected_count += 1,
            Err(other) => panic!("Unexpected error: {other:?}"),
        }
        assert!(
            limiter.tracked_count() <= max_entries,
            "tracked_count {} exceeded max_entries {max_entries}",
            limiter.tracked_count()
        );
    }
    assert_eq!(allowed_count, max_entries);
    assert_eq!(rejected_count, 200 - max_entries);
    assert_eq!(limiter.tracked_count(), max_entries);
    assert_eq!(
        limiter.eviction_runs(),
        1,
        "Eviction scan must be throttled by cooldown during burst"
    );

    // Existing tracked IP continues operating via its own token bucket even at cap.
    for _ in 0..4 {
        assert!(limiter.check(existing_ip).is_ok());
    }
    assert!(matches!(
        limiter.check(existing_ip),
        Err(SecurityError::RateLimitExceeded { .. })
    ));

    // Advance past idle expiration + cooldown -> expired idle entries are pruned automatically.
    advance(Duration::from_secs(15)).await;
    let newcomer = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 99));
    assert!(
        limiter.check(newcomer).is_ok(),
        "New IP must succeed once expired idle buckets are evicted after cooldown"
    );
    assert!(limiter.tracked_count() <= max_entries);
    assert!(limiter.tracked_count() < max_entries);
    assert_eq!(limiter.eviction_runs(), 2);
}

#[tokio::test]
async fn test_login_rate_limiter_cooldown_avoids_retain_storm_and_caps_memory() {
    use mc_security::{LoginRateLimiter, DEFAULT_MAX_LOGIN_ENTRIES};

    pause();

    assert_eq!(DEFAULT_MAX_LOGIN_ENTRIES, 65_536);

    // 1. 15,000+ rapid distinct IPs on default LoginRateLimiter:
    //    eviction runs at most once per MIN_EVICTION_COOLDOWN_MS (not per-insert above 10,000).
    let limiter = LoginRateLimiter::new();
    assert_eq!(limiter.max_entries(), DEFAULT_MAX_LOGIN_ENTRIES);

    let login_cooldown = Duration::from_secs(5);
    let wall_start = std::time::Instant::now();
    for idx in 0..15_500u32 {
        let ip = IpAddr::V4(Ipv4Addr::from(0x0B00_0000u32 + idx));
        assert!(
            limiter.check_and_record(ip, login_cooldown).is_ok(),
            "IP {idx} within cap should be recorded"
        );
    }
    let elapsed = wall_start.elapsed();
    assert_eq!(limiter.tracked_count(), 15_500);
    assert!(
        limiter.tracked_count() <= limiter.max_entries(),
        "tracked_count exceeded cap"
    );
    assert_eq!(
        limiter.eviction_runs(),
        1,
        "15,500 rapid logins within cooldown must execute retain at most once, got {}",
        limiter.eviction_runs()
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "15,500 rapid logins took too long ({elapsed:?}), O(N) retain storm suspected"
    );

    // Advance past login cooldown + eviction cooldown -> next attempt triggers one cleanup pass.
    advance(Duration::from_secs(6)).await;
    let fresh_ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 77));
    assert!(limiter.check_and_record(fresh_ip, login_cooldown).is_ok());
    assert_eq!(limiter.tracked_count(), 1);
    assert_eq!(limiter.eviction_runs(), 2);

    // 2. Verify hard cap enforcement on a smaller LoginRateLimiter capacity.
    let bounded = LoginRateLimiter::with_max_entries(64);
    let existing = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1));
    assert!(bounded.check_and_record(existing, login_cooldown).is_ok());

    for idx in 2..=64u32 {
        let ip = IpAddr::V4(Ipv4Addr::from(0xC633_6400u32 + idx));
        assert!(bounded.check_and_record(ip, login_cooldown).is_ok());
    }
    assert_eq!(bounded.tracked_count(), 64);

    for idx in 65..150u32 {
        let ip = IpAddr::V4(Ipv4Addr::from(0xC633_6400u32 + idx));
        assert!(
            matches!(
                bounded.check_and_record(ip, login_cooldown),
                Err(SecurityError::RateLimitExceeded { .. })
            ),
            "Foreign IP {idx} must fail closed when login tracker reaches capacity"
        );
        assert!(bounded.tracked_count() <= 64);
    }

    // Existing IP cooldown check still functions normally while table is full.
    assert!(matches!(
        bounded.check_and_record(existing, login_cooldown),
        Err(SecurityError::RateLimitExceeded { .. })
    ));

    advance(Duration::from_secs(6)).await;
    assert!(bounded.check_and_record(existing, login_cooldown).is_ok());
    let post_evict_ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 200));
    assert!(bounded
        .check_and_record(post_evict_ip, login_cooldown)
        .is_ok());
    assert!(bounded.tracked_count() <= 64);
}
