//! Layered configuration, resolved once at startup.

use std::fmt;
use std::net::IpAddr;

use serde::Deserialize;

use crate::core::PhoneNumber;

/// Everything the process needs to run, resolved before the listener binds.
#[derive(Debug, Clone, Deserialize)]
pub struct Settings {
    pub env: Environment,
    pub server: ServerSettings,
    pub database: DatabaseSettings,
    pub observability: ObservabilitySettings,
    pub cors: CorsSettings,
    pub redis: RedisSettings,
    pub smtp: SmtpSettings,
    pub sms: SmsSettings,
    pub upload: UploadSettings,
    pub auth: AuthSettings,
    pub realtime: RealtimeSettings,
    pub worker: WorkerSettings,
    pub rate_limit: RateLimitSettings,
    pub docs: DocsSettings,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerSettings {
    pub host: IpAddr,
    pub port: u16,
    /// Seconds before an in-flight request is abandoned.
    pub request_timeout_secs: u64,
    /// Largest accepted request body, in bytes.
    pub max_body_bytes: usize,
    /// Reverse proxies trusted to name the client, as exact addresses. Empty trusts
    /// nobody: the client address is the peer and `X-Forwarded-For` is never read.
    pub trusted_proxies: Vec<IpAddr>,
}

/// Postgres connection details and pool sizing.
#[derive(Clone, Deserialize)]
pub struct DatabaseSettings {
    /// Connection string: `postgres://user:password@host:port/database`.
    #[serde(default)]
    pub url: String,

    /// Upper bound on connections this instance holds. Postgres 18 allows 100 in
    /// total, so this is one instance's share of a shared budget, not a target.
    pub max_connections: u32,

    /// Connections opened at boot and kept open. Opening them eagerly is what turns
    /// an unreachable database into a startup failure rather than a slow first
    /// request.
    pub min_connections: u32,

    /// Seconds to wait for a new connection to be established before giving up.
    pub connect_timeout_secs: u64,

    /// Seconds a caller waits for a free connection from the pool. Validated to be
    /// below `server.request_timeout_secs`: waiting past the point the client was
    /// abandoned only occupies a worker on nobody's behalf.
    pub acquire_timeout_secs: u64,

    /// Seconds Postgres lets one statement run on the server's pool before cancelling
    /// it (D106). Validated to be at least 1 and below `server.request_timeout_secs`.
    pub statement_timeout_secs: u64,

    /// Seconds an idle connection survives before it is closed back down towards
    /// `min_connections`.
    pub idle_timeout_secs: u64,

    /// Seconds any connection may live, idle or not. Recycling bounds the damage
    /// from a connection whose server-side state has drifted, and lets a database
    /// failover take effect without restarting the process.
    pub max_lifetime_secs: u64,

    /// Log every statement the ORM issues. On in development, off in production,
    /// where statements carry parameter values and the volume is real (security.md §2).
    pub statement_logging: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ObservabilitySettings {
    /// `RUST_LOG`-style directive, used when `RUST_LOG` itself is unset.
    pub log_level: String,
    pub log_format: LogFormat,
    /// The OTLP collector's base address: scheme, host and port, like
    /// `http://otel-collector:4318`. `src/utilities/logging/telemetry.rs` appends the traces path, so the
    /// value carries none. Empty is off, and empty is the committed value in every
    /// environment; a deployment that runs a collector sets
    /// `APP__OBSERVABILITY__OTLP_ENDPOINT`.
    pub otlp_endpoint: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CorsSettings {
    /// Exact origins the SPA is served from. The API and the SPA deploy separately
    /// (D10), so this is load-bearing rather than decorative.
    pub allowed_origins: Vec<String>,
}

/// Redis connection details for the cache and, later, pub/sub.
#[derive(Clone, Deserialize)]
pub struct RedisSettings {
    /// Connection string: `redis://host:port`, or `rediss://host:port` for TLS.
    #[serde(default)]
    pub url: String,

    /// Ceiling, in seconds, on the initial connection attempt made at boot. The cache
    /// is non-fatal at boot, so this bounds one attempt rather than startup itself.
    pub connect_timeout_secs: u64,
}

/// Outbound SMTP details for the mail transport.
#[derive(Clone, Deserialize)]
pub struct SmtpSettings {
    /// SMTP relay hostname. Not a secret; overridable per environment as
    /// `APP__SMTP__HOST`.
    pub host: String,

    /// SMTP relay port. `1025` in development (a local catch-all relay), `587`
    /// (submission) in production.
    pub port: u16,

    /// SMTP auth username. Not a secret by itself; empty when the relay needs no auth
    /// (the development default).
    pub username: String,

    /// SMTP auth password. Environment only, as `APP__SMTP__PASSWORD` — a secret, so no
    /// committed toml holds a default (security.md §1). `serde(default)` lets an unset
    /// value arrive as an empty string, which a relay needing no auth accepts.
    #[serde(default)]
    pub password: String,

    /// Envelope-from address on outbound mail. The `MailSettings.Mail` analogue.
    pub from_address: String,

    /// Display name paired with `from_address`. The `MailSettings.DisplayName` analogue.
    pub from_name: String,

    /// Transport security for the connection to the relay.
    pub tls: SmtpTls,
}

/// How the connection to the SMTP relay is secured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SmtpTls {
    /// No transport security. Development only, against a local catch-all relay.
    None,
    /// Opportunistic upgrade from plaintext via STARTTLS (submission, port 587).
    StartTls,
    /// TLS from the first byte (implicit TLS, typically port 465).
    Tls,
}

/// Outbound SMS details for the provider client (outbound-notifications technical-spec
/// §12).
#[derive(Clone, Deserialize)]
pub struct SmsSettings {
    /// Scheme, host and port the provider's API is reached at, with no trailing slash —
    /// the client appends the request path to it.
    pub base_url: String,

    /// The provider's account identifier: the request path carries it, and it is the
    /// user half of the HTTP Basic credential (§10).
    pub account_sid: String,

    /// The provider's auth token: the password half of the HTTP Basic credential.
    #[serde(default)]
    pub auth_token: String,

    /// The sender number outbound messages come `From`, in E.164 form: a leading `+`,
    /// then 1–15 digits, the first of them non-zero.
    #[serde(deserialize_with = "de_phone_string")]
    pub from_number: String,

    /// Total deadline in seconds on one outbound request, set on the HTTP client the
    /// process holds.
    pub timeout_secs: u64,
}

/// Whether uploads are accepted, the filesystem location they are written under, and the size
/// cap on one.
#[derive(Debug, Clone, Deserialize)]
pub struct UploadSettings {
    /// Whether `POST /api/uploads` accepts files rather than answers 404 (D104). `true` in the
    /// committed default (and so in staging), `false` in the committed production file.
    pub enabled: bool,

