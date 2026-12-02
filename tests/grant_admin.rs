//! The `grant-admin` bootstrap promotion (tasks.md, bootstrap box 2; reference-data-crud
//! technical-spec §21).
//!
//! [`grant_admin`] is the whole body of the subcommand, and it is `pub` and generic over
//! `C: ConnectionTrait` **so that it can be tested here rather than through a spawned
//! process**. Every test in this file therefore drives the real function inside a doomed
//! transaction, with the real migration set applied inside it ([`Migrator::up`]), so the
//! `users` table and `ux_users_email_active` under test are the ones a deployment gets and
//! nothing survives the test (testing.md [HARD]). The dispatch half — `run_grant_admin` in
//! `main.rs`, which prints a sentence and propagates — is nine lines over this and is not
//! re-proved here; what `main`'s `anyhow::Result` does with an `Err` is `run_migration`'s
//! path, already covered.
//!
//! One case per claim §21 makes:
//!
//! 1. A promotion elevates the role and reports the **canonical** address back.
//! 2. It stamps `updated_on` and leaves `updated_by` as the **empty string**
//!    [`SessionContext::anonymous`] documents as the author — not `None`, not a placeholder.
//! 3. A mixed-case, whitespace-padded argument still finds the account — the divergent-fold
//!    case a fourth hand-written copy off the request path would break (D27).
//! 4. That fold is **full-Unicode**, not ASCII-only. Case 3's address is entirely ASCII, so
//!    `to_ascii_lowercase` folds it identically and case 3 alone passes against the exact
//!    copy §21 predicts a hand-written fold would be. Only a non-ASCII code point tells the
//!    two apart, so this case supplies one.
//! 5. An unknown address fails **loudly** — `Err`, never a silent success.
//! 6. A soft-deleted account is not promotable: the D16 filter on the repository read is
//!    what makes a retired account unpromotable rather than silently promoted.
//! 7. Already-elevated is a no-op that **writes no row**, asserted on the audit columns
//!    being unchanged rather than on the outcome alone.
//!
//! Plus the divergence itself: cases 5 and 6 must not report the same thing. §21 makes
//! telling them apart deliberate — the opaque-401 posture does not apply to a surface whose
//! only caller already has shell access — so one test provokes both and asserts their
//! *wording* differs with the address factored out. `is_err()` on each alone would not
//! notice them collapsing into one, and neither would comparing the raw messages, which
//! always differ on the address.
//!
//! Each of the seven was checked against a mutant of `src/web/cli.rs` that breaks exactly the
//! property it names — the ASCII fold, no fold, a `"cli"` placeholder author, an
//! unconditional write on the no-op, `.include_deleted()` on the lookup, and one shared
//! failure message — and each failed, and only the relevant ones did.

mod common;

use chrono::Utc;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, DatabaseConnection, DatabaseExecutor, DatabaseTransaction,
    IntoActiveModel,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::user;
use rust_backend::core::enums::UserRole;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository};
use rust_backend::migrations::Migrator;
use rust_backend::web::cli::{GrantAdminOutcome, grant_admin};

// === Harness ===================================================================

/// The actor every seeded row is created under.
///
/// Deliberately **not** empty: the promotion's own author is the empty string, so seeding
/// under a concrete id is what proves the `""` in case 2 came from the anonymous session
/// `grant_admin` builds and not from a harness where every write is unattributed.
const SEED_ACTOR: &str = "9001";

/// Connects, opens a doomed transaction, and applies the **real** migration set inside it.
/// The connection is returned alongside the transaction so the caller keeps it alive for the
/// transaction's whole life; every test binds it to `_conn` and lets both drop, which rolls
/// the transaction back (no teardown, no commit) — `tests/user_repository.rs`'s harness,
/// unchanged.
async fn migrated() -> (DatabaseConnection, DatabaseTransaction) {
    let conn = common::test_connection().await;
    let txn = common::begin(&conn).await;
    Migrator::up(&txn, None)
        .await
        .expect("apply the real migration set inside the test transaction");
    (conn, txn)
}

/// A `user` repository bound to `txn`, stamping writes as `session`.
///
/// The same constructor `UnitOfWork::repository` hands out in production and the same one
/// `grant_admin` builds internally, so the seeded rows carry repository-stamped audit columns
/// rather than fixture-set ones (CLAUDE rule 6).
fn users(
    txn: &DatabaseTransaction,
    session: SessionContext,
) -> Repository<user::Entity, DatabaseExecutor<'_>> {
    Repository::new(DatabaseExecutor::from(txn), session)
}

