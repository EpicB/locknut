//! The migration-backed round-trip for the `password_reset_code` entity (tasks.md, data
//! layer box 2; technical-spec §17 [HARD]).
//!
//! The sibling of `tests/refresh_token_repository.rs`, and built on the exact same harness:
//! the **real** migration set ([`Migrator::up`]) applied inside a doomed transaction, so
//! the `password_reset_code` entity is exercised against the exact `password_reset_codes`
//! table, its `SMALLINT NOT NULL DEFAULT 0` on `attempts`, its non-unique
//! `ix_password_reset_codes_user_id`, and its foreign key onto `users` that a deployment
//! gets — the specific mitigation for SeaORM's lack of compile-time SQL verification (D14).
//! Every test opens its own rolled-back transaction, applies the migrations inside it, and
//! lets both drop; Postgres has transactional DDL, so the table and every row written
//! against it vanish on rollback (testing.md [HARD], `tests/common`). This suite does not
//! drive the assembled router, so D26's private-schema exception does not apply to it and
//! the transaction is the isolation.
//!
//! Repositories are built with [`Repository::new`] over a [`DatabaseExecutor`] borrowing
//! that transaction — the same constructor `UnitOfWork::repository` uses in production —
//! never a [`RepositoryFactory`], which owns a *different*, pooled connection that would
//! not see this transaction's schema (the reasoning in `tests/user_repository.rs`).
//!
//! **The FK forces a parent.** `password_reset_codes.user_id` references `users.user_id`
//! (`fk_password_reset_codes_user_id`), so every test first inserts a `users` row through a
//! `user` repo on the *same* transaction. The code rows are then stamped from an
//! **anonymous** session, because that is what production does: a reset request arrives
//! unauthenticated, so `created_by` is `""` on every row this table will ever hold
//! (technical-spec §1, §6) — the empty-author stamp, never a panic.
//!
//! Four cases:
//! 1. `add` then `get_single` **by `user_id`** round-trips a code, including `code_hash`,
//!    `expires_at`, the null `consumed_at`, and the repository-stamped `created_*`. The
//!    lookup is by owner because that is the only way this table is ever read
//!    (technical-spec §2) — the hash is compared, never searched by.
//! 2. `attempts` reads back as `0` when the `ActiveModel` leaves it `NotSet`. Pinned
//!    separately from case 1 because it proves the **schema's** `DEFAULT 0` rather than the
//!    entity: the active model demonstrably sends nothing, so the value can only have come
//!    from the migration.
//! 3. Setting `consumed_at` round-trips and leaves the creation audit untouched. Because the
//!    entity is **not** `Updatable`, the update stamps no `updated_*` column (there are
//!    none) and emits only the changed column (technical-spec §3).
//! 4. A consumed code is distinguishable from a live one under the liveness test every
//!    statement in technical-spec §4 applies — `consumed_at IS NULL AND expires_at > now` —
//!    which is *why* the entity carries no `is_deleted` column: there is nothing for D16's
//!    unconditional filter to do here, and no `.include_deleted()` question arises.
//!
//! Note on cases 3 and 4: they mutate through [`Repository::update`], which is **not** how
//! production will consume a code. The real mutations go through the guarded statements in
//! technical-spec §4 (the next task box), precisely because `update`'s unconditional
//! update-by-primary-key is the unguarded shape D25 exists to avoid. Here the point is the
//! column *mapping* — that `consumed_at` written through the entity reaches the migration's
//! `TIMESTAMPTZ` and comes back — which is what this tier exists to prove.

mod common;

use chrono::{Duration, Utc};
use sea_orm::{
    ActiveValue::{NotSet, Set},
    ColumnTrait, DatabaseConnection, DatabaseExecutor, DatabaseTransaction, IntoActiveModel,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::{password_reset_code, user};
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository, RepositoryEntity};
use rust_backend::migrations::Migrator;

// === Harness ===================================================================

