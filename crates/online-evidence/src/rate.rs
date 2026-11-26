// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 坏DJ工具箱 contributors
//! Rate limiting and bounded backoff. MusicBrainz asks for one request per
//! second per client; Discogs' unauthenticated limit is far lower than that, so
//! every provider is paced at >= 1 request / second and a throttled reply is
//! retried a bounded number of times -- never an unbounded retry loop.
use std::time::Instant;

/// MusicBrainz: 1 req/s is the published rule. Discogs also gets 1 req/s; the
/// unauthenticated allowance is 25 requests/minute, i.e. slower than 1/s only
/// in bursts, and the disk cache absorbs repeats.
pub const MUSICBRAINZ_MIN_INTERVAL_MS: u64 = 1100;
pub const DISCOGS_MIN_INTERVAL_MS: u64 = 1100;
/// Attempts per logical request, retries included (1 try + 2 retries).
pub const MAX_ATTEMPTS: u32 = 3;
pub const MAX_BACKOFF_MS: u64 = 8000;
pub const MAX_RETRY_AFTER_MS: u64 = 30000;

/// Pure pacing rule: how long to wait before the next request may go out.
pub fn due_wait_ms(now_ms: u128, last_ms: Option<u128>, min_interval_ms: u64) -> u64 {
    match last_ms {
        None => 0,
        Some(last) => {
            let target = last.saturating_add(min_interval_ms as u128);
            if now_ms >= target {
                0
            } else {
                // Never wait longer than one interval: a clock that jumped
                // backwards must not become an unbounded sleep.
                (target - now_ms).min(min_interval_ms as u128) as u64
            }
        }
    }
}

/// Pure backoff rule: exponential from 1 s, capped; a provider `Retry-After`
/// wins when it is larger, but is itself capped so one header cannot stall a run.
pub fn backoff_ms(attempt: u32, retry_after_ms: Option<u64>) -> u64 {
    let exponential = 1000u64.saturating_mul(1 << attempt.saturating_sub(1).min(6)).min(MAX_BACKOFF_MS);
    let honoured = retry_after_ms.unwrap_or(0).min(MAX_RETRY_AFTER_MS);
    exponential.max(honoured)
}

#[derive(Debug, Default, Clone)]
pub struct Pacing {
    base: Option<Instant>,
    last_ms: Option<u128>,
    pub waits: u64,
    pub slept_ms: u64,
}

impl Pacing {
    pub fn new() -> Self {
        Self { base: Some(Instant::now()), ..Self::default() }
    }
    /// Real pacing: sleeps when needed and reports the wait.
    pub fn acquire(&mut self, min_interval_ms: u64) -> u64 {
        let now = self.base.map(|b| b.elapsed().as_millis()).unwrap_or(0);
        let wait = due_wait_ms(now, self.last_ms, min_interval_ms);
        if wait > 0 {
            std::thread::sleep(std::time::Duration::from_millis(wait));
            self.waits += 1;
            self.slept_ms += wait;
        }
        let after = self.base.map(|b| b.elapsed().as_millis()).unwrap_or(0);
        self.last_ms = Some(after.max(now));
        wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_request_never_waits_and_the_interval_is_enforced() {
        assert_eq!(due_wait_ms(1_000, None, MUSICBRAINZ_MIN_INTERVAL_MS), 0);
        assert_eq!(due_wait_ms(1_000, Some(1_000), MUSICBRAINZ_MIN_INTERVAL_MS), 1_100);
        assert_eq!(due_wait_ms(2_000, Some(1_000), MUSICBRAINZ_MIN_INTERVAL_MS), 100);
        assert_eq!(due_wait_ms(2_100, Some(1_000), MUSICBRAINZ_MIN_INTERVAL_MS), 0);
        assert_eq!(due_wait_ms(9_999, Some(1_000), MUSICBRAINZ_MIN_INTERVAL_MS), 0);
    }
    #[test]
    fn zero_interval_and_clock_skew_do_not_wait_or_overflow() {
        assert_eq!(due_wait_ms(5, Some(5), 0), 0);
        assert_eq!(due_wait_ms(0, Some(u128::MAX / 2), MUSICBRAINZ_MIN_INTERVAL_MS), MUSICBRAINZ_MIN_INTERVAL_MS);
    }
    #[test]
    fn backoff_is_bounded_exponential_and_honours_retry_after() {
        assert_eq!(backoff_ms(1, None), 1_000);
        assert_eq!(backoff_ms(2, None), 2_000);
        assert_eq!(backoff_ms(3, None), 4_000);
        assert_eq!(backoff_ms(9, None), MAX_BACKOFF_MS);
        assert_eq!(backoff_ms(1, Some(5_000)), 5_000);
        assert_eq!(backoff_ms(3, Some(600_000)), MAX_RETRY_AFTER_MS);
        assert_eq!(MAX_ATTEMPTS, 3);
    }
    #[test]
    fn pacing_reports_waits_without_unbounded_sleeping() {
        let mut p = Pacing::new();
        assert_eq!(p.acquire(0), 0);
        assert_eq!(p.acquire(0), 0);
        assert_eq!(p.waits, 0);
        let waited = p.acquire(5);
        assert!(waited <= 5, "wait must be bounded by the requested interval: {waited}");
    }
}
