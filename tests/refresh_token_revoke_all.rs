//! The migration-backed test for `Repository::revoke_all_for_user` (D32, technical-spec §4;
//! spec.md's "every refresh token the account holds is revoked" criterion).
//!
//! The sibling of `tests/refresh_token_consume.rs`, on the same harness: the **real**
//! migration set ([`Migrator::up`]) applied inside a doomed transaction, so the statement runs
//! against the exact `refresh_tokens` table and the `ix_refresh_tokens_user_id` index the
//! authentication slice laid down "for revoke-all-for-a-user, which this slice does not yet
//! expose" — this is that payoff (D14: SeaORM has no compile-time SQL verification, so the
//! real schema is the check). Every test opens its own rolled-back transaction; Postgres has
//! transactional DDL, so the tables and every row vanish on rollback (testing.md [HARD]).
//!
//! What the two cases pin, which is the whole of the method's contract:
//!
//! 1. The `user_id` arm and the `consumed_at IS NULL` arm both bind: only the named user's
//!    un-consumed tokens are stamped, another account's session survives, and a token already
//!    redeemed keeps the instant it was actually redeemed rather than being re-stamped.
//! 2. The returned count is the number of rows the statement actually stamped — the value the
//!    reset service logs, so an off-by-one there would misreport how many sessions a password
//!    reset ended.
//!
//! A second call returning zero is asserted in case 1 as well: revocation is idempotent, which
//! matters because the reset flow is the only caller and a retried request must not report a
//! second batch of killed sessions.

mod common;

use chrono::{Duration, Utc};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, DatabaseConnection, DatabaseExecutor, DatabaseTransaction,
    IntoActiveModel,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::{refresh_token, user};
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
/// repository stamps the audit (CLAUDE rule 6). Exists solely to give the token rows a parent
/// to satisfy `fk_refresh_tokens_user_id`.
fn new_user(email: &str) -> user::ActiveModel {
    user::ActiveModel {
        email: Set(email.to_owned()),
        // A syntactically-plausible Argon2id PHC string; this suite tests one UPDATE's
        // predicate, not hashing, so the value only round-trips as an opaque column.
        password_hash: Set(
            "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4"
                .to_owned(),
        ),
        full_name: Set("Token Owner".to_owned()),
        user_type: Set(UserRole::User),
        ..Default::default()
    }
}

/// A syntactically-plausible SHA-256 hex — 64 lowercase hex chars, left-padded from a short
/// hex `seed`. `token_hash` is uniquely indexed, so the seeds within a test are distinct.
fn token_hash(seed: &str) -> String {
    format!("{seed:0>64}")
}

/// A `refresh_tokens` `ActiveModel` for `user_id` with the given hash and expiry. The primary
/// key, `consumed_at` (null while live), and the `created_*` audit are left unset.
fn new_token(
    user_id: i64,
    hash: &str,
    expires_at: chrono::DateTime<Utc>,
) -> refresh_token::ActiveModel {
    refresh_token::ActiveModel {
        token_hash: Set(hash.to_owned()),
        user_id: Set(user_id),
        expires_at: Set(expires_at),
        ..Default::default()
    }
}

/// Inserts a parent `users` row and returns its assigned id, so the token rows have an owner
/// to be addressed by and the FK is satisfied.
async fn insert_parent_user(txn: &DatabaseTransaction, email: &str) -> i64 {
    let users = make_repo::<user::Entity>(txn, common::anonymous_session());
    users
        .add(new_user(email))
        .await
        .expect("the parent user insert succeeds")
        .user_id
}

/// The row behind `hash`, read back so a test asserts on persisted state rather than on what a
/// method returned.
async fn token_by_hash(
    repo: &Repository<refresh_token::Entity, DatabaseExecutor<'_>>,
    hash: &str,
) -> refresh_token::Model {
    repo.get_single(
        Q::<refresh_token::Entity>::new().filter(refresh_token::Column::TokenHash.eq(hash)),
    )
    .await
    .expect("the read succeeds")
    .expect("the token is still present")
}

// === Case 1: only that user's un-consumed tokens are revoked =====================

