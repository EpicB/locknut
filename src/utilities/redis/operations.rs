//! The cache connection handle.

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use redis::Script;
use redis::aio::{ConnectionManager, ConnectionManagerConfig, PubSubSink, PubSubStream};
use sea_orm::{DbErr, RuntimeErr};
use tokio::sync::OnceCell;
use tokio::time::timeout;

use crate::core::settings::config::RedisSettings;
use crate::core::settings::error::AppError;

/// The one cache connection the process owns, cloned into every request's state.
#[derive(Clone)]
pub struct RedisHandle {
    /// Parsed once in [`RedisHandle::connect`]. `Client` is `Arc`-backed and cheap to clone.
    client: redis::Client,
    /// Carries the per-attempt connect-timeout ceiling. `#[derive(Clone)]` upstream.
    config: ConnectionManagerConfig,
    /// Shared so every `AppState` clone sees the same manager, and so a failed init leaves
    /// the cell empty for the next `ping` to retry. `tokio::sync::OnceCell` is not `Clone`;
    /// the `Arc` makes the handle clonable while keeping one shared cell.
    manager: Arc<OnceCell<ConnectionManager>>,
}

/// The three keys one subject's escalation state lives in, on one escalating dimension.
pub struct BackoffKeys<'a> {
    /// Failures inside the current failure window — `rlf:src:{endpoint}:{ip}` / `rlf:acct:`.
    /// Deleted by the report that reaches the threshold, so the next window starts empty.
    pub failures: &'a str,
    /// The escalation step, an integer ≥ 1 — `rlg:src:{endpoint}:{ip}` / `rlg:acct:`. Never
    /// decremented; it expires wholesale after a quiet period (§15 decision 8).
    pub step: &'a str,
    /// The penalty — `rlp:src:{endpoint}:{ip}` / `rlp:acct:`. Its *existence* is the refusal
    /// and its *TTL* is the delay, which is what makes the store's own expiry the timer and
    /// leaves nothing to schedule, wake up, or unlock by hand (§15 decision 2).
    pub penalty: &'a str,
}

/// The tuned numbers [`RedisHandle::record_failure`]'s script computes a delay from.
#[derive(Debug, Clone, Copy)]
pub struct BackoffPolicy {
    /// How long the failure tally is counted over — `backoff_*_failure_window_secs`.
    pub failure_window: Duration,
    /// Failures within that window that earn the next escalation step —
    /// `backoff_*_failure_threshold`. Reaching it escalates; the tally is deleted, so the
    /// count is per window and not cumulative.
    pub failure_threshold: u32,
    /// How long the escalation step survives without a further qualifying failure —
    /// `backoff_generation_ttl_secs`. Refreshed on every step, so a subject that keeps failing
    /// keeps its step and a subject that stops loses it wholesale (§15 decision 8).
    pub generation_ttl: Duration,
    /// The first delay, and the base of the doubling after it — `backoff_base_secs`.
    pub base: Duration,
    /// The ceiling on the computed delay — `backoff_max_secs`. It is the one number here that
    /// is a trade rather than a threshold: it sets an attacker's sustained guessing rate and
    /// it is the worst case for somebody being targeted from an address a stranger knows
    /// (technical-spec §13, §19).
    pub ceiling: Duration,
}

impl RedisHandle {
    /// Build the handle from configuration, tolerating an unreachable server.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] only for a configuration the client library rejects
    /// outright — a URL it cannot parse — not for an unreachable server. That error names
    /// `APP__REDIS__URL` and withholds both the URL and the library's own message, either
    /// of which may repeat the password (security.md §1).
    pub async fn connect(settings: &RedisSettings) -> Result<Self, AppError> {
        let client = redis::Client::open(settings.url.as_str()).map_err(|_| url_rejected())?;

        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(Duration::from_secs(settings.connect_timeout_secs)))
            // ponytail: retries=0 makes the boot attempt and each readiness `ping` rebuild a
            // single connection attempt that fails fast — the default 6 retries burn ~9s of
            // exponential backoff, since `set_connection_timeout` caps each attempt, not the
            // loop, and that delay lands before `main.rs` binds (so even `/health` is down for
            // it). A refused connection is immediate; `connect_timeout_secs` still bounds a
            // *hanging* connect. Self-heal comes from the periodic readiness ping — an empty
            // cell (or a dropped manager) reconnects on the next ping — not from in-burst
            // retries, so recovery-without-restart still holds (technical-spec §3, §4). Phase
            // 3's real cache reads can raise this if a single request should retry a transient
            // blip internally.
            .set_number_of_retries(0);

