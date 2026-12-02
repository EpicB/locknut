//! **The claim tier** for `Repository<outbox_message::Entity, C>::claim_next` (tasks.md box 7,
//! technical-spec §17 tier 3; spec.md §5 criteria 11 and 14). **Bare `§` references in this file
//! are to `.agent-os/specs/2026-09-21-background-task-runner/technical-spec.md`.**
//!
//! `claim_next` is the one statement in the slice that decides *who sends a message*. Everything
//! else in the worker is bookkeeping around its answer, so this file pins the whole of §5's
//! contract against a **real, migrated Postgres**:
//!
//! 1. Nothing due → `None`, and the row is left exactly as it was.
//! 2. Due → `Some`, with `attempts` incremented **in the database** and `next_attempt_at` equal
//!    to the lease. The returned model is the row *after* the claim, so the worker can settle
//!    from it without reading again (§7.2).
//! 3. A delivered row and an undeliverable row are never claimed — not even when either is the
//!    oldest row in the table, which is the arrangement an unguarded read would trip over.
//! 4. A claimed row is invisible to every other claimer until `now` passes its lease, and then
//!    it is claimable again with its attempt counted **again**. That is the repository half of
//!    criterion 11: crash recovery is the *absence* of a write, and the budget covers crashes.
//! 5. The oldest due row is claimed first, so a backlog drains in the order it was queued.
//! 6. A lease that does not outlast `now` is refused, and the refusal costs the row nothing.
//! 7. **Criterion 14:** two claimers over one due row at the same instant yield exactly one
//!    `Some`.
//!
//! # No test here sleeps
//!
//! Every instant `claim_next` is judged against is an argument to it (§5, §17), so "the lease has
//! expired" is a later `now`, not a wait. The fixture instants below are literals with non-zero
//! microseconds, and the two boundary cases are a microsecond wide.
//!
//! # Two isolations, because criterion 14 cannot be observed inside one transaction
//!
//! Cases 1–6 are sequential and take testing.md's `[HARD]` default: the **real** migration set
//! applied inside a transaction that is always rolled back, no teardown, nothing committed
//! (`tests/refresh_token_consume.rs`, whose shape this file follows).
//!
//! Case 7 cannot. Two claimers must be two connections — one transaction is one connection, and
//! two claims sharing it serialise, which is precisely the race the test exists to run. So it
//! takes **D26's private-schema exception**: `CREATE SCHEMA`, the real [`Migrator`] inside it,
//! two pools whose `search_path` is that schema, every write committed for real, and an explicit
//! `DROP SCHEMA … CASCADE` at the end. The obligations that come with it are D26's: the schema
//! name carries its own creation time so [`drop_stale_schemas`] can tell debris from a live run,
//! and a panicking test skips its own teardown and is swept by the next run.
//!
//! # Why case 7 has teeth
//!
//! §5's rejected alternative is "read, then `update` by key through the generic API" —
//! check-then-act, in which both workers read "due" and both write, and one password-change
//! notice is sent once per instance. It is rejected in prose in two places; this test is what
//! makes the rejection executable. So it is not one coin toss: [`RACE_ROUNDS`] fresh rows are
//! raced, each by two tasks released together from a [`Barrier`] on a **multi-thread** runtime
//! over **a pool each**, and each round asserts *exactly one* claimer got the row.
//!
//! The teeth were measured, not assumed. With `claim_next` temporarily rewritten as a candidate
//! read followed by a plain `update` by primary key — the rejected shape, no guard — this test
//! failed on **round 0 in ten runs out of ten**, both claimers coming back holding the same
//! message id and the row's `attempts` at 1 for two claims. It passes against the guarded
//! statement because Postgres re-evaluates the loser's `WHERE` against the newly committed row
//! (EPQ), in which `next_attempt_at` is the winner's lease and no longer `<= now` (§5, D25).
//!
//! [`Migrator`]: rust_backend::migrations::Migrator
//! [`Barrier`]: tokio::sync::Barrier

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Duration, Utc};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseBackend,
    DatabaseConnection, DatabaseExecutor, DatabaseTransaction, Statement,
};
use sea_orm_migration::MigratorTrait;
use tokio::sync::Barrier;

