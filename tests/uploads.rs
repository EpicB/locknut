//! **Router tier** for `POST /api/uploads`, against the real router `startup::build` assembles
//! (file-upload spec.md criteria 1–3, 5–15, 18–22, 26, 27; technical-spec §19; tasks.md box 16).
//! **Bare `§` references in this file are to
//! `.agent-os/specs/2026-07-28-file-upload-endpoint/technical-spec.md`.**
//!
//! The handler unit tests in `src/web/controllers/uploads.rs` pin what the handler does with a multipart
//! body it has been *handed*, over a `MockIUploadService` that stores nothing. Only this file can
//! say what a client gets: the route as mounted, behind the guard it is mounted behind, over a
//! service writing to a real directory and inserting into a real table. Three things follow from
//! that and are asserted nowhere else.
//!
//! 1. **The filesystem is inspected directly.** Criteria 6 and 21 are claims about a directory,
//!    not about a response — "exactly one new file", "byte-identical", "a name carrying no
//!    character of the sender's". Every rejection below re-reads the directory too, because
//!    "refused" and "refused without writing anything" are different statements and only the
//!    second is worth having.
//! 2. **The rows are counted.** A 413 or a 415 that left a record behind would look identical
//!    from the wire.
//! 3. **The two limits are the *mounted* ones.** `bounded(…, upload.max_bytes)` and the matching
//!    `DefaultBodyLimit` are applied in `startup::build`; a size that passes one and not the other is
//!    only observable through the assembled tree.
//!
//! ## Postgres: a private schema per test (D26)
//!
//! Same harness as `tests/auth.rs`, `tests/reference_data.rs` and `tests/upload_service.rs`, for
//! D26's reason: `AppState.db` is a [`RepositoryFactory`] over a *pooled* connection, so a test
//! transaction is invisible to the router and every write would land outside the rollback. Each
//! test gets its own schema, migrated and dropped, with a sweep for the ones a panicking test
//! leaves behind.
//!
//! ## Redis: not needed, and pointed at a dead port to prove it
//!
//! No route in this slice touches the cache and the upload route is not rate-limited (§3) —
//! unlike the three public catalogue reads, which are charged against `rl:pub:{ip}` at their
//! mounting (public-read technical-spec §3, D72) and which this binary never drives — so the state
//! holds a handle to a port with nothing listening. A suite that needed Redis running to assert a
//! `201` would be asserting something other than what it claims. The upload route's omission from
//! that limit is a decision rather than an oversight: it is behind a guard, so its caller is
//! known, and a per-source budget would punish an office for one member's uploads while doing
//! nothing about one account uploading from many addresses. What this route wants is an account
//! quota — a different control, and a different slice (public-read technical-spec §4).
//!
//! ## The upload root: `temp_dir()` plus the process id, and **no `tempfile`**
//!
//! §19 rules `tempfile` out as a side effect of a test box, and `src/utilities/file_system/storage.rs`'s own
//! `#[cfg(test)]` module already writes the house pattern down. Each test's root is
//! `<temp>/rust-backend-uploads-<pid>-<n>/nested/uploads` — two levels below the base on purpose,
//! so criterion 18's traversal target (`../../etc/passwd` from the root) lands inside this test's
//! own base and can be asserted absent without making a claim about the machine's real `/etc`.
//!
//! ## One `LogCapture` for the whole binary, installed before the first request
//!
//! Criterion 26 — no log line carries the sender's filename — needs a subscriber, and `tracing`
//! caches per-callsite interest against the *global* dispatcher: a callsite first reached with no
//! subscriber installed caches "never enabled" and a subscriber added afterwards never sees it
//! (`tests/access_log.rs` gets a whole binary to itself over exactly this). So the install is not
//! in the log test — it is in [`TestApp::new`], behind a [`OnceLock`], which makes it happen
//! before the first request in this binary whatever order the harness runs the tests in.
//!
//! The consequence is that the buffer holds *every* test's output, which makes the absence
//! assertion stronger rather than weaker: the filename it looks for is a sentinel no other test
//! uses, so "it appears in no line" is a statement about the whole binary. At `DEBUG`, which is
//! the level a 4xx is logged at (`AppError::into_response`) — an `INFO` capture would miss every
//! rejection path and pass for the wrong reason.
//!
//! ## What this file does *not* assert, and where it is asserted instead
//!
//! **The field list of a 422.** §14.4 distinguishes `["file"]` from `["filename"]`, and neither
//! reaches the wire: `AppError`'s envelope is `{code, message}` and the fields go to
//! `log_detail`, because security §2 \[HARD\] keeps client-shaped text out of a body. The
//! distinction is pinned where it is visible — `src/web/controllers/uploads.rs`'s handler tests, which
//! match on the `AppError` itself. Here every row of the table is asserted on its **status and
//! code**, which is what a client can actually see.
//!
//! **Criterion 21's second half** — that the *database* refuses a stored name off the pattern —
//! belongs to `tests/uploads_schema.rs` (box 4), asserted against the schema rather than through
//! the application.
//!
//! **Criterion 24** — a failed write leaves no record — is `tests/upload_service.rs`'s (box 14):
//! a 500 with a dangling row and a 500 without one are the same response.
//!
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory
//! [`OnceLock`]: std::sync::OnceLock

mod common;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use chrono::Duration;
use http_body_util::BodyExt;
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement,
};
use sea_orm_migration::MigratorTrait;
use serde_json::Value;
use tower::ServiceExt;
use tracing::Level;

use rust_backend::core::entities::{upload, user};
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::config::RedisSettings;
use rust_backend::core::upload_filename::UploadFilename;
use rust_backend::infrastructure::persistence::Q;
use rust_backend::migrations::Migrator;
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::web::extensions::jwt;
use rust_backend::web::startup::{self, AppState};

// === Fixture values ============================================================

/// The name every per-test schema starts with, and the sweep's `LIKE` pattern.
const SCHEMA_PREFIX: &str = "test_uploads_router_";

/// How old a leftover schema must be before the sweep drops it. Longer than a whole `cargo test`
/// run, so a concurrently running suite's live schema is never taken out from under it; short
/// enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The lifetime of every token this suite mints, except the deliberately expired one. Long enough
/// that no test can outrun it; the expiry machinery itself belongs to `tests/auth.rs`.
const TOKEN_TTL_MINUTES: i64 = 15;

/// The one account this suite seeds: **ordinary, not an administrator**. §3 admits any
/// authenticated account, so the ordinary role is the interesting one — criterion 3 is that this
/// account is refused neither 401 nor 403.
const ACCOUNT_EMAIL: &str = "uploader@example.com";

/// A syntactically-plausible Argon2id PHC string. This suite never verifies a password; the value
/// only has to round-trip as an opaque `TEXT` column (`tests/reference_data.rs`).
const A_PASSWORD_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4";

/// A cache target nothing listens on, so a cache call would fail immediately rather than after a
/// connect timeout. Nothing in this slice makes one (module docs).
const DEAD_CACHE_URL: &str = "redis://127.0.0.1:1/";