    /// Directory uploads are stored in. Relative to the working directory in
    /// development (`./uploads`), an absolute mounted path in the container
    /// (`/app/uploads`). Created and verified writable at boot (storage.rs), so a
    /// missing mount surfaces as a startup failure rather than a Phase 3 500.
    pub directory: String,

    /// Largest accepted upload, in bytes. Not a secret; provisional, because the product
    /// domain is unnamed (D8) and nobody can yet say what is being uploaded.
    pub max_bytes: usize,
}

/// Identity settings: the JWT signing secret, its claims, token lifetimes, the
/// Argon2id cost parameters, and the rate-limit thresholds (technical-spec §5, §13).
#[derive(Clone, Deserialize)]
pub struct AuthSettings {
    /// HS256 signing key. Environment only, as `APP__AUTH__JWT_SECRET` — a secret, so
    /// no committed toml holds a default (security.md §1). `serde(default)` is here so
    /// that an unset value arrives as an empty string and fails `validate_auth` with a
    /// message that explains itself, instead of as serde's "missing field `jwt_secret`".
    #[serde(default)]
    pub jwt_secret: String,

    /// The `iss` claim, set on every token and verified on the way back in
    /// (security.md §4). Not a secret; e.g. `"rust-backend"`.
    pub jwt_issuer: String,

    /// The `aud` claim, set on every token and verified on the way back in. Not a
    /// secret; e.g. `"rust-backend-spa"`.
    pub jwt_audience: String,

    /// Access-token lifetime in seconds — short, so a leaked access token expires soon
    /// (security.md §4). Validated to be below `refresh_ttl_secs`.
    pub access_ttl_secs: u64,

    /// Refresh-token lifetime in seconds — long, but revocable because the token is
    /// stored hashed (technical-spec §8).
    pub refresh_ttl_secs: u64,

    /// Argon2id memory cost in kibibytes. Not a secret; benchmarked against the deploy
    /// target (D12, security.md §12). Validated non-zero.
    pub argon2_memory_kib: u32,

    /// Argon2id time cost (number of passes). Not a secret. Validated non-zero.
    pub argon2_iterations: u32,

    /// Argon2id degree of parallelism (lanes). Not a secret. Validated non-zero.
    pub argon2_parallelism: u32,

    /// Sign-in attempts allowed per account within `rate_per_account_window_secs`
    /// before 429 `RATE_LIMITED` (technical-spec §13, security.md §9). The per-account
    /// dimension catches a distributed attack on one account that a per-source limit
    /// alone would miss. Not a secret.
    pub rate_per_account_max_attempts: u32,

    /// Length in seconds of the per-account rate-limit window. Not a secret.
    pub rate_per_account_window_secs: u64,

    /// Attempts allowed per source (IP) within `rate_per_source_window_secs` before 429
    /// `RATE_LIMITED` (technical-spec §13, security.md §9). The per-source dimension
    /// catches one source spraying many accounts that a per-account limit alone would
    /// miss. Not a secret.
    pub rate_per_source_max_attempts: u32,

    /// Length in seconds of the per-source rate-limit window. Not a secret.
    pub rate_per_source_window_secs: u64,

    /// Lifetime in seconds of an emailed password-reset code (technical-spec §5). Not a
    /// secret. Validated non-zero: a code that expires immediately can never be used.
    pub otp_ttl_secs: u32,

    /// Failed presentations one password-reset code tolerates before it is consumed
    /// (technical-spec §4, §12). Charged across **every** live code for the account, so
    /// holding several outstanding codes does not multiply the budget. Not a secret.
    /// Validated non-zero: a zero budget makes every code dead on arrival.
    pub otp_max_attempts: u32,

    /// Reset emails a single recipient may be sent within `rate_per_recipient_window_secs`
    /// before 429 `RATE_LIMITED` (technical-spec §12, security.md §9). A dimension of its
    /// own rather than a share of `rate_per_account_*`: that one protects an account from
    /// being guessed at, this one protects a person's inbox and our sending reputation from
    /// being used as a weapon, and the two budgets differ by an order of magnitude. Not a
    /// secret. Validated non-zero: zero refuses every reset request.
    pub rate_per_recipient_max_attempts: u32,

    /// Length in seconds of the per-recipient rate-limit window. Not a secret. Validated
    /// non-zero: a zero window is not a window.
    pub rate_per_recipient_window_secs: u64,

    /// Floor, in milliseconds, on how long a password-reset request or a reset attempt takes
    /// to answer — applied after the rate-limit checks, whatever the outcome (technical-spec
    /// §9). It is what makes a registered and an unregistered address indistinguishable in
    /// *time* as well as in body: the send is detached from the response, and this floor
    /// equalises the residue the detachment leaves, which is one database round trip on the
    /// unknown branch against two on the known one. Not a secret. Validated non-zero: a zero
    /// floor is no floor, which reopens the timing oracle.
    pub password_reset_min_duration_ms: u32,

    /// Failures — not attempts — one source (IP) may produce within
    /// `backoff_source_failure_window_secs` before that source earns an escalating delay
    /// (escalating-backoff technical-spec §8, security.md §9). Deliberately a second tally
    /// beside `rate_per_source_max_attempts` rather than a smaller value for it: the flat
    /// counter measures *requests*, which is all that is known before an attempt has been
    /// decided, and this one measures *wrong answers*, which is the only thing that
    /// distinguishes an attacker pacing under the flat threshold from a person who mistyped.
    /// Not a secret. Validated non-zero: zero penalises the very first failure, so one
    /// mistyped password would delay every person behind a shared address.
    pub backoff_source_failure_threshold: u32,

    /// Length in seconds of the window the source failure tally above is counted in. Not a
    /// secret. Validated non-zero: a zero window is not a window — the tally would expire
    /// before its second increment, so the threshold could never be reached and the source
    /// dimension would never escalate at all.
    pub backoff_source_failure_window_secs: u64,

    /// Failed sign-ins one account may collect within `backoff_account_failure_window_secs`
    /// before that account earns an escalating delay (technical-spec §8, §19). Lower than the
    /// source threshold because the subject is one person's credential rather than a whole
    /// shared address, and because this is the dimension that closes D29's distributed pacer:
    /// an attacker spread across a botnet is untouched by any amount of source escalation and
    /// fills this tally exactly as fast as a single-homed one. Not a secret. Validated
    /// non-zero: zero locks an account on its owner's first typo.
    pub backoff_account_failure_threshold: u32,

    /// Length in seconds of the window the account failure tally above is counted in. Not a
    /// secret. Validated non-zero, for the same reason as the source window: a zero window is
    /// not a window, and the tally would expire before its second increment.
    pub backoff_account_failure_window_secs: u64,