/// Connects, opens a doomed transaction, and applies the **real** migration set inside it.
/// The connection is returned alongside the transaction so the caller keeps it alive for the
/// transaction's whole life; every test binds it to `_conn` and lets both drop, which rolls
/// the transaction back (no teardown, no commit).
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
/// the code rows a parent to satisfy `fk_password_reset_codes_user_id`.
fn new_user(email: &str) -> user::ActiveModel {
    user::ActiveModel {
        email: Set(email.to_owned()),
        // A syntactically-plausible Argon2id PHC string; this suite tests persistence, not
        // hashing, so the value only has to round-trip as an opaque TEXT column.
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
/// hex `seed` so each call is distinct. This suite tests persistence, not hashing, so the
/// value only has to be a valid `VARCHAR(64)`; unlike `token_hash` it need not be unique,
/// because `code_hash` carries no unique index by design (technical-spec §2).
fn code_hash(seed: &str) -> String {
    format!("{seed:0>64}")
}

/// A `password_reset_codes` `ActiveModel` for `user_id` with the given hash and expiry.
///
/// The primary key, `consumed_at` (null while live), `attempts` (the schema's `DEFAULT 0`),
/// and the `created_*` audit are all left unset, so the database assigns the key and the
/// default, and the repository stamps the audit.
fn new_code(
    user_id: i64,
    hash: &str,
    expires_at: chrono::DateTime<Utc>,
) -> password_reset_code::ActiveModel {
    password_reset_code::ActiveModel {
        user_id: Set(user_id),
        code_hash: Set(hash.to_owned()),
        expires_at: Set(expires_at),
        ..Default::default()
    }
}

/// Inserts a parent `users` row and returns its assigned id, so the code repo has an owner
/// to address rows by and the FK is satisfied.
async fn insert_parent_user(txn: &DatabaseTransaction, email: &str) -> i64 {
    let users = make_repo::<user::Entity>(txn, common::anonymous_session());
    users
        .add(new_user(email))
        .await
        .expect("the parent user insert succeeds")
        .user_id
}

// === Case 1: add -> get_single by user_id round-trips, with stamped audit ========

#[tokio::test]
async fn add_then_get_single_by_user_id_round_trips_including_stamped_audit() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "owner1@example.com").await;
    // Anonymous, as production is: the request that issues a code is unauthenticated, so
    // `created_by` is the empty author (technical-spec §1, §6).
    let repo = make_repo::<password_reset_code::Entity>(&txn, common::anonymous_session());

    let hash = code_hash("a11ce");
    let expires_at = Utc::now() + Duration::minutes(15);
    let created = repo
        .add(new_code(user_id, &hash, expires_at))
        .await
        .expect("the insert succeeds against the real password_reset_codes table");
    let now = Utc::now();

    // The repository, not the caller, produced these: the database assigned the BIGSERIAL
    // key, and `add` stamped creation audit from the (anonymous) session.
    assert!(
        created.password_reset_code_id > 0,
        "the database assigned a surrogate key"
    );
    assert_eq!(
        created.created_by, "",
        "an unauthenticated write stamps an empty author, never a panic"
    );
    assert!(
        created.consumed_at.is_none(),
        "a freshly issued code is live"
    );
    // Stamped to ~now within a wide tolerance — the round-tripped value is truncated to
    // TIMESTAMPTZ microseconds, so a strict ordering against a nanosecond instant is flaky
    // (the note in tests/user_repository.rs).
    assert!((now - created.created_on).num_seconds().abs() < 60);

    // The read is by **owner**, over `ix_password_reset_codes_user_id` — the only access
    // path this table has, because a reset request resolves the account first and finds the
    // code from it (technical-spec §2). The hash is asserted on, not searched by.
    let found = repo
        .get_single(
            Q::<password_reset_code::Entity>::new()
                .filter(password_reset_code::Column::UserId.eq(user_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the just-inserted code round-trips");

    assert_eq!(found.password_reset_code_id, created.password_reset_code_id);
    assert_eq!(found.user_id, user_id, "the FK round-trips");
    assert_eq!(found.code_hash, hash);
    assert_eq!(found.expires_at, created.expires_at);
    assert!(
        found.consumed_at.is_none(),
        "consumed_at is null while the code is live"
    );
    assert_eq!(found.created_on, created.created_on);
    assert_eq!(found.created_by, "");
}

// === Case 2: attempts comes from the migration's DEFAULT 0, not from the entity ==

#[tokio::test]
async fn a_fresh_code_reads_back_with_the_schema_default_attempt_count() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "owner2@example.com").await;
    let repo = make_repo::<password_reset_code::Entity>(&txn, common::anonymous_session());

    let active = new_code(
        user_id,
        &code_hash("d3fau17"),
        Utc::now() + Duration::minutes(15),
    );
    // The premise, asserted rather than assumed: the entity sends **nothing** for this
    // column. That is what makes the value below the schema's `DEFAULT 0` (the migration)
    // rather than an entity-side default — two different mechanisms that would be
    // indistinguishable from the read alone.
    assert!(
        matches!(active.attempts, NotSet),
        "the active model must leave attempts unset for this to prove the schema default"
    );

    let created = repo.add(active).await.expect("the insert succeeds");

    // A newly issued code starts with a full budget: zero failed presentations charged
    // against it (technical-spec §1, §14 decision 4).
    assert_eq!(
        created.attempts, 0,
        "the migration's DEFAULT 0 supplied the starting budget"
    );
    let found = repo
        .get_single(
            Q::<password_reset_code::Entity>::new()
                .filter(password_reset_code::Column::UserId.eq(user_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the code round-trips");
    assert_eq!(found.attempts, 0, "and the persisted row agrees");
}

// === Case 3: setting consumed_at leaves the creation audit untouched ============

#[tokio::test]
async fn setting_consumed_at_leaves_the_creation_audit_untouched() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "owner3@example.com").await;
    let repo = make_repo::<password_reset_code::Entity>(&txn, common::anonymous_session());

    let created = repo
        .add(new_code(
            user_id,
            &code_hash("5pen7"),
            Utc::now() + Duration::minutes(15),
        ))
        .await
        .expect("the insert succeeds");
    assert!(created.consumed_at.is_none(), "issued live");

    // Kill the code. Because the entity is NOT `Updatable`, `update` stamps no `updated_*`
    // column (there are none) and the statement names only the one changed column. The
    // active model starts from the fetched row (every field `Unchanged`), so `attempts`,
    // `code_hash`, and the audit are not re-sent. Production kills a code through the
    // guarded statement in technical-spec §4 instead — see the module docs.
    let mut active = created.clone().into_active_model();
    active.consumed_at = Set(Some(Utc::now()));
    let consumed = repo.update(active).await.expect("the update succeeds");

    assert!(
        consumed.consumed_at.is_some(),
        "consumed_at is set once the code is dead"
    );
    assert_eq!(
        consumed.created_on, created.created_on,
        "update must not touch created_on"
    );
    assert_eq!(
        consumed.created_by, created.created_by,
        "update must not touch created_by"
    );
    assert_eq!(
        consumed.attempts, created.attempts,
        "update must not touch a column the caller did not change"
    );

    // And it is durable: reading the row back by owner shows the death marker.
    let found = repo
        .get_single(
            Q::<password_reset_code::Entity>::new()
                .filter(password_reset_code::Column::UserId.eq(user_id)),
        )
        .await
        .expect("the read succeeds")
        .expect("the code is still present after consumption");
    assert!(
        found.consumed_at.is_some(),
        "the persisted row now carries consumed_at"
    );
}

// === Case 4: a consumed code is distinguishable from a live one =================

#[tokio::test]
async fn a_consumed_code_is_distinguishable_from_a_live_one() {
    let (_conn, txn) = migrated().await;
    let user_id = insert_parent_user(&txn, "owner4@example.com").await;
    let repo = make_repo::<password_reset_code::Entity>(&txn, common::anonymous_session());

    // Two codes for one owner — the state technical-spec §14 decision 3 admits under
    // concurrency, so the liveness predicate has something to partition.
    let expires_at = Utc::now() + Duration::minutes(15);
    let live = repo
        .add(new_code(user_id, &code_hash("11ve"), expires_at))
        .await
        .expect("the live code insert succeeds");
    let dead = repo
        .add(new_code(user_id, &code_hash("dead"), expires_at))
        .await
        .expect("the second code insert succeeds");

    let mut active = dead.clone().into_active_model();
    active.consumed_at = Set(Some(Utc::now()));
    repo.update(active).await.expect("the update succeeds");

    // The liveness test every statement in technical-spec §4 applies, written here exactly
    // as they will: `consumed_at IS NULL AND expires_at > now`, by owner. This is *the*
    // reason the entity has no `is_deleted` column — a second, weaker way to say the same
    // thing — so there is no hand-written soft-delete filter here and none is possible
    // (D16, technical-spec §3).
    let now = Utc::now();
    let alive = repo
        .get_list(
            Q::<password_reset_code::Entity>::new()
                .filter(password_reset_code::Column::UserId.eq(user_id))
                .filter(password_reset_code::Column::ConsumedAt.is_null())
                .filter(password_reset_code::Column::ExpiresAt.gt(now)),
        )
        .await
        .expect("the liveness read succeeds");

    assert_eq!(
        alive
            .iter()
            .map(|row| row.password_reset_code_id)
            .collect::<Vec<_>>(),
        vec![live.password_reset_code_id],
        "only the unconsumed code is live; the consumed one is excluded by consumed_at"
    );
    // The consumed row was not deleted — it is dead, not gone — so an unfiltered read by
    // owner still returns both. "Distinguishable" is the predicate's job, not the row's
    // absence.
    let both = repo
        .get_list(
            Q::<password_reset_code::Entity>::new()
                .filter(password_reset_code::Column::UserId.eq(user_id))
                .order_asc(password_reset_code::Column::PasswordResetCodeId),
        )
        .await
        .expect("the unfiltered read succeeds");
    assert_eq!(both.len(), 2, "both rows are still present");
    assert!(both[0].consumed_at.is_none(), "the first is live");
    assert!(both[1].consumed_at.is_some(), "the second is dead");
}