/// Inserts one live account at `email` holding `role`, through the repository.
///
/// The primary key, the audit columns, and the soft-delete columns are left unset: the
/// database assigns the key and the repository stamps the rest.
async fn seed(txn: &DatabaseTransaction, email: &str, role: UserRole) -> user::Model {
    users(txn, common::actor_session(SEED_ACTOR))
        .add(user::ActiveModel {
            email: Set(email.to_owned()),
            // A syntactically-plausible Argon2id PHC string. This suite tests a promotion,
            // not hashing, so the value only has to round-trip as an opaque TEXT column.
            password_hash: Set(
                "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4"
                    .to_owned(),
            ),
            full_name: Set("Seeded Account".to_owned()),
            user_type: Set(role),
            ..Default::default()
        })
        .await
        .expect("the seed insert succeeds against the real users table")
}

/// Re-reads the account by primary key through a default (D16-filtered) read.
///
/// Used to observe what `grant_admin` wrote — or, in the no-op case, did not write — from
/// the database rather than from the value the function returned.
async fn reload(txn: &DatabaseTransaction, user_id: i64) -> user::Model {
    users(txn, common::anonymous_session())
        .get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(user_id)))
        .await
        .expect("the read succeeds")
        .expect("the account is live and readable")
}

// === Case 1: the promotion, and the canonical address it reports ================

#[tokio::test]
async fn promoting_an_ordinary_account_elevates_its_role_and_reports_the_canonical_address() {
    let (_conn, txn) = migrated().await;
    let seeded = seed(&txn, "ordinary@example.com", UserRole::User).await;

    let outcome = grant_admin(DatabaseExecutor::from(&txn), "ordinary@example.com")
        .await
        .expect("an existing live account is promotable");

    // The discriminant *and* the address in one assertion: `Promoted` rather than
    // `AlreadyAdministrator`, carrying the canonical form the lookup actually matched.
    assert_eq!(
        outcome,
        GrantAdminOutcome::Promoted {
            email: "ordinary@example.com".to_owned()
        }
    );
    // Read back from the database, not from the outcome: the outcome is a report, the row
    // is the entitlement — D28 has every request read the role off this column.
    assert_eq!(
        reload(&txn, seeded.user_id).await.user_type,
        UserRole::Admin
    );
}

// === Case 2: the audit stamp, and the empty string that is the author ===========

#[tokio::test]
async fn a_promotion_stamps_updated_on_and_records_the_empty_author() {
    let (_conn, txn) = migrated().await;
    let seeded = seed(&txn, "stamped@example.com", UserRole::User).await;

    grant_admin(DatabaseExecutor::from(&txn), "stamped@example.com")
        .await
        .expect("an existing live account is promotable");

    let promoted = reload(&txn, seeded.user_id).await;
    let now = Utc::now();
    // The row claimed it had never been modified before the promotion, and now it does not:
    // this is what a hand-written `UPDATE users SET user_type = 1` would have left behind,
    // and it is the first of the three properties §21 uses the repository to buy.
    assert!(
        seeded.updated_on.is_none(),
        "arrangement: never updated yet"
    );
    let updated_on = promoted
        .updated_on
        .expect("the repository stamped updated_on on the promotion");
    // Stamped to ~now within a wide tolerance rather than a strict ordering: the
    // round-tripped value is truncated to TIMESTAMPTZ microseconds, so comparing a
    // nanosecond instant against it is flaky (the note in tests/repository.rs).
    assert!((now - updated_on).num_seconds().abs() < 60);
    assert!(
        updated_on >= seeded.created_on,
        "the update happened after the insert"
    );

    // THE LOAD-BEARING ASSERTION. `Some("")`, not `None` and not a placeholder: the
    // promotion runs under `SessionContext::anonymous()`, whose `actor_id()` documents the
    // empty string as *the author* rather than a missing value, so the row records **when**
    // it was promoted and not **who** did it (§21, session.rs). Accepting `None` here would
    // pass against a repository that stopped stamping the author entirely; accepting
    // anything non-empty would pass against an invented `"cli"` placeholder, which
    // `session.rs` rejects on the ground that it can collide with a real actor id.
    assert_eq!(promoted.updated_by, Some(String::new()));
    // And the seed's own author survives untouched, which is what makes the line above a
    // statement about the promotion rather than about a harness that attributes nothing.
    assert_eq!(promoted.created_by, SEED_ACTOR);
}

// === Case 3: one address, however it was typed (D27) ===========================

