use chrono::{Duration, TimeZone};
use sea_orm::{DatabaseBackend, MockDatabase};

use super::*;
use crate::core::settings::session::SessionContext;
use crate::infrastructure::persistence::RepositoryFactory;

/// A fixed instant, so the refusal's three cases are written against one clock and the
/// test reads as arithmetic rather than as timing.
fn instant() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 21, 12, 0, 0)
        .single()
        .expect("2026-09-21T12:00:00Z is a real, unambiguous UTC instant")
}

/// §5 step 4: a lease that does not end strictly after `now` is refused, and **no
/// statement is issued**.
#[tokio::test]
async fn a_lease_that_does_not_outlast_now_is_refused_before_any_statement() {
    let now = instant();
    let connection = MockDatabase::new(DatabaseBackend::Postgres).into_connection();
    let repository = RepositoryFactory::new(connection.clone())
        .repository::<outbox_message::Entity>(&SessionContext::anonymous());

    for lease_until in [now, now - Duration::seconds(1), now - Duration::days(1)] {
        let refused = repository.claim_next(now, lease_until).await;

        let error = refused.expect_err("a lease ending at or before `now` excludes nobody");
        assert!(
            matches!(error, AppError::Database(_)),
            "the refusal is the coarse internal fault `jwt::sign` returns, not a new \
             variant and not a client-facing code, got: {error:?}"
        );
        assert_eq!(
            error.to_string(),
            "database error",
            "`AppError::Database`'s Display is opaque; the detail belongs in the source \
             chain and never in a rendered body (security.md §11)"
        );
    }

    assert!(
        connection.into_transaction_log().is_empty(),
        "the refusal is checked before the candidate read, so a broken lease computation \
         leaves the row — and its attempt budget — untouched"
    );
}

/// The complement, so the test above pins the *boundary* rather than merely "some leases
/// are refused": one microsecond past `now` is accepted, and the method gets as far as
/// issuing the candidate read.
#[tokio::test]
async fn a_lease_one_microsecond_past_now_is_accepted_and_reads_once() {
    let now = instant();
    let connection = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results::<outbox_message::Model, Vec<_>, _>([vec![]])
        .into_connection();
    let repository = RepositoryFactory::new(connection.clone())
        .repository::<outbox_message::Entity>(&SessionContext::anonymous());

    let claimed = repository
        .claim_next(now, now + Duration::microseconds(1))
        .await
        .expect("a lease strictly after `now` is a valid claim window");

    assert!(
        claimed.is_none(),
        "nothing is due, so the claim is `None` and the worker's pass is idle"
    );
    assert_eq!(
        connection.into_transaction_log().len(),
        1,
        "an empty queue costs the candidate read and nothing else — no guarded update is \
         issued when there is no candidate to address"
    );
}