/// The multipart boundary every request below is built with.
const BOUNDARY: &str = "----uploadsuiteboundary";

/// A PNG: the eight-byte signature §7.1 requires at offset 0, then a plausible IHDR chunk header
/// so the file is not merely its own magic. **Sixteen bytes**, which is the `byteSize` the pinned
/// success snapshot carries.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR";

/// The filename the happy paths send. Ordinary, and — deliberately — every character of its stem
/// is outside `[0-9a-f]`, which is what lets criterion 21's "no character taken from the sender's
/// filename" be asserted as a set difference rather than asserted vaguely.
const A_FILENAME: &str = "photo_ZZZ_moonlight.png";

/// Distinguishes concurrently-running tests within one process, in both the schema name and the
/// upload root.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// The binary's one log buffer and the global subscriber writing into it (module docs).
static LOGS: OnceLock<common::LogCapture> = OnceLock::new();

// === Harness ===================================================================

/// Seconds since the epoch, or 0 if the clock is before it.
fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A schema name unique per run and per test in it. Digits, an underscore and the prefix only —
/// nothing here can carry a quote, which is what makes the interpolation below safe.
fn unique_schema() -> String {
    format!(
        "{SCHEMA_PREFIX}{}_{}_{}",
        epoch_secs(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// This binary's log buffer, installing the global subscriber on first call.
///
/// `DEBUG`, because `AppError::into_response` logs a 4xx at that level and criterion 26 is about
/// **every** outcome, not the successful one. Called from [`TestApp::new`] rather than from the
/// test that reads it, so no request in this binary can precede the subscriber and cache a
/// callsite as "never enabled" (module docs).
fn captured_logs() -> common::LogCapture {
    LOGS.get_or_init(|| {
        let capture = common::LogCapture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_max_level(Level::DEBUG)
            .with_ansi(false)
            .finish();

        tracing::subscriber::set_global_default(subscriber)
            .expect("this binary installs exactly one global subscriber");

        capture
    })
    .clone()
}

/// The peer address every request in this binary arrives from, from the IPv6 documentation prefix
/// (RFC 3849).
///
/// The upload route reads no source address — it is not rate-limited (§3) — but the server path
/// installs one for *every* request via `into_make_service_with_connect_info` (`main.rs`), which
/// `oneshot` does not run. A router-tier request without it is not the request the server sees.
fn test_source() -> SocketAddr {
    SocketAddr::new(
        "2001:db8::1"
            .parse()
            .expect("a valid documentation address"),
        54_321,
    )
}

/// Drops any same-prefix schema older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// The self-heal for a panicking test, which never reaches its own [`TestApp::teardown`]. Every
/// failure is swallowed: two concurrent tests may pick the same victim, and losing that race is
/// not a test failure. The `\_` escapes are real — `_` is a single-character wildcard in `LIKE`.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_uploads\_router\_%'",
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

/// One response, kept as the **raw bytes** a client would receive.
struct Response {
    status: StatusCode,
    body: Bytes,
}

impl Response {
    /// The body as text, for an exact-literal assertion or a failure message.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The body as JSON, or a panic naming the body — an unexpected shape should read as itself
    /// rather than as a parse failure.
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|error| panic!("body is not JSON ({error}): {}", self.text()))
    }

    /// The stable wire code out of the error envelope, or a panic naming the body.
    fn error_code(&self) -> String {
        self.json()
            .get("error")
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("not an error envelope: {}", self.text()))
            .to_owned()
    }
}

/// One test's world: a private migrated schema, its own upload directory, the real router over
/// both, and one ordinary account holding a valid token.
struct TestApp {
    state: AppState,
    router: Router,
    conn: DatabaseConnection,
    schema: String,
    /// The directory `settings.upload.directory` points at — two levels below [`base`](Self::base).
    root: PathBuf,
    /// The temporary directory that holds the root, so a traversal target *outside* the root but
    /// inside this test can be asserted absent (criterion 18).
    base: PathBuf,
    account: i64,
    token: String,
}

impl TestApp {
    /// The usual arrangement: an existing, writable upload root.
    async fn new() -> Self {
        Self::build(true, true).await
    }

    /// The same, with the upload root **absent** — the §14.4 row where the filesystem refuses the
    /// write, which is a 500 rather than any of the 4xx rows.
    ///
    /// An absent directory rather than a read-only one, for `tests/upload_service.rs`'s reason: a
    /// permission bit passes for `root`, which is who a CI container often runs as, and a test
    /// that exercises nothing under one uid is worse than no test.
    async fn with_an_unwritable_root() -> Self {
        Self::build(false, true).await
    }

    /// The usual arrangement with `upload.enabled` false, as `config/production.toml` ships it
    /// (D104). The root exists and is writable, so only the switch can refuse an upload here.
    async fn with_uploads_switched_off() -> Self {
        Self::build(true, false).await
    }

