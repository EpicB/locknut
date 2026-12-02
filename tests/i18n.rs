//! **Router tier** for the two public localization reads, against the real router `startup::build`
//! assembles (db-driven-i18n technical-spec §9, §12, §17; tasks.md Tests boxes 2 and 3).
//!
//! What only this tier can show is that the two routes are reachable *as mounted*: outside
//! `guarded(...)`, with no `CurrentUser` to extract and nothing to authorise (§12), answering over
//! real HTTP with the status and the bytes a client will actually see. Six properties, each in its
//! own test, a seventh — boundary validation — as a block of tests at the end, an eighth that is
//! the only thing here reaching past the two localization reads, and a ninth that is the wire shape
//! itself, held in a snapshot rather than in an assertion:
//!
//! Bare `§` references are to db-driven-i18n's technical spec. Property 8's section cites the
//! reference-data-crud spec as well, so every reference inside it names which spec it means.
//!
//! 1. Both endpoints answer with **no `Authorization` header at all** — the point of mounting them
//!    publicly, and a circular dependency if it were otherwise (a visitor at the login screen has
//!    no credential and needs the word "Password" translated).
//! 2. A garbage bearer changes **nothing**: the response is byte-identical to the one with no
//!    header, because nothing on this path inspects a token.
//! 3. An **empty database** answers `[]` with 200, and 404 for a code no live language carries.
//! 4. A **live language with no strings** answers `{}` with 200 — asserted *against* the 404, so
//!    the two are visibly different answers rather than two ways of saying "nothing".
//! 5. A code stored as `pt-br` is reachable as `PT-br`, `pt-BR` and `PT-BR`.
//! 6. Two requests for one catalogue return **byte-identical** bodies.
//! 7. **Boundary validation** (§11, Amendment 1): an over-long segment, a segment containing `:`,
//!    a segment containing whitespace, and a segment carrying a percent-encoded control character
//!    are each **422** — not 400 — and each is arranged so that a request which had reached the
//!    service would visibly have answered something else. One residue is pinned rather than fixed:
//!    a segment whose percent-decoding is not valid UTF-8 is refused by axum's own extractor with a
//!    `text/plain` 400, outside the project's JSON envelope.
//! 8. **Three postures toward one unreachable dependency** (§6, §7; reference-data-crud §8): in a
//!    single test on a single arrangement, five public reads answer 200 / 404 / 422 with their
//!    content from a source whose public-read budget was spent on the first of them, three
//!    administrator writes answer 201 / 200 / 204 with their effects read back out of Postgres, a
//!    credential endpoint answers 429, and `/health/ready` answers 503. The one test in this file
//!    that drives routes outside `src/web/controllers/localization.rs`, and the reason it does is the
//!    contrast — four verdicts about one dead Redis, of which the writes' is the one that sits
//!    between the other two and could most easily be quietly assimilated to either.
//! 9. **The success body of each endpoint, pinned as an `insta` snapshot** (§5, §9): a multi-row
//!    language list and a multi-string catalogue, spelled out byte for byte so a changed wire shape
//!    arrives as a diff a reviewer reads rather than as a passing suite. The properties above
//!    assert *that* the shape is right; this one shows what it is.
//!
//! ## Postgres: a private schema per test (D26)
//!
//! Same harness as `tests/auth.rs` and `tests/i18n_service.rs`, for D26's reasons: `AppState.db`
//! is a [`RepositoryFactory`] over a *pooled* connection, so a test transaction is invisible to
//! the router and every fixture write would land outside the rollback. So each test gets
//! [`ConnectOptions::set_schema_search_path`] to a per-run name, `CREATE SCHEMA`,
//! [`Migrator::up`] inside it, `DROP SCHEMA … CASCADE` at the end, plus a sweep of any
//! same-prefix schema older than [`STALE_SCHEMA_SECS`] so a panicking test self-heals on the next
//! run. `seaql_migrations` lands in the private schema too, so **`public` stays at zero applied
//! migrations** — which `tests/migrations.rs` asserts and would notice.
//!
//! A schema per *test* rather than per suite is what makes property 3 expressible at all: "an
//! empty database" is a claim about a freshly migrated schema with nothing in it, and a schema
//! shared with the seeding tests could not make it.
//!
//! ## Redis: a handle pointed at a dead port, and that is deliberate
//!
//! [`dead_cache`] targets `redis://127.0.0.1:1/`, which is refused rather than dropped, so every
//! cache operation in this binary fails immediately.
//!
//! The reason is `GET /api/languages`. Its cache key is `i18n:v1:langs` (§5) — a **process-global
//! literal with no variable segment**, so it cannot be made unique per test the way
//! `i18n:v1:res:{code}` can. Against a live cache, "an empty database answers `[]`" would be
//! decided by whatever some other test, some other test binary, or a run of this suite five
//! minutes ago left under that one key: the assertion would pass for the wrong reason, or fail for
//! one, and there is no `DEL` on [`RedisHandle`] to clear it with. A dead handle makes every
//! request read the source of truth, which is what a router-tier suite is asserting about anyway
//! — the endpoint's answer, not the cache's memory of it.
//!
//! The read-through itself is not skipped, it is covered where it can be isolated:
//! `tests/i18n_service.rs` drives `resources`, whose key carries a per-test language code, and
//! pins that a miss populates the cache and the next call issues no query. Nothing here re-proves
//! it, and property 6 below is *stronger* for the dead cache — with no entry to serve twice,
//! byte-identity is a property of the fold and of `BTreeMap` (§9) rather than of a cached string
//! being handed back unchanged.
//!
//! Consequence, stated because it looks like a fault and is not: **every public read in this
//! binary emits two fail-open `WARN`s**. One is `cached_get`'s "falling back to the source of
//! truth" (§6); the other is the limiter's admitted `dimension="public_read"`, because the three
//! reads are charged against `rl:pub:{ip}` at their mounting and that counter is on this same
//! refused port (public-read technical-spec §2, D72). Both are their postures doing exactly what
//! they promise — an unreachable cache is a miss and an unreachable counter admits, never an error
//! — and the assertions on the two lines belong to `tests/i18n_service.rs` and to
//! `src/services/general/rate_limit.rs`'s unit tests respectively. Property 8's other requests emit the
//! rest of what the same dead port produces: `cached_forget`'s lost invalidation, once per
//! namespace each administrator write was supposed to clear (reference-data-crud §8, D37), the
//! limiter's "failing closed" on the credential request, and readiness' "redis is unreachable".
//! Five kinds of log line and one handle — and the two that come from the *same* limiter say
//! opposite things, which is property 8 in one sentence. No subscriber is installed here, so the
//! events go nowhere — the service tier owns every assertion on their content.
//!
//! ## Four later boxes landed in this file, each as its own section
//!
//! The boundary-validation box is property 7's block: it added its own constants, one read helper,
//! and its tests, and changed nothing above. The two-postures box is property 8's, and it needed
//! one harness change — [`TestApp::get`] was `GET`-only, so [`TestApp::send`] now builds every
//! request and `get` / [`post_json`](TestApp::post_json) delegate to it. The snapshot box is
//! property 9's, and it needed one more: a language list worth snapshotting has an RTL row in it,
//! and [`TestApp::seed_language`] fixes `is_rtl` at `false`, so
//! [`seed_language_row`](TestApp::seed_language_row) now takes all four columns and `seed_language`
//! delegates to it with `false`. The administrator-writes box widened property 8 to three postures
//! and needed one more again: the replace endpoint is addressed by resource-key id, which
//! [`TestApp::seed_strings`] discarded, so [`seed_string`](TestApp::seed_string) now inserts one
//! pair and returns its key row and `seed_strings` loops over it. That box's own section adds the
//! administrator seeding, the bearer it signs, and three read-back helpers. No test outside the
//! section a box owns changed behaviour under any of the four.
//!
//! [`TestApp::get`] keeps the response as raw [`Bytes`], which is what a byte comparison needs and
//! what lets property 9 snapshot the **bytes on the wire** rather than a `serde_json::Value`
//! re-serialized from them (property 9's section says why the difference matters here).
//!
//! [`ConnectOptions::set_schema_search_path`]: sea_orm::ConnectOptions::set_schema_search_path
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use chrono::Duration;
use http_body_util::BodyExt;
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection,
    Statement,
};
use sea_orm_migration::MigratorTrait;
use serde_json::{Value, json};
use tower::ServiceExt;

use rust_backend::core::entities::{language, lookup, resource_key, resource_value, user};
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::config::RedisSettings;
use rust_backend::infrastructure::persistence::Q;
use rust_backend::migrations::Migrator;
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::web::extensions::jwt;
use rust_backend::web::startup::{self, AppState};

// === Fixture values ============================================================

/// The name every per-test schema starts with, and the sweep's `LIKE` pattern.
const SCHEMA_PREFIX: &str = "test_i18n_router_";

/// How old a leftover schema must be before the sweep drops it. Longer than a whole `cargo test`
/// run, so a concurrently running suite's live schema is never taken out from under it; short
/// enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// A cache target nothing listens on — this suite's whole Redis isolation strategy (module docs).
///
/// Port 1 is *refused* rather than dropped, so the failure is immediate and no test waits out a
/// connect timeout. Deliberately not `common::tolerant_cache()`, whose `redis://localhost:6379` is
/// dead in this repo's compose setup (Redis is remapped to 6380) but alive on any machine running
/// a default Redis — a suite resting on that would quietly stop testing anything.
const DEAD_CACHE_URL: &str = "redis://127.0.0.1:1/";

/// The public-read budget this binary runs under: **one request per window**, on one flat bucket
/// shared by all three public reads and charged against the single address [`test_source`] returns.
///
/// So the second read any test here sends is already over it, and most tests send more than two.
/// Every one of them still gets the status its own property is about, because the counter store is
/// [`DEAD_CACHE_URL`] and the public-read limit fails **open** (public-read technical-spec §2,
/// D72) — which makes this whole binary a standing assertion of that posture, and property 8 the
/// place it is asserted deliberately rather than incidentally.
///
/// Set on this suite's own `Settings` and never in `common::mock_settings`, which keeps the
/// production default of six hundred: lowering it harness-wide would put a budget of one under
/// suites that share a *live* cache and a fixed source, and they would begin refusing reads they
/// take for granted (public-read technical-spec §14 risk 1).
const ONE_PUBLIC_READ: u32 = 1;

/// The `Authorization: Bearer` value the invalid-bearer case sends.
///
/// **Obvious junk, and nothing else is acceptable here** (security §2): a real-looking JWT in a
/// test file is a credential-shaped string in the repository, and this test needs no structure at
/// all — the point is that nothing on this path parses the header, so a value that could not
/// survive parsing is the honest input. It is also a sentinel: it appears nowhere else, so a
/// response body that echoed it would be unmistakable.
const A_JUNK_BEARER: &str = "this-is-not-a-token-zzz-sentinel";

/// A plausible resource key, in the shape client source writes it: `SCREAMING_SNAKE_CASE`, matched
/// by exact equality and never lowercased (`resource_key`'s module doc).
const SAVE_KEY: &str = "GENERAL_SAVE";

/// A second identifier. With [`DELETE_KEY`] it makes the byte-identity case non-trivial: the three
/// are *inserted* in an order that is not their sorted order, so a body that echoed insertion
/// order — or the order Postgres happened to return the rows in — would differ from the one
/// `BTreeMap` produces.
const CANCEL_KEY: &str = "GENERAL_CANCEL";

/// A third identifier, for the reason [`CANCEL_KEY`] gives.
const DELETE_KEY: &str = "GENERAL_DELETE";

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

// === Harness ===================================================================

