//! **Entity and repository tier** for `outbox_message` (tasks.md box 5, technical-spec §17
//! tier 2, testing.md `[HARD]`). **Bare `§` references in this file are to
//! `.agent-os/specs/2026-09-21-background-task-runner/technical-spec.md`.**
//!
//! The **migration-backed round trip**: a row is written through [`Repository`] against a
//! **real migrated database**, read back, and compared column by column. This is the specific,
//! named mitigation for SeaORM having no compile-time SQL verification (D14, testing.md
//! `[HARD]`, required rather than optional): an entity whose column mapping disagrees with its
//! migration compiles clean, passes every unit test, and fails the first time production writes
//! to it. Here that first write is inside a password reset's own transaction (§4), so the
//! failure mode it buys off is a reset that 500s with the code still redeemable — §19 risk 1,
//! reached by a mapping bug instead of by a missing migration.
//!
//! Every assertion is made against the value **read back**, never against what the write
//! returned: a column the write never sent and the model merely carried in memory round-trips
//! perfectly through the write's return value and is `NULL` in the table. `tests/upload_repository.rs`
//! and `tests/refresh_token_repository.rs` are the two files this one follows — the first for
//! its shape, the second because `refresh_token` is the entity `outbox_message` is closest to:
//! `Creatable` only, settled through [`Repository::update`] with no `updated_*` pair to stamp.
//!
//! # The three columns that need more than one row to prove
//!
//! `delivered_at` and `failed_at` are `NULL` on a queued row, and a nullable `TIMESTAMPTZ` that
//! only ever holds `NULL` decodes as `None` whatever its declared type is — so the round trip of
//! a pending message proves nothing about either. Each therefore gets a row that has reached
//! that state, settled the way §7.2 settles it: [`Repository::update`] by primary key with
//! exactly one column `Set` besides the key.
//!
//! `attempts` is the third, from the other direction: it is the one column in this table with a
//! database default, and the fixture below deliberately leaves it unset so that the `0` read
//! back is the migration's `DEFAULT 0` rather than anything this file wrote.
//!
//! # The harness, and why the schema vanishes
//!
//! The **real** migration set ([`Migrator::up`]) is applied inside a transaction that is always
//! rolled back, so every statement runs against the exact table, foreign key and partial index a
//! deployment gets. Postgres has transactional DDL, so the tables and every row written against
//! them disappear when the transaction drops — no teardown, no ordering dependency between
//! tests, and `app_test` stays at zero applied migrations, which `tests/migrations.rs` asserts
//! and would notice (testing.md `[HARD]`, `tests/common`). This suite drives no router, so D26's
//! private-schema exception does not apply: the rolled-back transaction is the isolation, and
//! §17 keeps it that way for this tier — the concurrency tiers that cannot use it are tasks 7
//! and 17.
//!
//! Repositories are built with [`Repository::new`] over a [`DatabaseExecutor`] borrowing that
//! transaction — the same constructor `UnitOfWork::repository` uses in production, which is what
//! the enqueue will call (§4) — never a [`RepositoryFactory`](rust_backend::infrastructure::persistence::RepositoryFactory),
//! which owns a *different*, pooled connection that would not see this transaction's schema and
//! whose writes would escape the rollback (the reasoning in `tests/user_repository.rs`).
//!
//! **The foreign key forces a parent.** `outbox_messages.user_id` references `users.user_id`, so
//! every test inserts a `users` row first, on the same transaction, and then stamps the message
//! from a `SessionContext::for_actor(user_id)` — exactly as the enqueue does, sharing the actor
//! session of the password write beside it (§4), so `created_by` is the account's own id.
//!
//! # What is deliberately not here
//!
//! `tests/outbox_schema.rs` is the migration tier for this same table and owns everything the
//! **database** enforces: the column census (criterion 16), the foreign key's refusal of an
//! unknown account, and `down`. `tests/outbox_claim.rs` owns `claim_next` and the exclusion
//! between two workers. Nothing below repeats any of it.
//!
//! No audit column is hand-set anywhere in this file (CLAUDE rule 6), and no `is_deleted`
//! condition is written anywhere in it (CLAUDE rule 5) — there is no such column on this table,
//! which is the subject of the last case rather than an accident of it.
//!
//! [`Migrator::up`]: sea_orm_migration::MigratorTrait::up

mod common;

use chrono::{DateTime, Utc};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, DatabaseConnection, DatabaseExecutor, DatabaseTransaction,
    IntoActiveModel,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::{outbox_message, user};
use rust_backend::core::enums::{OutboxKind, UserRole};
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository, RepositoryEntity};
use rust_backend::migrations::Migrator;