        let cell = OnceCell::new();

        match ConnectionManager::new_with_config(client.clone(), config.clone()).await {
            Ok(manager) => {
                let _ = cell.set(manager);
            }
            Err(error) => {
                tracing::warn!(
                    host = host_of(&settings.url),
                    error = %error,
                    "the cache was unreachable at boot; readiness will report it until it recovers"
                );
            }
        }

        Ok(Self {
            client,
            config,
            manager: Arc::new(cell),
        })
    }

    /// `PING` the cache, rebuilding the connection manager if boot left it unbuilt.
    ///
    /// # Errors
    /// Returns the `redis::RedisError` when the server does not answer — deliberately not
    /// [`AppError`]: no cache error is rendered to a client in this slice, so
    /// `AppError::Cache` is not introduced until the first handler that needs it
    /// (technical-spec §4).
    pub async fn ping(&self) -> Result<(), redis::RedisError> {
        let manager = self
            .manager
            .get_or_try_init(|| {
                ConnectionManager::new_with_config(self.client.clone(), self.config.clone())
            })
            .await?;

        redis::cmd("PING")
            .query_async::<()>(&mut manager.clone())
            .await
    }

    /// Increment `key`, starting a fixed window of `window` on the increment that created it,
    /// and return the new count.
    ///
    /// # Errors
    /// Returns the `redis::RedisError` when the cache does not answer — deliberately not
    /// [`AppError`], because what a rate-limit failure means for the client is the *caller's*
    /// policy call, not this module's: D22 makes it a fail-closed 429, and that mapping lives
    /// with the limiter that made the decision.
    pub async fn incr_in_window(
        &self,
        key: &str,
        window: Duration,
    ) -> Result<u64, redis::RedisError> {
        static COUNTER: LazyLock<Script> = LazyLock::new(|| Script::new(INCR_IN_WINDOW));

        let manager = self
            .manager
            .get_or_try_init(|| {
                ConnectionManager::new_with_config(self.client.clone(), self.config.clone())
            })
            .await?;

        let ttl_secs = window.as_secs().max(1);

        let mut invocation = COUNTER.key(key);
        let invocation = invocation.arg(ttl_secs);

        invocation.invoke_async(&mut manager.clone()).await
    }

    /// Read `penalty_key` and — **only when no penalty is live** — increment `counter_key`
    /// inside a fixed `window`, returning the penalty's remaining TTL in seconds and the
    /// attempt count.
    ///
    /// # Errors
    /// Returns the `redis::RedisError` when the cache does not answer — deliberately not
    /// [`AppError`], for the same reason [`RedisHandle::incr_in_window`] does: whether an
    /// unreachable counter store refuses or admits is the *limiter's* policy call (D22 makes
    /// it a fail-closed 429), and that mapping lives with the limiter that made the decision.
    pub async fn incr_in_window_unless_penalised(
        &self,
        penalty_key: &str,
        counter_key: &str,
        window: Duration,
    ) -> Result<(u64, u64), redis::RedisError> {
        static GUARDED_COUNTER: LazyLock<Script> =
            LazyLock::new(|| Script::new(INCR_IN_WINDOW_UNLESS_PENALISED));

        let manager = self.connection().await?;

        let ttl_secs = window.as_secs().max(1);

        let mut invocation = GUARDED_COUNTER.key(penalty_key);
        let invocation = invocation.key(counter_key).arg(ttl_secs);

        invocation.invoke_async(&mut manager.clone()).await
    }

    /// Record one failure for a subject and, if it has just filled its failure window, earn
    /// that subject its next escalation step — returning the delay in seconds that was set.
    ///
    /// # Errors
    /// Returns the `redis::RedisError` when the cache does not answer. Recording deliberately
    /// does **not** fail closed, and there is nothing to close: by the time this is called the
    /// response has already been decided, so the only correct handling is to log and carry on
    /// (§12). During an outage no escalation is earned — and during an outage every admission
    /// check is already refusing, so nothing reaches a service to fail in the first place.
    pub async fn record_failure(
        &self,
        keys: BackoffKeys<'_>,
        policy: BackoffPolicy,
    ) -> Result<u64, redis::RedisError> {
        static FAILURE: LazyLock<Script> = LazyLock::new(|| Script::new(RECORD_FAILURE));

        let manager = self.connection().await?;

        let failure_window_secs = policy.failure_window.as_secs().max(1);
        let generation_ttl_secs = policy.generation_ttl.as_secs().max(1);

        let base_secs = policy.base.as_secs();
        let ceiling_secs = policy.ceiling.as_secs();

        let mut invocation = FAILURE.key(keys.failures);
        let invocation = invocation
            .key(keys.step)
            .key(keys.penalty)
            .arg(failure_window_secs)
            .arg(policy.failure_threshold)
            .arg(generation_ttl_secs)
            .arg(base_secs)
            .arg(ceiling_secs);

        invocation.invoke_async(&mut manager.clone()).await
    }

    /// Wipe a subject's escalation state — its failure tally, its step, and any delay in force.
    ///
    /// # Errors
    /// Returns the `redis::RedisError` when the cache does not answer. As with
    /// [`RedisHandle::record_failure`], the response is already decided by the time this runs,
    /// so the only correct handling is to log and carry on: a failed clear leaves a tally and
    /// a step that expire on their own, and the person it inconveniences has just proved they
    /// hold the credential.
    pub async fn clear_backoff(&self, keys: BackoffKeys<'_>) -> Result<(), redis::RedisError> {
        let manager = self.connection().await?;

        redis::cmd("DEL")
            .arg(keys.failures)
            .arg(keys.step)
            .arg(keys.penalty)
            .query_async::<()>(&mut manager.clone())
            .await
    }

    /// Read `key`, treating an unreachable cache as a miss.
    pub async fn cached_get(&self, key: &str) -> Option<String> {
        match self.read_string(key).await {
            Ok(cached) => cached,
            Err(error) => {
                tracing::warn!(
                    namespace = namespace_of(key),
                    error = %error,
                    "a cached read could not be served; falling back to the source of truth"
                );
                None
            }
        }
    }

    /// Store `value` at `key` for `ttl`, treating a cache that will not take it as a no-op.
    pub async fn cached_put(&self, key: &str, value: &str, ttl: Duration) {
        if let Err(error) = self.write_string(key, value, ttl).await {
            tracing::warn!(
                namespace = namespace_of(key),
                error = %error,
                "a cached write did not land; the next read will miss and rebuild from the \
                 source of truth"
            );
        }
    }

    /// Discard whatever `key` holds, treating a cache that will not do it as a no-op.
    pub async fn cached_forget(&self, key: &str) {
        if let Err(error) = self.delete_key(key).await {
            tracing::warn!(
                namespace = namespace_of(key),
                error = %error,
                "a cached entry could not be discarded; the write it followed is durable and \
                 the stale copy will serve until its TTL expires"
            );
        }
    }

    /// Publish `payload` on `channel`, treating a cache that will not carry it as a no-op.
    pub async fn publish(&self, channel: &str, payload: &str) {
        if let Err(error) = self.publish_payload(channel, payload).await {
            tracing::warn!(
                namespace = namespace_of(channel),
                error = %error,
                "a realtime fanout publish did not land; connections held by other instances \
                 will not receive this push, and there is no replay"
            );
        }
    }

    /// Subscribe to `channel` on a connection of this call's own, and hand back its two halves.
    ///
    /// # Errors
    /// Returns the `redis::RedisError` from the connection attempt or from the `SUBSCRIBE` itself
    /// — deliberately a `Result` where [`publish`](RedisHandle::publish) is not, and the difference
    /// is D37's seam applied honestly: the caller here **has** something to do about a failure. It
    /// is a task that owns nothing but this subscription, so it backs off and tries again (§11.3),
    /// which is a decision only it can take.
    ///
    /// Also returns an error of `ErrorKind::Io` when the whole attempt outruns
    /// `redis.connect_timeout_secs`. `get_async_pubsub` takes no timeout of its own — the ceiling
    /// [`connect`](RedisHandle::connect) sets lives on the `ConnectionManagerConfig` and applies
    /// only to the manager's connections — so without this a subscriber pointed at a black-holed
    /// address would park on the connect for as long as the OS allows, delivering nothing, logging
    /// nothing, and never reaching the backoff that exists for exactly this case.
    pub async fn subscribe(
        &self,
        channel: &str,
    ) -> Result<(PubSubSink, PubSubStream), redis::RedisError> {
        let subscribed = async {
            let mut pubsub = self.client.get_async_pubsub().await?;
            pubsub.subscribe(channel).await?;
            Ok(pubsub.split())
        };

        match self.config.connection_timeout() {
            Some(ceiling) => timeout(ceiling, subscribed)
                .await
                .map_err(|_elapsed| subscribe_timed_out())?,
            None => subscribed.await,
        }
    }

    /// `PUBLISH channel payload`, or the redis error that stopped it.
    async fn publish_payload(&self, channel: &str, payload: &str) -> Result<(), redis::RedisError> {
        let manager = self.connection().await?;

        redis::cmd("PUBLISH")
            .arg(channel)
            .arg(payload)
            .query_async::<()>(&mut manager.clone())
            .await
    }

    /// `GET key` as an optional UTF-8 string, or the redis error that stopped it.
    async fn read_string(&self, key: &str) -> Result<Option<String>, redis::RedisError> {
        let manager = self.connection().await?;

        redis::cmd("GET")
            .arg(key)
            .query_async::<Option<String>>(&mut manager.clone())
            .await
    }

    /// `SET key value EX ttl`, or the redis error that stopped it.
    async fn write_string(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<(), redis::RedisError> {
        let manager = self.connection().await?;

        let ttl_secs = ttl.as_secs().max(1);

        redis::cmd("SET")
            .arg(key)
            .arg(value)
            .arg("EX")
            .arg(ttl_secs)
            .query_async::<()>(&mut manager.clone())
            .await
    }

    /// `DEL key`, or the redis error that stopped it.
    async fn delete_key(&self, key: &str) -> Result<(), redis::RedisError> {
        let manager = self.connection().await?;

        redis::cmd("DEL")
            .arg(key)
            .query_async::<()>(&mut manager.clone())
            .await
    }

    /// The live connection manager, rebuilt if a previous attempt left the cell empty.
    ///
    /// # Errors
    /// Returns the `redis::RedisError` from the connection attempt when the cache cannot be
    /// reached.
    async fn connection(&self) -> Result<&ConnectionManager, redis::RedisError> {
        self.manager
            .get_or_try_init(|| {
                ConnectionManager::new_with_config(self.client.clone(), self.config.clone())
            })
            .await
    }
}

