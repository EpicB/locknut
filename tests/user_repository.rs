//! The migration-backed round-trip for the `user` entity (tasks.md, data layer box 3;
//! technical-spec §17 [HARD]).
//!
//! Unlike `tests/repository.rs`, whose fixtures build their schema with
//! `create_fixture_tables`, this suite runs the **real** migration set
//! ([`Migrator::up`]) inside the doomed transaction, so the `user` entity is exercised
//! against the exact `users` table and partial unique index a deployment gets — the
//! specific mitigation for SeaORM's lack of compile-time SQL verification (D14). Every
//! test opens its own rolled-back transaction, applies the migrations inside it, and
//! lets both drop; Postgres has transactional DDL, so the `users` table and its index
//! vanish on rollback with the rows written against them (testing.md, `tests/common`).
//!
//! Repositories are built with [`Repository::new`] over a [`DatabaseExecutor`] borrowing
//! that transaction — the same constructor `UnitOfWork::repository` uses in production,
//! and the same one `tests/repository.rs` uses — so the body under test is the real one
//! and every write stays inside the transaction. A [`RepositoryFactory`] cannot serve
//! here: it owns a pooled `DatabaseConnection`, which is a different connection from the
//! one the migration ran on, so a factory-built repository would not see this
//! transaction's schema and its writes would escape the rollback.
//!
//! Five cases — one per box requirement, plus the database half of D27:
//! 1. `add` then `get_single` round-trips a user, including the type-safe `user_type` and
//!    the repository-stamped `created_on` / `created_by`.
//! 2. A second live row with the same email surfaces the partial unique index as a
//!    **distinguishable** `DbErr` — the pattern the AuthService box maps to 409.
//! 3. A second live row differing from the first *only in case* surfaces the same
//!    violation, because `ux_users_email_active` is keyed on `lower("email")` (D27). This
//!    is the half of that decision the DTO layer cannot deliver, so it is asserted here,
//!    against writes that never crossed an HTTP boundary.
//! 4. A soft-deleted user falls out of the default reads and returns only under
//!    `.include_deleted()` (D16), with no hand-written `is_deleted` anywhere.
//! 5. `bump_session_version` adds one in the database, stamps the update from the session's
//!    actor, and moves no other account (D108; spec 2026-11-23-session-revocation §11).

mod common;

use chrono::Utc;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, DatabaseConnection, DatabaseExecutor, DatabaseTransaction,
    IntoActiveModel, SqlErr,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::user;
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::error::AppError;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository, RepositoryEntity};
use rust_backend::migrations::Migrator;

// === Harness ===================================================================

/// Connects, opens a doomed transaction, and applies the **real** migration set inside
/// it. The connection is returned alongside the transaction so the caller keeps it alive
/// for the transaction's whole life; every test binds it to `_conn` and lets both drop,
/// which rolls the transaction back (no teardown, no commit).
async fn migrated() -> (DatabaseConnection, DatabaseTransaction) {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    Migrator::up(&txn, None)
        .await
        .expect("apply the real migration set inside the test transaction");
    (conn, txn)
}

/// A repository for `E` bound to `txn`, stamping writes as `session` — exactly as
/// `UnitOfWork::repository` hands out in production, and as `tests/repository.rs` builds
/// it, so the transactional body is the one under test.
fn make_repo<E: RepositoryEntity>(
    txn: &DatabaseTransaction,
    session: SessionContext,
) -> Repository<E, DatabaseExecutor<'_>> {
    Repository::new(DatabaseExecutor::from(txn), session)
}

/// A `users` `ActiveModel` with only the caller-supplied columns set. The primary key,
/// the audit columns (`created_*` / `updated_*`), and the soft-delete columns are left
/// unset, so the database assigns the key and the repository stamps the audit — never
/// this helper (CLAUDE rule 6).
fn new_user(email: &str, full_name: &str) -> user::ActiveModel {
    user::ActiveModel {
        email: Set(email.to_owned()),
        // A syntactically-plausible Argon2id PHC string; this suite tests persistence,
        // not hashing, so the value only has to round-trip as an opaque TEXT column.
        password_hash: Set(
            "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4"
                .to_owned(),
        ),
        full_name: Set(full_name.to_owned()),
        user_type: Set(UserRole::User),
        ..Default::default()
    }
}

// === Case 1: add -> get_single round-trips, with repository-stamped audit =======

