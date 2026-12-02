# `src/web/controllers/health.rs`

## `pub struct ReadyResponse`

One shape for both cases by design (technical-spec §11).

## `pub struct ReadyChecks`

Each check is cheap, first-party, and passive, against infrastructure this process owns
(technical-spec §11). Probing a paid, rate-limited third-party relay on every orchestrator
health check opens a connection to someone else's server on a schedule we do not control,
for a signal that does not describe *this* instance's ability to serve API traffic
(technical-spec §5, §7). A later reader tempted to add an SMTP `NOOP` probe here should not:
that is the design working, not a gap.

## `const READINESS_TIMEOUT: Duration = Duration::from_secs(2);`

Applied to each ping independently — the database and the cache are pinged
concurrently under `tokio::join!`, each wrapped in its own timeout — so a hung
dependency bounds only its own verdict and total readiness latency stays ~2s rather
than doubling.

Short on purpose: a readiness probe that blocks holds the orchestrator's own probe
open and delays the very rerouting it exists to trigger. Two seconds is orders of
magnitude over a healthy `SELECT 1` / `PING` round-trip and well under any sane probe
interval, so a genuine outage is reported promptly while a sub-second blip inside
the window still passes.

## `pub async fn ready(State(state): State<AppState>) -> (StatusCode, Json<ReadyResponse>)`

> `let (db_result, cache_result) = tokio::join!(`

Ping both dependencies at once, each bounded by its own timeout, so a slow or hung
dependency bounds only its own verdict and total latency stays ~2s (technical-spec §7).

> `let postgres_reachable = match db_result {`

Each verdict is derived on its own, so the two are genuinely independent.

> `Ok(Ok(())) => true,`

The pool answered `SELECT 1` inside the window.

> `Ok(Err(error)) => {`

The pool refused. Log the cause chain — the same URL-safe walk
`AppError::IntoResponse` uses — and report the dependency, not the detail.

> `Err(_elapsed) => {`

The pool did not answer within the ceiling. A slow database is an
unreachable one as far as the caller routing to us is concerned.

> `Ok(Ok(())) => true,`

The cache answered `PING` inside the window.

> `Ok(Err(error)) => {`

The cache refused. `redis::RedisError`'s own `Display` describes the failure kind
(host:port at most), never the password — that lives only in the URL this handler
does not hold and never logs (technical-spec §4, security.md §2). So log its cause
directly, unlike the database's `AppError::source_chain()` walk.

> `Err(_elapsed) => {`

The cache did not answer within the ceiling — treated as unreachable, exactly as
a slow database is.

## `fn readiness_response(`

Replaces the former fixed `degraded()` helper, which no longer fits now that the body
varies — postgres can be `"ok"` while redis is `"unreachable"`. The two `&'static str`
verdicts are the only values a [`ReadyChecks`] field ever carries, so they are built
here in one place for both outcomes. Overall status is `"ok"`/200 only when *both*
dependencies answered; a single unreachable one degrades to `"degraded"`/503 with the
other's verdict still reported, in the same body shape the 200 returns (technical-spec §11).

## `fn verdict(reachable: bool) -> &'static str`

The only two values a [`ReadyChecks`] field ever carries — a raw error string never
reaches the wire (technical-spec §11).