/// `INCR`, then `EXPIRE` on the increment that created the key — the fixed-window counter.
const INCR_IN_WINDOW: &str = r"
local count = redis.call('INCR', KEYS[1])
if count == 1 then
    redis.call('EXPIRE', KEYS[1], ARGV[1])
end
return count
";

/// `TTL` the penalty key; short-circuit if it is live, otherwise the fixed-window counter.
const INCR_IN_WINDOW_UNLESS_PENALISED: &str = r"
local penalty_ttl = redis.call('TTL', KEYS[1])

-- `TTL` answers -2 for a key that does not exist and -1 for one that exists with no expiry.
-- Neither is a live penalty, so both normalise to 0 and the caller gets a count of seconds it
-- can use as an unsigned value, with 'positive' meaning exactly 'refuse'. -1 is unreachable
-- here — this file's own failure script is the only writer of a penalty key and it always sets
-- an expiry — and it is normalised anyway, because reporting a penalty that lost its TTL as a
-- live one would be a refusal that never ends and nothing here can clear one by hand.
if penalty_ttl < 0 then
    penalty_ttl = 0
end

if penalty_ttl > 0 then
    -- The short-circuit, and the whole reason this script differs from INCR_IN_WINDOW: a
    -- penalised subject is refused without spending its next flat window's budget. The count
    -- reported is the counter's unchanged value, read rather than invented, so nothing reads
    -- back a 0 that would look like the first request of a window.
    local counted = tonumber(redis.call('GET', KEYS[2])) or 0
    return {penalty_ttl, counted}
