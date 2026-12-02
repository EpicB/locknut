<p align="center">
  <img src="assets/social-preview.png" width="100%"
       alt="Locknut: everything a Rust backend needs. Auth, roles, realtime, i18n, email, uploads and observability, built, tested and documented.">
</p>

<p align="center">
  <a href="https://github.com/EpicB/locknut/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/EpicB/locknut/actions/workflows/ci.yml/badge.svg"></a>
  <img alt="Rust 1.95" src="https://img.shields.io/badge/Rust-1.95-F97316?logo=rust&logoColor=white">
  <img alt="axum 0.8" src="https://img.shields.io/badge/axum-0.8-292524">
  <img alt="SeaORM 2.0" src="https://img.shields.io/badge/SeaORM-2.0-292524">
  <img alt="PostgreSQL 18" src="https://img.shields.io/badge/PostgreSQL-18-4169E1?logo=postgresql&logoColor=white">
  <img alt="Redis" src="https://img.shields.io/badge/Redis-DC382D?logo=redis&logoColor=white">
  <img alt="1,700+ tests" src="https://img.shields.io/badge/tests-1%2C700%2B-2EA043">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-F97316"></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#whats-inside">What's inside</a> ·
  <a href="#what-works-today">API</a> ·
  <a href="#layout">Architecture</a> ·
  <a href="#deploying">Deploying</a>
</p>

**Everything a Rust backend needs, before its first feature.** Locknut is a
production-shaped HTTP API you clone instead of starting from an empty `main.rs`. Identity,
authorization, localization, reference data, uploads, realtime push, outbound email and the
observability to run them are built, tested against real Postgres and Redis, and documented
down to why each decision was made.

The name comes from the locknut, a nut made not to shake loose under vibration. The aim here is
the same: secure by default, and steady under load.

No product domain is baked in: yours goes on top. API only; the web or mobile client deploys
separately.

## What's inside

- 🔐 **Authentication.** Register, log in, refresh, log out, reset a forgotten password.
  Argon2id on a blocking pool; HS256 JWTs checked for signature, expiry, issuer *and*
  audience; single-use refresh tokens stored only as digests; a reset revokes every token
  issued before it.
- 🛡️ **Authorization.** Deny-by-default routing: a route needs a token unless it is mounted on
  the public tree. The admin guard reads the role from the account row, so a promotion takes
  effect without reissuing tokens.
- ⚡ **Realtime.** WebSockets authenticated before the upgrade and bound to one account, fanned
  out to every replica over Redis, with a published contract for the envelope, heartbeat,
  close codes and limits. Load-tested at 10,000 concurrent connections on one instance.
- ✉️ **Email and background work.** A worker beside the server delivers notices from a
  transactional outbox (at least once: a duplicate is possible, a loss is not) and sweeps
  expired rows.
- 🌍 **Localization and reference data.** Languages, string catalogues and lookup lists live in
  Postgres, are served through a Redis read-through cache that degrades open, and are
  invalidated on every admin write.
- 📁 **Uploads.** The type is read from the file's own leading bytes, never the client's
  say-so; storage names are server-generated; size is capped.
- 🧱 **Data layer.** SeaORM behind a generic `Repository<E>` and a transaction-backed unit of
  work. Soft-delete filtering on every read and audit stamping on every write happen without
  anyone remembering to, and client sort keys go through an allowlist.
- 🚦 **Hardening.** Redis-backed rate limiting that escalates on repeated failures, body
  limits, request timeouts, request ids, and configuration that refuses to boot when it is
  wrong.
- 🔭 **Observability.** `tracing` with OpenTelemetry export, plus a local Tempo · Loki ·
  Prometheus · Grafana stack behind a Compose profile, with a dashboard and alert rules.
- 📖 **Documentation.** An OpenAPI document generated from the handlers, served at
  `/openapi.json` and `/docs`, and a design note in [docs/](docs/) for every source file, at
  the same path.
- 🧪 **Tests.** More than 1,700, and the integration suite drives the real router against real
  Postgres and Redis.
- 🐳 **Operations.** A non-root Docker image, Compose for local services, a `migrate` /
  `grant-admin` CLI, graceful shutdown, and a deploy runbook for migrations, rollbacks and
  secret rotation.

The full inventory, including what is deliberately **not** built yet, follows.

## What works today

Identity: register, log in, refresh, reset a forgotten password, and read or update
your own profile. Localization: the available languages and a language's whole string
catalogue, both read from the database and cached. Reference data: named lookup lists,
also cached. Administrators edit all three through a guarded write surface, and every
write invalidates what it changed. Files: a signed-in caller uploads one, the server
decides what it is from its own leading bytes and stores it under a name the sender did
not choose — and nothing reads it back out, deliberately. Realtime: a signed-in caller
opens a WebSocket that is authenticated before it exists and bound to one account, and the
server pushes to every socket that account holds — on this instance and on every other.
Plus the infrastructure underneath. The router is deny-by-default: a route is
authenticated unless it is mounted on the public tree, so "public" is the greppable
exception rather than the assumption.

