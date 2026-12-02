# `src/web/startup.rs`

## `pub struct AppState`

Cheap to clone by construction: an `Arc<Settings>`, a [`RepositoryFactory`] (itself a
single pooled connection handle, D14), and a [`RedisHandle`]. Nothing here is copied —
every field is `Arc`-backed, so a clone bumps a handful of atomics: the redis
`ConnectionManager` cell is as cheap to clone as the pool handle, so handlers can take
`State<AppState>` freely without a cost worth reasoning about.

Fourteen fields: the three infrastructure handles (`settings`, `db`, `cache`), the eight
D15 `Arc<dyn _>` handles (`auth`, `users`, `limiter`, `localization`, `reference_data`,
`uploads`, `sms`, `realtime`), each resolved out of `State` by the handlers that need it
through the [`FromRef`] impls below — so a handler takes only the services it uses and a
unit test substitutes a `mockall` mock — and the three the WebSocket upgrade needs
concretely (`registry`, `shutdown`, `socket_drain`), which have no `FromRef` for the reason
their own docs give.

**There is deliberately no `mail` field.** Spec 2026-07-24-infrastructure-wiring §5 put a
held `MailTransport` here in anticipation of Phase 3's templated send, and that
anticipation was one layer too high: no handler sends mail directly (D15 — handlers call
services), so the send hangs off the *service*. `main.rs` builds the transport at boot
and hands it to `AuthService::new` as an `Arc<dyn IEmailSender>`; the integration harness
hands over a capturing sink instead, and nothing in `src/` chooses between them
(password-reset technical-spec §8). Restoring the field — as `Arc<dyn IEmailSender>` with
its own [`FromRef`] impl — is the right shape on the day a handler has to send a message
with no service in between, and no handler does.

**`sms` below is on the state and `mail` is not, and that is not an inconsistency.** The
argument above is about where a *caller* reaches its sender from, and mail has a caller —
`AuthService` — so the transport goes to it and the state is spared a field nothing reads.
SMS has no caller yet. Until it has one, the registration *is* the seam: it is what proves
the trait, the impl and the configuration line up, and it is the only place the wiring can
be checked from (outbound-notifications technical-spec §8, criterion 27). When the first
caller arrives, the question to ask is mail's — does a service own this send? — and if the
answer is yes, the field moves to that service's constructor and leaves here.

### `pub reference_data: Arc<dyn IReferenceDataService>,`

One field for both postures, not two. The split that would justify a second handle is
made by the `&AdminActor` argument on the write methods rather than by the registry:
possessing the actor is the proof the role check ran, so a public handler holding this
same `Arc` still cannot reach a write (§16 decision 7).

Its impl holds the same [`RepositoryFactory`] and [`RedisHandle`] this state does — one
pool and one connection manager for the process, shared by cloning the handles at
construction — and it is the first service that both reads *through* the cache and
**invalidates** it after a write (§8).

### `pub uploads: Arc<dyn IUploadService>,`

The directory it holds is **not** also a field here. `main.rs` reads
`settings.upload.directory` once, at construction, and hands it over; nothing else in
the process needs it, and a second copy on the state would be a second thing to keep in
step with the one the boot check verified (`src/utilities/file_system/storage.rs`).

### `pub sms: Arc<dyn ISmsSender>,`

It is here anyway because "held, uncalled" is the state the slice deliberately stops in.
The channel is one half of a pair: the password-changed email has a caller, the text
message has none, and §21.1 records why — nobody has answered how a phone number gets
*verified*, and sending a security notice to an unverified number sends it to whoever
typed it. Wiring the client without wiring a send is what keeps that an open question
rather than a shipped mistake.

What the registration buys in the meantime is the thing an unwired module cannot have:
the trait, the [`SmsClient`] impl behind it and the `[sms]` configuration are proven to
line up at boot, every boot, because `main.rs` constructs it before the listener binds
and a mismatch is a build failure or a startup failure rather than a discovery made on
the day someone writes the first caller. The `dead_code` lint stays quiet because `src/`
is a library crate with a thin binary over it, so a `pub` field is reachable by
definition.

[`SmsClient`]: crate::infrastructure::notifications::SmsClient

### `pub realtime: Arc<dyn IRealtimePush>,`

Its implementation is [`RedisFanout`], which wraps a [`ConnectionRegistry`] — **this
instance's** live connections behind a `std::sync::Mutex`, nothing that outlives the
process (§6) — and the process's cache handle. Three consequences worth stating where
somebody reading the state will see them:

- **A push through this handle reaches the other replicas.** It is delivered to this
  instance's connections first and synchronously, then published on one Redis channel that
  every instance subscribes to, so an account connected elsewhere is reached there (§11,
  §11.1). The registry alone is per instance and is no longer what this field holds; it is
  reached through the fanout. That the field is typed as the trait rather than as either
  concrete type is what let that composition change without touching this file's shape.
- **The cross-instance half is best-effort and the local half does not depend on it.** An
  unreachable Redis costs a log line and the other replicas' copy of the push; connections
  held here are unaffected (criterion 16).
- **It is not a dependency `/health/ready` can probe** (D20, §13). There is nothing to
  ping: an empty registry is the correct state of a freshly started instance, and a
  readiness row that went red because nobody had connected yet would take an instance out
  of rotation for being new. The fanout's subscriber is not a readiness input either, for
  the reasons its module doc gives — Redis is already one.

[`RedisFanout`]: crate::utilities::realtime::RedisFanout

### `pub registry: Arc<ConnectionRegistry>,`

One caller: `controllers::ws::ws`, which registers a connection before completing the
handshake (so the cap refusal can be a 429) and hands the registry itself to
`realtime::socket::run` for the deregistration on the way out.

**Why not through `realtime` above.** `register` and `deregister` are deliberately not
on [`IRealtimePush`] (realtime-websocket-push technical-spec §7): that trait is a *push*
seam, and a service pushing a message has no business admitting or removing connections.
Widening it to give the upgrade route one field instead of two would put connection
lifecycle in reach of every caller that only wanted to send something.

**Why not a `FromRef` seam either.** The upgrade route is the only consumer and it
already takes the whole `State<AppState>` — it needs the settings for the socket's
limits and the state itself for `authenticate_carried_token`. A `FromRef` for a
concrete type also buys none of what the `Arc<dyn _>` ones buy: there is no mock to
substitute, because the real registry opens nothing.

### `pub shutdown: Arc<watch::Sender<bool>>,`

Created at boot in `main.rs` and read by every socket task, which closes its connection
with `1001 Going Away` when the value flips, instead of being killed mid-frame when the
runtime stops. The upgrade route takes a [`watch::Receiver`] from it per connection.

**The sender is what lives here, not a receiver**, and the reason is a failure mode
rather than convenience: `socket::run` treats a channel whose sender has been dropped as
a shutdown that has already begun, so a state holding only a receiver would make every
socket close immediately the moment the last sender went out of scope — which in a test
fixture is roughly always. Holding the sender makes the state itself the thing that
keeps the channel alive, and `subscribe()` costs nothing.

`main.rs`'s `shutdown_signal` flips it **before it returns**, which is to say before
`axum::serve` begins its own HTTP drain, so the close frames are written concurrently
with that drain rather than queued behind it (§14). What waits for them afterwards is
[`AppState::socket_drain`] below.

### `pub socket_drain: mpsc::Sender<()>,`

**Nothing is ever sent on it.** The only event it carries is its own end: `main.rs` holds
the receiver, and [`mpsc::Receiver::recv`] answers `None` exactly when the last clone of
this sender is dropped. Every socket task takes a clone at the upgrade and holds it until
it has written its `1001` and returned, so that `None` *is* the statement "no socket task
is still running" — there is no counter to keep in step and no completion to report,
because a task that failed to report would have had to fail to end.
`tokio_util::task::TaskTracker` does the same job in one line and is deliberately not a
new dependency for a nine-line idiom `tokio` already supports (§14).

The consequence for anybody adding a clone: **whoever holds one holds the drain open.**
This one is released when the router is dropped, and the router is dropped by
`axum::serve(…).await` *returning* rather than by anything `main.rs` does — the whole of
that argument, with the vendored line numbers it rests on, is at the drain call in
`main.rs`, because that is where being wrong about it turns a drain into a sleep followed
by a false report. A clone parked in a `static`, a background task or a detached service
would do exactly that, and nothing here would catch it.

No [`FromRef`], for [`AppState::registry`]'s reason: the upgrade route is the only reader
and it already holds the whole state. The type is deliberately not `Arc`-wrapped — a
`Sender` is already a cheap handle onto a shared channel, and an `Arc<Sender>` would make
"one clone per socket task" mean one clone of a *pointer*, which counts nothing.

## `impl FromRef<AppState> for Arc<dyn ILocalizationService>`

Resolved by `GET /api/languages` and `GET /api/resources/{lang}`, both mounted on the
**public** surface in [`build`] rather than through [`guarded`], for the reason the comment
at their mounting gives (db-driven-i18n technical-spec §12).

## `impl FromRef<AppState> for Arc<dyn IReferenceDataService>`

Resolved by four routes with two different authorization postures: `GET /api/lookups/{type}`
on the **public** surface in [`build`], and the three administrator writes mounted through
[`admin_guarded`]. That one handle serves both is deliberate — the guard on the write side is
the `&AdminActor` argument the service methods take, not a narrower state field.

## `impl FromRef<AppState> for Arc<dyn IUploadService>`

Resolved by the one route in that slice, `POST /api/uploads`, mounted through [`guarded`]:
any authenticated account may upload, and the guard is what makes `created_by` — the row's
owner — a real account id on every path rather than the `""` an unauthenticated writer
would leave (file-upload technical-spec §3).

## `impl FromRef<AppState> for Arc<dyn ISmsSender>`

D15's registration is a pair: an `Arc<dyn _>` on the state and a `FromRef` that hands it to
whoever asks. Landing the field without the impl would leave the pattern half-applied and
make the first caller's diff two changes in two files instead of one line in a handler, so
the pair lands together (outbound-notifications technical-spec §8, criterion 27).

**Nothing resolves it**, and a `State<Arc<dyn ISmsSender>>` extractor is very probably not
how the first caller will reach it either — [`AppState::sms`]'s doc explains that the send
most likely belongs to a service, in which case this impl is deleted rather than used. It
costs three lines to keep the shape uniform until that is decided.

## `impl FromRef<AppState> for Arc<dyn IRealtimePush>`

**The first caller is a service, not a handler** — `AuthService::reset_password`, which
pushes `session.revoked` and then closes the account's connections with `4001` so that the
password-changed email's "every session was signed out" stays true once sockets exist. That
caller reaches the trait through its own constructor, as the mail sender does; this impl is
what the upgrade route and any later handler-level push resolve through.

## `pub struct PasswordResetFloor(pub Duration);`

A named `Copy` newtype rather than a bare `Duration` so the value cannot be confused at a
call site with any other span, and rather than a `FromRef<AppState> for Arc<Settings>` so
the two unauthenticated reset handlers reach exactly the one number they need and not the
JWT signing key beside it. It is also what lets their unit tests drive the floor directly
— `State(PasswordResetFloor(…))` — instead of assembling a whole [`Settings`] literal to
change one field.

Converted here rather than in the handler because the setting is a `u32` count of
milliseconds and the handler wants a [`Duration`]: one total, lossless `u64::from`
conversion, in the one place that knows which setting it came from.

## `pub struct UploadsEnabled(pub bool);`

The same shape as [`PasswordResetFloor`], for the same reason: `controllers::uploads::upload`
reaches the one boolean it needs, and its unit tests drive it directly —
`State(UploadsEnabled(false))` — where taking `State<AppState>`, as the documentation handlers
do for `docs.enabled`, would have every unit call build a whole state (resource-bounds
technical-spec §13.1).