use rust_backend::core::entities::{outbox_message, user};
use rust_backend::core::enums::{OutboxKind, UserRole};
use rust_backend::core::settings::error::AppError;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{
    Q, Repository, RepositoryEntity, RepositoryFactory,
};
use rust_backend::migrations::Migrator;

// === Fixture instants ==========================================================

/// When the fixture notice is due — the instant the enqueue writes (§4: the notice is due
/// immediately, at the instant the reset was judged against).
///
/// A literal rather than `Utc::now()`, for the reason `tests/outbox_message_repository.rs` gives:
/// `TIMESTAMPTZ` keeps microseconds and `DateTime<Utc>` keeps nanoseconds, so a value taken from
/// the clock comes back truncated and an equality assertion on it is a coin toss. The non-zero
/// microseconds are deliberate — the two boundary cases below are one microsecond wide, and a
/// column or a mapping that rounded to the second would pass them by accident.
const DUE_AT: &str = "2026-09-21T08:30:00.123456Z";

/// One microsecond before [`DUE_AT`]: the last instant at which the notice is **not** due.
///
/// The complement of the claim case, which is judged at [`DUE_AT`] exactly. Together the two pin
/// that the due predicate's comparison is `next_attempt_at <= now` and that the boundary falls
/// where `src/infrastructure/persistence/repositories/outbox.rs::due_at` says it does.
const A_MICROSECOND_EARLY: &str = "2026-09-21T08:30:00.123455Z";

/// Where a claim made at [`DUE_AT`] leases the row to: two minutes on, the default
/// `worker.lease_secs` (§12).
const LEASE_UNTIL: &str = "2026-09-21T08:32:00.123456Z";

/// One microsecond before [`LEASE_UNTIL`]: the last instant at which a claimed row is still
/// invisible to everybody, including the worker holding it.
const A_MICROSECOND_BEFORE_THE_LEASE_ENDS: &str = "2026-09-21T08:31:59.999999Z";

/// The lease a second claim writes, after the first has expired. Distinct from [`LEASE_UNTIL`]
/// so the recovery case can assert *which* lease the row is carrying.
const SECOND_LEASE_UNTIL: &str = "2026-09-21T08:34:00.123456Z";

/// The instant a delivered settle writes (§7.2 step 5). Only its presence matters to the claim —
/// `delivered_at IS NULL` is a null test — but a distinct value means a settle that wrote the
/// wrong column cannot pass unnoticed.
const DELIVERED_AT: &str = "2026-09-21T08:29:05.654321Z";

/// The instant a bury writes (§8.3).
const FAILED_AT: &str = "2026-09-21T08:29:42.000001Z";

// === Race harness constants ====================================================

/// The name every per-test schema of this file starts with, and the sweep's `LIKE` pattern.
const SCHEMA_PREFIX: &str = "test_outbox_claim_";

/// How old a leftover schema must be before the sweep drops it. Comfortably longer than a whole
/// `cargo test` run, so a concurrently running suite's live schema is never taken out from under
/// it, and short enough that the next run cleans up after a crashed one (D26).
const STALE_SCHEMA_SECS: u64 = 600;

/// How many fresh rows the race test contests, one round each.
///
/// Criterion 14 asks for "repeated enough times that a claim written as read-then-write fails the
/// test", so the number is chosen against that failure rather than for its own sake. Each round
/// releases two claimers from a barrier a few microseconds apart, while a statement's round trip
/// to Postgres is two orders of magnitude longer — so both candidate reads are in flight before
/// either claimer can write, which is exactly the window a check-then-act claim loses. Measured
/// against that rewrite, round 0 caught it every time; twenty-four rounds is the margin for a
/// loaded CI machine where one claimer might be descheduled past the other's whole claim.
///
/// Measured against that rewrite: ten runs out of ten failed, every one of them on round 0.
const RACE_ROUNDS: usize = 24;

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

// === Harness: the rolled-back transaction (cases 1–6) ==========================

/// Connects, opens a doomed transaction, and applies the **real** migration set inside it.
///
/// The connection is returned alongside the transaction so the caller keeps it alive for the
/// transaction's whole life; every test binds it to `_conn` and lets both drop, which rolls back.
/// Postgres has transactional DDL, so the tables and every row vanish with it — no teardown, and
/// `app_test` stays at zero applied migrations, which `tests/migrations.rs` asserts.
async fn migrated() -> (DatabaseConnection, DatabaseTransaction) {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    Migrator::up(&txn, None)
        .await
        .expect("apply the real migration set inside the test transaction");
    (conn, txn)
}