// === Fixture values ============================================================

/// When the queued notice is due.
///
/// A literal instant rather than `Utc::now()`, for two reasons. It is **exactly representable**:
/// `TIMESTAMPTZ` keeps microseconds and `DateTime<Utc>` keeps nanoseconds, so a value taken from
/// the clock comes back truncated and an equality assertion on it is a coin toss. And it carries
/// **non-zero microseconds on purpose** — a column declared `timestamp(0)` or a mapping that
/// rounded would pass a whole-second fixture and fail this one.
///
/// Nothing in this suite claims a message, so whether the instant is past or future is
/// immaterial here; `tests/outbox_claim.rs` is where due-ness is the subject (§5).
const DUE_AT: &str = "2026-09-21T08:30:00.123456Z";

/// When the relay accepted the message — the instant a delivered settle writes (§7.2 step 5).
/// Distinct from every other instant in this file so a settle that wrote the wrong column, or
/// copied one column into another, cannot pass.
const DELIVERED_AT: &str = "2026-09-21T08:30:05.654321Z";

/// When the message was judged undeliverable — the instant a bury writes (§8.3). Later than
/// [`DELIVERED_AT`] by more than a day, because a row reaches this state only after a retry
/// budget that spans one (§8.1).
const FAILED_AT: &str = "2026-09-22T09:15:42.000001Z";

// === Harness ===================================================================

/// Connects, opens a doomed transaction, and applies the **real** migration set inside it.
///
/// The connection is returned alongside the transaction so the caller keeps it alive for the
/// transaction's whole life; every test binds it to `_conn` and lets both drop, which rolls back
/// (there is no commit anywhere in this suite).
async fn migrated() -> (DatabaseConnection, DatabaseTransaction) {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    Migrator::up(&txn, None)
        .await
        .expect("apply the real migration set inside the test transaction");
    (conn, txn)
}

/// A repository for `E` bound to `txn`, stamping writes as `session` — exactly as
/// `UnitOfWork::repository` hands out in production, so the transactional body is the one under
/// test.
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
        // A syntactically-plausible Argon2id PHC string; this suite tests persistence, not
        // hashing, so the value only has to round-trip as an opaque TEXT column.
        password_hash: Set(
            "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4"
                .to_owned(),
        ),
        full_name: Set("Outbox Recipient".to_owned()),
        user_type: Set(UserRole::User),
        ..Default::default()
    }
}

/// Inserts a parent `users` row and returns its assigned id.
async fn insert_parent_user(txn: &DatabaseTransaction, email: &str) -> i64 {
    make_repo::<user::Entity>(txn, common::anonymous_session())
        .add(new_user(email))
        .await
        .expect("the parent user insert succeeds")
        .user_id
}

/// A queued `outbox_messages` `ActiveModel`: the kind, the account, and when it is due — which
/// is every column the enqueue sets (§4).
///
/// The primary key, `attempts`, both terminal columns and the creation-audit pair are left
/// unset, so the **database** assigns the key and applies its `DEFAULT 0`, the terminal columns
/// stay `NULL`, and the **repository** stamps the audit (CLAUDE rule 6). That omission is what
/// makes the assertions below statements about `Repository::add` and about the migration rather
/// than about this function.
fn new_message(user_id: i64, due_at: DateTime<Utc>) -> outbox_message::ActiveModel {
    outbox_message::ActiveModel {
        kind: Set(OutboxKind::PasswordChanged),
        user_id: Set(user_id),
        next_attempt_at: Set(due_at),
        ..Default::default()
    }
}

/// Reads one row back by its primary key, through a default read.
///
/// Every assertion in this file is made against what this returns rather than against what the
/// write returned, which is the whole point of the tier (module docs).
async fn read_back(
    repo: &Repository<outbox_message::Entity, DatabaseExecutor<'_>>,
    outbox_message_id: i64,
) -> Option<outbox_message::Model> {
    repo.get_single(
        Q::<outbox_message::Entity>::new()
            .filter(outbox_message::Column::OutboxMessageId.eq(outbox_message_id)),
    )
    .await
    .expect("the primary-key read succeeds")
}

// === The migration-backed round trip ===========================================