The handler reads it on every request and the route is mounted either way (D104). It is not a
check in `UploadService::store`, which runs after the body is buffered; not a `route_layer`,
which would be a second mechanism for switching a surface off; and not a route left unmounted
when off, because the router, every census and the body-limit matrix would then differ by
configuration. Because the handler sits inside [`guarded`], a caller with no credential gets
the same 401 with uploads on or off, and so cannot tell which this deployment is (the same
spec's §13.2).

## `pub fn build(state: AppState) -> Result<Router, ConfigError>`

> `.expose_headers([REQUEST_ID]);`

The request id is stamped on every response (correlation-ids technical-spec §3), and a
browser on another origin can read none of it unless it is named here: without this
line the one client the header exists for — the SPA, quoting it in a bug report — is
the one client that cannot see it. **tower-http 0.7 sends this header on every
non-preflight response, not only on those to an allowed `Origin`**: the value is
computed from the request's parts alone
(`tower-http-0.7.0/src/cors/expose_headers.rs:49`, added unconditionally in the
non-`OPTIONS` arm at `cors/mod.rs:727-729`), the same way the `vary: origin` beside it
already is. So it is a constant on the wire, which is why the header snapshots in the
suites show it, and it discloses nothing the id header itself does not.

> `let trace = TraceLayer::new_for_http()`

The access log. Both halves are raised to INFO from tower-http's DEBUG
default: at DEBUG they are invisible at any sane production log level, which
makes the layer decoration rather than observability. The span ([`RequestSpan`]) carries
the method, path, request id and matched route template, the response event carries the
status and latency — one needs the other to be worth reading, and `route` with `status` is
the whole of the error-rate half (correlation-ids technical-spec §7). It sits *inside*
[`correlate`] on both stacks, so by the time the span is made the request already
carries its [`RequestId`] in its extensions (correlation-ids technical-spec §3, §5).

> `let prefix = ServiceBuilder::new()`

The layers every response passes, written once (edge-hardening technical-spec §6).
ServiceBuilder applies top to bottom: the first layer is the outermost, so
tracing sees every request including the ones later layers reject.

```text
request ─►  correlate                      D77: the first layer on both stacks
            X-Content-Type-Options         only if the response has none
            Referrer-Policy                only if the response has none
            Strict-Transport-Security      only if the response has none
            trace                          the span and the access line
            CORS
            catch-panic                    a panic further in becomes a 500 here (D80)
            ── the prefix ends here. The socket stack is exactly the prefix. ──
            timeout                        every other route, innermost
            the route, or the fallback
```

**Why one prefix.** The two stacks were two lists that repeated three layers, and with the
three header layers and the catch layer they would repeat seven, each a line `/ws`'s list
could lose while the other kept it. The catch layer is the one whose loss there nothing
would notice: no test makes the `/ws` handler panic. Built once, the socket stack has every
layer of the prefix by construction, and the whole of the difference between the two is the
one layer `middleware` appends below.

**The request id is outside even that**, and on both stacks, because an id layer only
stamps what comes back *through* it (correlation-ids technical-spec §3). Several of the
responses a caller most needs to quote are manufactured by layers rather than handlers:
the timeout's 408 (a fresh response built when the inner future is dropped), the
re-enveloped 413 from [`envelope_payload_too_large`] (a new `AppError::PayloadTooLarge`
response that discards whatever headers the limit's refusal had), CORS's own preflight
answer, the public-read 429 from [`limit_public_read`], and the 500 [`panicked`] makes of a
panic — and the fallback's 404 is a handler that only `Router::layer`, never
`route_layer`, reaches. Every one of them is
produced inside [`correlate`], so every one of them carries the header; a request id
placed anywhere further in would miss whichever of them was produced outside it, silently.
It is also why the id exists before the span does, so the access log can carry it. The one
response it cannot reach is one hyper refuses before routing, which never enters this stack.

**`RequestBodyLimitLayer` is deliberately not here** (file-upload technical-spec §4). It
used to be, one layer below the timeout, and applied to the whole router — which made it
the outermost body limit in the process and therefore the *only* one that could ever fire:
an inner limit only tightens, so a 5 MiB limit on an upload route under a global 1 MiB
would produce a route that still refuses at 1 MiB and a config setting that does nothing.
The limit now sits at each surface's mounting, the same way authorization already does;
[`bounded`] is that mounting and its doc carries the rest of the argument.

> `.layer(SetResponseHeaderLayer::if_not_present(`

Three of them, directly inside [`correlate`] and outside everything else: [`NOSNIFF`],
[`NO_REFERRER`] and [`HSTS_ONE_YEAR`], each under its header's name (edge-hardening
technical-spec §7, D102; security §8 asks for the three "via `tower-http`"). Each sets its
header on the way back out, so **every response the router produces carries all three**: a
handler's, the fallback's 404, a method router's 405, the timeout's 408, the public-read
429, the re-enveloped 413, the 500 a caught panic becomes, CORS's own preflight answer —
CORS answers those itself, inside these layers — and both answers `/ws` gives without an
upgrade, which pass the same prefix as `socket_middleware`.

**`if_not_present`**: a response that already carries the header keeps its own and gets no
second one. One response does — the documentation page sets its own `nosniff`
(`controllers::docs::page`) — and it still answers with exactly one. Nothing here sets a
`Content-Security-Policy`: the page's is the only one in the tree, and no other response
gets one.

**Constants, not settings.** A browser ignores `Strict-Transport-Security` over plain HTTP,
so no environment needs a different value and development needs no switch. What would
reopen that is a deployment that must serve plain HTTP to browsers (D102).

**What they do not cover:** a response the application does not produce. That is what hyper
answers to a malformed request before routing, and whatever a proxy in front of the process
answers itself, the deploy design's nginx and its error pages included. Those carry none of
the three.

> `.layer(CatchPanicLayer::custom(panicked));`

The last layer of the prefix, so the socket stack ends in it and `middleware` has only the
timeout inside it (edge-hardening technical-spec §6, §8, D80). A panic raised further in —
in a handler, an extractor, a guard, [`limit_public_read`] — stops here and is answered by
[`panicked`], whether it was raised when the inner service was called or when its future
was polled (`tower-http-0.7.0/src/catch_panic.rs:202-217`, `:254-282`). Uncaught, it would
unwind out through every layer into the connection's task: the client would get a closed
connection and no id to quote, and the log no access line.

**Why inside trace.** tower-http's trace future writes the access line only in its `Ok`
arm, after the inner poll has returned (`tower-http-0.7.0/src/trace/future.rs:52-116`). A
panic that unwinds through that poll writes none. So a catch layer *outside* trace, where
the correlation-ids spec §9 sketched it, would answer the client and still leave the
request out of the 5xx count. Caught inside, the panic is an ordinary 500 by the time trace
sees it, and D78's division counts it.

**Why inside CORS and the header layers.** The 500 leaves through them, so it carries
`Access-Control-Allow-Origin` for an allowed origin, without which a browser client could
not read it, and the three headers and the request id.

**On the socket stack** it covers the handshake: what `/ws` does before the upgrade. The
socket's own task is spawned by the upgrade and is outside it ([`panicked`]'s list).

**It changes the response body's type**, to tower-http's boxed `UnsyncBoxBody<Bytes,
BoxError>`, and that is why its place is not free. CORS and the timeout each need a body
that is `Default` (`cors/mod.rs:688`, `timeout/service.rs:102`): the boxed one is
(`body.rs:95-104`), and the timeout sits inside this layer and still sees axum's own. The
bounds hold in this order as §6 wrote them. One that fails after a change here is a reason
to stop, not to reorder: the order is what the three paragraphs above promise.

> `let middleware = prefix.clone().layer(TimeoutLayer::with_status_code(`

Every surface but the socket's: the prefix with the timeout appended, and
`ServiceBuilder::layer` appends innermost. So the 408 — a fresh response the timeout builds
when it drops the inner future — is made inside the catch layer, CORS, the access log, the
three headers and the id, and leaves through all of them. `tests/request_timeout.rs` reads
the id and the three headers off the four bounded surfaces' response heads.

**Cloned rather than shared**, because a tower `Layer` is applied by value and each of the
two mountings takes one. Every layer in the prefix is `Clone` by design — that is how tower
expects a layer to be reused, and it is what `Router::layer` already does internally,
cloning the layer once per endpoint it wraps
(`axum-0.8.9/src/routing/path_router.rs:293-299`) — so a clone is the same layer and not a
second one with its own state: `TraceLayer` holds a span maker and two levels, `CorsLayer`
holds the parsed header values, each header layer holds a name and a value, and the id
layer and the catch layer each hold a function. None carries anything per-request that two
copies could disagree about.

> `let socket_middleware = prefix;`

The socket surface's stack is the prefix and nothing else: deliberately no timeout
(realtime-websocket-push technical-spec §12), and ending in the catch layer because the
prefix does. The id layer is first here for the reason it
is first in `middleware`: the handshake's 101 and its 401 are what a caller quotes when a
socket will not open, and nothing outside this stack sees them (correlation-ids
technical-spec §3). Where it is *applied*, and why that is not here, is the merge at the end
of [`build`]: a stack is half of this change and the ordering is the half that matters.

> `let protected = Router::new().route(`

Deny-by-default routing (technical-spec §10, security §9 — the answered OQ 3 is the
structural public/protected split, not a per-handler guard).

Every route below is on the PUBLIC surface, declared explicitly. [CRITICAL]
`/health` and `/health/ready` MUST stay public — an orchestrator probe carries no
token, so guarding them would fail every readiness check and pull a healthy instance
out of rotation.

The SOCKET surface is the fifth and the odd one out, and both halves of its oddity are
stated at its own mounting below rather than here: `/ws` is **authenticated and
user-bound** (realtime-websocket-push technical-spec §2, §4) yet is *not* mounted through
[`guarded`], and it is the one surface merged after the middleware. The guard reads the
`Authorization` header and nothing else, and a browser's `WebSocket` constructor cannot set
request headers — so a guard in front of this route would refuse every SPA client before
the handler ran, on a credential the client had in fact sent, in the only carrier it has
(the subprotocol offer, §2). The route authenticates itself instead, through the same
verify-then-load the guard uses. That makes it the one authenticated route outside the
guarded surface, and it is not an exception to deny-by-default so much as the same rule
enforced one layer in: `controllers::ws::ws` refuses before it registers anything, and the
upgrade is bound to the *verified token's* subject rather than to anything the client named.

The PROTECTED surface holds `/api/users/me` (GET + PUT), mounted through [`guarded`]
so `require_authenticated` runs ahead of both handlers and a request reaches them only
with a verified `CurrentUser` in its extensions (technical-spec §10). Deny-by-default
holds because the only way an authenticated endpoint enters the tree is through
[`guarded`]: a protected route mounted straight onto the public tree below would be a
visibly guard-less `.route(...)` — a review finding, not a silent hole. `guarded`
requires a non-empty router (axum rejects a `route_layer` over zero routes), which the
profile sub-router now satisfies.

The ADMINISTRATOR surface is the third and newest, mounted through [`admin_guarded`]
(reference-data-crud technical-spec §9, §13; security §4 [HARD]). That helper applies
`require_role(Admin)` and then hands the result to [`guarded`], which — because axum runs
the *later* `route_layer` as the *outer* one — puts `require_authenticated` **outside**
the role check: authentication runs first, so an anonymous request is 401 and only an
authenticated non-administrator reaches the role layer and gets 403. **Composed the other
way round the router still type-checks** and the only symptom is a 500 where a 401 belongs,
which is precisely why the ordering is written once inside the helper and never re-derived
here. This call site passes a sub-router and orders nothing.

