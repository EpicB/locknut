//! **Service tier** for `UploadService::store` (tasks.md box 14, technical-spec §19). **Bare
//! `§` references in this file are to
//! `.agent-os/specs/2026-07-28-file-upload-endpoint/technical-spec.md`.**
//!
//! One claim, and it is criterion 24: **if writing the file fails, no record is left behind.**
//! That is the whole of §11's insert-then-write-then-commit ordering stated as an observable
//! fact, and it is the one assertion in the slice that no other tier can make. The router tier
//! sees a 500 and cannot tell a rolled-back transaction from a committed one; the repository
//! tier never calls the service; a handler test over `MockIUploadService` mocks away the very
//! code under test.
//!
//! ## Why a real database and not `mockall`
//!
//! §19 names `mockall` for this tier and it is the wrong tool here, so this file does not use
//! it. `mockall` mocks the **trait**, and the trait's implementation is precisely what is being
//! tested — a `MockIUploadService` that returns `Err` proves that a mock returns what it was
//! told to. `MockDatabase` is closer, and it would let this assert on the statements produced
//! (testing.md's stated reason to reach for it), but "no record is left behind" is a claim about
//! **state after a rollback**, and a mock that replays canned answers has no state to have
//! rolled back. The only thing that can answer "is the row there?" is a database that was asked
//! to insert it.
//!
//! So: a real, migrated Postgres, and the row counted afterwards through the same repository
//! production reads with.
//!
//! ## Isolation is by private schema (D26), not by transaction
//!
//! testing.md asks for a rolled-back transaction and the repository tier
//! (`tests/upload_repository.rs`) obeys. This file cannot, for the reason `tests/auth.rs`
//! writes down: [`UploadService`] holds a [`RepositoryFactory`], which owns a pooled
//! `DatabaseConnection` and cannot be built over a `DatabaseTransaction` — a factory-built
//! repository would not see a test transaction's schema, and its writes would escape the
//! rollback. `store` additionally opens its **own** unit of work (§11, D17): an inner `BEGIN` on
//! a connection already inside a transaction is a Postgres no-op and the inner `COMMIT` would
//! commit the outer one, so the rollback this file is *about* would be the one thing it could
//! not observe. Each test therefore gets a private schema, migrated and dropped, with a sweep
//! for the ones a panicking test leaves behind.
//!
//! ## The unwritable root
//!
//! An **absent** directory, not a read-only one. A permission-bit approach passes for `root`,
//! which is who the container runs as in a CI image, and a test that silently succeeds under
//! one uid and exercises nothing under another is worse than no test. `src/utilities/file_system/storage.rs`'s own
//! `#[cfg(test)]` module makes the same choice for the same reason, and this file follows its
//! `temp_dir()`-plus-process-id pattern — **`tempfile` is not a dependency and adding one for a
//! two-line path is not this box's business** (§19).
//!
//! ## The control case
//!
//! `a_successful_store_leaves_exactly_one_record_and_one_file` is not padding. Without it,
//! "no record" passes just as happily for a service that never writes a record at all, for a
//! harness pointed at the wrong schema, and for a count that reads a table nobody inserted into
//! — three ways to be green for a reason that has nothing to do with the rollback.
//!
//! [`RepositoryFactory`]: rust_backend::infrastructure::persistence::RepositoryFactory
//! [`UploadService`]: rust_backend::services::general::upload::UploadService

mod common;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::upload;
use rust_backend::core::enums::UserRole;
use rust_backend::core::services::general::upload::IUploadService;
use rust_backend::core::settings::error::AppError;
use rust_backend::core::upload_filename::UploadFilename;
use rust_backend::infrastructure::persistence::{Q, RepositoryFactory};
use rust_backend::migrations::Migrator;
use rust_backend::services::general::upload::UploadService;
use rust_backend::web::middlewares::current_user::CurrentUser;

// === Fixture values ============================================================

/// The name every per-test schema starts with, and the sweep's `LIKE` pattern.
const SCHEMA_PREFIX: &str = "test_upload_service_";

/// How old a leftover schema must be before the sweep drops it. Longer than a whole `cargo test`
/// run, so a concurrently running suite's live schema is never taken out from under it; short
/// enough that the next run cleans up after a crashed one.
const STALE_SCHEMA_SECS: u64 = 600;

/// The account every `store` below is called on behalf of. An ordinary user: §3 admits any
/// authenticated account, and `created_by` is stamped from this id (§10.2).
const ACTOR_ID: i64 = 4_242;

/// A PNG, in full: the eight-byte signature §7.1 requires at offset 0, then four bytes of
/// payload so the file is not merely its own magic.
const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x01\x02\x03";

