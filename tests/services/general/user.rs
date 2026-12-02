use sea_orm::{DatabaseBackend, MockDatabase};

use super::*;

/// A service over a mock connection with **no** queued results. The ownership check
/// returns before any statement runs, so the mock is never driven — a query reaching it
/// would not produce `Forbidden`, which is exactly what these tests pin: the check is a
/// pure guard in front of persistence (technical-spec §10, security §4).
fn service_over_mock() -> UserService {
    let connection = MockDatabase::new(DatabaseBackend::Postgres).into_connection();
    UserService::new(RepositoryFactory::new(connection))
}

#[tokio::test]
async fn updating_another_users_profile_is_forbidden_before_any_query() {
    let service = service_over_mock();
    let session = SessionContext::for_actor("1");

    let error = service
        .update_profile(&session, 2, "New Name")
        .await
        .expect_err("owning a different account is forbidden");

    assert!(matches!(error, AppError::Forbidden));
}

#[tokio::test]
async fn an_anonymous_session_cannot_update_a_profile() {
    let service = service_over_mock();
    let session = SessionContext::anonymous();

    let error = service
        .update_profile(&session, 1, "New Name")
        .await
        .expect_err("an anonymous session owns no account");

    assert!(matches!(error, AppError::Forbidden));
}
