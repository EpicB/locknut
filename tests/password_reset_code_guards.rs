//! The migration-backed tests for the two `password_reset_code`-scoped guarded primitives
//! — `supersede_live_for_user` and `charge_attempt_and_consume_match` (D32, technical-spec
//! §4, §17).
//!
//! The sibling of `tests/refresh_token_consume.rs` and `tests/password_reset_code_repository.rs`,
//! on the exact same harness: the **real** migration set ([`Migrator::up`]) applied inside a
//! doomed transaction, so the statements run against the exact `password_reset_codes` table,
//! its `SMALLINT` `attempts`, its non-unique `ix_password_reset_codes_user_id`, and its
//! foreign key onto `users` that a deployment gets — the mitigation for SeaORM's lack of
//! compile-time SQL verification (D14). Every test opens its own rolled-back transaction;
//! Postgres has transactional DDL, so the tables and every row vanish on rollback
//! (testing.md [HARD], `tests/common`). This suite does not drive the assembled router, so
//! D26's private-schema exception does not apply and the transaction is the isolation.
//!
//! The repository is built with [`Repository::new`] over a [`DatabaseExecutor`] borrowing that
//! transaction — the same constructor `UnitOfWork::repository` uses in production, which is
//! how the service will reach these methods (each is on `C: ConnectionTrait`, so the body
//! under test here is the body that runs in the reset transaction).
//!
//! What each case pins:
//!
//! 1. `supersede_live_for_user` stamps **every un-consumed row of that owner and nothing
//!    else**: an already-consumed row keeps the instant it was actually redeemed (the
//!    `consumed_at IS NULL` arm), and another user's code is untouched (the `user_id` arm).
//! 2. A correct code returns its row with `consumed_at` stamped, leaves `attempts` alone, and
//!    is single-use: presenting the same correct code again returns `None`.
//! 3. A wrong code returns `None`, charges `attempts + 1` on **every** live row of that owner
//!    — the mitigation that makes two outstanding codes share one budget (§14 decision 4), so
//!    not coverage padding — and consumes exactly those the increment brings to the cap.
//! 4. An expired row is never matched, even when its own hash is presented, and a miss does
//!    not charge it: `expires_at > now` is proven not to be swallowed by `consumed_at IS NULL`.
//!
//! Two things this tier deliberately does not test. The **timing** property of the
//! constant-time comparison is unobservable from a test that talks to a database; its
//! correctness-as-an-equality is pinned by the unit tests beside `code_hash_matches` in
//! `src/infrastructure/persistence/repositories/repository.rs`. And the **concurrent** behaviour — Postgres EPQ re-evaluating a
//! guarded `WHERE` against the freshly-committed row, which is what makes two racing guesses
//! unable to both redeem or both spend one unit of budget — is Postgres's contract, not this
//! code's to re-verify (the reasoning `tests/refresh_token_consume.rs` gives for the same
//! omission). What is testable, and tested, is that our statements carry the guards at all.

mod common;

use chrono::{DateTime, Duration, Utc};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, DatabaseConnection, DatabaseExecutor, DatabaseTransaction,
    IntoActiveModel,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::{password_reset_code, user};
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository, RepositoryEntity};
use rust_backend::migrations::Migrator;

// === Harness ===================================================================

/// Connects, opens a doomed transaction, and applies the **real** migration set inside it.
/// The connection is returned so the caller keeps it alive for the transaction's whole life;
/// every test binds it to `_conn` and lets both drop, which rolls back.
async fn migrated() -> (DatabaseConnection, DatabaseTransaction) {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    Migrator::up(&txn, None)
        .await
        .expect("apply the real migration set inside the test transaction");
    (conn, txn)
}

/// A repository for `E` bound to `txn`, stamping writes as `session` — exactly as
/// `UnitOfWork::repository` hands out in production, so the transactional body is the one
/// under test.
fn make_repo<E: RepositoryEntity>(
    txn: &DatabaseTransaction,
    session: SessionContext,
) -> Repository<E, DatabaseExecutor<'_>> {
    Repository::new(DatabaseExecutor::from(txn), session)
}

/// A `users` `ActiveModel` with only the caller-supplied columns set. The primary key and the
/// audit / soft-delete columns are left unset, so the database assigns the key and the
/// repository stamps the audit (CLAUDE rule 6). Exists solely to give the code rows a parent
/// to satisfy `fk_password_reset_codes_user_id`.
fn new_user(email: &str) -> user::ActiveModel {
    user::ActiveModel {
        email: Set(email.to_owned()),
        // A syntactically-plausible Argon2id PHC string; this suite tests the guarded
        // statements, not hashing, so the value only round-trips as an opaque column.
        password_hash: Set(
            "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4"
                .to_owned(),
        ),
        full_name: Set("Code Owner".to_owned()),
        user_type: Set(UserRole::User),
        ..Default::default()
    }
}

