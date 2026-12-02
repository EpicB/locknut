//! `RedisRateLimiter` — the [`IRateLimiter`] impl in front of the six public credential
//! endpoints and, with the opposite posture, the five public reads (D22, D29, D33,
//! D37, technical-spec §13, password-reset technical-spec §12, public-read technical-spec §2,
//! §5, security §9 \[HARD\]).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::core::services::general::rate_limit::{Endpoint, IRateLimiter};
use crate::core::settings::config::Settings;
use crate::core::settings::error::AppError;
use crate::utilities::redis::{BackoffKeys, BackoffPolicy, RedisHandle};

/// The rate limiter: the process's cache handle and the resolved thresholds.
pub struct RedisRateLimiter {
    /// The one cache connection the process owns, cloned in at construction. `Arc`-backed and
    /// cheap to clone; connects lazily, so building this never fails and never blocks boot.
    cache: RedisHandle,
    /// The resolved configuration, read for the six `auth.rate_*` fields and the seven
    /// `auth.backoff_*` ones. No threshold, delay, or ceiling is hard-coded here — the numbers
    /// are operator-tunable non-secret toml (technical-spec §5, password-reset technical-spec
    /// §5, escalating-backoff technical-spec §8), every one of them is validated non-zero at
    /// boot, and every one is unmeasured arithmetic until the first real deployment, which is
    /// exactly why they are configuration rather than constants.
    settings: Arc<Settings>,
}

impl RedisRateLimiter {
    /// Build the limiter over the process cache handle and the resolved settings.
    #[must_use]
    pub fn new(cache: RedisHandle, settings: Arc<Settings>) -> Self {
        Self { cache, settings }
    }

    /// Count one attempt against `key` and decide whether it is admitted.
    async fn check(
        &self,
        key: &str,
        penalty_key: Option<&str>,
        max_attempts: u32,
        window_secs: u64,
        dimension: &'static str,
        loggable: Option<&str>,
    ) -> Result<(), AppError> {
        let window = Duration::from_secs(window_secs);

        let counted = match penalty_key {
            Some(penalty) => {
                self.cache
                    .incr_in_window_unless_penalised(penalty, key, window)
                    .await
            }
            None => self
                .cache
                .incr_in_window(key, window)
                .await
                .map(|count| (0, count)),
        };

        let (penalty_ttl_secs, count) = match counted {
            Ok(counted) => counted,
            Err(error) => {
                tracing::warn!(
                    dimension,
                    key = loggable.unwrap_or("[redacted]"),
                    error = %error,
                    "the rate-limit counter could not be reached; failing closed"
                );
                return Err(AppError::RateLimited);
            }
        };

        if penalty_ttl_secs > 0 {
            tracing::info!(
                dimension,
                key = loggable.unwrap_or("[redacted]"),
                delay_remaining_secs = penalty_ttl_secs,
                "the subject is serving an escalating backoff delay"
            );
            return Err(AppError::RateLimited);
        }

        if count > u64::from(max_attempts) {
            tracing::info!(
                dimension,
                key = loggable.unwrap_or("[redacted]"),
                max_attempts,
                window_secs,
                "rate limit exceeded"
            );
            return Err(AppError::RateLimited);
        }

        Ok(())
    }

    /// Record one failure for a subject, escalating it if this report fills its failure window.
    async fn report_failure(
        &self,
        keys: BackoffKeys<'_>,
        policy: BackoffPolicy,
        dimension: &'static str,
        loggable: Option<&str>,
    ) {
        match self.cache.record_failure(keys, policy).await {
            Ok(0) => {}
            Ok(delay_secs) => {
                tracing::info!(
                    dimension,
                    key = loggable.unwrap_or("[redacted]"),
                    delay_secs,
                    "a subject filled its failure window and earned an escalating backoff delay"
                );
            }
            Err(error) => {
                tracing::warn!(
                    dimension,
                    key = loggable.unwrap_or("[redacted]"),
                    error = %error,
                    "a failure could not be recorded; the subject earned no escalation"
                );
            }
        }
    }

    /// The tuned numbers a failure report escalates by, for a dimension whose failure tally is
    /// `failure_threshold` within `failure_window_secs`.
    fn backoff_policy(&self, failure_threshold: u32, failure_window_secs: u64) -> BackoffPolicy {
        let auth = &self.settings.auth;

        BackoffPolicy {
            failure_window: Duration::from_secs(failure_window_secs),
            failure_threshold,
            generation_ttl: Duration::from_secs(auth.backoff_generation_ttl_secs),
            base: Duration::from_secs(auth.backoff_base_secs),
            ceiling: Duration::from_secs(auth.backoff_max_secs),
        }
    }
}

