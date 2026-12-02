use axum::response::IntoResponse;

use super::*;
use crate::core::enums::UserRole;
use crate::core::services::general::reference_data::MockIReferenceDataService;

/// A segment no grammar in §4 admits, carrying the two characters that matter: a `:`, the
/// one character that could reach another subsystem's Redis namespace (§7), and a newline,
/// the decoded form of the `%0A` a caller sends. Also a sentinel — it appears nowhere else,
/// so a body or a log line that echoed it would be unmistakable.
const A_REJECTED_SEGMENT: &str = "countries:rl\nZZZ_sentinel";

fn service(mock: MockIReferenceDataService) -> State<Arc<dyn IReferenceDataService>> {
    State(Arc::new(mock))
}

/// Two entries in the order the service chose — `(name, lookup_id)` ascending (§5). This
/// fixture only has to preserve it.
fn two_entries() -> Vec<LookupSummary> {
    vec![
        LookupSummary {
            id: 2,
            code: "gb".to_owned(),
            name: "United Kingdom".to_owned(),
        },
        LookupSummary {
            id: 1,
            code: "pt".to_owned(),
            name: "Portugal".to_owned(),
        },
    ]
}

#[tokio::test]
async fn a_category_is_served_as_the_service_returned_it() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_lookups()
        .times(1)
        .returning(|_category| Ok(two_entries()));

    let Json(served) = lookups(Path("countries".to_owned()), service(mock))
        .await
        .expect("the category read succeeds");

    assert_eq!(served, two_entries());
}

#[tokio::test]
async fn an_unknown_category_is_an_empty_array_and_not_a_404() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_lookups()
        .times(1)
        .returning(|_category| Ok(Vec::new()));

    let Json(served) = lookups(Path("no_such_category".to_owned()), service(mock))
        .await
        .expect("an unknown category is a 200");

    assert!(served.is_empty());
}

#[tokio::test]
async fn a_malformed_category_is_rejected_before_the_service_is_called() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_lookups().times(0);

    let error = lookups(Path(A_REJECTED_SEGMENT.to_owned()), service(mock))
        .await
        .expect_err("a segment that is not a category name is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["type"]),
        "expected a boundary validation failure naming `type`, got {error:?}"
    );
}

#[tokio::test]
async fn the_rejection_neither_renders_nor_names_the_segment_it_rejected() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_lookups().times(0);

    let error = lookups(Path(A_REJECTED_SEGMENT.to_owned()), service(mock))
        .await
        .expect_err("a segment that is not a category name is rejected");

    let response = error.into_response();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the error body is finite");
    let body = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

    assert!(
        !body.contains("ZZZ_sentinel") && !body.contains('\n'),
        "the rejected segment reached the response body: {body}"
    );
    assert!(
        body.contains("VALIDATION"),
        "the stable wire code went missing from the body: {body}"
    );
}

#[tokio::test]
async fn a_mixed_case_category_reaches_the_service_lowercased() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_lookups()
        .withf(|category| category.as_str() == "document_types")
        .times(1)
        .returning(|_category| Ok(Vec::new()));

    let served = lookups(Path("Document_Types".to_owned()), service(mock)).await;

    assert!(
        served.is_ok(),
        "the mixed-case category was served: {served:?}"
    );
}

#[tokio::test]
async fn a_persistence_fault_surfaces_unaltered() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_lookups().returning(|_category| {
        Err(AppError::Database(sea_orm::DbErr::Custom(
            "a persistence fault".to_owned(),
        )))
    });

    let error = lookups(Path("countries".to_owned()), service(mock))
        .await
        .expect_err("a persistence fault is an error");

    assert!(matches!(error, AppError::Database(_)));
}

fn an_administrator() -> CurrentUser {
    CurrentUser {
        user_id: 7,
        role: UserRole::Admin,
    }
}

