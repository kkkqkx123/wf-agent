use std::future::Future;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};

pub use wf_types::Timestamp;

pub fn now() -> Timestamp {
    Utc::now().timestamp_millis()
}

/// Last stamp handed out by [`monotonic_now`].
static LAST_MONOTONIC: AtomicI64 = AtomicI64::new(i64::MIN);

/// Strictly increasing timestamp for optimistic-concurrency stamps.
/// Definition saves stamp `updated_at` through this function and
/// replacement checks compare those stamps for equality, so two writes
/// in the same wall-clock millisecond must never share a stamp. Kept
/// separate from [`now`] so ordinary time reads stay true wall clock;
/// the counter only advances on definition-save stamps, which are rare
/// enough that it cannot drift ahead of the wall clock.
pub fn monotonic_now() -> Timestamp {
    let current = Utc::now().timestamp_millis();
    loop {
        let last = LAST_MONOTONIC.load(Ordering::SeqCst);
        let next = current.max(last.saturating_add(1));
        if LAST_MONOTONIC
            .compare_exchange(last, next, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return next;
        }
    }
}

/// Wall-clock milliseconds since the Unix epoch. Centralized here so
/// servers, sandboxes and other callers share one epoch-ms source.
pub fn epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Poll `cond` every `interval` until it returns `true` or `deadline`
/// elapses. The condition is checked once immediately, then after each
/// sleep. Returns `true` when the condition was met, `false` on timeout.
///
/// Shared by production settle-polls (compression, event wait) and test
/// `wait_until` helpers so poll intervals and timeout boundaries come from
/// one place instead of ad-hoc sleep loops.
pub async fn poll_until<F, Fut>(interval: Duration, deadline: Duration, mut cond: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let start = std::time::Instant::now();
    loop {
        if cond().await {
            return true;
        }
        if start.elapsed() >= deadline {
            return false;
        }
        tokio::time::sleep(interval).await;
    }
}

pub fn datetime_from_timestamp(ts: Timestamp) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ts).unwrap_or(DateTime::UNIX_EPOCH)
}

pub fn timestamp_to_iso(ts: Timestamp) -> String {
    datetime_from_timestamp(ts).to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::monotonic_now;

    #[test]
    fn monotonic_now_is_strictly_increasing() {
        let mut previous = monotonic_now();
        for _ in 0..1000 {
            let current = monotonic_now();
            assert!(current > previous, "{current} must exceed {previous}");
            previous = current;
        }
    }
}