/// A queued notice survives a write through the repository and a read back, with every column
/// the caller never touched holding exactly what the migration and the repository put there.
///
/// This is testing.md's `[HARD]` round trip for the eighth entity, and the mapping it exercises
/// is the one the enqueue depends on: `kind` as a closed [`OutboxKind`] over `SMALLINT` rather
/// than an `i16`, `user_id` as the foreign key, `next_attempt_at` as a `TIMESTAMPTZ` carrying
/// microseconds, and the creation audit stamped from the acting session.
///
/// Three of the assertions are doing more than confirming a value survived:
///
/// - **`attempts` is `0` because the migration says so.** [`new_message`] leaves the column
///   unset, so the `INSERT` never names it; a `0` read back is `DEFAULT 0` (§3's one default),
///   and a migration that dropped it would fail this row with a `NOT NULL` violation rather than
///   quietly returning something else.
/// - **`created_by` is the account's own id**, because the enqueue runs under the same actor
///   session as the password write beside it in the same transaction (§4). A row queued as
///   nobody would be attributable to nobody, beside three writes that are.
/// - **Both terminal columns are `None`**, which is what "pending" *is* on this table: there is
///   no status column, and the claim's due predicate reads exactly these two nulls (§5).
#[tokio::test]
async fn a_queued_notice_round_trips_through_the_repository_with_its_creation_audit_stamped() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "queued@example.com").await;
    let repo =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&user_id.to_string()));

    let created = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the insert succeeds against the real outbox_messages table");
    let now = Utc::now();

    let found = read_back(&repo, created.outbox_message_id)
        .await
        .expect("the just-queued notice round-trips");

    assert!(
        found.outbox_message_id > 0,
        "the database assigned a surrogate key"
    );
    assert_eq!(
        found.kind,
        OutboxKind::PasswordChanged,
        "the SMALLINT discriminant decodes back to the closed kind the worker matches on, not to \
         an i16 the dispatch would have to interpret"
    );
    assert_eq!(
        found.user_id, user_id,
        "the row names the account the notice is about — the only thing it says about where the \
         message goes, because the address is read from that account at send time (§7.4)"
    );
    assert_eq!(
        found.attempts, 0,
        "attempts comes back at the migration's DEFAULT 0: the fixture never set it, so this is \
         the database's value and not the test's"
    );
    assert_eq!(
        found.next_attempt_at,
        instant(DUE_AT),
        "the due instant round-trips through TIMESTAMPTZ with its microseconds intact"
    );
    assert!(
        found.delivered_at.is_none() && found.failed_at.is_none(),
        "a queued notice is pending, which on this table is exactly these two nulls — there is \
         no status column, and the claim's due predicate reads them (§5)"
    );

    // The creation audit was stamped by `Repository::add` from the session actor and by nothing
    // in `new_message` (CLAUDE rule 6).
    assert_eq!(
        found.created_by,
        user_id.to_string(),
        "created_by is the account's own id, because the enqueue shares the actor session of the \
         password write beside it in the same transaction (§4)"
    );
    // A wide tolerance rather than a strict ordering against `now`: the stored value is truncated
    // to TIMESTAMPTZ microseconds, so a nanosecond comparison is flaky (the note in
    // tests/user_repository.rs).
    assert!(
        (now - found.created_on).num_seconds().abs() < 60,
        "created_on was stamped at about now, not left at an epoch default"
    );

    // The guard against this test going stale: comparing the whole model means a column added to
    // the entity later is compared whether or not anyone remembers to add an assertion for it
    // above.
    assert_eq!(
        found, created,
        "every column of the persisted row must match what the insert returned"
    );
}

/// A delivered notice round-trips `delivered_at`, and the settle writes nothing else.
///
/// `delivered_at` is `NULL` on the row above, and a nullable `TIMESTAMPTZ` that only ever holds
/// `NULL` decodes as `None` whatever its declared type is — so this is the only case that proves
/// anything about that column's mapping. It is also the mapping the sweep depends on: an hourly
/// pass deletes delivered rows older than the retention window, and it reads them through this
/// column (§9).
///
/// The settle is §7.2's exactly: [`Repository::update`] by primary key with **one** column `Set`
/// besides the key. That the statement names only that column is what the whole of §7.2's
/// interleaving argument rests on — a settle that re-`Set` values it read at claim time would
/// overwrite a concurrent writer's `next_attempt_at` — and the assertions on the untouched
/// columns are that property observed on this entity. `outbox_message` declares no `Updatable`
/// marker, so the update stamps no `updated_*` pair: there is none to stamp, which is why the
/// creation audit below can be asserted unchanged at all.
#[tokio::test]
async fn a_delivered_notice_round_trips_the_delivered_at_instant_a_pending_row_cannot() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "delivered@example.com").await;
    let repo =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&user_id.to_string()));
    let created = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the insert succeeds");

    let mut settle = created.clone().into_active_model();
    settle.delivered_at = Set(Some(instant(DELIVERED_AT)));
    repo.update(settle)
        .await
        .expect("the delivered settle succeeds");

    let found = read_back(&repo, created.outbox_message_id)
        .await
        .expect("the delivered notice is still there — nothing deletes it but the sweep (§9)");
    assert_eq!(
        found,
        outbox_message::Model {
            delivered_at: Some(instant(DELIVERED_AT)),
            ..created
        },
        "the settle writes delivered_at — with its microseconds — and leaves every other column \
         as it was: the attempt count, the lease in next_attempt_at, the other terminal column, \
         and a creation audit no updated_* stamp exists to touch"
    );
}

