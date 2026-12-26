//! Production retry policy for LLM transport opens.
//!
//! - **Full jitter** exponential backoff (AWS architecture blog style)
//! - Honours **Retry-After** when classification finds it
//! - Structured tracing: attempt / kind / delay / error
//! - Hard cap on total wall time spent retrying
//!
//! Mid-stream failures are **not** retried here — only the operation you wrap
//! (typically `provider.stream` HTTP open or `provider.complete`).

use std::future::Future;
use std::time::{Duration, Instant};

use tokio::time::sleep;
use tracing::{info, warn};

use crate::error_class::{ClassifiedError, ErrorKind, classify};

/// Default extra attempts after the first failure (4 tries total).
pub const DEFAULT_MAX_RETRIES: usize = 3;
/// Base backoff before the first retry.
pub const DEFAULT_BASE_DELAY_MS: u64 = 500;
/// Cap on a single backoff sleep.
pub const DEFAULT_MAX_DELAY_MS: u64 = 20_000;
/// Cap on cumulative time spent sleeping + failing (not counting success work).
pub const DEFAULT_MAX_ELAPSED_MS: u64 = 60_000;

/// Tunable retry policy.
#[derive(Debug, Clone)]
pub struct RetryPolicy {
    /// Failures after the first try (0 = no retry).
    pub max_retries: usize,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    /// Stop retrying after this much wall clock since the first attempt.
    pub max_elapsed: Duration,
    /// Full jitter: sleep uniform random in `[0, computed_backoff]`.
    pub full_jitter: bool,
    /// How long a rate limit (429) may keep being retried, counted from the
    /// first attempt, past `max_retries` and `max_elapsed`. Zero keeps the
    /// ordinary budget. A limit whose wait the provider says is too long
    /// (not retryable) is never waited out.
    pub rate_limit_wait: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: DEFAULT_MAX_RETRIES,
            initial_backoff: Duration::from_millis(DEFAULT_BASE_DELAY_MS),
            max_backoff: Duration::from_millis(DEFAULT_MAX_DELAY_MS),
            max_elapsed: Duration::from_millis(DEFAULT_MAX_ELAPSED_MS),
            full_jitter: true,
            rate_limit_wait: Duration::ZERO,
        }
    }
}

impl RetryPolicy {
    /// Fast policy for unit tests (tiny delays).
    pub fn test_fast() -> Self {
        Self {
            max_retries: 3,
            initial_backoff: Duration::from_millis(5),
            max_backoff: Duration::from_millis(20),
            max_elapsed: Duration::from_secs(2),
            full_jitter: false,
            rate_limit_wait: Duration::ZERO,
        }
    }

    /// Backoff for attempt `n` (1-based failed attempt count before sleep).
    pub fn backoff_for_attempt(&self, failed_attempts: usize) -> Duration {
        let exp = failed_attempts.saturating_sub(1).min(16) as u32;
        let mult = 1u64 << exp;
        let base_ms = self.initial_backoff.as_millis() as u64;
        let raw = base_ms.saturating_mul(mult);
        let capped = raw.min(self.max_backoff.as_millis() as u64);
        Duration::from_millis(capped.max(1))
    }

    /// Full jitter on the exponential backoff, then the Retry-After floor.
    ///
    /// Jitter runs first so a provider's `Retry-After` is a real minimum:
    /// the sleep is in `[retry_after, max(jittered backoff, retry_after)]`,
    /// never below what the provider asked for.
    pub fn sleep_duration(&self, failed_attempts: usize, classified: &ClassifiedError) -> Duration {
        let mut d = self.backoff_for_attempt(failed_attempts);
        if self.full_jitter {
            d = full_jitter(d);
        }
        if let Some(ra) = classified.retry_after {
            d = d.max(ra).min(self.max_backoff.max(ra));
        }
        d
    }
}

/// Full jitter: uniform random duration in `[0, max]`.
fn full_jitter(max: Duration) -> Duration {
    let max_ms = max.as_millis().min(u128::from(u64::MAX)) as u64;
    if max_ms == 0 {
        return Duration::ZERO;
    }
    // `RandomState` is seeded randomly per thread and changes on every
    // `new()`, so each call gets a fresh value. The old seed,
    // `Instant::now().elapsed()`, was about 0 ns: every client and every
    // retry waited the same "random" time, which jitter exists to avoid.
    use std::hash::BuildHasher;
    let r = std::collections::hash_map::RandomState::new().hash_one(max_ms);
    Duration::from_millis(r % max_ms.saturating_add(1))
}

/// Run `f` with [`RetryPolicy::default`].
pub async fn retry_with_backoff<F, Fut, T>(
    f: F,
    max_retries: usize,
    base_delay_ms: u64,
) -> whycodes_core::Result<T>
where
    F: Fn() -> Fut,
    Fut: Future<Output = whycodes_core::Result<T>>,
{
    execute_with_policy(
        &RetryPolicy {
            max_retries,
            initial_backoff: Duration::from_millis(base_delay_ms),
            ..RetryPolicy::default()
        },
        "llm_call",
        f,
    )
    .await
}