#[async_trait]
impl IRateLimiter for RedisRateLimiter {
    async fn check_source(&self, endpoint: Endpoint, ip: std::net::IpAddr) -> Result<(), AppError> {
        let auth = &self.settings.auth;
        let key = format!("rl:src:{}:{ip}", endpoint.as_key_segment());
        let penalty_key = format!("rlp:src:{}:{ip}", endpoint.as_key_segment());

        self.check(
            &key,
            Some(&penalty_key),
            auth.rate_per_source_max_attempts,
            auth.rate_per_source_window_secs,
            "source",
            Some(&key),
        )
        .await
    }

    async fn check_account(&self, email: &str) -> Result<(), AppError> {
        let auth = &self.settings.auth;
        let key = format!("rl:acct:{email}");
        let penalty_key = format!("rlp:acct:{email}");

        self.check(
            &key,
            Some(&penalty_key),
            auth.rate_per_account_max_attempts,
            auth.rate_per_account_window_secs,
            "account",
            None,
        )
        .await
    }

    async fn check_recipient(&self, email: &str) -> Result<(), AppError> {
        let auth = &self.settings.auth;
        let key = format!("rl:mail:{email}");

        self.check(
            &key,
            None,
            auth.rate_per_recipient_max_attempts,
            auth.rate_per_recipient_window_secs,
            "recipient",
            None,
        )
        .await
    }

    /// Count one public catalogue read from `ip` and say whether it is admitted.
    async fn admits_public_read(&self, ip: std::net::IpAddr) -> bool {
        let rate_limit = &self.settings.rate_limit;
        let key = format!("rl:pub:{ip}");
        let window = Duration::from_secs(rate_limit.public_read_window_secs);

        let count = match self.cache.incr_in_window(&key, window).await {
            Ok(count) => count,
            Err(error) => {
                tracing::warn!(
                    dimension = "public_read",
                    key = key.as_str(),
                    error = %error,
                    "the rate-limit counter could not be reached; the read was admitted"
                );
                return true;
            }
        };

        if count > u64::from(rate_limit.public_read_max_requests) {
            tracing::info!(
                dimension = "public_read",
                key = key.as_str(),
                max_requests = rate_limit.public_read_max_requests,
                window_secs = rate_limit.public_read_window_secs,
                "rate limit exceeded"
            );
            return false;
        }

        true
    }

    async fn record_source_failure(&self, endpoint: Endpoint, ip: std::net::IpAddr) {
        let auth = &self.settings.auth;
        let subject = format!("{}:{ip}", endpoint.as_key_segment());
        let failures = format!("rlf:src:{subject}");
        let step = format!("rlg:src:{subject}");
        let penalty = format!("rlp:src:{subject}");

        self.report_failure(
            BackoffKeys {
                failures: &failures,
                step: &step,
                penalty: &penalty,
            },
            self.backoff_policy(
                auth.backoff_source_failure_threshold,
                auth.backoff_source_failure_window_secs,
            ),
            "source",
            Some(&penalty),
        )
        .await;
    }

    async fn record_account_failure(&self, email: &str) {
        let auth = &self.settings.auth;
        let failures = format!("rlf:acct:{email}");
        let step = format!("rlg:acct:{email}");
        let penalty = format!("rlp:acct:{email}");

        self.report_failure(
            BackoffKeys {
                failures: &failures,
                step: &step,
                penalty: &penalty,
            },
            self.backoff_policy(
                auth.backoff_account_failure_threshold,
                auth.backoff_account_failure_window_secs,
            ),
            "account",
            None,
        )
        .await;
    }

    async fn clear_account(&self, email: &str) {
        let failures = format!("rlf:acct:{email}");
        let step = format!("rlg:acct:{email}");
        let penalty = format!("rlp:acct:{email}");

        if let Err(error) = self
            .cache
            .clear_backoff(BackoffKeys {
                failures: &failures,
                step: &step,
                penalty: &penalty,
            })
            .await
        {
            tracing::warn!(
                dimension = "account",
                error = %error,
                "an account's escalation could not be cleared after a successful sign-in"
            );
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/services/general/rate_limit.rs"]
mod tests;