/// Seconds since the epoch, or 0 if the clock is before it.
fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A schema name unique per run and per test in it, carrying its own creation time so the sweep
/// can tell a live schema from debris with no shared state between processes.
///
/// Digits, an underscore and the prefix only — nothing here can carry a quote, which is what makes
/// the interpolation below safe.
fn unique_schema() -> String {
    format!(
        "{SCHEMA_PREFIX}{}_{}_{}",
        epoch_secs(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// The peer address every request in this binary arrives from, from the IPv6 documentation prefix
/// (RFC 3849).
///
/// **The three public reads do derive a key from it.** `startup::public_read_limited` wraps the
/// sub-router they are declared in, `limit_public_read` extracts `ConnectInfo`, and every one of
/// them is charged against `rl:pub:{ip}` — one flat bucket across all three, per source
/// (public-read technical-spec §3, D72) — so every read in this file is counted against this one
/// address and the whole binary shares the bucket. One fixed address is still enough, and the
/// reason is now a posture rather than an absence: the counter store is the same dead port every
/// other dependency here is (module docs), so the charge fails **open** and the budget is
/// immaterial. [`TestApp::new`] sets that budget to [`ONE_PUBLIC_READ`] rather than leaving it at
/// the production default precisely so "immaterial" is asserted by every test in the file instead
/// of being true only because no limit was ever approached.
///
/// It is inserted by hand because the server path installs it for *every* request via
/// `into_make_service_with_connect_info` (`main.rs`), which `oneshot` does not run — so a
/// router-tier request without it is not the request the server would see. Two extractors would
/// now answer its absence with a 500 rather than with the status under test: the layer in front of
/// the reads, and property 8's credential request, which derives `rl:src:login:{ip}` from it
/// (`tests/rate_limit.rs`) and is about a 429.
fn test_source() -> SocketAddr {
    SocketAddr::new(
        "2001:db8::1"
            .parse()
            .expect("a valid documentation address"),
        54_321,
    )
}

/// A cache handle pointed at a port nothing listens on, so every cache operation fails and every
/// read reaches the source of truth (module docs, [`DEAD_CACHE_URL`]).
async fn dead_cache() -> RedisHandle {
    let settings = RedisSettings {
        url: DEAD_CACHE_URL.to_owned(),
        connect_timeout_secs: 1,
    };

    RedisHandle::connect(&settings)
        .await
        .expect("connect hands back a handle even when the server is unreachable")
}

/// Drops any same-prefix schema older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// This is the self-heal for a panicking test, which never reaches its own [`TestApp::teardown`].
/// Every failure is swallowed: two concurrent tests may pick the same victim, and losing that race
/// is not a test failure. The `\_` escapes are real — `_` is a single-character wildcard in `LIKE`,
/// so the unescaped pattern would match names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_i18n\_router\_%'",
    );
    let Ok(rows) = conn.query_all_raw(listing).await else {
        return;
    };

    let now = epoch_secs();
    for row in rows {
        let Ok(name) = row.try_get::<String>("", "nspname") else {
            continue;
        };
        // Defence in depth on an identifier that came back from the database rather than from
        // `unique_schema`: a name carrying a quote could not be interpolated safely.
        if name.contains('"') {
            continue;
        }
        let created = name
            .strip_prefix(SCHEMA_PREFIX)
            .and_then(|rest| rest.split('_').next())
            .and_then(|secs| secs.parse::<u64>().ok())
            .unwrap_or(0);
        if now.saturating_sub(created) < STALE_SCHEMA_SECS {
            continue;
        }

        let _ = conn
            .execute_unprepared(&format!("DROP SCHEMA \"{name}\" CASCADE"))
            .await;
    }
}

/// One response, kept as the **raw bytes** the client would receive.
///
/// Not a `String`: byte-identity is one of this box's criteria, and `String::from_utf8_lossy`
/// replaces invalid sequences, so two different bodies could compare equal after conversion. The
/// text and JSON views below are for readable assertions and failure messages, never for the
/// identity comparison itself.
struct Response {
    status: StatusCode,
    body: Bytes,
}

impl Response {
    /// The body as text, for an exact-literal assertion or a failure message.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body as JSON. Panics with the body when it is not JSON, so a surprise (an HTML error
    /// page, an empty body) reads as itself rather than as a parse failure.
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|error| panic!("body is not JSON ({error}): {}", self.text()))
    }
}

/// One test's world: a private migrated schema, the real router over it, and the state behind that
/// router so fixtures are written through the same repository the router reads with.
struct TestApp {
    state: AppState,
    router: Router,
    conn: DatabaseConnection,
    schema: String,
}

impl TestApp {
    /// A migrated private schema and the assembled router over it, with the cache dead.
    ///
    /// One connection serves as both admin and application pool: `SET search_path` to a schema
    /// that does not exist yet is legal in Postgres, so the pool can be opened before the
    /// `CREATE SCHEMA` its own connection then runs (`tests/auth.rs`).
    ///
    /// Settings are `common::mock_settings()` with exactly one field changed, and both halves of
    /// that sentence are load-bearing for property 8.
    ///
    /// The changed field is `rate_limit.public_read_max_requests`, lowered to [`ONE_PUBLIC_READ`]
    /// — see there for why a budget no test can stay under is the right one for a binary whose
    /// counter store is dead, and why it is set here rather than in the shared harness.
    ///
    /// Everything else is untouched, and the credential thresholds are why that matters rather
    /// than merely being tidy. The credential request property 8 sends is measured against
    /// `auth.rate_per_source_max_attempts`, and the harness default of twenty is what makes its
    /// 429 unambiguously the fail-closed one rather than an exhausted budget. An override there
    /// would quietly take that distinction away, which is why property 8 asserts both of the
    /// budgets it was given instead of trusting this comment.
    async fn new() -> Self {
        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            .max_connections(4)
            .min_connections(1)
            // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the committed
            // tomls), so the tested path is the shipped one.
            .sqlx_logging(false);

        let conn = Database::connect(options).await.unwrap_or_else(|error| {
            panic!(
                "could not connect to the test database: {error}\n\
                 Is Postgres running? Start it with `docker compose up -d`, or point \
                 TEST_DATABASE_URL at a reachable database (see .env.example)."
            )
        });

        drop_stale_schemas(&conn).await;
        conn.execute_unprepared(&format!("CREATE SCHEMA \"{schema}\""))
            .await
            .expect("create this test's private schema");
        Migrator::up(&conn, None)
            .await
            .expect("apply the real migration set inside this test's schema");

        let mut settings = common::mock_settings();
        settings.rate_limit.public_read_max_requests = ONE_PUBLIC_READ;

        let state = common::app_state(settings, conn.clone(), dead_cache().await).await;
        let router = startup::build(state.clone()).expect("router builds");

        Self {
            state,
            router,
            conn,
            schema,
        }
    }

    /// Drops this test's schema and everything in it. Best effort: a panicking test never gets
    /// here, which is what [`drop_stale_schemas`] exists for.
    async fn teardown(self) {
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .await;
    }

    /// One `GET` through the whole router — every layer, the real handler, the real service.
    ///
    /// `bearer` is `None` for a request with **no `Authorization` header at all**, which is the
    /// arrangement properties 1 and 2 turn on; `Some(_)` sets the header verbatim.
    async fn get(&self, path: &str, bearer: Option<&str>) -> Response {
        self.send("GET", path, bearer, None).await
    }

    /// One `POST` of a JSON body, with no `Authorization` header — the shape every credential
    /// endpoint takes (`tests/auth.rs`).
    ///
    /// Added for property 8 at the end of this file, which is the only thing in this binary that
    /// drives a route outside `src/web/controllers/localization.rs`; the two localization reads are `GET`s,
    /// so nothing above needs it. `Content-Type: application/json` is set here rather than left to
    /// the caller because axum's `Json` extractor refuses a body without it — the same header
    /// `tests/auth.rs`'s `call` sets, for the same reason. On property 8's endpoint the limiter
    /// answers before that extractor runs either way, so the header is not what earns the 429; it
    /// is what makes the request the one a client actually sends, so that the *next* thing to
    /// answer if the limiter ever admitted it would be the service rather than a 415.
    async fn post_json(&self, path: &str, body: String) -> Response {
        self.send("POST", path, None, Some(body)).await
    }

    /// One request through the whole router, with [`ConnectInfo`] installed by hand.
    ///
    /// The one place a request is built, so [`get`](Self::get) and
    /// [`post_json`](Self::post_json) cannot drift apart in what they install on it — which
    /// matters most for the `ConnectInfo` extension, whose absence is a 500 from the extractor
    /// on any handler that reads the peer address (`test_source`).
    async fn send(
        &self,
        method: &str,
        path: &str,
        bearer: Option<&str>,
        body: Option<String>,
    ) -> Response {
        let mut builder = Request::builder().method(method).uri(path);
        if let Some(bearer) = bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        let body = match body {
            Some(json) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(json)
            }
            None => Body::empty(),
        };

        let mut request = builder.body(body).expect("a valid request");
        request.extensions_mut().insert(ConnectInfo(test_source()));

        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("the router responds");

        let status = response.status();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("the body collects")
            .to_bytes();

        Response { status, body }
    }

    /// Writes one live **left-to-right** language — every case in this file except property 9's
    /// language-list snapshot, which is the only one for which the direction is part of the answer.
    ///
    /// Delegates to [`seed_language_row`](Self::seed_language_row) with `is_rtl: false`, which is
    /// the value this method always passed. Kept as a three-argument call so no test above property
    /// 9 has to name a column it does not care about.
    async fn seed_language(&self, code: &str, name: &str, is_default: bool) -> language::Model {
        self.seed_language_row(code, name, false, is_default).await
    }

    /// Writes one live language through the repository the router itself reads with — so the audit
    /// columns are stamped by `add` and never here (CLAUDE rule 6), and no fixture names
    /// `is_deleted` (CLAUDE rule 5).
    ///
    /// `code` must already be lower case: `ck_languages_code_lowercase` is a database check, and a
    /// fixture is not the place to discover it (`tests/i18n_schema.rs` owns that assertion).
    ///
    /// At most one row per schema may carry `is_default` — `ux_languages_single_default` is a
    /// partial unique index over the live rows that set it (§1) — so a second `true` in one test is
    /// a database error rather than a wrong body.
    async fn seed_language_row(
        &self,
        code: &str,
        name: &str,
        is_rtl: bool,
        is_default: bool,
    ) -> language::Model {
        self.state
            .db
            .repository::<language::Entity>(&common::anonymous_session())
            .add(language::ActiveModel {
                code: Set(code.to_owned()),
                name: Set(name.to_owned()),
                is_rtl: Set(is_rtl),
                is_default: Set(is_default),
                ..Default::default()
            })
            .await
            .expect("the language inserts")
    }

    /// Writes each identifier and its text for `language_id`, in the given order.
    ///
    /// Identifiers are global rather than per language (`ux_resource_keys_key`), so calling this
    /// twice with one identifier in one schema would collide — no test here does, because each
    /// seeds a single language's strings.
    ///
    /// Delegates to [`seed_string`](Self::seed_string), which is where the two inserts live.
    /// Property 8 needs one seeded identifier's **id** and the rest of this file does not, so the
    /// single-row form is the one that hands a row back and this one keeps discarding it: no test
    /// above property 8 has to name a value it does not use.
    async fn seed_strings(&self, language_id: i64, strings: &[(&str, &str)]) {
        for (key, text) in strings {
            self.seed_string(language_id, key, text).await;
        }
    }

    /// Writes one identifier and its text for `language_id`, handing back the **key row**.
    ///
    /// Both of `resource_values`' foreign keys are `NOT NULL`, so the key row is created before
    /// the translation that points at it — which is also why the key row is the one worth
    /// returning: `PUT /api/admin/resource-keys/{id}/values` is addressed by that id
    /// (reference-data-crud technical-spec §14), so property 8's replace would otherwise have to
    /// read back a row it just wrote in order to address it.
    ///
    /// The two repositories are built per call rather than once per batch, as the batch form used
    /// to do. `RepositoryFactory::repository` clones a pooled handle and a session; it opens
    /// nothing, so the cost is a clone per row and the statements issued are unchanged.
    async fn seed_string(&self, language_id: i64, key: &str, text: &str) -> resource_key::Model {
        let session = common::anonymous_session();

        let row = self
            .state
            .db
            .repository::<resource_key::Entity>(&session)
            .add(resource_key::ActiveModel {
                key: Set(key.to_owned()),
                ..Default::default()
            })
            .await
            .expect("the resource key inserts");

        self.state
            .db
            .repository::<resource_value::Entity>(&session)
            .add(resource_value::ActiveModel {
                language_id: Set(language_id),
                resource_key_id: Set(row.resource_key_id),
                value: Set(text.to_owned()),
                ..Default::default()
            })
            .await
            .expect("the translation inserts");

        row
    }
}