#[tokio::test]
async fn revoking_kills_only_that_users_live_tokens() {
    let (_conn, txn) = migrated().await;
    let owner = insert_parent_user(&txn, "revoke-owner@example.com").await;
    let stranger = insert_parent_user(&txn, "revoke-stranger@example.com").await;
    let repo = make_repo::<refresh_token::Entity>(&txn, common::anonymous_session());

    let future = Utc::now() + Duration::days(30);

    // Two live sessions for the owner — the multi-device case that makes revoke-all worth
    // having at all.
    let phone = token_hash("ph0ne");
    let laptop = token_hash("1ap70p");
    repo.add(new_token(owner, &phone, future))
        .await
        .expect("the first live token insert succeeds");
    repo.add(new_token(owner, &laptop, future))
        .await
        .expect("the second live token insert succeeds");

    // One the owner already rotated away an hour ago. The `consumed_at IS NULL` arm must
    // leave that instant alone — re-stamping it would destroy the record of when the token was
    // actually redeemed, which is the only evidence a replay investigation has.
    let rotated = token_hash("r07a7ed");
    repo.add(new_token(owner, &rotated, future))
        .await
        .expect("the rotated token insert succeeds");
    let rotated_at = Utc::now() - Duration::hours(1);
    let mut already = token_by_hash(&repo, &rotated).await.into_active_model();
    already.consumed_at = Set(Some(rotated_at));
    let already = repo
        .update(already)
        .await
        .expect("marking the rotated token consumed succeeds");

    // Somebody else's live session, which a reset on this account may not end.
    let other = token_hash("07her");
    repo.add(new_token(stranger, &other, future))
        .await
        .expect("the stranger's token insert succeeds");

    let revoked = repo
        .revoke_all_for_user(owner)
        .await
        .expect("the revoke statement runs");

    assert_eq!(
        revoked, 2,
        "both live tokens were revoked; the already-consumed one was not counted again"
    );

    assert!(
        token_by_hash(&repo, &phone).await.consumed_at.is_some(),
        "the phone session is dead"
    );
    assert!(
        token_by_hash(&repo, &laptop).await.consumed_at.is_some(),
        "the laptop session is dead"
    );
    assert_eq!(
        token_by_hash(&repo, &rotated).await.consumed_at,
        already.consumed_at,
        "an already-consumed token keeps the instant it was actually redeemed"
    );
    assert!(
        token_by_hash(&repo, &other).await.consumed_at.is_none(),
        "another account's session survives — the statement is scoped by user_id"
    );

    // Idempotent: nothing is left un-consumed, so a retried reset reports no second batch.
    assert_eq!(
        repo.revoke_all_for_user(owner)
            .await
            .expect("the second revoke runs"),
        0,
        "revoking twice kills nothing the second time"
    );
}

// === Case 2: the count is the number of rows actually stamped ====================

#[tokio::test]
async fn the_returned_count_is_the_number_of_rows_stamped() {
    let (_conn, txn) = migrated().await;
    let owner = insert_parent_user(&txn, "revoke-count@example.com").await;
    let repo = make_repo::<refresh_token::Entity>(&txn, common::anonymous_session());

    // A user with no tokens at all: the count is zero, not an error — a reset for an account
    // that never logged in is an ordinary success.
    assert_eq!(
        repo.revoke_all_for_user(owner)
            .await
            .expect("the revoke over no rows runs"),
        0,
        "an account with no sessions revokes nothing"
    );

    // An expired-but-un-consumed token *is* stamped and *is* counted: the predicate has no
    // `expires_at` arm, because a token dead by time is dead either way and leaving it
    // un-stamped would make the count depend on the clock.
    repo.add(new_token(
        owner,
        &token_hash("exp1red"),
        Utc::now() - Duration::hours(1),
    ))
    .await
    .expect("the expired token insert succeeds");
    repo.add(new_token(
        owner,
        &token_hash("11ve"),
        Utc::now() + Duration::days(30),
    ))
    .await
    .expect("the live token insert succeeds");

    assert_eq!(
        repo.revoke_all_for_user(owner)
            .await
            .expect("the revoke runs"),
        2,
        "the count is rows stamped — every un-consumed row, expired or not"
    );
}