    async fn build(create_root: bool, uploads_enabled: bool) -> Self {
        // Before the first request in this binary, whatever order the harness picked (module docs).
        let _ = captured_logs();

        let base = std::env::temp_dir().join(format!(
            "rust-backend-uploads-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let root = base.join("nested").join("uploads");
        let _ = std::fs::remove_dir_all(&base);
        if create_root {
            std::fs::create_dir_all(&root).expect("create this test's upload root");
        } else {
            std::fs::create_dir_all(&base).expect("create this test's temporary base");
        }

        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            .max_connections(4)
            .min_connections(1)
            // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the committed
            // tomls), so the tested path is the shipped one — and so the global `DEBUG` subscriber
            // this binary installs does not start logging bind parameters, one of which is the
            // sender's filename (§15).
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
        settings.upload.enabled = uploads_enabled;
        settings.upload.directory = root.to_string_lossy().into_owned();

        let cache = RedisHandle::connect(&RedisSettings {
            url: DEAD_CACHE_URL.to_owned(),
            connect_timeout_secs: 1,
        })
        .await
        .expect("the tolerant connect returns Ok with nothing listening");

        let state = common::app_state(settings, conn.clone(), cache).await;
        let router = startup::build(state.clone()).expect("the router builds");

        let mut app = Self {
            state,
            router,
            conn,
            schema,
            root,
            base,
            account: 0,
            token: String::new(),
        };

        app.account = app.seed_account().await;
        app.token = app.token_for(app.account, Duration::minutes(TOKEN_TTL_MINUTES));

        app
    }

    /// Drops this test's schema and its temporary directory. Best effort: a panicking test never
    /// gets here, which is what [`drop_stale_schemas`] exists for.
    async fn teardown(self) {
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .await;
        let _ = std::fs::remove_dir_all(&self.base);
    }

    /// Writes one live ordinary account, through the repository the guard itself reads with — so
    /// the audit columns are stamped by `add` and never here (CLAUDE rule 6).
    async fn seed_account(&self) -> i64 {
        self.state
            .db
            .repository::<user::Entity>(&common::anonymous_session())
            .add(user::ActiveModel {
                email: Set(ACCOUNT_EMAIL.to_owned()),
                password_hash: Set(A_PASSWORD_HASH.to_owned()),
                full_name: Set("Seeded Account".to_owned()),
                user_type: Set(UserRole::User),
                ..Default::default()
            })
            .await
            .expect("the account inserts")
            .user_id
    }

    /// An access token signed with this app's real key. A negative `ttl` signs an already-expired
    /// one, which is how the expiry path is reached without waiting (`tests/auth.rs`).
    fn token_for(&self, user_id: i64, ttl: Duration) -> String {
        let auth = &self.state.settings.auth;
        jwt::sign(
            user_id,
            UserRole::User,
            0,
            auth.jwt_secret.as_bytes(),
            &auth.jwt_issuer,
            &auth.jwt_audience,
            ttl,
        )
        .expect("signing a test token succeeds")
    }

    /// Every `uploads` row in this schema, retired ones included.
    ///
    /// `.include_deleted()` deliberately (D16, CLAUDE rule 5): "no record was written" must not be
    /// satisfied by a row that was written and then retired. Nothing in this slice retires an
    /// upload, so the two counts must agree — and this is the one that would notice if they did
    /// not.
    async fn rows(&self) -> Vec<upload::Model> {
        self.state
            .db
            .repository::<upload::Entity>(&common::anonymous_session())
            .get_list(Q::<upload::Entity>::new().include_deleted())
            .await
            .expect("the uploads read succeeds")
    }

    /// Every entry directly inside the upload root, sorted — the filesystem's own answer, asked of
    /// the real directory rather than of anything the response reported.
    fn files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.root)
            .expect("the upload root is readable")
            .map(|entry| {
                entry
                    .expect("each directory entry is readable")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();

        names.sort();
        names
    }

    /// Asserts nothing was stored: no file in the root, and no row in the table.
    ///
    /// `#[track_caller]` is not available on an `async fn`, so failures name the two facts
    /// explicitly instead — every rejection path below ends here, and "which one" has to be
    /// readable from the message alone.
    async fn assert_nothing_was_stored(&self, context: &str) {
        assert_eq!(
            self.files(),
            Vec::<String>::new(),
            "{context}: a refused request left a file in the upload directory"
        );
        assert_eq!(
            self.rows().await.len(),
            0,
            "{context}: a refused request left a record behind"
        );
    }

    /// One well-formed multipart upload through the whole router.
    async fn upload(&self, bearer: Option<&str>, parts: Vec<Vec<u8>>) -> Response {
        let body = multipart_body(parts);

        self.send(
            bearer,
            Some(multipart_content_type()),
            None,
            Body::from(body),
        )
        .await
    }

    /// One `POST /api/uploads` through the whole router: what every test but the switch's sends.
    async fn send(
        &self,
        bearer: Option<&str>,
        content_type: Option<String>,
        declared_length: Option<usize>,
        body: Body,
    ) -> Response {
        self.request(
            "POST",
            "/api/uploads",
            bearer,
            content_type,
            declared_length,
            body,
        )
        .await
    }

    /// One request through the whole router, with [`ConnectInfo`] installed by hand.
    ///
    /// The one place a request is built, so no two call sites can drift in what they install on
    /// it. `declared_length` sets `Content-Length` **explicitly**: `Request::builder().body(…)`
    /// sets none, and `RequestBodyLimitLayer` reads that header and nothing else
    /// (`tower-http-0.7.0/src/limit/service.rs`), so the two halves of §14.4's size row —
    /// declared, and actual — are reached by setting it or leaving it off.
    async fn request(
        &self,
        method: &str,
        uri: &str,
        bearer: Option<&str>,
        content_type: Option<String>,
        declared_length: Option<usize>,
        body: Body,
    ) -> Response {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(bearer) = bearer {
            builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
        }
        if let Some(content_type) = content_type {
            builder = builder.header(header::CONTENT_TYPE, content_type);
        }
        if let Some(length) = declared_length {
            builder = builder.header(header::CONTENT_LENGTH, length);
        }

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
}

// === Multipart, written out by hand ============================================

/// The request's `Content-Type`, boundary included.
fn multipart_content_type() -> String {
    format!("multipart/form-data; boundary={BOUNDARY}")
}

/// One `multipart/form-data` part.
///
/// Assembled by hand rather than with a builder crate, following `src/web/controllers/uploads.rs`'s own
/// tests: the format is four lines, and a test that writes them out is a test that can also write
/// them *wrong* on purpose — which half of the rows in §14.4 need.
fn part(name: &str, filename: Option<&str>, declared_type: Option<&str>, body: &[u8]) -> Vec<u8> {
    let mut header = match filename {
        Some(filename) => {
            format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"")
        }
        None => format!("Content-Disposition: form-data; name=\"{name}\""),
    };
    if let Some(declared) = declared_type {
        header.push_str(&format!("\r\nContent-Type: {declared}"));
    }

    let mut bytes = format!("--{BOUNDARY}\r\n{header}\r\n\r\n").into_bytes();
    bytes.extend_from_slice(body);
    bytes.extend_from_slice(b"\r\n");
    bytes
}

/// The parts, plus the closing delimiter.
fn multipart_body(parts: Vec<Vec<u8>>) -> Vec<u8> {
    let mut body = parts.concat();
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

/// The ordinary happy-path part: one `file` field, a PNG, declared as one.
fn a_png_part(filename: &str) -> Vec<u8> {
    part("file", Some(filename), Some("image/png"), PNG)
}

/// `size` bytes that begin with the PNG signature — a file that sniffs as an image whatever its
/// length, so a size assertion is never confounded by a type rejection.
fn png_of(size: usize) -> Vec<u8> {
    assert!(
        size >= PNG.len(),
        "a PNG shorter than its own signature is a different test"
    );

    let mut bytes = PNG.to_vec();
    bytes.resize(size, 0);
    bytes
}

/// A whole multipart body of **exactly** `total` bytes carrying one PNG part.
///
/// The overhead is measured rather than computed, by building the same body with an empty payload
/// first: a size assertion that got the boundary arithmetic wrong by two bytes would otherwise
/// pass or fail for a reason that has nothing to do with the cap.
fn a_multipart_body_of(total: usize, filename: &str) -> Vec<u8> {
    let overhead = multipart_body(vec![part("file", Some(filename), Some("image/png"), b"")]).len();
    let payload = total
        .checked_sub(overhead)
        .expect("the requested body is larger than the multipart framing");

    let body = multipart_body(vec![part(
        "file",
        Some(filename),
        Some("image/png"),
        &png_of(payload),
    )]);

    assert_eq!(body.len(), total, "the fixture body is the size it claims");

    body
}

// === Reading the stored name ===================================================

/// Whether `name` is §8's shape: 32 lower-case hex characters, a dot, one allowlisted extension.
///
/// Hand-rolled rather than a regex, matching `src/services/general/upload.rs`'s own test helper and the
/// `ck_uploads_storage_name_format` constraint it mirrors. There is no `regex` dependency and this
/// is not the box that would add one.
fn is_a_storage_name(name: &str) -> bool {
    let Some((stem, extension)) = name.split_once('.') else {
        return false;
    };

    stem.len() == 32
        && stem
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && ["png", "jpg", "pdf"].contains(&extension)
}

/// Whether `text` holds 32 consecutive lower-case hex characters — the shape of a stored name's
/// stem, wherever it might have been embedded.
///
/// Criterion 8 asks that no response body carry the stored name, and the sharp version of that is
/// not "does it contain *this* name" but "does it contain anything of that shape": a body leaking
/// some *other* row's name would pass the first check and fail this one.
fn holds_a_storage_name_shaped_run(text: &str) -> bool {
    let mut run = 0;

    for byte in text.bytes() {
        if byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte) {
            run += 1;
            if run >= 32 {
                return true;
            }
        } else {
            run = 0;
        }
    }

    false
}

/// Replaces the two volatile fields of a success body — the assigned id and the stamped timestamp
/// — so the snapshot pins the wire *shape* rather than one run's values.
///
/// Both replacements assert they matched exactly once. A redaction that silently matched nothing
/// would turn a changed field name into a passing snapshot, which is the failure mode that makes
/// redacted snapshots worth distrusting.
fn redact_volatile(body: &str, id: i64) -> String {
    let needle = format!("\"id\":{id},");
    assert_eq!(
        body.matches(needle.as_str()).count(),
        1,
        "expected exactly one `{needle}` to redact in {body}"
    );
    let redacted = body.replace(&needle, "\"id\":<id>,");

    let (before, rest) = redacted
        .split_once("\"createdOn\":\"")
        .unwrap_or_else(|| panic!("no `createdOn` string to redact in {body}"));
    let (_stamp, after) = rest
        .split_once('"')
        .unwrap_or_else(|| panic!("`createdOn` is not a closed string in {body}"));

    format!("{before}\"createdOn\":\"<createdOn>\"{after}")
}

// === Authorization (criteria 1–3) ==============================================

#[tokio::test]
async fn no_credential_is_401_and_stores_nothing() {
    // Criterion 1. The body is a *valid* upload, so nothing but the missing credential can
    // account for the refusal — and the directory is re-read afterwards, because "refused" and
    // "refused without writing anything" are different claims.
    //
    // Its size matters too: **under** the cap. The limit layer sits outside the guard
    // (`startup::bounded`), so an anonymous request over the cap is a 413 rather than this 401 —
    // asserted a few tests down. Both are §14.4 rows and which one applies is decided by size, not
    // by identity.
    let app = TestApp::new().await;

    let response = app.upload(None, vec![a_png_part(A_FILENAME)]).await;

    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.text(),
        r#"{"error":{"code":"UNAUTHENTICATED","message":"unauthenticated"}}"#
    );
    app.assert_nothing_was_stored("an anonymous upload").await;

    app.teardown().await;
}

#[tokio::test]
async fn an_expired_or_malformed_credential_is_the_same_401_and_stores_nothing() {
    // Criterion 2, over the three ways a credential can be present and useless: expired, not a
    // JWT at all, and signed by somebody else. All three must be **indistinguishable from each
    // other and from an absent one** (security §4) — a body that varied would tell an attacker
    // which of the three they had.
    let app = TestApp::new().await;
    let expired = app.token_for(app.account, Duration::seconds(-60));
    let foreign = jwt::sign(
        app.account,
        UserRole::User,
        0,
        b"a-different-key-that-is-long-enough-for-hs256",
        &app.state.settings.auth.jwt_issuer,
        &app.state.settings.auth.jwt_audience,
        Duration::minutes(TOKEN_TTL_MINUTES),
    )
    .expect("signing with a foreign key succeeds");

    for (label, bearer) in [
        ("an expired token", expired.as_str()),
        ("a malformed token", "not.a.jwt"),
        ("a foreign signature", foreign.as_str()),
    ] {
        let response = app.upload(Some(bearer), vec![a_png_part(A_FILENAME)]).await;

        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{label}");
        assert_eq!(
            response.text(),
            r#"{"error":{"code":"UNAUTHENTICATED","message":"unauthenticated"}}"#,
            "{label} must be indistinguishable from an absent credential"
        );
        app.assert_nothing_was_stored(label).await;
    }

    app.teardown().await;
}

#[tokio::test]
async fn an_ordinary_account_is_refused_neither_401_nor_403() {
    // Criterion 3, and it is the one criterion that would *invert* if open question 1 had
    // resolved to administrators-only. Asserted as the two statuses it must not be, and then as
    // the status it is: a 201 alone would not say that a 403 was impossible, and a "not 403" alone
    // would pass for a 422.
    let app = TestApp::new().await;

    let response = app
        .upload(Some(&app.token), vec![a_png_part(A_FILENAME)])
        .await;

    assert_ne!(
        response.status,
        StatusCode::UNAUTHORIZED,
        "a valid ordinary credential must not be refused as unauthenticated: {}",
        response.text()
    );
    assert_ne!(
        response.status,
        StatusCode::FORBIDDEN,
        "§3 admits any authenticated account, so no role check may refuse this: {}",
        response.text()
    );
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.text());