#[tokio::test]
async fn add_then_get_single_round_trips_a_user_including_role_and_stamped_audit() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<user::Entity>(&txn, common::actor_session("42"));

    let created = repo
        .add(new_user("alice@example.com", "Alice Example"))
        .await
        .expect("the insert succeeds against the real users table");
    let now = Utc::now();

    // The repository, not the caller, produced these: the database assigned the
    // BIGSERIAL key, and `add` stamped creation audit from the session actor ("42").
    assert!(created.user_id > 0, "the database assigned a surrogate key");
    assert_eq!(created.created_by, "42");
    // Stamped to ~now within a wide tolerance, not `>= before`: the round-tripped value
    // is truncated to TIMESTAMPTZ microseconds, so a strict ordering against a
    // nanosecond instant is flaky (the note in tests/repository.rs).
    assert!((now - created.created_on).num_seconds().abs() < 60);
    assert!(!created.is_deleted, "a fresh row is live");
    assert!(created.updated_on.is_none(), "no update has happened yet");

    let found = repo
        .get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(created.user_id)))
        .await
        .expect("the read succeeds")
        .expect("the just-inserted user round-trips");

    assert_eq!(found.email, "alice@example.com");
    assert_eq!(found.full_name, "Alice Example");
    assert_eq!(found.password_hash, created.password_hash);
    // The SMALLINT column decodes back to the type-safe enum, not a bare integer — the
    // DeriveActiveEnum mapping is what the entity buys (technical-spec §3).
    assert_eq!(found.user_type, UserRole::User);
    assert_eq!(found.created_by, "42");
    assert_eq!(found.created_on, created.created_on);
    assert_eq!(
        found.session_version, 0,
        "a new account starts at the column's default"
    );
}

// === Case 2: the unique-violation backstop, made distinguishable (§15) ==========

#[tokio::test]
async fn a_second_live_user_with_the_same_email_is_a_distinguishable_unique_violation() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<user::Entity>(&txn, common::actor_session("42"));

    repo.add(new_user("dup@example.com", "First"))
        .await
        .expect("the first insert succeeds");

    let error = repo
        .add(new_user("dup@example.com", "Second"))
        .await
        .expect_err("a second live row with the same email violates the partial unique index");

    // WHY THIS SHAPE MATTERS (technical-spec §15): the AuthService box must map *this*
    // specific violation to 409 EMAIL_EXISTS and every other DbErr to a coarse 500. So
    // this test proves the violation is both provokable and *distinguishable*.
    //
    // HOW IT IS DETECTED — the pattern the later mapping will reuse:
    //   1. `Repository::add` surfaces it as `AppError::Database(DbErr)` (via `#[from]`).
    //   2. Postgres reports SQLSTATE 23505; SeaORM classifies that through
    //      `DbErr::sql_err()` into `SqlErr::UniqueConstraintViolation(message)`
    //      (sea-orm 2.0 error.rs matches "23505" on the PgDatabaseError code).
    //   3. The driver's message names the offending index, `ux_users_email_active`,
    //      which is how an email collision is told apart from any *other* unique
    //      constraint the table might grow later.
    let AppError::Database(db_err) = error else {
        panic!("a unique violation must surface as AppError::Database, got {error:?}");
    };

    match db_err.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(message)) => {
            assert!(
                message.contains("ux_users_email_active"),
                "the violation must name the partial email index so the service can map \
                 it to EMAIL_EXISTS rather than a generic 500: {message}"
            );
        }
        other => panic!(
            "expected a unique-constraint violation (SQLSTATE 23505), got {other:?}; \
             the AuthService mapping depends on this classification"
        ),
    }
}

// === Case 3: two casings of one address are one address (D27) ===================

#[tokio::test]
async fn a_second_live_user_whose_email_differs_only_in_case_is_a_unique_violation() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<user::Entity>(&txn, common::actor_session("42"));

    repo.add(new_user("case@example.com", "First"))
        .await
        .expect("the first insert succeeds");

    let error = repo
        .add(new_user("CASE@Example.COM", "Second"))
        .await
        .expect_err(
            "a second live row differing only in case violates the functional unique index",
        );

    // WHY THIS TEST EXISTS SEPARATELY FROM `tests/auth.rs` (D27): canonicalisation has two
    // independent halves, and each has to hold on its own. The DTO half — `canonical_email`
    // on `RegisterRequest` — is exercised through the router; *this* is the database half,
    // and it deliberately never goes near a request body. Both `ActiveModel`s below are
    // built by hand and written straight through the repository, exactly as an importer or
    // a psql session would, so the only thing that can refuse the second insert is
    // `ux_users_email_active` being keyed on `lower("email")`. Revert
    // `m20260726_000003_canonical_lowercase_email` while leaving the DTO change in place
    // and every test in `tests/auth.rs` still passes; this one goes red.
    //
    // The classification assertion is case 2's, unchanged and for the same reason: the
    // service maps this specific violation to 409 EMAIL_EXISTS and everything else to a
    // coarse 500, so the index name has to survive re-keying. The migration preserved it
    // on purpose — only the key moved.
    let AppError::Database(db_err) = error else {
        panic!("a unique violation must surface as AppError::Database, got {error:?}");
    };

    match db_err.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(message)) => {
            assert!(
                message.contains("ux_users_email_active"),
                "a case-only collision must violate the *same* index a same-spelling one \
                 does, so the service maps it to EMAIL_EXISTS rather than a generic 500: \
                 {message}"
            );
        }
        other => panic!(
            "expected a unique-constraint violation (SQLSTATE 23505), got {other:?}; two \
             casings of one address must be one address to the database"
        ),
    }
}