/// A repository for `E` bound to `txn`, stamping writes as `session` — the same constructor
/// `UnitOfWork::repository` hands out in production.
fn make_repo<E: RepositoryEntity>(
    txn: &DatabaseTransaction,
    session: SessionContext,
) -> Repository<E, DatabaseExecutor<'_>> {
    Repository::new(DatabaseExecutor::from(txn), session)
}

/// One of this file's literal instants as a `DateTime<Utc>`.
///
/// # Panics
/// Panics on a malformed literal — every caller passes a `const` from this file, so a failure
/// here is a typo in the fixture rather than a condition under test.
fn instant(rfc3339: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(rfc3339)
        .expect("the fixture instant is valid RFC 3339")
        .with_timezone(&Utc)
}

/// A `users` `ActiveModel` with only the caller-supplied columns set. The key and the audit /
/// soft-delete columns are left unset, so the database assigns the key and the repository stamps
/// the audit — never this helper (CLAUDE rule 6). It exists solely to give a message the parent
/// `fk_outbox_messages_user_id` requires.
fn new_user(email: &str) -> user::ActiveModel {
    user::ActiveModel {
        email: Set(email.to_owned()),
        // A syntactically-plausible Argon2id PHC string; this suite tests a claim, not hashing,
        // so the value only has to round-trip as an opaque TEXT column.
        password_hash: Set(
            "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4"
                .to_owned(),
        ),
        full_name: Set("Outbox Recipient".to_owned()),
        user_type: Set(UserRole::User),
        ..Default::default()
    }
}

/// A queued `outbox_messages` `ActiveModel`: the kind, the account, and when it is due — every
/// column the enqueue sets (§4).
///
/// `attempts` is left unset on purpose, so every `attempts` assertion below starts from the
/// migration's `DEFAULT 0` rather than from a value this file wrote: an increment to 1 is then a
/// statement about the claim and about nothing else.
fn new_message(user_id: i64, due_at: DateTime<Utc>) -> outbox_message::ActiveModel {
    outbox_message::ActiveModel {
        kind: Set(OutboxKind::PasswordChanged),
        user_id: Set(user_id),
        next_attempt_at: Set(due_at),
        ..Default::default()
    }
}

/// Inserts a parent `users` row on `txn` and returns its assigned id.
async fn insert_parent_user(txn: &DatabaseTransaction, email: &str) -> i64 {
    make_repo::<user::Entity>(txn, common::anonymous_session())
        .add(new_user(email))
        .await
        .expect("the parent user insert succeeds")
        .user_id
}

/// Reads one message back by its primary key, so an assertion can be made against the **table**
/// rather than against what a call returned.
async fn read_back(
    repo: &Repository<outbox_message::Entity, DatabaseExecutor<'_>>,
    outbox_message_id: i64,
) -> outbox_message::Model {
    repo.get_single(
        Q::<outbox_message::Entity>::new()
            .filter(outbox_message::Column::OutboxMessageId.eq(outbox_message_id)),
    )
    .await
    .expect("the primary-key read succeeds")
    .expect("the message is still in the table")
}

/// Settles a message the way §7.2 does: the generic [`Repository::update`] by primary key with
/// exactly **one** column `Set` besides the key, so nothing else in the row is disturbed.
async fn settle(
    repo: &Repository<outbox_message::Entity, DatabaseExecutor<'_>>,
    model: outbox_message::ActiveModel,
) {
    repo.update(model)
        .await
        .expect("the settle writes its one column");
}

// === Case 1: nothing due =======================================================