    app.teardown().await;
}

// === The success body (criterion 5) ============================================

#[tokio::test]
async fn a_png_upload_is_201_and_its_body_is_the_pinned_wire_shape() {
    // Criterion 5, byte for byte and in camelCase. The two volatile fields are redacted and the
    // lines above the snapshot say what the redaction can no longer say: that the id addresses the
    // row that was written.
    //
    // What the literal pins sharpest is what is **not** in it — no `storageName`, no path, no
    // `createdBy`. §8's whole argument is that the stored name never crosses the wire, and a field
    // appended to `UploadResponse` arrives here as a diff.
    let app = TestApp::new().await;

    let response = app
        .upload(Some(&app.token), vec![a_png_part(A_FILENAME)])
        .await;

    assert_eq!(
        response.status,
        StatusCode::CREATED,
        "the snapshot below must be of a success body: {}",
        response.text()
    );
    let id = response.json()["id"]
        .as_i64()
        .unwrap_or_else(|| panic!("the created record carries its id: {}", response.text()));
    let rows = app.rows().await;
    assert_eq!(rows.len(), 1, "exactly one record must exist");
    assert_eq!(
        rows[0].upload_id, id,
        "the id in the body must address the row that was written — the redaction below can no \
         longer say so, so this line does"
    );

    insta::assert_snapshot!(
        redact_volatile(&response.text(), id),
        @r###"{"id":<id>,"filename":"photo_ZZZ_moonlight.png","contentType":"image/png","byteSize":16,"createdOn":"<createdOn>"}"###
    );

    app.teardown().await;
}

// === The filesystem, asserted directly (criteria 6, 21, 23) ====================

