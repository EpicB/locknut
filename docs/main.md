# `src/main.rs`

Everything here runs before the listener binds, which is the one place a hard
failure is the right answer: a misconfigured service should refuse to start
loudly rather than serve requests it cannot handle (code-style.md §3).

The order is load-bearing, not incidental: parse the command line → `.env` →
configuration → tracing → **dispatch**. A subcommand connects, runs, and
returns before the server path is reached; a bare invocation follows the server
order — **database pool** → services → **delivery worker** → listener → router →
serve, and then, after `serve` returns, the socket drain and the worker's shutdown
awaited concurrently, then the trace flush, then the verdict. Every path out, a
subcommand's and a pre-bind error's included, flushes once in `main` (observability-stack
technical-spec §4.1). Only the bare invocation reaches the worker, which is the whole
of why `migrate` never starts one. Either way every dependency
that can refuse is proven before anything is bound, so a failure is a process that
never existed rather than a process that answers a probe and nothing else.

## `async fn main() -> anyhow::Result<()>`

> `let cli = Cli::parse();`

clap first, before any configuration is read or any port is bound. `--help`,
`--version`, and a mistyped subcommand are all resolved here — clap prints and
exits (non-zero for the typo), so a bad command never reaches the server path
(technical-spec §10). This is not a panic we write; it is clap's own behaviour.

> `let _ = dotenvy::dotenv();`

A local-development convenience. Deployed environments inject real
environment variables and have no .env file, so its absence is not an error.

> `let result = run(cli.command, settings, &mut telemetry).await;`

Every way out of `run` passes this one flush (observability-stack technical-spec §4.1):
the subcommand's `return`, every `?`, and the end of the serve path. It runs whatever
`run` returned and does not change it, so a pre-bind error is still reported once, by
returning it. The serve path has already flushed, before its verdict (§4.2), and a second
call does nothing — which is why there is no branch here on the path taken.

## `async fn run(`

One function so that `main` has one place to flush from, whichever way this returns
(observability-stack technical-spec §4.1). `telemetry` is here only for the serve path's
flush, which has to come before the verdict (§4.2).

> `if let Some(command) = command {`

