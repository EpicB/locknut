//! Liveness and readiness.

use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Serialize;
use utoipa::ToSchema;

use crate::web::startup::AppState;

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    /// Always `"ok"`. The status code is the real answer; this makes the body parseable.
    status: &'static str,
}

/// `GET /health` — is this process up?
///
/// Liveness only. It deliberately does not check Postgres or Redis: a dependency
/// being down is not a reason for the orchestrator to restart this process, and a
/// liveness probe that fails on a database blip turns one outage into two. Readiness
/// gets its own endpoint — [`ready`] — because it answers a different question.
#[utoipa::path(
    get,
    path = "/health",
    tag = "health",
    summary = "Liveness: is this process running?",
    description = "Answers 200 for as long as the process can serve a request at all. It \
        deliberately does not touch Postgres or Redis, because a dependency being down is \
        not a reason to restart this process; `/health/ready` answers that question. This \
        operation has no failure response and never returns the error envelope.",
    responses(
        (status = 200, description = "The process is up.", body = HealthResponse),
    ),
)]
pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok" })
}

/// The readiness body: an overall verdict and one per dependency.
///
/// The same shape for 200 and 503, so a probe parses it the same way either way and never
/// meets the error envelope on this endpoint.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadyResponse {
    /// `"ok"` when every dependency answered, `"degraded"` when one did not — matching the
    /// 200 or 503 the response carries.
    status: &'static str,

    /// One verdict per dependency, so a degraded answer says which.
    checks: ReadyChecks,
}

/// Per-dependency verdicts: each is either `"ok"` or `"unreachable"`, never a raw error
/// string.
///
/// The database and the cache report here. Outbound mail and SMS do not — a relay being down
/// is not a reason to take this instance out of rotation.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadyChecks {
    /// `"ok"` if the database answered within the probe timeout, `"unreachable"` otherwise.
    postgres: &'static str,

    /// `"ok"` if the cache answered within the probe timeout, `"unreachable"` otherwise.
    redis: &'static str,
}

/// The ceiling on how long readiness waits for a single dependency before declaring it
/// unreachable.
const READINESS_TIMEOUT: Duration = Duration::from_secs(2);