/// A syntactically-plausible SHA-256 hex — 64 lowercase hex chars, left-padded from a short
/// hex `seed`. `code_hash` carries no unique index by design (technical-spec §2), so these
/// need not be unique; distinct seeds are used only so a test can tell rows apart.
fn code_hash(seed: &str) -> String {
    format!("{seed:0>64}")
}

/// A `password_reset_codes` `ActiveModel` for `user_id` with the given hash, expiry, and
/// already-charged attempt count.
///
/// The primary key, `consumed_at` (null while live), and the `created_*` audit are left unset,
/// so the database assigns the key and the repository stamps the audit. `attempts` is set
/// explicitly here — a fixture reaching a pre-charged state directly, because the production
/// path to it is the very method under test.
fn new_code(
    user_id: i64,
    hash: &str,
    expires_at: DateTime<Utc>,
    attempts: i16,
) -> password_reset_code::ActiveModel {
    password_reset_code::ActiveModel {
        user_id: Set(user_id),
        code_hash: Set(hash.to_owned()),
        expires_at: Set(expires_at),
        attempts: Set(attempts),
        ..Default::default()
    }
}

/// Inserts a parent `users` row and returns its assigned id, so the code repo has an owner to
/// address rows by and the FK is satisfied.
async fn insert_parent_user(txn: &DatabaseTransaction, email: &str) -> i64 {
    let users = make_repo::<user::Entity>(txn, common::anonymous_session());
    users
        .add(new_user(email))
        .await
        .expect("the parent user insert succeeds")
        .user_id
}

/// Every code row for `user_id`, oldest first, so a test can assert on the persisted state
/// rather than on what a method returned.
async fn codes_for(
    repo: &Repository<password_reset_code::Entity, DatabaseExecutor<'_>>,
    user_id: i64,
) -> Vec<password_reset_code::Model> {
    repo.get_list(
        Q::<password_reset_code::Entity>::new()
            .filter(password_reset_code::Column::UserId.eq(user_id))
            .order_asc(password_reset_code::Column::PasswordResetCodeId),
    )
    .await
    .expect("the read-back succeeds")
}

// === Case 1: supersede kills that owner's un-consumed rows, and only those =======

#[tokio::test]
async fn supersede_kills_only_that_users_unconsumed_codes() {
    let (_conn, txn) = migrated().await;
    let owner = insert_parent_user(&txn, "supersede-owner@example.com").await;
    let stranger = insert_parent_user(&txn, "supersede-stranger@example.com").await;
    let repo = make_repo::<password_reset_code::Entity>(&txn, common::anonymous_session());

    let future = Utc::now() + Duration::minutes(15);

    // Two live codes for the owner — the two-outstanding-codes state technical-spec §14
    // decision 3 admits under concurrency.
    let live_one = repo
        .add(new_code(owner, &code_hash("11ve1"), future, 0))
        .await
        .expect("the first live code insert succeeds");
    let live_two = repo
        .add(new_code(owner, &code_hash("11ve2"), future, 0))
        .await
        .expect("the second live code insert succeeds");

    // One already redeemed, an hour ago. The `consumed_at IS NULL` arm must leave this
    // instant alone: re-stamping it would overwrite the record of when the code was actually
    // used.
    let redeemed_at = Utc::now() - Duration::hours(1);
    let mut already = repo
        .add(new_code(owner, &code_hash("d0ne"), future, 0))
        .await
        .expect("the third code insert succeeds")
        .into_active_model();
    already.consumed_at = Set(Some(redeemed_at));
    let already = repo
        .update(already)
        .await
        .expect("marking the third code consumed succeeds");

    // One expired but never redeemed. The statement's predicate has no `expires_at` arm by
    // design (it is dead either way), so this row *is* stamped and *is* counted — pinned here
    // so the count's meaning is unambiguous: rows killed, not codes that were still usable.
    let expired = repo
        .add(new_code(
            owner,
            &code_hash("01d"),
            Utc::now() - Duration::minutes(1),
            0,
        ))
        .await
        .expect("the expired code insert succeeds");

    // And one live code belonging to somebody else, which nothing here may touch.
    let other = repo
        .add(new_code(stranger, &code_hash("07her"), future, 0))
        .await
        .expect("the stranger's code insert succeeds");

    let killed = repo
        .supersede_live_for_user(owner)
        .await
        .expect("the supersede statement runs");

    assert_eq!(
        killed, 3,
        "both live codes and the expired-but-unconsumed one were killed; the already-consumed \
         one was not"
    );

    let owned = codes_for(&repo, owner).await;
    assert_eq!(
        owned.len(),
        4,
        "supersession kills rows, it does not remove them"
    );
    let by_id = |id: i64| {
        owned
            .iter()
            .find(|row| row.password_reset_code_id == id)
            .expect("the row is still present")
    };
    assert!(
        by_id(live_one.password_reset_code_id).consumed_at.is_some(),
        "the first live code is dead"
    );
    assert!(
        by_id(live_two.password_reset_code_id).consumed_at.is_some(),
        "the second live code is dead"
    );
    assert!(
        by_id(expired.password_reset_code_id).consumed_at.is_some(),
        "the expired-but-unconsumed code is dead too"
    );
    assert_eq!(
        by_id(already.password_reset_code_id).consumed_at,
        already.consumed_at,
        "an already-consumed row keeps the instant it was actually redeemed"
    );

    let stranger_rows = codes_for(&repo, stranger).await;
    assert_eq!(stranger_rows.len(), 1);
    assert_eq!(
        stranger_rows[0].password_reset_code_id,
        other.password_reset_code_id
    );
    assert!(
        stranger_rows[0].consumed_at.is_none(),
        "another user's live code is untouched — the statement is scoped by user_id"
    );
}

