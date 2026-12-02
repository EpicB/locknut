use chrono::Utc;

use super::*;
use crate::core::enums::UserRole;

#[tokio::test]
async fn the_user_service_is_mockable_and_returns_a_profile() {
    let profile = user::Model {
        user_id: 7,
        email: "person@example.com".to_owned(),
        password_hash: "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$c29tZWhhc2g".to_owned(),
        full_name: "A Person".to_owned(),
        user_type: UserRole::User,
        last_login: None,
        created_on: Utc::now(),
        created_by: String::new(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
        session_version: 0,
    };

    let mut users = MockIUserService::new();
    users
        .expect_get_by_id()
        .returning(move |_session, _id| Ok(profile.clone()));

    let session = SessionContext::for_actor("7");
    let loaded = users
        .get_by_id(&session, 7)
        .await
        .expect("the mocked read returns a profile");

    assert_eq!(loaded.user_id, 7);
    assert_eq!(loaded.email, "person@example.com");
    assert_eq!(loaded.user_type, UserRole::User);
}