A subcommand runs and exits; no subcommand starts the server. Returning here
means the migrate path never reaches `TcpListener::bind` below — a migration
failure exits non-zero (via `main`'s `anyhow::Result`) without binding a port.

> `let statement_timeout = Duration::from_secs(settings.database.statement_timeout_secs);`

The server's pool carries the configured statement timeout, and this line is where that is
decided (D106). `persistence::connect` takes the timeout as an argument and does not read
the key, because the other caller, `run_subcommand`, wants none. By here `validate` has
refused a 0, which Postgres reads as no timeout, and a value not below
`server.request_timeout_secs`, so what is passed is a real bound and a shorter one than a
request's.

Every statement this process sends goes through this one pool, so every one is bound: a
request's, a worker tick's, and the account read a `/ws` handshake makes before it
upgrades. What a cancelled statement is, and what the timeout does not bound, is in
`docs/infrastructure/persistence/context/pool.md`.

> `let connection = persistence::connect(&settings.database, Some(statement_timeout))`

Before the bind, deliberately (technical-spec §3). A pool opened afterwards
leaves a process holding a port and answering `/health` while every request
that touches the database fails — the orchestrator sees a healthy instance and
keeps routing to it. Connecting first turns an unreachable database into an
exit code, which is the one signal a supervisor already knows how to act on.

The failure is reported once, by returning it: `main`'s `anyhow::Result`
prints the context and every `source()` beneath it to stderr and exits
non-zero. A `tracing::error!` here as well would render the same failure twice
in two formats, and the structured breadcrumb an operator needs — the host,
never the connection string — is already logged by `persistence::connect` on the line
above whatever went wrong.

> `let cache = RedisHandle::connect(&settings.redis)`

The infrastructure handles, constructed between the pool and the state
(technical-spec §3). Each reads from `settings` before it is moved into the `Arc`
below, so this must precede the `AppState` literal.

Non-fatal by design. `RedisHandle::connect` returns `Ok` even when the cache is
unreachable — it logs the host (never the URL) internally and hands back a handle in
a not-yet-connected state — so a cache blip degrades readiness instead of preventing
the whole API from starting (the inversion the liveness/readiness split exists to
avoid). The `?` fires only for a URL the client library rejects outright, which
`RedisSettings::validate()` has already guarded, so in practice it never does; the
tolerance lives in the handle, not here.

> `let mail = notifications::MailTransport::build(&settings.smtp)`

Fatal on bad configuration. `build` validates the transport's shape — a host or TLS
mode the builder rejects — without opening a socket, so a misconfigured relay exits
non-zero before the bind, while an unreachable one is left for the first send to find.

It is **not** held in `AppState`: nothing above the service layer sends mail, so the
transport goes straight into the auth service below and this local is its only other
mention (password-reset technical-spec §8).

> `let sms: Arc<dyn ISmsSender> = Arc::new(`

The SMS client, beside the transport above and fatal on the same terms: it fixes the
request timeout from `settings.sms.timeout_secs` and opens no socket, so it contacts no
provider and cannot tell you whether one would answer (outbound-notifications
technical-spec §10, criterion 20). It is built **here**, before the bind, because that is
what makes a client the process cannot construct a startup failure rather than a surprise
on the first send (criterion 27).

Unlike `mail` it **is** held in `AppState`, and the difference is that mail has a caller
and this does not. The transport goes into `AuthService::new` below because that is who
sends; nothing sends a text message yet — §21.1 has an unanswered question about how a
phone number gets verified first — so there is no constructor to hand it to. Until there
is, the state is where the wiring lives and is the only place it can be checked from.
`AppState::sms`'s doc carries the whole argument, including what to do when it changes.

> `storage::ensure_upload_dir(&settings.upload).context("verifying the upload directory")?;`

Fatal. A directory that cannot be created or written is a startup failure, not a
Phase 3 500 the first time an upload is written. Verified here and *held* by the upload
service below, which takes a `PathBuf` of its own — so it still takes no `AppState`
field, and this check is what makes that service's constructor infallible.

> `let settings = Arc::new(settings);`

The configuration and pool, bound to locals so the auth service can borrow them before
the state literal takes ownership: `settings` behind an `Arc`, the pool wrapped so
nothing above `persistence/` holds a raw connection (CLAUDE rule 7).

> `let sender: Arc<dyn IEmailSender> = Arc::new(mail);`

The outbound mail seam the auth service is built with, bound here — beside the transport
it wraps — and read further down, where the service that sends is constructed.

**This line is the whole of the production/test seam for outbound mail** (password-reset
technical-spec §8): the process hands the service the real `MailTransport`, the
integration harness hands it a capturing sink, and no `#[cfg(test)]` and no
configuration flag anywhere chooses between them. Selection is made by whoever
assembles the state, which is what the D15 registry pattern is for — and it is why the
transport is moved here rather than cloned: `AppState` no longer holds one.

> `let worker_mail = Arc::clone(&sender);`

The delivery worker's half of that same seam, taken **before** `AuthService::new` moves
`sender` below (background-task-runner technical-spec §10). One `Arc`, two holders: the
process has exactly one transport, and a harness that substitutes a capturing sink
substitutes it for the worker as well as for the service. That is what makes "the worker
now sends what the request used to send" a checkable statement rather than two
independent wirings that happen to agree today.

Cloned *here* rather than at the worker's construction site further down, because
`sender` does not survive that far — it is moved into the auth service a hundred lines
below, and moving it is deliberate (`AppState` holds no transport). If this line is
deleted the compiler reports a use-after-move at the construction site, and the
tempting fix is to reorder the two constructions; do not. The auth service's position —
after the push seam it revokes through — is load-bearing for its own reasons, given in
its comment. A clone of an `Arc` costs an increment and settles the question.

> `let users: Arc<dyn IUserService> = Arc::new(UserService::new(db.clone()));`

The user-profile service (D15). Unlike the auth service it composes no hashing or token
helper and reads no settings, so `new` is sync and infallible — nothing to `await`, no
context to attach.

> `let limiter: Arc<dyn IRateLimiter> =`

The auth rate limiter (D15, D22), over the same cache handle the state holds — the
handle is `Arc`-backed, so this clone shares one connection manager rather than opening
a second. `new` is sync and infallible: `RedisHandle` connects lazily and tolerates an
unreachable server, so a cache that is down at boot must not stop the bind (D19's boot
posture is unchanged by D22). The outage surfaces on the first credential request, as a
fail-closed 429.

> `let localization: Arc<dyn ILocalizationService> =`

The localization service (D15), over the same pool factory and the same cache handle as
its neighbours — both `Arc`-backed, so these clones share one pool and one connection
manager rather than opening a second of either (db-driven-i18n technical-spec §8). `new`
is sync and infallible: it reads no settings (its one tunable, the cached-body TTL, is a
constant) and a cache that is down at boot must not stop the bind, because this service
fails *open* on the cache and answers from Postgres.

`/api/languages` and `/api/resources/{lang}` resolve it, both mounted in the public list
in `startup::build` — see the comment there for why the two reads carry no credential.

> `let reference_data: Arc<dyn IReferenceDataService> =`

The reference-data service (D15), over the same pool factory and the same cache handle as
the two above — again `Arc`-backed clones, so one pool and one connection manager serve
every service (reference-data-crud technical-spec §10). `new` is sync and infallible for
the reasons its neighbour's is, and the cache posture is the same on the read side: an
unreachable cache is a miss, answered from Postgres.

What is new here is the **write** side: this is the first service that invalidates a cache
key after committing, awaited and fail-open (§8, D37), which is why it needs the same
handle rather than a read-only view of one.

`GET /api/lookups/{type}` resolves it from the public list in `startup::build`; the three
administrator writes resolve it from the group mounted through `startup::admin_guarded`.

> `let uploads: Arc<dyn IUploadService> = Arc::new(UploadService::new(`

The upload service (D15), the first that holds no cache handle and the first that holds
something outside the database at all: the upload root, as a `PathBuf` (file-upload
technical-spec §12). A path is not a connection, so CLAUDE rule 7 is untouched — the
rule is about bypassing the soft-delete and audit invariants, and a directory bypasses
neither. `new` is sync and infallible because the directory was already *proven* above,
pre-bind, by `storage::ensure_upload_dir`: a directory that cannot be written is a
startup failure, not a 500 on the first upload (§3).

This is the one place `settings.upload.directory` is read on the serving path. It is
read here rather than per request so nothing downstream needs an `Arc<Settings>` to
reach one string, and the `AppState` comment above its field says why there is no
second copy of it on the state.

`POST /api/uploads` resolves it from the group mounted through `startup::guarded` — any
authenticated account, which is what makes the row's `created_by` owner a real account
id on every path (§3).

> `let registry = Arc::new(ConnectionRegistry::new(&settings.realtime));`

The realtime connection registry (D15, D20), and the one handle that holds no pool, no
cache and no path — only this instance's live WebSocket connections, behind a
`std::sync::Mutex` (realtime-websocket-push technical-spec §6). `new` is sync and
infallible: it reads one setting, the per-account cap, and allocates an empty map. It
opens no socket and contacts nothing, so it cannot fail in the way its neighbours can.

Constructed **before the bind** for the reason every handle above is (D20, §3): the
registry is what the upgrade route registers into, and a process that answered `/health`
while its push seam did not exist would be a healthy instance that silently drops every
message. Its state is per instance and per process by design — nothing here is restored on
restart, because a connection cannot survive one.

> `let fanout = Arc::new(RedisFanout::new(Arc::clone(&registry), cache.clone())?);`

The registry is what the state *used* to hold; what it holds now is the fanout wrapping it
(§11). The difference is invisible above this line — the field is still an
`Arc<dyn IRealtimePush>` and `AppState` did not change — and it is the whole of what makes
a push reach connections held by another replica. Local delivery still goes through the
registry, first and synchronously (§11.1), so this composition costs an unreachable Redis
nothing but a log line.

Fallible for one reason: the instance id is drawn from the OS CSPRNG, and there is
deliberately no fallback value, because two instances sharing an id would discard each
other's pushes silently. Pre-bind, so that refusal is a startup failure like every other
one above it.

> `let subscriber = tokio::spawn(Arc::clone(&fanout).run_subscriber());`

The subscriber (§11.3): one task, spawned here, that never returns. It is spawned rather
than awaited for the obvious reason and *before* the bind for a less obvious one — a
subscription established after the listener accepts its first upgrade would drop every
cross-instance push in the gap, and the gap is unbounded on a cold Redis.

**Its handle is kept, and watched rather than joined** (D112). It goes to a [`watch_loop`]
spawned beside the worker's below, which writes one ERROR the moment this task ends while
shutdown has not been asked for. A task with no exit path ends only by a panic or an abort,
and either is a bug. Its failures short of that are its own to retry, and its liveness is
still **not** a readiness input (§13): Redis is already a readiness check, and an instance
whose subscriber is down still serves every route and still delivers to its own sockets.

Nothing joins it at shutdown, because the graceful-shutdown path below has nothing to ask of
a subscriber. The watcher's own handle is dropped at its spawn, which detaches it, and the
runtime drops both tasks with the process. If `AuthService::new` fails before that spawn,
`run` returns with no watcher yet, and dropping this handle detaches the subscriber.

> `let auth: Arc<dyn IAuthService> = Arc::new(`

The auth service (D15), built before the state it joins and **after** the push seam
above, which is the whole reason it is no longer the first service on this list: a
successful password reset pushes `session.revoked` to the account's sockets and then
closes them (realtime-websocket-push technical-spec §7), so the handle has to exist
before the service that pushes through it. That dependency is a constructor argument
rather than a field set later, so a process that forgot to wire it does not compile —
and an unwired one would revoke every refresh token, mail "every session was signed
out", and leave a live socket open.

`new` is async and fallible: it stands up the timing-parity dummy hash once at boot (an
Argon2 hash under `spawn_blocking`) rather than per unknown-email sign-in, so a rejected
Argon2 parameter set exits non-zero here rather than surfacing as a 500 on the first
login.

> `let shutdown = Arc::new(watch::channel(false).0);`

The shutdown flag every socket task watches (§14): `false` while serving, `true` once
shutdown has begun. Created here, before the bind, because a connection accepted while
the channel did not exist would have nothing to watch.

The **sender** goes on the state, not a receiver. `socket::run` reads a closed channel as
a shutdown that has already begun — the right reading, since a dropped sender means the
process that would have flipped it is gone — so parking the sender in the long-lived
state is what keeps the channel open for the life of the server. Each upgrade takes its
own receiver with `subscribe()`.

`shutdown_signal` below flips it **before returning**, which is before `axum::serve`
starts its own HTTP drain — so every socket writes its `1001` concurrently with that
drain rather than behind it, and the grace period below measures the sockets rather than
the requests.

> `let (socket_drain, socket_drained) = mpsc::channel::<()>(1);`

The drain's completion channel, and the whole of how `main` knows the socket tasks have
finished (§14). **Nothing is ever sent on it**: every socket task holds a clone of the
sender for as long as it runs, and the receiver's `recv()` answers `None` at the moment
the last of those clones is dropped. That is the entire protocol — no counting, no
registration, and no way for a task to be running and not counted, because the thing that
counts it is the thing that ends with it.

`tokio_util::task::TaskTracker` is the purpose-built tool and would be a line shorter;
realtime §14 rejects it as a new dependency for an idiom `tokio` already supports, on a
slice that is already moving one crate between dependency sections. It also said a
**second consumer** would be the moment to ask again.

**The worker below is that second consumer, and the answer is still no** — for a
different reason than the first time (background-task-runner technical-spec §10). This
drain waits for an *unknown number* of tasks spawned by handlers, which is the shape a
tracker exists for; the worker is **one** task, and one `JoinHandle` awaited in one place
is less code than either this idiom or the crate. The two waits below do not share a
mechanism because they are not the same kind of problem.

*The condition under which that flips*, recorded so the next reader does not have to
re-derive it: a **second long-lived task this crate spawns on the tokio runtime and must
join**, or per-request background work that must be waited for — a *set* of tasks rather
than a task. On that day, promote `tokio-util` the way `subtle` was promoted, and retire
this idiom in the same commit rather than leaving two ways to wait for a task in one file.

That wording is sharpened from "a second long-lived background task" (observability-stack
technical-spec §4.5). The trace exporter's batch thread meets the old wording's letter and
not its substance: it is an OS thread the SDK spawns inside `telemetry::init` and joins
inside `Telemetry::shutdown`, on one value `main` owns, and a `TaskTracker` cannot track a
thread.

**A second long-lived tokio task did exist all along**: the realtime subscriber above. Its
spec (2026-08-03) predates the worker's (2026-09-21), so D67's trigger had already fired
when D68 counted one task, and that section's "no second tokio task exists" was not true
when it was written. D112 is the revisit, and the sharpened condition is still unmet. The
subscriber is **watched, not joined**, and shutdown still joins one task, the worker,
through its watcher. Two handles, each awaited in one place, need no tracker, and a tracker
could not say which task ended, how, or when.

**The sender is moved into the state and this scope keeps no clone of it.** §14 describes
`main` dropping its own; not holding one is the same thing enforced by the compiler rather
than remembered, and it is the difference between a drain that can complete and a drain
that is a five-second sleep. The receiver stays here and is one of the values below that
outlive `axum::serve`.

> `let worker = tokio::spawn(`

The delivery worker (background-task-runner technical-spec §10), constructed and spawned
**here and nowhere earlier**.

**The position is the mechanism, and criterion 31 rests on exactly it.** This is the
serve path: `run` returned through `run_subcommand` at the top of this function long
before reaching here, so `migrate up`, `migrate status` and `grant-admin` connect, do
their one job and exit without a worker ever existing. There is no flag, no guard and no
`if command.is_none()` anywhere that switches it off for a subcommand — and there must
not be one, because a guard can be got wrong where a `return` above cannot. A refactor
that hoists this construction toward the configuration block would start a delivery
worker inside every `migrate` run, which is how a deploy's migration step begins sending
mail from a container nobody thinks of as a server.

It is the **second** kind of subscriber to the shutdown watch — the socket tasks are the
first, and the two watchers just below take two more receivers (D112) — and takes its
receiver with `subscribe()` from the sender bound above, so the channel it
watches is the one `shutdown_signal` flips. `run` reads that flag before its first
`select!`, so a worker that loses the race to a signal arriving during boot starts and
stops in microseconds rather than claiming anything.

**Its watcher's `JoinHandle` is kept**, which is what distinguishes this spawn from the
fanout subscriber's above. Both loops' handles go to a [`watch_loop`] just below, and the
subscriber's watcher is detached on purpose: a subscriber has no exit path and nothing to
finish. This one has a claimed message and a settle to write, so shutdown has something to
wait for. The worker's own handle moves into its watcher, and the watcher's handle,
shadowing `worker`, is what [`stop_worker`] below receives.

`db.clone()` and `Arc::clone(&settings)` for the reason every service above does it: both
are `Arc`-backed, so the worker shares this process's one pool and one configuration
rather than opening a second of either. `worker_mail` is the clone taken before the auth
service moved `sender`.

> `tokio::spawn(watch_loop(`

The subscriber's watcher, `task` `realtime_subscriber` (D112). Its handle is dropped here,
which detaches it, for the reason [`watch_loop`] below gives.

> `let worker = tokio::spawn(watch_loop("delivery_worker", worker, shutdown.subscribe()));`

The worker's watcher, `task` `delivery_worker`. Its handle shadows the worker's, so the
`join!` below hands [`stop_worker`] the watcher and not the worker.

Both spawns sit after the worker's and before `AppState` takes the sender, each with its
own `subscribe()`. The channel is made after `AuthService::new`, and making it earlier
would move more lines for nothing: a subscriber that ended in between is still seen,
because a handle keeps its result until it is awaited, so the line is written as soon as
its watcher runs.

> `let state = AppState {`

The router's shared state: the configuration and pool bound above, the cache handle just
built, and the eight `Arc<dyn _>` handles. No mail transport — it went into the auth
service above, because no handler sends mail directly (D15, password-reset technical-spec
§8) — but the SMS client *is* here, for the reason its own line gives. `build` takes the
state by value, so read the address and environment out of it first — both are cheap Copy
fields reached through the `Arc`.

The last three are not services and have no `FromRef`: the concrete registry, the shutdown
sender and the drain sender, all of which only the upgrade route reads, for the reasons
`AppState`'s own field docs give.

> `let shutdown = Arc::clone(&state.shutdown);`

Read out of the state for the same reason `addr` and `env` are: `build` takes it by value.
The watch sender is `Arc`-cloned rather than moved — the state's copy is what keeps the
channel open for every socket, and this one is what the signal handler flips.

> `let worker_grace = Duration::from_secs(state.settings.worker.shutdown_grace_secs);`

The worker's own grace, read beside the sockets' so the two are visibly separate numbers
(background-task-runner technical-spec §12). They are deliberately unrelated and no
startup check compares them: the waits below run **concurrently**, so the process's
shutdown is the longer of the two rather than their sum, and what each has to stay under
is the orchestrator's termination grace — which is not knowable from in here.

> `axum::serve(`

`into_make_service_with_connect_info` rather than the bare router: it is what puts the
peer address into every request's extensions, where `ClientAddr`'s extractor reads it
(`web/startup.rs`). Without it that extractor finds nothing and every rate-limited route,
the six credential endpoints and the five public reads, answers 500 — the rate limiter
would be unreachable on exactly the routes it protects, so this line is load-bearing, not
boilerplate.

> `let (sockets, worker) = tokio::join!(`

The socket drain (§14). `axum::serve` has returned, so the listener is closed and every
in-flight *request* has finished; what may still be running is a socket task, because an
upgraded connection leaves the HTTP machinery the moment the 101 is written and is not an
in-flight request any more.

**Why this can complete at all, which is the one thing worth being sure of.** The wait
ends when the last clone of the completion sender is dropped, so a clone anywhere that
outlives the drain makes it a `shutdown_grace_secs` sleep followed by a false report of
failure. Four places hold one, and the two non-obvious ones were read out of the vendored
sources rather than assumed:

1. **This function.** It never had one: `socket_drain` was moved into `state`, and `state`
   into `startup::build`.
2. **The `AppState` inside the router**, one clone per endpoint plus one per
   `from_fn_with_state` guard (`axum-0.8.9/src/routing/path_router.rs:347-360` clones the
   state into every endpoint at `with_state`). All of them are inside one
   `Arc<RouterInner>`, and that `Arc` is owned by the `make_service` this call was handed —
   which is a **local of `WithGracefulShutdown::run`** (`serve/mod.rs:267-273`). `run`
   awaits `close_tx.closed()` at `:303` and then returns, dropping `make_service` as its
   body completes; the `run` future itself is dropped at the `;` of `self.run().await`
   inside the boxed future at `:346-349`. Either way the router is gone **as this `.await`
   resolves**, not afterwards, so nothing here has to arrange for it.
3. **The per-connection clones axum makes.** `IntoMakeServiceWithConnectInfo::call`
   (`extract/connect_info.rs:128-132`) clones the `Router`, and `Router: Clone` is
   `Arc::clone` of that same `RouterInner` (`routing/mod.rs:72-78`) — so a connection task
   holds a *reference* to the clones in (2) rather than fresh ones, and releases it when
   the task ends. Those tasks are exactly what `close_tx.closed().await` waits for. One
   honest caveat: the task drops `close_rx` at `serve/mod.rs:414` and the connection —
   holding the service — a few instructions later at the end of its block. There is no
   await point between the two, so this is a scheduling hiccup and not a lifetime; the
   timeout below covers it regardless.
4. **Each socket task**, which is the point. It holds its clone until after it has written
   its close frame (`realtime::socket::run`).

So by the time this line runs, (1)–(3) are released and only the socket tasks remain,
which is what makes the wait a measurement of them and not of the runtime's shape.

**The final line of the process is decided by the outcome, not printed over it.** The
drain is a second, independently-failing drain after the HTTP one — and the worker's wait
below is a third — so "shut down cleanly" is only true if every one of them succeeded; an
operator or an alert rule reading that line for "this roll was clean" must not get it for
a roll that cut clients onto a `1006`, or one that abandoned a notice mid-send. That is
why [`drain_sockets`] returns a [`SocketDrain`] and [`stop_worker`] a [`WorkerStop`]
instead of logging their own verdicts: each outcome is a value the caller has to handle
rather than a side effect it can forget to read.

**Concurrently, not in sequence** (background-task-runner technical-spec §10). Two
independent waits, each under its own grace, so total shutdown time is the longer of the
two and not their sum. Awaiting them one after the other would make a deploy's worst case
`realtime.shutdown_grace_secs + worker.shutdown_grace_secs`, which is the number that
would then have to fit inside the orchestrator's termination grace — for no benefit,
since neither wait can help the other finish. `join!` polls both on this task; neither is
cancelled by the other, so a slow drain never shortens the worker's grace.

> `let clean = matches!(sockets, SocketDrain::Complete) && worker == WorkerStop::Stopped;`

**Computed before either line is written**, so no match arm below is in a position to
claim a clean shutdown on the strength of its own half (criterion 27). "Clean" is a
conjunction: the sockets were all told to go away *and* the worker finished the pass it
was in. Either one falling short leaves clients on a `1006` or a notice to be sent again
by a later lease, and an operator reading the last line for "was that roll clean?" must
not be told yes by half of one.

> `WorkerStop::Stopped => {}`

Silent on purpose: `Worker::run` logs "the delivery worker stopped" as its own last
act, and a second line here would report the same event twice in two wordings.

> `WorkerStop::TimedOut => tracing::warn!(`

A WARN and not an ERROR (§14), and worth reading as the statement it is rather than
an apology: **nothing was lost.** A notice this worker had claimed was not settled,
so nothing about it was written; its lease expires and a later pass — on this
instance or another — claims and sends it again. That is the same single recovery
path a `SIGKILL`, an OOM kill or a power loss takes, which is why it is a path that
gets exercised on ordinary deploys instead of one that waits for a disaster. What it
can cost is one notice delivered twice, which is the trade this queue makes on
purpose (§10, criterion 12).

> `WorkerStop::Panicked => tracing::error!(`

The worker's loop isolates each tick in its own task and survives a panic there, so
reaching this arm means the loop *itself* ended abnormally — and with it, delivery
for the rest of this process's life. An ERROR even though the process is on its way
out. If the loop ended while the service was serving, its watcher already wrote
[`watch_loop`]'s line at that moment (D112), and this one says the shutdown found it
ended. If it ended during the grace, shutdown had already been asked for, so this is
the one line that says so. Either way the next roll should be watched.

**No payload, not even behind `%`** (security.md §2 [HARD], §14). A panic message is
arbitrary text from arbitrary depth and a transport panicking over a malformed
address would put that address in it, so the `JoinError` is not rendered here in any
form. The runtime's default hook has already printed it to stderr, where it is the
process's business and not the log's.

> `if let Err(error) = telemetry.shutdown().await {`

The trace flush (observability-stack technical-spec §4.2): after the drains, because
closing a socket closes its `request` span and that queues it, and before the verdict, so
the verdict stays the last line. It is not part of `clean`: a lost trace is not lost work,
and a collector outage must not make every shutdown read as a failed one.

> `if clean {`

The process's last line, and the only one that speaks for the whole shutdown.

## `async fn run_subcommand(command: Command, settings: &config::Settings) -> anyhow::Result<()>`

Reached only when the command line carried a subcommand, so it never falls through
to the server path. It uses the same eager `persistence::connect` the server uses — one
place opens the pool, one place owns the "log the host, never the connection
string" guarantee (security §1). Do not add a log line here that prints
`settings.database.url`; the host-only breadcrumb `persistence::connect` emits is the whole
of what an operator needs.

> `let connection = persistence::connect(&settings.database, None)`

`None` is no statement timeout, whatever `database.statement_timeout_secs` says, and the
line `persistence::connect` writes shows it: `statement_timeout_ms` is 0 (D106,
resource-bounds technical-spec §13.16). The key bounds a statement that serves a request.
One statement of a migration, an index built on a large table or a backfill, can run for
minutes and be working the whole time, and a bound sized for a request would cancel it,
and cancel it again on every retry.

`grant-admin` goes without the timeout for a smaller reason: the connect happens once,
above the `match`, before the command is looked at. Its statements are short, and a person is
watching it run, so one that hangs on a lock is seen and interrupted. The marker in the
source names the way out, which is a connect in each arm (§18 Q6).

> `Command::GrantAdmin { email } => run_grant_admin(&email, connection).await,`

By value, not by reference: the pool handle is consumed into the `Repository` that
`cli::grant_admin` builds, which owns its connection (CLAUDE rule 7). Cloning to
keep a borrow alive here would be a clone to escape the borrow checker, which
code-style §5 names as a design smell — and there is nothing left to borrow it for.

## `async fn run_migration(`

A failure is returned, not swallowed: `main`'s `anyhow::Result` prints the context
chain to stderr and exits non-zero, and because this is reached before the bind, a
failing migration exits without a port ever being opened (technical-spec §10).

> `MigrateAction::Up { steps } => Migrator::up(connection, steps)`

No `--steps` applies every pending migration; SeaORM reads `None` that way.

> `MigrateAction::Down { steps } => Migrator::down(connection, steps.or(Some(1)))`

No `--steps` reverts exactly one (technical-spec §3): passing `None` to
`Migrator::down` would roll the whole schema back, so default to `Some(1)`.

## `async fn run_grant_admin(email: &str, connection: DatabaseConnection) -> anyhow::Result<()>`

The behaviour is [`cli::grant_admin`]'s, in the library, so it is reachable from a test
inside a rolled-back transaction rather than only through a spawned process — the same
arrangement `tests/migrations.rs` has with `Migrator::up` (reference-data-crud
technical-spec §21). What is left here is the half that genuinely belongs to the process:
the wording of the two success messages, and the fact that they go to stdout while a
failure goes to stderr as `main`'s exit code.

Both messages name the address, and they are **distinct**, so an operator can tell
"promoted" from "already was" without checking the database (§21). The address is the
canonical one that was matched, which the outcome carries.

> `GrantAdminOutcome::AlreadyAdministrator { email } => {`

A success, not an error (§21). The command is a bootstrap and recovery tool, most
often run by somebody who does not know the current state — including a deploy
script running it unconditionally — so re-running it has to stay safe. No row was
written, so the account's audit columns still say when it was really last changed.

## `async fn shutdown_signal(shutdown: Arc<watch::Sender<bool>>)`

**It flips the shutdown watch before it returns, and the order is the mechanism** (§14).
`with_graceful_shutdown` polls this future and only begins closing the listener and draining
connections once it resolves, so flipping on the way out is what lets every socket write its
`1001 Going Away` *concurrently* with the HTTP drain. Flipping after `axum::serve` returned
would serialize the two and spend the grace period telling sockets something they could have
been told a whole drain earlier.

[`watch::Sender::send_replace`] rather than `send`: `send` reports an error when there are no
receivers, which is the ordinary state of a process nobody has connected a socket to, and a
`Result` no caller can act on is one more thing to remember to discard. The previous value is
discarded because this is the flag's only writer and it only ever moves one way.

> `shutdown.send_replace(true);`

Before returning. See this function's doc: after would be a different design and a worse
one.

## `async fn drain_sockets(mut drained: mpsc::Receiver<()>, grace: Duration) -> SocketDrain`

`drained` is the receiving end of the completion channel every socket task holds a sender
clone of. Nothing ever sends on it, so the only thing it can report is its own end — `None`,
once the last clone is dropped. The `while` loop is there so that a future slice which *does*
send something cannot have its message read as a completed drain; today it runs zero times.

**The two outcomes are returned rather than logged here**, because they mean opposite things
to whoever is watching a deployment roll: one is every client having been told to reconnect,
the other is an unknown number of clients about to see a `1006` and an orchestrator that may
kill the process before it tidies up. Returning them makes the caller's final line depend on
which happened — a `()` here would let the process log "shut down cleanly" directly under a
warning saying it had not.

Bounded rather than open-ended for the reason §14 gives: the grace has to hold whether or not
clients cooperate. A peer that has stopped reading cannot delay the process past this — each
close write is itself bounded by `realtime::socket`'s `CLOSE_WRITE_TIMEOUT`, which is
deliberately shorter than the smallest sensible grace.

> `match timeout(grace, async { while drained.recv().await.is_some() {} }).await {`

The `Err` arm reads `drained` again while the timeout's future — which borrowed it
mutably — is the scrutinee of this `match`. That is legal and no intermediate binding is
needed to make it so: NLL ends the mutable borrow when the future resolves, not at the end
of the `match`. Checked by compiling exactly this shape rather than assumed, because the
shape looks like the classic scrutinee-temporary borrow error and is not one.

> `Err(_) => SocketDrain::TimedOut {`

`sender_strong_count` is the count of live clones, which is the number of socket tasks
still running — approximately, and the approximation is upward: a task that has just
returned may not have been dropped yet. An approximate number is what an operator
wants here anyway, because the question it answers is "is the grace far too short, or
was one client stuck?".

## `enum SocketDrain`

Two states and no third: either every socket task finished within the grace, or the grace
expired with some number of them still running. There is no "finished with errors", because a
socket task cannot fail — every ending it has is a close code or a log line, which is
`realtime::socket::run`'s whole posture — and the only question left for shutdown is whether
it got to the end of that before the clock ran out.

## `async fn watch_loop(`

One watcher per long-lived task, and the whole of how a loop's early end is logged (D112,
background-loop-alerts technical-spec §2 to §5). `run` spawns two, over the realtime
subscriber and the delivery worker. Each awaits its handle, then asks the shutdown watch the
worker's own question (`stopping()` in `src/utilities/workflows/worker.rs`): is the flag
set, or is no sender left? If neither, it writes one ERROR at once. Either way it returns
what it awaited, unchanged.

