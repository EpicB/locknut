//! The migration-backed round-trip for the `refresh_token` entity (tasks.md, data layer
//! box 5; technical-spec §17 [HARD]).
//!
//! The sibling of `tests/user_repository.rs`, and built on the exact same harness: the
//! **real** migration set ([`Migrator::up`]) applied inside a doomed transaction, so the
//! `refresh_token` entity is exercised against the exact `refresh_tokens` table, its
//! plain unique index on `token_hash`, and its foreign key onto `users` that a deployment
//! gets — the specific mitigation for SeaORM's lack of compile-time SQL verification
//! (D14). Every test opens its own rolled-back transaction, applies the migrations inside
//! it, and lets both drop; Postgres has transactional DDL, so the tables and every row
//! written against them vanish on rollback (testing.md, `tests/common`).
//!
//! Repositories are built with [`Repository::new`] over a [`DatabaseExecutor`] borrowing
//! that transaction — the same constructor `UnitOfWork::repository` uses in production —
//! never a [`RepositoryFactory`], which owns a *different*, pooled connection that would
//! not see this transaction's schema (the reasoning in `tests/user_repository.rs`).
//!
//! **The FK forces a parent.** `refresh_tokens.user_id` references `users.user_id`
//! (`fk_refresh_tokens_user_id`), so every test first inserts a `users` row through a
//! `user` repo on the *same* transaction, then stamps the token rows from a
//! `SessionContext::for_actor(user_id)` — exactly as the service does at sign-in and
//! refresh (technical-spec §9), so the token's `created_by` is the owning user's id.
//!
//! Three cases, one per box requirement:
//! 1. `add` then `get_single` by `token_hash` round-trips a token, including `expires_at`,
//!    the null `consumed_at`, the FK `user_id`, and the repository-stamped `created_*`.
//! 2. Redemption sets `consumed_at` through [`Repository::update`]. Because the entity is
//!    **not** `Updatable`, the update stamps no `updated_*` column (there are none) and
//!    emits only the changed column; the row round-trips with the new `consumed_at` and an
//!    unchanged `created_on` / `created_by` (technical-spec §2).
//! 3. A consumed token is distinguishable from a live one: `consumed_at.is_some()` after
//!    redemption where a freshly-added token has `consumed_at.is_none()` — the shape the
//!    AuthService refresh path uses to detect a replay (a non-null `consumed_at` on
//!    presentation = replay → 401, technical-spec §8).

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
/// repository stamps the audit — never this helper (CLAUDE rule 6). Exists solely to give
/// the token rows a parent to satisfy `fk_refresh_tokens_user_id`.
fn new_user(email: &str) -> user::ActiveModel {
    user::ActiveModel {
        email: Set(email.to_owned()),
        // A syntactically-plausible Argon2id PHC string; this suite tests persistence, not
        // hashing, so the value only has to round-trip as an opaque TEXT column.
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
/// short hex `seed` so each call is distinct. This suite tests persistence, not hashing,
/// so the value only has to be a valid `VARCHAR(64)` and unique within a test.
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

// === Case 1: add -> get_single by token_hash round-trips, with stamped audit =====

#[tokio::test]
async fn add_then_get_single_by_token_hash_round_trips_including_stamped_audit() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "owner1@example.com").await;
    // The refresh-token rows are stamped as the owning user, exactly as the sign-in /
    // refresh service does (technical-spec §9): `created_by` is the user's id.
    let repo =
        make_repo::<refresh_token::Entity>(&txn, common::actor_session(&user_id.to_string()));

    let hash = token_hash("a11ce");
    let expires_at = Utc::now() + Duration::days(30);
    let created = repo
        .add(new_token(user_id, &hash, expires_at))
        .await
        .expect("the insert succeeds against the real refresh_tokens table");
    let now = Utc::now();

    // The repository, not the caller, produced these: the database assigned the BIGSERIAL
    // key, and `add` stamped creation audit from the session actor (the owning user).
    assert!(
        created.refresh_token_id > 0,
        "the database assigned a surrogate key"
    );
    assert_eq!(created.created_by, user_id.to_string());
    assert!(
        created.consumed_at.is_none(),
        "a freshly issued token is unredeemed"
    );
    // Stamped to ~now within a wide tolerance — the round-tripped value is truncated to
    // TIMESTAMPTZ microseconds, so a strict ordering against a nanosecond instant is flaky
    // (the note in tests/user_repository.rs).
    assert!((now - created.created_on).num_seconds().abs() < 60);

    // The lookup is by hash — the exact-match the refresh path performs (technical-spec
    // §8). No soft-delete filter exists on this table, so no `.include_deleted()` question
    // arises: `get_single` is the whole check.
    let found = repo
        .get_single(
            Q::<refresh_token::Entity>::new().filter(refresh_token::Column::TokenHash.eq(&hash)),
        )
        .await
        .expect("the read succeeds")
        .expect("the just-inserted token round-trips");

    assert_eq!(found.token_hash, hash);
    assert_eq!(found.user_id, user_id, "the FK round-trips");
    assert_eq!(found.expires_at, created.expires_at);
    assert!(
        found.consumed_at.is_none(),
        "consumed_at is null until redemption"
    );
    assert_eq!(found.created_by, user_id.to_string());
    assert_eq!(found.created_on, created.created_on);
    assert_eq!(
        found.session_version, 0,
        "a row inserted without a version takes the column's default"
    );
}

