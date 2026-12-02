//! **Repository tier for `resource_keys`** — the two properties the administrator listing rests
//! on, one tier below the service that issues it (reference-data-crud technical-spec §5, §12, §19;
//! tasks.md box 23). **Bare `§` references in this file are to that spec.**
//!
//! `tests/lookup_repository.rs` is the harness this file copies, for its reason: the **real**
//! migration set ([`Migrator::up`]) is applied inside a transaction that is always rolled back, so
//! every statement runs against the exact table, partial index and check constraints a deployment
//! gets, and Postgres's transactional DDL takes the whole schema away again when the transaction
//! drops. No teardown, no ordering dependency between tests, and `app_test` stays at zero applied
//! migrations — which `tests/migrations.rs` asserts and would notice. This suite drives no router,
//! so D26's private-schema exception does not apply: the rolled-back transaction is the isolation,
//! exactly as D26 says it stays for this tier.
//!
//! ## The two cases
//!
//! 1. **The paged total count is the match count, whatever page is asked for.** `total_count` is
//!    `COUNT(*)` over the filtered set *before* `OFFSET`/`LIMIT`, so page two of a five-row set
//!    still reports five, and a page past the end reports five and no rows. A count taken after
//!    pagination would agree with the correct implementation on page one and on nothing else,
//!    which is why the assertion is made on every page rather than the first. Two rows outside the
//!    filter are seeded as well: without them a count that ignored the filter entirely and returned
//!    `COUNT(*)` over the table would pass.
//! 2. **A retired key is absent from the page and from the count.** D16's filter applies to
//!    `get_data_table` as it does to every other read (CLAUDE rule 5), and a count that saw
//!    soft-deleted rows would report a total the caller can never page to. The retirement goes
//!    through `Repository::delete`, so no fixture here writes `is_deleted` by hand.
//!
//! ## What is deliberately *not* here: the `%` search
//!
//! Box 23 names the literal-`%` search at this tier too, and it is **not in this file**. The
//! escaping lives in `key_search_pattern`, which is private to `src/services/general/reference_data.rs`,
//! so an integration binary cannot call it and the only production entry point that builds the
//! pattern is `IReferenceDataService::list_resource_keys` — which holds a `RepositoryFactory` over
//! a *pooled* connection and therefore cannot see this file's transaction (D26's reason). A
//! repository-tier version would have to spell the pattern out again in the test, and would then
//! assert that SeaORM's `ESCAPE` clause works while a production path that had stopped escaping
//! passed unchanged. It is in `tests/resource_keys.rs` instead, driving the real read against a
//! real database, asserting on the **rows returned**.
//!
//! [`Migrator::up`]: sea_orm_migration::MigratorTrait::up

mod common;

use sea_orm::{
    ActiveValue::Set, ColumnTrait, DatabaseConnection, DatabaseExecutor, DatabaseTransaction,
    IntoActiveModel,
};
use sea_orm_migration::MigratorTrait;

use rust_backend::core::entities::resource_key;
use rust_backend::core::settings::session::SessionContext;
use rust_backend::infrastructure::persistence::{Q, Repository, RepositoryEntity};
use rust_backend::migrations::Migrator;

// === Fixture values ============================================================

/// The actor every row in this suite is written by. A `VARCHAR(64) NOT NULL` audit column, so a
/// bare id is what production puts there (technical-spec §1).
const AUTHOR: &str = "11";

/// The five identifiers case 1 pages through, **in the order `key` ascending puts them in** —
/// which is what lets the concatenation of the three non-empty pages be compared against this
/// array directly. Written in sorted order rather than sorted by the test, because an expectation
/// the test computes could only ever agree with itself.
const MATCHING_KEYS: [&str; 5] = [
    "MENU.ACCOUNT",
    "MENU.HELP",
    "MENU.HOME",
    "MENU.LOGOUT",
    "MENU.SETTINGS",
];

/// Two identifiers **outside** case 1's filter. They are what stops the test passing against an
/// implementation that counted the whole table: seven rows exist, five match, and the assertion is
/// that the count is five.
const OTHER_KEYS: [&str; 2] = ["FOOTER.LEGAL", "HEADER.TITLE"];

/// Case 1's page size. Chosen so five rows do not divide evenly into whole pages: the last page
/// holds one row, and the page after it holds none — the two shapes a count taken *after*
/// pagination would get wrong.
const PAGE_SIZE: u64 = 2;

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

/// A `resource_keys` `ActiveModel` with only the caller-supplied column set.
///
/// The primary key, both audit pairs and the soft-delete pair are left unset, so the database
/// assigns the key and applies its defaults and the **repository** stamps the audit — never this
/// helper (CLAUDE rule 6). `key` is not lower-cased anywhere: unlike `languages.code` it is matched
/// by exact equality against a literal in client source, and there is no check constraint.
fn new_key(key: &str) -> resource_key::ActiveModel {
    resource_key::ActiveModel {
        key: Set(key.to_owned()),
        ..Default::default()
    }
}