Every administrator route lives under `/api/admin/` and in this one sub-router, for the
three reasons §13 gives — chiefly that "show me every route requiring an administrator" is
then a prefix search, and that it keeps `GET /api/admin/resource-keys` from colliding with
the public `GET /api/resources/{lang}` the way the .NET reference's two `Resources` routes
do. The guard is at the mounting, so a write added to the public list below is a visibly
guard-less `.route(...)` rather than a silent hole; the `AdminActor` each handler elevates
is the second, non-redundant enforcement point (§9) and protects the *operation* even from
callers that are not routes.

The language writes join that same sub-router, addressed by the immutable `code` rather than
by an id (§14, §16 decisions 4 and 5), so no language id ever reaches the wire. There is
deliberately **no** administrator language list and no single-language `GET`: the public
`GET /api/languages` below already carries every editable field, and a second list differing
only in its guard would be two shapes to keep in step for no new information. Promotion to
default is its own route rather than a flag on the edit body (§16 decision 3) — it writes two
rows in one transaction, and a `PUT .../default` says that where a boolean on a rename would
hide it.

The four resource-key routes complete the group and are the first with **no public half at
all** — including the read, which is administrator-only and, alone among this slice's reads,
uncached (§5): its whole purpose is to show the current state to somebody about to change it.
It is also the application's first paged endpoint and its first query-string endpoint, which
is why `controllers::validated_query` arrives with it. They are addressed by **id** rather than by
the key's spelling (§14, §16 decision 5): a key's spelling is immutable, so it *could* have
been the address, but a key is arbitrary text and may hold characters with no business in a
path segment.

**There is no route that edits a key's spelling**, and the absence is a schema fact rather
than a gap: `resource_keys` has no update columns (§3), so `Repository::update` on one would
stamp `updated_on` and `updated_by` and change nothing else — a rename endpoint would be an
endpoint that appears to work. A mis-spelled key is a retire plus a create, which is why the
write is `PUT /api/admin/resource-keys/{id}/values` and says in the path exactly what it
replaces.

The two-route split on `{id}` is deliberate rather than the axum-idiomatic single
`.route("/api/admin/resource-keys/{id}", put(…).delete(…))`: the `PUT` lives one segment
deeper, so an unmatched `PUT /api/admin/resource-keys/{id}` is a 405 on a real path rather
than a rename that silently 404s.

> `let uploads = Router::new().route("/api/uploads", post(controllers::uploads::upload));`

The one upload route, in its own sub-router rather than beside `/api/users/me` in
`protected`, even though both are mounted through the same [`guarded`] (file-upload
technical-spec §3, §4). The split is what carries the *limit*: this surface is bounded by
`upload.max_bytes` and the profile surface by `server.max_body_bytes`, and a route cannot
pick up the wrong one because a router carries exactly one.

> `let public = Router::new()`

Every route below is on the PUBLIC surface, in its own sub-router for the same reason
`protected`, `admin` and `uploads` are in theirs: [`bounded`] is applied per surface, and a
surface is a router. This list was a bare sequence of `.route(...)` calls on the assembled
tree until file-upload technical-spec §4 moved the body limit off the global stack; the
routes and their reasoning are unchanged. The limited public reads — three catalogue reads
and two documentation reads — are on this same surface and are declared in `public_reads`
just below rather than here, because they carry a layer these do not — they are merged
back in at the mounting, inside [`bounded`]. Five in total, then: `/api/languages`,
`/api/resources/{lang}` and `/api/lookups/{type}`, plus `/openapi.json` and `/docs`.

> `.route("/api/auth/register", post(controllers::auth::register))`

The credential endpoints are public by design (technical-spec §10; password-reset
technical-spec §10): register and sign-in have no caller yet, refresh authenticates
by the token in its body rather than a bearer, sign-out (`/api/auth/logout`, mounted
after refresh) does the same because an idle tab's access token has usually expired
(session-revocation technical-spec §13.10), and the two password-reset endpoints
exist precisely for a person who *cannot* sign in and therefore holds no bearer
token at all. Each resolves `Arc<dyn IAuthService>` and `Arc<dyn IRateLimiter>` out
of the state by `FromRef`; the two reset handlers additionally resolve
`PasswordResetFloor`.

Public does not mean unthrottled: all six enforce the rate limit *inside* the
handler rather than through a layer here (D22, technical-spec §13). A layer runs
before the body is parsed and so cannot see the submitted email, which security §9
[HARD] requires sign-in to be keyed on alongside the source — and which the
per-recipient mailbomb limit on `forgot-password` needs just as much (D33). So the
limit cannot live in this stack without dropping two thirds of it. The cost is that
a new credential endpoint is not throttled by construction the way a protected route
is guarded by construction: adding one means adding its `check_source` call and its
`Endpoint` variant.

**The public reads below — three catalogue reads and two documentation reads — are
limited by a layer, and that is not the two limits disagreeing.** D29 draws the line
this paragraph is one side of: the per-source key is derivable from the connection and
could be a layer; the per-account key is not, because the account identity is in the
body. A credential endpoint has both dimensions and so keeps its limit in the handler;
a catalogue or documentation read has only the source, so its limit goes where
[`guarded`] goes — at the mounting, through [`public_read_limited`] (public-read
technical-spec §3, D72; openapi-document technical-spec §5). The source has since become
the client address ([`ClientAddr`], D101): the connection's peer, or one header a listed
proxy sent. That is still nothing a layer cannot see.

`forgot-password` answers **202 with an empty body** and `reset-password` **204
with an empty body**, on every outcome the client is allowed to distinguish. That
is not a stub: an empty body is the strongest form of the criterion that a
registered and an unregistered address are indistinguishable, because no field can
vary between the two branches when there are no fields (password-reset
technical-spec §9, §10). Adding a response DTO to either reopens that question.

> `let public_reads = Router::new()`

The limited public reads — the three catalogue reads and the two documentation reads — in a
sub-router of their own so that [`public_read_limited`] can be applied to exactly them and
to nothing else (public-read technical-spec §3, §4). The three catalogue reads were three
more `.route(…)` calls on `public` until that slice; the routes, their handlers and the
reason they are public are unchanged, and the sub-router is merged back into `public` at
the mounting below — *before* [`bounded`], so the counter sits inside the body limit and an
oversized body is still a 413 that never reaches it. The surface count is unchanged too:
this is one surface's routes grouped for a layer, not a sixth surface.

**Five public reads here — three catalogue and two documentation — and all five are
mounted.** `GET /openapi.json` serves the document and `GET /docs` serves the one page
that renders it (openapi-document technical-spec §5, §7, spec criteria 13, 16-30). The
page exists because D74 narrowed D10 — "no static file serving, no `index.html` fallback"
— to admit *exactly one* self-contained documentation page, a count rather than a
capability: a second HTML route here supersedes that entry rather than riding on it.