#[tokio::test]
async fn the_stored_file_is_the_sent_bytes_under_a_server_generated_name() {
    // Criteria 6 and 21 from the application's side, and criterion 23's audit half.
    //
    // The name assertion is the interesting one. `A_FILENAME`'s stem is spelled entirely outside
    // `[0-9a-f]` on purpose, so "no character taken from the sender's filename" can be asserted as
    // a real set difference: an implementation that slugged the sender's label into the stored name
    // — the obvious, wrong thing — fails here rather than looking plausible. The **extension** is
    // excluded from that comparison deliberately: it is server-chosen from `UploadKind`'s closed
    // allowlist and coincides with the sender's only because they named a PNG `.png`.
    let app = TestApp::new().await;

    let response = app
        .upload(Some(&app.token), vec![a_png_part(A_FILENAME)])
        .await;

    assert_eq!(response.status, StatusCode::CREATED, "{}", response.text());
    let files = app.files();
    assert_eq!(files.len(), 1, "exactly one new file: {files:?}");
    let stored = &files[0];

    assert!(
        is_a_storage_name(stored),
        "{stored:?} is not §8's 32-hex-plus-extension shape, which the database's \
         ck_uploads_storage_name_format would also refuse"
    );
    let (stem, _extension) = stored
        .split_once('.')
        .unwrap_or_else(|| panic!("{stored:?} has no extension"));
    let sender_stem = A_FILENAME
        .split_once('.')
        .map_or(A_FILENAME, |(stem, _)| stem);
    for character in sender_stem.chars() {
        assert!(
            !stem.contains(character),
            "the stored name {stored:?} carries {character:?} from the sender's filename \
             {A_FILENAME:?} — the name must be server-generated randomness and nothing else (§8)"
        );
    }

    let on_disk = std::fs::read(app.root.join(stored)).expect("the stored file is readable");
    assert_eq!(
        on_disk, PNG,
        "the bytes on disk are not the bytes that were sent"
    );
    assert_eq!(
        response.json()["byteSize"].as_i64(),
        Some(i64::try_from(on_disk.len()).expect("the fixture length fits an i64")),
        "the reported byteSize is not the file's length: {}",
        response.text()
    );

    let rows = app.rows().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].storage_name, *stored);
    assert_eq!(rows[0].original_filename, A_FILENAME);
    assert_eq!(rows[0].content_type, "image/png");
    assert_eq!(
        rows[0].created_by,
        app.account.to_string(),
        "`created_by` is the owner (§10.2), stamped by `Repository::add` from the acting session \
         and never hand-set (CLAUDE rule 6)"
    );

    app.teardown().await;
}

#[tokio::test]
async fn two_identical_uploads_of_the_same_name_produce_two_files_and_two_ids() {
    // Criterion 7. Byte-identical content, byte-identical label, twice — and nothing may notice.
    // Deduplicating would be a defensible product decision and it is not this one: two uploads are
    // two records, because the second uploader's row is theirs and retiring one must not take the
    // other's bytes with it.
    let app = TestApp::new().await;

    let first = app
        .upload(Some(&app.token), vec![a_png_part(A_FILENAME)])
        .await;
    let second = app
        .upload(Some(&app.token), vec![a_png_part(A_FILENAME)])
        .await;

    assert_eq!(first.status, StatusCode::CREATED, "{}", first.text());
    assert_eq!(second.status, StatusCode::CREATED, "{}", second.text());
    assert_ne!(
        first.json()["id"],
        second.json()["id"],
        "two uploads must be two records"
    );

    let files = app.files();
    assert_eq!(files.len(), 2, "two uploads must be two files: {files:?}");
    assert_ne!(files[0], files[1], "two files must have two names");
    for name in &files {
        assert_eq!(
            std::fs::read(app.root.join(name)).expect("each stored file is readable"),
            PNG,
            "both files must hold the bytes that were sent"
        );
    }

    app.teardown().await;
}

#[tokio::test]
async fn an_unusual_but_valid_filename_is_accepted_and_echoed_exactly() {
    // Criterion 22: non-ASCII letters, spaces and several dots are ordinary filenames, and §9
    // rejects a character class rather than an alphabet. "Echoed exactly" is the sharp half —
    // nothing on this path may trim, fold, normalise or re-encode the label, so it is compared
    // against the sent string rather than against a normalised copy of it.
    let app = TestApp::new().await;

    for label in ["relatório.final.v2.pdf", "ünïcödé 名前.jpg", "a b .. c.png"] {
        let response = app
            .upload(
                Some(&app.token),
                vec![part("file", Some(label), Some("image/png"), PNG)],
            )
            .await;

        assert_eq!(
            response.status,
            StatusCode::CREATED,
            "{label:?} is a valid filename under §9: {}",
            response.text()
        );
        assert_eq!(
            response.json()["filename"].as_str(),
            Some(label),
            "the label came back changed"
        );
    }

    app.teardown().await;
}

// === Content type — the bytes decide (criteria 9–13) ===========================

#[tokio::test]
async fn png_bytes_declared_as_octet_stream_are_accepted_and_reported_as_png() {
    // Criterion 9. The declared type is not consulted anywhere on this path (§7) — there is
    // deliberately not even a variable holding one in the handler — so the most misleading
    // declaration available must change nothing, and the *response* must report what the server
    // decided.
    let app = TestApp::new().await;

    let response = app
        .upload(
            Some(&app.token),
            vec![part(
                "file",
                Some(A_FILENAME),
                Some("application/octet-stream"),
                PNG,
            )],
        )
        .await;

    assert_eq!(response.status, StatusCode::CREATED, "{}", response.text());
    assert_eq!(
        response.json()["contentType"].as_str(),
        Some("image/png"),
        "the server's decision must win over the declaration: {}",
        response.text()
    );

    app.teardown().await;
}