/// An undeliverable notice round-trips `failed_at`, and is still readable afterwards.
///
/// The other nullable `TIMESTAMPTZ`, and the other half of the same gap: `failed_at` holds a
/// value only on a row whose retry budget ran out or whose account could not be addressed (§8.3,
/// §7.2 step 3). Its mapping matters more than most, because this row is **never deleted
/// automatically by anything** — it is the only record that a security notice was never
/// delivered, the sweep counts these rows and warns while the count is non-zero, and the
/// operator's documented re-queue statement clears exactly this column.
///
/// Separate from the delivered case rather than folded into it: a settle that wrote one terminal
/// column into the other would pass a test that only ever looked at one of them, and the two
/// columns are what §8.3 and §9 tell apart.
#[tokio::test]
async fn an_undeliverable_notice_round_trips_the_failed_at_instant_and_is_still_readable() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "buried@example.com").await;
    let repo =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&user_id.to_string()));
    let created = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the insert succeeds");

    let mut bury = created.clone().into_active_model();
    bury.failed_at = Set(Some(instant(FAILED_AT)));
    repo.update(bury).await.expect("the bury succeeds");

    let found = read_back(&repo, created.outbox_message_id).await.expect(
        "a buried notice stays in the table: it is the only record that a security \
                 notice was never delivered (§8.3)",
    );
    assert_eq!(
        found,
        outbox_message::Model {
            failed_at: Some(instant(FAILED_AT)),
            ..created
        },
        "the bury writes failed_at and nothing else — in particular not delivered_at, which is \
         the column the sweep deletes on and this row must never satisfy"
    );
}

/// `created_on` and `created_by` are written by `Repository::add` **from the session it was
/// built with**, and by nothing else (CLAUDE rule 6).
///
/// **Two sessions, two rows, one transaction.** A stamp that was hard-coded, or taken from the
/// first session the repository ever saw, or copied off the row would agree with the correct
/// implementation on one of these and disagree on the other. A single-row test cannot tell those
/// apart, which is why this one is not a single-row test — and the round trip above is a
/// single-row test.
///
/// On this table the stamp is the **attributability of the enqueue**. §4 puts the insert inside
/// the reset's transaction under `SessionContext::for_actor(account.user_id)`, so the row is
/// attributable exactly as the password write beside it is; a stamp that came from somewhere
/// else would leave the queue saying a different account asked for the notice. The worker never
/// writes here at all — it acts as `anonymous()`, and neither the claim nor a settle stamps
/// anything on a non-`Updatable` entity (§7.3).
///
/// The arrangement is guarded rather than assumed: [`new_message`] leaves both audit columns
/// `NotSet` and the assertion below says so, so a later edit that "helpfully" set `created_on`
/// in the fixture would fail here instead of silently turning the stamping assertions into
/// tautologies. That guard is on the arrangement, not a second behaviour under test.
#[tokio::test]
async fn add_stamps_the_creation_audit_from_the_acting_session_and_nothing_hand_sets_it() {
    let (_conn, txn) = migrated().await;
    let first_user = insert_parent_user(&txn, "first@example.com").await;
    let second_user = insert_parent_user(&txn, "second@example.com").await;
    let model = new_message(first_user, instant(DUE_AT));
    assert!(
        model.created_on.is_not_set() && model.created_by.is_not_set(),
        "the fixture must leave the creation audit unset, or the stamps asserted below could \
         have come from it rather than from the repository (CLAUDE rule 6)"
    );

    let first =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&first_user.to_string()))
            .add(model)
            .await
            .expect("the first account's enqueue succeeds");
    let second =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&second_user.to_string()))
            .add(new_message(second_user, instant(DUE_AT)))
            .await
            .expect("the second account's enqueue succeeds");
    let now = Utc::now();

    // Read both back through a third repository, so the assertions are about what is in the
    // table and not about what either write returned.
    let reader = make_repo::<outbox_message::Entity>(&txn, common::anonymous_session());
    let stored_first = read_back(&reader, first.outbox_message_id)
        .await
        .expect("the first row is present");
    let stored_second = read_back(&reader, second.outbox_message_id)
        .await
        .expect("the second row is present");

    assert_eq!(
        (
            stored_first.created_by.as_str(),
            stored_second.created_by.as_str()
        ),
        (
            first_user.to_string().as_str(),
            second_user.to_string().as_str()
        ),
        "each row's created_by is the id of the session that queued it — the account the reset \
         was for (§4), never a shared or hard-coded author"
    );
    assert!(
        (now - stored_first.created_on).num_seconds().abs() < 60
            && (now - stored_second.created_on).num_seconds().abs() < 60,
        "created_on was stamped at about now on both rows, not left at an epoch default"
    );
}

