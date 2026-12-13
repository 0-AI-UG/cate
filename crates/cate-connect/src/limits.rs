//! Bounds on what one key, one address and everybody together may use.

use std::{
    collections::HashMap,
    hash::Hash,
    net::{IpAddr, Ipv6Addr},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

/// A budget that refills steadily up to `burst`.
#[derive(Clone, Copy, Debug)]
pub struct Rate {
    pub burst: f64,
    pub per_second: f64,
}

impl Rate {
    pub const fn new(burst: f64, per_second: f64) -> Self {
        Self { burst, per_second }
    }
}

#[derive(Clone, Debug)]
pub struct Limits {
    /// Open rendezvous connections, held polls included.
    pub connections: usize,
    pub connections_per_address: usize,
    /// New connections of one address, rendezvous and relay separately. A
    /// connection carries one request.
    pub requests_per_address: Rate,
    pub requests_per_key: Rate,
    pub registrations: usize,
    pub registrations_per_address: usize,
    pub registrations_per_key: usize,
    /// Undelivered offers of one registration.
    pub offers: usize,
    /// Routes one pairing ticket may open.
    pub pairing_routes: u32,
    /// Issued routes that both peers have not joined yet.
    pub pending_routes: usize,
    pub route_lifetime: Duration,
    /// Longest time a relay poll is held.
    pub poll: Duration,
    /// Open relay connections before and after joining.
    pub relay_connections: usize,
    pub relay_connections_per_address: usize,
    /// Joined pairs being forwarded.
    pub sessions: usize,
    pub sessions_per_key: usize,
    pub bytes_per_key: Rate,
    pub bytes_per_address: Rate,
    /// A pair that moves nothing for this long ends.
    pub idle: Duration,
    /// A peer that accepts nothing for this long ends its pair.
    pub stall: Duration,
    pub session_lifetime: Duration,
    pub pushes_per_key: Rate,
    pub pushes_per_address: Rate,
    pub pushes_in_flight: usize,
    pub http_connections: usize,
}

const MIB: f64 = 1024.0 * 1024.0;

impl Default for Limits {
    fn default() -> Self {
        Self {
            connections: 8_192,
            connections_per_address: 128,
            requests_per_address: Rate::new(240.0, 20.0),
            requests_per_key: Rate::new(60.0, 3.0),
            registrations: 8_192,
            registrations_per_address: 256,
            registrations_per_key: 4,
            offers: 16,
            pairing_routes: 8,
            pending_routes: 2_048,
            route_lifetime: Duration::from_secs(10),
            poll: Duration::from_secs(cate_protocol::rendezvous::POLL_SECONDS),
            relay_connections: 2_048,
            relay_connections_per_address: 128,
            sessions: 512,
            sessions_per_key: 32,
            bytes_per_key: Rate::new(16.0 * MIB, 4.0 * MIB),
            bytes_per_address: Rate::new(32.0 * MIB, 8.0 * MIB),
            idle: Duration::from_secs(15 * 60),
            stall: Duration::from_secs(60),
            session_lifetime: Duration::from_secs(24 * 60 * 60),
            // As the Electron service: 120 pushes per runtime and hour.
            pushes_per_key: Rate::new(120.0, 120.0 / 3600.0),
            pushes_per_address: Rate::new(1_200.0, 1_200.0 / 3600.0),
            pushes_in_flight: 64,
            http_connections: 256,
        }
    }
}

/// Whom an address limit counts: an IPv4 address or an IPv6 /64, which one
/// subscriber usually holds whole.
pub(crate) fn subscriber(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(ip) => {
            let mut parts = ip.segments();
            parts[4..].fill(0);
            IpAddr::V6(Ipv6Addr::from(parts))
        }
        v4 => v4,
    }
}

/// Callers tracked at once by one rate table.
const TRACKED: usize = 65_536;

struct Bucket {
    tokens: f64,
    at: Instant,
}

/// One refilling budget per caller.
pub(crate) struct Rates<K> {
    rate: Rate,
    buckets: Mutex<HashMap<K, Bucket>>,
}

impl<K: Copy + Eq + Hash> Rates<K> {
    pub(crate) fn new(rate: Rate) -> Self {
        Self {
            rate,
            buckets: Mutex::default(),
        }
    }