    /// The first delay in seconds, and the base of the doubling that follows it: a subject at
    /// escalation step *n* is refused for `min(backoff_base_secs × 2^(n − 1),
    /// backoff_max_secs)` (technical-spec §5). **Shared by both escalating dimensions**,
    /// source and account, rather than split four ways — splitting it is a change to buy
    /// deliberately rather than pre-emptively (§8, and OQ 1 resolved on 2026-07-27 in favour
    /// of one shared curve). Not a secret. Validated non-zero: a zero first delay is no
    /// delay, so a subject that filled a whole failure window would be admitted again
    /// immediately and security.md §9's third bullet would stay exactly as unmet as it was
    /// before the mechanism existed.
    pub backoff_base_secs: u64,

    /// Ceiling in seconds on the delay above, however many steps a subject has earned.
    /// **Shared by both escalating dimensions**, as `backoff_base_secs` is. It is the one
    /// number here that is a trade rather than a threshold: it sets an attacker's sustained
    /// guessing rate *and* it is the worst case for somebody being targeted from an address a
    /// stranger knows, because nothing here is ever unlocked by hand — it expires
    /// (technical-spec §13, §19). Not a secret. Validated non-zero, and validated to be at or
    /// above `backoff_base_secs`: a zero ceiling clamps every computed delay to nothing,
    /// which disables the mechanism silently while leaving the rest of its configuration in
    /// place to suggest otherwise.
    pub backoff_max_secs: u64,

    /// Seconds of quiet — no further qualifying failure for that subject — after which the
    /// escalation step is forgotten wholesale, so the next delay earned is the first, shortest
    /// one again rather than the next one up (technical-spec §5). The step is never
    /// decremented; a gradual step-down would need either a stored timestamp recomputed on
    /// every read or a scheduler. **That second clause has stopped being true**: the
    /// `[worker]` section below configures a sweep that runs on its own interval, landing
    /// with the background-task-runner slice (its technical-spec §9 names this sentence). It
    /// removes one leg of the rejection rather than the rejection — the others stand, a Redis
    /// key that expires wholesale is still one `EXPIRE` argument against a job that would
    /// have to walk every live subject, and nothing here proposes a step-down. Not a secret.
    /// Validated non-zero: a zero TTL expires the step the instant it is written, so every
    /// subject sits at step one forever and no delay ever grows past `backoff_base_secs`.
    pub backoff_generation_ttl_secs: u64,
}

/// Realtime WebSocket push: the liveness probe's period, the per-account connection
/// cap, and the grace a shutdown gives open sockets (realtime technical-spec §15).
#[derive(Debug, Clone, Deserialize)]
pub struct RealtimeSettings {
    /// Seconds between server-sent liveness probes on an open connection. Validated
    /// non-zero.
    pub heartbeat_interval_secs: u64,

    /// Live connections one account may hold at once, across every tab and device.
    /// The connection over the cap is refused with `AppError::RateLimited` rather than
    /// closing an older one. Validated non-zero: a zero cap refuses *every* upgrade, so
    /// push would be configured, running, and unreachable — a typo, not a way to switch
    /// the feature off.
    pub max_connections_per_user: u32,

    /// Seconds a graceful shutdown gives open sockets to be told they are closing before
    /// the drain stops waiting for them. Validated non-zero: a zero grace is not a grace
    /// — no close frame could be written at all, so every client would read the shutdown
    /// as a crash and reconnect as though one had happened.
    pub shutdown_grace_secs: u64,
}

/// The background worker: the outbox's delivery loop, and the scheduled sweep beside it
/// (background-task-runner technical-spec §12).
#[derive(Debug, Clone, Deserialize)]
pub struct WorkerSettings {
    /// Seconds between passes over the queue. Validated non-zero.
    pub poll_interval_secs: u64,

    /// Total deadline, in seconds, on one handoff to the mail relay. Validated non-zero.
    pub send_timeout_secs: u64,

    /// Seconds a claim holds a message: claiming pushes the row's next attempt to `now +
    /// lease` and marks it taken in no other way. Validated **strictly greater than
    /// `send_timeout_secs`**.
    pub lease_secs: u64,

    /// Times one message may be **picked up** for delivery before it is buried as
    /// undeliverable — a ceiling on sends, not a count of them. Validated non-zero: zero
    /// buries every notice unsent, which is this component's own failure mode switched on by
    /// a typo.
    pub max_attempts: u32,

    /// The first delay after a failed send, in seconds, and the base of the doubling that
    /// follows it: a message that has made `n` attempts waits `min(base × 2^(n − 1),
    /// retry_max_secs)`. No jitter — messages that fail together retry together, and at this
    /// volume that herd is a handful of rows.
    pub retry_base_secs: u64,

    /// Ceiling in seconds on the delay above, however many attempts a message has made.
    /// Validated to be at or above `retry_base_secs`: a ceiling below the base clamps the
    /// very *first* delay, so a setting that reads like a cap is really a shorter base, and
    /// what it silently shortens is the outage this component exists to ride out.
    pub retry_max_secs: u64,

    /// Whether the scheduled sweep **deletes**. The one field here with a legitimate
    /// `false`, and so the one field here with no validation: both of its values mean
    /// something.
    pub sweep_enabled: bool,

    /// Seconds between sweep passes. Validated non-zero, for exactly the reason
    /// `poll_interval_secs` is: it is the period of the worker's second
    /// `tokio::time::interval`, and a zero period panics.
    pub sweep_interval_secs: u64,

    /// Days a **settled** row is kept before the sweep deletes it: a delivered outbox
    /// message, an expired refresh token, an expired reset code. One number for all three
    /// (§18.4) — a retention policy naming different windows per kind of record is what
    /// turns it into three settings. Validated non-zero: a zero window makes a row eligible
    /// the instant it is written, deleting the evidence as it is recorded.
    pub retention_days: u32,

    /// Seconds a graceful shutdown gives the worker to finish the pass it is in before the
    /// process stops waiting for it. Validated non-zero: a zero grace is not a grace — a
    /// send already handed to the relay would be abandoned without its outcome recorded,
    /// every time, on every deploy.
    pub shutdown_grace_secs: u64,
}

/// Limits on traffic that is **not** a credential attempt: today, the three public
/// catalogue reads an SPA fetches before anybody has signed in
/// (public-read-rate-limiting technical-spec §6).
#[derive(Debug, Clone, Deserialize)]
pub struct RateLimitSettings {
    /// Requests one source address may make across **all five** public reads inside the
    /// window below — the three catalogue reads and the two documentation reads. Validated
    /// non-zero.
    pub public_read_max_requests: u32,