/// A message due one microsecond from now is not claimed, and the claim leaves it untouched.
///
/// The negative half of the due predicate's `next_attempt_at <= now` arm, at the tightest
/// boundary the column's resolution allows. "Untouched" is asserted as well as `None` because a
/// claim that incremented `attempts` on a row it then declined to hand over would spend the retry
/// budget of a message nobody has attempted — a notice that gets buried without ever being sent.
#[tokio::test]
async fn a_message_not_yet_due_is_not_claimed_and_is_left_untouched() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "claim-not-due@example.com").await;
    let repo =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&user_id.to_string()));
    let queued = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the enqueue succeeds");

    let claimed = repo
        .claim_next(
            instant(A_MICROSECOND_EARLY),
            instant(A_MICROSECOND_EARLY) + Duration::minutes(2),
        )
        .await
        .expect("the claim runs");

    assert!(
        claimed.is_none(),
        "a message one microsecond short of due is not due: the predicate is \
         `next_attempt_at <= now`, judged on the caller's instant"
    );
    let found = read_back(&repo, queued.outbox_message_id).await;
    assert_eq!(
        found.attempts, 0,
        "a claim that found nothing must not spend an attempt — the budget counts claims, so a \
         phantom increment buries a notice that was never sent"
    );
    assert_eq!(
        found.next_attempt_at,
        instant(DUE_AT),
        "the row is still due when it was due; no lease was written over its schedule"
    );
}

// === Case 2: the claim itself ==================================================

/// A due message is claimed once, with its attempt counted and its lease written, and the model
/// handed back **is** the row as the claim left it.
///
/// Judged at [`DUE_AT`] exactly, which is the positive half of the `<=` boundary case 1 owns from
/// the other side. The three assertions that matter are §5's whole promise to the worker:
/// `attempts` counted at the claim and in the database (so it counts crashes), `next_attempt_at`
/// pushed out to the lease (which is what makes the row invisible to every other claimer), and
/// the returned model equal to the stored row (so `deliver_next` can settle from it without
/// reading again — §7.2).
#[tokio::test]
async fn a_due_message_is_claimed_with_its_attempt_counted_and_its_lease_written() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "claim-due@example.com").await;
    let repo =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&user_id.to_string()));
    let queued = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the enqueue succeeds");

    let claimed = repo
        .claim_next(instant(DUE_AT), instant(LEASE_UNTIL))
        .await
        .expect("the claim runs")
        .expect("a message due exactly at `now` is due");

    assert_eq!(
        claimed.outbox_message_id, queued.outbox_message_id,
        "the claim hands back the message that was queued"
    );
    assert_eq!(
        claimed.attempts, 1,
        "`attempts` is incremented by the claim, from the migration's DEFAULT 0 that the fixture \
         deliberately never set"
    );
    assert_eq!(
        claimed.next_attempt_at,
        instant(LEASE_UNTIL),
        "one column is both the schedule and the lease: claiming pushes `next_attempt_at` out to \
         `lease_until`, which is what excludes every other claimer"
    );
    assert!(
        claimed.delivered_at.is_none() && claimed.failed_at.is_none(),
        "a claim is not an outcome — the row stays pending until the worker settles it (§7.2)"
    );
    assert_eq!(
        read_back(&repo, queued.outbox_message_id).await,
        claimed,
        "the returned model is the row *after* the claim, so the worker settles from it without \
         reading again (§5)"
    );
}

// === Case 3: a delivered row is never claimed ==================================

/// A delivered message is not claimed even when it is the oldest row in the table.
///
/// The delivered row is due-by-schedule and older than the pending one, so a claim that dropped
/// `delivered_at IS NULL` from either statement would return *it* — and the account would be
/// told a second time that their password was changed. Seeding a second, younger pending row is
/// what stops the assertion from being vacuous: the claim is proven able to return something,
/// and what it returns is the pending row.
#[tokio::test]
async fn a_delivered_message_is_never_claimed_even_when_it_is_the_oldest_row() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "claim-delivered@example.com").await;
    let repo =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&user_id.to_string()));
    let delivered = repo
        .add(new_message(user_id, instant(DUE_AT) - Duration::hours(1)))
        .await
        .expect("the older enqueue succeeds");
    settle(
        &repo,
        outbox_message::ActiveModel {
            outbox_message_id: Set(delivered.outbox_message_id),
            delivered_at: Set(Some(instant(DELIVERED_AT))),
            ..Default::default()
        },
    )
    .await;
    let pending = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the younger enqueue succeeds");

    let claimed = repo
        .claim_next(instant(DUE_AT), instant(LEASE_UNTIL))
        .await
        .expect("the claim runs")
        .expect("the pending message is due and claimable");

    assert_eq!(
        claimed.outbox_message_id, pending.outbox_message_id,
        "the claim skipped the older delivered row and took the pending one; a delivered message \
         is terminal, and re-claiming it would send the notice twice"
    );
    assert_eq!(
        read_back(&repo, delivered.outbox_message_id).await.attempts,
        0,
        "the delivered row was not so much as counted against — the guard excluded it, it was \
         not claimed and rolled back"
    );
}