**The condition is read after the await, never before.** Read before, it would describe the
moment the watcher started, not the moment the loop ended.

| Path | Flag | Sender | Line |
|---|---|---|---|
| A loop panics, is aborted, or returns while the service serves | unset | held by `AppState` | written at once |
| SIGINT or SIGTERM, then the loop ends | set by `shutdown_signal` | held | none |
| The bind, the router build or `serve` fails | unset | dropped with `run`'s locals on `?`, which closes the channel | none: the worker returns through `stopping()`, and its watcher sees no sender |
| `AuthService::new` fails | | | none: no watcher exists yet |
| Runtime teardown after `main` returns | | | none: tokio drops every task's future without polling it again, the watchers' included |
| `serve` fails while a socket task still holds an `AppState` clone, and a loop really ends before teardown | unset | held by the socket task | written, and true |

**The flag alone is not enough**, because of the third row: the flag is never set there, so
a worker that returned because its channel closed would log a false line on every failed
start. Exporting `stopping()` from the library, rather than repeating its one line here, was
rejected as a public item for one binary caller.

**The result passes through.** The worker's watcher stands where the worker's handle stood,
so [`stop_worker`] still reads the worker's own ending. Rejected: re-raising a panic with
`resume_unwind`, which would end the watcher too; a bool, which loses the kind of ending and
is what code-style §3 asks fallible functions not to return; and an `AppError` variant, which
would need an HTTP mapping for a failure no request can see.