/// The wait budget a failed attempt may still retry within, or `None` to
/// give up. Not generic, so coverage counts it once rather than per caller.
fn retry_budget(
    policy: &RetryPolicy,
    classified: &ClassifiedError,
    attempt: usize,
    elapsed: Duration,
) -> Option<Duration> {
    if !classified.retryable {
        return None;
    }
    // A rate limit may be waited out past the retry count.
    if classified.kind == ErrorKind::RateLimited && elapsed < policy.rate_limit_wait {
        return Some(policy.rate_limit_wait);
    }
    // `attempt` is 1-based; retries already used = attempt - 1. The first
    // failure always gets its retry: a gateway timeout (524 after ~125 s)
    // spends the whole budget on one attempt.
    let allow =
        (attempt - 1) < policy.max_retries && (attempt == 1 || elapsed < policy.max_elapsed);
    allow.then_some(policy.max_elapsed)
}

/// Execute an async LLM open/complete with professional retry semantics.
///
/// `op` is a short label for logs (`stream_open`, `complete`, …).
pub async fn execute_with_policy<F, Fut, T>(
    policy: &RetryPolicy,
    op: &str,
    f: F,
) -> whycodes_core::Result<T>
where
    F: Fn() -> Fut,
    Fut: Future<Output = whycodes_core::Result<T>>,
{
    let started = Instant::now();
    let mut attempt: usize = 0;
    // Tries and time spent waiting out a rate limit under `rate_limit_wait`.
    let mut waited = (0, Duration::ZERO);

    loop {
        attempt += 1;
        let attempt_t0 = Instant::now();
        match f().await {
            Ok(value) => {
                if attempt > 1 {
                    log_retry_success(op, attempt, started.elapsed().as_millis());
                }
                return Ok(value);
            }
            Err(e) => {
                let classified = classify(&e);
                let attempt_ms = attempt_t0.elapsed().as_millis() as u64;
                // Another error after a rate limit has its own budget left: a
                // 502 is not final because the 429s before it took a minute.
                let limited = classified.kind == ErrorKind::RateLimited;
                let (used, spent) = if limited {
                    (attempt, started.elapsed())
                } else {
                    (
                        attempt - waited.0,
                        started.elapsed().saturating_sub(waited.1),
                    )
                };
                let Some(budget) = retry_budget(policy, &classified, used, spent) else {
                    log_retry_give_up(
                        op,
                        attempt,
                        classified.kind.as_str(),
                        classified.retryable,
                        classified.status,
                        attempt_ms,
                        started.elapsed().as_millis(),
                    );
                    return Err(e);
                };

                let delay = policy.sleep_duration(used, &classified);
                // Zero only on that first retry past the budget: it goes at once.
                let remaining = budget.saturating_sub(spent);
                let delay = delay.min(remaining);

                log_retry_again(RetryAgainFields {
                    op,
                    attempt,
                    next_attempt: attempt + 1,
                    budget_ms: budget.as_millis(),
                    elapsed_ms: started.elapsed().as_millis(),
                    kind: classified.kind.as_str(),
                    status: classified.status,
                    delay_ms: delay.as_millis(),
                    attempt_ms,
                });
                sleep(delay).await;
                if limited && !policy.rate_limit_wait.is_zero() {
                    waited.0 += 1;
                    waited.1 += attempt_t0.elapsed();
                }
            }
        }
    }
}

fn log_retry_success(op: &str, attempt: usize, elapsed_ms: u128) {
    info!(op, attempt, elapsed_ms, "llm retry succeeded");
}

fn log_retry_give_up(
    op: &str,
    attempt: usize,
    kind: &str,
    retryable: bool,
    status: Option<u16>,
    attempt_ms: u64,
    elapsed_ms: u128,
) {
    warn!(
        op,
        attempt, kind, retryable, status, attempt_ms, elapsed_ms, "llm retry giving up"
    );
}

fn log_retry_again(fields: RetryAgainFields<'_>) {
    warn!(
        op = fields.op,
        attempt = fields.attempt,
        next_attempt = fields.next_attempt,
        budget_ms = fields.budget_ms,
        elapsed_ms = fields.elapsed_ms,
        kind = fields.kind,
        status = fields.status,
        delay_ms = fields.delay_ms,
        attempt_ms = fields.attempt_ms,
        "llm retrying"
    );
}

struct RetryAgainFields<'a> {
    op: &'a str,
    attempt: usize,
    next_attempt: usize,
    /// Wall-clock budget this retry is being allowed against: the ordinary
    /// `max_elapsed`, or `rate_limit_wait` when a 429 is being waited out.
    /// Logging the retry *count* cap here read as a violated limit once a
    /// rate-limit wait pushed `attempt` past it.
    budget_ms: u128,
    elapsed_ms: u128,
    kind: &'a str,
    status: Option<u16>,
    delay_ms: u128,
    attempt_ms: u64,
}

#[cfg(test)]
pub(crate) fn log_retry_helpers_for_tests() {
    log_retry_success("ok", 2, 1);
    log_retry_give_up("warn", 1, "http", false, Some(400), 1, 1);
    log_retry_again(RetryAgainFields {
        op: "warn",
        attempt: 1,
        next_attempt: 2,
        budget_ms: 60_000,
        elapsed_ms: 5,
        kind: "http",
        status: Some(503),
        delay_ms: 5,
        attempt_ms: 1,
    });
}

/// Whether an error should be retried (delegates to classification).
pub fn is_retryable(err: &whycodes_core::Error) -> bool {
    classify(err).retryable
}

/// Public message helper for tests and call sites.
pub fn is_retryable_message(msg: &str) -> bool {
    crate::error_class::classify_message(msg).retryable
}

#[cfg(test)]
#[path = "retry_tests.rs"]
mod tests;