// === Case 4: an undeliverable row is never claimed =============================

/// An undeliverable message is not claimed even when it is the oldest row in the table.
///
/// The other terminal state (§8.3). A dead letter is kept precisely because it is the only record
/// that a security notice was never delivered; a claim that could pick it up again would retry a
/// message past the budget that buried it, and would do so forever. As in case 3, the younger
/// pending row is the non-vacuity guard.
#[tokio::test]
async fn an_undeliverable_message_is_never_claimed_even_when_it_is_the_oldest_row() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "claim-buried@example.com").await;
    let repo =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&user_id.to_string()));
    let buried = repo
        .add(new_message(user_id, instant(DUE_AT) - Duration::hours(1)))
        .await
        .expect("the older enqueue succeeds");
    settle(
        &repo,
        outbox_message::ActiveModel {
            outbox_message_id: Set(buried.outbox_message_id),
            failed_at: Set(Some(instant(FAILED_AT))),
            ..Default::default()
        },
    )
    .await;
    let pending = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the younger enqueue succeeds");

    let claimed = repo
        .claim_next(instant(DUE_AT), instant(LEASE_UNTIL))
        .await
        .expect("the claim runs")
        .expect("the pending message is due and claimable");

    assert_eq!(
        claimed.outbox_message_id, pending.outbox_message_id,
        "the claim skipped the older undeliverable row and took the pending one; a buried message \
         is never attempted again (§8.3), and only an operator's documented statement re-queues it"
    );
    assert_eq!(
        read_back(&repo, buried.outbox_message_id).await.attempts,
        0,
        "the dead letter was not counted against either — it is evidence, not work"
    );
}

// === Case 5: the lease, and crash recovery =====================================

/// A claimed message is invisible until `now` passes its lease, and is then claimed again with
/// its attempt counted **again**.
///
/// The repository half of criterion 11, and the whole of the slice's crash recovery: a worker
/// that dies mid-send writes nothing, so the row becomes due again by itself when its lease
/// passes. There is no heartbeat and no reaper — recovery is the *absence* of a write — which is
/// why this test claims and then simply never settles.
///
/// The second increment is the half that bounds the damage. Because `attempts` is counted at the
/// claim rather than on failure, a message that kills its worker every time still spends a unit
/// of budget each time it does, and is eventually buried instead of crash-looping forever.
#[tokio::test]
async fn a_claimed_message_is_invisible_until_its_lease_passes_then_is_claimed_again() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "claim-lease@example.com").await;
    let repo =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&user_id.to_string()));
    let queued = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the enqueue succeeds");
    repo.claim_next(instant(DUE_AT), instant(LEASE_UNTIL))
        .await
        .expect("the first claim runs")
        .expect("the message is due");
    // The worker that made that claim is now dead. It wrote nothing: no delivery, no failure,
    // no reschedule — which is every crash in §10's table, and the polite shutdown path too.

    let during_the_lease = repo
        .claim_next(
            instant(A_MICROSECOND_BEFORE_THE_LEASE_ENDS),
            instant(SECOND_LEASE_UNTIL),
        )
        .await
        .expect("the claim during the lease runs");
    let after_the_lease = repo
        .claim_next(instant(LEASE_UNTIL), instant(SECOND_LEASE_UNTIL))
        .await
        .expect("the claim after the lease runs");

    assert!(
        during_the_lease.is_none(),
        "a leased row is invisible to every claimer for the whole of its lease — that invisibility \
         is the only thing stopping a second worker from sending the same notice"
    );
    let recovered = after_the_lease.expect(
        "once `now` reaches the lease the row is due again, claimed by whichever pass comes first",
    );
    assert_eq!(
        recovered.outbox_message_id, queued.outbox_message_id,
        "it is the same message, recovered, not a new one"
    );
    assert_eq!(
        recovered.attempts, 2,
        "the recovery counts: `attempts` is charged at the claim, so a message that kills its \
         worker burns budget every time and is eventually buried rather than retried forever"
    );
    assert_eq!(
        recovered.next_attempt_at,
        instant(SECOND_LEASE_UNTIL),
        "the row now carries the second claimer's lease"
    );
}