// === Case 2: a correct code is returned, consumed, and single-use ===============

#[tokio::test]
async fn a_correct_code_is_returned_and_consumed_once() {
    let (_conn, txn) = migrated().await;
    let owner = insert_parent_user(&txn, "correct-owner@example.com").await;
    let repo = make_repo::<password_reset_code::Entity>(&txn, common::anonymous_session());

    let future = Utc::now() + Duration::minutes(15);
    let right = code_hash("c0rrec7");
    // A second live code with a different hash, so the match has to be selected rather than
    // assumed: the loop compares every row.
    let decoy = repo
        .add(new_code(owner, &code_hash("dec0y"), future, 0))
        .await
        .expect("the decoy insert succeeds");
    let issued = repo
        .add(new_code(owner, &right, future, 0))
        .await
        .expect("the correct code insert succeeds");

    let before = Utc::now();
    let redeemed = repo
        .charge_attempt_and_consume_match(owner, &right, 5)
        .await
        .expect("the presentation runs")
        .expect("a live code matching the presented hash is redeemed");

    assert_eq!(
        redeemed.password_reset_code_id, issued.password_reset_code_id,
        "the row returned is the one whose hash was presented"
    );
    assert_eq!(
        redeemed.user_id, owner,
        "the returned row carries its owner, which the caller stamps the password write with"
    );
    let stamped = redeemed
        .consumed_at
        .expect("the guarded redeem stamps consumed_at when it fires");
    // A wide tolerance: the round-tripped value is truncated to TIMESTAMPTZ microseconds (the
    // note in tests/refresh_token_repository.rs).
    assert!((stamped - before).num_seconds().abs() < 60);
    assert_eq!(
        redeemed.attempts, 0,
        "a success charges no budget — only a miss does"
    );

    // Single-use: the same correct hash, presented again, finds no live row. This is the
    // sequential discriminator for the guarded `WHERE`; the caller maps it to the same opaque
    // 401 a wrong code gets.
    assert!(
        repo.charge_attempt_and_consume_match(owner, &right, 5)
            .await
            .expect("the second presentation runs")
            .is_none(),
        "a consumed code cannot be redeemed twice"
    );

    // And the second presentation, being a miss, charged the *decoy* — which is still live —
    // rather than the consumed row.
    let rows = codes_for(&repo, owner).await;
    let decoy_row = rows
        .iter()
        .find(|row| row.password_reset_code_id == decoy.password_reset_code_id)
        .expect("the decoy is still present");
    assert_eq!(
        decoy_row.attempts, 1,
        "the failed second presentation charged the still-live decoy"
    );
    let consumed_row = rows
        .iter()
        .find(|row| row.password_reset_code_id == issued.password_reset_code_id)
        .expect("the redeemed row is still present");
    assert_eq!(
        consumed_row.attempts, 0,
        "a dead row is outside the charge's liveness predicate"
    );
}

// === Case 3: a wrong code charges every live row and kills those at the cap ======