fn an_ordinary_user() -> CurrentUser {
    CurrentUser {
        user_id: 8,
        role: UserRole::User,
    }
}

fn a_create_body() -> Result<Json<CreateLookupRequest>, JsonRejection> {
    Ok(Json(CreateLookupRequest {
        lookup_type: "countries".to_owned(),
        code: "pt".to_owned(),
        name: "Portugal".to_owned(),
    }))
}

fn an_update_body() -> Result<Json<UpdateLookupRequest>, JsonRejection> {
    Ok(Json(UpdateLookupRequest {
        code: "pt".to_owned(),
        name: "Portugal".to_owned(),
    }))
}

fn a_created_entry() -> LookupSummary {
    LookupSummary {
        id: 1,
        code: "pt".to_owned(),
        name: "Portugal".to_owned(),
    }
}

#[tokio::test]
async fn a_create_answers_201_with_the_created_entry() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_lookup()
        .withf(|_actor, category, code, name| {
            category.as_str() == "countries" && code == "pt" && name == "Portugal"
        })
        .times(1)
        .returning(|_actor, _category, _code, _name| Ok(a_created_entry()));

    let (status, Json(created)) = create_lookup(an_administrator(), service(mock), a_create_body())
        .await
        .expect("the create succeeds");

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created, a_created_entry());
}

#[tokio::test]
async fn a_create_with_a_malformed_category_never_reaches_the_service() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_lookup().times(0);

    let body = Ok(Json(CreateLookupRequest {
        lookup_type: A_REJECTED_SEGMENT.to_owned(),
        code: "pt".to_owned(),
        name: "Portugal".to_owned(),
    }));

    let error = create_lookup(an_administrator(), service(mock), body)
        .await
        .expect_err("a malformed category is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["type"]),
        "expected the category rejection, got {error:?}"
    );
}

#[tokio::test]
async fn a_create_with_a_body_that_fails_a_bound_never_reaches_the_service() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_lookup().times(0);

    let body = Ok(Json(CreateLookupRequest {
        lookup_type: "countries".to_owned(),
        code: "pt".to_owned(),
        name: "   ".to_owned(),
    }));

    let error = create_lookup(an_administrator(), service(mock), body)
        .await
        .expect_err("a blank name is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["name"]),
        "expected the name rejection, got {error:?}"
    );
}

#[tokio::test]
async fn a_collision_surfaces_as_a_conflict_unaltered() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_lookup()
        .returning(|_actor, _category, _code, _name| Err(AppError::Conflict));

    let error = create_lookup(an_administrator(), service(mock), a_create_body())
        .await
        .expect_err("a colliding code is an error");

    assert!(matches!(error, AppError::Conflict));
}

#[tokio::test]
async fn an_ordinary_caller_is_refused_by_the_handler_itself() {
    for outcome in [
        {
            let mut mock = MockIReferenceDataService::new();
            mock.expect_create_lookup().times(0);
            create_lookup(an_ordinary_user(), service(mock), a_create_body())
                .await
                .err()
        },
        {
            let mut mock = MockIReferenceDataService::new();
            mock.expect_update_lookup().times(0);
            update_lookup(
                an_ordinary_user(),
                Path("1".to_owned()),
                service(mock),
                an_update_body(),
            )
            .await
            .err()
        },
        {
            let mut mock = MockIReferenceDataService::new();
            mock.expect_delete_lookup().times(0);
            delete_lookup(an_ordinary_user(), Path("1".to_owned()), service(mock))
                .await
                .err()
        },
    ] {
        assert!(
            matches!(outcome, Some(AppError::Forbidden)),
            "an ordinary caller reached an administrator operation: {outcome:?}"
        );
    }
}