#[tokio::test]
async fn executable_bytes_declared_as_png_are_415_and_store_nothing() {
    // Criterion 10, the same asymmetry from the dangerous side: a Windows executable wearing an
    // `image/png` label. This is the case the whole of §7 exists for, and the assertion that
    // matters as much as the status is that **no file was written** — a 415 answered after the
    // bytes had landed on disk would be a 415 in name only.
    let app = TestApp::new().await;

    let response = app
        .upload(
            Some(&app.token),
            vec![part(
                "file",
                Some("holiday.png"),
                Some("image/png"),
                b"MZ\x90\x00\x03\x00\x00\x00 this is a PE binary",
            )],
        )
        .await;

    assert_eq!(response.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(
        response.text(),
        r#"{"error":{"code":"UNSUPPORTED_MEDIA_TYPE","message":"unsupported media type"}}"#
    );
    app.assert_nothing_was_stored("a PE file declared as a PNG")
        .await;

    app.teardown().await;
}

#[tokio::test]
async fn bytes_matching_no_allowlist_entry_are_415_and_store_nothing() {
    // Criteria 11, 12 and 13 in one table, because they are one behaviour with three shapes: the
    // allowlist is closed, so anything that is not on it is refused — a real type that simply is
    // not allowed, nothing at all, and less than any signature could match.
    //
    // The zero-byte row carries its own extra assertion by construction: `assert_nothing_was_stored`
    // fails on *any* entry in the directory, so a zero-byte file left behind is caught rather than
    // mistaken for an empty directory.
    let app = TestApp::new().await;

    for (label, bytes) in [
        (
            "a GIF, a real type that is not allowlisted",
            b"GIF89a\x01\x00".as_slice(),
        ),
        (
            "a ZIP / docx / jar",
            b"PK\x03\x04\x14\x00\x00\x00".as_slice(),
        ),
        ("an ELF executable", b"\x7FELF\x02\x01\x01\x00".as_slice()),
        ("nothing at all", b"".as_slice()),
        // Two bytes: shorter than the shortest allowlist signature (JPEG's three), so a sniff
        // that indexed rather than compared would read past the end of what was sent.
        ("a truncated JPEG signature", b"\xFF\xD8".as_slice()),
        // The right bytes in the wrong place — §7.1 anchors every signature at offset 0.
        (
            "a PNG signature one byte in",
            b"\x00\x89PNG\r\n\x1a\n".as_slice(),
        ),
    ] {
        let response = app
            .upload(
                Some(&app.token),
                vec![part("file", Some("thing.png"), Some("image/png"), bytes)],
            )
            .await;

        assert_eq!(
            response.status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{label} must be refused: {}",
            response.text()
        );
        assert_eq!(response.error_code(), "UNSUPPORTED_MEDIA_TYPE", "{label}");
        app.assert_nothing_was_stored(label).await;
    }

    app.teardown().await;
}

// === Size (criteria 14, 15) ====================================================

#[tokio::test]
async fn one_byte_over_the_upload_cap_is_413_and_stores_nothing() {
    // Criterion 14, with its own control adjacent: the same request one byte smaller is a 201.
    // Without that line, a cap of zero — or a router that refused every upload for some unrelated
    // reason — would pass this test.
    //
    // Both sizes come from `settings.upload.max_bytes`, never a literal (§16): a literal passes
    // just as happily when the configured value was never applied at all, which is exactly the
    // failure the assertion exists to catch.
    let app = TestApp::new().await;
    let cap = app.state.settings.upload.max_bytes;
    let over = a_multipart_body_of(cap + 1, "big.png");

    let refused = app
        .send(
            Some(&app.token),
            Some(multipart_content_type()),
            Some(over.len()),
            Body::from(over),
        )
        .await;

    assert_eq!(refused.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        refused.text(),
        r#"{"error":{"code":"PAYLOAD_TOO_LARGE","message":"payload too large"}}"#,
        "§14.3: the limit layer's own `text/plain` refusal must be replaced by this envelope"
    );
    app.assert_nothing_was_stored("a body one byte over the cap")
        .await;

    let at_the_cap = a_multipart_body_of(cap, "big.png");
    let accepted = app
        .send(
            Some(&app.token),
            Some(multipart_content_type()),
            Some(at_the_cap.len()),
            Body::from(at_the_cap),
        )
        .await;

    assert_eq!(
        accepted.status,
        StatusCode::CREATED,
        "a body of exactly the cap must be accepted, or the refusal above says nothing about \
         where the cap is: {}",
        accepted.text()
    );

    app.teardown().await;
}

#[tokio::test]
async fn an_oversized_body_with_no_declared_length_is_still_413() {
    // The other half of §14.4's size row — "declared **or actual**" — and it is a different
    // mechanism, not a second spelling of the same one. With no `Content-Length` header,
    // `RequestBodyLimitLayer` cannot short-circuit; the body is wrapped and the refusal has to come
    // from the `DefaultBodyLimit` axum's `Multipart` honours, surfacing as a multipart error whose
    // status the handler maps back to `PayloadTooLarge` (§5). A real client reaches this by sending
    // `Transfer-Encoding: chunked`, which is what a browser's `fetch` does for a stream body.
    //
    // **This test is red against the route as mounted, and the defect is in production code (§4's
    // own risk 3, from the other direction).** The two limits both wrap the body, so at the point
    // the mid-stream refusal surfaces it is wrapped twice:
    //
    //   RequestBodyLimitLayer -> Limited -> axum::Error -> DefaultBodyLimit -> Limited
    //
    // and `axum-0.8.9`'s `status_code_from_multer_error` looks exactly one level deep —
    // `downcast_ref::<axum::Error>().and_then(Error::source).and_then(downcast::<LengthLimitError>)`.
    // With the extra wrap that `source()` is another `axum::Error`, the downcast misses, and the
    // multipart error's status is `500` rather than `413`. `multipart_failure` reads that status
    // and nothing else, so the client gets `422 VALIDATION`. Measured, not inferred: with
    // `DefaultBodyLimit` alone the same request is a `413`; with `RequestBodyLimitLayer` alone, or
    // with both, it is a `500`-status multipart error.
    //
    // The assertion below is what §14.4 requires and is left as it is. Two fixes are open to
    // api-agent and neither is test-agent's to make: drop the redundant `RequestBodyLimitLayer` on
    // the upload surface (`DefaultBodyLimit` gives the mid-stream `413`, but the declared-length
    // short-circuit and §14.3's envelope go with it), or stop reading `MultipartError::status()` in
    // `multipart_failure` and walk the source chain for `LengthLimitError` itself.
    let app = TestApp::new().await;
    let cap = app.state.settings.upload.max_bytes;

    let response = app
        .send(
            Some(&app.token),
            Some(multipart_content_type()),
            None,
            Body::from(a_multipart_body_of(cap + 1, "big.png")),
        )
        .await;

    assert_eq!(
        response.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "an undeclared body over the cap must still be refused: {}",
        response.text()
    );
    assert_eq!(response.error_code(), "PAYLOAD_TOO_LARGE");
    app.assert_nothing_was_stored("an undeclared oversized body")
        .await;

    app.teardown().await;
}

#[tokio::test]
async fn a_declared_oversize_that_never_finishes_sending_is_still_413() {
    // Criterion 15, and the only way to state "without its body being read" as an observable
    // fact: a body that never yields a byte and never ends. If the cap were enforced after
    // buffering, this request would hang forever — so the timeout below is not belt-and-braces,
    // it *is* the assertion, and its failure message says so.
    //
    // The credential is valid on purpose: a 413 here cannot then be the guard refusing something
    // else, and it also pins that the limit is outside the guard rather than inside it.
    let app = TestApp::new().await;
    let cap = app.state.settings.upload.max_bytes;
    let never_finishes =
        Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>());

    let answered = tokio::time::timeout(
        StdDuration::from_secs(5),
        app.send(
            Some(&app.token),
            Some(multipart_content_type()),
            Some(cap + 1),
            never_finishes,
        ),
    )
    .await;

    let response = answered.expect(
        "the request was still waiting for a body five seconds in, so the cap is being applied \
         after the body is read rather than to its declared length (criterion 15)",
    );

    assert_eq!(response.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(response.error_code(), "PAYLOAD_TOO_LARGE");
    app.assert_nothing_was_stored("a declared oversize that never arrived")
        .await;

    app.teardown().await;
}

// === Filenames (criteria 18–20) ================================================

#[tokio::test]
async fn a_traversal_filename_is_422_and_writes_nothing_at_the_target() {
    // Criterion 18. The status is the least of it: the assertion worth having is that nothing
    // exists at the place the label was *trying* to name.
    //
    // The upload root is two levels below this test's temporary base, so `../../etc/passwd`
    // resolves inside the base and can be asserted absent honestly. Asserting against the
    // machine's real `/etc/passwd` would be a test that passes because that file already exists
    // and nobody could tell the difference.
    let app = TestApp::new().await;
    let target = app.base.join("etc").join("passwd");

    let response = app
        .upload(
            Some(&app.token),
            vec![part(
                "file",
                Some("../../etc/passwd"),
                Some("image/png"),
                PNG,
            )],
        )
        .await;

    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response.error_code(), "VALIDATION");
    app.assert_nothing_was_stored("a traversal filename").await;
    assert!(
        !target.exists(),
        "something was written at the traversal target {target:?}"
    );
    assert!(
        !app.base.join("etc").exists(),
        "the traversal created a directory on the way to its target"
    );

    app.teardown().await;
}

