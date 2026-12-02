//! The `UnitOfWork` lifecycle (tasks.md §8, box 12): committed writes are visible,
//! rolled-back writes are not, and an abandoned unit of work leaves nothing behind while
//! logging its abandonment at `error!`.
//!
//! ## Why this one test breaks the rollback rule, on purpose
//!
//! `testing.md` is `[HARD]`: every database test runs inside a transaction that is rolled
//! back, and nothing commits. Box 12 is the one test that *cannot* honour that, and the
//! implementation is what reveals why:
//!
//! - Commit/rollback **visibility** is unprovable without a real commit. A doomed
//!   transaction never makes anything visible to anyone, so "the committed row is visible
//!   from a fresh read" has nothing to assert against inside one.
//! - The only public constructor, [`RepositoryFactory::begin_transaction`], opens its
//!   transaction on a **fresh pooled connection**. That connection cannot see a table
//!   created inside some *other* test's uncommitted transaction, so the fixture schema the
//!   rest of the suite relies on is invisible here.
//!
//! So this test owns a dedicated, uniquely-named table ([`fixture_uow`]) end to end: it
//! creates it committed, exercises the unit of work against it, and drops it in teardown.
//! The pre-drop is idempotent, so a prior run that panicked before teardown cannot wedge
//! the next one. This is the documented exception to the no-commit rule, not a violation
//! of it — flagged in the handoff as the standard the implementation exposed.
//!
//! ## Why all three assertions live in one test
//!
//! The abandonment assertion needs a global `tracing` subscriber installed before any unit
//! of work exists (the `Drop` callsite caches its interest against the global dispatcher —
//! see `tests/access_log.rs`). A second test in this binary would race that global. So the
//! three behaviours are three arrange/act/assert blocks of a single test, sequenced.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use sea_orm::{ActiveValue::Set, ConnectionTrait};
use tracing::Level;
use tracing_subscriber::fmt::MakeWriter;

use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, RepositoryFactory};

mod common;

use common::fixture_uow;

/// A subscriber writer that keeps the output instead of printing it. Copied verbatim from
/// `tests/access_log.rs` rather than shared: that file is committed and owned elsewhere,
/// and factoring a ~25-line test helper into the harness to save one duplication is not
/// worth coupling two independent binaries. The duplication is noted in the handoff.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Capture {
    fn contents(&self) -> String {
        let buffer = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&buffer).into_owned()
    }
}

impl io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Reads every `fixture_uow` name through a **fresh pooled** repository, which is what
/// makes the visibility assertions meaningful: it sees only committed rows, never another
/// live transaction's uncommitted work.
async fn committed_names(factory: &RepositoryFactory, session: &SessionContext) -> Vec<String> {
    factory
        .repository::<fixture_uow::Entity>(session)
        .get_list(Q::<fixture_uow::Entity>::new())
        .await
        .expect("read the committed table")
        .into_iter()
        .map(|row| row.name)
        .collect()
}

/// A `fixture_uow` insert with the given name.
fn row(name: &str) -> fixture_uow::ActiveModel {
    fixture_uow::ActiveModel {
        name: Set(name.to_owned()),
        ..Default::default()
    }
}

#[tokio::test]
async fn unit_of_work_commits_rolls_back_and_logs_on_abandonment() {
    // Arrange: a global ERROR-level capturing subscriber, installed before any unit of work
    // exists so the `Drop` abandonment callsite caches "enabled" against the global
    // dispatcher (see the module doc and tests/access_log.rs).
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(capture.clone())
        .with_max_level(Level::ERROR)
        .with_ansi(false)
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("no subscriber installed yet");

    let conn = common::test_connection().await;
    // A committed table, created idempotently so a prior panicked run cannot wedge this one.
    conn.execute_unprepared("DROP TABLE IF EXISTS fixture_uow")
        .await
        .expect("pre-drop any leftover committed table");
    conn.execute(&fixture_uow::create_table_statement())
        .await
        .expect("create the committed table");
    let factory = RepositoryFactory::new(conn.clone());
    let session = SessionContext::anonymous();

    // A) A committed write is visible from a fresh pooled read.
    let uow = factory
        .begin_transaction()
        .await
        .expect("begin the transaction");
    uow.repository::<fixture_uow::Entity>(&session)
        .add(row("committed"))
        .await
        .expect("write inside the transaction");
    uow.save_changes().await.expect("commit the transaction");

    assert!(
        committed_names(&factory, &session)
            .await
            .contains(&"committed".to_owned()),
        "a committed write was not visible from a fresh read"
    );

    // B) A rolled-back write is not visible.
    let uow = factory
        .begin_transaction()
        .await
        .expect("begin the transaction");
    uow.repository::<fixture_uow::Entity>(&session)
        .add(row("rolledback"))
        .await
        .expect("write inside the transaction");
    uow.rollback().await.expect("roll the transaction back");

    assert!(
        !committed_names(&factory, &session)
            .await
            .contains(&"rolledback".to_owned()),
        "a rolled-back write leaked into a committed read"
    );

    // C) An abandoned unit of work — dropped without save_changes or rollback — persists
    // nothing and logs its abandonment at error!.
    {
        let uow = factory
            .begin_transaction()
            .await
            .expect("begin the transaction");
        uow.repository::<fixture_uow::Entity>(&session)
            .add(row("abandoned"))
            .await
            .expect("write inside the transaction");
        // No save_changes / rollback: `uow` drops here, rolling back and logging.
    }

    assert!(
        !committed_names(&factory, &session)
            .await
            .contains(&"abandoned".to_owned()),
        "an abandoned unit of work persisted its write"
    );
    assert!(
        capture
            .contents()
            .contains("without save_changes() or rollback()"),
        "the abandonment was not logged at error!:\n{}",
        capture.contents()
    );

    // Teardown: drop the committed table. This is the one place the suite tears down,
    // because it is the one place it committed (the module doc explains the exception).
    conn.execute_unprepared("DROP TABLE IF EXISTS fixture_uow")
        .await
        .expect("drop the committed table");
}
