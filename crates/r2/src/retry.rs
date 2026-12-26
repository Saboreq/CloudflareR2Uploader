//! Repeats requests that failed for a temporary reason.

use std::{future::Future, time::Duration};

use tokio_util::sync::CancellationToken;
use uploader_core::logging::Log;

use crate::error::{Error, Result};

const FIRST_DELAY: Duration = Duration::from_millis(500);
const MAX_DELAY: Duration = Duration::from_secs(30);

/// The longest wait after a failed attempt. It doubles each time.
fn longest_delay(attempt: u32) -> Duration {
    let factor = 1 << attempt.saturating_sub(1).min(10);
    (FIRST_DELAY * factor).min(MAX_DELAY)
}

/// A random part of the longest wait, so that parallel parts do not all come back at once.
fn delay(attempt: u32) -> Duration {
    longest_delay(attempt).mul_f64(rand::random_range(0.1..=1.0))
}

/// Runs `request` up to `attempts` times. `on_retry` is told before each wait.
pub async fn retry<T, F>(
    operation: &str,
    attempts: u32,
    log: &Log,
    cancel: &CancellationToken,
    mut on_retry: impl FnMut(),
    mut request: impl FnMut() -> F,
) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    let mut attempt = 1;
    loop {
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(Error::Cancelled),
            result = request() => result,
        };
        let error = match result {
            Err(error) if error.is_transient() && attempt < attempts => error,
            Err(error) => {
                // Asking whether something exists is not a failure.
                if !matches!(error, Error::Cancelled) && !error.is_not_found() {
                    log.warning(
                        operation,
                        &format!("Failed after {attempt} attempt(s): {error}"),
                    );
                }
                return Err(error);
            }
            Ok(value) => return Ok(value),
        };
        let delay = delay(attempt);
        log.warning(
            operation,
            &format!(
                "Attempt {attempt}/{attempts} failed; trying again in {} ms: {error}",
                delay.as_millis()
            ),
        );
        on_retry();
        attempt += 1;
        tokio::select! {
            () = cancel.cancelled() => return Err(Error::Cancelled),
            () = tokio::time::sleep(delay) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_double_up_to_a_limit() {
        let seconds: Vec<f64> = [1, 2, 3, 7, 50]
            .map(|n| longest_delay(n).as_secs_f64())
            .into();
        assert_eq!(seconds, [0.5, 1.0, 2.0, 30.0, 30.0]);
        for _ in 0..100 {
            let delay = delay(3);
            assert!(delay >= Duration::from_millis(200) && delay <= Duration::from_secs(2));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn temporary_failures_are_repeated_and_permanent_ones_are_not() {
        let directory = tempfile::tempdir().unwrap();
        let log = Log::new(directory.path(), 1);
        let cancel = CancellationToken::new();
        let mut retries = 0;
        let mut calls = 0;
        let result = retry(
            "Test",
            4,
            &log,
            &cancel,
            || retries += 1,
            || {
                calls += 1;
                let result = if calls < 3 {
                    Err(Error::Network("lost".to_owned()))
                } else {
                    Ok(calls)
                };
                async { result }
            },
        );
        assert_eq!(result.await.unwrap(), 3);
        assert_eq!(retries, 2);

        let mut calls = 0;
        let result: Result<()> = retry(
            "Test",
            4,
            &log,
            &cancel,
            || {},
            || {
                calls += 1;
                async { Err(Error::invalid("no")) }
            },
        )
        .await;
        assert!(result.is_err());
        assert_eq!(calls, 1);

        cancel.cancel();
        let result: Result<()> = retry("Test", 4, &log, &cancel, || {}, || async { Ok(()) }).await;
        assert!(matches!(result, Err(Error::Cancelled)));
    }
}