/// A settled notice — delivered or undeliverable — stays visible to **every** default read:
/// `get_single`, `get_list`, `get_data_table`, `any` and `count`.
///
/// **Beyond the box's letter**, and named as such in the handoff, because it is the executable
/// form of the decision the rest of this table's shape rests on. `outbox_message` declares no
/// `SoftDeletable` marker, and §3 argues that this *respects* D16 rather than dodges it:
/// delivered and undeliverable are **states a reader needs to see**, not deletions. The sweep
/// reads delivered rows in order to prune them (§9); the hourly warning counts undeliverable
/// ones, which are the only record that a security notice was never delivered (§8.3). An
/// `is_deleted` column set on a settled row would put D16's unconditional filter between an
/// operator and exactly the rows they came looking for, reachable only through an
/// `.include_deleted()` somebody would have to remember.
///
/// The five reads are named one by one because they are five separate statements — the same five
/// testing.md makes D16's executable statement for a soft-deletable entity. This is the inverse
/// claim for an entity that has no such marker, and the day somebody adds one "for consistency",
/// this is the test that goes red first.
///
/// There is **no condition on `is_deleted` anywhere in this test**, and there could not be: the
/// column does not exist (CLAUDE rule 5). The three rows are one of each state, so "returns
/// everything" is distinguishable from "returns nothing" and from "returns only the pending one".
#[tokio::test]
async fn a_settled_notice_stays_visible_to_every_default_read() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "states@example.com").await;
    let repo =
        make_repo::<outbox_message::Entity>(&txn, common::actor_session(&user_id.to_string()));
    let pending = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the pending row inserts");
    let delivered = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the row to be delivered inserts");
    let buried = repo
        .add(new_message(user_id, instant(DUE_AT)))
        .await
        .expect("the row to be buried inserts");

    let mut settle = delivered.clone().into_active_model();
    settle.delivered_at = Set(Some(instant(DELIVERED_AT)));
    repo.update(settle).await.expect("the settle succeeds");
    let mut bury = buried.clone().into_active_model();
    bury.failed_at = Set(Some(instant(FAILED_AT)));
    repo.update(bury).await.expect("the bury succeeds");

    let settled_ids = [delivered.outbox_message_id, buried.outbox_message_id];
    for id in settled_ids {
        assert!(
            read_back(&repo, id).await.is_some(),
            "a default get_single must return the settled row {id}: delivered and undeliverable \
             are states, not deletions (§3)"
        );
        assert!(
            repo.any(
                Q::<outbox_message::Entity>::new()
                    .filter(outbox_message::Column::OutboxMessageId.eq(id))
            )
            .await
            .expect("the read succeeds"),
            "and a default any must find it"
        );
    }

    let all = repo
        .get_list(
            Q::<outbox_message::Entity>::new().order_asc(outbox_message::Column::OutboxMessageId),
        )
        .await
        .expect("the read succeeds");
    let ids: Vec<i64> = all.iter().map(|row| row.outbox_message_id).collect();
    assert_eq!(
        ids,
        vec![
            pending.outbox_message_id,
            delivered.outbox_message_id,
            buried.outbox_message_id
        ],
        "a default get_list must return all three states — the pending row the claim will take, \
         the delivered row the sweep will prune, and the undeliverable row nothing deletes"
    );

    let page = repo
        .get_data_table::<outbox_message::Model>(Q::<outbox_message::Entity>::new().page(0, 10))
        .await
        .expect("the paged read succeeds");
    assert_eq!(
        page.total_count, 3,
        "a default get_data_table must total all three: a total that excluded the settled rows \
         would hide from an operator exactly the rows they came looking for"
    );
    assert_eq!(
        repo.count(Q::<outbox_message::Entity>::new())
            .await
            .expect("the read succeeds"),
        3,
        "and a default count must count all three"
    );
}
