//! The migration-backed guard-predicate test for `Repository::consume_if_live`
//! (D25, technical-spec §8; spec.md refresh acceptance criteria, lines ~101–106).
//!
//! The sibling of `tests/refresh_token_repository.rs`, on the exact same harness: the
//! **real** migration set ([`Migrator::up`]) applied inside a doomed transaction, so the
//! guarded consume is exercised against the exact `refresh_tokens` table and its unique
//! index on `token_hash` a deployment gets — the mitigation for SeaORM's lack of
//! compile-time SQL verification (D14). Every test opens its own rolled-back transaction;
//! Postgres has transactional DDL, so the tables and every row vanish on rollback
//! (testing.md, `tests/common`).
//!
//! This suite pins the one thing that fails if the `WHERE` guard is wrong — the liveness
//! predicate `consumed_at IS NULL AND expires_at > now`, keyed by `token_hash`:
//!
//! 1. Consuming a live token fires once and returns the row, carrying the owning `user_id`
//!    the AuthService stamps the replacement token with, and a now-stamped `consumed_at`.
//! 2. A **second** consume of the same hash returns `None` — the already-consumed row no
//!    longer satisfies `consumed_at IS NULL`. This is the sequential-replay discriminator
//!    the refresh path maps to 401 `INVALID_REFRESH_TOKEN`.
//! 3. An **expired** token (`expires_at` in the past, `consumed_at` still null) returns
//!    `None` and is left un-stamped — the guard's `expires_at > now` arm, proven not to be
//!    swallowed by the `consumed_at IS NULL` arm.
//! 4. An **unknown** hash returns `None` — the guard matches no row at all.
//!
//! A true two-connection concurrency test is deliberately omitted: the EPQ re-evaluation
//! that makes the *concurrent* loser match zero rows is Postgres's contract, not this
//! code's to re-verify (D25). What this suite proves is that our statement carries the
//! guard in the first place, which is what the sequential cases above discriminate.

mod common;

use chrono::{Duration, Utc};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, DatabaseConnection, DatabaseExecutor, DatabaseTransaction,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::{refresh_token, user};
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository, RepositoryEntity};
use rust_backend::migrations::Migrator;

// === Harness ===================================================================

/// Connects, opens a doomed transaction, and applies the **real** migration set inside
/// it. The connection is returned so the caller keeps it alive for the transaction's whole
/// life; every test binds it to `_conn` and lets both drop, which rolls back.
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

/// A `users` `ActiveModel` with only the caller-supplied columns set. The primary key and
/// the audit / soft-delete columns are left unset, so the database assigns the key and the
/// repository stamps the audit (CLAUDE rule 6). Exists solely to give the token rows a
/// parent to satisfy `fk_refresh_tokens_user_id`.
fn new_user(email: &str) -> user::ActiveModel {
    user::ActiveModel {
        email: Set(email.to_owned()),
        // A syntactically-plausible Argon2id PHC string; this suite tests the consume
        // guard, not hashing, so the value only has to round-trip as an opaque TEXT column.
        password_hash: Set(
            "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4"
                .to_owned(),
        ),
        full_name: Set("Token Owner".to_owned()),
        user_type: Set(UserRole::User),
        ..Default::default()
    }
}

/// A syntactically-plausible SHA-256 hex — 64 lowercase hex chars, left-padded from a
/// short hex `seed` so each call is distinct. This suite tests the guard, not hashing, so
/// the value only has to be a valid `VARCHAR(64)` and unique within a test.
fn token_hash(seed: &str) -> String {
    format!("{seed:0>64}")
}

/// A `refresh_tokens` `ActiveModel` for `user_id` with the given hash and expiry. The
/// primary key, `consumed_at` (null until redeemed), and the `created_*` audit are left
/// unset, so the database assigns the key and the repository stamps the audit.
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

/// Inserts a parent `users` row and returns its assigned id, so the token repo can stamp
/// `created_by` from a `for_actor(user_id)` session and the FK is satisfied.
async fn insert_parent_user(txn: &DatabaseTransaction, email: &str) -> i64 {
    let users = make_repo::<user::Entity>(txn, common::anonymous_session());
    users
        .add(new_user(email))
        .await
        .expect("the parent user insert succeeds")
        .user_id
}