/// Distinguishes concurrently-running tests within one process, in both the schema name and the
/// upload root.
static COUNTER: AtomicU64 = AtomicU64::new(0);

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

/// A directory under the system temp root that belongs to this test and no other.
///
/// `temp_dir()` joined with the process id and a per-test suffix, exactly as `src/utilities/file_system/storage.rs`'s
/// `#[cfg(test)]` module does it, so parallel test binaries and sibling tests never collide —
/// and with **no `tempfile` dependency**, which §19 rules out as a side effect of a test box.
///
/// The directory is created; a test that wants an *unwritable* root joins a further segment onto
/// it and leaves that one absent.
fn temp_root(suffix: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "rust-backend-upload-service-{}-{suffix}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));

    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create this test's upload root");

    root
}

/// Every entry directly inside `dir`, sorted — the filesystem's own answer to "what is in
/// there", asked of the real directory rather than of anything the service reported.
fn entries(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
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

/// Drops any same-prefix schema older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// The self-heal for a panicking test, which never reaches its own [`TestService::teardown`].
/// Every failure is swallowed: two concurrent tests may pick the same victim, and losing that
/// race is not a test failure. The `\_` escapes are real — `_` is a single-character wildcard in
/// `LIKE`, so the unescaped pattern would match names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_upload\_service\_%'",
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

/// One test's world: a migrated private schema, the real service over it, and the factory the
/// test reads rows back through.
struct TestService {
    service: UploadService,
    db: RepositoryFactory,
    conn: DatabaseConnection,
    schema: String,
}

impl TestService {
    /// A migrated private schema and a real [`UploadService`] whose upload root is `directory`.
    ///
    /// `directory` is taken as a path rather than created here, because half of these tests want
    /// one that does not exist. The service's constructor is sync and infallible and probes
    /// nothing — the boot check in `src/utilities/file_system/storage.rs` is what verifies the directory in
    /// production, before the listener binds — so an absent root is a legal service that fails
    /// at its first write, which is exactly the condition under test.
    async fn new(directory: PathBuf) -> Self {
        let schema = unique_schema();

        let mut options = ConnectOptions::new(common::test_database_url());
        options
            .set_schema_search_path(schema.clone())
            .max_connections(4)
            .min_connections(1)
            // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the committed
            // tomls).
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

        let db = RepositoryFactory::new(conn.clone());
        let service = UploadService::new(db.clone(), directory);

        Self {
            service,
            db,
            conn,
            schema,
        }
    }

    /// Every `uploads` row in this schema, retired ones included.
    ///
    /// `.include_deleted()` is deliberate and is the stronger reading of criterion 24 (D16,
    /// CLAUDE rule 5): a default read returning nothing would also be satisfied by a row that
    /// was written and then soft-deleted, which is not "no record left behind". Nothing in this
    /// slice retires an upload, so the two counts must agree — and this is the one that would
    /// notice if they did not.
    async fn all_rows_including_retired(&self) -> Vec<upload::Model> {
        self.db
            .repository::<upload::Entity>(&common::anonymous_session())
            .get_list(Q::<upload::Entity>::new().include_deleted())
            .await
            .expect("the uploads read succeeds")
    }

    /// Whether the `uploads` primary-key sequence has ever been drawn from in this schema.
    ///
    /// The difference between "the insert was rolled back" and "the insert never ran", which
    /// the row count alone cannot tell apart — and telling them apart is the entire content of
    /// §11's ordering. A sequence is non-transactional in Postgres: `nextval` inside a
    /// transaction that later rolls back still leaves `is_called` true, which is the usual
    /// complaint about gappy identifiers and is exactly what makes it a witness here.
    async fn primary_key_was_drawn(&self) -> bool {
        // The schema name comes from `unique_schema` — prefix, digits and underscores — so it
        // carries nothing that could escape the quoting. `is_called` is false on a fresh
        // sequence and true from the first `nextval` onward.
        let row = self
            .conn
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                format!(
                    "SELECT is_called FROM \"{}\".uploads_upload_id_seq",
                    self.schema
                ),
            ))
            .await
            .expect("the sequence is readable")
            .expect("the uploads sequence exists in a migrated schema");

        row.try_get::<bool>("", "is_called")
            .expect("is_called is a boolean")
    }

    /// Drops this test's schema and everything in it. Best effort: a panicking test never gets
    /// here, which is what [`drop_stale_schemas`] exists for.
    async fn teardown(self) {
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema))
            .await;
    }
}

/// The acting account. Ordinary, not an administrator: §3 admits any authenticated account and
/// the service applies no role rule of its own.
fn an_actor() -> CurrentUser {
    CurrentUser {
        user_id: ACTOR_ID,
        role: UserRole::User,
    }
}