> `let ending = match &result {`

`panicked` for a join error that is a panic, `cancelled` for one that is a cancellation
(exactly one of the two holds), and `returned` for `Ok`. A return is as much a bug as a
panic: the worker returns only through the flag, and the subscriber never returns at all.

> `tracing::error!(`

**One fixed-text ERROR with two fields, and never the payload** (D107, security.md §2
[HARD]). `task` is `delivery_worker` or `realtime_subscriber`, and `ending` is one of the
three above. The `JoinError` is matched on and never rendered, because its `Display` and its
`Debug` both carry the panic payload, and the runtime's default hook has already printed that
to stderr. A panic flag alone was rejected, because it says nothing of a cancellation or a
return, and WARN was too: a loop's end is a bug, and ERROR is the level an operator's
alerting reads.

**The phrase is an interface.** The message begins `a background loop ended before shutdown
was asked for`, on one source line straight after the opening quote, because two readers key
on it: D113's third alert rule matches it in Loki, and `tests/runbook.rs` pins it as `"`
followed by the phrase in `src/main.rs`. Reword it and both have to follow.

**Nothing else happens** (D112). A watcher holds only a receiver, and a receiver cannot send,
so it cannot ask for shutdown: the server keeps serving, readiness is untouched (D20), and
nothing restarts the loop. Exiting as well, a supervisor that restarts the loop, and racing
the loops against `axum::serve` are rejected there, each with the condition that reopens it.
Rejected with them: a `TaskTracker`, which cannot say which task ended, how, or when; a
`JoinSet`, which aborts its tasks when dropped and cannot await a chosen member; a drop guard
inside each loop, which also runs at teardown, cannot tell a cancellation from a drop, and
turns both spawns into wrappers; and polling `is_finished()`, which notices late and costs a
timer.