    /// Seconds the budget above is counted over, and so the longest a source that spent
    /// it waits. Validated non-zero.
    pub public_read_window_secs: u64,
}

/// Whether this process serves the description of its own API
/// (openapi-document technical-spec §6).
#[derive(Debug, Clone, Deserialize)]
pub struct DocsSettings {
    /// Whether the documentation routes serve rather than answer 404. `true` in the
    /// committed default (and so in staging), `false` in the committed production file.
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Environment {
    Development,
    Staging,
    Production,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    /// Human-readable, for a terminal.
    Pretty,
    /// One JSON object per line, for a log aggregator.
    Json,
}

/// Prints every field except the URL, which is replaced by `"[redacted]"`.
impl fmt::Debug for DatabaseSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DatabaseSettings")
            .field("url", &"[redacted]")
            .field("max_connections", &self.max_connections)
            .field("min_connections", &self.min_connections)
            .field("connect_timeout_secs", &self.connect_timeout_secs)
            .field("acquire_timeout_secs", &self.acquire_timeout_secs)
            .field("statement_timeout_secs", &self.statement_timeout_secs)
            .field("idle_timeout_secs", &self.idle_timeout_secs)
            .field("max_lifetime_secs", &self.max_lifetime_secs)
            .field("statement_logging", &self.statement_logging)
            .finish()
    }
}

/// Prints every field except the URL, which is replaced by `"[redacted]"`.
impl fmt::Debug for RedisSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedisSettings")
            .field("url", &"[redacted]")
            .field("connect_timeout_secs", &self.connect_timeout_secs)
            .finish()
    }
}

/// Prints every field except `password`, which is replaced by `"[redacted]"`.
impl fmt::Debug for SmtpSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmtpSettings")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &"[redacted]")
            .field("from_address", &self.from_address)
            .field("from_name", &self.from_name)
            .field("tls", &self.tls)
            .finish()
    }
}

/// Prints every field except `auth_token`, which is replaced by `"[redacted]"`.
impl fmt::Debug for SmsSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmsSettings")
            .field("base_url", &self.base_url)
            .field("account_sid", &self.account_sid)
            .field("auth_token", &"[redacted]")
            .field("from_number", &self.from_number)
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

/// Read a phone number that may arrive as a string or as the integer the environment
/// loader made of it.
fn de_phone_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    /// A toml file gives a string; the environment gives whatever `try_parsing` made.
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Text(String),
        Number(i64),
    }

    Ok(match Raw::deserialize(deserializer)? {
        Raw::Text(text) => text,
        Raw::Number(digits) => format!("+{digits}"),
    })
}

/// Prints every field except `jwt_secret`, which is replaced by `"[redacted]"`.
impl fmt::Debug for AuthSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthSettings")
            .field("jwt_secret", &"[redacted]")
            .field("jwt_issuer", &self.jwt_issuer)
            .field("jwt_audience", &self.jwt_audience)
            .field("access_ttl_secs", &self.access_ttl_secs)
            .field("refresh_ttl_secs", &self.refresh_ttl_secs)
            .field("argon2_memory_kib", &self.argon2_memory_kib)
            .field("argon2_iterations", &self.argon2_iterations)
            .field("argon2_parallelism", &self.argon2_parallelism)
            .field(
                "rate_per_account_max_attempts",
                &self.rate_per_account_max_attempts,
            )
            .field(
                "rate_per_account_window_secs",
                &self.rate_per_account_window_secs,
            )
            .field(
                "rate_per_source_max_attempts",
                &self.rate_per_source_max_attempts,
            )
            .field(
                "rate_per_source_window_secs",
                &self.rate_per_source_window_secs,
            )
            .field("otp_ttl_secs", &self.otp_ttl_secs)
            .field("otp_max_attempts", &self.otp_max_attempts)
            .field(
                "rate_per_recipient_max_attempts",
                &self.rate_per_recipient_max_attempts,
            )
            .field(
                "rate_per_recipient_window_secs",
                &self.rate_per_recipient_window_secs,
            )
            .field(
                "password_reset_min_duration_ms",
                &self.password_reset_min_duration_ms,
            )
            .field(
                "backoff_source_failure_threshold",
                &self.backoff_source_failure_threshold,
            )
            .field(
                "backoff_source_failure_window_secs",
                &self.backoff_source_failure_window_secs,
            )
            .field(
                "backoff_account_failure_threshold",
                &self.backoff_account_failure_threshold,
            )
            .field(
                "backoff_account_failure_window_secs",
                &self.backoff_account_failure_window_secs,
            )
            .field("backoff_base_secs", &self.backoff_base_secs)
            .field("backoff_max_secs", &self.backoff_max_secs)
            .field(
                "backoff_generation_ttl_secs",
                &self.backoff_generation_ttl_secs,
            )
            .finish()
    }
}

impl fmt::Display for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Development => "development",
            Self::Staging => "staging",
            Self::Production => "production",
        };
        f.write_str(name)
    }
}

impl Environment {
    pub fn is_production(self) -> bool {
        matches!(self, Self::Production)
    }
}

/// Anything that stops the process from starting.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("configuration could not be read: {0}")]
    Source(#[from] config::ConfigError),

    #[error("invalid configuration: {0}")]
    Invalid(String),
}

impl Settings {
    /// Read every layer and validate the result.
    pub fn load() -> Result<Self, ConfigError> {
        let run_env = std::env::var("RUN_ENV").unwrap_or_else(|_| "development".to_owned());

        let env_source = config::Environment::with_prefix("APP")
            .separator("__")
            .try_parsing(true)
            .list_separator(",")
            .with_list_parse_key("cors.allowed_origins")
            .with_list_parse_key("server.trusted_proxies");

        let settings: Self = config::Config::builder()
            .add_source(config::File::with_name("config/default"))
            .add_source(config::File::with_name(&format!("config/{run_env}")).required(false))
            .add_source(env_source)
            .build()?
            .try_deserialize()?;

        settings.validate()?;
        Ok(settings)
    }

    /// Refuse to start on a configuration that would be unsafe in production.
    fn validate(&self) -> Result<(), ConfigError> {
        if self.cors.allowed_origins.iter().any(|o| o == "*") && self.env.is_production() {
            return Err(ConfigError::Invalid(
                "cors.allowed_origins contains \"*\" in production; list the SPA origins \
                 explicitly"
                    .to_owned(),
            ));
        }

        if self.server.port == 0 {
            return Err(ConfigError::Invalid("server.port must not be 0".to_owned()));
        }

        self.validate_database()?;
        self.validate_redis()?;
        self.validate_smtp()?;
        self.validate_sms()?;
        self.validate_upload()?;
        self.validate_auth()?;
        self.validate_realtime()?;
        self.validate_worker()?;
        self.validate_rate_limit()?;
        self.validate_observability()?;

        Ok(())
    }