**They are limited, per source, on one bucket across all of them, and the limit fails
open** (D72). `rl:pub:{ip}` is charged once per matched request by [`limit_public_read`]
— including a request whose segment the handler would refuse and a request whose method
the route does not accept, because a `route_layer` wraps the method router — and an
unreachable counter store **admits** ([`IRateLimiter::admits_public_read`], D37). That is
the opposite of the credential limiter one block up, deliberately: a Redis outage that
refused these reads would leave the login screen with no words on it while the database
it was protecting sat idle (D22's own scope sentence, technical-spec §2).

What the budget does and does not bound, since the old comment here named the exposure
and the fix. A caller cycling through language codes that do not exist misses the cache
every time — §5 defines two cache keys and neither holds a negative answer, so each such
request costs one indexed query returning nothing — and *that* caller is now bounded: one
source gets the configured budget per window, ten misses a second at the committed
defaults, where before it got as many as it could send. What a flat per-source window
does **not** bound is the same load spread across many sources each under budget. Nothing
has observed that, and when it is observed the fix is the one this comment has always
named — a short-TTL absent marker under the resource key in `LocalizationService` — which
is that slice's decision and touches nothing here (public-read technical-spec §9).

The two localization reads are public by design (db-driven-i18n technical-spec §12), and
the reason is the whole point of that slice: the SPA has to render its login screen in
the visitor's language, and **a visitor at the login screen has no credential by
construction**. Requiring a bearer token to fetch the string for the word "Password" is a
circular dependency. That is the same shape as `/api/auth/login` above being public, so
they are public for the same reason rather than [`guarded`]: neither handler takes a
`CurrentUser`, there is no session to thread, and there is nothing here to authorise —
two reads of content whose whole purpose is to be readable before sign-in. Each resolves
`Arc<dyn ILocalizationService>` out of the state by `FromRef`.

`/api/resources/{lang}` validates its path segment into a `LanguageCode` in the handler,
ahead of the service call (§11, security §5 [HARD]). That check cannot move into this
stack even though the route is unauthenticated: the segment is interpolated into a Redis
key, and a layer out here would have to know a key space it has no business knowing to
know what to reject. The rate limit could and did, because its key is derived from the
connection and from nothing the request carries.

> `.route("/api/lookups/{type}", get(controllers::lookups::lookups))`

The reference-data category read is public for the same reason and joins the same
sub-router (reference-data-crud technical-spec §13): the SPA renders dropdowns backed
by lookups — a country list, a document-type list — on screens a visitor reaches
before signing in, and the registration form is one of them, so requiring a bearer
token to populate a `<select>` on the sign-up screen is the same circular dependency.
It validates its path segment into a `LookupType` in the handler ahead of the service
call, for the reason `/api/resources/{lang}` does: the segment is interpolated into a
Redis key. Unlike that route, an unknown category here is **200 `[]`, not 404** — a
language is a row, a category is a filter (§16 decision 1) — and the empty answer is
cached, so the exposure a limitless public read leaves open is bounded by the TTL
rather than by a miss per request, and by the same budget as the two above. The three
administrator writes over the same service are mounted below, not here.

> `.route("/openapi.json", get(controllers::docs::openapi_json))`

The first documentation read, on this sub-router for the three reasons that decided
its class (openapi-document technical-spec §5). It is **public or off, never by role**:
a browser navigation carries no `Authorization` header and D23 forbids the cookie
that would be the only other way, so `docs.enabled` is the switch and `false` is a
404 from a route that stays mounted — the handler's own
[`AppError::NotFound`](crate::core::settings::error::AppError), which is the value
[`controllers::not_found`] returns, so the two 404s are one implementation rather than
two that have to be kept matching. It is **limited** like its neighbours even though
it is the cheapest read in the tree and touches no store: `UNLIMITED_BY_DECISION`
holds `/health`, `/health/ready` and `/ws`, each excused by a reason a documentation
read does not have, and every route added to that list is another line security §12's
checklist is unmet by. And it is **not** under `/api/`: it describes the API rather
than being a resource of it, `/health` being the precedent for a root path that is
not the domain. Charged before the handler like everything else here, so a disabled
document still spends a unit of budget on its way to the 404.

> `.route("/docs", get(controllers::docs::page));`

The second documentation read: the page that renders the document above for a
person (openapi-document technical-spec §7). Everything said of its neighbour holds
of it — public or off, never by role; a 404 from a route that stays mounted; charged
before the handler — and it is on this sub-router for the same three reasons. What is
its own: it is the **one** response in this tree that is HTML rather than JSON, which
is the whole of the exception D74 made to D10, written there as a count rather than
as a capability. There is no asset directory behind it, no static-file layer, no
fallback and no second page, and the handler sets the content security policy that
governs it — one response needing a policy is not a reason to put one on every JSON
response in the tree. The `nosniff` it also sets is no longer its alone: every response
carries one (D102), and the page's own stands where the router's would have gone. One
page load spends **two** units of the source's
budget: this route, and the `/openapi.json` the renderer then fetches to have
anything to show.

> `let socket = Router::new().route("/ws", get(controllers::ws::ws));`

The SOCKET surface: one route, its own router, and the only one of the five that does not
pass under `middleware` (realtime-websocket-push technical-spec §12).

**Why it is a surface at all.** Not because the timeout would kill the socket — it would
not, and that claim was checked rather than remembered. `TimeoutLayer` bounds the
*response future*: tower-http creates the `Sleep` in `Timeout::call` and drops it with the
future the moment the inner service yields a response
(`tower-http-0.7.0/src/timeout/service.rs:113-148`). Nothing else in that module reaches
further: its other two layers wrap the body in a `TimeoutBody` and bound the gap between
body frames, and after a 101 no body flows through them at all. And
`WebSocketUpgrade::on_upgrade` `tokio::spawn`s the socket task and returns the 101
synchronously (`axum-0.8.9/src/extract/ws.rs:347-391`), so an upgraded connection is off
the clock in microseconds and outlives `server.request_timeout_secs` either way.
What *is* on the clock is this handler's pre-upgrade work, and that is a database read:
`authenticate_carried_token` runs before `on_upgrade` (`controllers/ws.rs`), so under the shared
stack a handshake whose account lookup outran the timeout answered 408. Moving the route
out removes that deadline, and **that is a cost this change accepts, not a benefit it
buys**: a wedged query on this one route holds its pool connection until it returns, where
every other route drops the future at `request_timeout_secs`. The blast radius is the
pool's size and `acquire_timeout` (`src/infrastructure/persistence/context/pool.rs`) rather than unbounded, and the
instrument that would close it — a deadline around the pre-upgrade work, answering
something other than 408, because `AppError` has no timeout variant — is an error-taxonomy
decision for the spec rather than a rider on a routing change. §12's 2026-08-04 amendment
records it as open.

What the move buys is structural, and that is the durable half: a route whose unit of work
is a connection rather than a request stops sitting under middleware that assumes the
opposite, so the *next* per-request layer added to `middleware` — a response-body timeout,
a concurrency limit, a compression layer — does not silently acquire a socket-shaped
exception nobody thought to look for. There is no per-route way to opt out of a layer
applied to an assembled router — a layer wraps what is already there — so the only way out
is to enter the tree after it. `controllers/ws.rs`'s doc and D21 both named this move before
there was a socket to move; this is it, on the narrower ground.

**Why it has no `bounded(…)`, stated where D49's reader will count surfaces.** D49 fixed
one request-body limit per routing surface, and this surface's answer is that its limit is
not a body limit. A WebSocket handshake is a `GET` that carries no body and whose 101
response ends the HTTP exchange. `RequestBodyLimitLayer` would still *fire* here if it were
applied — it reads the declared `Content-Length` and refuses before it ever calls the inner
service (`tower-http-0.7.0/src/limit/service.rs:48-55`), which is why the `GET`-only
`/health` answers 413 rather than 405 to an oversized `POST` — but it would have nothing to
protect: there is no body to buffer, and `WebSocketUpgrade` is a `FromRequestParts`
extractor (`axum-0.8.9/src/extract/ws.rs:443`), so axum's own `DefaultBodyLimit` is the one
that genuinely has nothing to act on. What
an attacker can actually make this process buffer arrives *after* the upgrade, one frame at
a time, and the equivalent limit is the inbound frame cap in §9: `controllers::ws`'s
`MAX_TRANSPORT_FRAME_BYTES` on both of axum's knobs, bounding tungstenite's allocation, over
`realtime::socket`'s own application-level cap that closes with `1009`. So the count is five
surfaces and five limits; only this one's is measured in frames rather than in a
`Content-Length`.

The route is `GET`-only, so a `POST` here is the method router's 405 rather than the 413
every bounded surface answers with — the one visible difference this decision makes to a
caller that is not opening a socket.

> `Ok(Router::new()`

Five surfaces, five mountings, four body limits — three of them the same number
(file-upload technical-spec §4). Four sub-routers are wrapped by [`bounded`], which is the
only place `RequestBodyLimitLayer` appears; a route that entered the tree outside one of
those four `merge` calls would be unlimited, which is the failure mode §4 names honestly
and buys with the matrix test rather than with a comment. The fifth is the socket surface,
which is outside them *deliberately* and says why at its own mounting — an unlimited route
by decision, in the one place the decision is written down, rather than by omission.

> `.merge(bounded(`

The public surface, with the limited public reads — the three catalogue reads and the
two documentation reads, all five the openapi-document spec plans for — merged in
**before** [`bounded`] wraps the result (public-read technical-spec §3;
openapi-document technical-spec §5, §7). The ordering is the whole of it: a
`route_layer` applied later is the outer one, so the body limit and its envelope
mapping end up outside [`limit_public_read`] and an oversized body is a 413 that never
charges the budget. A `state.clone()` for the reason the two guarded mountings below
give — the original is moved into `.with_state` at the end.

> `.merge(bounded(`

The authenticated profile endpoints, behind the guard via [`guarded`]. `state` is
cloned in (every field is `Arc`-backed, so this bumps a handful of atomics) because
the original is moved into `.with_state` below.

> `.merge(bounded(`

The administrator writes, behind both guards via [`admin_guarded`] — its first caller.
A second `state.clone()` for the same reason as the one above.

> `.merge(bounded(`

The upload route: the same [`guarded`] as the profile endpoints, and the whole reason
the limit moved off the global stack. **Both** caps come from `settings.upload.max_bytes`
and there is no second tower-http limit: `DefaultBodyLimit` is a different mechanism
from `RequestBodyLimitLayer` with its own default (2 MiB), and axum's `Multipart` is
subject to it — `axum-0.8.9/src/extract/multipart.rs:78` calls `req.with_limited_body()`
— so leaving it alone would silently make 2 MiB the real cap and every test that pinned
the configured number would pass for the wrong reason (§4). One setting, read twice,
so the two cannot disagree; `the_upload_route_is_bounded_by_the_configured_upload_cap`
below pins that against the *configured* value rather than a literal.

> `.merge(socket.route_layer(socket_middleware))`

**The socket surface, merged after the stack above and never before it.** The four
`merge` calls above and this `.layer(middleware)` are in the order they were; the only
change is that one more `merge` follows, and that ordering is the entire mechanism
(realtime-websocket-push technical-spec §12, §19 risk 1 — D49's risk a second time).

**Why it cannot un-time-out anything else, from the source rather than from memory.**
`Router::layer` rebuilds the router by mapping the endpoints it holds *at that moment*
— `axum-0.8.9/src/routing/mod.rs:309-316`, over `path_router.layer`, which is a
`map` over the `routes` map (`path_router.rs:293-300`). It registers nothing that could
wrap a route added later, so a route merged afterwards is untouched and a route merged
before is already wrapped. The failure this arrangement has to rule out is therefore not
"the socket keeps the timeout" — that is a merge in the wrong place, and it costs the
handshake a deadline it does not want rather than the socket its life — but its mirror
image: another surface *losing* the timeout, which is silent. That can only happen by
moving one of the four merges below this line, and each of them is a `bounded(…)` call
reading a `max_body_bytes`, none of which this edit touched. `tests/request_timeout.rs`
is criterion 33's standing oracle: it drives all four bounded surfaces, asserts each
answers 408 at the value read back off `Settings`, and fails by name on the surface
whose merge moved.

**The fallback survives, and that had to be read too.** This router has a custom
fallback and the socket router has the default one, which is `merge`'s `(false, true)`
arm (`mod.rs:282-286`): it keeps *this* router's fallback router, whose endpoints
replace the merged-in default's (`path_router.rs:182-194`). So `controllers::not_found` is
still the 404 handler, still wrapped in `middleware` from the line above — an unknown
path is the error envelope under the timeout, exactly as before. `catch_all_fallback`
resolves the same way: a custom fallback merged with a default keeps the custom one
(`mod.rs:690-696`).

**`.with_state` after the merge still reaches this route.** `route_layer` leaves an
`Endpoint::MethodRouter` a `MethodRouter` rather than boxing it into a state-less
`Route` (`mod.rs:769-774`), and `with_state` maps the whole path router
(`mod.rs:408-414`), so `/ws` resolves `State<AppState>` like every other route. It is
also why the socket surface takes no `state.clone()` here, unlike the guarded mountings
above: it needs no state until that line.

`route_layer` rather than `layer`, for [`bounded`]'s reason and one of its own: it maps
only this router's routes and leaves its (default, about-to-be-discarded) fallback
alone, so the trace and CORS layers cannot end up on a 404 path twice over.

## `const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");`

Written by [`correlate`] and by nothing else. The same name on an *inbound* request is never
read, validated or reflected — not even to be rejected — because a value the client chooses
would appear in every log line of its request with no bound on its length or its charset.
A trusted proxy's is ignored like anybody's: `server.trusted_proxies` decides whose
`X-Forwarded-For` [`client_addr`] reads and nothing else, and [`correlate`] does not consult
it (edge-hardening technical-spec §4).

## `const REQUEST_ID_BYTES: usize = 16;`

Uniqueness has to hold across instances and across the whole retention of the logs with no
coordination between them, which 64 bits does not buy comfortably and 128 does for the cost
of eight more bytes per request. Nothing parses an id, so it is hex rather than a UUID: the
same bits, a shorter header, and no `uuid` promoted to a direct dependency for a formatting.

## `pub(crate) struct RequestId(HeaderValue);`

Held as the [`HeaderValue`] it is stamped as, so the extension and the header are one value
and cannot disagree. Cheap to clone: a `HeaderValue` is `Bytes`-backed, so the clone
[`correlate`] makes for the extension bumps a reference count. It is only ever built by
[`RequestId::generate`], so it holds either 32 lowercase hex characters or
[`REQUEST_ID_UNAVAILABLE`] — both visible ASCII, which is what makes [`RequestId::as_str`]
total.

## `impl RequestId`

### `pub(crate) fn as_str(&self) -> &str`

Total, and never falls back in practice: both values this type can hold are visible
ASCII, the only thing [`HeaderValue::to_str`] refuses. The fallback to
[`REQUEST_ID_UNAVAILABLE`] exists because `to_str` is typed fallible and CLAUDE rule 1
forbids unwrapping it on a request path — not because any id reaches it.

### `fn generate() -> Self`

Sixteen bytes through `OsRng`'s fallible `TryRngCore::try_fill_bytes` — the
`web::extensions::refresh_token::generate` precedent, and not `rand::random`, whose infallible surface
panics on a failed reseed (CLAUDE rule 1) — rendered as `{:032x}` of the bytes read as a
`u128`, which is exactly 32 lowercase hex characters, zero-padded, for every value
(`services::general::upload`'s storage names are drawn the same way). Synchronous, as those two
are: one small `getrandom(2)` read is microseconds, not the CPU-bound work rule 11 sends
to a blocking pool.

#### Why a failure is a label and not a 500

Both steps are fallible in their types. The draw fails only on a kernel whose random
source is broken, and 32 hex characters are always a valid header value (every byte is
in `0x20..0x7f`, which `http`'s `HeaderValue` validation admits), so **neither branch is
reachable in a test** and both are here because rule 1 forbids unwrapping them. Each
logs one `WARN` naming the fault — the `OsError`'s own description, which names the
failure kind and carries no bytes — and yields `unavailable`, and the request proceeds.
Refusing it, as the refresh-token draw does, is right for a credential without entropy
and disproportionate for a label (correlation-ids technical-spec §2, §13.2, §15 risks 6
and 7). Anyone who finds `unavailable` in a log line is reading this branch.

## `async fn correlate(mut request: Request, next: Next) -> Response`

Mounted through `axum::middleware::from_fn` as the **first** layer of the prefix both
`middleware` and `socket_middleware` are built from in [`build`], so it is outside the three
header layers, the access log, CORS, the catch layer and the timeout, and
every response those layers, the fallback or a handler manufacture passes back through it.
The id goes into the request's extensions *before* the inner service runs — which is what
lets the span, made further in, carry it — and onto the response with
[`HeaderMap::insert`](axum::http::HeaderMap::insert), never `append`: exactly one header,
and if anything inside ever set one of its own, it is replaced by this one.

Nothing here reads the request's headers. An inbound `X-Request-Id` is neither honoured nor
validated nor reflected, so it cannot reach the header, the span or any log line through
this function.

## `const HSTS_ONE_YEAR: HeaderValue = HeaderValue::from_static("max-age=31536000");`

31,536,000 seconds is 365 days, and a browser counts them from the last response it saw, so
every answer renews the commitment and it lapses a year after the last one. It binds **this
host only**: `max-age` alone, with neither `includeSubDomains` nor `preload`, which would
bind sibling hosts and a browser vendor's list, and are a decision for whoever owns the
domain (D102).

The header is a promise about the deployment rather than about this process, which serves
plain HTTP itself. A browser ignores it over plain HTTP; one that has seen it over HTTPS
refuses plain HTTP to this host until it lapses, so whatever terminates TLS in front has to
go on doing so. That terminator should not add a `Strict-Transport-Security` of its own: the
layer in [`build`] leaves alone a header that is already on the response, and cannot see one
that is added after the response has left the process.

## `struct RequestSpan;`

`method` `%`, `uri` `%` and `version` `?`, under the name `request` at `INFO`, are the
`include_headers == false` branch of `tower-http-0.7.0/src/trace/make_span.rs:98` field for
field, so every line renders its prefix as it did before plus two fields, and the existing
substring assertions (`uri=/ws`, `/health`) hold. **There is no header branch**: the one at
`make_span.rs:91` would record both token carriers, and here it is unreachable by
construction rather than by a flag (`tests/realtime.rs`'s token sweep stays its instrument).

- `request_id` is the [`RequestId`] [`correlate`] inserted further out. Both stacks in
  [`build`] put `correlate` outside this, so the `unavailable` fallback is for rule 1, not
  for a request that reaches it.
- `route` is axum's [`MatchedPath`], which the path router inserts *before* it calls the
  endpoint that `Router::layer` and `route_layer` wrapped
  (`axum-0.8.9/src/routing/path_router.rs:394` against `:293-299`), so it is visible from
  the outermost layer, carries the full template of a merged sub-router, and is absent on
  the fallback — [`UNMATCHED_ROUTE`].

One difference from `DefaultMakeSpan` is not in the rendering: the span's target is this
module, not `tower_http::trace::make_span`, so a `RUST_LOG` directive for `rust_backend`
governs it and one for `tower_http` now governs only the response and failure events.

## `fn panicked(_payload: Box<dyn Any + Send + 'static>) -> Response`

The catch layer's handler in [`build`], a plain function with the signature tower-http asks
of one (edge-hardening technical-spec §8, D80). It builds
`AppError::Internal { cause: "a handler panicked" }` and renders it with the one renderer,
so the status, the body `{"error":{"code":"INTERNAL","message":"internal error"}}` and the
`request failed` line are produced where every other 500's are, and no second place writes
this API's error JSON (§13.9).

**The payload is never read.** Not downcast, not formatted, not logged: the parameter is
`_payload` and nothing names it. A panic's message is unreviewed text, whatever the
panicking code interpolated, from any depth, so this one reaches no log line the service
writes and no response (security §2, §11). The worker takes the same line for a tick that
panics (`src/utilities/workflows/worker.rs`). Logging a string payload, as the
correlation-ids spec §9 sketched, is rejected (§13.11).

**What is written.** The handler runs inside trace's span whether the panic came from the
call or from a poll, so `request failed` carries the request id and the route, and its
`detail` is the cause above. tower-http then writes `response failed` and the access line
`finished processing request` with `status=500`: the two `ERROR` lines D78 says every 500
writes, and the access line D78 counts. `tests/health.rs` pins all of it on one request, a
real route over a rate limiter that panics, and searches every captured line for the
panic's message.

**What still prints the message.** No panic hook is installed anywhere in `src/`, so Rust's
default hook prints the message and the location to standard error before the unwind, for a
handler and for the worker alike. That predates this layer and is not changed by it. A hook
that owns what is printed is its own decision, and would be the one place to make it (§18
Q4).

**Not caught:**

- a panic in [`correlate`], the header layers, trace or CORS, which are outside the catch
  layer;
- a panic in a spawned task: the `/ws` socket's task after the upgrade, the Redis
  subscriber, the worker, and the two tasks the auth service detaches from a request (the
  reset-code send, and the push that closes an account's sockets after a reset);
- a request hyper refuses before routing, which never enters the stack.

**A blocking task is a third case.** A panic in a `spawn_blocking` closure a handler awaits
(password hashing and verification, an upload's file write) does not unwind into the
request: tokio catches it and the awaiting code gets a join error, which those call sites
return like any other error. That request is answered 500 by the renderer and counted, and
its payload never comes to this function.

**That panic's message reaches no line the service writes either.** A join error's text
quotes the panic's message, and the renderer logs an error's source chain in the `source`
field of `request failed`, so a call site that formatted the join error into the error it
returned would put the message there. Neither of the two does: each reads only whether the
task panicked and returns a fixed text (`join_fault` in `src/core/extensions/password.rs`,
`write_task_fault` in `src/services/general/upload.rs`; D107). Both formatted it before
D107, and this layer could not have closed that. The message never reached a response.
What still prints it is the default hook, above: a blocking task's panic is printed to
standard error like any other, and the collector ships that stream
(`observability/collector.yaml`).

**It works only under unwinding.** `[profile.release]` in `Cargo.toml` must go on not
setting `panic = "abort"`, and its comment says so.

**It does not make a panic safe.** Whatever the panicking request left half-done, a
poisoned lock included, is as it was. A caught panic is still a defect and hard rule 1 is
unchanged: the layer decides what the client and the count see, not whether code may panic.

## `fn bounded(routes: Router<AppState>, max_body_bytes: usize) -> Router<AppState>`

### Why the limit is here and not on the global stack

A body limit only ever *tightens* inwards: the outermost one fires first and the inner one is
never consulted. So a single `RequestBodyLimitLayer` on the assembled router — which is what
this codebase had until the upload slice — makes a per-route override impossible to express.
Raising the global to the upload cap would hand every JSON endpoint, the unauthenticated
credential ones included, a five-times-larger body for no reason; capping uploads at the
global would make `upload.max_bytes` decorative. The limit therefore moves to each surface's
mounting, exactly where authorization already sits, and this function is that mounting.

The cost is stated rather than hidden: the old shape's failure mode was "a forgotten route
gets 1 MiB", and this one's is "a forgotten route gets no limit at all". That is worse in the
abstract, which is why §4 buys it with a body-limit matrix over every body-accepting route
instead of with a comment. If that matrix is ever deleted, this decision is due a revisit.

### Why the envelope mapping is *outside* the limit

`RequestBodyLimitLayer` short-circuits a declared `Content-Length` over the cap in its own
`poll_ready`/`call` — `tower-http-0.7.0/src/limit/service.rs` returns
`ResponseFuture::payload_too_large()` **without calling the inner service** — so no handler,
no extractor and no inner layer can catch it. Its refusal is not empty either: it is a
`text/plain; charset=utf-8` body reading `length limit exceeded`, which is neither this API's
JSON envelope nor anything a client can branch on. [`envelope_payload_too_large`] therefore
wraps the limit rather than sitting under it, and the later `route_layer` is the outer one.

### Why `route_layer` rather than `layer`

`route_layer` applies to *matched* routes only, so an unmatched path stays a 404 from the
shared fallback rather than acquiring one surface's limit — and, more practically, the
fallback stays a single service instead of being wrapped four times over. It is the same
reason [`guarded`] uses it for the guard.

### What this ordering means for an anonymous oversized request

The limit ends up **outside** the guards, because the guards are applied to the sub-router
before it gets here. So a request over the cap is `413` even without a credential, where an
under-cap one would have been `401`. That is deliberate: refusing a body the process will
never read is cheaper than authenticating first, nothing about a route's configured body cap
is secret, and it is what lets the body-limit matrix assert every surface's cap without
minting a token per route.

## `async fn envelope_payload_too_large(response: Response) -> Response`

Every other failure in this application answers with one JSON shape carrying a stable `code`;
the limit layer's own refusal is a `text/plain` body with none, produced below every handler,
so a client would have to special-case one status. This maps it onto
[`AppError::PayloadTooLarge`] — the variant that exists for exactly this — and leaves every
other response untouched.

**The discrimination is on the content type, not on the body.** A `413` this application
produced itself is already `application/json` (an upload whose *streamed* size passes the cap
mid-parse, mapped in `controllers::uploads`), and re-enveloping it would be a wasteful no-op at
best and a double-encoded body at worst. A `413` that is not JSON came from the layer.

This changes existing behaviour on routes outside the upload slice, deliberately: an
oversized JSON body with a declared `Content-Length` used to get a bare `413` and now gets an
enveloped one. A body sent chunked still gets the `422` `controllers::validated` collapses every
extraction rejection into, which §14.3 leaves alone — teaching that one shared seam to
distinguish a length rejection is a change to every JSON route for a case no test exercises.

## `pub struct ClientAddr(pub IpAddr);`

The address a per-source limit counts a request against (edge-hardening technical-spec §4,
D101): the connection's peer, unless the peer is an entry of `server.trusted_proxies`, in
which case it is the last address the request's `X-Forwarded-For` carries. [`client_addr`]
is the rule, and this type is how a handler or a middleware asks for its result.

**An extractor of its own, not a rewritten `ConnectInfo`.** A layer that overwrote the peer
extension would leave the call sites unedited, and `ConnectInfo` would then mean two things
on the two sides of that layer: a later use that wanted the real peer would silently get
the forwarded address (§13.1).

**The field is public** so a handler's unit test can build one, as `peer()` in
`tests/web/controllers/auth.rs` does.

**Seven places extract it:** [`limit_public_read`], and `register`, `login`, `refresh`,
`logout`, `forgot_password` and `reset_password` in `controllers/auth.rs`. Those are every place a
request is counted against its source, and `ConnectInfo` is read nowhere in `src/` but in
the impl below (criterion 10).

## `impl FromRequestParts<AppState> for ClientAddr`

**The peer** is the `ConnectInfo<SocketAddr>` extension, read straight from the request's
extensions. Only its address is used: the port differs per connection and would make every
request its own bucket.

**The list** is `state.settings.server.trusted_proxies`. It was typed when the configuration
was loaded, so nothing is parsed or validated per request (§3). The list is why the impl is
for [`AppState`] and not for any state.

**A request with no peer extension** is rejected with
`AppError::Internal { cause: "no peer address on the request" }`: 500 `INTERNAL` in this
API's envelope, with the cause on the `request failed` line and never in the body (§5). It
is a wiring fault and never a client's doing. The server path installs the extension
(`into_make_service_with_connect_info`, `main.rs`), and a router-tier test that drives a
route through `oneshot` has to insert it by hand.

## `fn client_addr(peer: IpAddr, headers: &HeaderMap, trusted: &[IpAddr]) -> IpAddr`

**The rule.** The result is the peer. The header is read only when the peer is on the list,
and then only its last value. With the list empty, which is every committed configuration,
no header is read at all.

**The steps, in the order the code takes them** (§4's numbering):

1. Canonicalise the peer, so `::ffff:a.b.c.d` is `a.b.c.d`.
2. Compare it for equality with each entry of the list, canonicalised the same way.
3. Not on the list: the result is the peer, and the header is not looked at.
4. On the list: take the last `X-Forwarded-For` line and its last comma-separated element,
   trim it, and parse it as one address.
5. No line, or no parse: the result is the peer, and one `warn` line is written.
6. Canonicalise the result and, if it is IPv6, zero its low 64 bits.

> `let peer = peer.to_canonical();`

**Canonicalising comes before the /64** because of what the /64 of a mapped address is. An
IPv4 client seen through a dual-stack listener is `::ffff:a.b.c.d`. Its high 64 bits are
zero, so reduced as it stands it is `::`, and every IPv4 client would share one bucket.
Canonical first, it is an IPv4 address, and step 6 leaves an IPv4 address whole.

> `let client = if trusted.iter().any(|proxy| proxy.to_canonical() == peer) {`

**The trust comparison uses the whole address**, never the /64 of step 6. The /64 is for
counting: one IPv6 subscriber holds 2^64 addresses, and each would otherwise be a fresh
budget (§13.5). Used for trust, it would trust the proxy's whole network, and a neighbour
of the proxy could then name the address it is counted against. Each entry is canonicalised
as the peer is, so an entry and a peer that are the IPv4 and the mapped form of one address
match, whichever is which. Addresses only: the list holds no subnets (§13.2).

> `let line = headers.get_all("x-forwarded-for").iter().next_back();`

**The last line, and its last element.** That element is the one the listed proxy wrote or
appended itself, and everything before it is whatever the client sent (§13.3). A proxy that
appends to the client's header leaves its own value last in the line, and one that adds a
line of its own leaves it in the last line. `HeaderMap` keeps the values of one name in the
order they were appended, hyper's HTTP/1 parser appends them in the order they arrived
(`hyper-1.11.0/src/proto/h1/role.rs:340`), and the iterator is double-ended, so `next_back`
is the last line.

> `let last = line.as_bytes().rsplit(|byte| *byte == b',').next()?;`

**Only the last element is decoded.** The line is split at its last comma as bytes, and only
that piece is trimmed, read as text and parsed. Nothing before the comma, and no earlier
line, is looked at. A header value may hold bytes that are not visible ASCII (`http` admits
`0x80` and above), and `HeaderValue::to_str` refuses a whole line for one such byte. Decoding
the line first would therefore let a client spoil a working proxy's line by putting such a
byte in its own `X-Forwarded-For`: its requests would be counted on the proxy's address
instead of its own, and it could write the warning below at will. Criterion 4 says that
changing the forged part changes nothing.

**Trimmed** of spaces and tabs, the only whitespace a header value can hold. **Parsed** by
std's `IpAddr` parser, which takes one address and nothing around it: a port, brackets, a
zone, a hostname and empty text all fail. A last element holding a byte that is not ASCII
fails at the text conversion or in the parser. An empty value, and a value that ends in a
comma, have an empty last element.

> `forwarded.unwrap_or_else(|| {`

**A listed peer with no usable header is keyed on itself** (step 5). Such requests share the
proxy's own bucket, so the failure is toward a shared budget and never toward a fresh one.
It is not a refusal either, which would turn a proxy slip into an outage of sign-in (§13.4).

**The warning** is one line at `warn` for each such request: `a trusted proxy sent no usable
x-forwarded-for; the request is keyed on the proxy's own address`. It is written here, so
inside the request's span, and carries the request id and the route. It has two fields:

- `shape` is `missing` when the request has no `X-Forwarded-For` line at all, and
  `unparseable` when it has one whose last element is not an address, an empty one included.
- `peer` is the proxy's address, canonical and whole. It is not reduced to its /64, so it
  reads as the list entry does.

**The header's value is never a field**, in whole or in part: the shape of a failure and not
its contents (security §2). The level is `warn` because production logs at `info`, and this
line is the only sign of a proxy that has stopped forwarding.

> `match client.to_canonical() {`

**Step 6 is applied to every result**, the peer of steps 3 and 5 included, so an IPv6 peer
is reduced to its /64 with the list empty too. The result is canonicalised a second time
because a forwarded address can be `::ffff:a.b.c.d` as well.

**Not read:** `Forwarded`, `X-Real-IP`, `X-Forwarded-Proto` and `X-Forwarded-Host` (§13.7).

**The ceiling is one trusted hop.** With a second listed proxy in front, the last element is
that proxy's address, and everything behind it shares one bucket. The fix is a walk from
the right to the first address that is not on the list (§13.3).

## `async fn limit_public_read(`

Applied to the three catalogue reads and the two documentation reads — and to nothing else — by
[`public_read_limited`], which is where
the argument for *mounting* it that way lives. This function is only the decision: one call to
[`IRateLimiter::admits_public_read`] per matched request, [`AppError::RateLimited`] when it
says no, the route when it says yes.

### Why there is no third arm, and why that is the point

The method this calls returns `bool`, not `Result`, so a counter-store fault physically cannot
arrive here as an `Err` to be mapped (D37). The posture — an unreachable Redis **admits** — is
written once, in
[`RedisRateLimiter`](crate::services::general::rate_limit::RedisRateLimiter)'s implementation of that
method, where the `warn!` that reports it also lives. Writing
`Err(_) => Ok(next.run(request).await)`
here would be the anti-pattern D37 names by name: [`AppError::RateLimited`] is the same value
for "over budget" and "store unreachable", so a layer that admitted on `Err` would admit the
over-budget request too, and the policy would be stated in a place no reader of the limiter
can see. If a future edit finds itself wanting an error arm in this function, the thing to
change is the limiter, not this.

### The subject

The client address, from [`ClientAddr`]: the same subject the six credential handlers charge,
decided by the same rule ([`client_addr`]). It is the peer's address, or the one a listed
proxy forwards, and never a header from anybody else: a spoofable key is not a limit. Only
the address is used; the port varies per connection and would make every request its own
bucket.

**A request with no peer in its extensions is the enveloped 500 `INTERNAL`** from that
extractor, exactly as it is for those six handlers. The server path installs the peer
(`into_make_service_with_connect_info`, `main.rs`); a router-tier test driving these routes
through `oneshot` inserts it by hand, as the suites that already drive them do.

## `pub fn guarded(routes: Router<AppState>, state: AppState) -> Router<AppState>`

`route_layer` applies the guard to exactly the routes already on `routes`, and only to
*matched* routes, so an unmatched path stays a 404 rather than being turned into a 401.
api-agent's protected endpoints are handed to this function rather than each adding
their own guard: a new authenticated route is protected by construction, because the
way to mount one is to pass it here, and forgetting the guard is then a visibly
guard-less `.route(...)` on the public tree — a review finding, not a quiet hole.

`routes` must be non-empty. axum rejects a `route_layer` over zero routes (there is
nothing to guard), which is exactly why the empty protected surface is not built in
[`build`]; the first caller is api-agent's `/api/users/me` box, which merges the result
into the public router.

## `fn public_read_limited(routes: Router<AppState>, state: AppState) -> Router<AppState>`

[`limit_public_read`] is the decision; this is where it is applied, and the two are separate
for the reason [`guarded`] and `require_authenticated` are: a caller passes a sub-router and
gets the layer, so there is nothing to get wrong at a call site.

### Why a layer here, when the credential limit could not be one

D29 draws the line and this is the other side of it: "the per-source key is derivable from the
connection and could be a layer; the per-account key is not, because the account identity is
in the request *body*". The credential limit has a body dimension (the submitted email,
security §9 \[HARD\]) and a recipient dimension (D33), so it stays inside the six handlers and
accepts the cost the mounting comment in [`build`] states — a new credential endpoint is not
throttled by construction. The public-read limit has **one** dimension and it is the source:
the client address ([`ClientAddr`]), which is the connection's peer or one header a listed
proxy sent. Nothing in the body, nothing in the path, nothing a layer cannot see. So the
reason the credential limit lives in a handler does not apply, and [`guarded`]'s reason does:
a route is protected by construction because the way to mount one is to pass it here.

### The cost, and what buys it

D49's shape, and the same admission [`bounded`] and [`guarded`] make: a `route_layer` on a
sub-router means a *forgotten* route gets no limit. Another public read added to `public`
instead of to the sub-router this wraps is a visibly unlimited `.route(…)` — a review finding
rather than a silent hole — and it is bought the way D49 bought the body-limit version, with
an enumeration rather than a comment: `tests/rate_limit.rs` classifies every route literal in
this file into limited-here, limited-in-the-handler and unlimited-by-decision, and a public
path in none of the three fails that test **by name**. Which is also why these read literals
stay written out in this file: that census and `tests/body_limits.rs`'s read it as text.

`route_layer` rather than `layer`, for [`bounded`]'s and [`guarded`]'s reason: it applies to
*matched* routes only, so an unmatched path stays a 404 from the shared fallback instead of
being charged and refused. A matched path with an unaccepted *method* is inside the layer,
though — a `route_layer` wraps the method router, its 405 branch included — so a `POST` to one
of these reads is charged and then answered 405, the same visible arrangement the body limit
already has on the `GET`-only `/health` (technical-spec §3, criterion 3). That is deliberate:
the budget is about what a source can make this process do, and making it route a request is
part of that.

`state` is taken and passed to `from_fn_with_state` for the two things the layer resolves out
of it: `Arc<dyn IRateLimiter>`, by the [`FromRef`] impl above that the credential handlers
already use, and [`ClientAddr`], whose extractor reads the proxy list from the whole
[`AppState`]. `routes` must be non-empty, for [`guarded`]'s reason: axum rejects a
`route_layer` over zero routes.

## `pub fn admin_guarded(routes: Router<AppState>, state: AppState) -> Router<AppState>`

[`require_role`](crate::web::middlewares::current_user::require_role) is applied here and [`guarded`]
is applied around the result. That nesting is the entire reason this function exists, and
it is not the order it reads as: **in axum the `route_layer` applied *later* is the
*outer* one, so it runs first.** Applying the role layer before handing the router to
[`guarded`] therefore puts `require_authenticated` outside it — authentication runs first,
and the role layer finds the `CurrentUser` it needs already in the extensions.

**Composed the other way round, the failure is invisible from the call site.**
[`require_role`](crate::web::middlewares::current_user::require_role)'s own doc argues why an absent
identity has to be a coarse 500 (`missing_guard_fault`) rather than a 401; what only this
site can add is what that costs when the two layers are ordered wrongly. The role layer
would then see an unauthenticated request with empty extensions and answer **500 where the
client should have got 401** — while the router still type-checks, every administrator
route still looks correctly mounted, and the only symptom is a status code nobody reads
until an acceptance test asserts it. So spec.md states "no credential on an administrator
endpoint returns 401, not 403 and not 500" first among its criteria, and the administrator
matrix asserts it for every administrator path.

The ordering is written **once, here**, which is the point of the helper: a caller cannot
get it wrong because a caller has nothing to order — it passes a sub-router and gets both
layers, in the one arrangement that works. Re-deriving the pair at each administrator route
group is what this replaces, and re-deriving it is exactly where the reversal would be
made.

[`UserRole::Admin`] is baked in rather than taken as a parameter: §9 builds no role
hierarchy, `UserRole` has two variants, and there is one role-gated group. The middleware
itself takes the role as its state, so the day a second role needs a group, this function
gains a sibling rather than a `match`.

Deny-by-default holds structurally, the same way it does for [`guarded`]: the only way an
administrator route enters the tree is through here, so a forgotten guard is a visibly bare
`.route(...)` on the public list — a review finding, not a silent hole. Both guards are
`route_layer`s, so an unmatched path stays a 404 rather than becoming a 401 or a 403.

`routes` must be non-empty, for the reason [`guarded`] gives — axum rejects a `route_layer`
over zero routes, and this applies two of them.

The order above is pinned by a test that arrives with the first caller, the administrator
lookup routes (tasks box 15). Until then nothing calls this, and
[`require_role`](crate::web::middlewares::current_user::require_role)'s unit tests pin the layer's
three outcomes in isolation.

> `let role_gated = routes.route_layer(from_fn_with_state(`

Applied first, so it ends up *inside* `guarded`'s layer and runs *second*. See above:
the later `route_layer` is the outer one.

## `mod tests;`

### `fn a_settings() -> Settings`

`server.max_body_bytes` is small enough that a handful of bytes clears it, and
`upload.max_bytes` is larger than axum's own `DefaultBodyLimit` default of 2 MiB. Those
two relationships are what every assertion below turns on, and no test hard-codes either
number — they are read back off the settings, which is the point: a router that wired a
literal, or wired the wrong setting, fails rather than passes for the right-looking
reason.

> `url: "unused-by-mock-database".to_owned(),`

Never dialled: `MockDatabase` answers every query in this module, and nothing
here parses this string either, so it does not have to look like a URL.

> `allowed_origins: vec!["http://localhost:4200".to_owned()],`

Parsed into a `HeaderValue` by `build`, and matched only by the request-id
tests, which send this `Origin` to see the id exposed to a cross-origin
caller and stamped on a preflight. Nothing else below sends one.

Written out as a plain literal, which it could not be until the route scanner
learned to tell a string from a comment. `tests/admin_matrix.rs` enumerates
this file's `.route(…)` literals by reading it as **text**, and its first
version refused any code line containing `//` on the grounds that a trailing
comment could not be told from one — so these two fixtures assembled their
`//` at runtime to get past it. The scanner is now a lexer
(`tests/common/mod.rs::tokenize`) and these are the lines that would notice if
it ever stopped being one.

> `url: "redis://127.0.0.1:6379".to_owned(),`

This one is genuinely parsed — `redis::Client::open` rejects a URL it cannot
read, and `connect`'s tolerance covers an unreachable server, not an unreadable
URL — so it has to be a real URL.

> `base_url: "https://sms-provider.invalid".to_owned(),`

Never dialled, and not dialled by anything anywhere: no code path calls
the SMS channel (outbound-notifications technical-spec §8). The values
only have to satisfy `validate_sms`, which no test here runs.

> `max_bytes: 3 * 1024 * 1024,`

Above axum's 2 MiB `DefaultBodyLimit` default on purpose: a route that forgot
to set that layer would silently cap at 2 MiB, and only a configured value on
the far side of it can tell the difference.

> `realtime: RealtimeSettings {`

The committed defaults; nothing in this module reads them.

> `worker: WorkerSettings {`

The committed defaults; nothing in this module reads them.

> `rate_limit: RateLimitSettings {`

The committed defaults; nothing in this module reads them.

> `docs: DocsSettings { enabled: true },`

The committed development default. Nothing in this module reads it yet —
the route that does arrives with the commit that mounts the document.

### `async fn a_state(`

`RedisHandle::connect` is tolerant by design — it returns `Ok` against a dead server so an
unreachable cache degrades readiness rather than aborting boot — and nothing below reaches
the cache, so no server has to be listening.

> `sms: Arc::new(MockISmsSender::new()),`

A bare mock with no expectations, which is exactly right: an expectation-free
`mockall` mock panics if it is called, so this one is also the assertion that
routing a request never reaches the SMS channel.

> `realtime: Arc::new(MockIRealtimePush::new()),`

Bare for the same reason and with the same effect: no route in this module's
assertions pushes, so an expectation-free mock is the assertion that none does.
The real [`ConnectionRegistry`] would be just as cheap to build — it opens
nothing — but a mock is what makes the absence load-bearing.

> `registry,`

The real registry rather than a mock, because there is no mock: the type is
concrete, and it opens no socket, no pool and no file — it allocates an empty
map. Nothing in this module's assertions upgrades, so it stays empty.

> `shutdown: Arc::new(watch::channel(false).0),`

Never flipped here. A sender held by the state is a channel that stays open, so
any socket this fixture did open would not see a shutdown it never had.

> `socket_drain: mpsc::channel(1).0,`

The receiver is dropped on the next line, which is harmless and is worth knowing
why: a socket task's clone is what the drain counts, and nothing here opens a
socket. Sending on a closed channel is the only thing a dropped receiver breaks,
and nothing ever sends on this one (see the field's doc).

### `fn a_peer() -> SocketAddr`

Any address does: the limiter is a mock, so nothing here builds a key or counts anything.
What matters is that there *is* one — [`limit_public_read`] extracts [`ClientAddr`], which
reads the peer out of the [`ConnectInfo`] extension, and `oneshot` does not run the
`into_make_service_with_connect_info` that installs it on the server path, so a router-tier
request without it is a 500 from the extractor rather than the request being asserted about.

### `async fn a_state_limited_by(`

Every other handle stays as [`a_state`] leaves it — expectation-free, which is what makes
"the handler was never reached" assertable below: a mocked service that *was* called
panics.

### `fn a_multipart_body(size: usize) -> Vec<u8>`

The bytes are `%PDF` followed by padding, so the part is plausible; nothing in the router
or the handler sniffs it, and the service that would is mocked.

### `async fn raw_answer(router: &Router, request: Request<Body>) -> Response`

[`answer`] builds a router per request and collapses the response to three strings,
which is all every assertion above it needs. The two documentation routes need two
things that shape cannot give: the header map (a response that carried a `Set-Cookie`
would be invisible to the tuple) and two responses from *one* router, so that "the same
404 an unknown path gets" is asserted against the same instance rather than against a
second one built from the same settings.

### `async fn an_oversized_body_on_a_public_route_is_the_error_envelope_and_not_a_bare_413()`

> `let settings = a_settings();`

§14.3: the limit layer short-circuits without calling the inner service, so no handler
can catch its refusal and its `text/plain` body carries no code a client can branch on.
The mapping layer sits outside the limit precisely so this comes back enveloped.

> `let request = Request::builder()`

`Content-Length` is declared, which is the branch §14.3 is about: the layer refuses on
the declared length alone and never calls the inner service, so the refusal cannot be
caught anywhere below it.

### `async fn the_upload_route_is_bounded_by_the_configured_upload_cap_and_not_the_global_one()`

> `let settings = a_settings();`

The whole point of §4, in one pair of requests, and **both sizes are read off the
settings**: a body over the *global* cap but under the *upload* cap must not be refused
on this route, and a body over the upload cap must. A router that mounted the upload
route on the shared surface would fail the first half; one that wired a literal instead
of `settings.upload.max_bytes` would fail the second.

> `let request = Request::builder()`

Anonymous, so the guard answers 401 for anything the limit lets through — which makes
"not 413" an unambiguous statement about the limit rather than about the handler.

### `async fn the_multipart_extractor_uses_the_configured_cap_and_not_axums_two_mib_default()`

> `let settings = a_settings();`

The failure §4 says must fail loudly rather than hide: `DefaultBodyLimit` is a
different mechanism from `RequestBodyLimitLayer`, axum's `Multipart` is subject to it,
and its default is 2 MiB. Left unset, the upload cap silently becomes 2 MiB and every
test that pinned the *configured* number would pass for the wrong reason. So this body
is deliberately between the two: over axum's default, under `upload.max_bytes`.

### `async fn the_socket_surface_merges_without_displacing_the_shared_fallback()`

> `let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;`

The one thing the fifth mounting risks that nothing else in the tree would notice
(realtime-websocket-push technical-spec §12). Criteria 33 and 34 pin the timeout and the
body limits; neither of them looks at a path that matches no route.

The socket router is merged **after** `.fallback(controllers::not_found).layer(middleware)`
and carries axum's *default* fallback, so `Router::merge`'s fallback arithmetic decides
which of the two survives. Wrong, and every unknown path answers axum's bare empty 404
instead of this API's envelope — a regression no route-level assertion sees, because
every route still works.

> `let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;`

And the route itself survived leaving the public sub-router. `tests/ws.rs`'s
non-upgrade case asserts only that a plain `GET /ws` is a *client error*, and a 404 is
one — so a socket route that fell out of the tree during this move would pass it. What
makes this assertion cheap is that it needs no handshake: the `WebSocketUpgrade`
extractor rejects a request with no upgrade headers before the handler body runs, so
any client error that is not a 404 proves the path is matched and the route is mounted.

### `async fn a_body_within_every_cap_is_not_touched_by_the_mapping_layer()`

> `let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;`

The mapping layer must be invisible to everything that is not a bare 413. An anonymous
request to a guarded route is the cheapest response that proves it: 401, this API's
envelope, unchanged.

### `async fn an_over_budget_source_is_refused_on_all_three_reads_before_the_handler_runs()`

> `for path in [`

Criteria 1 and 2 (public-read technical-spec §3): one bucket across the three, and the
refusal decided in front of the handler rather than inside it.

**What makes the second half load-bearing is the database.** `no_queries()` is a
`MockDatabase` with *nothing queued*, so a request that reached its handler's data
access would exhaust the mock's buffer and come back 500 — which means a 429 here
cannot have been produced by anything downstream of this layer. The three service
handles are expectation-free for the same reason: `mockall` panics on a call, so a
handler that ran at all would fail this test rather than pass it quietly.

### `async fn an_admitted_read_reaches_its_handler()`

> `let mut localization = MockILocalizationService::new();`

The other arm, and the one that proves the layer is a limit rather than a wall: the
same router, the same peer, a limiter that admits, and the response is the handler's.
`times(1)` on the service read is what says the handler ran; `times(1)` on the charge
is what says it was still counted on the way in.

### `async fn a_malformed_segment_is_charged_and_then_refused_by_the_handler_not_the_layer()`

> `let state = a_state_limited_by(a_limiter_that_admits(true), no_queries()).await;`

Criterion 3, and the assertion §14 risk 4 names as the one that cannot weaken: a
caller cycling through codes that are not codes is charged for every one of them.

The 422 comes from `LanguageCode::parse`, the first statement in the handler's body,
so this request is counted, routed, and then refused **without** reaching the cache or
the database — which the expectation-free localization mock and the empty
`MockDatabase` both stand for. A layer that only charged the requests the handler
would have accepted would fail here by answering 422 with no charge.

### `async fn a_method_the_read_does_not_accept_is_charged_and_then_405()`

> `let state = a_state_limited_by(a_limiter_that_admits(true), no_queries()).await;`

The rest of criterion 3, and a visible consequence of `route_layer` rather than an
accident: the layer wraps the *method router*, its 405 branch included, so a `POST` to
a `GET`-only read is counted before the method is rejected. The body limit already has
exactly this shape on `/health`, where an oversized `POST` is 413 and not 405.

It is also the case a test working against a budget of 1 has to know about: a `POST`
here spends the budget a later `GET` from the same source was going to use.

### `async fn no_route_outside_the_three_reads_is_charged_against_the_public_read_budget()`

> `let charged_nothing = MockIRateLimiter::new;`

Criteria 11 to 14, the in-crate half (public-read technical-spec §4). The proof is the
**absence** of an expectation: `MockIRateLimiter` panics on a call nothing set up, so
each request below is an assertion that [`limit_public_read`] never saw it. A layer
applied to `public` as a whole, or to the assembled tree, fails this test by panicking
rather than by an assertion — which is louder and just as fatal.

Every request carries [`a_peer`], so none of them is excused by having no address to
charge; they are excused by not being behind the layer.

> `let state = a_state_limited_by(charged_nothing(), no_queries()).await;`

`/health` — an orchestrator probe, and the route a counter must never be able to
refuse (the `[CRITICAL]` note above): 200, uncharged.

> `let state = a_state_limited_by(charged_nothing(), no_queries()).await;`

`/health/ready` — answered on its dependencies alone (criterion 10). The
`MockDatabase` has nothing queued, so the verdict is whatever the probe makes of that;
the claim here is only that it is the probe's verdict and not a 429.

> `let state = a_state_limited_by(charged_nothing(), no_queries()).await;`

`/ws` — outside `middleware` and outside this layer, so the answer is the upgrade
extractor's rejection of a request carrying no upgrade headers.

> `let state = a_state_limited_by(charged_nothing(), no_queries()).await;`

`/api/users/me` — authenticated, so the guard answers first, and the source dimension
is the wrong one for it anyway (criterion 14).

> `let mut limiter = MockIRateLimiter::new();`

`POST /api/auth/login` — the one request here that *does* charge a limiter, and the
reason this mock is not left entirely bare (D33, criterion 13). The credential
dimension is expected and answers `Ok`; `admits_public_read` still is not, so the two
key families are proved separate by the same mechanism. The body is deliberately
unparseable as a `LoginRequest`, so the handler answers 422 after the source charge and
never reaches the account dimension or the auth service.

### `async fn the_document_is_served_as_json_when_docs_are_enabled()`

> `let state = a_state_limited_by(a_limiter_that_admits(true), no_queries()).await;`

Criteria 17 and 20 (openapi-document spec §5): the setting is `true` in the harness
settings, so the route answers the document — and it answers it over a `MockDatabase`
with nothing queued and eight expectation-free service mocks, which is what makes the
second half of criterion 20 load-bearing rather than asserted. A handler that reached
any store on this path would exhaust the mock and come back 500, and a handler that
called a service would panic; this one is built from the code and touches neither.

> `let document: serde_json::Value =`

It is the document, not merely some JSON: the version it declares and its own path
item, which is the one route a document generated from the handlers could plausibly
leave out (criterion 13).

### `async fn a_disabled_document_answers_the_same_404_an_unknown_path_answers()`

> `let settings = Settings {`

Criterion 16, and the reason the handler returns `AppError::NotFound` rather than
building a 404 of its own: the fallback returns that same value, so the two responses
are one implementation. Asserted **byte for byte** and against the same router, so a
future `NotFound` that grew a hint — "try enabling docs" — would fail here rather than
become a probe for whether a deployment has the document switched off.

> `limiter: Arc::new(a_limiter_that_admits(true)),`

Charged before the handler runs, so the limiter is still called on the way to a
404 (D72, and the `[docs]` comment in `config/default.toml` says so in as many
words). `times(1)` is the assertion: the *unknown* path below is not charged,
because `route_layer` does not wrap the fallback.

### `async fn the_page_is_served_as_html_when_docs_are_enabled()`

> `let state = a_state_limited_by(a_limiter_that_admits(true), no_queries()).await;`

Criteria 17 and 23 (openapi-document spec §7), and the same second half criterion 20
gives the document: the page is a compile-time constant, so it is answered over a
`MockDatabase` with nothing queued and expectation-free service mocks. A handler that
reached a store here would come back 500 and one that called a service would panic.

The headers this response carries beyond the content type — the policy and the
nosniff — are parsed and checked over the wire by `tests/openapi.rs`, which is where
a header's *value* belongs: this router-tier test is about which route answers what.

> `assert!(!sets_a_cookie, "the page set a cookie");`

The one HTML response in the tree still sets no cookie: D23 forbids it, and a page
that started a session by being looked at would be the first in the tree to do it.

### `async fn a_disabled_page_answers_the_same_404_an_unknown_path_answers()`

> `let settings = Settings {`

Criterion 27, which is criterion 16 again on the other route and falls out of the
same value: the handler returns `AppError::NotFound`, the fallback returns
`AppError::NotFound`, so byte-identity is one implementation rather than two kept in
step. Asserted against the *same* router, and including the content type — a 404
that came back as `text/html` because the page's handler had set its type before
checking the setting would be a difference a client could see.

> `limiter: Arc::new(a_limiter_that_admits(true)),`

Charged on the way to the 404, like every other public read: `times(1)` is the
assertion, and the unknown path below is not charged because `route_layer` does
not wrap the fallback.

### `async fn every_kind_of_response_carries_exactly_one_request_id_of_thirty_two_lowercase_hex()`

> `let settings = Settings {`

Criterion 1, over the responses that are manufactured in different places: a handler's
200, the fallback's 404, a handler's 404 on a charged read, CORS's preflight (answered
without calling anything inside it), the guard's 401, the body-limit 413 that
`envelope_payload_too_large` re-envelopes, and the socket route's extractor rejection,
which is the only one here that crosses `socket_middleware` rather than `middleware`.
One router for all of them, so this is also the same instance answering each.

> `limiter: Arc::new(a_limiter_that_admits(true)),`

`times(1)`: the docs-off `/openapi.json` is the only charged read below.

> `let preflight = raw_answer(`

The preflight: its status is CORS's to choose, so what is pinned is that CORS answered
it — the allow-origin is only there if the `Origin` matched — and that it is stamped.

> `let socket = raw_answer(&router, a_get("/ws")).await;`

The socket route without an upgrade: any client error but a 404 is the extractor's
rejection (see `the_socket_surface_merges_without_displacing_the_shared_fallback`).

### `async fn every_kind_of_response_carries_each_of_the_three_security_headers_exactly_once()`

> `let settings = Settings {`

Edge-hardening criterion 14, over the walk above's fixture and its seven requests plus a
`POST /ws`. The first six cross `middleware` and the last two `socket_middleware`, so a
header layer missing from either stack fails under the label of a response that lost it.
Three more responses are pinned where their seam is: the timeout's 408 in
`tests/request_timeout.rs`, a 429 in `tests/rate_limit.rs`'s header snapshot, and the
documentation page's single `X-Content-Type-Options` (criterion 15) in `tests/openapi.rs`.

> `limiter: Arc::new(a_limiter_that_admits(true)),`

`times(1)`: the docs-off `/openapi.json` is the only charged read below.

> `("GET /ws without an upgrade", a_get("/ws"), None),`

`None` here and on the preflight above it: the two responses whose status is a dependency's
to choose, the upgrade extractor's and CORS's. The walk above pins what makes each the
response its label names, on this same fixture, so here the headers are the whole claim.
The `POST /ws` after it is the method router's own 405, which `route_layer` wraps, and a
405 rather than a 404 also shows the route is mounted.

> `let values: Vec<_> = response.headers().get_all(&name).iter().collect();`

Every value under the name against a list of one, so an absent header, a doubled one and a
wrong value each fail. The values are written out rather than read from the constants, so a
changed constant fails here instead of agreeing with itself.

### `async fn no_request_id_repeats_across_a_hundred_requests()`

> `let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;`

Criterion 2. A constant, a counter reset per router, or a clock-derived id would all
pass criterion 1 and fail here; 128 bits from the OS make a collision in a hundred
draws a probability of about 2^-115, so a failure is a bug and not bad luck.

### `async fn an_inbound_request_id_is_neither_honoured_nor_reflected()`

> `let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;`

Criterion 3. The short sentinel is itself 32 lowercase hex, so a layer that honoured
a *well-formed* inbound id would return it and fail here — validation is not the
defence, not reading it is. The 8 KiB one is the unbounded case: nothing of it may
come back anywhere, in the id, in another header, or in the body.

### `async fn a_cross_origin_caller_is_allowed_to_read_the_request_id()`

> `let state = a_state(a_settings(), no_queries(), MockIUploadService::new()).await;`

Criterion 4. Without `access-control-expose-headers` naming it, a browser hides the
header from the SPA's script on every cross-origin response, and the id a user is
meant to quote is one the client cannot read.

### `async fn the_id_the_inner_service_sees_is_the_id_the_response_carries()`

> `async fn echo(axum::Extension(id): axum::Extension<RequestId>) -> String {`

The extension is what the access-log span will read (task 2 of the same spec), so it
has to be the header's value and not a second draw. Asserted on a bare router with only
`correlate` on it, which is the layer's own contract: the handler echoes what it found
in its extensions, and an inbound id rides along to show it is not what it finds.

Mounted as the fallback rather than on a path: `tests/common`'s route census reads this
file as text, so a route literal here would be counted as a mounted, undocumented route.

### `async fn a_bearer_valid_or_garbage_changes_nothing_about_the_document()`

> `let settings = a_settings();`

Criterion 21. The route is public, so a credential is not read, not verified and not
acted on — and the proof that it is not *verified* is the `MockDatabase` with nothing
queued: `require_authenticated` reads the account row back before it admits anything,
so a route that had quietly acquired the guard would answer 500 here rather than 200.
The valid token is signed with the same key the guarded routes verify against, so the
two requests differ in exactly one thing: whether the header is a token at all.

> `assert!(!sets_a_cookie, "{credential}: the response set a cookie");`

Nothing on this path mints a session, and nothing may start: D23 forbids the
cookie, and a documentation route that set one would be the first response in the
tree to do it.

### `fn the_client_address_is_the_peer_or_the_last_address_a_listed_proxy_forwards()`

> `type Row<'a> = (&'a str, &'a str, &'a [&'a str], &'a [&'a [u8]], &'a str);`

Edge-hardening criteria 2 to 6 at the unit tier: technical-spec §4's sixteen rows as one
table, in §4's order and under §4's numbers, with `P` the listed proxy as it is there. Row
7 is two entries, spaces and tabs, and row 9 is eight, one for each value §4 lists, so the
sixteen rows are twenty-four entries. The header column is bytes because one of row 9's
values is not text. The alias exists because clippy's `type_complexity` refuses the tuple
written out in the `let`.

Only the Result column is asserted. The Warns column needs a captured log, which belongs to
the integration tier (§11).

> `"beyond the table: an IPv6 peer that is the listed address",`

Three entries §4 does not have. Each fails under a change that the sixteen rows let through,
and each of those changes was made and run:

- **An IPv6 peer that is the listed address.** §4 has no row in which an IPv6 entry of the
  list matches. Reducing the peer to its /64 before the comparison, and not the entries,
  passes all sixteen rows, and a listed IPv6 proxy whose low 64 bits are not all zero is
  then never trusted. Row 16 is the other half: it fails when both sides are reduced.
- **A forged element that is not ASCII, before the real one.** Fails when the whole line is
  decoded as text before it is split.
- **A forged line that is not ASCII, before the real one.** Fails when every line is decoded
  and joined before the last element is taken.

> `let result = client_addr(peer, &headers, &trusted).to_string();`

Compared as text, because the text is what the limiter writes into its keys, and because
`198.51.100.7` and `::ffff:198.51.100.7` are different text (row 10). Every entry is run and
the failures are collected, so one run names every row a change breaks.

### `async fn a_limited_request_with_no_peer_address_is_the_enveloped_500()`

> `limiter.expect_admits_public_read().returning(|_ip| true);`

Edge-hardening criterion 10 at the unit tier (technical-spec §4, §11). Each of the seven places
that count a source asks [`ClientAddr`] for it, so a request with no peer extension is
refused by that extractor, in this API's envelope, before anything is counted.

**The limiter admits everything, and that is where the assertion gets its teeth.** A mock
with no expectations panics when it is called, and since the catch-panic layer (D80) a
handler's panic is answered with this same enveloped 500. The test would then pass for a
place that counted a request it had no address for. Admitted, such a place answers something
else: the document is a 200, and a credential request with an empty body is the 422
`controllers::validated` gives it, before any other call on the limiter.

> `("GET", "/openapi.json"),`

One public read stands for the five, because [`public_read_limited`] puts one layer on all of
them. It is the document because an admitted read of it calls no service. The state's other
handles have no expectations, so an admitted catalogue read would panic into the same 500.

> `let request = a_request(method, path, &[], Body::empty());`

`a_request` installs no peer, which is the arrangement. The six credential routes are each
listed because each handler names the extractor itself.

> `|| body != r#"{"error":{"code":"INTERNAL","message":"internal error"}}"#`

The whole body, so the cause is shown to be absent from it (§5). It is also what fails a
place left on axum's `ConnectInfo`: that extractor's rejection is a 500 as well, but its body
is plain text.