#[tokio::test]
async fn filenames_rejected_by_the_newtype_are_422_and_store_nothing() {
    // Criteria 19 and 20, over the whole §9 table as it arrives on the wire: separators of both
    // kinds, a NUL, another control character, a right-to-left override, and the four degenerate
    // labels — empty, all whitespace, `.`, and `..` — plus one a byte over the column's width.
    //
    // Some of these cannot survive a multipart header intact, and that is not a gap: a NUL or a
    // control byte in a `Content-Disposition` may be refused by the parser before `UploadFilename`
    // ever sees it, and both answers are the same 422 to the sender (§14.4 gives the parser's
    // rejections and the newtype's adjacent rows with the same status and the same code). Which
    // *field* each names is not on the wire at all — it is `log_detail`'s, and it is pinned in
    // `src/web/controllers/uploads.rs`'s handler tests, which can see the `AppError` itself.
    let app = TestApp::new().await;
    let over_long = format!("{}.png", "z".repeat(UploadFilename::MAX_LEN + 1));

    for (label, filename) in [
        ("a forward slash", "photos/holiday.png"),
        ("a backslash", "photos\\holiday.png"),
        ("a NUL", "holiday\0.png"),
        ("a bell", "holiday\u{7}.png"),
        ("a right-to-left override", "holiday\u{202E}gnp.exe"),
        ("empty", ""),
        ("all whitespace", "   "),
        ("a bare dot", "."),
        ("a bare double dot", ".."),
        ("one byte over the column width", over_long.as_str()),
    ] {
        let response = app
            .upload(
                Some(&app.token),
                vec![part("file", Some(filename), Some("image/png"), PNG)],
            )
            .await;

        assert_eq!(
            response.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{label} must be refused: {}",
            response.text()
        );
        assert_eq!(response.error_code(), "VALIDATION", "{label}");
        app.assert_nothing_was_stored(label).await;
    }

    app.teardown().await;
}

// === The rest of §14.4 =========================================================

#[tokio::test]
async fn a_body_that_is_not_one_named_file_part_is_422_and_stores_nothing() {
    // §14.4's `["file"]` row, as a client meets it: not multipart at all, a well-formed multipart
    // body with no parts, a part under another name, a part with no filename, and two parts.
    //
    // The two-part case is the one worth having at this tier: §5 refuses a second part rather than
    // ignoring it, and a handler that read the first and shrugged at the rest would already have
    // written a file by the time anyone noticed — which is why the directory is re-read after
    // every row.
    let app = TestApp::new().await;

    let not_multipart = app
        .send(
            Some(&app.token),
            Some("application/json".to_owned()),
            None,
            Body::from(r#"{"file":"nope"}"#),
        )
        .await;
    assert_eq!(
        not_multipart.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a JSON body at a multipart endpoint: {}",
        not_multipart.text()
    );
    assert_eq!(not_multipart.error_code(), "VALIDATION");

    for (label, parts) in [
        ("no parts at all", Vec::new()),
        (
            "a part named something else",
            vec![part("document", Some(A_FILENAME), Some("image/png"), PNG)],
        ),
        (
            "a part with no filename",
            vec![part("file", None, Some("image/png"), PNG)],
        ),
        (
            "two parts",
            vec![a_png_part(A_FILENAME), a_png_part("second.png")],
        ),
    ] {
        let response = app.upload(Some(&app.token), parts).await;

        assert_eq!(
            response.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{label}: {}",
            response.text()
        );
        assert_eq!(response.error_code(), "VALIDATION", "{label}");
    }

    app.assert_nothing_was_stored("a badly-shaped multipart body")
        .await;

    app.teardown().await;
}

#[tokio::test]
async fn a_filesystem_that_refuses_the_write_is_500_internal() {
    // §14.4's filesystem row, at the tier that can see the status. The upload root does not exist,
    // so the write fails after the row has been inserted — and the client gets the coarse
    // `INTERNAL`, not a 4xx that would invite a retry with a different file.
    //
    // That the record does not survive is criterion 24 and is asserted in
    // `tests/upload_service.rs`: from here a 500 with a dangling row and a 500 without one are the
    // same three digits.
    let app = TestApp::with_an_unwritable_root().await;

    let response = app
        .upload(Some(&app.token), vec![a_png_part(A_FILENAME)])
        .await;

    assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response.error_code(), "INTERNAL");
    assert!(
        !app.root.exists(),
        "nothing may have created the upload root on the way past: {:?}",
        app.root
    );

    app.teardown().await;
}

#[tokio::test]
async fn a_database_that_refuses_the_insert_is_500_internal_and_writes_no_file() {
    // §14.4's database row. The table is dropped out from under the service, which is a blunt way
    // to make an insert fail and the only one that does not require mocking the thing under test.
    //
    // The second assertion is the one that earns this test its place: **no file was written**.
    // §11 puts the insert before the write precisely so a database refusal costs nothing on disk,
    // and this is the only tier that can watch both happen to one request.
    let app = TestApp::new().await;
    app.conn
        .execute_unprepared(&format!("DROP TABLE \"{}\".uploads", app.schema))
        .await
        .expect("the uploads table drops");

    let response = app
        .upload(Some(&app.token), vec![a_png_part(A_FILENAME)])
        .await;

    assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(response.error_code(), "INTERNAL");
    assert_eq!(
        app.files(),
        Vec::<String>::new(),
        "the insert failed, so §11's ordering says no byte should have reached the disk"
    );

    app.teardown().await;
}

// === Discretion (criteria 8, 26, 27) ===========================================