// === Property 1: both reads are reachable without a credential ==================

/// Both endpoints answer **200 with content and no `Authorization` header at all** — which is what
/// §12 mounts them outside `guarded(...)` for.
///
/// One behaviour across two routes, deliberately: the property is "this pair is on the public
/// surface", and asserting it of one route would leave the other free to regress into a 401 while
/// the suite stayed green. A 401 here is the failure this test exists to catch, and it would be a
/// circular dependency shipped — the SPA cannot render its login screen without these strings, and
/// a visitor at that screen has no credential by construction.
///
/// The bodies are asserted, not just the statuses, because "it answered" must not be satisfiable
/// by an empty 200: the camelCase wire shape is CLAUDE rule 12 and the later `insta` box pins it
/// as a shape, but a test that only counted statuses would pass against a handler serving nothing.
#[tokio::test]
async fn both_localization_reads_answer_with_no_authorization_header() {
    let app = TestApp::new().await;
    let english = app.seed_language("en", "English", true).await;
    app.seed_strings(english.language_id, &[(SAVE_KEY, "Save")])
        .await;

    let list = app.get("/api/languages", None).await;
    let catalogue = app.get("/api/resources/en", None).await;

    assert_eq!(
        list.status,
        StatusCode::OK,
        "GET /api/languages must answer an anonymous visitor: {}",
        list.text()
    );
    assert_eq!(
        catalogue.status,
        StatusCode::OK,
        "GET /api/resources/en must answer an anonymous visitor: {}",
        catalogue.text()
    );
    assert_eq!(
        list.json(),
        json!([{ "code": "en", "name": "English", "isRtl": false, "isDefault": true }]),
        "the language list carries the seeded row in the camelCase wire shape"
    );
    assert_eq!(
        catalogue.json(),
        json!({ SAVE_KEY: "Save" }),
        "the catalogue is the identifier → text map itself, with no envelope (§9)"
    );

    app.teardown().await;
}

// === Property 2: a token is never inspected =====================================

/// A garbage bearer produces a response **byte-identical** to the one with no header, on both
/// routes.
///
/// Neither route is inside `guarded(...)`, so nothing on this path reads the header — and the
/// strongest statement of that is not "both are 200" but "the two responses are the same bytes".
/// The status equality alone would hold for a pair of 401s and for a pair of 500s, so the
/// anonymous response is pinned to 200 first and the identity is asserted after; a route that
/// grew a guard, or a handler that started varying its body by caller, fails here.
///
/// The bearer is transparent junk, never a real-looking token ([`A_JUNK_BEARER`]).
#[tokio::test]
async fn an_invalid_bearer_produces_a_byte_identical_response_on_both_reads() {
    let app = TestApp::new().await;
    let english = app.seed_language("en", "English", true).await;
    app.seed_strings(english.language_id, &[(SAVE_KEY, "Save")])
        .await;

    let anonymous_list = app.get("/api/languages", None).await;
    let bearer_list = app.get("/api/languages", Some(A_JUNK_BEARER)).await;
    let anonymous_catalogue = app.get("/api/resources/en", None).await;
    let bearer_catalogue = app.get("/api/resources/en", Some(A_JUNK_BEARER)).await;

    assert_eq!(
        anonymous_list.status,
        StatusCode::OK,
        "the anonymous language list must succeed, or the identity below is between two \
         failures: {}",
        anonymous_list.text()
    );
    assert_eq!(
        anonymous_catalogue.status,
        StatusCode::OK,
        "the anonymous catalogue must succeed, or the identity below is between two failures: {}",
        anonymous_catalogue.text()
    );
    assert_eq!(
        (bearer_list.status, &bearer_list.body),
        (anonymous_list.status, &anonymous_list.body),
        "a rejected-looking token must change nothing about the language list: got {} / {}",
        bearer_list.status,
        bearer_list.text()
    );
    assert_eq!(
        (bearer_catalogue.status, &bearer_catalogue.body),
        (anonymous_catalogue.status, &anonymous_catalogue.body),
        "a rejected-looking token must change nothing about the catalogue: got {} / {}",
        bearer_catalogue.status,
        bearer_catalogue.text()
    );

    app.teardown().await;
}

// === Property 3: an empty database ==============================================

/// A freshly migrated database with no rows in it serves `[]` with **200, not a 404**.
///
/// Nothing seeds these tables (§14 decision 8), so this is the answer the very first deploy gives:
/// emptiness is a correct answer for a system with no content, and turning it into an error is the
/// tempting mistake. The body is compared as the exact two bytes rather than through
/// `Vec::is_empty`, because `[]`, `{}` and `{"items":[]}` are all "empty" to a parsed assertion and
/// only one of them is the contract (§9).
///
/// This is the test the dead cache exists for. `i18n:v1:langs` has no variable segment, so against
/// a live Redis this assertion would be decided by whatever another test, another binary, or an
/// earlier run of this file left under that one key — passing or failing for a reason that has
/// nothing to do with this schema (module docs).
#[tokio::test]
async fn an_empty_database_serves_an_empty_language_list() {
    let app = TestApp::new().await;

    let list = app.get("/api/languages", None).await;

    assert_eq!(
        list.status,
        StatusCode::OK,
        "an empty catalogue of languages is a 200: {}",
        list.text()
    );
    assert_eq!(
        list.text(),
        "[]",
        "the empty language list is the empty JSON array at the top level"
    );

    app.teardown().await;
}

/// A code no live language carries is a **404**, on the same empty database that answers `[]` for
/// the list.
///
/// The asymmetry is the point and it is not an inconsistency: a list of nothing is a complete
/// answer, while a request for *one* language's strings names something that does not exist. `en`
/// is used precisely because it is the code a reader would assume must work (§4's read 1 resolves
/// nothing, and the 404 that follows is the unknown-code answer and the soft-deleted-language
/// answer indistinguishably, §10).
#[tokio::test]
async fn an_empty_database_resolves_no_language_code() {
    let app = TestApp::new().await;

    let catalogue = app.get("/api/resources/en", None).await;

    assert_eq!(
        catalogue.status,
        StatusCode::NOT_FOUND,
        "no live language has that code, so the catalogue read is a 404: {}",
        catalogue.text()
    );
    assert_eq!(
        catalogue.json()["error"]["code"],
        json!("NOT_FOUND"),
        "the 404 travels on the project's one error envelope, `{{error: {{code, message}}}}`, so a \
         client branches on the same stable code it does everywhere else: {}",
        catalogue.text()
    );

    app.teardown().await;
}

// === Property 4: `{}` and the 404 are different answers =========================

/// A live language with no strings answers `{}` with **200**, and the 404 for an unresolved code
/// is a **different answer** — asserted in one test, because the distinction is the behaviour.
///
/// `{}` means "this language is live and has no content yet"; the 404 means "no such live
/// language". A handler that collapsed the two would make a language awaiting translation
/// indistinguishable from a typo in the URL, and either collapse direction would keep a
/// single-case test green: 404-for-both passes a test that only checked the unknown code, and
/// 200-`{}`-for-both passes one that only checked the empty language. So both requests run here
/// and the two responses are compared to each other.
#[tokio::test]
async fn a_live_language_with_no_strings_is_an_empty_object_and_not_the_404() {
    let app = TestApp::new().await;
    app.seed_language("zz", "Zzz Test Locale", false).await;

    let empty = app.get("/api/resources/zz", None).await;
    let unresolved = app.get("/api/resources/xx", None).await;

    assert_eq!(
        empty.status,
        StatusCode::OK,
        "a live language with no strings is a 200: {}",
        empty.text()
    );
    assert_eq!(
        empty.text(),
        "{}",
        "the empty catalogue is the empty JSON object at the top level"
    );
    assert_eq!(
        unresolved.status,
        StatusCode::NOT_FOUND,
        "a code no live language carries is a 404: {}",
        unresolved.text()
    );
    assert_ne!(
        (empty.status, &empty.body),
        (unresolved.status, &unresolved.body),
        "\"live but empty\" and \"no such language\" must be distinguishable answers"
    );

    app.teardown().await;
}

// === Property 5: case-insensitive code matching =================================