// === Case 2: consume via Repository::update on a non-Updatable entity ============

#[tokio::test]
async fn consume_via_update_sets_consumed_at_and_leaves_creation_audit_untouched() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "owner2@example.com").await;
    let repo =
        make_repo::<refresh_token::Entity>(&txn, common::actor_session(&user_id.to_string()));

    let hash = token_hash("b0b");
    let created = repo
        .add(new_token(user_id, &hash, Utc::now() + Duration::days(30)))
        .await
        .expect("the insert succeeds");
    assert!(created.consumed_at.is_none(), "issued unredeemed");

    // Redeem: set `consumed_at` and route through `Repository::update`. Because the entity
    // is NOT `Updatable`, `update` stamps no `updated_*` column (there are none) and the
    // statement names only the one changed column — `consumed_at` (technical-spec §2). The
    // active model starts from the fetched row (every field `Unchanged`), so only the
    // field set below is emitted.
    let consumed_at = Utc::now();
    let mut active = created.clone().into_active_model();
    active.consumed_at = Set(Some(consumed_at));
    let updated = repo
        .update(active)
        .await
        .expect("the consume update succeeds");

    // The mutation took, and the creation audit is exactly as inserted — nothing an
    // `updated_*` stamp could have touched, because there is none.
    assert!(
        updated.consumed_at.is_some(),
        "consumed_at is stamped after redemption"
    );
    assert_eq!(
        updated.created_on, created.created_on,
        "update must not touch created_on"
    );
    assert_eq!(
        updated.created_by, created.created_by,
        "update must not touch created_by"
    );

    // And it is durable: reading the row back by hash shows the redemption.
    let found = repo
        .get_single(
            Q::<refresh_token::Entity>::new().filter(refresh_token::Column::TokenHash.eq(&hash)),
        )
        .await
        .expect("the read succeeds")
        .expect("the token is still present after consumption");
    assert!(
        found.consumed_at.is_some(),
        "the persisted row now carries consumed_at"
    );
    assert_eq!(found.created_on, created.created_on);
    assert_eq!(found.created_by, created.created_by);
}

// === Case 3: a consumed token is distinguishable from a live one ================

#[tokio::test]
async fn a_consumed_token_is_distinguishable_from_a_live_one() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "owner3@example.com").await;
    let repo =
        make_repo::<refresh_token::Entity>(&txn, common::actor_session(&user_id.to_string()));

    // A live token — never redeemed.
    let live_hash = token_hash("11ve");
    let live = repo
        .add(new_token(
            user_id,
            &live_hash,
            Utc::now() + Duration::days(30),
        ))
        .await
        .expect("the live token insert succeeds");

    // A second token that gets consumed.
    let spent_hash = token_hash("5pe27");
    let spent = repo
        .add(new_token(
            user_id,
            &spent_hash,
            Utc::now() + Duration::days(30),
        ))
        .await
        .expect("the second token insert succeeds");
    let mut active = spent.into_active_model();
    active.consumed_at = Set(Some(Utc::now()));
    repo.update(active)
        .await
        .expect("the consume update succeeds");

    // Read both back by hash and confirm the discriminator the refresh path relies on: a
    // null `consumed_at` is live, a non-null one is spent (technical-spec §8). A replay of
    // the spent token would present a hash whose row has `consumed_at.is_some()` → 401.
    let live_read = repo
        .get_single(
            Q::<refresh_token::Entity>::new()
                .filter(refresh_token::Column::TokenHash.eq(&live_hash)),
        )
        .await
        .expect("the read succeeds")
        .expect("the live token is present");
    let spent_read = repo
        .get_single(
            Q::<refresh_token::Entity>::new()
                .filter(refresh_token::Column::TokenHash.eq(&spent_hash)),
        )
        .await
        .expect("the read succeeds")
        .expect("the spent token is present");

    assert_eq!(live_read.refresh_token_id, live.refresh_token_id);
    assert!(
        live_read.consumed_at.is_none(),
        "a token that was never redeemed reads as live"
    );
    assert!(
        spent_read.consumed_at.is_some(),
        "a redeemed token reads as spent — the replay discriminator"
    );
}