#[tokio::test]
async fn no_response_body_names_the_stored_file_the_directory_or_any_path() {
    // Criterion 8, over every outcome this endpoint has: the success body and four rejections.
    //
    // Three checks per body, and the third is the sharp one. Searching for *this* run's stored
    // name would miss a body leaking some other row's; searching for any 32-hex run catches the
    // shape itself. The directory check uses the real configured root, so a `Display`ed
    // `io::Error` or a debug-formatted path anywhere on the 500 path would surface here.
    let app = TestApp::new().await;
    let root = app.root.to_string_lossy().into_owned();
    let temp = std::env::temp_dir().to_string_lossy().into_owned();

    let created = app
        .upload(Some(&app.token), vec![a_png_part(A_FILENAME)])
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.text());
    let rows = app.rows().await;
    let stored_name = rows
        .first()
        .map(|row| row.storage_name.clone())
        .unwrap_or_else(|| panic!("the successful upload wrote a row"));

    let anonymous = app.upload(None, vec![a_png_part(A_FILENAME)]).await;
    let refused_type = app
        .upload(
            Some(&app.token),
            vec![part("file", Some(A_FILENAME), None, b"GIF89a\x01\x00")],
        )
        .await;
    let refused_name = app
        .upload(
            Some(&app.token),
            vec![part("file", Some("../../etc/passwd"), None, PNG)],
        )
        .await;
    let refused_shape = app
        .send(
            Some(&app.token),
            Some("application/json".to_owned()),
            None,
            Body::from("{}"),
        )
        .await;

    for (label, response) in [
        ("the success body", &created),
        ("an anonymous refusal", &anonymous),
        ("a refused content type", &refused_type),
        ("a refused filename", &refused_name),
        ("a refused body shape", &refused_shape),
    ] {
        let body = response.text();

        assert!(
            !body.contains(&stored_name),
            "{label} carries the stored file's name: {body}"
        );
        assert!(
            !body.contains(&root) && !body.contains(&temp),
            "{label} carries a filesystem path: {body}"
        );
        assert!(
            !holds_a_storage_name_shaped_run(&body),
            "{label} carries something shaped like a stored name: {body}"
        );
    }

    app.teardown().await;
}

#[tokio::test]
async fn no_log_line_carries_the_senders_filename() {
    // Criterion 26, and §15's one `[HARD]` row. Three outcomes — accepted, refused for its bytes,
    // refused for its label — each sending a filename carrying a sentinel string no other test in
    // this binary uses, so the absence assertion covers every line the whole binary emitted.
    //
    // The vacuity guard is the second assertion, and it is not decoration: an empty capture would
    // satisfy the first one perfectly. The **stored name of this request's own row** is read out
    // of the database and required to be in the log — a value that appears nowhere else, so it
    // proves this request's own logging was captured, at the level it is emitted at, while its
    // filename was not.
    const SENTINEL: &str = "ZZZ-sentinel-filename";

    let app = TestApp::new().await;
    let logs = captured_logs();

    let accepted = app
        .upload(
            Some(&app.token),
            vec![part(
                "file",
                Some(&format!("{SENTINEL}.png")),
                Some("image/png"),
                PNG,
            )],
        )
        .await;
    assert_eq!(accepted.status, StatusCode::CREATED, "{}", accepted.text());

    let refused_type = app
        .upload(
            Some(&app.token),
            vec![part(
                "file",
                Some(&format!("{SENTINEL}-two.png")),
                Some("image/png"),
                b"GIF89a\x01\x00",
            )],
        )
        .await;
    assert_eq!(refused_type.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);

    let refused_name = app
        .upload(
            Some(&app.token),
            vec![part(
                "file",
                Some(&format!("../{SENTINEL}-three.png")),
                Some("image/png"),
                PNG,
            )],
        )
        .await;
    assert_eq!(refused_name.status, StatusCode::UNPROCESSABLE_ENTITY);

    let stored_name = app
        .rows()
        .await
        .first()
        .map(|row| row.storage_name.clone())
        .unwrap_or_else(|| panic!("the accepted upload wrote a row"));
    let logged = logs.contents();

    assert!(
        logged.contains(&stored_name),
        "the accepted upload's own log line is not in the capture, so the absence below says \
         nothing at all — §15 records `storage_name` as loggable and expected"
    );
    assert!(
        !logged.contains(SENTINEL),
        "a log line carries the sender's filename, which §15 marks never-logged at any level on \
         any path:\n{logged}"
    );

    app.teardown().await;
}

// === The switch (resource-bounds spec.md criteria 2 and 4, D104) ===============

#[tokio::test]
async fn a_switched_off_route_is_404_for_a_signed_in_caller_and_still_401_413_and_405() {
    // The criteria are the resource-bounds spec's, not the file-upload one the bare references in
    // this file are to. `upload.enabled` is false and nothing else differs from `TestApp::new`:
    // the root is there and writable, and the body the 401 and the 404 answer is the one the
    // switched-on route stores, so only the switch accounts for the 404.
    //
    // The route stays mounted, so its refusals keep the order of its mounting: the body limit
    // outermost, then the guard, then the handler's switch. A caller with no credential cannot
    // tell off from on, a declared oversize is a 413 even with a valid credential, and another
    // method is the method router's 405 rather than the fallback's 404.
    let app = TestApp::with_uploads_switched_off().await;

    let anonymous = app.upload(None, vec![a_png_part(A_FILENAME)]).await;

    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        anonymous.text(),
        r#"{"error":{"code":"UNAUTHENTICATED","message":"unauthenticated"}}"#
    );

    let signed_in = app
        .upload(Some(&app.token), vec![a_png_part(A_FILENAME)])
        .await;
    let unknown_path = app
        .request("GET", "/nope", None, None, None, Body::empty())
        .await;

    assert_eq!(
        signed_in.status,
        StatusCode::NOT_FOUND,
        "{}",
        signed_in.text()
    );
    assert_eq!(signed_in.error_code(), "NOT_FOUND");
    assert_eq!(
        unknown_path.status,
        StatusCode::NOT_FOUND,
        "arrangement: `/nope` must be a path nothing is mounted at"
    );
    assert_eq!(
        signed_in.body, unknown_path.body,
        "a switched-off upload must read exactly as a path that does not exist"
    );

    let cap = app.state.settings.upload.max_bytes;
    let over = a_multipart_body_of(cap + 1, "big.png");
    let oversized = app
        .send(
            Some(&app.token),
            Some(multipart_content_type()),
            Some(over.len()),
            Body::from(over),
        )
        .await;

    assert_eq!(oversized.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        oversized.text(),
        r#"{"error":{"code":"PAYLOAD_TOO_LARGE","message":"payload too large"}}"#
    );

    let another_method = app
        .request(
            "GET",
            "/api/uploads",
            Some(&app.token),
            None,
            None,
            Body::empty(),
        )
        .await;

    assert_eq!(
        another_method.status,
        StatusCode::METHOD_NOT_ALLOWED,
        "{}",
        another_method.text()
    );

    app.assert_nothing_was_stored("the four requests with uploads switched off")
        .await;

    app.teardown().await;
}