**Why the subscriber's watcher is detached** (background-loop-alerts technical-spec §13.6).
Awaiting it at shutdown would run out a grace on every shutdown, because the subscriber never
ends, and make every shutdown read as not clean. Aborting it would add a step for a task that
teardown drops anyway. So the shutdown's verdict does not cover the subscriber.

**What an early end leaves running.** A dead worker delivers nothing until the process
restarts; queued notices wait, and the one claimed by the pass that ended is sent again once
its lease expires. A dead subscriber stops other instances' pushes reaching this one, while
this instance's own still reach its sockets, because local delivery comes first. Only an end
is noticed: a loop that is wedged rather than ended writes nothing here.

## `async fn stop_worker(`

`worker` is the handle of the worker's watcher, [`watch_loop`], which returns the worker's
own ending unchanged. [`Worker::run`] ends
only on the shutdown signal, and it ends *between* passes: the signal stops the next claim,
never the send in flight, so what this grace is measuring is one outstanding pass —
a relay conversation bounded by `worker.send_timeout_secs`, plus the settle that records its
outcome.

**The outcome is returned rather than logged here**, for [`drain_sockets`]'s reason and one
more of its own. The caller's last line is a conjunction over both waits (criterion 27), so
a verdict logged in here could only ever be half of it; and the three outcomes below mean
three different things to whoever is watching a deploy — nothing to do, a notice that will
arrive twice, and a worker that had already stopped delivering.

