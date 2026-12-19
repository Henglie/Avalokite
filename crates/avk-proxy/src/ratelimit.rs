//! Per-host asynchronous token-bucket / GCRA rate limiter for `avk-proxy` (Apache-2.0).
//!
//! Enforces a per-host minimum request spacing (`min_delay_ms`) with configurable
//! token-bucket burst allowance (`burst`, clamped to `1..=64`). Locks are released
//! strictly BEFORE sleeping so concurrent requests targeting different hosts never
//! block one another. Loopback hosts (`127.0.0.1`, `localhost`, `::1`) are NOT
//! hard-exempted so local integration tests and local targets honor explicit limits.

use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::time::Instant;

const MAX_BURST: u32 = 64;
const PRUNE_THRESHOLD: usize = 2048;

#[derive(Debug, Clone, Copy)]
struct BucketState {
    /// Theoretical time at which the host's token bucket will be completely refilled.
    debt_until: Instant,
}

#[derive(Debug)]
struct LimiterInner {
    min_delay_ms: u64,
    burst: u32,
    buckets: HashMap<String, BucketState>,
}

/// Async thread-safe per-host token-bucket rate limiter.
#[derive(Debug)]
pub struct HostRateLimiter {
    inner: Mutex<LimiterInner>,
}

impl Default for HostRateLimiter {
    fn default() -> Self {
        Self::new(0, 1)
    }
}

impl HostRateLimiter {
    /// Create a new per-host rate limiter.
    ///
    /// - `min_delay_ms == 0` disables rate limiting completely.
    /// - `burst == 0` is treated as `1`, and values above `64` are clamped to `64`.
    pub fn new(min_delay_ms: u64, burst: u32) -> Self {
        Self {
            inner: Mutex::new(LimiterInner {
                min_delay_ms,
                burst: normalize_burst(burst),
                buckets: HashMap::new(),
            }),
        }
    }

    /// Hot-reconfigure rate-limit parameters and reset existing host buckets.
    pub async fn reconfigure(&self, min_delay_ms: u64, burst: u32) {
        let mut guard = self.inner.lock().await;
        guard.min_delay_ms = min_delay_ms;
        guard.burst = normalize_burst(burst);
        guard.buckets.clear();
    }

    /// Return current `(min_delay_ms, effective_burst)` settings.
    pub async fn config(&self) -> (u64, u32) {
        let guard = self.inner.lock().await;
        (guard.min_delay_ms, guard.burst)
    }

    /// Acquire one token for `host`, sleeping if the host's burst bucket is exhausted.
    ///
    /// Releases the internal mutex BEFORE sleeping so requests to different hosts proceed
    /// concurrently without contention. Returns milliseconds slept (`0` when within burst
    /// or when rate limiting is disabled).
    pub async fn acquire(&self, host: &str) -> u64 {
        let key = normalize_host_key(host);
        if key.is_empty() {
            return 0;
        }

        let wait = {
            let mut guard = self.inner.lock().await;
            if guard.min_delay_ms == 0 {
                return 0;
            }

            let now = Instant::now();
            if guard.buckets.len() > PRUNE_THRESHOLD {
                guard.buckets.retain(|_, state| state.debt_until > now);
            }

            let interval = Duration::from_millis(guard.min_delay_ms);
            let max_window = interval.saturating_mul(guard.burst);

            let state = guard
                .buckets
                .entry(key)
                .or_insert(BucketState { debt_until: now });

            let base = if state.debt_until > now {
                state.debt_until
            } else {
                now
            };
            let new_debt_until = base + interval;
            state.debt_until = new_debt_until;

            let limit_deadline = now + max_window;
            if new_debt_until > limit_deadline {
                new_debt_until.duration_since(limit_deadline)
            } else {
                Duration::ZERO
            }
            // MutexGuard drops here, strictly BEFORE any async sleep.
        };

        if wait.is_zero() {
            return 0;
        }

        let sleep_start = Instant::now();
        tokio::time::sleep(wait).await;
        let slept_ms = sleep_start.elapsed().as_millis() as u64;
        slept_ms.max(wait.as_millis() as u64).max(1)
    }
}

