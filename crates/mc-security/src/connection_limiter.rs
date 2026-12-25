use crate::error::SecurityError;
use dashmap::DashMap;
use std::net::IpAddr;
use std::sync::Arc;

/// RAII Guard that decrements active connection count on drop.
#[derive(Debug)]
pub struct ConnectionGuard {
    ip: IpAddr,
    tracker: Arc<DashMap<IpAddr, u32>>,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.tracker.remove_if_mut(&self.ip, |_ip, count| {
            if *count > 1 {
                *count -= 1;
                false // Decrement without removing
            } else {
                true // Remove atomically
            }
        });
    }
}

/// Tracks and limits concurrent connections per IP.
#[derive(Clone)]
pub struct IpConnectionTracker {
    connections: Arc<DashMap<IpAddr, u32>>,
}

impl Default for IpConnectionTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl IpConnectionTracker {
    pub fn new() -> Self {
        Self {
            connections: Arc::new(DashMap::new()),
        }
    }

    /// Attempts to acquire a connection slot for the given IP.
    /// Returns an RAII `ConnectionGuard` that automatically decrements the count when dropped.
    pub fn acquire(&self, ip: IpAddr, max_per_ip: u32) -> Result<ConnectionGuard, SecurityError> {
        let mut entry = self.connections.entry(ip).or_insert(0);
        if *entry >= max_per_ip {
            return Err(SecurityError::MaxConnectionsExceeded {
                ip,
                max: max_per_ip,
            });
        }

        *entry += 1;

        Ok(ConnectionGuard {
            ip,
            tracker: self.connections.clone(),
        })
    }

    /// Returns current active connection count for a specific IP.
    pub fn count_for(&self, ip: IpAddr) -> u32 {
        self.connections.get(&ip).map(|v| *v).unwrap_or(0)
    }

    /// Returns the number of distinct IPs currently tracked.
    pub fn active_ips_count(&self) -> usize {
        self.connections.len()
    }
}