/// Writes every identifier in `keys`, in order, returning the rows.
async fn seed_keys(
    repo: &Repository<resource_key::Entity, DatabaseExecutor<'_>>,
    keys: &[&str],
) -> Vec<resource_key::Model> {
    let mut rows = Vec::with_capacity(keys.len());
    for key in keys {
        rows.push(
            repo.add(new_key(key))
                .await
                .expect("the insert succeeds against the real resource_keys table"),
        );
    }
    rows
}

// === Case 1: the total count is the match count, on every page ==================

/// **`total_count` is the number of matching rows, not the number of returned ones** (§5, §12).
///
/// The administrator listing pages, and the SPA's pager divides that count by its page size to
/// decide how many pages exist. A count taken after `OFFSET`/`LIMIT` would be right on the first
/// page of a full set and wrong everywhere else — so this walks all four pages of a five-row set,
/// including the short one and the empty one past the end, and asserts the same total each time.
///
/// The filter is `is_in` over the five expected identifiers rather than a `LIKE` prefix: this tier
/// is about `get_data_table`, and a filter that needed escaping would drag the question of *which*
/// filter into a test that is not about it (`tests/resource_keys.rs` owns that). Two further rows
/// exist outside it, so a count that ignored the filter would report seven.
///
/// Concatenating the pages and comparing the result against the seeded order is the second half of
/// the claim, and the reason `order_asc` is here at all: pagination without a total order returns
/// an arbitrary subset per page, and a suite that only counted rows would never see it.
#[tokio::test]
async fn the_paged_total_count_is_the_match_count_whatever_page_is_asked_for() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<resource_key::Entity>(&txn, common::actor_session(AUTHOR));
    seed_keys(&repo, &MATCHING_KEYS).await;
    seed_keys(&repo, &OTHER_KEYS).await;

    let mut walked: Vec<String> = Vec::new();
    for (index, expected_rows) in [(0, 2), (1, 2), (2, 1), (3, 0)] {
        let page = repo
            .get_data_table::<resource_key::Model>(
                Q::<resource_key::Entity>::new()
                    .filter(resource_key::Column::Key.is_in(MATCHING_KEYS))
                    .order_asc(resource_key::Column::Key)
                    .page(index, PAGE_SIZE),
            )
            .await
            .expect("the paged read succeeds");

        assert_eq!(
            page.total_count,
            MATCHING_KEYS.len() as u64,
            "page {index} reported {} matches: the count is taken over the filtered set before \
             OFFSET/LIMIT, so it does not change with the page asked for — and the two rows \
             outside the filter are not part of it",
            page.total_count
        );
        assert_eq!(
            page.data.len(),
            expected_rows,
            "page {index} returned {} rows rather than {expected_rows}",
            page.data.len()
        );

        walked.extend(page.data.into_iter().map(|row| row.key));
    }

    assert_eq!(
        walked, MATCHING_KEYS,
        "the pages did not partition the matches in key order: a client walking them would see a \
         row twice and another not at all"
    );
}

// === Case 2: a retired key is outside both the page and the count ===============

/// **A soft-deleted identifier is absent from the page *and* from `total_count`** (D16, CLAUDE
/// rule 5).
///
/// D16's filter is applied by the repository to every read, this one included, and the count and
/// the page are two separate statements — so an implementation could filter one and not the other.
/// That failure is invisible to a test asserting only on rows: the caller sees three, is told there
/// are four, and pages forever toward a row that does not exist.
///
/// The retirement goes through `Repository::delete(.., false)`, which is the only way a key is ever
/// removed (§6) and the only way this fixture can set `is_deleted` without writing it by hand. The
/// page size is comfortably larger than the set, so nothing here turns on pagination — case 1 owns
/// that.
#[tokio::test]
async fn a_retired_key_is_absent_from_both_the_page_and_the_total_count() {
    let (_conn, txn) = migrated().await;
    let repo = make_repo::<resource_key::Entity>(&txn, common::actor_session(AUTHOR));
    let rows = seed_keys(&repo, &["MENU.HELP", "MENU.HOME", "MENU.LOGOUT"]).await;
    let retired = rows
        .into_iter()
        .nth(1)
        .expect("the middle row was just written");

    repo.delete(retired.into_active_model(), false)
        .await
        .expect("the soft delete succeeds");

    let page = repo
        .get_data_table::<resource_key::Model>(
            Q::<resource_key::Entity>::new()
                .order_asc(resource_key::Column::Key)
                .page(0, 10),
        )
        .await
        .expect("the paged read succeeds");

    assert_eq!(
        page.data.into_iter().map(|row| row.key).collect::<Vec<_>>(),
        vec!["MENU.HELP".to_owned(), "MENU.LOGOUT".to_owned()],
        "the retired identifier came back from a default read (D16)"
    );
    assert_eq!(
        page.total_count, 2,
        "the count included the retired row: the page holds two and the client is told there are \
         three, so its pager offers a page that can never be filled"
    );
}