end

local count = redis.call('INCR', KEYS[2])
if count == 1 then
    redis.call('EXPIRE', KEYS[2], ARGV[1])
end
return {0, count}
";

/// Increment the failure tally and, on reaching the threshold, escalate: bump the step and
/// set the penalty to `min(base × 2^(step − 1), ceiling)` seconds.
const RECORD_FAILURE: &str = r"
local failures = redis.call('INCR', KEYS[1])
if failures == 1 then
    redis.call('EXPIRE', KEYS[1], ARGV[1])
end

-- ARGV values arrive as strings, so the threshold needs tonumber before it is compared with
-- the number INCR returned; without it Lua would compare a number against a string and error
-- out, failing every failure report rather than every tenth one.
if failures < tonumber(ARGV[2]) then
    return 0
end

-- The threshold is reached, so this window is spent: delete the tally rather than let it run
-- on, or the next single failure would land on a full counter and escalate again immediately.
redis.call('DEL', KEYS[1])

local step = redis.call('INCR', KEYS[2])
-- Refreshed on every step, never decremented: quiet expires the step wholesale, so a subject
-- that stops failing is back at its first, shortest delay rather than one rung down.
redis.call('EXPIRE', KEYS[2], ARGV[3])

-- Lua 5.1 has no integer type and 2^n is a float, so the exponent is clamped before it is
-- used. The clamp is not decoration, and the failure it prevents was checked against a live
-- server rather than reasoned about: unclamped, a subject deep enough into an escalation
-- (2^100, say — reachable over a sustained multi-day attack, since the step key's TTL is
-- refreshed on every step) produces a float past what Redis can turn into an integer, and the
-- conversion lands on -9223372036854775808. That is *below* the ceiling, so the clamp under
-- this one does not catch it, and 'SET ... EX' then rejects it outright — the whole failure
-- report errors and the subject earns no penalty at all, which is the one direction this
-- mechanism must never fail in. 30 is far past the ceiling for any sane base and cheap to be
-- sure of.
local exponent = step - 1
if exponent > 30 then
    exponent = 30
