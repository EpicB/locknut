use super::*;
use crate::core::enums::UserRole;
use crate::web::middlewares::current_user::CurrentUser;

#[tokio::test]
async fn a_mocked_category_read_sees_the_validated_category_in_its_predicate() {
    let mut reference_data = MockIReferenceDataService::new();
    reference_data
        .expect_lookups()
        .withf(|category| category.as_str() == "country")
        .times(1)
        .returning(|_category| Ok(Vec::new()));

    let category = LookupType::parse("COUNTRY").expect("a valid category name");
    let served = reference_data.lookups(&category).await;

    assert!(
        matches!(served, Ok(ref entries) if entries.is_empty()),
        "the mocked category read answered: {served:?}"
    );
}

#[tokio::test]
async fn a_mocked_lookup_write_takes_an_admin_actor_and_can_refuse_with_a_conflict() {
    let admin = AdminActor::elevate(&CurrentUser {
        user_id: 7,
        role: UserRole::Admin,
    })
    .expect("an administrator elevates");

    let ordinary = AdminActor::elevate(&CurrentUser {
        user_id: 8,
        role: UserRole::User,
    });
    assert!(
        matches!(ordinary, Err(AppError::Forbidden)),
        "an ordinary role cannot mint the proof these methods require: {ordinary:?}"
    );

    let mut reference_data = MockIReferenceDataService::new();
    reference_data
        .expect_create_lookup()
        .withf(|_actor, category, code, name| {
            category.as_str() == "country" && code == "pt" && name == "Portugal"
        })
        .times(1)
        .returning(|_actor, _category, _code, _name| Err(AppError::Conflict));

    let category = LookupType::parse("country").expect("a valid category name");
    let refused = reference_data
        .create_lookup(&admin, &category, "pt", "Portugal")
        .await;

    assert!(
        matches!(refused, Err(AppError::Conflict)),
        "the mocked create refused with the collision variant: {refused:?}"
    );
}