/// `GET /health/ready` — can this process serve traffic right now?
///
/// Readiness, not liveness: it reports on the dependencies a request needs so the
/// orchestrator can route around an instance whose database or cache has gone away
/// *without* restarting it. `/health` stays liveness-only for the reason spelled out there.
///
/// The database and the cache are pinged **concurrently**, each under its own
/// [`READINESS_TIMEOUT`], and each verdict is reported **independently**: a hung cache
/// never masks the database's own result (postgres can read `"ok"` while redis reads
/// `"unreachable"`, or the reverse), and the concurrent ping keeps total latency at ~2s.
///
/// A degraded result is a *successful* HTTP exchange that carries bad news — a 503
/// with the same body shape as the 200, deliberately not an [`AppError`](crate::core::settings::error::AppError), whose
/// `{"error":{...}}` envelope is the wrong shape for a probe. The cause of a failed
/// ping is logged (the reviewed cause walk, never the connection string) and collapsed
/// to the fixed string `"unreachable"` on the wire (technical-spec §11).
///
/// # D19's Phase-3 readiness revisit — done 2026-07-27, conclusion: no change
///
/// D19 called this 503-on-unreachable-cache provisional and named Phase 3's first
/// read-through as the revisit: once the cache had a database fallback, a cache outage
/// would stop being a request failure and readiness *"should probably stop flipping to
/// 503 on the cache alone"*. That read-through has landed — the two localization reads go
/// through `RedisHandle::cached_get` / `cached_put`, which fold every Redis error into a
/// miss and serve from Postgres, so they degrade **open** (db-driven-i18n technical-spec
/// §6). The revisit was executed on 2026-07-27 by the slice that landed it — spec
/// `2026-07-27-db-driven-i18n` — and **the answer is no change: an unreachable Redis
/// still degrades this endpoint to `"degraded"`/503** (db-driven-i18n technical-spec §7).
///
/// The premise held; the conclusion does not follow, because D22 landed in between. The
/// rate limiter *is* on a request path and it fails **closed** —
/// `RedisRateLimiter::check` maps an unreachable counter to `AppError::RateLimited` — so
/// an instance that cannot reach Redis answers 429 to all six credential endpoints:
/// register, sign-in, refresh, sign-out, forgot-password, reset-password. Read-through does not
/// relax that, because a rate-limit counter has no source of truth to fall back to the way
/// a cached read does (D22). Readiness is a **per-instance** verdict about whether *this*
/// instance can do its job, and an instance that can authenticate nobody is not ready,
/// however well it now serves the two i18n reads. Two opposite postures toward the same
/// unreachable dependency inside one process — fail-closed on the credential path,
/// fail-open on the localization path — is exactly why the question was worth re-asking.
/// Relaxing readiness would also remove the bound D22 leans on: the orchestrator pulling
/// the instance out of rotation is what limits how long fail-closed can bite.
///
/// **The condition to reopen is either half of that changing**: the limiter ceasing to
/// fail closed, or readiness becoming a per-surface verdict rather than a per-instance
/// one. D22 is the decision to revisit alongside this one.
///
/// One correction while the subject is open (db-driven-i18n technical-spec §18): D19 says
/// of this revisit *"Flagged in `routes/health.rs` and here."* It was not — until this
/// paragraph, nothing in this file mentioned the revisit, the read-through, or the
/// provisional status of its 503, and the flag existed only in the decision log. A reader
/// who trusted D19 and came here looking for it found three plain descriptions of current
/// behaviour. This is that flag, arriving with the answer rather than the question.
#[utoipa::path(
    get,
    path = "/health/ready",
    tag = "health",
    summary = "Readiness: can this process serve traffic right now?",
    description = "Pings Postgres and Redis concurrently, each under its own two-second \
        ceiling, and reports the two verdicts independently. Both reachable is 200; either \
        one unreachable is 503, with the other's verdict still reported. The two statuses \
        carry the same body, so a probe parses one shape either way, and neither carries \
        the error envelope.",
    responses(
        (status = 200, description = "Both dependencies answered.", body = ReadyResponse),
        (
            status = 503,
            description = "At least one dependency did not answer within the ceiling. Same body shape as the 200; `checks` says which.",
            body = ReadyResponse,
        ),
    ),
)]
pub async fn ready(State(state): State<AppState>) -> (StatusCode, Json<ReadyResponse>) {
    let (db_result, cache_result) = tokio::join!(
        tokio::time::timeout(READINESS_TIMEOUT, state.db.ping()),
        tokio::time::timeout(READINESS_TIMEOUT, state.cache.ping()),
    );

    let postgres_reachable = match db_result {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            tracing::warn!(
                cause = %error.source_chain().unwrap_or_default(),
                "readiness check failed: postgres is unreachable"
            );
            false
        }
        Err(_elapsed) => {
            tracing::warn!(
                timeout_secs = READINESS_TIMEOUT.as_secs(),
                "readiness check timed out: postgres did not answer within the ceiling"
            );
            false
        }
    };

    let redis_reachable = match cache_result {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            tracing::warn!(cause = %error, "readiness check failed: redis is unreachable");
            false
        }
        Err(_elapsed) => {
            tracing::warn!(
                timeout_secs = READINESS_TIMEOUT.as_secs(),
                "readiness check timed out: redis did not answer within the ceiling"
            );
            false
        }
    };

    readiness_response(postgres_reachable, redis_reachable)
}

/// Assemble the one-shape readiness body from the two per-dependency verdicts.
fn readiness_response(
    postgres_reachable: bool,
    redis_reachable: bool,
) -> (StatusCode, Json<ReadyResponse>) {
    let checks = ReadyChecks {
        postgres: verdict(postgres_reachable),
        redis: verdict(redis_reachable),
    };

    if postgres_reachable && redis_reachable {
        (
            StatusCode::OK,
            Json(ReadyResponse {
                status: "ok",
                checks,
            }),
        )
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ReadyResponse {
                status: "degraded",
                checks,
            }),
        )
    }
}

/// The fixed wire string for one dependency's reachability.
fn verdict(reachable: bool) -> &'static str {
    if reachable { "ok" } else { "unreachable" }
}