**A grace that expires cancels nothing.** The timeout drops the watcher's `JoinHandle`, and
dropping a handle *detaches* its task rather than aborting it. The watcher still holds the
worker's handle, so the worker keeps running until the runtime goes down with the process,
and an in-flight send that beats the process to the end still settles; if the worker ends
before then, its watcher finds the flag set and writes no line. Abandoning it is safe in
the other direction too: nothing was written for a message that was not settled, so its
lease expires and a later pass sends it again. That is §10's table — the polite death and
the violent one share one recovery mechanism, which is the only reason to trust it.

> `Ok(Ok(Err(_)) | Err(_)) => WorkerStop::Panicked,`

Two join errors meet here: the worker's, passed through by its watcher, and the watcher's
own, which nothing in it is expected to cause. Both are **discarded, not bound and not
logged** (security.md §2 [HARD]): their `Display` and their `Debug` interpolate the panic
payload. The caller logs this arm as fixed text.

## `enum WorkerStop`

Three states, matching the three the specification names. There is no "finished with
errors": a pass that hit the database or a refusing relay is an ordinary outcome the worker
has already logged and recovered from by the time it reaches its next tick, and none of that
is shutdown's business. The only questions left here are whether the loop got to the end of
its pass, and whether it was still a loop.

## `mod tests;`