// === Case 6: oldest due first ==================================================

/// Due messages are handed out oldest first, and the claim stops when nothing is due.
///
/// Three rows are queued in an order that matches neither their due instants nor their keys, so
/// "oldest first" cannot be satisfied by insertion order or by the primary key. The property is
/// what makes a backlog drain in the order it was queued rather than in whatever order the plan
/// returns — during a relay outage that is the difference between the oldest notice going out
/// first and it starving behind everything queued after it.
#[tokio::test]
async fn due_messages_are_claimed_oldest_first() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "claim-order@example.com").await;
    let repo =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&user_id.to_string()));
    // Queued middle, newest, oldest: neither key order nor insertion order is due order.
    let middle = repo
        .add(new_message(user_id, instant(DUE_AT) - Duration::minutes(2)))
        .await
        .expect("the middle enqueue succeeds");
    let newest = repo
        .add(new_message(user_id, instant(DUE_AT) - Duration::minutes(1)))
        .await
        .expect("the newest enqueue succeeds");
    let oldest = repo
        .add(new_message(user_id, instant(DUE_AT) - Duration::minutes(3)))
        .await
        .expect("the oldest enqueue succeeds");

    let mut handed_out = Vec::new();
    for _ in 0..4 {
        handed_out.push(
            repo.claim_next(instant(DUE_AT), instant(LEASE_UNTIL))
                .await
                .expect("the claim runs")
                .map(|claimed| claimed.outbox_message_id),
        );
    }

    assert_eq!(
        handed_out,
        vec![
            Some(oldest.outbox_message_id),
            Some(middle.outbox_message_id),
            Some(newest.outbox_message_id),
            None,
        ],
        "the queue drains oldest due first, one row per claim, and the fourth claim finds nothing \
         left because the first three are leased into the future"
    );
}

// === Case 7: a lease that excludes nobody ======================================

/// A lease that does not outlast `now` is refused, and the refusal costs the row nothing.
///
/// `src/infrastructure/persistence/repositories/outbox.rs` owns the unit half of this against a mock, where "no statement was issued"
/// is observable directly. What only a real database can show is the consequence: the row is
/// **exactly** as it was, so a caller with a broken lease computation — an overflowed
/// `now + lease`, or a zero lease `validate_worker` should have refused — cannot burn a notice's
/// attempt budget on claims that would have excluded nobody. The claim that follows proves the
/// refusal was about the lease and not about the row.
#[tokio::test]
async fn a_lease_that_does_not_outlast_now_is_refused_and_spends_nothing() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "claim-bad-lease@example.com").await;
    let repo =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&user_id.to_string()));
    let queued = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the enqueue succeeds");

    let refused = repo
        .claim_next(instant(DUE_AT), instant(DUE_AT))
        .await
        .expect_err("a lease ending at `now` leaves the row due, so it excludes nobody");

    assert!(
        matches!(refused, AppError::Database(_)),
        "the refusal is the coarse internal fault `jwt::sign` returns for an unrepresentable \
         expiry, not a new variant and not a client-facing code, got: {refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        "database error",
        "`AppError::Database`'s Display is opaque; the detail belongs in the source chain and \
         never in a rendered body (security.md §11)"
    );
    let found = read_back(&repo, queued.outbox_message_id).await;
    assert_eq!(
        (found.attempts, found.next_attempt_at),
        (0, instant(DUE_AT)),
        "the refused claim wrote nothing at all: the row keeps its untouched budget and its own \
         schedule"
    );
    assert_eq!(
        repo.claim_next(instant(DUE_AT), instant(LEASE_UNTIL))
            .await
            .expect("the claim with a real lease runs")
            .expect("the row was left claimable")
            .attempts,
        1,
        "and the very next claim, with a lease that does outlast `now`, is this message's first \
         attempt — the refusal was about the lease, not about the row"
    );
}

// === Criterion 14: two claimers, one row, the same instant =====================