#[tokio::test]
async fn a_wrong_code_charges_every_live_row_and_consumes_those_at_the_cap() {
    let (_conn, txn) = migrated().await;
    let owner = insert_parent_user(&txn, "wrong-owner@example.com").await;
    let stranger = insert_parent_user(&txn, "wrong-stranger@example.com").await;
    let repo = make_repo::<password_reset_code::Entity>(&txn, common::anonymous_session());

    let future = Utc::now() + Duration::minutes(15);
    let cap: u32 = 5;

    // Two live codes for one owner: one untouched, one already one guess short of the cap.
    // Charging *both* is the mitigation that makes technical-spec §14 decision 3's
    // two-live-codes residue harmless — N codes share one budget of `cap` instead of buying
    // N of them — so this assertion is load-bearing, not padding (§15).
    let fresh = repo
        .add(new_code(owner, &code_hash("fre5h"), future, 0))
        .await
        .expect("the fresh code insert succeeds");
    let nearly_spent = repo
        .add(new_code(owner, &code_hash("5pen7"), future, 4))
        .await
        .expect("the nearly-spent code insert succeeds");
    let other = repo
        .add(new_code(stranger, &code_hash("07her"), future, 0))
        .await
        .expect("the stranger's code insert succeeds");

    let outcome = repo
        .charge_attempt_and_consume_match(owner, &code_hash("wr0ng"), cap)
        .await
        .expect("the presentation runs");
    assert!(
        outcome.is_none(),
        "a hash matching no live row is not a redemption"
    );

    let rows = codes_for(&repo, owner).await;
    let by_id = |id: i64| {
        rows.iter()
            .find(|row| row.password_reset_code_id == id)
            .expect("the row is still present")
    };

    let fresh_row = by_id(fresh.password_reset_code_id);
    assert_eq!(
        fresh_row.attempts, 1,
        "every live row is charged, including the one nowhere near the cap"
    );
    assert!(
        fresh_row.consumed_at.is_none(),
        "a row under the cap stays live — the cap kills, a charge alone does not"
    );

    let spent_row = by_id(nearly_spent.password_reset_code_id);
    assert_eq!(
        spent_row.attempts,
        i16::try_from(cap).expect("the cap fits a SMALLINT"),
        "the row one guess short of the cap reaches it"
    );
    assert!(
        spent_row.consumed_at.is_some(),
        "reaching the cap consumes the row in the same statement that charged it, so a \
         concurrent presentation of the correct code cannot redeem a spent budget"
    );

    let stranger_rows = codes_for(&repo, stranger).await;
    assert_eq!(
        stranger_rows[0].password_reset_code_id,
        other.password_reset_code_id
    );
    assert_eq!(
        stranger_rows[0].attempts, 0,
        "a failed guess at one account charges no other account's budget"
    );
    assert!(
        stranger_rows[0].consumed_at.is_none(),
        "and kills nothing of theirs"
    );

    // The correct code is now refused, because the budget it shared is spent — the criterion
    // technical-spec §17 names as one of the four easiest to leave out.
    assert!(
        repo.charge_attempt_and_consume_match(owner, &code_hash("5pen7"), cap)
            .await
            .expect("the follow-up presentation runs")
            .is_none(),
        "a correct code whose budget was spent is refused"
    );
}

// === Case 4: an expired row is never matched and never charged ===================

#[tokio::test]
async fn an_expired_code_is_never_matched_and_not_charged() {
    let (_conn, txn) = migrated().await;
    let owner = insert_parent_user(&txn, "expired-owner@example.com").await;
    let repo = make_repo::<password_reset_code::Entity>(&txn, common::anonymous_session());

    // Expired a minute ago and never redeemed: `consumed_at` is null, so only the
    // `expires_at > now` arm of the liveness predicate can reject it.
    let hash = code_hash("exp1red");
    let expired = repo
        .add(new_code(owner, &hash, Utc::now() - Duration::minutes(1), 0))
        .await
        .expect("the expired code insert succeeds");

    // Its own, correct hash — and it must still be refused.
    assert!(
        repo.charge_attempt_and_consume_match(owner, &hash, 5)
            .await
            .expect("the presentation runs")
            .is_none(),
        "an expired code is not matched even by its own hash"
    );

    let rows = codes_for(&repo, owner).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.password_reset_code_id, expired.password_reset_code_id);
    assert!(
        row.consumed_at.is_none(),
        "a refused presentation leaves consumed_at untouched, so a row cannot be burned by a \
         guess that never had a chance of matching it"
    );
    assert_eq!(
        row.attempts, 0,
        "an expired row is outside the charge's liveness predicate, so the miss cost nothing"
    );
}