Two units are under test, and neither is the worker. The first is [`stop_worker`]'s
classification and its bound: what an integration test cannot conveniently arrange is a task
that *never* finishes, and that is precisely the case criterion 26 is about. So each of its
tests spawns the shape of a worker — one that returns, one that never does, one that panics —
wraps it in a watcher whose shutdown flag is already set, and asserts the outcome the
process's last log line is built from. The second is [`watch_loop`]'s line: when it is
written and what it holds, over the same kind of stand-in, read from a log capture each test
installs for its own scope (background-loop-alerts technical-spec §11).

Real (short) durations rather than a paused clock: `tokio`'s time pause needs the `test-util`
feature, which this crate deliberately does not declare (technical-spec §13), and a test that
silently depended on another crate enabling it would be exactly the failure that section
exists to prevent. The waits below are milliseconds.

### `async fn a_worker_that_never_ends_is_abandoned_when_the_grace_expires()`

The task here is `pending`, which is the honest model of the case the criterion names: a
send that never finishes, because the relay accepted the connection and then stopped
reading. No signal, no timeout of its own and no cancellation inside it will end this
task — so if the process exits at all, it is this grace that made it.

Both halves are asserted. That the wait lasted *at least* the grace is what distinguishes
a grace from a poll; that it ended well inside a multiple of it is the criterion itself.