/// Seconds since the epoch, or 0 if the clock is before it.
fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A schema name carrying its own creation time, so the sweep can tell a live one from debris
/// without any shared state between processes. Digits, underscores and the prefix only — nothing
/// here can carry a quote, which is what makes the interpolation below safe.
fn unique_schema() -> String {
    format!(
        "{SCHEMA_PREFIX}{}_{}_{}",
        epoch_secs(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Drops any same-prefix schema older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// This is the self-heal for a panicking test, which never reaches its own teardown (D26). Every
/// failure is swallowed: two concurrent runs may pick the same victim, and losing that race is not
/// a test failure. The `\_` escapes are real — `_` is a single-character wildcard in `LIKE`, so
/// the unescaped pattern would match names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_outbox\_claim\_%'",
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

/// One test's private, migrated schema, and the pools that reach it.
///
/// D26's exception, for D26's reason: two claimers are two connections, and two claims sharing one
/// transaction would serialise instead of racing. Everything written here is **committed**, so the
/// schema is the isolation and dropping it is the teardown.
struct PrivateSchema {
    name: String,
    conn: DatabaseConnection,
}

impl PrivateSchema {
    /// Opens the seeding pool, creates the schema and applies the **real** migration set inside
    /// it.
    ///
    /// One connection serves as both admin and seeding pool: `SET search_path` to a schema that
    /// does not exist yet is legal in Postgres, so the pool can be opened before the
    /// `CREATE SCHEMA` its own connection then runs (`tests/auth.rs`).
    async fn migrated() -> Self {
        let name = unique_schema();
        let conn = connect_to(&name, 2).await;

        drop_stale_schemas(&conn).await;
        conn.execute_unprepared(&format!("CREATE SCHEMA \"{name}\""))
            .await
            .expect("create this test's private schema");
        Migrator::up(&conn, None)
            .await
            .expect("apply the real migration set inside this test's schema");

        Self { name, conn }
    }

    /// A **separate** pool over the same schema, holding exactly one connection.
    ///
    /// One connection per claimer, and a pool of its own rather than a second handle on the
    /// seeding pool, so that neither claimer can end up sharing a physical connection with the
    /// other — which would serialise their statements and quietly turn the race into two
    /// sequential claims that any implementation passes.
    async fn claimer_pool(&self) -> DatabaseConnection {
        connect_to(&self.name, 1).await
    }

    /// Drops this test's schema and everything in it. Best effort: a panicking test never gets
    /// here, which is what [`drop_stale_schemas`] exists for.
    async fn teardown(self) {
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.name))
            .await;
    }
}

/// A pool of `max_connections` whose `search_path` is `schema`, with one connection established
/// eagerly so that establishing it is never part of a race.
async fn connect_to(schema: &str, max_connections: u32) -> DatabaseConnection {
    let mut options = ConnectOptions::new(common::test_database_url());
    options
        .set_schema_search_path(schema.to_owned())
        .max_connections(max_connections)
        .min_connections(1)
        // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the committed
        // tomls).
        .sqlx_logging(false);

    Database::connect(options).await.unwrap_or_else(|error| {
        panic!(
            "could not connect to the test database: {error}\n\
             Is Postgres running? Start it with `docker compose up -d`, or point \
             TEST_DATABASE_URL at a reachable database (see .env.example)."
        )
    })
}

/// A repository for `E` over a pooled connection, exactly as `RepositoryFactory` hands one to the
/// worker in production (§7.1: the worker holds a factory and never a connection).
///
/// The session is anonymous because that is who the worker is (§7.3) — and it is never written
/// anywhere on this path: a claim bypasses stamping altogether.
fn pooled_repo(conn: DatabaseConnection) -> Repository<outbox_message::Entity, DatabaseConnection> {
    RepositoryFactory::new(conn).repository::<outbox_message::Entity>(&SessionContext::anonymous())
}

/// **Criterion 14.** Two claimers releasing at the same instant over one due message yield exactly
/// one claim — every round, over [`RACE_ROUNDS`] fresh messages.
///
/// This is the one property of `claim_next` that cannot be shown sequentially, and the reason
/// §5's correctness argument lives where it does: exclusion is in the column predicates of the
/// guarded `UPDATE` and nowhere else. Both claimers read the same candidate — the read is
/// deliberately unlocked and may be arbitrarily stale — and both issue the update; the loser
/// blocks on the winner's row lock, and when the winner commits, Postgres re-evaluates the
/// loser's `WHERE` against the newly committed row, in which `next_attempt_at` is the winner's
/// lease and no longer `<= now`. Zero rows, `None`, and the loser goes idle until its next tick.
///
/// **What makes it a race rather than a formality**, each part load-bearing:
///
/// - a **multi-thread** runtime, so the two claimers run on two threads rather than interleaving
///   at await points on one;
/// - a **pool each**, so neither claimer's statements can queue behind the other's on a shared
///   connection;
/// - a [`Barrier`], so both start within microseconds of each other while a statement's round
///   trip is two orders of magnitude longer — both candidate reads are therefore in flight before
///   either claimer writes, which is exactly the window a check-then-act claim loses;
/// - a **committed** row per round (D26), because nothing uncommitted is visible to the other
///   connection at all;
/// - and [`RACE_ROUNDS`] of them, so one unlucky scheduling cannot hide a broken claim.
///
/// Measured against the rejected implementation — the candidate read followed by a plain `update`
/// by primary key — this test failed on round 0 in ten runs out of ten, both claimers holding the
/// same message id, and the contested row carrying `attempts = 1` after two claims: the second
/// way that shape is wrong, and the reason the real increment is a column expression.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_claimers_at_the_same_instant_over_one_due_message_yield_exactly_one_claim() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let user_id = factory
        .repository::<user::Entity>(&common::anonymous_session())
        .add(new_user("claim-race@example.com"))
        .await
        .expect("the parent user insert succeeds")
        .user_id;
    let seed =
        factory.repository::<outbox_message::Entity>(&common::actor_session(&user_id.to_string()));
    let (left, right) = (schema.claimer_pool().await, schema.claimer_pool().await);
    // Warm both pools before the first round, so no claimer pays for a handshake inside a race —
    // and, incidentally, the one case a real database can show that a mock cannot dress up: a
    // claim over an empty table is `None`.
    for conn in [&left, &right] {
        assert!(
            pooled_repo(conn.clone())
                .claim_next(instant(DUE_AT), instant(LEASE_UNTIL))
                .await
                .expect("the warm-up claim runs")
                .is_none(),
            "nothing has been queued yet, so a claim finds nothing"
        );
    }

    for round in 0..RACE_ROUNDS {
        let queued = seed
            .add(new_message(user_id, instant(DUE_AT)))
            .await
            .expect("the enqueue commits");
        let gate = Arc::new(Barrier::new(2));

        let claimers = [left.clone(), right.clone()].map(|conn| {
            let gate = Arc::clone(&gate);
            tokio::spawn(async move {
                let repo = pooled_repo(conn);
                gate.wait().await;
                repo.claim_next(instant(DUE_AT), instant(LEASE_UNTIL)).await
            })
        });
        let [first, second] = claimers;
        let (first, second) = tokio::join!(first, second);

        let claimed: Vec<outbox_message::Model> = [first, second]
            .into_iter()
            .filter_map(|joined| {
                joined
                    .expect("a claimer's task ran to completion")
                    .expect("a claim against a live database succeeds")
            })
            .collect();
        assert_eq!(
            claimed.len(),
            1,
            "round {round}: exactly one claimer may obtain a due message. Two `Some`s means the \
             claim is check-then-act and both workers will send the notice; zero means a due \
             message was handed to nobody. Got: {claimed:?}"
        );
        assert_eq!(
            claimed[0].outbox_message_id, queued.outbox_message_id,
            "round {round}: the winner holds the message queued for this round"
        );
        assert_eq!(
            claimed[0].attempts, 1,
            "round {round}: one claim, one unit of the retry budget. Had the guard let both \
             writes land, the increment — a column expression the database evaluates against the \
             row it is updating — would read 2 here"
        );
    }

    let settled = seed
        .get_list(Q::<outbox_message::Entity>::new())
        .await
        .expect("the queue reads back");
    assert_eq!(
        settled.len(),
        RACE_ROUNDS,
        "every round's message is still in the table — a claim leases, it does not delete"
    );
    assert!(
        settled
            .iter()
            .all(|row| row.attempts == 1 && row.next_attempt_at == instant(LEASE_UNTIL)),
        "every contested message was claimed exactly once and carries exactly one lease: {settled:?}"
    );

    schema.teardown().await;
}