/// A language stored as `pt-br` is reachable as `PT-br`, `pt-BR` and `PT-BR`, and every spelling
/// serves the same catalogue.
///
/// Two halves meet here: [`LanguageCode`] lowercases *after* validating (§11), so the value that
/// reaches the query is canonical whatever the caller typed, and
/// `ck_languages_code_lowercase` guarantees the stored side already matches — which is why the
/// filter is a plain indexed equality and never a `lower()` on the column (§4). Neither half is
/// observable from outside; this is.
///
/// A loop rather than a case per spelling: `rstest` is not a dev-dependency of this crate and
/// adding one is not this box's to do, so the spelling is interpolated into every message instead
/// — a failure names the casing that failed, which is what the table-driven form buys. Each
/// spelling is compared against the canonical response's bytes, and the canonical body is pinned
/// to a literal first so the comparison cannot be satisfied by four identical `{}`s.
///
/// [`LanguageCode`]: rust_backend::core::LanguageCode
#[tokio::test]
async fn a_stored_language_code_is_reachable_in_every_casing() {
    let app = TestApp::new().await;
    let brazilian = app
        .seed_language("pt-br", "Português (Brasil)", false)
        .await;
    app.seed_strings(brazilian.language_id, &[(SAVE_KEY, "Salvar")])
        .await;

    let canonical = app.get("/api/resources/pt-br", None).await;

    assert_eq!(
        canonical.status,
        StatusCode::OK,
        "the canonical spelling resolves: {}",
        canonical.text()
    );
    assert_eq!(
        canonical.text(),
        format!(r#"{{"{SAVE_KEY}":"Salvar"}}"#),
        "the canonical spelling serves the seeded string, so the comparisons below are not \
         between empty catalogues"
    );
    for spelling in ["PT-br", "pt-BR", "PT-BR"] {
        let served = app.get(&format!("/api/resources/{spelling}"), None).await;

        assert_eq!(
            served.status,
            StatusCode::OK,
            "`{spelling}` must resolve the language stored as `pt-br`: {}",
            served.text()
        );
        assert_eq!(
            served.body, canonical.body,
            "`{spelling}` must serve the same catalogue as `pt-br`, byte for byte"
        );
    }

    app.teardown().await;
}

// === Property 6: byte-identical bodies ==========================================

/// Two requests for one language's catalogue return **the same bytes**.
///
/// Compared as bytes and not as parsed maps, because the parsed comparison is the one that cannot
/// fail: two `HashMap`-backed responses with the entries in different orders are equal as values
/// and different on the wire, and it is the wire that clients cache, hash and diff. `BTreeMap` is
/// what makes the property hold (§9), so the sorted order is asserted too — the three identifiers
/// are *inserted* in the order save, cancel, delete and must come back cancel, delete, save,
/// which no insertion order or database row order produces by accident.
///
/// With the cache dead (module docs) this is a claim about the fold and the map type rather than
/// about a cached string being handed back unchanged: both responses are built from three fresh
/// Postgres reads, so identity is the code's, not the store's.
#[tokio::test]
async fn two_requests_for_one_catalogue_return_byte_identical_bodies() {
    let app = TestApp::new().await;
    let english = app.seed_language("en", "English", true).await;
    app.seed_strings(
        english.language_id,
        &[
            (SAVE_KEY, "Save"),
            (CANCEL_KEY, "Cancel"),
            (DELETE_KEY, "Delete"),
        ],
    )
    .await;

    let first = app.get("/api/resources/en", None).await;
    let second = app.get("/api/resources/en", None).await;

    assert_eq!(
        first.status,
        StatusCode::OK,
        "the catalogue read succeeds: {}",
        first.text()
    );
    assert_eq!(
        first.body,
        second.body,
        "two requests for unchanged data must serialize identically: {} then {}",
        first.text(),
        second.text()
    );
    assert_eq!(
        first.text(),
        format!(r#"{{"{CANCEL_KEY}":"Cancel","{DELETE_KEY}":"Delete","{SAVE_KEY}":"Save"}}"#),
        "the entries are in identifier order, which is what makes the bytes reproducible (§9)"
    );

    app.teardown().await;
}

// === Property 7: boundary validation, and how "it never reached the database" is shown ==========
//
// §11's four criteria, read against **422** rather than 400 (Amendment 1: `AppError::Validation` is
// the project's only boundary-validation variant and it renders 422 with wire code `VALIDATION`;
// the 400 in §10's table is a factual error about the existing code, not an intent). The fourth
// criterion — "a percent-encoded control character" — is two cases with two different shapes, so
// there are five tests plus the byte/character reading of the length bound.
//
// Every case here is a *rejection*, so each test has to answer the question a status code alone
// cannot: was the segment refused at the boundary, or did it reach the service and get refused
// later? Two mechanisms were available and the weaker one is used, stated plainly rather than
// implied:
//
// - **A query log is not available.** `TestApp::new` sets `sqlx_logging(false)`, matching
//   `persistence::context::pool` against the committed `statement_logging = false`, so there are no statements in any
//   log to assert the absence of — and turning it on here would mean the tested path is not the
//   shipped one.
// - **`LogCapture` is not available either.** `tracing` caches per-callsite interest against the
//   *global* dispatcher and `tracing_core::dispatcher::set_global_default` does not rebuild that
//   cache, so a subscriber installed by one test in this binary never sees callsites the other
//   tests already reached with none installed. An absence assertion over the log would pass
//   vacuously and a positive control would flake; `tests/access_log.rs` documents the same hazard
//   and is a one-test binary because of it. The log half of security §2 is asserted instead where
//   it can be honestly: `src/web/controllers/localization.rs`'s unit test renders the error and asserts the
//   segment reaches neither the body nor a `\n`, and `AppError::Validation`'s `&'static str` field
//   list means `log_detail` has nothing else it *could* carry (`src/core/settings/error.rs`).
//
// So the database half is established by **arranging a database in which a request that got through
// would answer differently**. For the `:`, whitespace and newline cases the decoded junk segment is
// seeded as a live `languages` row — which the column permits, because `ck_languages_code_lowercase`
// is the only thing the database checks about `code` and every one of these strings equals its own
// lower case. That is itself worth noticing: the *database* would store and serve a code containing
// a colon quite happily, so `LanguageCode` is the only thing standing between a visitor and the
// key space §5 builds. [`live_language_with_code`] then runs §4's read 1 with that raw string as the
// needle and finds the row, so the query the handler would have delegated is demonstrated to have
// an answer — and property 4 above has already pinned that answer as a 200. A 422 cannot be the
// service's word.
//
// The over-long case cannot be arranged that way (nothing seventeen characters long fits
// `VARCHAR(16)`), so it is contrasted in-test with a well-formed unknown code: the service's answer
// on that schema is visibly a 404, and the rejection is visibly not it.
//
// What none of this establishes is that no statement executed. That stronger claim is asserted
// where it can be — `src/web/controllers/localization.rs`'s unit tests put `times(0)` on the mocked service,
// so a call fails the test when the mock drops. The cache half is structural here: this binary's
// Redis is a dead port (module docs), so no key could be written whatever the handler did.

/// Seventeen characters, one past `languages.code`'s `VARCHAR(16)` — the same input
/// `LanguageCode`'s own unit tests use for the bound.
///
/// The one case with no detector row, because no row could carry it.
const AN_OVER_LONG_CODE: &str = "en-abcdefghijklmn";

/// A code carrying the one character this validation exists for. Five characters, lower case, and
/// therefore storable — which is the whole point of the test that uses it.
const A_COLON_CODE: &str = "en:rl";

/// A code carrying a **real newline**, which is what `%0A` decodes to before the handler sees it.
/// Seven bytes, so the length bound is not what refuses it.
const A_NEWLINE_CODE: &str = "en\nq7z";

/// The wire spelling of [`A_NEWLINE_CODE`] — what a client actually sends. The test asserts the two
/// agree rather than trusting that they do.
const A_NEWLINE_SEGMENT: &str = "en%0Aq7z";

/// The tail of [`A_NEWLINE_CODE`]: a sentinel that appears nowhere else, so a response body or a
/// log line carrying it would be unmistakable.
const A_NEWLINE_SENTINEL: &str = "q7z";

/// A segment whose percent-decoding is not valid UTF-8 — the residue case, refused by axum's
/// `Path<String>` extractor before the handler body runs.
const AN_INVALID_UTF8_SEGMENT: &str = "en%FF";

/// The text every detector language's one string carries: obvious junk, appearing nowhere else, so
/// a body that served it would be unmistakable (security §2's rule applied to a fixture).
const A_DETECTOR_TEXT: &str = "ZZZ_never_served_sentinel";

/// The four whitespace positions, as `(wire segment, decoded code)`.
///
/// Leading, trailing and interior are all present because **nothing is trimmed**
/// (`LanguageCode::parse`'s doc: a surrounding space is a rejection, not something to normalise
/// away, or two spellings of one code would reach the cache key space). The tab is there because
/// the charset admits letters, digits and one hyphen, so every whitespace character is excluded by
/// construction rather than by a list of the ones somebody remembered.
///
/// Percent-encoded on the wire out of necessity: a raw space or tab is not a legal URI character,
/// so `http::Uri` would refuse the request before axum ever routed it.
const WHITESPACE_CASES: [(&str, &str); 4] = [
    ("%20en", " en"),
    ("en%20", "en "),
    ("e%20n", "e n"),
    ("en%09", "en\t"),
];

/// §4 read 1, run with a **raw, unvalidated** needle: the live language whose `code` is exactly
/// `code`, or `None`.
///
/// The same statement `LocalizationService::resources` issues — `get_single` with one equality on
/// `code` and nothing about `is_deleted` (D16, CLAUDE rule 5) — through the same repository the
/// router reads with. That is what makes it a counterfactual rather than an assertion about a
/// different query: it is the read a rejected request would have caused, executed here to show it
/// had an answer waiting.
async fn live_language_with_code(app: &TestApp, code: &str) -> Option<language::Model> {
    app.state
        .db
        .repository::<language::Entity>(&common::anonymous_session())
        .get_single(Q::<language::Entity>::new().filter(language::Column::Code.eq(code)))
        .await
        .expect("the raw-needle code lookup succeeds")
}

/// An over-long segment is **422**, and the **404** a well-formed unknown code gets on the same
/// schema is what shows the rejection did not come from the service.
///
/// Seventeen characters against a sixteen-character column: no row could carry it, so this is the
/// one case that cannot be given a detector row (section docs). The control request replaces it —
/// `zz` is well formed and resolves nothing, so it travels the whole path and comes back 404, which
/// is what "the service answered" looks like here.
///
/// Which rule fires is deliberately not asserted. The accepted shape is narrower than the column,
/// so the length bound and the subtag rule both refuse this input; the criterion is the outcome,
/// and `src/core/language_code.rs` owns the rule-level tests.
#[tokio::test]
async fn an_over_long_language_code_is_rejected_with_422_and_not_the_404_the_service_gives() {
    let app = TestApp::new().await;
    assert_eq!(
        AN_OVER_LONG_CODE.len(),
        17,
        "the fixture must be one byte past the sixteen-character column, or this test is about a \
         code that fits"
    );

    let rejected = app
        .get(&format!("/api/resources/{AN_OVER_LONG_CODE}"), None)
        .await;
    let unresolved = app.get("/api/resources/zz", None).await;

    assert_eq!(
        rejected.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "an over-long segment is refused at the boundary with 422 and code VALIDATION, not 400 \
         (Amendment 1): {}",
        rejected.text()
    );
    assert_eq!(
        rejected.json()["error"]["code"],
        json!("VALIDATION"),
        "the rejection travels on the project's one error envelope: {}",
        rejected.text()
    );
    assert_eq!(
        unresolved.status,
        StatusCode::NOT_FOUND,
        "the control request must reach the service, or there is nothing to contrast the 422 \
         against: {}",
        unresolved.text()
    );

    app.teardown().await;
}

/// An over-long segment is rejected **whichever unit the length bound counts**.
///
/// `is_well_formed` bounds `raw.len()`, which is bytes; §11 says "length ≤ 16" and names no unit.
/// Nine `é` is nine characters and eighteen bytes — the only direction the two readings can
/// disagree in, since bytes are never fewer than characters. Under the byte reading the length bound
/// refuses it; under the character reading the ASCII charset check does. The outcome is the same,
/// and pinning the outcome is what keeps the document's ambiguity harmless.
///
/// Percent-encoded because a raw non-ASCII byte is not a legal URI character: `http::Uri` refuses
/// it before axum routes anything, so the encoded form is the only way this input can arrive at all.
#[tokio::test]
async fn an_over_long_language_code_is_rejected_whether_its_length_counts_bytes_or_characters() {
    let app = TestApp::new().await;
    let segment = "%C3%A9".repeat(9);

    let rejected = app.get(&format!("/api/resources/{segment}"), None).await;

    assert_eq!(
        rejected.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "nine characters and eighteen bytes must be refused under either reading of the bound: {}",
        rejected.text()
    );
    assert_eq!(
        rejected.json()["error"]["code"],
        json!("VALIDATION"),
        "the rejection travels on the project's one error envelope: {}",
        rejected.text()
    );

    app.teardown().await;
}

/// A segment containing `:` is **422 even though this schema holds a live language whose code is
/// exactly that string** — the security case, asserted on its own rather than as a row in a table
/// of junk.
///
/// The detector row is what makes the claim more than a status comparison: the language is live, it
/// carries a string, and [`live_language_with_code`] runs the very lookup the service would have
/// run and finds it. A request that reached the service would therefore have answered 200 with
/// [`A_DETECTOR_TEXT`] in the body (property 1's shape), so a 422 with that text absent is the
/// boundary refusing the segment and not the database failing to find it.
#[tokio::test]
async fn a_language_code_containing_a_colon_is_rejected_even_though_the_database_holds_that_code() {
    let app = TestApp::new().await;
    let detector = app
        .seed_language(A_COLON_CODE, "Colon Detector Locale", false)
        .await;
    app.seed_strings(detector.language_id, &[(SAVE_KEY, A_DETECTOR_TEXT)])
        .await;
    let found = live_language_with_code(&app, A_COLON_CODE).await;

    // Why this one character has a test to itself. The validated code is interpolated into a Redis
    // key — `format!("i18n:v1:res:{code}")` in `src/services/general/localization.rs` (§5) — and it arrives
    // from an unauthenticated path segment. Two concrete consequences if a `:` could get through,
    // both read off the code rather than asserted here:
    //
    //   1. The caller shapes key structure. Today the code is the key's *last* segment, so what a
    //      `:` buys is forged structure inside `i18n:v1:res:` rather than an escape from it — but
    //      the rate limiter's `rl:` / `rlf:` / `rlg:` / `rlp:` families are one separator away in
    //      the same flat namespace, and the invariant is what keeps that true of every future key
    //      builder, not just this one.
    //   2. The caller writes into the log. `namespace_of` in `src/utilities/redis/operations.rs` redacts
    //      everything after a key's **final** `:` before either cache primitive logs, which is what
    //      makes the one visitor-influenced segment the one segment that cannot reach a log line
    //      (security §2 [HARD]). For `i18n:v1:res:en:rl` the final `:` is inside the caller's own
    //      text, so `i18n:v1:res:en:` is what would be logged — the caller's `en` has escaped the
    //      redaction.
    //
    // Both are why the guarantee is a private-field newtype the service signature demands, rather
    // than a check somebody remembers to call. This test is that guarantee seen from outside.
    let rejected = app
        .get(&format!("/api/resources/{A_COLON_CODE}"), None)
        .await;

    assert!(
        found.is_some(),
        "the detector row for {A_COLON_CODE:?} is missing, so the 422 below would prove nothing — \
         the column's only check is `ck_languages_code_lowercase`, which this code satisfies"
    );
    assert_eq!(
        rejected.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a segment containing `:` must be refused before it can become a cache key: {}",
        rejected.text()
    );
    assert_eq!(
        rejected.json()["error"]["code"],
        json!("VALIDATION"),
        "the rejection travels on the project's one error envelope: {}",
        rejected.text()
    );
    assert!(
        !rejected.text().contains(A_DETECTOR_TEXT),
        "the seeded catalogue was served, so the segment reached the database: {}",
        rejected.text()
    );
    assert!(
        !rejected.text().contains(A_COLON_CODE),
        "the rejected segment was echoed back to the caller (security §2): {}",
        rejected.text()
    );

    app.teardown().await;
}

/// `%3A` and a literal `:` are refused **indistinguishably**, byte for byte.
///
/// axum percent-decodes a path parameter before the handler sees it, so both spellings arrive as
/// the same string and encoding is not a way around the check. Asserted as response identity rather
/// than as two equal statuses: that is the statement a caller probing for a difference would be
/// looking for, and it would still hold if someone gave the two spellings different messages, which
/// is precisely what must not happen.
#[tokio::test]
async fn a_percent_encoded_colon_is_refused_indistinguishably_from_a_literal_one() {
    let app = TestApp::new().await;
    let detector = app
        .seed_language(A_COLON_CODE, "Colon Detector Locale", false)
        .await;
    app.seed_strings(detector.language_id, &[(SAVE_KEY, A_DETECTOR_TEXT)])
        .await;

    let literal = app
        .get(&format!("/api/resources/{A_COLON_CODE}"), None)
        .await;
    let encoded = app.get("/api/resources/en%3Arl", None).await;

    assert_eq!(
        encoded.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "the encoded spelling must be refused too, or the check is one `%3A` from being bypassed: \
         {}",
        encoded.text()
    );
    assert_eq!(
        (encoded.status, &encoded.body),
        (literal.status, &literal.body),
        "the two spellings of one segment must be one answer: got {} / {}",
        encoded.status,
        encoded.text()
    );
    assert!(
        !encoded.text().contains(A_DETECTOR_TEXT),
        "the seeded catalogue was served, so the decoded segment reached the database: {}",
        encoded.text()
    );

    app.teardown().await;
}

/// Whitespace **anywhere** in a segment is 422 — leading, trailing, interior, and a tab — each with
/// a live language of that exact code sitting in the schema.
///
/// Nothing is trimmed, so a surrounding space is a rejection rather than a normalisation
/// (`LanguageCode::parse`'s doc, and the reason it gives: two spellings of one code would mean two
/// cache keys for one catalogue). The detector rows carry no strings, which is enough — a live
/// language with no strings answers 200 `{}` (property 4), so 422 is again an answer the service
/// could not have given.
///
/// A loop rather than `rstest`, for the reason property 5 gives: it is not a dev-dependency of this
/// crate and adding one is not this box's to do, so the spelling and the decoded code are
/// interpolated into every message and a failure names the case that failed.
#[tokio::test]
async fn whitespace_anywhere_in_a_language_code_is_rejected() {
    let app = TestApp::new().await;
    for (index, (_, code)) in WHITESPACE_CASES.into_iter().enumerate() {
        app.seed_language(code, &format!("Whitespace Detector {index}"), false)
            .await;
    }

    for (segment, code) in WHITESPACE_CASES {
        let found = live_language_with_code(&app, code).await;
        let rejected = app.get(&format!("/api/resources/{segment}"), None).await;

        assert!(
            found.is_some(),
            "the detector row for {code:?} is missing, so the 422 below would prove nothing"
        );
        assert_eq!(
            rejected.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "`{segment}` decodes to {code:?}, which a live language carries, and must still be \
             refused at the boundary: {}",
            rejected.text()
        );
        assert_eq!(
            rejected.json()["error"]["code"],
            json!("VALIDATION"),
            "`{segment}` must be refused on the project's one error envelope: {}",
            rejected.text()
        );
    }

    app.teardown().await;
}

/// `%0A` — a percent-encoded control character that **decodes to a real newline** — is 422 on the
/// JSON envelope, and the response echoes nothing.
///
/// This is the half of the control-character criterion that reaches the handler. axum hands the
/// body the *decoded* segment, so the newline arrives as itself: the request that a
/// `#[tracing::instrument]` on this handler would have turned into a caller-written log record
/// (which is why `src/web/controllers/localization.rs` declines the attribute). The response assertions are
/// what this tier can hold honestly — no newline in the body, no sentinel, no detector text. The
/// log-line half is asserted in `src/web/controllers/localization.rs`'s unit tests, for the reason the
/// section docs give: a subscriber installed by one test in this binary cannot see callsites the
/// others already reached without one.
#[tokio::test]
async fn a_percent_encoded_newline_is_rejected_with_the_json_envelope_and_echoes_nothing() {
    let app = TestApp::new().await;
    assert_eq!(
        A_NEWLINE_SEGMENT.replace("%0A", "\n"),
        A_NEWLINE_CODE,
        "the wire spelling and the decoded code must be the same segment, or this test is about \
         two different inputs"
    );
    assert!(A_NEWLINE_CODE.ends_with(A_NEWLINE_SENTINEL));
    let detector = app
        .seed_language(A_NEWLINE_CODE, "Newline Detector Locale", false)
        .await;
    app.seed_strings(detector.language_id, &[(SAVE_KEY, A_DETECTOR_TEXT)])
        .await;
    let found = live_language_with_code(&app, A_NEWLINE_CODE).await;

    let rejected = app
        .get(&format!("/api/resources/{A_NEWLINE_SEGMENT}"), None)
        .await;

    assert!(
        found.is_some(),
        "the detector row for {A_NEWLINE_CODE:?} is missing, so the 422 below would prove nothing"
    );
    assert_eq!(
        rejected.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a decoded control character must be refused at the boundary: {}",
        rejected.text()
    );
    assert_eq!(
        rejected.json()["error"]["code"],
        json!("VALIDATION"),
        "the rejection travels on the project's one error envelope, unlike the `%FF` residue \
         below: {}",
        rejected.text()
    );
    assert!(
        !rejected.text().contains('\n'),
        "a newline reached the response body, which is one byte from a forged log record: {:?}",
        rejected.text()
    );
    assert!(
        !rejected.text().contains(A_NEWLINE_SENTINEL),
        "the rejected segment was echoed back to the caller (security §2): {}",
        rejected.text()
    );
    assert!(
        !rejected.text().contains(A_DETECTOR_TEXT),
        "the seeded catalogue was served, so the decoded segment reached the database: {}",
        rejected.text()
    );

    app.teardown().await;
}

/// A segment whose percent-decoding is **not valid UTF-8** is refused by axum's extractor as a
/// `text/plain` 400, outside the project's JSON envelope.
///
/// **This test asserts a known inconsistency, not a designed behaviour.** Every other rejection on
/// this API answers `{error: {code, message}}`; this one answers axum's own body, because
/// `Path<String>` cannot produce a `String` from bytes that are not UTF-8 and rejects before the
/// handler body runs. The security property is unaffected — the request reaches neither the cache
/// nor the database, and axum's message names the parameter and not its value — and the fix is one
/// line (`Result<Path<String>, PathRejection>` mapped to `AppError::Validation`), deliberately not
/// taken because mapping *every* path rejection to 422 would also turn a mis-mounted route, whose
/// only symptom is `MissingPathParams`, into a per-request 422 instead of the loud 500 it should be.
/// `src/web/controllers/localization.rs` carries that reasoning in full.
///
/// So: if someone later takes that fix, **this is the test that fails**, and the failure is the
/// signal that the residue was closed on purpose rather than drifted into. What to change it to is
/// the shape the test above asserts — 422 with `error.code == "VALIDATION"`.
///
/// No detector row is possible here, and that is not a gap: a code that is not valid UTF-8 cannot
/// be stored in a `text` column at all. The 400 arrives from the extractor, above the handler and
/// therefore above anything that could reach Postgres or Redis.
#[tokio::test]
async fn a_segment_that_is_not_utf8_is_refused_by_the_extractor_outside_the_json_envelope() {
    let app = TestApp::new().await;

    let refused = app
        .get(&format!("/api/resources/{AN_INVALID_UTF8_SEGMENT}"), None)
        .await;

    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "axum's `Path` rejection is a 400, and pinning it is what makes closing this residue a \
         visible change: {}",
        refused.text()
    );
    assert!(
        serde_json::from_slice::<Value>(&refused.body).is_err(),
        "this body is the residue: it is deliberately *not* the JSON envelope a client branches \
         on, so a test that found JSON here means the fix was taken and this test is the one to \
         update: {}",
        refused.text()
    );
    assert!(
        refused.text().contains("lang"),
        "the rejection must name the parameter, which is what makes it safe to render: {}",
        refused.text()
    );
    assert!(
        !refused.body.contains(&0xFF),
        "the undecodable byte was echoed back to the caller (security §2): {:?}",
        refused.body
    );

    app.teardown().await;
}

// === Property 8: three postures toward one unreachable dependency ===============================
//
// **What the test below is for: one arrangement, four surfaces, three postures.** With this
// binary's Redis unreachable (module docs) the same process answers a localization read with 200,
// an administrator write with its ordinary success status **and a row that is still there
// afterwards**, a credential request with 429, and readiness with 503 — and that is not four
// unrelated facts, it is one deliberate split that db-driven-i18n technical-spec §6 and §7 argue
// for at length and that reference-data-crud technical-spec §8 extends to the writes:
//
// | surface | posture on an unreachable Redis | why |
// |---|---|---|
// | the three public reads (i18n slice; public-read D72) | **fail open twice** — the cache misses and the limiter in front of the route admits, so the answer is the one a reachable Redis would have given | the cache is a latency optimisation over a source of truth that is still reachable; refusing would invent an outage out of a degraded optimisation, and refusing *because the counter is gone* would do it while leaving that source of truth idle |
// | every administrator write (reference-data-crud §8, D37) | **fail open, and the write stands** — the row is committed *before* the forget is attempted, `cached_forget` returns `()`, and the response is the one a reachable cache would have produced | the write has already committed by the time the cache is touched, so an error would tell an administrator their save failed when it did not, and invite a retry that either duplicates or 409s. `src/core/settings/error.rs` gains no cache variant, so there is no path from a forget to a response |
// | the six credential endpoints (D22) | **fail closed** — `AppError::RateLimited`, 429 | a rate-limit counter has no source of truth to fall back to, and a limiter outage that admitted traffic would remove brute-force protection at the moment it is worth removing |
// | `/health/ready` (D19's revisit, i18n §7) | **503** — `redis: "unreachable"` | readiness is a *per-instance* verdict, and an instance that can authenticate nobody is not ready however well it serves the i18n reads |
//
// The middle row is the one this box added, and its position in the table is the argument: the
// writes are a **third caller sitting between two opposed answers to the identical fault**. They
// are not a third policy — they take the reads' fail-open posture — but they are the caller for
// which fail-open is easiest to get wrong, because unlike a read they have already changed the
// database by the time the cache is reached. D37 distinguishes the two halves of the posture by
// return type: `cached_get` hands back an `Option` and a miss is a value, `cached_forget` hands
// back `()` and a failure is not expressible. Nothing between them may quietly become the
// limiter's answer.
//
// **The reads sit behind two fail-open dependencies now, not one, and their budget is spent.**
// Since the three public reads were charged at their mounting (public-read technical-spec §3,
// D72), each one passes `startup::limit_public_read` before its handler: the layer asks `rl:pub:{ip}`
// over this same refused port, and an unreachable counter **admits** (`admits_public_read` returns
// `bool` and has no `Err` to propagate, D37). So the first row of the table above is two policies
// agreeing, and the test below sends five reads against a budget of one ([`ONE_PUBLIC_READ`]) so
// that the agreement is asserted rather than assumed — four of those five would be 429 under a
// limiter that failed closed the way the credential one does. That is criterion 7, and this file
// is the only place in the tree that can see it: of the other dead-cache suites,
// `tests/admin_matrix.rs` and `tests/uploads.rs` drive no public read at all, and
// `tests/body_limits.rs` reaches the charge only in its at-the-cap control, which asserts that the
// answer is not a 413 and would be just as green if it were a 429.
//
// **Why one test and not four.** Each posture is already pinned on its own where it can be
// isolated: `src/services/general/rate_limit.rs`'s unit tests pin every limiter dimension failing closed
// against a refused port, `tests/i18n_service.rs` pins the fail-open read plus its `WARN`,
// `src/services/general/reference_data.rs`'s unit tests pin the lookup, language and resource-key write
// paths each completing against a dead handle while `tests/reference_data_service.rs` pins one of
// them committing its row and emitting the `WARN` that names the namespace, and `tests/health.rs`
// pins `{"postgres":"ok","redis":"unreachable"}` over a mock database. What none of them can show
// is the *contrast*, because none
// of them holds more than one surface at a time. Four tests in four binaries, each asserting one
// verdict, is exactly the shape in which somebody unifying the cache policies sees one test fail
// and reads it as that one test being stale — the i18n suite going red for a "consistency" change
// to the limiter looks like an unrelated flake. One test over one arrangement cannot be read that
// way: the failure names the set, and the name says which set.
//
// **What "durable" means here, and why a status cannot say it.** Each write below is asserted
// twice: once on the status the endpoint contracts for (reference-data-crud §14), and once on the
// row, **read back through the repository rather than out of the response body**. The failure this
// second half exists to catch is a write that answers 201 and rolls back — an invalidation moved
// inside the unit of work, or a `?` on a forget that §8 says must return `()` — and that produces a
// perfectly ordinary success body. A status-only assertion would call it green, and it would be
// the worst of the postures in this table: an administrator told their save landed when the row is
// gone.
//
// **Why these three writes.** Not all nine rows of reference-data-crud §7's invalidation map:
// which keys each write forgets is the service tier's subject (that spec's §19) and is not
// observable from here at all, because a dead handle evicts nothing and remembers nothing. What is
// observable is
// the *shape* of the write behind each forget, so the three chosen are three shapes and three
// success statuses:
//
// - `POST /api/admin/lookups` — **201 with a body**, one `add`, one fixed key in the new
//   `lookup:v1` namespace. The newest caller of the cache, and the only one of the three whose
//   namespace this file's other properties never touch.
// - `PUT /api/admin/resource-keys/{id}/values` — **200 with a body**, one `UnitOfWork` (D17) and a
//   *computed* set of forgets. The only one of the three whose write is a transaction, which is
//   the one place "commit, then forget" (reference-data-crud §8) can be got wrong by moving a line.
// - `DELETE /api/admin/languages/{code}` — **204 with no body**, and that map's trap row: it forgets
//   **two** keys, one of them the process-global `i18n:v1:langs` this suite's dead cache exists
//   for. It is also the write whose lost forget costs the most — a retired language whose
//   catalogue keeps being served for a full TTL — which makes "the retirement still committed" the
//   most interesting of the three.
//
// **The stale entry the lost forget leaves is accepted by name, not asserted away.**
// Reference-data-crud §8 states the residue in as many words: a write that commits and then fails
// to forget leaves the cache stale
// until the TTL, and that is the fail-open posture working as designed. spec.md's operator story
// says the same from the other side — "the cached copy goes stale for at most its remaining
// lifetime, a warning names which cache namespace failed, and no administrator is told their save
// failed when it did not". So there is a spec answer and this test does not have to invent one.
// What follows for this file is that **no read is asserted after a write here**: with the handle
// dead there is nothing cached to go stale, every read is a miss by construction, and a fresh
// answer would prove the source of truth was reachable rather than that anything was invalidated.
// The read-after-write criterion is pinned where a live cache makes it mean something —
// `tests/reference_data.rs`, `tests/languages.rs`, `tests/resource_keys.rs` — and the `WARN`
// naming the namespace is pinned at the service tier through `LogCapture`, since this binary
// installs no subscriber.
//
// **What the 429 is, and what it is not.** It is the limiter failing closed on an unreachable
// counter — `RedisRateLimiter::check` maps the store error to `AppError::RateLimited` and logs the
// "failing closed" `WARN`. It is emphatically *not* an exhausted budget: `common::mock_settings()`
// admits twenty attempts per source and five per account, this test sends one request, and the
// assertion below pins that arrangement so the two facts cannot be confused. They are different
// claims and only the first one is this test's subject — a suite that accepted either would keep
// passing if the limiter started failing open and the budget were set to zero.
//
// One credential endpoint is driven, not five. `POST /api/auth/login` is the choice because it is
// the endpoint §7's argument is actually about: the concrete consequence it leans on is that an
// instance which cannot reach Redis "can authenticate nobody", and sign-in is where that is felt.
// It is also the only one of the five charging two dimensions (security §9 [HARD]), so the request
// below passes through more of the limiter than any other would. That the other four refuse
// identically is a property of the single `check` all three *credential* dimensions funnel through
// — the fourth dimension, the public read above, deliberately does not — and it is asserted at the
// tier that owns it: `rate_limit.rs`'s `every_credential_dimension_shares_one_fail_closed_path`,
// beside the sibling that pins the public read admitting over the same dead cache. Widening this
// test to all five would re-prove that and dilute what only this test can say.
//
// The body is well formed on purpose. `login` runs `check_source` **before** `validated`
// (`src/web/controllers/auth.rs`), so a malformed body would also be 429 — and that is precisely why the
// body must be valid: with junk in it, a 429 would be consistent with the limiter being reached
// *and* with a validation path that happened to answer the same way, and the test would no longer
// distinguish the fact it claims. A well-formed body has exactly one reason to come back 429.

/// The address the credential request signs in as: a reserved documentation domain (RFC 2606),
/// and an account that is deliberately **not** seeded.
///
/// No fixture backs it because none can matter — the request is refused at `check_source`, before
/// `validated` and long before any account lookup — and seeding one would suggest the 429 had
/// something to do with whether the credential was right.
const A_NEVER_REGISTERED_EMAIL: &str = "nobody@example.com";

/// The password that request carries. Transparent junk, past the DTO's eight-character floor so
/// the body is well formed, and nothing anywhere ever verifies it.
///
/// **Obvious junk, and nothing else is acceptable here** (security §2), for the reason
/// [`A_JUNK_BEARER`] gives: a real-looking password in a test file is a credential-shaped string
/// in the repository. Its only job is to make the body valid.
const A_JUNK_PASSWORD: &str = "not-a-password-zzz-sentinel";

/// The exact body `/health/ready` returns when Postgres answers and Redis does not
/// (`src/web/controllers/health.rs`).
///
/// Asserted whole rather than by status alone, and the `"postgres":"ok"` half is the load-bearing
/// one: it is what shows the 503 is the *cache's* verdict, and — read together with the two 200s
/// above it — that the source of truth those 200s came from was reachable all along.
const THE_DEGRADED_READINESS_BODY: &str =
    r#"{"status":"degraded","checks":{"postgres":"ok","redis":"unreachable"}}"#;

/// The account the three writes act as, on the same reserved documentation domain (RFC 2606) as
/// the sign-in above — and, unlike that one, seeded, because these three requests have to get past
/// both guards rather than be refused in front of them.
const AN_ADMINISTRATOR_EMAIL: &str = "admin@example.com";

/// A syntactically-plausible Argon2id PHC string for that account. Nothing in this test verifies a
/// password — the administrator arrives by bearer, and the one request that carries a password is
/// refused before any account is looked up — so this value only has to round-trip as an opaque
/// `TEXT` column. Spelled out here rather than imported: `tests/reference_data.rs` holds the same
/// constant and neither file may reach into the other.
const A_PLACEHOLDER_PASSWORD_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4";

/// The lifetime of the bearer this test mints. Long enough that no test can outrun it, short enough
/// to be obviously a test value; the expiry path belongs to `tests/auth.rs`.
const ADMINISTRATOR_TOKEN_TTL_MINUTES: i64 = 15;

/// The language the `DELETE` retires, and the second half of the language list the read below
/// returns.
///
/// A language of its own rather than `en`: retiring the **default** is not refused today and the
/// service's comment records that as a gap nobody has ruled on, so a test that took that path would
/// be resting its 204 on an open question and would go red for a reason that has nothing to do with
/// the cache the day somebody closes it.
const A_RETIRED_LANGUAGE_CODE: &str = "zz";

/// Its display name, and one more thing the list read has to carry back out of Postgres.
const A_RETIRED_LANGUAGE_NAME: &str = "Zzz Test Locale";

/// A code no live language in this schema carries — the read that has to answer **404** from a
/// source whose public-read budget is long spent.
///
/// Two characters and inside `LanguageCode`'s alphabet, so what refuses it is the *service's* 404
/// and not the validator's 422; the test asserts both answers one line apart, which is what makes
/// each of them a statement about which layer answered. Deliberately not
/// [`A_RETIRED_LANGUAGE_CODE`], which is still live when the reads run and is only retired by the
/// `DELETE` below.
const AN_UNRESOLVED_LANGUAGE_CODE: &str = "xx";

/// A category nothing in this test ever writes — the read that has to answer **200 `[]`**.
///
/// Deliberately not [`THE_LOOKUP_CATEGORY`], which the administrator `POST` below writes into: the
/// section above rules out asserting any read after a write here, and a category never written
/// cannot be one. `[]` rather than 404 is `GET /api/lookups/{type}`'s own answer for an unknown
/// category (reference-data-crud §16 decision 1), which is exactly what makes it worth sending —
/// an empty array proves the request reached the service, where a 404 could have come from
/// anywhere in the stack.
const AN_UNWRITTEN_LOOKUP_CATEGORY: &str = "zz_never_written";

/// The category the `POST` writes into — a literal, where `tests/reference_data.rs` has to generate
/// a unique one per test.
///
/// The difference is this binary's dead handle: `lookup:v1:{category}` is never written here, so
/// there is no entry for a parallel binary to poison or be poisoned by, and the assertion is on the
/// row rather than on the read. `zz_` keeps it out of the way of anything a product category would
/// plausibly be called. Lower case with underscores, well inside the 64 characters
/// `src/core/lookup_type.rs` accepts, or the request would be a 422 and never reach a repository.
const THE_LOOKUP_CATEGORY: &str = "zz_document_types";

/// The entry's code. Lower case and within the `code` alphabet, which the database checks
/// (`ck_lookups_code_lowercase`) and `tests/lookups_schema.rs` owns the assertions for.
const THE_LOOKUP_CODE: &str = "passport";

/// Its display name — the one field of the three the read-back compares that the database has no
/// check on, so a column mapping that swapped `code` and `name` would show up here.
const THE_LOOKUP_NAME: &str = "Passport";

/// The text the replace writes over the seeded `Save`.
///
/// "anyway" is the whole property in a word: the forget that follows this write cannot reach Redis,
/// and the new text is in the table regardless. It is also deliberately *not* the seeded string, so
/// the read-back distinguishes a committed replace from a rolled-back one — a value equal to the
/// original would be satisfied by both.
const THE_REPLACED_TEXT: &str = "Saved anyway";

/// Writes one live account holding [`UserRole::Admin`] and hands back a bearer for it.
///
/// Out of band by necessity: registration always writes the ordinary role and no endpoint on any
/// path changes one — reference-data-crud technical-spec §21 puts promotion in a CLI subcommand
/// precisely so it is unreachable over the network — so an account that genuinely *is* an
/// administrator has to be written rather than obtained.
///
/// The row is the authority and the claim is not (D28): `require_authenticated` loads the account
/// on every request and takes the role from it. The token's role is signed to match anyway, so that
/// nothing here rests on that divergence by accident; `tests/reference_data.rs` owns the case where
/// the two disagree.
///
/// Written through the repository the guard itself reads with, so the audit columns are stamped by
/// `add` and never here (CLAUDE rule 6), and signed with the settings on the state the router
/// holds, so the bearer is one the guard will actually accept.
async fn seed_administrator(app: &TestApp) -> String {
    let user_id = app
        .state
        .db
        .repository::<user::Entity>(&common::anonymous_session())
        .add(user::ActiveModel {
            email: Set(AN_ADMINISTRATOR_EMAIL.to_owned()),
            password_hash: Set(A_PLACEHOLDER_PASSWORD_HASH.to_owned()),
            full_name: Set("Seeded Administrator".to_owned()),
            user_type: Set(UserRole::Admin),
            ..Default::default()
        })
        .await
        .expect("the administrator account inserts")
        .user_id;

    let auth = &app.state.settings.auth;
    jwt::sign(
        user_id,
        UserRole::Admin,
        0,
        auth.jwt_secret.as_bytes(),
        &auth.jwt_issuer,
        &auth.jwt_audience,
        Duration::minutes(ADMINISTRATOR_TOKEN_TTL_MINUTES),
    )
    .expect("signing a test token succeeds")
}

/// The **live** lookup with that category and code, or `None` — through the repository, so D16's
/// filter applies and a retired row reads as absent (CLAUDE rule 5).
///
/// Addressed by the pair the request named rather than by the id the 201 carried, so the read-back
/// shares nothing with the response body it is checking: a handler that invented an id, and a
/// service that answered without writing, both fail here.
async fn live_lookup(app: &TestApp, category: &str, code: &str) -> Option<lookup::Model> {
    app.state
        .db
        .repository::<lookup::Entity>(&common::anonymous_session())
        .get_single(
            Q::<lookup::Entity>::new()
                .filter(lookup::Column::LookupType.eq(category))
                .filter(lookup::Column::Code.eq(code)),
        )
        .await
        .expect("the lookup read-back succeeds")
}

/// The **live** translation of `key_id` into `language_id`, or `None` — same repository, same
/// default filter, so a replace that retired the row instead of updating it reads as absent.
async fn live_translation(
    app: &TestApp,
    key_id: i64,
    language_id: i64,
) -> Option<resource_value::Model> {
    app.state
        .db
        .repository::<resource_value::Entity>(&common::anonymous_session())
        .get_single(
            Q::<resource_value::Entity>::new()
                .filter(resource_value::Column::ResourceKeyId.eq(key_id))
                .filter(resource_value::Column::LanguageId.eq(language_id)),
        )
        .await
        .expect("the translation read-back succeeds")
}

/// The language with that code **including a retired one** — the one read in this file that opts
/// out of D16's filter, which is what `.include_deleted()` is for.
///
/// It is what separates "the delete committed" from "the row was never written":
/// [`live_language_with_code`] answering `None` is satisfied by both, and this answering a row
/// whose `is_deleted` is set is satisfied by only one of them.
async fn stored_language(app: &TestApp, code: &str) -> Option<language::Model> {
    app.state
        .db
        .repository::<language::Entity>(&common::anonymous_session())
        .get_single(
            Q::<language::Entity>::new()
                .filter(language::Column::Code.eq(code))
                .include_deleted(),
        )
        .await
        .expect("the retired-language read-back succeeds")
}

/// **One unreachable Redis, four verdicts: 200 on the localization reads, a committed row behind
/// each administrator write, 429 on a credential endpoint, 503 on readiness** — the section above
/// says why they are one test.
///
/// Read as an argument rather than a list. The two i18n reads answer 200 *with their content*, so
/// the cache being gone cost nothing but a Postgres round trip (i18n §6, fail open) — and an empty
/// 200 would not do, because a future bug that served `[]` and `{}` from a broken query would
/// satisfy a status-only assertion while having lost the fallback this posture exists for. Three
/// more reads follow them from the same address — an unresolved code, a malformed segment, an
/// unwritten category — so that what is pinned is each route's own 404, 422 and `[]`, and so that
/// five reads have been charged against a budget of one: the limiter in front of all three routes
/// fails open on this same dead handle, which is criterion 7's "never 429, even from a source
/// whose budget would be exhausted were the store up" (public-read technical-spec §2, D72). The
/// three administrator writes then take the same posture from the other side: each answers the
/// status reference-data-crud §14 contracts for, and each leaves a row that is still there when the
/// repository is asked — the failed forget is a lost optimisation, not a lost save (that spec's §8,
/// D37).
/// The same outage, in the same process, on the same handle, refuses a well-formed sign-in with 429
/// (D22, fail closed) — the opposite verdict about the identical dependency, which is the whole
/// contrast i18n §6 draws. Readiness then reports exactly that split: `redis: "unreachable"`,
/// `postgres: "ok"`, 503, because an instance that can authenticate nobody is not ready even while
/// it localizes perfectly and takes edits (i18n §7, D19's revisit closed on 2026-07-27 with "no
/// change", recorded in `src/web/controllers/health.rs`).
///
/// So each verdict is the reason the next one is not an inconsistency. Unify the cache policies in
/// any direction and this test fails: fail-closed localization reads break the two 200s, a
/// fail-*closed* public-read limiter breaks all five of the reads — the budget is one and the
/// reads are five, so a limiter that refused what it could not count would answer four of them
/// 429 — a write that reported its failed forget breaks the three success statuses, a write that
/// rolled back on one breaks the three read-backs, a fail-*open* credential limiter breaks the
/// 429, and a readiness that stopped counting Redis breaks the 503 — which is the reciprocal
/// constraint i18n §7 puts on D22, now with a third caller between them, stated as an executable
/// constraint rather than a promise in a document.
#[tokio::test]
async fn one_dead_cache_serves_reads_commits_writes_refuses_credentials_and_degrades_readiness() {
    let app = TestApp::new().await;
    let english = app.seed_language("en", "English", true).await;
    let save = app.seed_string(english.language_id, SAVE_KEY, "Save").await;
    app.seed_language(A_RETIRED_LANGUAGE_CODE, A_RETIRED_LANGUAGE_NAME, false)
        .await;
    let administrator = seed_administrator(&app).await;
    // Read off the state the router actually holds, not off a second call to `mock_settings()`:
    // this is the budget the request below is measured against. Only the source dimension is
    // named because only it is reached — `check_source` returns early, so `check_account` never
    // runs and its budget cannot be what refused anything.
    let source_budget = app.state.settings.auth.rate_per_source_max_attempts;
    // The other budget this test is measured against, read off the same state for the same
    // reason: the reads below have to be over it, and a number asserted is a number that cannot
    // drift away from `TestApp::new` unnoticed.
    let read_budget = app.state.settings.rate_limit.public_read_max_requests;
    // The three read paths that are not literals, built once so the requests and the failure
    // messages below cannot name different paths.
    let unresolved_path = format!("/api/resources/{AN_UNRESOLVED_LANGUAGE_CODE}");
    // `A_COLON_CODE` comes from property 7's block above: the segment that block proves is a 422,
    // borrowed here to ask a different question of it — whether the limiter in front of the route
    // leaves that 422 alone when the budget is gone.
    let malformed_path = format!("/api/resources/{A_COLON_CODE}");
    let category_path = format!("/api/lookups/{AN_UNWRITTEN_LOOKUP_CATEGORY}");

    let list = app.get("/api/languages", None).await;
    let catalogue = app.get("/api/resources/en", None).await;
    let unresolved = app.get(&unresolved_path, None).await;
    let malformed = app.get(&malformed_path, None).await;
    let category = app.get(&category_path, None).await;
    let created_lookup = app
        .send(
            "POST",
            "/api/admin/lookups",
            Some(&administrator),
            Some(
                json!({
                    "lookupType": THE_LOOKUP_CATEGORY,
                    "code": THE_LOOKUP_CODE,
                    "name": THE_LOOKUP_NAME,
                })
                .to_string(),
            ),
        )
        .await;
    let replaced = app
        .send(
            "PUT",
            &format!("/api/admin/resource-keys/{}/values", save.resource_key_id),
            Some(&administrator),
            Some(json!({ "values": [{ "lang": "en", "value": THE_REPLACED_TEXT }] }).to_string()),
        )
        .await;
    let retired = app
        .send(
            "DELETE",
            &format!("/api/admin/languages/{A_RETIRED_LANGUAGE_CODE}"),
            Some(&administrator),
            None,
        )
        .await;
    let credential = app
        .post_json(
            "/api/auth/login",
            json!({ "email": A_NEVER_REGISTERED_EMAIL, "password": A_JUNK_PASSWORD }).to_string(),
        )
        .await;
    let readiness = app.get("/health/ready", None).await;
    // The durability half of each write, taken from the database rather than from the three bodies
    // above (section docs). Read after every request has been sent, so nothing here can be mistaken
    // for arrangement for the next one.
    let stored_lookup = live_lookup(&app, THE_LOOKUP_CATEGORY, THE_LOOKUP_CODE).await;
    let stored_translation =
        live_translation(&app, save.resource_key_id, english.language_id).await;
    let live_after_retirement = live_language_with_code(&app, A_RETIRED_LANGUAGE_CODE).await;
    let retired_row = stored_language(&app, A_RETIRED_LANGUAGE_CODE).await;

    let reads = [
        ("/api/languages", &list),
        ("/api/resources/en", &catalogue),
        (unresolved_path.as_str(), &unresolved),
        (malformed_path.as_str(), &malformed),
        (category_path.as_str(), &category),
    ];
    assert!(
        reads.len() > usize::try_from(read_budget).expect("a budget fits in a usize"),
        "this test sends {} public reads from one fixed source against a budget of {read_budget} \
         per window, and being over it is the arrangement rather than an accident: with a budget \
         no request here can stay under, every status below is the fail-open posture answering \
         (criterion 7) and not a limit nothing happened to reach",
        reads.len()
    );
    for (path, read) in reads {
        assert_ne!(
            read.status,
            StatusCode::TOO_MANY_REQUESTS,
            "`GET {path}` was refused by the public-read limiter over an unreachable counter \
             store. That limiter fails open (D72): a store it cannot reach admits, because \
             refusing would deny the request *and* leave idle the database that would have \
             answered it: {}",
            read.text()
        );
    }
    assert_eq!(
        list.status,
        StatusCode::OK,
        "an unreachable cache is a miss on the localization path, never an error (i18n §6): {}",
        list.text()
    );
    assert_eq!(
        list.json(),
        json!([
            { "code": "en", "name": "English", "isRtl": false, "isDefault": true },
            {
                "code": A_RETIRED_LANGUAGE_CODE,
                "name": A_RETIRED_LANGUAGE_NAME,
                "isRtl": false,
                "isDefault": false,
            },
        ]),
        "the language list must carry both seeded rows, or the 200 above is a fallback that fell \
         back to nothing. The second row is the one the DELETE below retires; the read ran first, \
         so it is still live here"
    );
    assert_eq!(
        catalogue.status,
        StatusCode::OK,
        "the catalogue read degrades open too, on the same dead handle (i18n §6): {}",
        catalogue.text()
    );
    assert_eq!(
        catalogue.json(),
        json!({ SAVE_KEY: "Save" }),
        "the catalogue must carry the seeded string, for the reason the list must carry its rows"
    );
    assert_eq!(
        unresolved.status,
        StatusCode::NOT_FOUND,
        "a code no live language carries must still be the service's 404 on the third read of a \
         source whose budget was one. Property 3 pins that answer; this pins that the layer in \
         front of it did not replace it: {}",
        unresolved.text()
    );
    assert_eq!(
        malformed.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a segment carrying `:` must still be the handler's 422, and this is the read a \
         fail-closed limiter would hide most cheaply: both answers are refusals of a request \
         nobody expected to succeed, and only the status says which layer refused it (a malformed \
         segment is charged either way, criterion 3): {}",
        malformed.text()
    );
    assert_eq!(
        category.status,
        StatusCode::OK,
        "the third limited route answers from the same spent bucket as the two above — one \
         bucket, three routes, and none of them refused: {}",
        category.text()
    );
    assert_eq!(
        category.text(),
        "[]",
        "an unknown category is 200 `[]` rather than 404 (reference-data-crud §16 decision 1), and \
         the empty array is what shows this read reached its service rather than being answered by \
         the layer in front of it"
    );
    assert_eq!(
        created_lookup.status,
        StatusCode::CREATED,
        "an administrator write answers its ordinary success status with the cache gone: the row \
         is committed before the forget is attempted, and the forget cannot report anything \
         (reference-data-crud §8, D37): {}",
        created_lookup.text()
    );
    assert_eq!(
        stored_lookup.map(|row| (row.code, row.name)),
        Some((THE_LOOKUP_CODE.to_owned(), THE_LOOKUP_NAME.to_owned())),
        "the created entry must be in the table. A 201 over an absent row is the one outcome in \
         this test worse than any refusal in it: the administrator was told their save landed"
    );
    assert_eq!(
        replaced.status,
        StatusCode::OK,
        "the transactional write answers 200 on the same handle: the unit of work commits, and \
         only then is the cache touched (reference-data-crud §8): {}",
        replaced.text()
    );
    assert_eq!(
        stored_translation.map(|row| row.value),
        Some(THE_REPLACED_TEXT.to_owned()),
        "the replaced text must be the one in the table. A replace that answered 200 and rolled \
         back because its forget failed would leave the seeded `Save` here, and the 200 would be a \
         lie about a transaction rather than about a single insert"
    );
    assert_eq!(
        retired.status,
        StatusCode::NO_CONTENT,
        "retiring a language answers 204 while **both** the keys it forgets are unreachable — the \
         trap row of reference-data-crud §7, and the write whose lost forget costs the most: {}",
        retired.text()
    );
    assert!(
        live_after_retirement.is_none(),
        "the retired language must be absent from the repository's default read (D16), or the 204 \
         above reported a retirement that did not happen"
    );
    assert_eq!(
        retired_row.map(|row| row.is_deleted),
        Some(true),
        "and absent by a committed soft delete rather than by never having been written: the row \
         is still there under `.include_deleted()`, with its flag set"
    );
    assert!(
        source_budget > 1,
        "this test sends one credential request, so the per-source budget must admit more than \
         one attempt or the 429 below could be a threshold refusal rather than the fail-closed \
         one this test is about (budget: {source_budget})"
    );
    assert_eq!(
        credential.status,
        StatusCode::TOO_MANY_REQUESTS,
        "the same unreachable Redis must refuse a credential request, because a rate-limit \
         counter has no source of truth to fall back to (D22): {}",
        credential.text()
    );
    assert_eq!(
        credential.json()["error"]["code"],
        json!("RATE_LIMITED"),
        "the fail-closed refusal travels on the project's one error envelope, indistinguishable \
         from a threshold refusal (security §11): {}",
        credential.text()
    );
    assert_eq!(
        readiness.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "readiness is a per-instance verdict, and an instance that can authenticate nobody is not \
         ready (i18n §7): {}",
        readiness.text()
    );
    assert_eq!(
        readiness.text(),
        THE_DEGRADED_READINESS_BODY,
        "readiness must name Redis unreachable while Postgres answers — the second half is what \
         shows the source of truth the two 200s came from was reachable"
    );

    app.teardown().await;
}

// === Property 9: each success body, spelled out where a reviewer will read it ====================
//
// **Why a snapshot on top of the assertions above.** Not because the assertions are weak: property
// 1 compares the whole language list against `json!([…])` and `Value` equality is strict, so a
// `languageId` joining `LanguageSummary` fails it today. Two things it cannot do, and this section
// does both.
//
// It cannot see the **bytes**. `Value` equality is blind to key order, to whitespace and to whether
// a non-ASCII name travelled as UTF-8 or as `\u` escapes — and §5 caches the bytes, §9 makes their
// order a property, and property 6 rests on two responses being byte-identical. A body that changed
// only in those respects would keep every parsed assertion in this file green.
//
// And it is not an **artifact**. An expectation inside a test that asserts something else is a line
// somebody editing the DTO updates on their way past, as part of making the suite pass; the diff
// reads as a test fixture edit. A snapshot's only content is the contract, so the same change
// arrives in review as what it is — which is the whole of what this box buys, and why it is a
// separate box rather than a stronger `assert_eq!`.
//
// **And here the wire shape is not only the wire shape.** Technical-spec §5 caches the *serialized
// response body* — `i18n:v1:langs` and `i18n:v1:res:{code}` each hold exactly the bytes below — so
// changing the shape silently reinterprets every entry already in Redis under a `v1` key. The
// service's key builders carry a comment saying to bump `v1` when the shape changes; nothing in the
// process can enforce it (a `LanguageSummary` that gained a field still parses into nothing worse
// than a wrong body). These two snapshots are the trigger for reading that comment: a shape change
// cannot be committed without a diff here, and the diff is where the `v1` question gets asked.
//
// **The raw bytes, not a `serde_json::Value`.** Both forms are already conventions in this
// repository — `tests/rate_limit.rs` and `tests/password_reset_disclosure.rs` snapshot a body
// string with `insta::assert_snapshot!`, `tests/auth.rs` and `tests/health.rs` snapshot a parsed
// `Value` with `insta::assert_json_snapshot!` — so this is a choice between two existing ones and
// not a third. The string form is the only correct one *here*: `serde_json::Map` is key-ordered
// (no `preserve_order` feature), so a round trip through `Value` sorts object keys alphabetically
// and re-indents. `tests/health.rs`'s readiness snapshot shows it happening — the wire body is
// `{"status":…,"checks":…}` and the accepted snapshot reads `checks` first — which is harmless
// there and would be fatal here: declaration order and `BTreeMap` order *are* the properties (§9),
// and a `Value` snapshot would keep passing while the bytes clients cache and diff changed
// underneath it.
//
// **Inline, because that is this repository's only snapshot form.** There is no `snapshots/`
// directory and no committed `.snap` file anywhere in the tree; every snapshot is an
// `@r###"…"###` literal beside its assertion. Both literals below were **written by hand and read
// as the body they claim**, not produced by `cargo insta accept` — testing.md's [HARD] rule on
// accepting a diff blind is easiest to keep by never having an unread one, and `cargo-insta` is not
// installed in this repository anyway. A failure here therefore prints insta's diff and stops;
// nothing rewrites the literal for you.
//
// **Nothing volatile reaches either body, so there is nothing to redact.** Neither response carries
// an id, a timestamp, a token or a generated code: `LanguageSummary` is four columns with no
// `language_id` and no audit pair (§9, `src/core/dtos/localization.rs`), and the catalogue is
// identifier→text. The per-test schema name varies per run and appears in no body. So the fixtures
// below can be fixed literals — which is what D26's private schema buys, since a shared schema
// would force `unique_code()`-style codes and put a varying value straight into the snapshot.
//
// **And both bodies are freshly folded, not replayed.** This binary's Redis is a dead port (module
// docs), so each snapshot records what the endpoint builds from Postgres — the bytes that *would*
// be cached, taken before any cache exists to distort them.
//
// One caveat, because [`Response`]'s own doc raises it: both snapshots read the body through
// [`Response::text`], whose `from_utf8_lossy` can turn two different byte strings into one
// `String`. That is why property 6 compares `Bytes` and not text, and it cannot bite here — insta
// needs something printable, and a `serde_json`-serialized body is valid UTF-8 by construction, so
// the lossy path has nothing to replace. The snapshot is a statement about the bytes to within that
// one guarantee, and property 6 is the statement that does not need it.

/// `GET /api/languages`' success body, byte for byte, over a list worth looking at: the default
/// locale, a right-to-left one, and a region-subtagged one.
///
/// Three rows and not one, because one row shows neither the separator between elements nor the
/// order the endpoint imposes. The rows are **seeded `en`, `pt-br`, `ar` and come back `ar`, `en`,
/// `pt-br`**: that is `order_asc(language::Column::Code)` (§4) and not insertion order, and the
/// three codes begin with distinct letters so the ordering is the same under any database
/// collation — a snapshot that depended on `datcollate` would be a snapshot of this machine.
///
/// Each field in the literal is doing a job. `isRtl` and `isDefault` are the camelCase spellings
/// CLAUDE rule 12 requires and appear in **declaration order**, after `code` and `name`; both
/// booleans appear in both values, so a stringified `"false"` could not hide; `pt-br` shows a
/// hyphenated tag surviving to the wire unaltered; and `Português (Brasil)` shows a non-ASCII name
/// reaching the client as UTF-8 rather than as a `\u` escape, which is a claim about bytes and
/// therefore about what §5 stores.
///
/// The right-to-left row carries the exonym `Arabic` rather than the endonym
/// `src/core/dtos/localization.rs` documents as the intent, and that is the one concession in this test:
/// a right-to-left run inside a single-line snapshot literal renders ambiguously in a terminal
/// diff, and a snapshot nobody can read is not the artifact this box is for. The endonym's own
/// bytes are pinned where they cost nothing —
/// `a_right_to_left_locale_serializes_its_endonym_as_utf8_and_its_flags_as_booleans`, in that
/// module's unit tests. What this row is here for is `"isRtl":true`.
#[tokio::test]
async fn the_language_list_success_body_is_the_pinned_wire_shape() {
    let app = TestApp::new().await;
    app.seed_language("en", "English", true).await;
    app.seed_language("pt-br", "Português (Brasil)", false)
        .await;
    app.seed_language_row("ar", "Arabic", true, false).await;

    let list = app.get("/api/languages", None).await;

    assert_eq!(
        list.status,
        StatusCode::OK,
        "the snapshot below must be of a success body: {}",
        list.text()
    );
    insta::assert_snapshot!(list.text(), @r###"[{"code":"ar","name":"Arabic","isRtl":true,"isDefault":false},{"code":"en","name":"English","isRtl":false,"isDefault":true},{"code":"pt-br","name":"Português (Brasil)","isRtl":false,"isDefault":false}]"###);

    app.teardown().await;
}

/// `GET /api/resources/{code}`' success body, byte for byte, over a catalogue of three strings.
///
/// Three and not one, because the thing worth pinning is what happens *between* entries: the
/// identifiers are seeded save, cancel, delete and come back **cancel, delete, save**, which is
/// `BTreeMap` order (§9) and no insertion order or row order. Property 6 above asserts that same
/// ordering by comparing two responses and a `format!`; this records it, so an accidental
/// `HashMap` — whose per-process ordering would break §5's cache comparability and property 6 both
/// — is visible in a diff as well as in a failure.
///
/// The map is the **whole body**: no envelope, no `{"values":…}` wrapper (§9, decision 7), which is
/// the sort of thing that gets added by someone who never saw it written down. And the keys are
/// `SCREAMING_SNAKE_CASE` on the wire — CLAUDE rule 12 renames *fields*, and these are data, so a
/// serializer that camelCased them would break every client lookup. Neither statement has anywhere
/// to hide in a literal this size.
///
/// The seeds are this file's key constants and the snapshot spells them out, because an inline
/// snapshot is a literal and cannot interpolate. That coupling is deliberate rather than tolerated:
/// the snapshot records the body *these fixtures* produce, so retuning a fixture shows up here too,
/// and the fix is to read the diff and update the literal — which is the same act this test exists
/// to force for a real shape change.
#[tokio::test]
async fn the_catalogue_success_body_is_the_pinned_wire_shape() {
    let app = TestApp::new().await;
    let english = app.seed_language("en", "English", true).await;
    app.seed_strings(
        english.language_id,
        &[
            (SAVE_KEY, "Save"),
            (CANCEL_KEY, "Cancel"),
            (DELETE_KEY, "Delete"),
        ],
    )
    .await;

    let catalogue = app.get("/api/resources/en", None).await;

    assert_eq!(
        catalogue.status,
        StatusCode::OK,
        "the snapshot below must be of a success body: {}",
        catalogue.text()
    );
    insta::assert_snapshot!(catalogue.text(), @r###"{"GENERAL_CANCEL":"Cancel","GENERAL_DELETE":"Delete","GENERAL_SAVE":"Save"}"###);

    app.teardown().await;
}