#[tokio::test]
async fn a_mixed_case_padded_argument_still_finds_the_account() {
    let (_conn, txn) = migrated().await;
    let seeded = seed(&txn, "bootstrap.admin@example.com", UserRole::User).await;

    // Whitespace *and* mixed case in one argument — an operator pasting an address out of a
    // ticket. `users.email` is stored canonical and `ux_users_email_active` is keyed on
    // `lower("email")`, so the lookup is an exact match against an equally canonical needle:
    // without the fold this misses an account that plainly exists.
    let outcome = grant_admin(
        DatabaseExecutor::from(&txn),
        "  BOOTSTRAP.Admin@EXAMPLE.com  ",
    )
    .await
    .expect("the canonical fold finds the account whatever casing was typed");

    // The address reported back is the folded one — the address that was matched, not the
    // one that was typed.
    assert_eq!(
        outcome,
        GrantAdminOutcome::Promoted {
            email: "bootstrap.admin@example.com".to_owned()
        }
    );
    // And a row really moved, so this is "found the account", not "returned a tidy string".
    assert_eq!(
        reload(&txn, seeded.user_id).await.user_type,
        UserRole::Admin
    );
}

// === Case 3b: the fold is full-Unicode, not ASCII-only (§21) ===================

#[tokio::test]
async fn a_non_ascii_address_is_folded_with_full_unicode_lowercasing() {
    let (_conn, txn) = migrated().await;
    // `jos\u{e9}` — "josé" with a precomposed É/é. Written as an escape rather than a literal
    // so the byte sequence is unambiguous in the source and cannot drift into the decomposed
    // form under an editor that normalises differently.
    let seeded = seed(&txn, "jos\u{e9}@example.com", UserRole::User).await;

    let outcome = grant_admin(DatabaseExecutor::from(&txn), "JOS\u{c9}@example.com")
        .await
        .expect("the fold lowercases beyond ASCII, so the account is found");

    // WHY THIS EXISTS BESIDE THE ASCII CASE ABOVE: every character in that one is ASCII, so
    // `to_ascii_lowercase` folds it identically and the test passes against the exact copy
    // §21 says a hand-written fourth fold is "likely to get wrong specifically". Only a
    // non-ASCII code point separates the two — `to_ascii_lowercase` leaves `\u{c9}` alone,
    // producing `jos\u{c9}@example.com`, which matches no row and turns this into a failure
    // to find an account that plainly exists. The Postgres index key is `lower()`, which
    // folds all of Unicode, so ASCII-only folding here would widen the set of addresses on
    // which the application and the database disagree about what one account is (D27).
    assert_eq!(
        outcome,
        GrantAdminOutcome::Promoted {
            email: "jos\u{e9}@example.com".to_owned()
        }
    );
    assert_eq!(
        reload(&txn, seeded.user_id).await.user_type,
        UserRole::Admin
    );
}

// === Case 4: an unknown address fails loudly ===================================

#[tokio::test]
async fn an_unknown_email_is_an_error_naming_the_address() {
    let (_conn, txn) = migrated().await;
    seed(&txn, "somebody@example.com", UserRole::User).await;

    let result = grant_admin(DatabaseExecutor::from(&txn), "nobody@example.com").await;

    // `Err` is the whole point: at this tier the non-zero exit §21 requires *is* the `Err`,
    // because `main`'s `anyhow::Result` is what turns one into the other. A `grant-admin`
    // that returned `Ok` on a typo would exit 0 and tell an operator, wrongly, that an
    // administrator now exists — which is the failure this test exists to make impossible.
    let error = result.expect_err("an address no account holds must fail, never succeed silently");

    // The operator has to know which address was looked for, since the one they typed was
    // folded before the lookup.
    assert!(
        error.to_string().contains("nobody@example.com"),
        "the failure must name the address it looked for: {error}"
    );
}

// === Case 5: a retired account is not promotable (D16) =========================

#[tokio::test]
async fn a_soft_deleted_account_is_not_promotable() {
    let (_conn, txn) = migrated().await;
    let seeded = seed(&txn, "retired@example.com", UserRole::User).await;
    let repo = users(&txn, common::actor_session(SEED_ACTOR));
    // Soft-deleted through the repository, with no hand-written `is_deleted` anywhere —
    // that is D16's whole point, and it is the same filter that must now hide this row from
    // `grant_admin`'s own lookup.
    repo.delete(seeded.into_active_model(), false)
        .await
        .expect("the soft delete succeeds");

    let result = grant_admin(DatabaseExecutor::from(&txn), "retired@example.com").await;

    let error = result.expect_err("a retired account must not be promotable");
    assert!(
        error.to_string().contains("retired@example.com"),
        "the failure must name the address: {error}"
    );
    // Not merely "it failed": §21 requires the retired case to say *specifically* that the
    // account is deleted, because an operator debugging a failed promotion at three in the
    // morning needs to know that restoring it is the next step.
    assert!(
        error.to_string().contains("soft-deleted"),
        "the failure must say the account is soft-deleted, not just that it was not found: \
         {error}"
    );
}