// === Case 4: soft-delete filtering is unconditional (D16) =======================

#[tokio::test]
async fn a_soft_deleted_user_leaves_the_default_reads_but_returns_under_include_deleted() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<user::Entity>(&txn, common::actor_session("42"));

    let created = repo
        .add(new_user("gone@example.com", "Gone Soon"))
        .await
        .expect("the insert succeeds");
    let id = created.user_id;

    // Soft delete through the repository (hard = false). No hand-written `is_deleted`
    // condition appears anywhere in this test — that is the whole point of D16.
    let affected = repo
        .delete(created.into_active_model(), false)
        .await
        .expect("the soft delete succeeds");
    assert!(affected, "the soft delete affected the row");

    // The default reads drop it — the gap the C# `GetSingle` left open, closed here.
    let by_single = repo
        .get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(id)))
        .await
        .expect("the read succeeds");
    assert!(
        by_single.is_none(),
        "a soft-deleted user must not appear in a default get_single (D16)"
    );

    let by_list = repo
        .get_list(Q::<user::Entity>::new().filter(user::Column::UserId.eq(id)))
        .await
        .expect("the read succeeds");
    assert!(
        by_list.is_empty(),
        "a soft-deleted user must not appear in a default get_list (D16)"
    );

    // `.include_deleted()` is the one greppable opt-in that returns it — and it comes
    // back marked deleted, with the deletion timestamp the repository stamped.
    let restored = repo
        .get_single(
            Q::<user::Entity>::new()
                .include_deleted()
                .filter(user::Column::UserId.eq(id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the soft-deleted user is visible under include_deleted");
    assert!(restored.is_deleted, "the row is marked deleted");
    assert!(
        restored.deleted_on.is_some(),
        "the repository stamped the deletion time"
    );
}

// === Case 5: the session version moves by one, in the database (D108) ==========

#[tokio::test]
async fn bumping_a_session_version_adds_one_stamps_the_update_and_touches_no_other_account() {
    let (_conn, txn) = migrated().await;
    let seeding = make_repo::<user::Entity>(&txn, common::actor_session("42"));
    let bumped = seeding
        .add(new_user("bumped@example.com", "Bumped"))
        .await
        .expect("the first insert succeeds");
    let other = seeding
        .add(new_user("other@example.com", "Other"))
        .await
        .expect("the second insert succeeds");

    let repo = make_repo::<user::Entity>(&txn, common::actor_session("7"));
    for _ in 0..2 {
        let affected = repo
            .bump_session_version(bumped.user_id)
            .await
            .expect("the bump succeeds");
        assert_eq!(affected, 1, "each bump moves exactly the one account");
    }
    let affected = repo
        .bump_session_version(i64::MAX)
        .await
        .expect("a bump that matches nothing still succeeds");
    assert_eq!(affected, 0, "an id with no row moves nothing");
    let now = Utc::now();

    let after = repo
        .get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(bumped.user_id)))
        .await
        .expect("the read succeeds")
        .expect("the bumped account is still there");
    assert_eq!(after.session_version, 2, "two bumps, two increments");
    assert_eq!(
        after.updated_by.as_deref(),
        Some("7"),
        "the bump stamps the session's actor, as update does"
    );
    let updated_on = after.updated_on.expect("the bump stamps updated_on");
    assert!((now - updated_on).num_seconds().abs() < 60);

    let untouched = repo
        .get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(other.user_id)))
        .await
        .expect("the read succeeds")
        .expect("the other account is still there");
    assert_eq!(
        untouched.session_version, 0,
        "the other account did not move"
    );
    assert!(
        untouched.updated_on.is_none() && untouched.updated_by.is_none(),
        "the other account was not stamped"
    );
}