end

-- math.floor because the product is a float and 'SET ... EX' needs an integer; an argument
-- Redis renders with a decimal point is rejected outright, which would turn every escalation
-- into an error and leave the subject with no penalty at all.
local delay = math.floor(tonumber(ARGV[4]) * (2 ^ exponent))

local ceiling = tonumber(ARGV[5])
if delay > ceiling then
    delay = ceiling
end

-- Floor of one second, exactly as INCR_IN_WINDOW keeps one and for the same reason: a zero
-- expiry is a deleted key, so a zero delay would set a penalty and remove it in the same
-- breath — the mechanism running, reporting a delay, and refusing nobody. validate_auth now
-- rejects a zero base and a ceiling below the base, so no loaded configuration reaches here
-- with one; validation cannot see the values a caller hands this function directly.
if delay < 1 then
    delay = 1
end

-- The value is never read: existence is the refusal and the TTL is the delay. SET overwrites
-- any penalty already in force, which can only ever extend one — the step never decreases, so
-- the delay for step n+1 is never shorter than the delay for step n.
redis.call('SET', KEYS[3], '1', 'EX', delay)
return delay
";

/// The fixed error returned when the client library rejects the configured URL.
fn url_rejected() -> AppError {
    AppError::Database(DbErr::Conn(RuntimeErr::Internal(
        "the redis connection string was rejected by the client library; the library's \
         message is withheld because it may repeat the connection string, which can carry \
         a password (security.md §1). Check APP__REDIS__URL."
            .to_owned(),
    )))
}

/// The error [`RedisHandle::subscribe`] reports when it outruns `redis.connect_timeout_secs`.
fn subscribe_timed_out() -> redis::RedisError {
    redis::RedisError::from((
        redis::ErrorKind::Io,
        "the pub/sub subscribe did not complete within APP__REDIS__CONNECT_TIMEOUT_SECS",
    ))
}

/// The loggable prefix of a cache key: everything up to and including its last `:`.
fn namespace_of(key: &str) -> &str {
    /// What a key whose namespace cannot be vouched for logs as. Deliberately not a fragment
    /// and deliberately not the key.
    const UNLOGGABLE: &str = "[unloggable]";

    let Some(last_separator) = key.rfind(':') else {
        return UNLOGGABLE;
    };

    let Some(namespace) = key.get(..=last_separator) else {
        return UNLOGGABLE;
    };

    if namespace
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b':'))
    {
        namespace
    } else {
        UNLOGGABLE
    }
}

/// The host portion of a `redis://` URL, or `"unknown"` when it cannot be parsed out.
fn host_of(url: &str) -> &str {
    let Some((_scheme, after_scheme)) = url.split_once("://") else {
        return "unknown";
    };

    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme);

    let host_port = match authority.rsplit_once('@') {
        Some((_credentials, host_port)) => host_port,
        None => authority,
    };

    let host = match host_port.strip_prefix('[') {
        Some(inside) => inside.split(']').next().unwrap_or(inside),
        None => host_port.split(':').next().unwrap_or(host_port),
    };

    if host.is_empty() { "unknown" } else { host }
}

#[cfg(test)]
#[path = "../../../tests/utilities/redis/operations.rs"]
mod tests;