// === The divergence: the two failures must stay two ============================

#[tokio::test]
async fn a_retired_account_and_an_unknown_address_report_differently() {
    let (_conn, txn) = migrated().await;
    let seeded = seed(&txn, "gone@example.com", UserRole::User).await;
    users(&txn, common::actor_session(SEED_ACTOR))
        .delete(seeded.into_active_model(), false)
        .await
        .expect("the soft delete succeeds");

    let retired = grant_admin(DatabaseExecutor::from(&txn), "gone@example.com")
        .await
        .expect_err("a retired account must not be promotable");
    let unknown = grant_admin(DatabaseExecutor::from(&txn), "never-existed@example.com")
        .await
        .expect_err("an unknown address must not be promotable");

    // The address is factored out of both before they are compared, and that is the whole
    // test. The two cases *cannot* be provoked with the same address — one account exists and
    // the other does not, by construction — so the raw strings always differ on the address
    // alone, and comparing them unnormalised would pass against two messages that are
    // otherwise word-for-word identical. That is exactly the collapse this test is here to
    // catch, and it is a silent one: both cases still fail, and both still exit non-zero.
    //
    // The divergence is deliberate (§21): a departure from the opaque-401 posture the
    // credential endpoints hold, safe because there is no attacker on this surface, only
    // somebody who already has shell access to the host and who is owed the difference
    // between "you typed the wrong address" and "that account was retired".
    let retired_wording = retired.to_string().replace("gone@example.com", "<address>");
    let unknown_wording = unknown
        .to_string()
        .replace("never-existed@example.com", "<address>");

    assert_ne!(
        retired_wording, unknown_wording,
        "a retired account and an unknown address must be told apart by the wording of the \
         failure, not only by the address embedded in it"
    );
}

// === Case 6: already elevated is a no-op that writes no row ====================

#[tokio::test]
async fn promoting_an_already_elevated_account_writes_no_row() {
    let (_conn, txn) = migrated().await;
    let seeded = seed(&txn, "already@example.com", UserRole::Admin).await;
    // One unrelated update first, under a *concrete* actor. Without it both audit columns
    // would be `NULL` going in, and "unchanged" would be indistinguishable from "still never
    // written" — a re-stamp would be caught, but only by accident of the before-value being
    // absent. Giving the row a real prior author and a real prior timestamp makes the
    // comparison below a genuine byte-for-byte one in both directions.
    users(&txn, common::actor_session("7"))
        .update(user::ActiveModel {
            user_id: Set(seeded.user_id),
            full_name: Set("Renamed Before The Promotion".to_owned()),
            ..Default::default()
        })
        .await
        .expect("the arranging update succeeds");
    let before = reload(&txn, seeded.user_id).await;
    assert!(
        before.updated_on.is_some() && before.updated_by.as_deref() == Some("7"),
        "arrangement: the row carries a concrete prior audit stamp"
    );

    let outcome = grant_admin(DatabaseExecutor::from(&txn), "already@example.com")
        .await
        .expect("an account that already holds the role succeeds — it is a no-op, not an error");

    assert_eq!(
        outcome,
        GrantAdminOutcome::AlreadyAdministrator {
            email: "already@example.com".to_owned()
        }
    );
    // THE ASSERTION THE BOX ASKS FOR, and it is not the exit code. A `grant-admin` that
    // issued its `UPDATE` unconditionally would still return `AlreadyAdministrator` and still
    // exit 0 while re-stamping `updated_on` and overwriting a real author with the empty
    // string — so a deploy script running it on every deploy would rewrite the audit history
    // of accounts it never changed. Only the columns catch that.
    let after = reload(&txn, seeded.user_id).await;
    assert_eq!(
        after.updated_on, before.updated_on,
        "a no-op must not re-stamp updated_on"
    );
    assert_eq!(
        after.updated_by, before.updated_by,
        "a no-op must not overwrite the recorded author"
    );
    assert_eq!(after.user_type, UserRole::Admin, "the role is unchanged");
}
