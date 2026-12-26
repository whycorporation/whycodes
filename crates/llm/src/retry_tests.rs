use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn retryable_omniroute_bracket_500_json() {
    let body = r#"{"error":{"message":"[500]: An internal server error occurred","type":"server_error","code":"internal_server_error"}}"#;
    assert!(is_retryable_message(body));
}

#[test]
fn non_retryable_401() {
    assert!(!is_retryable_message(
        "Provider API error (401): Unauthorized"
    ));
}

#[test]
fn backoff_grows_and_caps() {
    let p = RetryPolicy {
        initial_backoff: Duration::from_millis(100),
        max_backoff: Duration::from_millis(1000),
        full_jitter: false,
        rate_limit_wait: Duration::ZERO,
        ..RetryPolicy::default()
    };
    assert_eq!(p.backoff_for_attempt(1), Duration::from_millis(100));
    assert_eq!(p.backoff_for_attempt(2), Duration::from_millis(200));
    assert_eq!(p.backoff_for_attempt(3), Duration::from_millis(400));
    assert_eq!(p.backoff_for_attempt(10), Duration::from_millis(1000));
}

fn init_tracing() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
}

#[tokio::test]
async fn retries_then_succeeds() {
    init_tracing();
    let n = Arc::new(AtomicUsize::new(0));
    let c = n.clone();
    let policy = RetryPolicy::test_fast();
    let out = execute_with_policy(&policy, "test", || {
        let c = c.clone();
        async move {
            let i = c.fetch_add(1, Ordering::SeqCst);
            if i < 2 {
                Err(whycodes_core::Error::llm("API error (503): unavailable"))
            } else {
                Ok(42)
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(out, 42);
    assert_eq!(n.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn does_not_retry_client_errors() {
    init_tracing();
    let n = Arc::new(AtomicUsize::new(0));
    let c = n.clone();
    let policy = RetryPolicy::test_fast();
    let err = execute_with_policy(&policy, "test", || {
        let c = c.clone();
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            Err::<(), _>(whycodes_core::Error::llm("API error (400): bad request"))
        }
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("400"));
    assert_eq!(n.load(Ordering::SeqCst), 1);
}

#[test]
fn jitter_and_retry_after_floor() {
    assert_eq!(full_jitter(Duration::ZERO), Duration::ZERO);
    let j = full_jitter(Duration::from_millis(20));
    assert!(j <= Duration::from_millis(20));
    // Successive calls spread out instead of repeating one value.
    let spread: std::collections::HashSet<Duration> = (0..32)
        .map(|_| full_jitter(Duration::from_secs(1000)))
        .collect();
    assert!(spread.len() > 16, "{spread:?}");
    let huge = full_jitter(Duration::from_secs(u64::MAX / 2));
    assert!(huge <= Duration::from_secs(u64::MAX / 2));
    let p = RetryPolicy {
        full_jitter: false,
        rate_limit_wait: Duration::ZERO,
        initial_backoff: Duration::from_millis(10),
        max_backoff: Duration::from_millis(50),
        ..RetryPolicy::default()
    };
    let classified = crate::error_class::classify_message("(429) retry-after: 2");
    let d = p.sleep_duration(1, &classified);
    assert!(d >= Duration::from_secs(2), "{d:?}");
    // With jitter on, the floor still holds: jitter applies to the backoff,
    // not to the provider's wait.
    let jittered = RetryPolicy {
        full_jitter: true,
        rate_limit_wait: Duration::ZERO,
        ..p.clone()
    };
    for attempt in 1..=5 {
        let d = jittered.sleep_duration(attempt, &classified);
        assert!(d >= Duration::from_secs(2), "attempt {attempt}: {d:?}");
        assert!(
            d <= Duration::from_secs(2),
            "backoff below the floor never raises it: {d:?}"
        );
    }
    // Without Retry-After, jitter stays within the backoff.
    let plain = crate::error_class::classify_message("(503) unavailable");
    assert!(jittered.sleep_duration(3, &plain) <= Duration::from_millis(50));
    assert!(is_retryable(&whycodes_core::Error::llm(
        "API error (503): unavailable"
    )));
    assert!(!is_retryable(&whycodes_core::Error::llm(
        "API error (400): bad"
    )));
}

#[tokio::test]
async fn retry_with_backoff_wrapper_and_elapsed_cap() {
    init_tracing();
    let n = Arc::new(AtomicUsize::new(0));
    let c = n.clone();
    let out = retry_with_backoff(
        || {
            let c = c.clone();
            async move {
                let i = c.fetch_add(1, Ordering::SeqCst);
                if i == 0 {
                    Err(whycodes_core::Error::llm("API error (503): unavailable"))
                } else {
                    Ok(7)
                }
            }
        },
        2,
        1,
    )
    .await
    .unwrap();
    assert_eq!(out, 7);

    let policy = RetryPolicy {
        max_retries: 3,
        initial_backoff: Duration::from_millis(5),
        max_backoff: Duration::from_millis(5),
        max_elapsed: Duration::from_millis(1),
        full_jitter: false,
        rate_limit_wait: Duration::ZERO,
    };
    let err = execute_with_policy(&policy, "elapsed", || async {
        tokio::time::sleep(Duration::from_millis(2)).await;
        Err::<(), _>(whycodes_core::Error::llm("API error (503): unavailable"))
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("503"));
    log_retry_helpers_for_tests();
}

#[tokio::test]
async fn a_slow_first_failure_still_gets_one_retry() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let policy = RetryPolicy {
        max_retries: 3,
        initial_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(1),
        max_elapsed: Duration::from_millis(1),
        full_jitter: false,
        rate_limit_wait: Duration::ZERO,
    };
    let tries = AtomicUsize::new(0);
    let err = execute_with_policy(&policy, "slow-524", || async {
        tries.fetch_add(1, Ordering::SeqCst);
        // Like a gateway timeout: the attempt alone outlasts the budget.
        tokio::time::sleep(Duration::from_millis(5)).await;
        Err::<(), _>(whycodes_core::Error::llm("API error (524): timeout"))
    })
    .await
    .unwrap_err();
    assert!(err.to_string().contains("524"));
    assert_eq!(
        tries.load(Ordering::SeqCst),
        2,
        "one retry, then the budget holds"
    );
}

fn rate_limit_policy(wait: Duration) -> RetryPolicy {
    RetryPolicy {
        max_retries: 1,
        initial_backoff: Duration::from_millis(1),
        max_backoff: Duration::from_millis(1),
        max_elapsed: Duration::from_millis(1),
        full_jitter: false,
        rate_limit_wait: wait,
    }
}

#[tokio::test]
async fn a_rate_limit_is_waited_out_past_the_retry_count() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let tries = AtomicUsize::new(0);
    let out = execute_with_policy(
        &rate_limit_policy(Duration::from_secs(30)),
        "busy",
        || async {
            if tries.fetch_add(1, Ordering::SeqCst) < 5 {
                Err(whycodes_core::Error::llm(
                    "API error (429): too many requests; retry-after: 0",
                ))
            } else {
                Ok(9)
            }
        },
    )
    .await
    .unwrap();
    assert_eq!(out, 9);
    assert_eq!(
        tries.load(Ordering::SeqCst),
        6,
        "five 429s, then the answer"
    );
}

#[tokio::test]
async fn the_rate_limit_window_covers_only_rate_limits() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let tries = AtomicUsize::new(0);
    let err = execute_with_policy(
        &rate_limit_policy(Duration::from_secs(30)),
        "down",
        || async {
            tries.fetch_add(1, Ordering::SeqCst);
            Err::<(), _>(whycodes_core::Error::llm("API error (503): unavailable"))
        },
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("503"));
    assert_eq!(tries.load(Ordering::SeqCst), 2, "the usual budget");
}

/// A 502 after a long rate limit has its own tries and time left: the wait
/// for the 429s is not charged to it.
#[tokio::test]
async fn waiting_out_a_rate_limit_leaves_the_usual_budget_for_other_errors() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    // Answers in order; the last one repeats.
    let run = |errors: &'static [u16]| async move {
        let tries = AtomicUsize::new(0);
        let result = execute_with_policy(
            &rate_limit_policy(Duration::from_secs(30)),
            "busy",
            || async {
                let n = tries.fetch_add(1, Ordering::SeqCst);
                match errors.get(n) {
                    Some(429) => {
                        // Longer than `max_elapsed`, so the wait would use it up.
                        tokio::time::sleep(Duration::from_millis(3)).await;
                        Err(whycodes_core::Error::llm(
                            "API error (429): too many requests; retry-after: 0",
                        ))
                    }
                    Some(_) => Err(whycodes_core::Error::llm("API error (502): bad gateway")),
                    None => Ok(()),
                }
            },
        )
        .await;
        (result.is_ok(), tries.load(Ordering::SeqCst))
    };
    assert_eq!(run(&[429, 429, 429, 502]).await, (true, 5));
    // The usual budget still ends: one retry, then the second 502 is final.
    assert_eq!(run(&[429, 429, 502, 502]).await, (false, 4));
}

#[tokio::test]
async fn a_rate_limit_stops_when_the_window_ends() {
    let err = execute_with_policy(
        &rate_limit_policy(Duration::from_millis(30)),
        "busy",
        || async {
            tokio::time::sleep(Duration::from_millis(2)).await;
            Err::<(), _>(whycodes_core::Error::llm(
                "API error (429): too many requests; retry-after: 0",
            ))
        },
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("429"));
}