### `async fn a_worker_whose_task_panicked_is_reported_without_its_payload()`

The sentinel in the panic message is the point: `JoinError`'s `Display` and its `Debug`
both interpolate the payload, so a variant that kept the error — or a caller that
formatted it — would put arbitrary text from arbitrary depth into a log line
(security.md §2 \[HARD\], §14). `WorkerStop` is a fieldless enum, so `{outcome:?}` is the
most any caller could render, and this asserts the sentinel is not in it.

The runtime's default hook still prints the panic to this test's stderr. That is the
process's business, not the log's, and silencing it is a global decision no test should
take on behalf of the others in this binary.

### `async fn the_expired_grace_detaches_the_worker_rather_than_cancelling_it()`

This is the difference between "the process stopped waiting" and "the send was aborted
mid-conversation", and §10 rejected the second on purpose: a send abandoned after the
relay may or may not have accepted it is strictly less well informed than one that
finishes. Here the task completes after the grace has expired and reports it on a
channel — which would answer `Err` instead if dropping the `JoinHandle` had aborted the
task, since the sender would have been dropped with it.

### `async fn a_loop_that_panics_before_shutdown_is_logged_at_once_without_its_payload()`

The watcher is awaited in place rather than spawned, so nothing but the watcher runs between
the loop's end and the read of the capture: a line that is there when the await returns was
written at the end, not at some later turn of the runtime. The sender is bound to a name, not
to `_`, here and in every test below that means the channel to stay open. `let (_, rx)` drops
it in that statement, and the watcher would read the closed channel as shutdown asked for and
write nothing (background-loop-alerts technical-spec §11).

The whole capture is searched for the sentinel, not only the line, because the payload
reaches the watcher inside a `JoinError` whose `Display` and `Debug` both carry it: a field
or a second line that rendered the error would leak it as surely as the message would. The
result is asserted to still be the panic, because the watcher stands between the worker and
[`stop_worker`]. One that swallowed it would turn a dead worker's `Panicked` into `Stopped`,
and the shutdown that followed would report itself clean.

### `async fn a_loop_that_is_cancelled_before_shutdown_is_logged_as_cancelled()`

Nothing in `src/` aborts either loop today, so this case is here for the classification:
`ending` reads `is_panic` alone, and a cancellation reported as `panicked` would send whoever
reads the line looking for a panic that never happened. The stand-in never ends on its own,
and its abort handle is taken before its `JoinHandle` moves into the watcher, after which
nothing else can reach it. The name is `realtime_subscriber`, the other loop `run` watches,
so the line is seen to carry the caller's argument rather than a fixed one.

### `async fn a_loop_that_returns_before_shutdown_is_logged_as_returned()`

The result is asserted to be the loop's own `Ok`, unchanged, because that is what
[`stop_worker`] later reads: an early return is logged here once, and the shutdown that
follows reads `Stopped` (background-loop-alerts technical-spec §5). A watcher that turned the
return into an error would have that shutdown report a panic that never happened.

### `async fn a_loop_that_returns_after_the_flag_is_set_writes_no_line()`

This is every ordinary stop: SIGTERM or SIGINT sets the flag, the worker finishes its pass
and returns, and a line here would make every deploy look like a failure. The order is what
the test is about. The watcher must already be waiting on the handle when the flag is set,
or the test cannot tell the condition read after the await from one read before it. One
`yield_now` is enough on `#[tokio::test]`'s single thread, because the runtime runs every
task in its queue until it waits before it polls the test again: the stand-in parks on its
oneshot and the watcher on the handle. The probe that moves the read above the await fails
this test, and that failure is the evidence that the yield did its work.

The sender is held throughout, so the flag is the only half of the condition that holds.
The result is checked before the capture, so the silence belongs to a watcher that saw the
loop return, and not to one that ended some other way.

### `async fn a_loop_that_returns_after_every_sender_has_dropped_writes_no_line()`

The failed start: the bind, the router build or `serve` fails, `run` returns on `?`, and the
sender drops with its locals while the flag was never set. The worker reads the closed
channel through `stopping()` and returns, and its watcher has to read it the same way, or
every failed start would also report a loop that died (background-loop-alerts criterion 7).
The arrangement is the flag test's, with `drop(shutdown)` where that test sets the flag, so
the closed channel is the only half of the condition that holds.

### `async fn a_worker_that_ended_early_is_reported_at_shutdown_without_waiting_out_its_grace()`

Two moments, in the order production meets them: the worker dies while the service serves,
and a shutdown comes later. The watcher is spawned here, as `run` spawns it, so the capture
is polled rather than read once, and the poll is bounded by `AMPLE_GRACE` so that a slow
runner cannot fail it; with the line removed, it is this bound that runs out. The flag is
read once the line is there. A watcher holds only a receiver, so the flag is trivially
unset today, and the assertion pins that the line asks nothing of the service
(background-loop-alerts technical-spec §4).

Then the shutdown. The watcher returned long before it, and a handle keeps its result until
it is awaited, so [`stop_worker`] answers `Panicked` without waiting: an answer inside
`TEST_GRACE` is one that did not wait out the grace. The capture is searched for the
sentinel once more at the end, when it holds everything the watcher wrote.