| Method | Path | Auth | Does |
|---|---|---|---|
| `POST` | `/api/auth/register` | public | creates an account, returns an access + refresh pair (201) |
| `POST` | `/api/auth/login` | public | credentials → access + refresh pair (200) |
| `POST` | `/api/auth/refresh` | public | rotates a refresh token: the presented one is consumed, a new pair is issued |
| `POST` | `/api/auth/logout` | public | signs one device out: the presented refresh token is consumed → 204, empty body, whether or not it was still live. The access token issued with it is **not** ended, and works until it expires (`auth.access_ttl_secs`) |
| `POST` | `/api/auth/forgot-password` | public | emails a six-digit reset code — always 202, empty body, whether or not the address exists |
| `POST` | `/api/auth/reset-password` | public | address + code + new password → 204. Every token issued to that account before it, access and refresh, is refused from then on (D108), and a password-changed notice is queued in the same transaction for the [background worker](#the-background-worker) to deliver |
| `GET` | `/api/users/me` | bearer | the caller's own profile |
| `PUT` | `/api/users/me` | bearer | display name only — an `email` or `role` field is rejected, not ignored |
| `GET` | `/api/languages` | public, rate-limited per source | every live language: code, name, RTL flag, default flag |
| `GET` | `/api/resources/{lang}` | public, rate-limited per source | that language's whole catalogue as one flat `{key: value}` object |
| `GET` | `/api/lookups/{type}` | public, rate-limited per source | one named list — `{"lookupId":…,"code":…,"name":…}` per live row, ordered |
| `POST` | `/api/admin/lookups` | admin | adds a row to a list, creating the list if the category is new |
| `PUT` · `DELETE` | `/api/admin/lookups/{id}` | admin | edits the `name`, or retires the row (soft delete) |
| `POST` | `/api/admin/languages` | admin | adds a language |
| `PUT` · `DELETE` | `/api/admin/languages/{code}` | admin | edits display name and RTL flag, or retires the language |
| `PUT` | `/api/admin/languages/{code}/default` | admin | moves the default flag, in one transaction |
| `GET` · `POST` | `/api/admin/resource-keys` | admin | paged, searchable key list; or a new key with its first translations |
| `PUT` | `/api/admin/resource-keys/{id}/values` | admin | replaces the whole translation set for one key |
| `DELETE` | `/api/admin/resource-keys/{id}` | admin | retires the key and every translation under it |
| `POST` | `/api/uploads` | bearer | `multipart/form-data`, exactly one part named `file` → 201 with the stored record; off in production (`upload.enabled`), 404 for a signed-in caller when off |
| `GET` | `/openapi.json` | public, rate-limited per source | the OpenAPI document generated from the handlers and DTOs; off in production (`docs.enabled`), 404 when off |
| `GET` | `/docs` | public, rate-limited per source | that document rendered to read: one page, whose renderer is one versioned script from one CDN checked against a hash. A reading view — no console, nowhere to enter a token; a token goes in an `Authorization` header, is never persisted and never echoed. Same `docs.enabled`, same 404 when off |
| `GET` | `/health` · `/health/ready` | public | liveness; readiness over Postgres + Redis |
| `GET` | `/ws` | bearer **or** subprotocol | WebSocket upgrade, verified before the 101 and bound to that account — the contract is [below](#realtime-websocket) |

Passwords are Argon2id, hashed and verified on a blocking pool, never reversible.
Access tokens are HS256 JWTs verified on signature, expiry, issuer, **and** audience.
Refresh tokens are stored as a SHA-256 hex digest — the plaintext leaves the process
exactly once, in the response that issues it — and are single-use: redeeming one
consumes it in a single guarded `UPDATE`, so a replay loses the row-level race and is
detected rather than quietly issuing a second pair (D25). An unknown email and a wrong
password return the same body *and* take the same time, because the unknown-email path
verifies against a dummy hash instead of returning early. Email addresses are one
account whatever their casing: request bodies canonicalise the address as they
deserialize and the unique index is keyed on `lower(email)`, so registration, sign-in,
and the per-account rate-limit counter cannot disagree about who is being attacked
(D27). A bearer token proves *identity* only — the caller's role is read off the account
row the guard loads, never off the token's claim, so a demotion takes effect on the next
request rather than when the token happens to expire (D28). The same read is how a password
reset ends the sessions before it: every token carries the account's session version, a reset
moves it on, and the guard refuses a token whose version is not the account's (D108). Nothing
else moves it.

Password reset is one request, not two: `forgot-password` mails a six-digit code and
`reset-password` takes the address, the code, and the new password together — there is
no verify step and no intermediate ticket to leak (D30). The code is stored as a SHA-256
digest and compared in constant time, expires, is capped at a small number of wrong
guesses, and is marked consumed inside the same transaction that accepts it. A wrong
guess still costs an attempt: the failure commits rather than rolling the counter back,
because a rejection that rolled back would hand out unlimited free tries against a
20-bit secret. Both endpoints are enumeration-resistant in body **and** time — an
unknown address gets the same empty 202 as a known one, the send is detached from the
response so SMTP latency cannot be measured, and a configured floor holds every
response to the same minimum duration. Rate limiting keys on the recipient address as
well as the source and the account, so a rotating source cannot mail-bomb one inbox
(D33). A successful reset ends every token the account holds, refresh and access alike
(D108), and tells that account its password changed — as a row written inside the same
transaction and delivered afterwards by the [background worker](#the-background-worker),
so a relay that is down changes neither the answer nor its timing, and a notice that
cannot be sent right now is retried for a day rather than lost. The reset **code** email is
still sent on a detached task and is not queued: a durable row for it would hold a live
one-time code, and the plaintext is meant to exist only in the email (D31/D55).

**Sign-out ends a refresh token, not an access token.** `POST /api/auth/logout` takes the
refresh token in its body, consumes it through the same guarded `UPDATE` a refresh uses,
and answers 204 whatever state the token was in, so the answer says nothing about the
token. A client discards both of its tokens whatever comes back, a `429` included. The
access token issued with it, and any socket opened with that access token, last until it
expires: up to `auth.access_ttl_secs`. Only a password reset ends access tokens early, and
it ends every device's (D108, D110). The route needs no `Authorization` header, because
the access token of a tab left idle has usually expired.

Repeated credential failures escalate rather than merely being counted. A flat window
alone lets an attacker who paces just under the threshold guess forever, so each subject
— a source address per endpoint, and an account — carries a failure tally and an
escalation step beside its attempt counter. Filling the tally sets a penalty whose delay
doubles with each filled window up to a ceiling, and the escalation step expires after a
quiet period, so somebody who mistypes their password twice a year is not treated as
somebody mid-attack. The delay is not scheduled anywhere: the penalty key's **TTL is the
delay**, so Redis expiry is the timer. Being refused is not failing, a malformed body is
not failing, and an internal fault is our failure and not the caller's — none of the
three escalates anything, which is what keeps a database outage from becoming a mass
lockout that outlives it. A successful sign-in clears the account's escalation and
deliberately not the source's: clearing the source would hand a complete bypass to
anyone holding one valid account of their own (D34). Every 429 is byte-identical
whatever caused it — a flat budget, a penalty being served, a counter store that cannot
be reached, or one of the five public reads over its own separate budget — so a refusal
answers no question about who has been guessing, or about which limiter refused.

Both localization routes are public, and that is the point rather than an oversight: the
SPA has to render its login screen in the visitor's language, and a visitor at the login
screen has no credential by construction, so requiring a bearer token to fetch the string
for the word "Password" would be a circular dependency. Neither route echoes its path
segment anywhere; a malformed language code is 422 before either the cache or the database
is touched, because the code is interpolated into a cache key and the handler parses it
into a validated newtype the service signature cannot be called without. An unknown or
retired language is 404, which is deliberately a different answer from `{}` with 200 —
that means the language is live and has no strings yet. The catalogue is one flat object
with no envelope, and it is a sorted map, so the same content is the same bytes every
time.

**The two reads are cached, and one dead Redis gets three different answers out of this
process.** Each response body is stored under `i18n:v1:…` for five minutes and served back
verbatim; an unreachable Redis is a miss, not an error, so the endpoints answer 200 from
Postgres and log a warning. The public-read limiter in front of them fails open on the same
outage and for its own reason: it bounds load on an unauthenticated path rather than guarding
a secret, so a counter it cannot reach admits the read and logs (D72). The **credential**
limiter is the one that fails closed — the same outage refuses every credential endpoint with
a 429, because there the counter *is* the defence against guessing and has no source of truth
to fall back to (D22). And `/health/ready` reports 503, because an instance that can
authenticate nobody is not ready however well it localizes. Three verdicts about one dead
dependency — serve the reads, refuse the credentials, degrade readiness — held together by one
test so unifying them fails loudly (D36/D37). Lookup lists join them under `lookup:v1:…` on
the same terms.

**The write surface invalidates what it changed, after the commit and never before.**
A forget that ran first would race the transaction it belongs to: a concurrent read could
repopulate the key from the pre-commit row and strand it for the whole TTL. So the order is
commit, then forget, and the forget is awaited rather than detached — a caller that gets 200
has had its key dropped. A forget that fails logs and still returns 200, because the write
is durable and the TTL bounds the staleness; refusing here would tell the client its edit
was lost when it was not (D40). Replacing a key's translations forgets the **union** of the
languages before and after, so a translation removed in the same request cannot survive in
the catalogue it was removed from, and deleting a key forgets every live language at once.

Administrator routes are guarded twice, on purpose. A `require_role` layer wraps the whole
admin tree, so a route mounted there is guarded by construction rather than by remembering;
each handler then takes an `AdminActor` it cannot be called without, so a route mounted
*outside* that tree still cannot compile without the check (D46). The role comes off the
account row both times, never off the token claim (D28) — a promotion or demotion lands on
the next request, which is what makes `grant-admin` work on a token issued before it. A
non-administrator gets 403 and reads no row beyond the identity lookup the guard itself
needs; both facts are pinned by a test that enumerates the router's own paths rather than a
hand-kept list, so a new admin route that forgets its guard fails the suite.

**An upload's type is the server's decision, and the sender's filename never names a file.**
`POST /api/uploads` takes one `multipart/form-data` part called `file` from any signed-in
account, and the declared content type on that part is not read anywhere on the path — the
allowlist is PNG, JPEG and PDF and it matches on the leading bytes, so a `.png` that is really
an executable is a 415 and a correct file mislabelled `application/octet-stream` is accepted.
The file lands under a name the server generated — 32 hex characters of randomness plus the
extension the allowlist entry chose — so the sender's filename is never a path, is never
concatenated into one, and is kept only as a display label on the row and in the response. It
is also never logged, at any level, on any path: a filename is routinely somebody's medical
result or severance letter, and a log line is forever. The record carries the label, the
decided type, the byte count and the uploading account, which is what makes "may this caller
see this file" a question a retrieval slice can ask. The failures are 401 without a credential,
413 over `upload.max_bytes`, 415 for bytes matching no allowlist entry, 422 for a body that is
not one part named `file` or for a filename the validator rejects, and 500 if the disk or the
database refuses — each in the same envelope with its own stable code. Where uploads are
switched off (`upload.enabled`, which production ships `false`), a signed-in caller gets the 404
of an unknown path instead, whatever the body and before any of it is read; the 401 and the 413
for a declared oversize are unchanged, so a caller with no credential cannot tell on from off.

**Nothing reads an uploaded file back out.** There is no download route, no listing route, and
no response anywhere that carries a stored name. That is this slice's deliberate limit rather
than an oversight: delivery is a second surface with its own authorization question, its own
content-disposition hazards and its own caching story, and the row is what makes it buildable
later. Until it exists, an uploaded file is reachable only from a shell on the box.

**A socket is authenticated before it exists, and the whole client contract is published.**
`GET /ws` verifies the token and loads the account row *before* the handshake completes, so
there is no moment at which an unauthenticated party holds a connection, and the socket is
bound to the verified token's subject rather than to anything the client sent. Everything a
separately deployed SPA needs — how the token travels, what a message looks like on the wire,
how often the server checks the client is alive, and what each close code means and whether to
reconnect on it — is [Realtime WebSocket](#realtime-websocket) below, in a form that needs no
Rust. Pushing to a person is one call: it reaches every connection that account holds on this
instance, then travels one Redis channel so the other replicas deliver to theirs. The first
production caller is the password reset, which pushes `session.revoked` and then closes those
sockets, because a socket authenticated once and held open would otherwise be a session that
revocation does not reach — and the password-changed email already says every session was
signed out.

**The request-body limit is one per routing surface, applied at that surface's mounting.**
It used to be a single layer over the whole router, which made a per-route cap impossible to
express — a body limit only tightens inwards, so the outermost one is the only one that ever
fires, and an upload route under a 1 MiB global would have refused at 1 MiB however
`upload.max_bytes` was set. Every JSON route now keeps `server.max_body_bytes` (1 MiB,
unchanged) and the upload route alone carries `upload.max_bytes`, from which both its
`RequestBodyLimitLayer` and its `DefaultBodyLimit` are read — the second because axum's
`Multipart` obeys a different mechanism with its own 2 MiB default, and leaving it alone would
have silently made 2 MiB the real cap. The cost is stated rather than hidden: the old shape's
failure mode was "a forgotten route gets 1 MiB" and this one's is "a forgotten route gets no
limit at all", which is bought with a matrix test over every body-accepting route instead of
with a comment. One thing changed for routes outside the upload slice: an oversized body with a
declared `Content-Length` used to come back as the limit layer's bare `413` with a `text/plain`
body, and now comes back in this API's envelope with the code `PAYLOAD_TOO_LARGE`.

| Piece | State |
|---|---|
| Router, middleware, graceful shutdown | working |
| Layered config + environment overrides | working |
| Structured logging, pretty or JSON | working |
| `AppError` → HTTP envelope | working — every variant maps to one status and one stable code |
| Postgres pool + `GET /health/ready` | working — liveness (`/health`) and readiness (Postgres + Redis) are split |
| `Repository<E>` / `UnitOfWork` / `QueryOptions<E>` | working, generic — `user`, `refresh_token`, `password_reset_code`, `language`, `resource_key`, `resource_value`, `lookup`, and `upload` are its entities (D14/D16/D17) |
| `migrate up`/`down`/`status` · `grant-admin` | working over eleven migrations: `users`, `refresh_tokens`, canonical-lowercase email, `password_reset_codes`, `languages`, `resource_keys`, `resource_values`, `lookups`, `uploads`, `outbox_messages`, session versions. `grant-admin <email>` promotes an account from the shell — the only way to make the first administrator, since no endpoint may (D47) |
| Argon2id hashing · JWT issue/verify · `CurrentUser` | working |
| Password reset by emailed OTP | working — six-digit code, hashed at rest, single-use, TTL- and attempt-bounded, enumeration-resistant in body and time (D30) |
| Rate limiting on the credential endpoints · the five public reads | working — the credential half is Redis-backed, keyed per source, per account, **and** per recipient address, and fails closed (D22/D33); repeated failures escalate, the delay doubling per filled window up to a ceiling, decaying after a quiet period, and cleared for an account by a successful sign-in (D34). The public reads are the opposite posture: charged per source address at their mounting rather than in the handler, against **one** flat bucket shared by all five (`rl:pub:{ip}`, `rate_limit.public_read_max_requests` per `rate_limit.public_read_window_secs`), with no escalation, no `Retry-After`, and **fails open** — an unreachable counter store serves the read and logs a warning (D72). `/health`, `/health/ready` and `/ws` carry no request-rate limit at all, by decision rather than by omission: a test classifies every route literal in the router, so a new public route is limited, handler-limited, or excused by name |
| Redis handle · SMTP transport · upload directory | held in `AppState`; the cache backs rate limiting **and** the localization read-through, `MailTransport` sends the reset code, and the upload directory — created and verified writable at boot, whether uploads are on or off, or the process exits before it binds — has a writer wherever `upload.enabled` is true |
| Database-driven i18n | working — `languages` / `resource_keys` / `resource_values`, two public reads, five-minute read-through that degrades open (D37), invalidated after every administrator write (D40) |
| Lookup lists | working — one `lookups` table partitioned by a free-form `lookup_type` (D39), one public read per category, cached and invalidated on the same terms |
| Administrator write surface | working — eleven guarded routes over lookups, languages, and resource keys. Identifiers are immutable (D42), uniqueness collisions surface as 409 (D44), and the guard is enforced twice (D46) |
| File upload | working — one authenticated route, one part, the type read off the leading bytes against a three-entry allowlist (PNG/JPEG/PDF), a server-generated storage name, and one row per file recording owner, label, type and size. The cap is `upload.max_bytes`, carried by that route's own body limit. Switched by `upload.enabled`: on by default and **off in production**, where the route stays mounted and answers a signed-in caller 404, because nothing yet bounds what one account stores (D104) |
| Outbound email | working — every message is assembled by one envelope (the `From` from configuration, the recipient parsed as the header-injection defence) with one module per body: the reset code, and the password-changed notice. Bodies are compiled in, not `resource_values` rows. The reset code is sent from the request's own detached task; the password-changed notice goes through the queue below |
| Background worker | working — one loop per instance, in the API process, on two timers: it delivers queued notices from `outbox_messages` **at least once** (a duplicate is possible, a loss is not) and deletes settled rows older than `worker.retention_days`. One message kind uses it today, the password-changed notice. A notice that exhausts its attempts is kept, counted and logged, never deleted, and an operator re-queues or discards it by hand. The contract is [below](#the-background-worker) |
| Outbound SMS | built, and **nothing calls it** — `SmsClient` behind `ISmsSender`, held on `AppState`, exercised only by `tests/sms.rs` against a local mock server. No provider is chosen and no phone number is stored anywhere, so there is nothing to send to; a caller owes a per-recipient throttle and a verification flow first (D57) |
| `GET /ws` upgrade | working — the token rides a subprotocol offer or `Authorization`, is verified and its account loaded before the 101, and the connection is bound to that account. Capped at eight per account per instance, pinged every 30 seconds, reaped at 90, closed at the token's own expiry and on shutdown. The contract is [below](#realtime-websocket) |
| Realtime push | working — one call reaches every connection an account holds: this instance's registry first, then one Redis channel (`ws:v1:push`) for the other replicas, which discard what they published themselves. A password reset is its first caller and pushes `session.revoked` before closing those sockets with `4001`. At most once, no replay, no receipts: a push to an account with nothing connected is dropped, not queued |
| Subscriptions, rooms, presence, broadcast-to-all, client-to-server messages | **not built** — a socket receives everything addressed to its account and subscribes to nothing, so there is nothing to resubscribe to after a reconnect. Inbound frames are size-capped and discarded. D11's contract is therefore *partly* discharged: envelope, heartbeat and close codes are defined; resubscribe semantics are not, because there are no subscriptions |
| Server-side string resolution · `Accept-Language` | **not built** — the API hands the SPA a catalogue and the SPA resolves; a resolver module arrives with the first server-rendered string (D38, D97) |
| Administrator demotion | **not built** — `grant-admin` promotes and there is no reverse, in the CLI or on the wire. `UPDATE users SET role = 'user'` is the answer until one exists (D47) |
| Retrieving, listing, or deleting an uploaded file | **not built**, on purpose — no route reads one back out and none returns a stored name. Nothing quotas an account and nothing reclaims an orphan either: the row is inserted before the bytes are written and committed after, so a failure in between leaves a file no record names and nothing sweeps it up |

A `migrate` command that fails to reach the database exits non-zero without ever
binding a port.

## Quick start

```bash
cp .env.example .env               # set APP__DATABASE__URL and APP__AUTH__JWT_SECRET
docker compose up -d               # Postgres 18 + Redis (both are required now)
                                   # unchanged by the `observability` profile, which is opt-in: see Observability
cargo run -- migrate up            # applies all eleven migrations
cargo run                          # start the server
curl localhost:8080/health         # {"status":"ok"}

curl -sX POST localhost:8080/api/auth/register \
  -H 'content-type: application/json' \
  -d '{"email":"a@example.com","password":"<8 to 128 characters>","fullName":"A"}'
# → 201 {"accessToken":"…","refreshToken":"…","expiresIn":900}

curl -s localhost:8080/api/users/me -H "authorization: Bearer <accessToken>"
# → 200 {"id":1,"email":"a@example.com","fullName":"A","role":"user","createdOn":"…"}

curl -isX POST localhost:8080/api/auth/forgot-password \
  -H 'content-type: application/json' -d '{"email":"a@example.com"}'
# → 202, empty body — same for an address that does not exist. The code only ever exists
#   in the email; a send that fails logs a warning without it, and the answer is still 202.

curl -isX POST localhost:8080/api/auth/reset-password \
  -H 'content-type: application/json' \
  -d '{"email":"a@example.com","code":"123456","newPassword":"<8 to 128 characters>"}'
# → 204, empty body. Every token the account held before it, access and refresh, is now
#   refused, and a notice that the password changed is queued in the same transaction.
#   The background worker sends it within a poll interval — 5 seconds by default — and
#   keeps retrying for a day if the relay is down.

curl -s localhost:8080/api/languages            # no Authorization header — public by design
# → 200 [] on a fresh database: nothing is seeded, so the list is empty until rows exist

curl -s localhost:8080/api/resources/en
# → 200 {"GENERAL_SAVE":"Save",…} for a live language, {} for one with no strings,
#   404 for one that does not exist, 422 for a code that is not a language tag

curl -sX POST localhost:8080/api/uploads \
  -H "authorization: Bearer <accessToken>" -F 'file=@photo.png'
# → 201 {"id":1,"filename":"photo.png","contentType":"image/png","byteSize":…,"createdOn":"…"}
#   The file is on disk under ./uploads as 32 hex characters and an extension the server
#   picked; nothing returns that name and no route reads the file back. 415 if the bytes
#   are not PNG, JPEG or PDF — whatever the part declared — 413 over upload.max_bytes, 422
#   for a body that is not exactly one part named `file`, and 404 where uploads are switched
#   off: upload.enabled is true here and false in production.
```

Nothing is seeded, so the write surface is how the database gets its first row — and the
first administrator is made from the shell, because no endpoint may promote anybody:

```bash
cargo run -- grant-admin a@example.com
# → promotes the account and says so; re-running says "already an administrator" and
#   writes no row, so a deploy script may call it every time

curl -sX POST localhost:8080/api/admin/languages \
  -H 'content-type: application/json' -H "authorization: Bearer <accessToken>" \
  -d '{"code":"en","name":"English","isRtl":false}'
# → 201. The same token that got 403 a moment ago now works: the guard reads the role
#   off the account row, so the promotion lands without reissuing anything (D28).

curl -sX POST localhost:8080/api/admin/resource-keys \
  -H 'content-type: application/json' -H "authorization: Bearer <accessToken>" \
  -d '{"key":"GENERAL_SAVE","values":[{"languageCode":"en","value":"Save"}]}'
# → 201 {"resourceKeyId":1,"key":"GENERAL_SAVE",…}, and `/api/resources/en` shows it on
#   the next request rather than in five minutes — the write forgot the key it changed

curl -s 'localhost:8080/api/admin/resource-keys?search=SAVE&page=1&pageSize=20' \
  -H "authorization: Bearer <accessToken>"
# → 200 {"data":[…],"totalCount":1}. `%` and `_` in the search term are literals, escaped
#   before the LIKE, so searching "100%" cannot also match "1000".
```

`APP__AUTH__JWT_SECRET` has no committed default and the server will not start without
one — a signing key in a repository is a signing key in every clone. Anything ≥ 32
bytes works locally; production takes it from the environment, never a file.

The server connects to Postgres before it binds — an unreachable database logs and
exits non-zero rather than serving requests it cannot handle, so `APP__DATABASE__URL`
must point at a reachable database (the compose one, by default). The integration
suite needs the same: it reads `TEST_DATABASE_URL`, and the router-tier files —
`tests/auth.rs`, `tests/health.rs`, `tests/rate_limit.rs`, `tests/password_reset*.rs`,
`tests/notifications.rs`, `tests/i18n_service.rs`, `tests/reference_data*.rs`,
`tests/languages.rs`, `tests/resource_keys.rs`, `tests/realtime.rs`,
`tests/realtime_fanout.rs` — additionally need Redis (`TEST_REDIS_URL`) because the rate
limiter fails closed without it. `tests/realtime_fanout.rs` needs it for a second reason:
it stands two routers with separate registries over one real cache and asserts that a push
through one reaches a socket held by the other, so an absent Redis fails the binary loudly
rather than quietly passing. Four files point at a port nothing listens
on, on purpose, and need no Redis at all: `tests/i18n.rs` is the one that proves the posture —
a read, a write, and an invalidation against an unreachable cache, all still 200 — and
`tests/admin_matrix.rs`, `tests/uploads.rs` and `tests/body_limits.rs` reach no cache because
every request in them is answered by a guard, a body limit, or the filesystem.
`tests/body_limits.rs` needs no database either, and `tests/sms.rs` needs no environment at
all: it starts the mock server it points `SmsClient` at.

`TEST_REDIS_URL` and `APP__REDIS__URL` point at the same instance in the sample env, and the
cache keys carry no database namespace — so a test run plants catalogues a locally running
dev server will serve back. Point them at different Redis databases if that matters to you.

The API runs on the host, not in compose. A rebuild loop through Docker is slower than
cargo's incremental build and buys nothing.

## Realtime WebSocket

Everything in this section is the client contract. An SPA is a separate deployment (D10), so
this is written to be implementable without reading any of this repository's Rust — and where
the two ever disagree, `src/utilities/realtime/message.rs` is the code and this is the bug.

### Connecting: the token rides a subprotocol offer

A browser's `WebSocket` constructor takes a URL and a list of subprotocols and nothing else —
it cannot set request headers — so the token travels as one of the offered subprotocol values,
beside a fixed name that marks the offer as this application's:

```js
const socket = new WebSocket("wss://api.example.com/ws", [
  "locknut.realtime.v1",  // the fixed protocol name
  accessToken,                 // the access token, verified before the handshake completes
]);
// → 101, and socket.protocol === "locknut.realtime.v1" — the server negotiates the
//   fixed name back and never the token, so a credential cannot end up in a response header.
```

The name is versioned on purpose: on the day the envelope or the close codes change
incompatibly there are old clients in browsers that this server cannot redeploy, so the server
can offer `…v1` and `…v2` at once during a rollout, and a client of a version the server has
dropped fails at *connect* time instead of connecting and misreading every frame. What that
failure looks like depends on the carrier, and it is worth knowing before you write the
reconnect loop. On the subprotocol carrier it is a **`401`** — the offer is where the token
lives, so an offer naming no version this server serves carries no credential it can read, and
it is refused with the same body as a bad token (see the table below). On the bearer carrier
the handshake completes with no negotiated name at all, which RFC 6455 §4.1 requires a
conforming client to fail on its own.

`Authorization: Bearer` is accepted too, and is checked **first** — that is how non-browser
clients and this repository's own tests connect. A request that sends that header has chosen
its carrier, so a malformed one is refused rather than falling through to the subprotocol
offer. Negotiation, though, is a property of what the client **offered** and not of the carrier
it authenticated with: the response names `locknut.realtime.v1` if the client offered that
name and carries no `sec-websocket-protocol` header if it offered nothing — so a bearer client
that offers nothing, like the first request below, negotiates nothing, and a bearer client that
also offers the name gets the name back.

```bash
curl -isN localhost:8080/ws \
  -H 'connection: upgrade' -H 'upgrade: websocket' -H 'sec-websocket-version: 13' \
  -H 'sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==' \
  -H "authorization: Bearer <accessToken>"
# → 101 Switching Protocols, and — because this request offered no subprotocol — no
#   sec-websocket-protocol header on the response

curl -isN localhost:8080/ws \
  -H 'connection: upgrade' -H 'upgrade: websocket' -H 'sec-websocket-version: 13' \
  -H 'sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==' \
  -H "sec-websocket-protocol: locknut.realtime.v1, <accessToken>"
# → 101 with `sec-websocket-protocol: locknut.realtime.v1` — the name, never the token
```

**`/ws?access_token=…` is refused, and it is the one carrier that will stay refused.** The
access log records the full request URI, so a token in the query string would be a live
credential in this process's own INFO log on every connect, and in every upstream proxy's
access log as well.

### The refusals, and why they all look the same

| Answer | Body | When |
|---|---|---|
| `401` | `{"error":{"code":"UNAUTHENTICATED","message":"unauthenticated"}}` | no token in either carrier; a subprotocol offer that does not contain `locknut.realtime.v1`, **however good the token beside it** — including an offer of some other version; an offer of the name alone; a token that is expired, signed with the wrong key, carrying the wrong issuer or audience, or structurally malformed; or a valid token whose account does not exist or has been soft-deleted; or a token issued before the account's latest password reset |
| `429` | `{"error":{"code":"RATE_LIMITED","message":"rate limited"}}` | the account already holds `realtime.max_connections_per_user` connections **on this instance** |
| `400` | axum's | a plain `GET /ws` with no upgrade headers — it says the request was not a handshake, which is true of authenticated and unauthenticated requests alike |
| `405` | — | any other method. `/ws` is a `GET`-only surface mounted on its own, so a `POST` to it is a method-router `405` rather than the `413` every body-accepting surface answers with |

Every cause of the `401` returns the same status, the same code and a **byte-identical body,
deliberately**: distinguishing "no credential" from "a bad one" from "no such account" tells
somebody guessing which half of the guess was right. Do not branch on it — refresh the token,
and if that fails, sign in again. One caveat follows from the row above, and it is the reason
to bound that loop: a refused *offer* produces the same `401` as a refused token, so refreshing
cannot fix it and retrying will fail identically forever. Cap the reconnect attempts, and when
a connect with a freshly issued token is still refused, check that the offer names a version
this server serves before blaming the credential.

The `429` refuses the *new* connection only: nothing already open is evicted and none of it
receives a close frame. Slots free themselves as connections close, and a client that has
accumulated dead entries on a flaky network gets in once the heartbeat reaps them — up to 90
seconds, not never.

**Authentication failure has no close code**, and that is the point of verifying on upgrade:
the refusal is an ordinary HTTP status before any socket exists, so a `401` from `/ws` is a
credential problem to be handled wherever the client handles every other `401`.

### The envelope

One JSON object per message, camelCase, exactly two fields:

```json
{"type":"session.revoked","payload":{}}
```

`payload` is `{}` when there is nothing in it and **never `null`**, so `message.payload.x` is
always an index into an object rather than a dereference of nothing. There is no `id`, no
`sentAt` and no `seq`: nothing is ever redelivered, so there is nothing to deduplicate against;
a timestamp would invite reasoning about an ordering this service does not guarantee; and a
sequence number would be a promise of gap detection, which needs a replay buffer that does not
exist. All three are additive later — ignore fields you do not recognise.

One message type today:

| `type` | Payload | Means |
|---|---|---|
| `session.revoked` | `{}` | the account's password was changed and every session was signed out. A close frame with `4001` follows immediately, on the same queue, so this message always arrives first |

**Nothing a client sends is read.** There is no client-to-server contract in this direction:
inbound frames are size-capped and discarded, there are no subscriptions, and a connection
therefore receives everything addressed to its account and has nothing to resubscribe to after
a reconnect.

### The heartbeat: the server pings, the client does nothing

The server sends a WebSocket **Ping every 30 seconds** (`realtime.heartbeat_interval_secs`).
A browser's transport answers it automatically, so **there is no client code to write** — no
application-level ping message, no timer, nothing to get wrong. Any inbound frame counts as
liveness, so a client that sends data but never pongs is not reaped either.

A connection that answers nothing is reaped after the interval times one more than the two
missed beats it is allowed — **90 seconds at the default interval**. The reap writes **no close
frame**: a peer that has ignored two pings will not read a third, so the client sees the
transport drop (`1006`) rather than a code, and should reconnect with backoff. The interval is
30 seconds because that sits below the 60-second idle timeout nginx and most load balancers
default to, so the ping doubles as the keepalive that stops an intermediary cutting a quiet
connection.

### Close codes, and what to do about each

| Code | Meaning | Reconnect? |
|---|---|---|
| `1001` Going Away | the server is shutting down — a deploy or a restart | **Yes, with backoff.** In a multi-instance deployment another instance is already serving; in a single-instance one the process is coming back. Not an error to show a user |
| `1009` Message Too Big | the client sent a frame over the inbound cap | **No.** The frame will be too big next time too — fix the client. Nothing this API defines requires a client to send anything |
| `4001` | session revoked: the account's password changed | **No — not on the same credential.** The upgrade refuses it with `401`, as it refuses every token issued before the reset, and its refresh token is dead too. Sign in again, then reconnect |
| `4002` | the access token that opened this socket expired | **Yes, with a fresh token.** Refresh, then reconnect — this is the ordinary end of a socket's life, not a fault |
| `4003` | the client fell behind its outbound queue | **Yes, and resynchronise.** Messages were missed and there is no replay, so refetch the state you care about rather than assuming you only missed what arrives after the reconnect. This code is the *only* signal that a client's view is stale, which is why the resynchronise half matters as much as the reconnect half |

`4001`–`4003` are in the `4000`–`4999` range RFC 6455 reserves for private use, so no registry
and no proxy has an opinion about them. A close with no code (`1006`) has three producers and
nothing on the wire tells them apart: a dead network, a heartbeat reap, and a frame or message
over the 32 KiB transport cap (the limits below). The first two are "reconnect with backoff";
the third repeats on every attempt, so a client that sends oversized frames reconnects, resends
and is dropped again — which is why the cap is published here rather than discovered.

**A socket does not outlive the access token that opened it.** At the token's `exp` the server
closes with `4002`, so every client reconnects at least every `auth.access_ttl_secs` — fifteen
minutes by default. That is deliberate: without it the WebSocket would be the one surface where
a fifteen-minute credential is good indefinitely, and it would be so silently.

**On shutdown every open socket gets `1001` before the process exits**, and the process waits
up to `realtime.shutdown_grace_secs` for those frames to be written. A client that is told is a
client that reconnects calmly; a client that is merely cut infers a crash.

### The limits, published rather than discovered

Each limit below is argued from what it protects. Where one carries a *measured* figure,
that figure is a **dated baseline off a named machine**, not a guarantee and not a
capacity the service claims anywhere else.

**The baseline: 2026-09-22, commit `845a1a3`.** One instance, 10,000 concurrent
connections, every setting at its committed default, held across one full 900-second
token lifetime — including the moment all 10,000 tokens expired together, every socket
closed with `4002` and the population reconnected: all 10,000 back within 1.42 s, 0.40 s
from the first `4002` to the full population being open again. `CAPACITY RUN · passed`,
no findings, 21 m 24 s, and not one of the 20,000 handshakes was refused at any status.
Delivery p99 over the two steady-push windows was **2.20 ms** for a push originating on
the connection's own instance and **0.67 ms** for one that crossed instances, over 95,864
frames. "Running the realtime load test" below is how to produce another.

The machine it came off, because a number without its rig is not a result:

```
processor   Intel(R) Core(TM) i9-14900KF · 32 logical cores
memory      31.2 GiB total · 24.2 GiB available at the start
kernel      7.0.3-arch1-2 · release build
database    postgres 18.4 · localhost, competing for the same cores
cache       redis 8.8.0 · localhost, competing for the same cores
```

One instance and a publisher on loopback — no proxy, no TLS — one constant message of
about forty bytes, logging off and no background worker beside the instance. **The
generator and the server live in the same process**, so every latency and every memory
figure below is an *upper bound on the server's*: each includes a client half a real
deployment never pays for. That qualifier travels with the figure. A number published
without it is wrong rather than rounded.

**A client too slow to drain is disconnected, not sent a smaller message.** Each connection has
an outbound queue **32 messages** deep. When it fills, the connection is closed with `4003` and
removed — the message is not silently dropped and nothing is truncated to make it fit. A
dropped message would leave a client quietly wrong with no way to find out; a dropped
connection is a visible, recoverable event, and the reconnect is the resynchronisation point.

*Measured 2026-09-22:* the boundary is **`(32, 64]`**, identically on both paths — a burst of
32 was absorbed with the connection still open, 64 closed it with `4003`, for a push raised on
the connection's own instance and for one arriving over Redis alike. Half of that is arithmetic
rather than measurement: the channel is the depth plus one with a slot held back for the close,
so 32 fitting a queue nothing has drained, and the 33rd closing it, are true by construction.
What the run adds is that the code matches the depth published here, and that the
cross-instance path absorbs exactly as much as the local one — a subscriber handing over a
batch without yielding would have shown as a smaller figure there, and did not.

**Eight connections per account, per instance** (`realtime.max_connections_per_user`) —
comfortably above the two-tabs-and-a-phone case. The ninth is the `429` above. Note the *per
instance*: N replicas admit N × 8 for one account, so this is a resource bound rather than a
security boundary.

*Measured 2026-09-22:* **≤ 269.2 KiB resident and ≤ 2.00 descriptors per connection**, so one
valid token held at the cap pins **≤ 2.10 MiB and ≤ 16 descriptors** on an instance. The price
is transport buffers rather than registry bookkeeping, and it is paid per connection: 10,000
idle connections sat at 2646.1 MiB resident and 20,048 descriptors, and the process's share of
that 32-core machine fell to 0.1% across a 180-second idle hold. After the whole population
expired and reconnected the same process held 3105.8 MiB — resident memory did not return to
its pre-wave level, by 459.8 MiB over 10,000 reconnects. One cycle cannot tell allocator
retention from a per-cycle leak, so that is recorded and called neither; size an instance from
the post-wave figure.

**The inbound cap is 16 KiB per frame, and `1009` above it is best effort.** The transport
refuses any frame — or any fragmented message — over **32 KiB** before this application's code
sees it, and a refusal at that level writes no close frame at all. So, precisely: a frame over
16 KiB and up to 32 KiB is closed with `1009`; a frame or message over 32 KiB drops the
connection with **no code** (`1006`), indistinguishable from a dead network. A client must not
rely on `1009` to discover that it is sending oversized frames — it must not send them.

**Nothing is stored, replayed, acknowledged or ordered across instances.** A push to an account
with no live connection anywhere is dropped, not queued for later delivery. A message published
while an instance's Redis subscriber is reconnecting is lost. Two messages sent from *one*
instance to one account arrive in the order they were sent; two sent from *different* instances
have no defined order. Reconnect-and-refetch is the recovery for all of it.

**One Redis channel carries every push in the cluster, and its ceiling is one subscriber's.**
Every instance decodes every message on `ws:v1:push`, including the ones it published itself,
so the rate a single subscriber can absorb bounds the cluster-wide push rate whatever the
instance count.

*Measured 2026-09-22:* **at least 128,000 messages/second** — a **lower bound, and not a
capacity**. The ladder doubled from 1,000/s and ran out of its eight rungs at 128,000/s with no
probe lost and the achieved rate still following the offered one, so the subscriber's
saturation rate was never found: what gave out was the generator's supply of rungs. Read it as
"no trouble seen below 128,000/s", never as "the limit is 128,000/s".

## Running the realtime load test

`tests/realtime_load.rs` hosts a real instance and its own generator in one process, opens a
population of real sockets against it, and carries them across one full access-token lifetime —
the moment they all expire together and all come back included. It is scaled by the environment
and never by `#[ignore]`, so the small run is an ordinary integration test: `cargo test` runs it
on every push, at 64 connections with a ten-second token, in under half a minute. That run is the
rig's own test. It is nobody's capacity number.

A capacity run is started **by name**, never by setting the variable for the whole suite:

```bash
ulimit -n 65536
LOAD_TEST_CONNECTIONS=<N> cargo test --release --test realtime_load -- --nocapture
```

`LOAD_TEST_STORM_WINDOW` caps the reconnects in flight when the tokens expire (default: all of
them, which is the worst case); `LOAD_TEST_CONNECTIONS_PER_ACCOUNT` defaults to the committed cap
and is refused above it; `LOAD_TEST_TOKEN_TTL_SECS` shortens the lifetime for developing the rig,
and setting it labels the run "not a capacity run". Those four, plus the test database and cache
URLs, are the only environment this binary reads — and one that is set and does not parse is a
refusal naming it, never a quiet fall back to the small run.

Before starting one:

- **Linux.** Every resource figure comes from `/proc`. Elsewhere they print as `unavailable`,
  nothing panics, and the run is not a capacity run.
- **Descriptors.** Both ends of every connection live in the one process, so the rig refuses
  before it opens anything when the soft limit is below 2N plus 256, and the refusal names
  `ulimit -n` and the number to raise it to.
- **Nothing else on that Redis, and not alongside `cargo test`.** `ws:v1:push` is one global
  channel and every subscriber decodes every message on it, so a development server or a second
  suite would be inside every figure the report prints. A capacity run refuses to start unless
  `PUBSUB NUMSUB ws:v1:push` is zero — but it cannot see a subscriber that arrives afterwards,
  which is the other half of starting it by name.
- **Time and memory.** About 23 minutes at the committed token lifetime, and several GiB free:
  both halves of every connection are in the measured process, and the report records available
  memory at the start for exactly that reason.

**The verdict is the report's first line**, and it is three things in order: the judgement,
whether the run passed, and whether any window was processor-saturated. `CAPACITY RUN · passed`
is the only shape that is a record. `not a capacity run: …` names every reason it is not one —
`LOAD_TEST_CONNECTIONS` unset, so it is the small run; `LOAD_TEST_TOKEN_TTL_SECS` set, so the
lifetime the sockets crossed is not the committed one; an unoptimised build at a population
somebody asked for, where every latency is the compiler's as much as the server's; or not Linux,
where the `/proc` figures printed as unavailable. `failed with N finding(s)` in place of `passed`
means an assertion did not hold — and the run still tore down and still printed everything it
gathered, because a capacity run that fails is the most interesting one there will be.

A measurement window in which the machine was **80% busy or more** is marked `SATURATED` in the
phase and resource tables, and the verdict ends with `processor-saturated in: … — the bottleneck
in those windows is NOT SHOWN TO BE THE SERVER`. Read that literally rather than as a hedge: in
such a window a latency is mostly a wait for a core, and the generator, Postgres and Redis are
competing for the same ones. Eighty per cent is the rig's own heuristic, not a number this
service has an opinion about.

**A number without its rig is not a result.** No latency is asserted anywhere — a bound loose
enough for a shared runner is loose enough to pass a real regression — so every latency, rate and
resource figure is recorded only, and each is an upper bound on the server's, the generator being
in the same process. What can be quoted is the tuple and not the population alone: population,
duration, machine, settings, commit and date, which is why the report prints the machine it came
off and says so when the tree was dirty. The edges come with it: loopback, with no proxy and no
TLS; one instance and a publisher rather than a cluster; one constant message, so deliveries are
counted exactly and their order is not observable; logging off and no background worker running
beside the instance. The five settings such a number is a statement about — pool size and wait,
heartbeat, connection cap, token lifetime — are read out of `config/default.toml` by the run
itself rather than copied into it, and a second test in the same file holds them against the
configuration the published number describes. Since the run above was recorded that comparison
is an assertion rather than a note: move any of the five without recording a new run and the
small run fails, naming what drifted.

## The background worker

Every instance of this service runs one background worker beside the HTTP server: same
process, same binary, started when the server starts and stopped when it stops. It is not a
separate deployment, and it does **not** run under `migrate` or `grant-admin` — those do their
work and exit.

It runs two timers, and both fire once immediately at startup, so a fresh process picks up
whatever the last one left behind before it waits for anything.

**Delivery**, every `worker.poll_interval_secs` (5 by default). It looks in the
`outbox_messages` table for notices that are due, hands them to the SMTP relay one at a time,
and records what happened. One kind of message goes through it today: the "your password was
changed" notice, written into the same database transaction as the password reset itself. If
the reset commits the notice exists; if the reset fails so does the notice. There is no window
where one happened and the other did not.

**The sweep**, every `worker.sweep_interval_secs` (3600). It deletes settled rows older than
`worker.retention_days` — delivered notices, expired refresh tokens, expired reset codes — and
counts the notices that could not be delivered at all.

### The guarantee

**At least once: a duplicate notice is possible, a lost one is not.**

That is the whole contract, and the two halves are bought separately. Nothing is lost because
the notice is a committed database row before the request is answered, and a row is only ever
marked done *after* the relay has taken the message: a process that is killed, crashes, or is
deployed over mid-send leaves the row as it was, and a later pass sends it. A duplicate is
possible for exactly that reason — if the relay accepted the message and the process died
before that could be written down, the next pass sends it again. A duplicate "your password was
changed" email is a nuisance; a missing one is a security notice that nobody received, so the
trade is made in that direction on purpose.

**What the guarantee does not cover.** The password-reset **code** email is not queued: it is
sent from the request's own detached task, at most once, and a failure is a log line. That is
deliberate — a durable row for it would park a live one-time code in the database in plain
text. The realtime `session.revoked` push is at most once for its own reason: a replayed one
would disconnect the owner later for nothing. Only the password-changed notice is durable.

### Migrate before you deploy

The queue is a table. `migrate up` creates it — `outbox_messages`, the tenth migration — and
that migration only adds, so **migrate first, then deploy the binary** is always safe. The
reverse is not.

Against a database without that table, this is what it looks like:

- **Every password reset fails at the last step.** `POST /api/auth/reset-password` answers
  `500` with `{"error":{"code":"INTERNAL","message":"database error"}}`, and the whole reset
  rolls back: the password is *not* changed, the one-time code is *not* spent, and the same
  code still works once the table is there. `POST /api/auth/forgot-password` keeps working and
  keeps mailing codes, so what you have is people who asked for a reset and cannot finish one.
- **One `ERROR ... request failed` per attempt**, and this is the line that names the problem:
  its `source` field carries the database's own words, `relation "outbox_messages" does not
  exist`.
- **One `WARN` per poll interval per instance**, `the worker's tick ended on a database error`,
  tagged `tick=delivery`. Note that this line reports only `error=database error`: worker log lines
  deliberately do not render the underlying cause, so it does **not** name the missing table.
  Do not try to diagnose from it — the request line above is where the diagnosis is.

**What to do:** apply the migration against the same database (`cargo run -- migrate up`, or
whatever runs it in the deployment) and the next poll carries on as normal. There is nothing to
back-fill and nothing to replay: the resets that would have queued a notice failed whole, so no
notice is owed to anyone and no password was changed without its owner being told.

### Undeliverable notices

A notice that spends its whole attempt budget is marked `failed_at` and is never attempted
again. It is **never deleted** — not by the sweep, not by anything — because it is the only
record that an account holder was not told their password had changed.

Where it shows up:

- **Once, when it happens** — an `ERROR` beginning `the notice is undeliverable`, carrying the
  message id, the kind, the account id and the attempt count.
- **Every sweep tick while the count is above zero** — a `WARN` beginning `notices are marked
  undeliverable and will never be attempted again`, with `undeliverable=<count>`. It is logged
  whether or not `worker.sweep_enabled` is on: that switch governs deletion, not observation.
- **In the database:**

```sql
SELECT "outbox_message_id", "kind", "user_id", "attempts", "created_on", "failed_at"
  FROM "outbox_messages"
 WHERE "failed_at" IS NOT NULL
   AND "delivered_at" IS NULL
 ORDER BY "failed_at";
```

Both halves of that `WHERE` matter. A row carrying **both** `failed_at` and `delivered_at` was
delivered — it is the cosmetic leftover of a notice that went out twice — so it is not
undeliverable, it is not in the count above, and the sweep removes it with the other delivered
rows once it ages out. `failed_at` on its own is the undeliverable one.

**`attempts` counts pick-ups, not sends.** A row reading `attempts = 31` may have reached the
relay thirty-one times, or fewer, or not once. The counter goes up when the worker *takes* the
message, before it tries to send it, which is what stops a message that kills the process from
being retried forever. So do not read that column as "we tried to send this thirty-one times";
read it as "this was picked up thirty-one times". What actually happened to it is in the log,
under its message id.

Two more numbers worth having:

```sql
-- waiting to be sent, including anything a pass is holding right now
SELECT count(*) FROM "outbox_messages"
 WHERE "delivered_at" IS NULL AND "failed_at" IS NULL;

-- the oldest thing still waiting
SELECT min("created_on") FROM "outbox_messages"
 WHERE "delivered_at" IS NULL AND "failed_at" IS NULL;
```

A worker whose loop ends writes `a background loop ended before shutdown was asked for` at
ERROR at that moment (see the log table below). A worker that is wedged rather than dead
writes nothing of the kind, and `/health/ready` reports Postgres and Redis, not the worker,
so for a wedged worker a pending count that keeps climbing is the signal.

### Re-queuing or discarding one

There is no admin endpoint. There are two statements, and they are the whole interface.

**Re-queue** — clear the failure, give the message its budget back, make it due now. The next
poll picks it up, so it goes out within a poll interval.

```sql
UPDATE "outbox_messages"
   SET "failed_at" = NULL,
       "attempts" = 0,
       "next_attempt_at" = now()
 WHERE "outbox_message_id" = $1
```

**Discard** — delete the row, and with it the record that the notice never arrived. For when
the account is gone, or the address was never going to work and nobody is owed anything.

```sql
DELETE FROM "outbox_messages"
 WHERE "outbox_message_id" = $1
```

`$1` is the message id from the query above: substitute it or bind it, depending on how you are
connected. The re-queue statement is **the one the test suite runs** — it lives once in
`tests/worker.rs` and the block above is a byte-for-byte copy, so a change that breaks the
documented statement fails a test instead of being found by an operator at 3am. Change one,
change the other.

Re-queuing during an outage is not free: the message gets the full budget again, so if the
relay is still refusing mail it will spend another day burying itself. Fix the relay first,
then re-queue.

### What normal looks like in the log

At the production log level (`info`) a healthy worker is nearly silent — a delivered notice is
a `DEBUG` line, so you see it in development and not in production.

| Line | Level | Means |
|---|---|---|
| `the delivery worker started` | INFO | once per process, with both intervals and `sweep_enabled` |
| `the notice was delivered` | DEBUG | one notice reached the relay |
| `the notice was not sent; it stays pending and is due again after the delay` | WARN | one attempt failed. `retry_in_secs` says when the next one is, `attempts` / `max_attempts` how much budget is left |
| `the notice is undeliverable` | ERROR | the budget is spent; that row is now a dead letter |
| `notices are marked undeliverable and will never be attempted again` | WARN | the running count, every sweep tick while it is above zero |
| `the worker's tick ended on a database error` | WARN | the database was unreachable, refused a statement, or cancelled one that ran past `database.statement_timeout_secs`. The line does not say which. Nothing was lost; the next tick tries again |
| `a worker tick panicked` | ERROR | a bug. The loop carried on, and the notice that pass was holding goes out again once its claim expires |
| `a background loop ended before shutdown was asked for` | ERROR | a bug. `task` names the loop and `ending` how it ended. The service keeps answering without it, and nothing restarts the loop until the process restarts |
| `the sweep deleted settled rows older than the retention window` | INFO | with the per-table counts |
| `the sweep filled its batch on this table` | INFO | more rows are old enough to delete than one pass removes — see the batch size under [Configuration](#configuration) |
| `the delivery worker stopped` | INFO | the loop ended, at shutdown |

During a relay outage expect one WARN per poll interval per instance and nothing else: a pass
stops at the first failure rather than marching the whole backlog through a timeout apiece.

### Shutdown

On `SIGTERM` or `SIGINT` the worker stops picking up new messages immediately and gets
`worker.shutdown_grace_secs` to finish the pass it is in. That wait runs **concurrently** with
the WebSocket drain, so the process takes the longer of the two graces rather than their sum —
and it is that longer number which has to fit inside the orchestrator's termination grace
(Kubernetes allows 30 seconds by default, compose 10).

The last line of the process is `shut down cleanly` only when both halves finished: every
socket got its close frame **and** the worker finished its pass. Otherwise it is `shutdown was
not clean`, and the line above it says which half fell short. A pass abandoned at the deadline
loses nothing — nothing was written about the message it was holding, so a later pass sends it
again, which may be one of the duplicates the guarantee allows.

**With trace export on** ([Observability](#observability)), one more step runs after both drains
and before that last line: the queued spans are flushed to the collector. It comes after the
drains because closing a socket closes its span. Against a healthy collector it takes
milliseconds (203 ms from `SIGTERM` to exit in the walkthrough, flush included). It is bounded at
**5 s**, for a collector that accepts the connection and never answers. Past that the SDK gives
up, a WARN `the final trace export failed; spans still queued are lost` follows, and the verdict
is still last. A failed flush does not make the shutdown unclean: a lost trace is not lost work.
So with export on, **the termination grace must exceed the drain grace plus the flush bound: 5 s
+ 5 s + 7 ms, more than 10.007 s.** Compose's default of 10 s is short of it by a hair, so the local
`app` in `observability/local.yaml` sets `stop_grace_period: 15s`, and Kubernetes' 30 s covers it. With export off nothing changes.

## Request ids and the access log

**Every response carries one `x-request-id` header**: 32 lowercase hex characters, 128 bits
from the OS random source, new for every request. The server generates it. An `X-Request-Id`
a client sends is never read, echoed or logged. It is a header and nothing else: no response
body carries it, and the error envelope is the same two fields. Every response except a
preflight also names it in `access-control-expose-headers`, so an SPA on another origin can
read it:

```js
const requestId = response.headers.get('x-request-id');
```

Quote it when reporting a failure. It finds the server's side of that one request, including
the cause of a 500 whose body says only `INTERNAL`. If the OS random source ever fails, the
value is `unavailable`, a WARN says so, and the request is served anyway.

### Finding a request's lines

Every line written while a request is handled carries the request's span, and the span has
five fields: `method`, `uri` (the raw path and query, as sent), `version`, `request_id` (the
header's value), and `route`, the matched template (`/api/admin/lookups/{id}`), or `unmatched`
when no route matched. No request header is ever recorded. The span also covers work a
request leaves running after it has answered: the reset email's send, the session-revoked push
after a password reset, and a WebSocket for as long as it stays open.

In production's JSON format the event's own fields are at the top level and the span's are
not. `request_id` and `route` sit at `span.request_id` and `span.route`, again in `spans[0]`,
and **never at the top level**. The access-log line for one request (one line in the log,
indented here):

```jsonc
{
  "timestamp": "2026-09-23T04:07:15.110654Z",
  "level": "INFO",
  "message": "finished processing request",
  "latency": "1 ms",
  "status": 200,
  "target": "tower_http::trace::on_response",
  "span": {
    "method": "GET",
    "request_id": "89e0fa627db3dab0be0d3c41234d4edb",
    "route": "/api/lookups/{type}",
    "uri": "/api/lookups/colours",
    "version": "HTTP/1.1",
    "name": "request"
  },
  "spans": [{ /* the same object as "span" */ }]
}
```

`status` is a number and `latency` a string. A line logged outside any request has no `span`
at all.

```bash
jq -c 'select(.span.request_id == "89e0fa627db3dab0be0d3c41234d4edb")' app.log
```

In development's `pretty` format the fields are on the `in locknut::web::startup::request with …`
line printed under each event, so `grep -B2 <id>` shows each line with the event it belongs to.

**Keep `locknut` at `info` or more verbose in `RUST_LOG`.** The span belongs to the
`locknut::web::startup` target, not to `tower_http`, so
`RUST_LOG=info,locknut=warn` still writes every access-log line and strips `request_id`
and `route` from all of them. A `tower_http` directive governs only the
`finished processing request` and `response failed` events.

### An error rate per route

Every response writes one `finished processing request` line at INFO with `status` and
`route`. An error is a `status` of 500 or above. Group by `route` and divide:

```bash
jq -s 'map(select(.message == "finished processing request"))
       | group_by(.span.route)
       | map({route: .[0].span.route,
              errors: map(select(.status >= 500)) | length,
              total: length})' app.log
```

A 4xx is a rejection, not an error: a burst of 401s or 429s is a client's doing, not the
server's. Count those separately if you want them. **Do not count ERROR lines.** Every 500
writes two, the service's `request failed` (with the cause) and tower-http's `response failed`
(with `classification=…`). There is no `/metrics` route and no counter. The rate is this
division, over whatever window the log store gives it. A handler that panics is answered 500
and writes its access-log line like any other 500, so it is in the count (D80). A panic in
background work is not: the worker, the Redis subscriber, a `/ws` socket's task after its
upgrade, and the two tasks the password-reset routes detach (the reset-code send, and the push
that closes the account's sockets). A panic there writes no access-log line. Where the
[observability stack](#observability) runs, its dashboard's **5xx ratio by route** panel is this
division, computed by Loki. The `jq` above is for a log without the stack.

### Did this person's mail send

Two emails, two answers.

**The reset code** (`POST /api/auth/forgot-password`) is sent from the request's own detached
task, so a failure is logged under the 202's id, after its access-log line rather than with
it: a WARN `the password-reset email was not sent; …`. No such line under the id means the
relay accepted the message **or** the address has no live account. That case logs nothing at
all, by design, and answers the same 202. Nothing past the relay is observed.

**The password-changed notice** (`POST /api/auth/reset-password`) is queued and the worker
sends it. The INFO line `the password-changed notice was queued` is logged under the 204's id
and carries `message_id`. The worker's lines for that notice carry the same `message_id` but
not the request id, because the worker has no request:

```bash
jq 'select(.span.request_id == "<id>" and .message == "the password-changed notice was queued")
    | .message_id' app.log
jq -c 'select(.message_id == <message_id>)' app.log
```

The worker's success line, `the notice was delivered`, is DEBUG, so at production's `info` it
does not appear. What you can join against there is failures only: once the worker has had a
poll interval, no WARN or ERROR for that `message_id` means the notice reached the relay. What
each failure looks like is in [the worker's log table](#what-normal-looks-like-in-the-log). The
row answers too, until the sweep deletes it: `delivered_at` on the `outbox_messages` row whose
`outbox_message_id` is that `message_id`.

### What the id does not reach

- **Another instance's delivery of a realtime push.** The id stops at the Redis publish. The
  instance that delivers it has no request, so its lines are found by `user_id` and time.
- **The SMTP wire.** No outbound mail carries it.
- **The worker's own lines.** They carry `message_id` instead.
- **Requests hyper refuses before routing**, such as a malformed request line or oversized
  headers. They get no header and write no line of ours.
- **Lines logged outside any request**, such as `websocket connections drained` after shutdown.

**A WebSocket connection's lines run under its handshake's span.** `websocket connection
opened` and `closed` (both DEBUG), `closed abnormally`, and any other WARN the socket writes
carry the 101's `request_id` and `route=/ws` for as long as the connection is open. The 101,
the tokenless 401 and a `POST /ws` 405 all carry the header. A browser's `WebSocket` does not
show handshake headers to script, so the SPA cannot read the 101's id. The developer tools'
network panel shows it.

## Observability

A local stack for the service's logs and traces: an OpenTelemetry collector, Tempo for traces,
Loki for logs, Prometheus for the collector's own counters, and Grafana over all three with one
provisioned dashboard. It lives in `observability/`, runs under the compose profile
`observability` beside the service built from this repository's `Dockerfile`, and is local only.
A deployed host is the deploy pipeline's to provide, and that is not built. Everything below but
[Alerts](#alerts) and [Loki's refused writes](#retention-and-disk) was run once, end to end, on
2026-09-26: Linux, Docker Engine 29.4 (rootful, default data root, `json-file` logging), Compose
5.1. Those two are from 2026-11-25.

### Bringing the stack up

The plain `docker compose up -d` is unchanged: Postgres and Redis, nothing else. The profile
needs two files named together, the root file and `observability/local.yaml`:

```bash
docker compose up -d                          # Postgres + Redis, as always
cargo run -- migrate up                       # the containerised service uses this database and never migrates
read -rs GRAFANA_ADMIN_PASSWORD && export GRAFANA_ADMIN_PASSWORD
docker compose -f docker-compose.yml -f observability/local.yaml \
  --profile observability up -d --build
```

- **`GRAFANA_ADMIN_PASSWORD` is required by every command that names `observability/local.yaml`**,
  `ps`, `logs` and `stop` included. Unset or empty, compose refuses before it touches anything:
  `required variable GRAFANA_ADMIN_PASSWORD is missing a value: set GRAFANA_ADMIN_PASSWORD to
  start the observability profile`. It is Grafana's admin password on the first start only (see
  [Grafana's admin password](#grafanas-admin-password)). It is not a service variable, so it is
  not in `.env.example`. Keep it out of the service's `.env`.
- **`APP__AUTH__JWT_SECRET`** reaches the containerised service from the shell or from the root
  `.env`, which compose reads for interpolation. Nothing else from `.env` does: the service's
  environment is listed in `observability/local.yaml` one variable at a time.
- **A `docker-compose.override.yml` has to be named too**, as the second file:
  `-f docker-compose.yml -f docker-compose.override.yml -f observability/local.yaml`. Naming any
  file stops compose merging the override by itself, and then Postgres and Redis no longer match
  what is running, so `up` recreates them.
- **Eight containers** come up: Postgres, Redis, `app` (the service, on `127.0.0.1:8081`, so
  `cargo run` on 8080 still fits beside it), `otel-collector` (`127.0.0.1:4318`), `tempo`,
  `loki`, `prometheus` and `grafana` (`127.0.0.1:3300`). Every port the profile publishes binds
  loopback. Tempo, Loki and Prometheus publish nothing. From another machine, use
  `ssh -L 3300:127.0.0.1:3300 <host>` and open `http://localhost:3300`.
- **Grafana's first start downloads two plugins**, the Prometheus and Tempo datasources at the
  versions `observability/compose.yaml` pins, into its data volume. It needs to reach
  grafana.com once. Later starts use what is on the volume.
- **While the profile runs, root-only commands warn about orphan containers.** That is the
  profile's six. Do not pass `--remove-orphans`, because it removes them.
- **To stop the profile without touching Postgres and Redis**, name its services:

  ```bash
  docker compose -f docker-compose.yml -f observability/local.yaml --profile observability \
    stop app otel-collector tempo loki prometheus grafana
  ```

  `down` would take Postgres and Redis with it, and `down -v` their data.

### What export sends, and where the setting comes from

**One setting turns export on:** `observability.otlp_endpoint`, `APP__OBSERVABILITY__OTLP_ENDPOINT`.
It is the collector's base address, such as `http://otel-collector:4318`. Empty, the committed
value everywhere, is off. The service posts OTLP/HTTP protobuf to `<endpoint>/v1/traces`. The
containerised service has it set to the collector. `cargo run` has it only if you set it:
`APP__OBSERVABILITY__OTLP_ENDPOINT=http://127.0.0.1:4318 cargo run`. What it refuses at boot is
under [Configuration](#configuration).

**A trace is one span: the request.** Its attributes are the five span fields (`method`, `uri`,
`version`, `request_id`, `route`; `uri` is the raw path and query, as on every stdout line), plus what the tracing bridge adds on its own: code location,
thread, `busy_ns` and `idle_ns`. Its events are the INFO-and-above lines the service and
tower-http wrote inside that request, with their fields, such as the access line with `status`
and `latency`. Its resource is `service.name` (`locknut`), `service.version` and
`deployment.environment.name`. There are no database, cache or mail child spans, and the worker
has no traces. One span keeps at most 128 events.

**What never leaves:** request headers (none are recorded), bodies, ORM statements and their
parameters, transport detail, and the export's own diagnostics. The export's filter is an
allowlist, INFO and above from `locknut` and `tower_http`, so no `RUST_LOG` setting widens
it. The global filter still applies first, so a trace never carries more than stdout. The
walkthrough read a registration's trace attribute by attribute: no password, token or header.

**`cargo run` exports traces only.** Its lines go to the terminal, not to the runtime's log
files, so Loki never has them. The log half works only for a container of the profile.

**The configured endpoint wins over every `OTEL_EXPORTER_OTLP_*ENDPOINT` variable.** The setting
beats `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, which beats `OTEL_EXPORTER_OTLP_ENDPOINT`, and with
the setting empty neither variable turns export on (`tests/telemetry_export.rs` pins both). The
same goes for most of the SDK's other variables. These are set in code and do nothing:
`OTEL_EXPORTER_OTLP_PROTOCOL`, `OTEL_EXPORTER_OTLP_TIMEOUT`, `OTEL_EXPORTER_OTLP_TRACES_TIMEOUT`,
`OTEL_BSP_SCHEDULE_DELAY`, `OTEL_BSP_MAX_QUEUE_SIZE`, `OTEL_BSP_MAX_EXPORT_BATCH_SIZE`,
`OTEL_TRACES_SAMPLER`, `OTEL_TRACES_SAMPLER_ARG`, `OTEL_SPAN_EVENT_COUNT_LIMIT`,
`OTEL_SERVICE_NAME` and `OTEL_RESOURCE_ATTRIBUTES`. **Do not set these**, because the pinned
crates do read them:

| Variable | What it would do |
|---|---|
| `OTEL_EXPORTER_OTLP_HEADERS`, `OTEL_EXPORTER_OTLP_TRACES_HEADERS` | adds headers to every export request. A credential here is a sixth secret, outside the rotation list |
| `OTEL_EXPORTER_OTLP_COMPRESSION`, `OTEL_EXPORTER_OTLP_TRACES_COMPRESSION` | with export on, **the service refuses to start**. The build has no compression, so any value fails the exporter's construction before bind: `OTEL_EXPORTER_OTLP_COMPRESSION=gzip` exits 1 with `building the OTLP trace exporter: unsupported compression algorithm` |
| `OTEL_SPAN_ATTRIBUTE_COUNT_LIMIT`, `OTEL_SPAN_LINK_COUNT_LIMIT` | caps what a span keeps. A low attribute limit can drop `request_id`, and the join with it |

### From a line to its trace, and back

Joined by `request_id` in both directions. The line carries no trace id.

- **Line to trace, two clicks.** In Explore on Loki, open a line's details. Its `request_id`
  field has a Tempo link. The link opens a TraceQL search that lists the one trace, and clicking
  the trace id there opens it.
- **Trace to lines.** In the trace, open the `request` span. Its **Related logs** link opens Loki
  on the service's lines containing that `request_id`, over the span's time range widened by a
  minute each side, so detached work that logs after the response is included.

If a link breaks after a Grafana upgrade, these are the queries it runs:

```text
{ span.request_id = "<request id>" }                    Tempo, TraceQL
{service_name="locknut"} |= "<request id>"         Loki, LogQL
```

**A long WebSocket's trace is searchable only over a time range that includes its close.** The
span is sent when it closes, and search finds it by its end. A socket held for 200 s showed no
result in a range covering only its opening, and one result once the range reached its close.
The lines are in Loki as they were written.

### The dashboard

`locknut`, provisioned read-only from `observability/grafana/locknut.json`. Edits in
the UI cannot be saved, because the file is the source. Every Loki panel selects the access line
by its `message` and parses it as JSON, so the span's route is `span_route`.

| Panel | Is | Is not |
|---|---|---|
| Requests by route | access lines per route per window. Every path no route matched is the one series `unmatched` | unique clients |
| 5xx ratio by route | [the error-rate division](#an-error-rate-per-route), with a route that had requests and no 5xx reading 0 | panics in background work: the worker, the Redis subscriber, a `/ws` socket's task, a task a request detached. A handler that panics is answered 500 and is counted |
| 4xx by route | 4xx access lines: auth failures, validation, 404, 429 | a fault of the service |
| p95 latency by route | the integer before ` ms` in `latency`. Resolution is 1 ms, so sub-millisecond reads as 0 | span duration. A `/ws` span lasts as long as its socket |
| Lines by level (not an error rate) | every line, counted by `level` | an error rate. Every 500 writes two ERROR lines |
| Log stream | the service's lines as stored, byte for byte the stdout line, with the Loki datasource's `request_id` link | |
| Pipeline | the collector's own counters from Prometheus: up, spans accepted and refused, spans and log records failed to send. Totals since the collector started | the service's health. A failed send counts only after the collector's retries give up, about 5 minutes later |

Health probes count like any route. A platform probing every few seconds makes `/health` the
busiest series, and per-route panels keep it from distorting the others.

**A quiet dashboard is no traffic, no collector, or a Loki refusing writes.** Pipeline's
`collector up` tells the first two apart: 0 means every Loki panel is quiet because nothing is
shipping. It misses the third, because it reads 1 while Loki refuses writes (see
[Retention and disk](#retention-and-disk)).

### Alerts

Three rules, provisioned from `observability/grafana/alert-rules.yaml` into Grafana's folder
`locknut`. Each counts a line the service writes only when something is wrong. All three
were seen to load and fire on 2026-11-25: Linux, Docker Engine 29.4, Compose 5.1.

| Rule | Counts lines whose message begins | Means |
|---|---|---|
| A notice was marked undeliverable | `the notice is undeliverable` | see [Undeliverable notices](#undeliverable-notices) and [Re-queuing or discarding one](#re-queuing-or-discarding-one) |
| A worker tick panicked | `a worker tick panicked` | a bug. The loop carried on, and the panic's payload is on stderr only |
| A background loop ended before shutdown | `a background loop ended before shutdown was asked for` | a bug. The loop the line's `task` names is not running, and nothing restarts it: restart the service |

- **Each rule counts over the last 5 minutes, every minute, and fires above 0 with no pending
  period.** In the walkthrough each fired at the first evaluation after its line. A firing
  resolves about 5 minutes after its line, and the line stays in Loki for 31 days.
- **A firing stays in Grafana.** Nothing is provisioned for routing, and Grafana 13.2.2's default
  policy sends every alert to `empty`, which has no integration, so nobody is told.
- **A quiet rule means nothing is wrong, or nothing reaches Loki.** `collector up` at 1 does not
  tell the two apart, because it reads 1 while Loki refuses writes. The known cause of refused
  writes is Loki's disk threshold (see [Retention and disk](#retention-and-disk)). The Pipeline
  panel's `log records failed to send` shows a refusal, about 5 minutes after the first refused
  batch. A query Loki cannot answer shows the rule in Error, but a Loki that refuses writes still
  answers queries, so its rules stay quiet and healthy.
- **A server started with `cargo run` is not watched.** Its lines never reach Loki.
- **An edit to the rules file takes effect when Grafana restarts.** The file must hold no `$`,
  because Grafana expands environment variables in provisioning files.
- **Not covered:** a loop that is wedged rather than ended, a `/ws` socket's task, and the tasks
  the password-reset routes detach.

### Retention and disk

| Store | Keeps | Why |
|---|---|---|
| Loki | 744 h (31 days), deleted by the compactor | one day longer than `worker.retention_days`, so a settled notice's row expires before the lines about it |
| Tempo | 336 h (14 days) | a trace here is one span. The line is the record, and the trace is a view of it |
| Prometheus | 15 days or 2 GiB, whichever comes first (configured as `2GB`, which Prometheus reads as GiB) | the collector's counters only |

Disk is not sized, because there is no traffic figure yet. The four data volumes to watch are
`locknut_loki-data`, `locknut_tempo-data`, `locknut_prometheus-data` and
`locknut_grafana-data` (about 100 MB from the first start on, most of it the two plugins).
`locknut_otel-collector-data` holds only the collector's read offsets.
`docker system df -v` prints each volume's size.

**Loki refuses every write while the disk under its volume is more than 90% full**, and accepts
writes again by itself once usage is back under 90%. Meanwhile no line reaches Loki, so the
dashboard's Loki panels and the [alert rules](#alerts) go quiet. A line still refused when the
collector's retries give up, about 5 minutes on, is dropped, so no rule ever counts it. A refusal
shows as Pipeline's `log records failed to send`, and as `throttling writes` in Loki's own log,
which is not shipped: read it with `docker logs locknut-loki-1`.

### Grafana's admin password

The user is `admin`. **`GRAFANA_ADMIN_PASSWORD` sets the password only when Grafana creates its
admin, on an empty `locknut_grafana-data`.** After that, changing the variable and
recreating the container changes nothing: the walkthrough did exactly that, and the old password
still logged in. To change it, reset it inside the running container, reading the new value from
standard input so it is not in your shell history or the process list:

```bash
read -rs NEW && printf '%s' "$NEW" | docker compose -f docker-compose.yml \
  -f observability/local.yaml --profile observability \
  exec -T grafana grafana cli admin reset-admin-password --password-from-stdin
unset NEW
```

The variable is still required afterwards, because compose checks it on every command. Keep
passing the value the container was created with. A different one makes the next `up` recreate
Grafana (harmless to the password, since the volume keeps it). **Repeated failed logins lock
the admin out for about 5 minutes** (Grafana's brute-force protection), and HTTP basic auth
against the API counts. While locked, the right password is refused too. A script polling the
API with a stale password is the easy way to trip it. The walkthrough did.

### What it does not cover

- **The log half needs Linux Docker Engine, rootful, with the default data root.** The collector
  reads `/var/lib/docker/containers` directly. On Docker Desktop, rootless Docker or a moved data
  root, that directory is elsewhere or unreadable. Traces still arrive, and Loki stays empty.
- **The collector runs as root** because the runtime's log files are readable by root only. It
  can read every container's log on the host, Postgres's included. The mount is read-only, every
  capability is dropped, and only lines from a container labelled `logs.ship=true` are kept.
  Everything else is read and discarded. Its first start reads every container's log files on
  the host from the beginning (275 MB on the machine it was built on).
- **Rotation bounds what an outage can recover.** The service's log rotates at 50 MB × 5 files,
  about 250 MB. The collector keeps its offsets on a volume, so after a restart it resumes where
  it stopped: the walkthrough restarted it mid-traffic, and every line reached Loki exactly
  once. During an outage in which the service writes more than those 250 MB, the oldest lines
  are lost from Loki and from the host both, since rotation deleted them first.
- **Traces from a collector outage are lost.** The walkthrough stopped the collector for 45 s
  with requests in the gap. Their lines reached Loki once it was back, but their traces never
  did. The service wrote one SDK line, ERROR `BatchSpanProcessor.ExportError` (target
  `opentelemetry_sdk`), and answered every request. The pipeline panel showed the gap as
  `collector up` 0.
- **`RUST_LOG=debug` in the containerised service puts debug output into Loki for 31 days.** The
  export stays at INFO whatever `RUST_LOG` says, but Loki keeps whatever stdout carries. At
  DEBUG that includes third-party request detail (`Cargo.toml` says what `reqwest` and `hyper`
  write at that level).
- **The verdict is the service's last line, except for a span dropped at exit.** A detached task
  still running when the process exits (a reset email's send, for one) loses its trace. Its span
  closes after export has stopped, and the SDK may write a line about it after the verdict,
  `shut down cleanly`. That line is about the dropped span, not about the shutdown. The
  walkthrough's shutdowns had no detached work in flight and wrote nothing after the verdict.

## Deploying

How to put a release into an environment and how to change what it runs with. Every step is one
of four things: one of the binary's own commands (`migrate up`, `migrate down`, `migrate status`,
`grant-admin`), a container-runtime command, an HTTP request, or something the platform does. It
has been followed once, end to end, against the compose services with the release binary and the
image.

### What this runbook assumes

**Of the platform:** it restarts a container that exits, probes HTTP for liveness and readiness,
sends `SIGTERM` and waits a grace period before killing, injects environment variables from a
secret store, and can run the same image once with a different command. That last one is how
`migrate` and `grant-admin` run. The image's entrypoint is the binary, so the command you give is
appended to it.

**Not known, and what this runbook does about each:**

- **The orchestrator.** None is chosen. Each step says what the platform must do, not how.
  Kubernetes and compose defaults appear below only as examples of what a platform asks for.
- **How a one-off command runs.** The platform decides. This runbook needs four things from it:
  the release image, the production environment, the command, and its exit status.
- **How traffic is switched.** The platform decides. The one rule is that an instance takes
  traffic only after its first `/health/ready` 200.
- **Where the log goes.** Under `RUN_ENV=production` the process writes one JSON object per line
  to stdout. Where stdout ends up is the platform's business. **Log aggregation and a trace store
  exist locally**, as the `observability` compose profile described under
  [Observability](#observability). No deployed host runs that stack yet; the deploy pipeline is
  where it would. There is still no scrape of the service and no `/metrics` route (D78). The
  stack's Prometheus scrapes only its own collector. Once the log is somewhere,
  [Request ids and the access log](#request-ids-and-the-access-log) says how to find one
  request's lines.
- **The secret store.** Whatever it is, it has to deliver the five secrets as environment
  variables at start. Nothing reads a secret from a file or a build argument.
- **How the database is snapshotted.** The platform's or the managed database's own mechanism.
  This runbook says when to take a snapshot, not how.
- **What sits in front of the process.** TLS, a load balancer or a proxy: unknown. The process
  serves plain HTTP on `APP__SERVER__PORT` (8080). Every per-source rate limit counts the
  client's address. That is the address the connection comes from, unless that address is listed
  in `APP__SERVER__TRUSTED_PROXIES` (`server.trusted_proxies`): from a listed proxy, and from
  nobody else, it is the last address in the last `X-Forwarded-For` header. The variable is
  exact addresses separated by commas, with no spaces, no hostnames and no subnets. Anything
  else, a blank value included, stops the process at boot with an error that names
  `server.trusted_proxies` and not the variable. Unset, nobody is trusted and the header is
  never read, so behind a proxy every per-source limit is one bucket shared by everyone behind
  it. A mistyped variable name and a proxy whose address has changed have the same effect, and
  neither is announced. The proxy has to write the header itself: one that passes a client's own
  value through gives every client a fresh budget on every request, and with a second proxy in
  front of it the last address is that proxy's. A listed proxy that sends no usable header is
  counted as the client itself, and each such request logs `a trusted proxy sent no usable
  x-forwarded-for` at `warn`. An IPv6 client is counted as its /64, whatever the list holds.
  Every response the application produces carries
  `Strict-Transport-Security: max-age=31536000`. A browser that has seen it over HTTPS refuses
  plain HTTP to this host for a year, so whatever terminates TLS has to go on doing so, and it
  should not add a second `Strict-Transport-Security` of its own.

### Deploy order

Every deploy, in this order:

1. **Snapshot the database** if the release adds a migration. Every migration's revert destroys
   something (see the table under [Migrations](#migrations)), so the snapshot is the only way
   back to that data.
2. **Run `migrate up` once**, as a one-off with the release image and the production
   environment, before any new instance starts. Exit status 0 is the only success signal. A
   failure exits non-zero, and the rollout does not begin. Run it **exactly once**, because two
   concurrent runs are not serialised. Eleven times, two were started together against one empty
   database. Each time one applied every migration and the other applied nothing and exited 1 on a
   Postgres duplicate-object error: a failure signal for a schema that was in fact complete. A
   rerun after the first has finished is harmless: against a current schema it logs
   `No pending migrations` and exits 0.
   [Migrate before you deploy](#migrate-before-you-deploy) shows what the wrong order looks like.
3. **Start the new instances.** Each connects to Postgres before it binds. A database it cannot
   reach means an exit within `database.connect_timeout_secs` (5 s), and a refused password means
   an exit at once. The platform's restart is the retry.
4. **Wait for `GET /health/ready` to answer 200** on each new instance before it takes traffic.
   `GET /health` answering 200 means the process is bound. It touches nothing else, and it is
   the only thing liveness should probe: a dependency being down is no reason to restart.
   `/health/ready` answering 200 means Postgres and Redis both answered within 2 s. If either
   did not, it answers `503` and names which, for example
   `{"status":"degraded","checks":{"postgres":"ok","redis":"unreachable"}}`.
5. **Switch traffic, then stop the old instances.** Each one gets `SIGTERM`, then closes its
   sockets and finishes the worker's pass, each within 5 s ([Shutdown](#shutdown)). It exits 0,
   and its last line is `shut down cleanly`.
6. **Verify.** A one-off `migrate status` shows every migration `Applied`. Each new instance
   logged `database connection pool established` and then `listening`, with
   `"env":"production"`, once. Nothing logs `the worker's tick ended on a database error` every
   poll interval. That line is the signature of a missing table.

### Migrations

**Apply** with `migrate up`, which applies every pending migration in order. For each one it logs
`Applying migration '<name>'` and then `Migration '<name>' has been applied`. With nothing pending
it logs `No pending migrations`. The line `relation "seaql_migrations" already exists, skipping`
is Postgres noting that the bookkeeping table is already there, not an error. A migration is not
subject to `database.statement_timeout_secs` in either direction: `migrate` connects without it,
so a statement that runs for minutes is left to finish ([Configuration](#configuration)).

**Inspect** with `migrate status`, which writes one line per migration. Read its `message` field:
`Migration '<name>'... Applied`, or `... Pending`.

**Revert** with `migrate down`, which reverts one migration, the newest applied, and nothing
else. `migrate down --steps N` reverts N. No command reverts everything. Today, one `migrate down`
leaves `migrate status` showing ten applied and `m20261123_000011_add_session_versions` pending.
The two `session_version` columns are gone, and the nine tables the first ten created are still
there (the third migration creates no table). A second `migrate up` puts the columns back, every
value 0.

Three tests in `tests/migrations.rs` hold this: `reverting_one_step_leaves_ten_applied_and_only_the_session_version_columns_gone`,
`a_second_up_on_a_current_schema_succeeds_and_applies_nothing`, and
`a_failing_migrate_command_exits_non_zero`.

The table runs newest first, because reverting a migration means every migration above it has
already been reverted. So a row's third column adds to the rows above it.

| Migration | Its `down` destroys | The current binary without it | A release older than it, on a schema that has it |
|---|---|---|---|
| `m20261123_000011_add_session_versions` | the `session_version` column of `users` and of `refresh_tokens`: every account's count of password resets. After a second `up` every version is 0: a token issued after a reset is refused once and its client refreshes, an access token a reset retired is accepted again until it expires, and a refresh token a reset left behind it rotates again (D109) | nothing that reads an account or a refresh token works: every credential route, every bearer-guarded route and every `/ws` upgrade fail, and the worker delivers no password-changed notice. Health and the public reads serve | yes. While it runs, a reset ends no access token, and a refresh token it issues to an account whose version is above 0 carries 0 and is refused once this release is back |
| `m20260921_000010_create_outbox_messages` | the `outbox_messages` table: every password-changed notice not yet delivered, the undeliverable ones included | serves; every password reset answers 500 and rolls back whole; the worker logs a WARN every poll interval and delivers nothing ([Migrate before you deploy](#migrate-before-you-deploy)) | yes |
| `m20260728_000009_create_uploads` | the `uploads` table: every stored file's metadata. The files stay in `upload.directory` with nothing pointing at them | uploads fail | yes |
| `m20260727_000008_create_lookups` | the `lookups` table: all reference data | reference-data reads and writes fail | yes |
| `m20260727_000007_create_resource_values` | the `resource_values` table: every translation | localization reads fail once the cache misses (D37) | yes |
| `m20260727_000006_create_resource_keys` | the `resource_keys` table | as above | yes |
| `m20260727_000005_create_languages` | the `languages` table | as above, and the language list fails | yes |
| `m20260726_000004_create_password_reset_codes` | the `password_reset_codes` table: every outstanding reset code | forgot-password and reset-password fail; the sweep stops at that table and logs a WARN every sweep interval | yes |
| `m20260726_000003_canonical_lowercase_email` | the case-insensitive email index, which it replaces with the plain unique one. Addresses it lowercased stay lowercase, and the original casing is gone for good (D27) | runs: the service lowercases every address before writing it, so the plain index still keeps them unique | yes |
| `m20260724_000002_create_refresh_tokens` | the `refresh_tokens` table: every session. Everyone signs in again when their access token expires | login and refresh fail | yes |
| `m20260724_000001_create_users` | the `users` table: every account | nothing that needs an account works | not applicable: there is no older release |

The third and fourth columns are reasoned from each migration's source and the code that reads
its table. They were not executed against a reverted schema or an older build. The fourth column
says "yes" because every migration so far only adds, and an older binary never touches what it
did not know about.

### Rolling back

**Roll the binary back first:** redeploy the previous image over the current schema, and reach
for this before reverting any migration. It is safe whenever every migration the current release
added says "yes" in the table's last column, which today is all of them. The schema stays and
nothing is lost. Each instance costs one cold start, and the rollout is the
[deploy order](#deploy-order) from step 3, with no migration step.

**Roll a migration back** only when the migration itself is wrong, and even then prefer a forward
migration that corrects it, if one can. A revert destroys what the migration's row says. The
procedure:

1. Snapshot the database.
2. Stop every instance that uses what the revert drops (the row's third column), so `down`
   neither waits on a lock nor breaks a request mid-flight.
3. Run `migrate down` once as a one-off.
4. Run `migrate status` as a one-off. The reverted migration reads `Pending`, and every older one
   reads `Applied`.
5. Deploy the release that matches the schema, and wait for `/health/ready` as above.

`migrate down` is the inverse of a migration, not of a deploy. The inverse of a deploy is the
previous image.

### Rotating a secret

**The rule.** A secret that has reached a commit, a log, a ticket or a chat is compromised from
that moment. Rotate it first and clean up afterwards: rewriting history is cleanup, not
remediation (`security.md` §1). Every rotation is a restart, because settings are read once at
boot and never reloaded.

**`APP__AUTH__JWT_SECRET`** signs and verifies every access token. There is one key and no key
id. It must be at least 32 bytes, or the process refuses to start and names the variable.
Generate a fresh one for each environment. Never copy one from another environment.

A rotation affects tokens and sockets like this:

- Every access token signed with the old key gets the same opaque `401` as any bad token.
- Every refresh token survives, because it is stored as a hash that uses no key. The SPA's
  refresh gets a new access token, and the user sees one extra round trip.
- An open WebSocket keeps running until the deadline it took from its token at upgrade. That is
  at most `auth.access_ttl_secs` (900 s). It then closes with `4002`, and the client reconnects
  with a fresh token.
- Password hashes and reset codes are not affected.

`a_signing_key_rotation_refuses_old_access_tokens_and_honours_old_refresh_tokens` in
`tests/auth.rs` holds the first two. There are two ways to rotate, and the choice is a trade:

- **Full stop.** Stop every instance, set the new value, start, wait for ready, switch traffic.
  It costs one cold start of downtime and one refresh per client.
- **Rolling.** While old-key and new-key instances run side by side, a token from one kind is
  refused by the other. A refresh fixes it for that client until a request lands on the other
  kind again. The churn lasts as long as the rollout. Every old-key token is dead
  `access_ttl_secs` after the last old instance stops.

**A leaked key is always a full stop.** A rolling restart keeps accepting the leaked key on every
instance it has not reached yet.

**`APP__DATABASE__URL`** carries the database password. Change the password at the store, then
restart every instance with the new URL, at once. If the store allows two valid credentials at
the same time, there are no failed requests: create the new credential, restart every instance
onto it, then retire the old one.

Against the compose Postgres, the window between the two looked like this. A managed database
may treat open sessions differently, and its own documentation says how.

- Changing the password does not end established sessions. A request that gets one of the pool's
  existing connections keeps working. A request that needs a new connection answers 500 at once,
  not after the 5 s acquire timeout. It logs `request failed` at ERROR with the source
  `password authentication failed for user "<role>"`, which names the role and never the
  password or the URL.
- `/health/ready` keeps answering 200 while its ping gets a pooled connection. It turns `503`
  with `"postgres":"unreachable"` only once those connections have closed. **Readiness lags
  here, so do not wait for it.** Restart as soon as the password changes.
- A process started with the old URL exits non-zero at boot, with the same
  `password authentication failed` line.

**`APP__REDIS__URL`** may carry the cache password. The order is the same: change it at the
store, then restart every instance with the new URL at once, with an overlap if the store allows
one.

Against the compose Redis, the window looked like this:

- Changing the password does not drop established connections, so at first nothing fails.
- Once a connection drops and reconnects with the old password, the process keeps serving,
  degraded:
  - login, registration and refresh answer `429`, because the credential rate limits fail closed
    (D22);
  - the public catalogue reads keep answering 200, because their limit fails open (D72), and
    cached reads fall through to the database (D37);
  - realtime pushes stop reaching clients connected to other instances;
  - `/health/ready` answers `503` with `"redis":"unreachable"`.
- An instance started with the old URL still binds and serves, in the same degraded state, until
  it is restarted with the right URL. It does not log the boot-time warning that the cache was
  unreachable, because the connection opens and only the commands are refused. Readiness is the
  signal.

**`APP__SMTP__PASSWORD`** is the relay's password. Set the new value and restart. There is
nothing to coordinate, but the two emails behave differently during the window:

- **The password-changed notice** is queued. With the old password the relay refuses, and the
  worker retries on its ordinary schedule: 31 attempts, starting at 30 s and doubling up to an
  hour, about a day in all. Every notice queued in the window goes out after the restart. One
  that runs out of attempts shows up under [Undeliverable notices](#undeliverable-notices), and
  [Re-queuing or discarding one](#re-queuing-or-discarding-one) puts it back.
- **The reset-code email** is not queued ([The guarantee](#the-guarantee)). It is sent once, from
  the request, and a refusal is a WARN, `the password-reset email was not sent; …`, and nothing
  more. A code emailed during the window is lost. The user asks again, and each ask counts
  against the per-address limit, three an hour in production (`auth.rate_per_recipient_*`).

`forgot-password` answers 202 whether or not the relay took the email, so the endpoints do not
show the window. The log does.

**`APP__SMS__AUTH_TOKEN`: nothing to rotate.** No provider is chosen, the committed values are
placeholders, and nothing in the running service sends SMS (D57). Once a provider exists,
rotation will be set-and-restart, and this entry gets written then.

**Not secrets, so there is nothing to rotate:** `RUN_ENV`, `RUST_LOG`, `TEST_DATABASE_URL` and
`TEST_REDIS_URL` (used only by the test suite), and every other `APP__` variable.

### The cold-start budget

**The recorded run.** N = 10 runs of the `release` build under the production layering, on
2026-09-23, with a clean tree and toolchain `1.95.0`, at a commit that predates this repository's
published history. The machine was `rcvp`, an Intel Core i9-14900KF with 32 logical cores and
`MemTotal` 32684628 kB, running Linux. In milliseconds, for the four durations defined in the
table below:

| Duration | min | median | max |
|---|---|---|---|
| `migrate_up_ms` | 35 | 54 | 60 |
| `live_ms` | 16 | 21 | 31 |
| `ready_ms` | 16 | 21 | 31 |
| `exit_ms` | 3 | 5 | 7 |

`live_ms` and `ready_ms` are first 200s under a 5 ms probe interval, so either can be up to 5 ms
late. `exit_ms` includes the start-up of the `kill` utility. The eight settings these durations
depend on, as committed then (a test fails if the committed configuration drifts from them):

```text
database.connect_timeout_secs=5 · database.min_connections=1 · redis.connect_timeout_secs=5 · auth.argon2_memory_kib=19456 · auth.argon2_iterations=2 · auth.argon2_parallelism=1 · realtime.shutdown_grace_secs=5 · worker.shutdown_grace_secs=5
```

**Image numbers**, measured by hand on the same machine and day, are not the test's. The image was
`locknut` built from that same commit. It ran three times on the compose network, each time against a
fresh database, with `--tmpfs /app/uploads:uid=10001` because the image has no writable
`/app/uploads` ([First deploy](#first-deploy)):

- `migrate up` as a one-off `docker run --rm` against an empty database took 237, 243 and 259 ms,
  from `docker run` to its exit.
- `docker run -d` to the first `/health/ready` 200 took 116, 117 and 124 ms.
- `docker stop`, with its default 10 s grace, returned in 152, 161 and 169 ms. Each exit code was
  0, and each last line was `shut down cleanly`.

**Sizes, in bytes:**

- The binary: 17347816, from `stat -c %s target/release/locknut`. The release profile's
  `strip = "symbols"` already strips this host build. The image's copy, 15033120 bytes, comes
  from a separate build in the Debian builder, so each figure compares only with later figures
  of its own kind (D84).
- The image: 99152029, from `docker image inspect locknut --format '{{.Size}}'`.

The measurement is
`the_real_binary_migrates_boots_serves_and_exits_cleanly_under_the_production_layering` in
`tests/cold_start.rs`, run as
`COLD_START_RUNS=10 cargo test --release --test cold_start -- --nocapture`. A debug run of it
prints `debug build — not a recorded run`, and its numbers are nobody's budget.

| Duration | From | To |
|---|---|---|
| `migrate_up_ms` | `migrate up` starting, against an empty schema | its exit |
| `live_ms` | the server process starting | the first `/health` 200 |
| `ready_ms` | the server process starting | the first `/health/ready` 200 |
| `exit_ms` | `SIGTERM` | the process exiting |

**What the platform sets from them:**

| Platform setting | Rule |
|---|---|
| Start-up allowance (initial delay × failure threshold, or a start-up probe) | at least `live_ms` max plus `redis.connect_timeout_secs`: 31 ms + 5 s = 5.031 s. An unreachable cache delays bind by up to that ceiling, and that is not a failure |
| Liveness probe, on `GET /health` | period × failure threshold ≥ the start-up allowance of 5.031 s, so a healthy process is never restarted for binding slowly under load |
| Readiness probe, on `GET /health/ready` | period ≥ 2 s, the check's own ceiling (`READINESS_TIMEOUT` in `src/web/controllers/health.rs`), because a shorter period stacks probes behind it. An instance takes traffic only after its first 200. In the recorded run that came at most 31 ms after start (`ready_ms` max) |
| Termination grace | strictly more than the longer of `realtime.shutdown_grace_secs` and `worker.shutdown_grace_secs` (5 s each) plus `exit_ms` max: 5 s + 7 ms = 5.007 s. Compose's default of 10 s is the floor, and Kubernetes' 30 s is comfortable. Measured with trace export off. **With it on, add the 5 s flush bound: more than 10.007 s**, which compose's 10 s does not cover ([Shutdown](#shutdown)) |

**Three worst cases:**

- **An unreachable database** is an exit within `database.connect_timeout_secs` (5 s). No
  start-up allowance can make it succeed. The platform's restart is the retry.
- **An unreachable cache** is a bind after at most `redis.connect_timeout_secs` (5 s), and
  readiness answers `503` until the cache does. A cache that refuses the password gives the same
  result, except that the bind is immediate.
- **A hanging dependency** is a readiness answer, `503`, within 2 s.

**What the number leaves out:** pulling the image, scheduling, the platform's network, TLS
termination, and anything in front of the process. It is one process over loopback against local
stores. Add the platform's own time on top of it.

### First deploy

Here is the pre-deploy security checklist, answered for this tree:

- **`cargo audit` and `cargo deny check` must be clean.** Run both before every deploy, and
  deploy only a commit where both pass.
- **No secret in the image, a layer or a build argument.** The Dockerfile takes no build
  argument. It copies the binary and `config/`, and `config/` holds no secret. Secrets arrive as
  environment variables at start. `docker history locknut` lists every layer, if you want
  to look.
- **The container runs as a non-root user.** It runs as user `app`, uid 10001:
  `docker image inspect locknut --format '{{.Config.User}}'` prints `app`.
- **CORS origins are set, not `*`.** The committed production list is empty, so no browser
  origin is allowed until `APP__CORS__ALLOWED_ORIGINS` names the SPA's origins,
  comma-separated. A `*` is refused at startup.
- **Rate limits on every unauthenticated endpoint: not met, deliberately.** `/health`,
  `/health/ready` and `/ws` are unlimited by decision (D72), and `/ws` authenticates its caller
  before anything else. There is no missing limit to go looking for.
- **The Argon2 parameters are reviewed for the target.** Production hashes with 19456 KiB, 2
  iterations and parallelism 1, so one hash holds 19 MiB while it runs. At most one hash per core
  runs at once, and the rest wait their turn. So the most that hashing holds is the cores the
  process may use times 19 MiB, which is 152 MiB on 8 cores. A container with no CPU quota sees
  the host's cores, and no setting overrides that count. Nobody has reviewed these against a
  target, because there is no target yet. That review is still part of the first deploy.
- **The JWT signing key is unique to the environment and rotatable.** Generate a fresh key of at
  least 32 bytes, and never copy one from another environment. How to rotate it is under
  [Rotating a secret](#rotating-a-secret).
- **The logs are checked by eye for credentials.** The walkthrough found none. The boot line
  names the database host, never the URL, and connection errors name the role, never the
  password. Check again on the first real boot, in whatever the platform's log sink is.
- **The database user is not a superuser.** The compose role is one, so production's must not
  be. The next paragraph covers it.

**One database role.** Use one role that is not a superuser and owns the schema, so `migrate up`
can create tables. `migrate` and the server are the same binary, and only `APP__DATABASE__URL`
differs between the two. The hardening step is to split it in two: a role that owns the schema,
for `migrate`, and a runtime role with data privileges only, for the server. That split is not
the default because of its cost: default privileges to keep right for every new table.

**The upload directory needs a volume.** Production stores uploads in `/app/uploads`, and the
image does not create that directory. Without a writable mount there, the instance exits at boot
with `upload directory "/app/uploads": Permission denied`. Mount a volume there that uid 10001
can write to and that outlives the container, or point `APP__UPLOAD__DIRECTORY` at one.
Production ships with uploads off, because nothing yet bounds what one account stores:
`POST /api/uploads` answers a signed-in caller 404 until `APP__UPLOAD__ENABLED=true` is set and
the instance restarted. The volume is required either way: boot verifies the directory whether
uploads are on or off.

**The mail relay.** Production has no default for the relay's host or the sender address, and
both are required at boot: set `APP__SMTP__HOST` and `APP__SMTP__FROM_ADDRESS`. Without either,
the server refuses to start and names the variable, and so do `migrate` and `grant-admin`, which
load the same configuration (D103). `APP__SMTP__USERNAME` is optional: a relay that takes no
credentials needs neither it nor a password. Production sets the relay's port and TLS itself, 587
with STARTTLS.

**The first administrator.** After the person has registered through the SPA, run
`grant-admin <email>` as a one-off with the production environment (D47). Its result is the last
line of stdout, below the pool's two JSON lines: `promoted <email> to administrator`, or on a
rerun `<email> is already an administrator; no change made`. Both exit 0. An address with no live
account exits 1 with `no live account found for <email>`. **Demotion has no command.** That is the
gap D47 left, and D47 records it.

**Verify** as in step 6 of [Deploy order](#deploy-order).

## Checks

All four, every time, before anything is called done:

```bash
./scripts/ci.sh               # fmt --check → clippy → test → check, in that order
```

Individually:

```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
cargo test --test health      # one integration file
```

Before a release, add `cargo deny check` (licences, bans, sources) and `cargo audit`
(advisories).

## Configuration

Layered, later wins: `config/default.toml` → `config/{RUN_ENV}.toml` → environment.

Environment variables use the `APP__` prefix and `__` as the nesting separator, so
`server.port` is `APP__SERVER__PORT`. Names — never values — are listed in
[.env.example](.env.example).

Production refuses to start with a wildcard CORS origin, port 0, or no mail host or sender:
it has no default for `APP__SMTP__HOST` or `APP__SMTP__FROM_ADDRESS`. A misconfigured
service should fail loudly at boot, not serve requests it cannot handle. `upload.max_bytes`
is checked the same way: zero is refused (it would mean every upload, including an empty
one, is too large) and so is anything above a 64 MiB sanity ceiling, because an accepted
upload is held in memory in full and the cap times the uploads in flight is the peak.
`upload.enabled` (`APP__UPLOAD__ENABLED`) switches `POST /api/uploads`: `true` by default and
`false` in production, where the route stays mounted and answers a signed-in caller 404.

The `[sms]` block is checked at boot too, and for a sharper reason: an SMS send is detached,
so a value the client could not use would surface as a warning in a task nobody is waiting
on rather than as a failed request. `sms.base_url` must parse as an absolute `http` or
`https` URL, `sms.timeout_secs` must not be zero, and `sms.from_number` must be E.164.
Neither rejection repeats the value it refused — a URL can carry a credential and a phone
number is personal data — and an empty `APP__SMS__AUTH_TOKEN` is accepted on purpose, so
that `cargo run` works without a provider account. Nothing sends an SMS today (D57).

There are two body limits and neither is a ceiling on the other. `server.max_body_bytes`
(1 MiB) applies to every routing surface except uploads; `upload.max_bytes` (5 MiB) applies
to `POST /api/uploads` alone, at that route's mounting. Nothing at startup relates them, and
raising one does not raise the other.

The `[database]` block's `statement_timeout_secs` is how long Postgres lets one statement of
the server's run, a wait for a lock included, before it cancels it. It is not a secret. It is
committed in `config/default.toml`, and production inherits it:

| Key | Environment | Default | Unit | Refused at boot |
|---|---|---|---|---|
| `statement_timeout_secs` | `APP__DATABASE__STATEMENT_TIMEOUT_SECS` | `10` | seconds | `0`, which Postgres reads as no timeout; and anything not **below** `server.request_timeout_secs` (30), because a statement allowed to outlive its request holds a connection for a client that has already been given up on |

A cancelled statement fails its request. The answer is a `500` with
`{"error":{"code":"INTERNAL","message":"database error"}}`, and the server writes one
`ERROR ... request failed` line whose `source` field carries Postgres's own words,
`canceling statement due to statement timeout`. Nothing retries it, and the connection goes
back to the pool, so the next request is answered on its merits. A worker tick that is
cancelled ends on its usual warning
([What normal looks like in the log](#what-normal-looks-like-in-the-log)).

Only the server's connections carry the timeout. `migrate` and `grant-admin` connect without
it, whatever the key says, because one statement of a migration may legitimately run for
minutes. Each process says what it got in its `connecting to the database` line:
`statement_timeout_ms` is the key's value in milliseconds for the server and `0` for a subcommand.
The timeout bounds one statement. It does not bound a transaction of many short ones, or a
connection left idle inside a transaction.

The `[realtime]` block tunes the WebSocket surface. All three are refused at boot if zero,
and each refusal names both places the value could have come from — `config/default.toml`
and the environment variable — because the message has no way of knowing which one the
operator used:

| Key | Environment | Default | Unit | Refused |
|---|---|---|---|---|
| `heartbeat_interval_secs` | `APP__REALTIME__HEARTBEAT_INTERVAL_SECS` | `30` | seconds | `0` — a zero interval is a ping loop with no delay, one busy task per connection |
| `max_connections_per_user` | `APP__REALTIME__MAX_CONNECTIONS_PER_USER` | `8` | connections, per account, per instance | `0` — it would refuse every upgrade, so the feature is off with no way to tell it from a bug |
| `shutdown_grace_secs` | `APP__REALTIME__SHUTDOWN_GRACE_SECS` | `5` | seconds | `0` — it would skip the wait entirely and every client would see a crash instead of a `1001` |

The interval sets the reap budget as well as the ping rate: a connection is dropped after the
interval times one more than the two missed beats it is allowed, so 30 seconds means 90.
Raising it therefore holds dead connections against `max_connections_per_user` for longer —
the two are worth moving together. Keep `shutdown_grace_secs` below the orchestrator's own
termination grace period (Kubernetes defaults to 30 seconds, compose to 10), or the platform
`SIGKILL`s the process mid-drain and the close frames the wait exists to deliver are lost.

Three related numbers are constants, not settings: two missed beats before a reap, a 32-message
outbound queue per connection, and a 16 KiB inbound frame cap. Each is part of the published
client contract above, so making them per-deployment would mean a client could not know what it
had connected to.

The `[worker]` block tunes the [background worker](#the-background-worker). Ten settings, none
of them a secret, so all ten are committed in `config/default.toml` and `config/production.toml`
and none belongs in `.env.example`. Nine are refused at boot — the process does not start — and
each refusal names both the setting and its `APP__WORKER__…` variable, because the message has
no way of knowing which one you used. `sweep_enabled` is the one where both values mean
something.

| Key | Environment | Default | Refused at boot | What it costs to get wrong |
|---|---|---|---|---|
| `poll_interval_secs` | `APP__WORKER__POLL_INTERVAL_SECS` | `5` | `0` — it is a timer period, and there is no "poll continuously" | The delay between a reset committing and its notice reaching the relay. Lower costs one indexed read per interval per instance against an index that is normally empty; higher is felt by whoever is waiting for the email |
| `send_timeout_secs` | `APP__WORKER__SEND_TIMEOUT_SECS` | `30` | `0` — not "no limit" but a deadline already past, so every send is abandoned before it is made and every notice retries until it is buried unsent | The only bound on one handoff to the relay: the `[smtp]` block has no timeout of its own. Too low buries mail to a slow relay; too high parks the worker, and it has to stay under the lease |
| `lease_secs` | `APP__WORKER__LEASE_SECS` | `120` | anything not **strictly greater** than `send_timeout_secs` | How long a message is invisible after a pass picks it up — and therefore how long it waits after a crash before anyone retries it. A lease a legal send can outrun is a scheduled duplicate. The committed value is four times the send timeout, and that margin covers the recipient lookup, the write that records the outcome, and whatever the instances' clocks disagree by. Move one of the two and redo the arithmetic |
| `max_attempts` | `APP__WORKER__MAX_ATTEMPTS` | `31` | `0` — it would bury every notice unsent on its first pick-up | How many times a message may be **picked up** before it is buried, which is not the same as how many times it reached the relay. With the three retry numbers below, 31 spans a little over 24 hours — the longest relay outage this rides out with nobody woken. Too low costs an operator a re-queue; it never costs a deletion |
| `retry_base_secs` | `APP__WORKER__RETRY_BASE_SECS` | `30` | `0` — every computed delay becomes zero, so the whole budget burns as fast as connections can be made | The first delay after a failed send and the base of the doubling after it. No jitter: messages that fail together retry together, which at this volume is a handful of rows |
| `retry_max_secs` | `APP__WORKER__RETRY_MAX_SECS` | `3600` | anything **below** `retry_base_secs` — the ceiling clamps the *first* delay too, so a value that reads like a cap is really a shorter base | The ceiling on that delay. With the defaults, eight attempts cover the first hour and every attempt after that buys one more hour |
| `sweep_enabled` | `APP__WORKER__SWEEP_ENABLED` | `true` | nothing — both values are meaningful | Whether the sweep **deletes**. `false` is the legal-hold switch: the deletions stop and nothing else does, the undeliverable count included. Delivery has no switch of any kind, here or anywhere |
| `sweep_interval_secs` | `APP__WORKER__SWEEP_INTERVAL_SECS` | `3600` | `0` — a timer period, like the poll interval | How often settled rows are deleted and the undeliverable count is logged. Switching the sweep off is `sweep_enabled`, not a very large interval |
| `retention_days` | `APP__WORKER__RETENTION_DAYS` | `30` | `0` — a row would be eligible the instant it was written | How long a **settled** row is kept: a delivered notice, an expired refresh token, an expired reset code, one number for all three. It never applies to a notice still waiting or to one that was never delivered — those are kept whatever it says |
| `shutdown_grace_secs` | `APP__WORKER__SHUTDOWN_GRACE_SECS` | `5` | `0` — a send already with the relay would be abandoned without its outcome recorded, on every deploy | How long a stop waits for the pass in flight. Keep it under the orchestrator's termination grace. It is awaited alongside `realtime.shutdown_grace_secs`, so budget the longer of the two rather than their sum |

The sweep's batch size is not a setting: one pass deletes at most **200 rows per table per
instance**, and a pass that fills its batch says so at INFO. One such line is a backlog;
consecutive ones mean it is being worked off more slowly than it grows. The first sweep against
a long-lived database will say it for a while, which is the intent — hours of gentle deletes
rather than one long lock.

The `[rate_limit]` block bounds traffic that is **not** a credential attempt — today, the three
public catalogue reads an SPA fetches before anybody has signed in. The sign-in thresholds stay
in `[auth]` and keep the names they have, because an operator reading `APP__AUTH__…` reads
"credentials" and these are not. Neither key is a secret, so both are committed in
`config/default.toml` and `config/production.toml` and neither belongs in `.env.example`, and
both are refused at boot, naming the setting *and* its `APP__RATE_LIMIT__…` variable:

| Key | Environment | Default | Unit | Refused at boot |
|---|---|---|---|---|
| `public_read_max_requests` | `APP__RATE_LIMIT__PUBLIC_READ_MAX_REQUESTS` | `600` | requests per source address, across all three reads together | `0` — the very first request in every window would already be over budget, so every read from every source is refused |
| `public_read_window_secs` | `APP__RATE_LIMIT__PUBLIC_READ_WINDOW_SECS` | `60` | seconds | `0` — a counter key that expires as it is created, so the budget never accrues, nothing is ever over it, and the limit is silently off while the file says it is on |

**One address is one bucket, and that is why the number is 600 and not 60.** The key is the
client's address: the peer's, or the one a proxy listed in `APP__SERVER__TRUSTED_PROXIES`
forwards ([What this runbook assumes](#what-this-runbook-assumes)), and for IPv6 its /64. So an
office or a mobile carrier behind one NAT address spends this budget
collectively — the blast radius is stated rather than solved, and both numbers are sized for
it. Six reads per SPA cold load against a hundred cold loads a minute is where 600 comes from:
a whole office can open the application inside a minute and nobody sees a 429, while one
address can still force at most ten indexed queries a second where it could previously force as
many as it could send. A deployment putting more people than that behind one address wants a
larger budget, not a longer window. The window is short for the same reason the counter is
flat: with no escalation and no penalty key the window *is* the whole penalty, so a shared
address that trips the limit shows a login screen with no words on it for at most a minute,
against the quarter of an hour `[auth]`'s window would cost.

**The refusal carries no `Retry-After`.** The layer knows the window and could say it, but the
credential 429s deliberately do not — a reset time is a brute-force schedule — and a header
present on one route and absent on another would tell a caller which limiter refused it, which
is the one thing the byte-identity above exists to prevent. Putting it on *every* 429 is a
coherent change and a reviewed one; it is not a rider on this block. There is also no
enable/disable flag, for the reason the escalating backoff gives: a boolean is the thing that
gets switched off in staging and copied into production, invisibly, in a way a raised threshold
is not. The budget is the knob.

The `[docs]` block decides whether this process serves the description of its own API. One
boolean, read by `GET /openapi.json` and by `GET /docs` — D74 narrowed D10 to admit exactly
one self-contained page, and both routes read this flag on every request. It is not a secret,
so it is committed in `config/default.toml` and stated in full in `config/production.toml`
rather than inherited (D12); unlike the `[realtime]`, `[worker]` and `[rate_limit]` numbers it *is* listed in `.env.example`,
because it is the one an operator is expected to flip for a single environment:

| Key | Environment | Default | Unit | Refused at boot |
|---|---|---|---|---|
| `enabled` | `APP__DOCS__ENABLED` | `true` in `config/default.toml`; **`false`** stated in `config/production.toml`; staging inherits `true` | boolean | nothing — both values are meaningful. A value the loader cannot read as a boolean is refused by deserialization, naming `docs.enabled` and the layer it came from. `1`/`on`/`yes` and `0`/`off`/`no` are read as booleans, so `APP__DOCS__ENABLED=yes` serves the document rather than refusing to start |

**Off is a 404 from routes that stay mounted — and are still charged.** `false` does not
unmount anything: both routes are in the router under every value of this setting, the
public-read limiter spends a unit of the source's budget before the handler runs (as it does on
every public read — so a page load spends two, one for the page and one for the document it
fetches), and each handler then answers the same `NOT_FOUND` envelope an unknown path gets,
produced by the fallback's own error rather than imitated. So the paths are indistinguishable
from any unknown path to a caller, they still answer 413 to a body over the cap, and they still
appear in every route census. Conditional mounting was rejected for exactly that: the router's shape would
depend on configuration, and the body-limit matrix expects a 413 from every mounted route
whatever the configuration says.

**The document is public or off, never gated by role.** A browser navigation carries no
`Authorization` header and there is no mechanism for it to, and the only browser-native
credential is the cookie D23 forbids — so a role gate would
gate the JSON for tools and leave a page broken, or gate nothing. Production therefore states
`false`: the choice there is "everyone" or "no one". Turning it on for one environment is this
variable and a restart, never a rebuild — which is why it is a setting rather than a rule about
`env` (a production-like staging would have to lie about its environment to opt in) or a cargo
feature (production would run a binary CI never tested).

The `[observability]` block's third key turns on trace export ([Observability](#observability)).
It is not a secret, and it is listed in `.env.example` by name. Every refusal names both the
setting and its variable and never repeats the value, since a URL can carry a credential:

| Key | Environment | Default | Unit | Refused at boot |
|---|---|---|---|---|
| `otlp_endpoint` | `APP__OBSERVABILITY__OTLP_ENDPOINT` | empty, which is off. Committed empty in `config/default.toml` and restated in `config/production.toml` | the collector's base URL: scheme, host, optional port and optional trailing `/`, such as `http://otel-collector:4318`. The service appends `/v1/traces` | a value that is not an absolute URL with a host; a scheme other than `http` or `https`; a username or password; a path other than `/`; a query; a fragment |

The endpoint is the only way to turn export on. The standard `OTEL_EXPORTER_OTLP_*ENDPOINT`
variables do nothing without it and lose to it with it. `log_level` and `log_format` in the same
block are unchanged, and `RUST_LOG`, when set, still replaces `log_level`.

## Layout

The folders under `src/` follow the project layout of a .NET clean-architecture solution, and the
patterns came with it: a generic repository, a unit of work, a trait per service. They are rebuilt
on Rust idioms rather than transliterated.

```
src/
  main.rs            process wrapper: load config, dispatch migrate/serve, shut down cleanly
  lib.rs             everything else, so tests can build the router without a socket
  core/
    dtos/            request and response bodies, camelCase on the wire
    entities/        user, refresh_token, password_reset_code, language, resource_key,
                     resource_value, lookup, upload
    enums/           the enums stored in entity columns
    extensions/      password hashing and reset codes
    services/        the service traits (D15)
    settings/        config.rs — settings, layered sources, startup validation; error.rs —
                     AppError and the JSON error envelope; session.rs — SessionContext,
                     per-request identity for audit stamping
    *.rs             validated value types: LanguageCode, LookupType, Translation,
                     UploadFilename, UploadKind, PhoneNumber
  infrastructure/
    persistence/     generic Repository<E>, UnitOfWork, QueryOptions (repositories/), the pool
                     (context/)
    notifications/   MailTransport behind IEmailSender, the shared email envelope and one module
                     per message body (email/); SmsClient behind ISmsSender (sms/)
  migrations/        the sea-orm-migration runner: users, refresh_tokens, email canonicalisation,
                     password_reset_codes, languages, resource_keys, resource_values, lookups,
                     uploads, outbox_messages, session versions
  services/
    general/         the implementations behind the service traits — auth, user, rate limit,
                     localization, reference data (D45), upload
  utilities/
    file_system/     storage.rs — ensure_upload_dir, the boot-time upload directory check; the
                     service writes there
    logging/         telemetry.rs — tracing subscriber setup, and trace export when configured
    realtime/        the WebSocket contract: message envelope and close codes, the per-instance
                     connection registry, the socket task (heartbeat, expiry, drain), and the
                     Redis fanout behind IRealtimePush
    redis/           RedisHandle — tolerant connect, self-healing ping, rate-limit counters,
                     and the fail-open read-through primitives (D37)
    workflows/       worker.rs — the background worker: the outbox delivery loop and the
                     scheduled sweep
  web/
    startup.rs       router assembly and the middleware stack
    cli.rs           clap surface: migrate up|down|status, grant-admin, or serve when absent
    controllers/     HTTP handlers (health, ws, auth, users, localization, lookups,
                     resource_keys, uploads) and docs.rs — the OpenAPI document root,
                     GET /openapi.json and GET /docs; docs.html is that page, compiled into
                     the binary
    extensions/      JWT sign/verify and refresh tokens
    middlewares/     CurrentUser
docs/                the long-form commentary for src/: one .md per .rs, at the same path (D98)
tests/               integration tests: the real router against real Postgres and Redis, and the
                     unit tests of src/, at the same paths (D99)
config/              default.toml + per-environment overrides
observability/       the local observability stack: compose.yaml (collector, Tempo, Loki,
                     Prometheus, Grafana), local.yaml (the profile's entry point and the
                     containerised service), each store's config, and grafana/ (datasources,
                     the dashboard). Not copied into the image
scripts/ci.sh        the definition of done, runnable
```

## Contributing

Issues and pull requests are welcome. Before opening one, run the checks the project holds
itself to. The integration tests need Postgres and Redis, so start them first:

```bash
docker compose up -d
./scripts/ci.sh
```

Conventions worth knowing first:

- **No `.unwrap()`, `.expect()` or `panic!` on a path a request can reach.** Errors are
  `AppError` values, rendered as one JSON envelope.
- **Data access goes through `Repository<E>`**, so soft-delete filtering and audit stamping
  cannot be skipped.
- **Every source file has a design note** in [docs/](docs/) and its unit tests in
  [tests/](tests/), both at the same path. A change in behaviour updates both.
- **Every DTO is `#[serde(rename_all = "camelCase")]`**: snake case in Rust, camel case on
  the wire.

Comments and docs cite the project's planning notes, which are kept outside this repository:
`(D28)` is an architecture decision, `technical-spec §4` a section of a feature spec and
`tasks.md` box 7 a step in its task list, `security.md §2 [HARD]` (or `security §2`) a clause
of a coding standard, and `CLAUDE rule 12` one of the twelve hard rules. The conventions above
summarise the ones that matter most.

## License

[MIT](LICENSE).