#[inline]
fn normalize_burst(burst: u32) -> u32 {
    burst.clamp(1, MAX_BURST)
}

#[inline]
fn normalize_host_key(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn disabled_limiter_never_waits() {
        let limiter = HostRateLimiter::new(0, 0);
        assert_eq!(limiter.config().await, (0, 1));
        for _ in 0..5 {
            assert_eq!(limiter.acquire("127.0.0.1").await, 0);
        }
    }

    #[tokio::test]
    async fn burst_allows_n_immediate_requests_and_throttles_next() {
        let limiter = HostRateLimiter::new(120, 3);
        assert_eq!(limiter.config().await, (120, 3));

        let t0 = Instant::now();
        // First 3 requests consume burst tokens immediately.
        assert_eq!(limiter.acquire("api.example.com").await, 0);
        assert_eq!(limiter.acquire("api.example.com").await, 0);
        assert_eq!(limiter.acquire("api.example.com").await, 0);
        assert!(
            t0.elapsed() < Duration::from_millis(80),
            "burst should complete immediately, got {:?}",
            t0.elapsed()
        );

        // 4th request (N+1) must wait ~min_delay_ms (120ms).
        let waited = limiter.acquire("api.example.com").await;
        let total = t0.elapsed();
        assert!(
            waited >= 100,
            "expected 4th request to report wait >= 100ms, got {waited}ms"
        );
        assert!(
            total >= Duration::from_millis(115),
            "expected total elapsed >= 115ms after 4th request, got {total:?}"
        );
    }

    #[tokio::test]
    async fn different_hosts_do_not_block_each_other() {
        let limiter = Arc::new(HostRateLimiter::new(200, 1));

        // Exhaust burst on host-a.test
        assert_eq!(limiter.acquire("host-a.test").await, 0);

        // Spawn a delayed 2nd request on host-a.test concurrently with a fresh request on host-b.test
        let lim_a = limiter.clone();
        let task_a = tokio::spawn(async move { lim_a.acquire("host-a.test").await });

        // Give task_a a moment to enter its sleep after releasing the mutex
        tokio::time::sleep(Duration::from_millis(15)).await;

        let t_b = Instant::now();
        let waited_b = limiter.acquire("host-b.test").await;
        let elapsed_b = t_b.elapsed();

        assert_eq!(waited_b, 0, "different host should not wait");
        assert!(
            elapsed_b < Duration::from_millis(80),
            "host-b.test must not be blocked by host-a.test sleep, got {elapsed_b:?}"
        );

        let waited_a = task_a.await.unwrap();
        assert!(
            waited_a >= 170,
            "host-a.test 2nd request should still wait ~200ms, got {waited_a}ms"
        );
    }

    #[tokio::test]
    async fn loopback_hosts_are_rate_limited_and_reconfigure_works() {
        let limiter = HostRateLimiter::new(100, 0); // burst 0 -> 1
        assert_eq!(limiter.config().await, (100, 1));

        let t0 = Instant::now();
        assert_eq!(limiter.acquire("127.0.0.1").await, 0);
        let waited = limiter.acquire("127.0.0.1").await;
        assert!(waited >= 85, "expected loopback wait >= 85ms, got {waited}ms");
        assert!(t0.elapsed() >= Duration::from_millis(95));

        // Burst clamping upper bound and live disable via reconfigure
        limiter.reconfigure(50, 999).await;
        assert_eq!(limiter.config().await, (50, 64));

        limiter.reconfigure(0, 1).await;
        assert_eq!(limiter.acquire("127.0.0.1").await, 0);
        assert_eq!(limiter.acquire("127.0.0.1").await, 0);
    }
}