/// A label that has been through §9 — the only kind `store` can be called with, which is the
/// point of the newtype in its signature.
fn a_label() -> UploadFilename {
    UploadFilename::parse("holiday photo.png").expect("the fixture label passes §9")
}

// === Criterion 24 ==============================================================

#[tokio::test]
async fn a_failed_write_leaves_no_record() {
    // The box. The upload root does not exist, so `create_new` cannot open a file under it, so
    // the write half of §11's insert-then-write fails **after** the insert has already run
    // inside the unit of work. The row must not survive that.
    //
    // A record naming a file that is not there is the one outcome §11 declares impossible, and
    // this is the only tier that can say so: the router sees a 500 either way, and a 500 with a
    // dangling row looks exactly like a 500 without one.
    let root = temp_root("failed-write");
    let absent = root.join("this-directory-was-never-created");
    let app = TestService::new(absent.clone()).await;

    let stored = app.service.store(&an_actor(), &a_label(), PNG_BYTES).await;

    assert!(
        matches!(stored, Err(AppError::Storage(_))),
        "a write into an absent directory must be a storage failure: {stored:?}"
    );
    assert_eq!(
        app.all_rows_including_retired().await.len(),
        0,
        "the failed write left a record behind — §11's ordering says the transaction rolls back, \
         so a row naming a file that is not there must be impossible"
    );
    assert!(
        app.primary_key_was_drawn().await,
        "the sequence was never drawn from, so the insert never ran and the absence above says \
         nothing about a rollback — §11 puts the insert *before* the write, and a service that \
         wrote first would pass the row count and fail here"
    );
    assert!(
        !absent.exists(),
        "nothing may have created the upload root on the way past: {absent:?}"
    );
    assert_eq!(
        entries(&root),
        Vec::<String>::new(),
        "the failed write put something next to the absent root"
    );

    app.teardown().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn a_successful_store_leaves_exactly_one_record_and_one_file() {
    // The control, and it is load-bearing: without it, `a_failed_write_leaves_no_record` above
    // is equally green for a service that never writes a record at all, a harness pointed at a
    // schema nothing inserts into, and a count that reads the wrong table. This is what makes
    // the absence there mean something.
    //
    // It also pins the half of §11 the failure case cannot reach: the commit. The row is read
    // back through a *fresh* repository over the pooled connection, so it is genuinely
    // committed rather than merely returned by the call.
    let root = temp_root("successful-store");
    let app = TestService::new(root.clone()).await;

    let stored = app
        .service
        .store(&an_actor(), &a_label(), PNG_BYTES)
        .await
        .expect("a store into a writable root succeeds");

    let rows = app.all_rows_including_retired().await;
    assert_eq!(rows.len(), 1, "exactly one record must survive the commit");
    let row = &rows[0];
    assert_eq!(row.upload_id, stored.id);
    assert_eq!(row.original_filename, a_label().as_str());
    assert_eq!(row.content_type, "image/png");
    assert_eq!(
        row.byte_size,
        i64::try_from(PNG_BYTES.len()).expect("the fixture length fits an i64")
    );
    assert_eq!(
        row.created_by,
        ACTOR_ID.to_string(),
        "`created_by` is the owner (§10.2) and is stamped by `Repository::add` from the acting \
         session, never hand-set (CLAUDE rule 6)"
    );

    assert_eq!(
        entries(&root),
        vec![row.storage_name.clone()],
        "the directory must hold exactly the one file the record names"
    );
    assert_eq!(
        std::fs::read(root.join(&row.storage_name)).expect("the stored file is readable"),
        PNG_BYTES,
        "the bytes on disk must be the bytes that were sent"
    );

    app.teardown().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn a_file_of_no_allowlisted_type_leaves_no_record_and_no_file() {
    // The other order §11 turns on, from the other side: the sniff runs *before* the unit of
    // work is opened (§7, §12), so an unsniffable file costs no transaction and no name. Read as
    // a pair with the two above, the three say that a record exists if and only if a file does.
    //
    // A writable root here, deliberately — an absent one would leave "no file" true for the
    // wrong reason.
    let root = temp_root("unsniffable");
    let app = TestService::new(root.clone()).await;

    let stored = app
        .service
        .store(&an_actor(), &a_label(), b"MZ\x90\x00 not a picture")
        .await;

    assert!(
        matches!(stored, Err(AppError::UnsupportedMediaType)),
        "bytes matching no allowlist entry must be a 415: {stored:?}"
    );
    assert_eq!(
        app.all_rows_including_retired().await.len(),
        0,
        "a refused type must leave no record"
    );
    assert_eq!(
        entries(&root),
        Vec::<String>::new(),
        "a refused type must leave no file"
    );

    app.teardown().await;
    let _ = std::fs::remove_dir_all(&root);
}