#[tokio::test]
async fn an_update_answers_200_with_the_updated_entry() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_update_lookup()
        .withf(|_actor, id, code, name| *id == 42 && code == "pt" && name == "Portugal")
        .times(1)
        .returning(|_actor, id, code, name| {
            Ok(LookupSummary {
                id,
                code: code.to_owned(),
                name: name.to_owned(),
            })
        });

    let Json(updated) = update_lookup(
        an_administrator(),
        Path("42".to_owned()),
        service(mock),
        an_update_body(),
    )
    .await
    .expect("the update succeeds");

    assert_eq!(updated.id, 42);
    assert_eq!(updated.code, "pt");
}

#[tokio::test]
async fn a_missing_row_is_a_404_from_either_by_id_route() {
    let mut updating = MockIReferenceDataService::new();
    updating
        .expect_update_lookup()
        .returning(|_actor, _id, _code, _name| Err(AppError::NotFound));

    let error = update_lookup(
        an_administrator(),
        Path("999".to_owned()),
        service(updating),
        an_update_body(),
    )
    .await
    .expect_err("an unknown id is an error");
    assert!(matches!(error, AppError::NotFound));

    let mut deleting = MockIReferenceDataService::new();
    deleting
        .expect_delete_lookup()
        .returning(|_actor, _id| Err(AppError::NotFound));

    let error = delete_lookup(
        an_administrator(),
        Path("999".to_owned()),
        service(deleting),
    )
    .await
    .expect_err("an unknown id is an error");
    assert!(matches!(error, AppError::NotFound));
}

#[tokio::test]
async fn a_non_numeric_id_is_a_422_naming_id_and_not_axums_own_400() {
    for raw in ["abc", "1.5", "", "9999999999999999999999", "-", "7 "] {
        let mut updating = MockIReferenceDataService::new();
        updating.expect_update_lookup().times(0);

        let error = update_lookup(
            an_administrator(),
            Path(raw.to_owned()),
            service(updating),
            an_update_body(),
        )
        .await
        .expect_err("a non-numeric id is rejected");

        assert!(
            matches!(&error, AppError::Validation { fields } if fields == &vec![ID_FIELD]),
            "{raw:?} should be a 422 naming `id`, got {error:?}"
        );

        let mut deleting = MockIReferenceDataService::new();
        deleting.expect_delete_lookup().times(0);

        let error = delete_lookup(an_administrator(), Path(raw.to_owned()), service(deleting))
            .await
            .expect_err("a non-numeric id is rejected");

        assert!(
            matches!(&error, AppError::Validation { fields } if fields == &vec![ID_FIELD]),
            "{raw:?} should be a 422 naming `id`, got {error:?}"
        );
    }
}

#[tokio::test]
async fn a_negative_id_is_well_formed_and_the_service_decides() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_delete_lookup()
        .withf(|_actor, id| *id == -1)
        .times(1)
        .returning(|_actor, _id| Err(AppError::NotFound));

    let error = delete_lookup(an_administrator(), Path("-1".to_owned()), service(mock))
        .await
        .expect_err("no row has a negative id");

    assert!(matches!(error, AppError::NotFound));
}

#[tokio::test]
async fn a_delete_answers_204_with_no_body() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_delete_lookup()
        .withf(|_actor, id| *id == 42)
        .times(1)
        .returning(|_actor, _id| Ok(()));

    let status = delete_lookup(an_administrator(), Path("42".to_owned()), service(mock))
        .await
        .expect("the delete succeeds");

    assert_eq!(status, StatusCode::NO_CONTENT);

    let response = status.into_response();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body is finite");
    assert!(bytes.is_empty(), "a 204 carries no body");
}

#[tokio::test]
async fn the_acting_administrator_is_the_one_the_service_receives() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_lookup()
        .withf(|actor, _category, _code, _name| actor.session().actor_id() == "7")
        .times(1)
        .returning(|_actor, _category, _code, _name| Ok(a_created_entry()));

    let (status, _) = create_lookup(an_administrator(), service(mock), a_create_body())
        .await
        .expect("the create succeeds");

    assert_eq!(status, StatusCode::CREATED);
}
