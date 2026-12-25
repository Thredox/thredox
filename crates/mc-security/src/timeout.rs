use crate::error::SecurityError;
use std::future::Future;
use std::time::Duration;
use tokio::time::timeout;

/// Executes an asynchronous future with a timeout.
/// If the timeout expires, returns `Err(SecurityError::Timeout)`.
pub async fn with_stage_timeout<F, T>(
    stage: &'static str,
    duration: Duration,
    future: F,
) -> Result<T, SecurityError>
where
    F: Future<Output = Result<T, SecurityError>>,
{
    match timeout(duration, future).await {
        Ok(res) => res,
        Err(_) => Err(SecurityError::Timeout {
            stage,
            elapsed_secs: duration.as_secs(),
        }),
    }
}