    /// Refuse to start on a database configuration that cannot do its job.
    fn validate_database(&self) -> Result<(), ConfigError> {
        let database = &self.database;

        if database.url.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "database.url is not set. It carries a password, so no committed config \
                 file holds a default for it (security.md §1) — it has to come from the \
                 environment as APP__DATABASE__URL. For local development, copy \
                 .env.example to .env and fill in the connection details from \
                 docker-compose.yml."
                    .to_owned(),
            ));
        }

        if !(database.url.starts_with("postgres://") || database.url.starts_with("postgresql://")) {
            return Err(ConfigError::Invalid(
                "database.url must be a Postgres connection string, beginning postgres:// or \
                 postgresql://. The configured value is not repeated here because it carries \
                 a password."
                    .to_owned(),
            ));
        }

        if database.max_connections == 0 {
            return Err(ConfigError::Invalid(
                "database.max_connections must be greater than 0".to_owned(),
            ));
        }

        if database.max_connections < database.min_connections {
            return Err(ConfigError::Invalid(format!(
                "database.max_connections ({}) is below database.min_connections ({}); the \
                 pool cannot hold the minimum it is told to keep open",
                database.max_connections, database.min_connections
            )));
        }

        if database.acquire_timeout_secs >= self.server.request_timeout_secs {
            return Err(ConfigError::Invalid(format!(
                "database.acquire_timeout_secs ({}) must be below \
                 server.request_timeout_secs ({}); waiting longer for a connection than the \
                 request is allowed to live occupies a worker on behalf of a client that has \
                 already been given up on",
                database.acquire_timeout_secs, self.server.request_timeout_secs
            )));
        }

        if database.statement_timeout_secs == 0 {
            return Err(ConfigError::Invalid(
                "database.statement_timeout_secs must be greater than 0; 0 is what Postgres \
                 reads as \"no timeout\", and the `migrate` and `grant-admin` subcommands \
                 already run without one"
                    .to_owned(),
            ));
        }

        if database.statement_timeout_secs >= self.server.request_timeout_secs {
            return Err(ConfigError::Invalid(format!(
                "database.statement_timeout_secs ({}) must be below \
                 server.request_timeout_secs ({}); a statement allowed to outlive its request \
                 holds a connection on behalf of a client that has already been given up on",
                database.statement_timeout_secs, self.server.request_timeout_secs
            )));
        }

        Ok(())
    }

    /// Refuse to start on a Redis configuration that cannot do its job.
    fn validate_redis(&self) -> Result<(), ConfigError> {
        let redis = &self.redis;

        if redis.url.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "redis.url is not set. It may carry a password, so no committed config \
                 file holds a default for it (security.md §1) — it has to come from the \
                 environment as APP__REDIS__URL. For local development, copy .env.example \
                 to .env and fill in the connection details from docker-compose.yml."
                    .to_owned(),
            ));
        }

        if !(redis.url.starts_with("redis://") || redis.url.starts_with("rediss://")) {
            return Err(ConfigError::Invalid(
                "redis.url must be a Redis connection string, beginning redis:// or \
                 rediss://. The configured value is not repeated here because it may carry \
                 a password."
                    .to_owned(),
            ));
        }

        Ok(())
    }

    /// Refuse to start on an SMTP configuration with no relay host, no sender, or port 0 (D103).
    fn validate_smtp(&self) -> Result<(), ConfigError> {
        let smtp = &self.smtp;

        if smtp.host.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "smtp.host is not set. Development has a default in config/default.toml. \
                 Production has none and must set APP__SMTP__HOST."
                    .to_owned(),
            ));
        }

        if smtp.from_address.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "smtp.from_address is not set. Development has a default in \
                 config/default.toml. Production has none and must set APP__SMTP__FROM_ADDRESS."
                    .to_owned(),
            ));
        }

        if smtp.port == 0 {
            return Err(ConfigError::Invalid("smtp.port must not be 0".to_owned()));
        }

        Ok(())
    }

    /// Refuse to start on an SMS configuration the client could not use.
    fn validate_sms(&self) -> Result<(), ConfigError> {
        let sms = &self.sms;

        if sms.base_url.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "sms.base_url is not set. It has a placeholder default in \
                 config/default.toml and is overridable per environment as \
                 APP__SMS__BASE_URL — which is also how a test points the client at a \
                 mock server."
                    .to_owned(),
            ));
        }

        let Ok(base_url) = reqwest::Url::parse(&sms.base_url) else {
            return Err(ConfigError::Invalid(
                "sms.base_url is not an absolute URL. It needs a scheme and a host, like \
                 https://sms.example.com or the address of a local mock server, and the \
                 client appends the request path to it — so no trailing slash. Set it in \
                 config/default.toml or as APP__SMS__BASE_URL."
                    .to_owned(),
            ));
        };

        if !matches!(base_url.scheme(), "http" | "https") {
            return Err(ConfigError::Invalid(format!(
                "sms.base_url is a {} URL; it must be http:// or https://, because the \
                 client sends an HTTP request to it. Set it in config/default.toml or as \
                 APP__SMS__BASE_URL.",
                base_url.scheme()
            )));
        }

        if sms.timeout_secs == 0 {
            return Err(ConfigError::Invalid(
                "sms.timeout_secs must be greater than 0. Zero does not mean unlimited: it \
                 is the total deadline the HTTP client is built with, so every send would \
                 be abandoned before it could be made — and because the send is detached, \
                 nothing would report it beyond a warning line in a spawned task. Set it \
                 in config/default.toml or as APP__SMS__TIMEOUT_SECS."
                    .to_owned(),
            ));
        }

        if PhoneNumber::parse(&sms.from_number).is_err() {
            return Err(ConfigError::Invalid(
                "sms.from_number is not a phone number in international E.164 form: a \
                 leading +, then 1 to 15 digits, the first of them not 0, and nothing else \
                 — no spaces, hyphens, brackets, or leading 00. The configured value is not \
                 repeated here because a phone number is personal data (security.md §2). \
                 Set it in config/default.toml or as APP__SMS__FROM_NUMBER."
                    .to_owned(),
            ));
        }

        Ok(())
    }

    /// Refuse to start on an OTLP endpoint that is anything more than a base address.
    fn validate_observability(&self) -> Result<(), ConfigError> {
        let endpoint = &self.observability.otlp_endpoint;

        if endpoint.is_empty() {
            return Ok(());
        }

        let url = match reqwest::Url::parse(endpoint) {
            Ok(url) if url.has_host() => url,
            _ => {
                return Err(ConfigError::Invalid(
                    "observability.otlp_endpoint is not an absolute URL with a host. It is \
                     the OTLP collector's base address (a scheme, a host and a port, like \
                     http://otel-collector:4318), or empty to leave export off. The \
                     configured value is not repeated here because a URL can carry a \
                     credential. Set it as APP__OBSERVABILITY__OTLP_ENDPOINT."
                        .to_owned(),
                ));
            }
        };

        if !matches!(url.scheme(), "http" | "https") {
            return Err(ConfigError::Invalid(format!(
                "observability.otlp_endpoint is a {} URL; it must be http:// or https://, \
                 because traces are exported over OTLP/HTTP. Set \
                 APP__OBSERVABILITY__OTLP_ENDPOINT to the collector's base address, like \
                 http://otel-collector:4318, or leave it empty to keep export off.",
                url.scheme()
            )));
        }

        if !url.username().is_empty() || url.password().is_some() {
            return Err(ConfigError::Invalid(
                "observability.otlp_endpoint carries a username or a password. The endpoint \
                 is not a secret: it is printed by Debug and has no rotation entry, so a \
                 credential in it is refused rather than carried, and a collector that needs \
                 authentication is not supported. The configured value is not repeated here \
                 because of the credential in it. Remove it from \
                 APP__OBSERVABILITY__OTLP_ENDPOINT."
                    .to_owned(),
            ));
        }

        if !matches!(url.path(), "" | "/") || url.query().is_some() || url.fragment().is_some() {
            return Err(ConfigError::Invalid(
                "observability.otlp_endpoint has a path, a query or a fragment. It is the \
                 collector's base address only (scheme, host and port, with or without a \
                 trailing /), because the exporter appends the traces path itself. The \
                 configured value is not repeated here because a URL can carry a credential. \
                 Set APP__OBSERVABILITY__OTLP_ENDPOINT to something like \
                 http://otel-collector:4318."
                    .to_owned(),
            ));
        }

        Ok(())
    }

    /// Refuse to start when the upload directory is unset or the size cap is unusable.
    fn validate_upload(&self) -> Result<(), ConfigError> {
        const MAX_BYTES_CEILING: usize = 67_108_864;

        if self.upload.directory.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "upload.directory is not set; it has a per-environment default in \
                 config/default.toml and config/production.toml."
                    .to_owned(),
            ));
        }

        if self.upload.max_bytes == 0 {
            return Err(ConfigError::Invalid(
                "upload.max_bytes must be greater than 0. Zero does not mean unlimited: it \
                 is the request-body limit the upload route is mounted with, so every \
                 upload would be refused as oversized — including an empty one — and the \
                 endpoint would be configured, running, and unusable."
                    .to_owned(),
            ));
        }

        if self.upload.max_bytes > MAX_BYTES_CEILING {
            return Err(ConfigError::Invalid(format!(
                "upload.max_bytes ({}) is above the sanity ceiling of {MAX_BYTES_CEILING} \
                 bytes (64 MiB). An accepted upload is held in memory in full while it is \
                 sniffed and written, so peak upload memory is upload.max_bytes × the \
                 uploads in flight: 5 MiB across 50 of them is 250 MiB, and 64 MiB across \
                 the same 50 is over 3 GiB. The ceiling is a guard against a typo rather \
                 than a security control, and it is provisional — raising it is editing \
                 MAX_BYTES_CEILING in src/core/settings/config.rs, in a commit that redoes that \
                 arithmetic against the deployment's memory budget.",
                self.upload.max_bytes
            )));
        }

        Ok(())
    }

    /// Refuse to start on an auth configuration that cannot sign or verify safely.
    fn validate_auth(&self) -> Result<(), ConfigError> {
        let auth = &self.auth;

        const MIN_JWT_SECRET_BYTES: usize = 32;

        if auth.jwt_secret.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "auth.jwt_secret is not set. It is the HS256 signing key, so no committed \
                 config file holds a default for it (security.md §1) — it has to come from \
                 the environment as APP__AUTH__JWT_SECRET. For local development, copy \
                 .env.example to .env and set it to a long random value."
                    .to_owned(),
            ));
        }

        if auth.jwt_secret.len() < MIN_JWT_SECRET_BYTES {
            return Err(ConfigError::Invalid(format!(
                "auth.jwt_secret is shorter than the {MIN_JWT_SECRET_BYTES}-byte minimum for \
                 HS256 (RFC 7518 §3.2). The configured value is not repeated here because it \
                 is the signing key — generate a longer random secret for APP__AUTH__JWT_SECRET."
            )));
        }

        if auth.access_ttl_secs >= auth.refresh_ttl_secs {
            return Err(ConfigError::Invalid(format!(
                "auth.access_ttl_secs ({}) must be below auth.refresh_ttl_secs ({}); an access \
                 token that outlives the refresh token it rotates with defeats the point of a \
                 short-lived access credential",
                auth.access_ttl_secs, auth.refresh_ttl_secs
            )));
        }

        if auth.argon2_memory_kib == 0 {
            return Err(ConfigError::Invalid(
                "auth.argon2_memory_kib must be greater than 0".to_owned(),
            ));
        }

        if auth.argon2_iterations == 0 {
            return Err(ConfigError::Invalid(
                "auth.argon2_iterations must be greater than 0".to_owned(),
            ));
        }

        if auth.argon2_parallelism == 0 {
            return Err(ConfigError::Invalid(
                "auth.argon2_parallelism must be greater than 0".to_owned(),
            ));
        }

        if auth.rate_per_account_max_attempts == 0 {
            return Err(ConfigError::Invalid(
                "auth.rate_per_account_max_attempts must be greater than 0. Zero does not mean \
                 unlimited: the very first attempt in every window is already over the \
                 threshold, so every account would be locked out of signing in."
                    .to_owned(),
            ));
        }

        if auth.rate_per_account_window_secs == 0 {
            return Err(ConfigError::Invalid(
                "auth.rate_per_account_window_secs must be greater than 0. A zero-second window \
                 is not a window, so the attempt threshold above it cannot be enforced as \
                 written and the per-account limit is weakened silently rather than loudly."
                    .to_owned(),
            ));
        }

        if auth.rate_per_source_max_attempts == 0 {
            return Err(ConfigError::Invalid(
                "auth.rate_per_source_max_attempts must be greater than 0. Zero does not mean \
                 unlimited: the very first attempt in every window is already over the \
                 threshold, so every source would be locked out of registering, signing in, \
                 and refreshing."
                    .to_owned(),
            ));
        }

        if auth.rate_per_source_window_secs == 0 {
            return Err(ConfigError::Invalid(
                "auth.rate_per_source_window_secs must be greater than 0. A zero-second window \
                 is not a window, so the attempt threshold above it cannot be enforced as \
                 written and the per-source limit is weakened silently rather than loudly."
                    .to_owned(),
            ));
        }

        if auth.otp_ttl_secs == 0 {
            return Err(ConfigError::Invalid(
                "auth.otp_ttl_secs must be greater than 0. A code that expires the instant it \
                 is issued can never be used: every reset code would be mailed already dead, \
                 and the reset would fail as though the person had mistyped it."
                    .to_owned(),
            ));
        }

        if auth.otp_max_attempts == 0 {
            return Err(ConfigError::Invalid(
                "auth.otp_max_attempts must be greater than 0. Zero does not mean unlimited: \
                 the very first presentation is already over the budget, so every code would \
                 be dead on arrival and no password reset could ever complete."
                    .to_owned(),
            ));
        }

        if auth.rate_per_recipient_max_attempts == 0 {
            return Err(ConfigError::Invalid(
                "auth.rate_per_recipient_max_attempts must be greater than 0. Zero does not \
                 mean unlimited: the very first request in every window is already over the \
                 threshold, so every reset request would be refused and nobody could recover \
                 an account."
                    .to_owned(),
            ));
        }

        if auth.rate_per_recipient_window_secs == 0 {
            return Err(ConfigError::Invalid(
                "auth.rate_per_recipient_window_secs must be greater than 0. A zero-second \
                 window is not a window, so the message threshold above it cannot be enforced \
                 as written and the per-recipient limit is weakened silently rather than \
                 loudly — and that limit is what bounds how fast a six-digit code can be \
                 guessed at."
                    .to_owned(),
            ));
        }

        if auth.password_reset_min_duration_ms == 0 {
            return Err(ConfigError::Invalid(
                "auth.password_reset_min_duration_ms must be greater than 0. A zero floor is \
                 no floor: the reset endpoints would answer as fast as the work they happened \
                 to do, so a registered address would be distinguishable from an unregistered \
                 one by response time alone — which is the enumeration oracle the floor exists \
                 to close."
                    .to_owned(),
            ));
        }

        if auth.backoff_source_failure_threshold == 0 {
            return Err(ConfigError::Invalid(
                "auth.backoff_source_failure_threshold must be greater than 0. Zero does not \
                 mean the escalation is off: the very first failure fills the window, so one \
                 person mistyping one password would earn a delay for every other person \
                 behind the same shared address."
                    .to_owned(),
            ));
        }

        if auth.backoff_source_failure_window_secs == 0 {
            return Err(ConfigError::Invalid(
                "auth.backoff_source_failure_window_secs must be greater than 0. A zero-second \
                 window is not a window: the failure tally would expire before its second \
                 increment, so the threshold above it could never be reached and the source \
                 dimension would never escalate at all."
                    .to_owned(),
            ));
        }

        if auth.backoff_account_failure_threshold == 0 {
            return Err(ConfigError::Invalid(
                "auth.backoff_account_failure_threshold must be greater than 0. Zero does not \
                 mean the escalation is off: the very first failed sign-in fills the window, so \
                 an account would be delayed by its own owner's first typo — and by anybody \
                 who knows the address, once each, for as long as they cared to."
                    .to_owned(),
            ));
        }

        if auth.backoff_account_failure_window_secs == 0 {
            return Err(ConfigError::Invalid(
                "auth.backoff_account_failure_window_secs must be greater than 0. A zero-second \
                 window is not a window: the failure tally would expire before its second \
                 increment, so the threshold above it could never be reached and the account \
                 dimension would never escalate at all."
                    .to_owned(),
            ));
        }

        if auth.backoff_base_secs == 0 {
            return Err(ConfigError::Invalid(
                "auth.backoff_base_secs must be greater than 0. A zero first delay is no \
                 delay: a subject that filled a whole failure window would be admitted again \
                 immediately, so repeated failures would back off by nothing and security.md \
                 §9's third bullet would stay unmet — with the mechanism configured, running, \
                 and doing nothing."
                    .to_owned(),
            ));
        }

        if auth.backoff_max_secs == 0 {
            return Err(ConfigError::Invalid(
                "auth.backoff_max_secs must be greater than 0. The ceiling is applied to every \
                 computed delay, so a zero ceiling clamps all of them to zero: it disables the \
                 whole mechanism silently, while every other backoff setting stays in place \
                 suggesting it is working."
                    .to_owned(),
            ));
        }

        if auth.backoff_generation_ttl_secs == 0 {
            return Err(ConfigError::Invalid(
                "auth.backoff_generation_ttl_secs must be greater than 0. A zero TTL expires \
                 the escalation step the instant it is written, so every subject sits at its \
                 first step forever and no delay ever grows past auth.backoff_base_secs, \
                 however long the failures continue."
                    .to_owned(),
            ));
        }

        if auth.backoff_max_secs < auth.backoff_base_secs {
            return Err(ConfigError::Invalid(format!(
                "auth.backoff_max_secs ({}) must be at or above auth.backoff_base_secs ({}); a \
                 ceiling below the base is not an arithmetic error — every computed delay is \
                 simply clamped to the ceiling — so the escalation would flatten to one \
                 constant delay that never grows, which from the outside is indistinguishable \
                 from the feature working",
                auth.backoff_max_secs, auth.backoff_base_secs
            )));
        }

        Ok(())
    }

    /// Refuse to start on a realtime configuration that cannot serve a connection.
    fn validate_realtime(&self) -> Result<(), ConfigError> {
        let realtime = &self.realtime;

        if realtime.heartbeat_interval_secs == 0 {
            return Err(ConfigError::Invalid(
                "realtime.heartbeat_interval_secs must be greater than 0. Zero does not mean \
                 \"no heartbeat\": it is a timer with no period, so the probe that exists to \
                 find a half-open socket would instead fire without pause against every live \
                 one. Set it in config/default.toml or as \
                 APP__REALTIME__HEARTBEAT_INTERVAL_SECS."
                    .to_owned(),
            ));
        }

        if realtime.max_connections_per_user == 0 {
            return Err(ConfigError::Invalid(
                "realtime.max_connections_per_user must be greater than 0. Zero does not mean \
                 unlimited: the very first upgrade is already over the cap, so no account \
                 could open a connection at all and realtime push would be configured, \
                 running, and unreachable. Set it in config/default.toml or as \
                 APP__REALTIME__MAX_CONNECTIONS_PER_USER."
                    .to_owned(),
            ));
        }

        if realtime.shutdown_grace_secs == 0 {
            return Err(ConfigError::Invalid(
                "realtime.shutdown_grace_secs must be greater than 0. A zero grace is not a \
                 grace: the drain would stop waiting before a single close frame could be \
                 written, so every connected client would read an orderly shutdown as a crash \
                 and reconnect as though one had happened. Set it in config/default.toml or \
                 as APP__REALTIME__SHUTDOWN_GRACE_SECS."
                    .to_owned(),
            ));
        }

        Ok(())
    }

    /// Refuse to start on a worker configuration that would lose notices, duplicate them, or
    /// spin.
    fn validate_worker(&self) -> Result<(), ConfigError> {
        let worker = &self.worker;

        if worker.poll_interval_secs == 0 {
            return Err(ConfigError::Invalid(
                "worker.poll_interval_secs must be greater than 0. Zero does not mean \"poll \
                 continuously\": it is the period of the worker's timer, which panics on a \
                 zero period, so the first tick would end the process rather than hurry it. \
                 Set it in config/default.toml or as APP__WORKER__POLL_INTERVAL_SECS."
                    .to_owned(),
            ));
        }

        if worker.send_timeout_secs == 0 {
            return Err(ConfigError::Invalid(
                "worker.send_timeout_secs must be greater than 0. Zero does not mean \"no \
                 limit\": it is a deadline that has already passed, so every handoff to the \
                 relay is abandoned before it is attempted and every notice retries until it \
                 is buried unsent. It is also the only thing bounding a send — the SMTP \
                 settings carry no timeout of their own. Set it in config/default.toml or as \
                 APP__WORKER__SEND_TIMEOUT_SECS."
                    .to_owned(),
            ));
        }

        if worker.lease_secs <= worker.send_timeout_secs {
            return Err(ConfigError::Invalid(format!(
                "worker.lease_secs ({}) must be strictly greater than \
                 worker.send_timeout_secs ({}); a claim marks a message as taken by pushing \
                 its next attempt to now + the lease and in no other way, so a lease that a \
                 legal send can outlive is not a tight lease but a scheduled duplicate — the \
                 message becomes due again, and is sent a second time, while the first send \
                 is still in flight. Leave room for the recipient read, the settle, and \
                 whatever the instances' clocks disagree by: the committed lease is four \
                 times the send timeout. Set them in config/default.toml or as \
                 APP__WORKER__LEASE_SECS and APP__WORKER__SEND_TIMEOUT_SECS.",
                worker.lease_secs, worker.send_timeout_secs
            )));
        }

        if worker.max_attempts == 0 {
            return Err(ConfigError::Invalid(
                "worker.max_attempts must be greater than 0. A zero budget buries every \
                 notice unsent on its first claim, which is the failure this queue exists to \
                 prevent, configured on. Set it in config/default.toml or as \
                 APP__WORKER__MAX_ATTEMPTS."
                    .to_owned(),
            ));
        }

        if worker.retry_base_secs == 0 {
            return Err(ConfigError::Invalid(
                "worker.retry_base_secs must be greater than 0. It is the first delay and the \
                 base of the doubling that follows, so zero makes every computed delay zero: \
                 a failing message would be retried as fast as the poll allows and its whole \
                 attempt budget would be spent in the time it takes to make that many \
                 connections. Set it in config/default.toml or as \
                 APP__WORKER__RETRY_BASE_SECS."
                    .to_owned(),
            ));
        }

        if worker.retry_max_secs < worker.retry_base_secs {
            return Err(ConfigError::Invalid(format!(
                "worker.retry_max_secs ({}) must be at or above worker.retry_base_secs ({}); \
                 the ceiling clamps every computed delay, so one below the base shortens the \
                 very first delay rather than capping the later ones — a setting that reads \
                 like a cap is then a shorter base, and what it quietly shortens is the relay \
                 outage the budget of pick-ups is there to ride out. Set them in \
                 config/default.toml or as APP__WORKER__RETRY_MAX_SECS and \
                 APP__WORKER__RETRY_BASE_SECS.",
                worker.retry_max_secs, worker.retry_base_secs
            )));
        }

        if worker.sweep_interval_secs == 0 {
            return Err(ConfigError::Invalid(
                "worker.sweep_interval_secs must be greater than 0. As with the poll interval \
                 above, it is the period of a timer that panics on a zero period — switching \
                 the sweep off is worker.sweep_enabled = false, which stops the deletions and \
                 keeps the loop. Set it in config/default.toml or as \
                 APP__WORKER__SWEEP_INTERVAL_SECS."
                    .to_owned(),
            ));
        }

        if worker.retention_days == 0 {
            return Err(ConfigError::Invalid(
                "worker.retention_days must be greater than 0. A zero window makes a settled \
                 row eligible for deletion the instant it is written, so the sweep would \
                 delete the evidence as it is recorded. Keeping everything is \
                 worker.sweep_enabled = false, which stops the deletions outright; this \
                 setting is how long, not whether. Set it in config/default.toml or as \
                 APP__WORKER__RETENTION_DAYS."
                    .to_owned(),
            ));
        }

        if worker.shutdown_grace_secs == 0 {
            return Err(ConfigError::Invalid(
                "worker.shutdown_grace_secs must be greater than 0. A zero grace is not a \
                 grace: a send already handed to the relay would be abandoned without its \
                 outcome being recorded, on every deploy, so the notice is sent again after \
                 its lease every single time. Set it in config/default.toml or as \
                 APP__WORKER__SHUTDOWN_GRACE_SECS."
                    .to_owned(),
            ));
        }

        Ok(())
    }

    /// Refuse to start on a non-credential rate limit that cannot do its job.
    fn validate_rate_limit(&self) -> Result<(), ConfigError> {
        let rate_limit = &self.rate_limit;

        if rate_limit.public_read_max_requests == 0 {
            return Err(ConfigError::Invalid(
                "rate_limit.public_read_max_requests must be greater than 0. Zero does not \
                 mean \"do not limit\": the first request in every window is already over \
                 budget, so every public catalogue read from every source is refused and \
                 the sign-in screen has no strings to show. Loosening the limit is a larger \
                 budget — there is deliberately no enable/disable flag and one must not be \
                 added. Set it in config/default.toml or as \
                 APP__RATE_LIMIT__PUBLIC_READ_MAX_REQUESTS."
                    .to_owned(),
            ));
        }

        if rate_limit.public_read_window_secs == 0 {
            return Err(ConfigError::Invalid(
                "rate_limit.public_read_window_secs must be greater than 0. A zero-second \
                 window is a counter key that expires as it is created, so the budget never \
                 accrues, no request is ever over it, and the limit is silently off while \
                 the configuration says it is on. Set it in config/default.toml or as \
                 APP__RATE_LIMIT__PUBLIC_READ_WINDOW_SECS."
                    .to_owned(),
            ));
        }

        Ok(())
    }
}

#[cfg(test)]
#[path = "../../../tests/core/settings/config.rs"]
mod tests;