// === Case 1: a live token is consumed once and returns the owning row ===========

#[tokio::test]
async fn consuming_a_live_token_fires_once_and_returns_the_owning_row() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "consume1@example.com").await;
    let repo =
        make_repo::<refresh_token::Entity>(&txn, common::actor_session(&user_id.to_string()));

    let hash = token_hash("11ve");
    repo.add(new_token(user_id, &hash, Utc::now() + Duration::days(30)))
        .await
        .expect("the live token insert succeeds");

    let before = Utc::now();
    let consumed = repo
        .consume_if_live(&hash)
        .await
        .expect("the guarded consume runs")
        .expect("a live token is consumed and its row returned");

    // The returned row carries the owning user (what the caller stamps the replacement
    // token's created_by with) and a now-stamped consumed_at.
    assert_eq!(consumed.token_hash, hash);
    assert_eq!(
        consumed.user_id, user_id,
        "the returned row carries the owning user_id"
    );
    let stamped = consumed
        .consumed_at
        .expect("the guard stamps consumed_at when it fires");
    // Stamped at ~now — a wide tolerance because the round-tripped value is truncated to
    // TIMESTAMPTZ microseconds (the note in tests/refresh_token_repository.rs).
    assert!((stamped - before).num_seconds().abs() < 60);
}

// === Case 2: a second consume of the same hash returns None =====================

#[tokio::test]
async fn a_second_consume_of_the_same_hash_returns_none() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "consume2@example.com").await;
    let repo =
        make_repo::<refresh_token::Entity>(&txn, common::actor_session(&user_id.to_string()));

    let hash = token_hash("5pe27");
    repo.add(new_token(user_id, &hash, Utc::now() + Duration::days(30)))
        .await
        .expect("the token insert succeeds");

    // First redemption fires.
    assert!(
        repo.consume_if_live(&hash)
            .await
            .expect("the first consume runs")
            .is_some(),
        "the first consume of a live token fires"
    );

    // The replay: the row now fails `consumed_at IS NULL`, so the guard matches nothing.
    // This is the sequential-replay discriminator the refresh path maps to 401.
    assert!(
        repo.consume_if_live(&hash)
            .await
            .expect("the second consume runs")
            .is_none(),
        "a second consume of an already-consumed hash returns None"
    );
}

// === Case 3: an expired token is not consumed and is left un-stamped ============

#[tokio::test]
async fn an_expired_token_is_not_consumed_and_returns_none() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "consume3@example.com").await;
    let repo =
        make_repo::<refresh_token::Entity>(&txn, common::actor_session(&user_id.to_string()));

    // Expired an hour ago, and never redeemed: consumed_at is null but expires_at is past,
    // so only the guard's `expires_at > now` arm can reject it.
    let hash = token_hash("dead");
    repo.add(new_token(user_id, &hash, Utc::now() - Duration::hours(1)))
        .await
        .expect("the expired token insert succeeds");

    assert!(
        repo.consume_if_live(&hash)
            .await
            .expect("the guarded consume runs")
            .is_none(),
        "an expired token returns None even though consumed_at is null"
    );

    // And the guard did not stamp it: a rejected consume must leave consumed_at null, or a
    // later fix that made the token live again would find it already burned.
    let row = repo
        .get_single(
            Q::<refresh_token::Entity>::new().filter(refresh_token::Column::TokenHash.eq(&hash)),
        )
        .await
        .expect("the read succeeds")
        .expect("the expired token is still present");
    assert!(
        row.consumed_at.is_none(),
        "a rejected consume leaves consumed_at untouched"
    );
}

// === Case 4: an unknown hash returns None =======================================

#[tokio::test]
async fn an_unknown_hash_returns_none() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "consume4@example.com").await;
    let repo =
        make_repo::<refresh_token::Entity>(&txn, common::actor_session(&user_id.to_string()));

    // No token with this hash was ever inserted: the guard matches no row at all.
    assert!(
        repo.consume_if_live(&token_hash("ab5e27"))
            .await
            .expect("the guarded consume runs")
            .is_none(),
        "an unknown hash returns None"
    );
}