    /// Take one unit, or refuse.
    pub(crate) fn take(&self, key: K) -> bool {
        self.with(key, |bucket| {
            let granted = bucket.tokens >= 1.0;
            if granted {
                bucket.tokens -= 1.0;
            }
            granted
        })
        .unwrap_or(false)
    }

    /// Take `amount` now and return how long the caller has to wait for it.
    pub(crate) fn spend(&self, key: K, amount: usize) -> Duration {
        self.with(key, |bucket| {
            bucket.tokens -= amount as f64;
            Duration::from_secs_f64((-bucket.tokens).max(0.0) / self.rate.per_second)
        })
        .unwrap_or(Duration::from_secs(1))
    }

    fn with<T>(&self, key: K, change: impl FnOnce(&mut Bucket) -> T) -> Option<T> {
        let now = Instant::now();
        let mut buckets = lock(&self.buckets);
        if buckets.len() >= TRACKED && !buckets.contains_key(&key) {
            buckets.retain(|_, bucket| self.refilled(bucket, now) < self.rate.burst);
            if buckets.len() >= TRACKED {
                return None;
            }
        }
        let bucket = buckets.entry(key).or_insert(Bucket {
            tokens: self.rate.burst,
            at: now,
        });
        bucket.tokens = self.refilled(bucket, now);
        bucket.at = now;
        Some(change(bucket))
    }

    fn refilled(&self, bucket: &Bucket, now: Instant) -> f64 {
        let passed = now.saturating_duration_since(bucket.at).as_secs_f64();
        (bucket.tokens + passed * self.rate.per_second).min(self.rate.burst)
    }
}

/// How many things each caller holds open.
pub(crate) struct Counts<K: Copy + Eq + Hash> {
    limit: usize,
    held: Mutex<HashMap<K, usize>>,
}

pub(crate) struct Held<K: Copy + Eq + Hash> {
    counts: Arc<Counts<K>>,
    key: K,
}

impl<K: Copy + Eq + Hash> Counts<K> {
    pub(crate) fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            limit,
            held: Mutex::default(),
        })
    }

    pub(crate) fn hold(self: &Arc<Self>, key: K) -> Option<Held<K>> {
        let mut held = lock(&self.held);
        let count = held.entry(key).or_default();
        if *count >= self.limit {
            if *count == 0 {
                held.remove(&key);
            }
            return None;
        }
        *count += 1;
        Some(Held {
            counts: self.clone(),
            key,
        })
    }

    pub(crate) fn full(&self, key: &K) -> bool {
        lock(&self.held).get(key).copied().unwrap_or(0) >= self.limit
    }
}

impl<K: Copy + Eq + Hash> Drop for Held<K> {
    fn drop(&mut self) {
        let mut held = lock(&self.counts.held);
        if let Some(count) = held.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                held.remove(&self.key);
            }
        }
    }
}

/// The tables stay consistent between statements, so a panic elsewhere must
/// not take the service down with a poisoned lock.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn budgets_refill_and_bytes_are_paid_by_waiting() {
        let rates = Rates::new(Rate::new(2.0, 1.0));
        assert!(rates.take(1) && rates.take(1) && !rates.take(1));
        assert!(rates.take(2), "another caller has its own budget");
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(rates.take(1) && !rates.take(1));
        assert_eq!(rates.spend(3, 2), Duration::ZERO);
        assert_eq!(rates.spend(3, 5), Duration::from_secs(5));
    }

    #[test]
    fn counts_release_on_drop_and_forget_idle_callers() {
        let counts = Counts::new(1);
        let held = counts.hold("a").unwrap();
        assert!(counts.hold("a").is_none() && counts.full(&"a"));
        assert!(counts.hold("b").is_some());
        drop(held);
        assert!(lock(&counts.held).is_empty());
    }

    #[test]
    fn an_ipv6_subscriber_is_its_64_and_mapped_addresses_are_ipv4() {
        let ip = |text: &str| subscriber(text.parse().unwrap());
        assert_eq!(ip("2001:db8:1:2:3:4:5:6"), ip("2001:db8:1:2::1"));
        assert_ne!(ip("2001:db8:1:2::1"), ip("2001:db8:1:3::1"));
        assert_eq!(ip("::ffff:192.0.2.1"), ip("192.0.2.1"));
    }
}
