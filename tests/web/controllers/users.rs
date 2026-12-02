use chrono::Utc;

use super::*;
use crate::core::entities::user;
use crate::core::enums::UserRole;
use crate::core::services::general::user::MockIUserService;

/// A `user::Model` with every field set, including a realistic Argon2id PHC
/// `password_hash` — the value the response type omits. The PHC string starts with `$`,
/// outside the secret scanner's value class, so this line is not flagged.
fn sample_profile(user_id: i64, full_name: &str) -> user::Model {
    let stored_hash = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$c29tZWhhc2g".to_owned();
    user::Model {
        user_id,
        email: "person@example.com".to_owned(),
        password_hash: stored_hash,
        full_name: full_name.to_owned(),
        user_type: UserRole::User,
        last_login: None,
        created_on: Utc::now(),
        created_by: String::new(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
        session_version: 0,
    }
}

/// The verified identity a guarded handler receives. Fields are `pub`, so a test builds
/// one directly rather than routing a token through the guard (mirrors `controllers/auth.rs`'s
/// direct handler calls).
fn current(user_id: i64) -> CurrentUser {
    CurrentUser {
        user_id,
        role: UserRole::User,
    }
}

fn service(mock: MockIUserService) -> State<Arc<dyn IUserService>> {
    State(Arc::new(mock))
}

#[tokio::test]
async fn me_returns_the_mapped_profile() {
    let mut mock = MockIUserService::new();
    mock.expect_get_by_id()
        .returning(|_session, id| Ok(sample_profile(id, "A Person")));

    let Json(profile) = me(current(7), service(mock))
        .await
        .expect("the profile read succeeds");

    assert_eq!(profile.id, 7);
    assert_eq!(profile.email, "person@example.com");
    assert_eq!(profile.full_name, "A Person");
    assert_eq!(profile.role, "user");
}

#[tokio::test]
async fn update_me_returns_the_updated_profile() {
    let mut mock = MockIUserService::new();
    mock.expect_update_profile()
        .returning(|_session, id, full_name| Ok(sample_profile(id, full_name)));

    let body = UpdateProfileRequest {
        full_name: "New Name".to_owned(),
    };

    let Json(profile) = update_me(current(7), service(mock), Ok(Json(body)))
        .await
        .expect("the profile update succeeds");

    assert_eq!(profile.id, 7);
    assert_eq!(profile.full_name, "New Name");
}

#[tokio::test]
async fn update_me_maps_a_forbidden_from_the_service() {
    let mut mock = MockIUserService::new();
    mock.expect_update_profile()
        .returning(|_session, _id, _full_name| Err(AppError::Forbidden));

    let body = UpdateProfileRequest {
        full_name: "New Name".to_owned(),
    };

    let error = update_me(current(7), service(mock), Ok(Json(body)))
        .await
        .expect_err("a forbidden update is rejected");

    assert!(matches!(error, AppError::Forbidden));
}

#[tokio::test]
async fn a_blank_name_is_rejected_at_the_boundary_before_the_service() {
    let mock = MockIUserService::new();

    let body = UpdateProfileRequest {
        full_name: String::new(),
    };

    let error = update_me(current(7), service(mock), Ok(Json(body)))
        .await
        .expect_err("a blank name fails validation");

    assert!(matches!(
        error,
        AppError::Validation { ref fields } if fields.contains(&"full_name")
    ));
}
