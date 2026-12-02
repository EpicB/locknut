use axum::response::IntoResponse;

use super::*;
use crate::core::enums::UserRole;
use crate::core::services::general::localization::MockILocalizationService;
use crate::core::services::general::reference_data::MockIReferenceDataService;

/// A segment no grammar in §11 admits, carrying the two characters that matter: a `:`, which
/// is the one character that could reach another subsystem's Redis namespace (§5), and a
/// newline, which is the decoded form of the `%0A` a caller sends. Also a sentinel — it
/// appears nowhere else, so a body or a log line that echoed it would be unmistakable.
const A_REJECTED_SEGMENT: &str = "en:rl\nZZZ_sentinel";

fn service(mock: MockILocalizationService) -> State<Arc<dyn ILocalizationService>> {
    State(Arc::new(mock))
}

/// Two summaries in `code` order, as the service hands them back — the ordering is the
/// service's (§4) and this fixture only has to preserve it.
fn two_languages() -> Vec<LanguageSummary> {
    vec![
        LanguageSummary {
            code: "en".to_owned(),
            name: "English".to_owned(),
            is_rtl: false,
            is_default: true,
        },
        LanguageSummary {
            code: "pt-br".to_owned(),
            name: "Português".to_owned(),
            is_rtl: false,
            is_default: false,
        },
    ]
}

#[tokio::test]
async fn the_language_list_is_served_as_the_service_returned_it() {
    let mut mock = MockILocalizationService::new();
    mock.expect_languages()
        .times(1)
        .returning(|| Ok(two_languages()));

    let Json(served) = languages(service(mock))
        .await
        .expect("the language list read succeeds");

    assert_eq!(served, two_languages());
}

#[tokio::test]
async fn an_empty_language_list_is_a_success_and_not_a_404() {
    let mut mock = MockILocalizationService::new();
    mock.expect_languages()
        .times(1)
        .returning(|| Ok(Vec::new()));

    let Json(served) = languages(service(mock))
        .await
        .expect("an empty catalogue of languages is a 200");

    assert!(served.is_empty());
}

#[tokio::test]
async fn a_persistence_fault_in_the_language_list_surfaces_unaltered() {
    let mut mock = MockILocalizationService::new();
    mock.expect_languages().returning(|| {
        Err(AppError::Database(sea_orm::DbErr::Custom(
            "a persistence fault".to_owned(),
        )))
    });

    let error = languages(service(mock))
        .await
        .expect_err("a persistence fault is an error");

    assert!(matches!(error, AppError::Database(_)));
}

#[tokio::test]
async fn a_malformed_language_code_is_rejected_before_the_service_is_called() {
    let mut mock = MockILocalizationService::new();
    mock.expect_resources().times(0);

    let error = resources(Path(A_REJECTED_SEGMENT.to_owned()), service(mock))
        .await
        .expect_err("a segment that is not a language tag is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["lang"]),
        "expected a boundary validation failure naming `lang`, got {error:?}"
    );
}

#[tokio::test]
async fn the_rejection_neither_renders_nor_names_the_segment_it_rejected() {
    let mut mock = MockILocalizationService::new();
    mock.expect_resources().times(0);

    let error = resources(Path(A_REJECTED_SEGMENT.to_owned()), service(mock))
        .await
        .expect_err("a segment that is not a language tag is rejected");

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
async fn a_mixed_case_code_reaches_the_service_lowercased() {
    let mut mock = MockILocalizationService::new();
    mock.expect_resources()
        .withf(|code| code.as_str() == "pt-br")
        .times(1)
        .returning(|_code| Ok(BTreeMap::new()));

    let served = resources(Path("PT-br".to_owned()), service(mock)).await;

    assert!(served.is_ok(), "the mixed-case code was served: {served:?}");
}

#[tokio::test]
async fn a_catalogue_is_served_as_the_map_itself() {
    let mut mock = MockILocalizationService::new();
    mock.expect_resources().times(1).returning(|_code| {
        Ok(BTreeMap::from([
            ("GENERAL_CANCEL".to_owned(), "Cancel".to_owned()),
            ("GENERAL_SAVE".to_owned(), "Save".to_owned()),
        ]))
    });

    let Json(served) = resources(Path("en".to_owned()), service(mock))
        .await
        .expect("the catalogue read succeeds");

    assert_eq!(served.get("GENERAL_SAVE").map(String::as_str), Some("Save"));
    assert_eq!(
        served.get("GENERAL_CANCEL").map(String::as_str),
        Some("Cancel")
    );
    assert_eq!(served.len(), 2);
}

#[tokio::test]
async fn a_live_language_with_no_strings_is_an_empty_map_and_not_a_404() {
    let mut mock = MockILocalizationService::new();
    mock.expect_resources()
        .times(1)
        .returning(|_code| Ok(BTreeMap::new()));

    let Json(served) = resources(Path("en".to_owned()), service(mock))
        .await
        .expect("a live language with no strings is a 200");

    assert!(served.is_empty());
}

#[tokio::test]
async fn an_unresolved_language_surfaces_as_the_service_not_found() {
    let mut mock = MockILocalizationService::new();
    mock.expect_resources()
        .times(1)
        .returning(|_code| Err(AppError::NotFound));

    let error = resources(Path("zz".to_owned()), service(mock))
        .await
        .expect_err("an unknown language code is an error");

    assert!(matches!(error, AppError::NotFound));
}

fn reference_data(mock: MockIReferenceDataService) -> State<Arc<dyn IReferenceDataService>> {
    State(Arc::new(mock))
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

fn a_create_body() -> Result<Json<CreateLanguageRequest>, JsonRejection> {
    Ok(Json(CreateLanguageRequest {
        code: "pt-br".to_owned(),
        name: "Português".to_owned(),
        is_rtl: false,
    }))
}

fn an_update_body() -> Result<Json<UpdateLanguageRequest>, JsonRejection> {
    Ok(Json(UpdateLanguageRequest {
        name: "Português (Brasil)".to_owned(),
        is_rtl: false,
    }))
}

fn a_created_language() -> LanguageSummary {
    LanguageSummary {
        code: "pt-br".to_owned(),
        name: "Português".to_owned(),
        is_rtl: false,
        is_default: false,
    }
}

#[tokio::test]
async fn a_create_answers_201_with_the_created_language() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_language()
        .withf(|_actor, code, name, is_rtl| {
            code.as_str() == "pt-br" && name == "Português" && !is_rtl
        })
        .times(1)
        .returning(|_actor, _code, _name, _is_rtl| Ok(a_created_language()));

    let (status, Json(created)) =
        create_language(an_administrator(), reference_data(mock), a_create_body())
            .await
            .expect("the create succeeds");

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created, a_created_language());
}

#[tokio::test]
async fn a_created_language_is_never_the_default() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_language()
        .times(1)
        .returning(|_actor, _code, _name, _is_rtl| Ok(a_created_language()));

    let (_status, Json(created)) =
        create_language(an_administrator(), reference_data(mock), a_create_body())
            .await
            .expect("the create succeeds");

    assert!(!created.is_default);
}

#[tokio::test]
async fn a_create_with_a_malformed_code_never_reaches_the_service() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_language().times(0);

    let body = Ok(Json(CreateLanguageRequest {
        code: A_REJECTED_SEGMENT.to_owned(),
        name: "Português".to_owned(),
        is_rtl: false,
    }));

    let error = create_language(an_administrator(), reference_data(mock), body)
        .await
        .expect_err("a malformed language tag is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["lang"]),
        "expected the language-tag rejection, got {error:?}"
    );
}

#[tokio::test]
async fn a_create_with_a_body_that_fails_a_bound_never_reaches_the_service() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_language().times(0);

    let body = Ok(Json(CreateLanguageRequest {
        code: "pt-br".to_owned(),
        name: "   ".to_owned(),
        is_rtl: false,
    }));

    let error = create_language(an_administrator(), reference_data(mock), body)
        .await
        .expect_err("a blank name is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["name"]),
        "expected the name rejection, got {error:?}"
    );
}

#[tokio::test]
async fn a_mixed_case_code_is_lowercased_on_every_route_that_takes_one() {
    let mut creating = MockIReferenceDataService::new();
    creating
        .expect_create_language()
        .withf(|_actor, code, _name, _is_rtl| code.as_str() == "pt-br")
        .times(1)
        .returning(|_actor, _code, _name, _is_rtl| Ok(a_created_language()));

    let body = Ok(Json(CreateLanguageRequest {
        code: "PT-br".to_owned(),
        name: "Português".to_owned(),
        is_rtl: false,
    }));
    assert!(
        create_language(an_administrator(), reference_data(creating), body)
            .await
            .is_ok()
    );

    let mut updating = MockIReferenceDataService::new();
    updating
        .expect_update_language()
        .withf(|_actor, code, _name, _is_rtl| code.as_str() == "pt-br")
        .times(1)
        .returning(|_actor, _code, _name, _is_rtl| Ok(a_created_language()));

    assert!(
        update_language(
            an_administrator(),
            Path("PT-BR".to_owned()),
            reference_data(updating),
            an_update_body(),
        )
        .await
        .is_ok()
    );

    let mut deleting = MockIReferenceDataService::new();
    deleting
        .expect_delete_language()
        .withf(|_actor, code| code.as_str() == "pt-br")
        .times(1)
        .returning(|_actor, _code| Ok(()));

    assert!(
        delete_language(
            an_administrator(),
            Path("Pt-Br".to_owned()),
            reference_data(deleting),
        )
        .await
        .is_ok()
    );

    let mut promoting = MockIReferenceDataService::new();
    promoting
        .expect_set_default_language()
        .withf(|_actor, code| code.as_str() == "pt-br")
        .times(1)
        .returning(|_actor, _code| Ok(()));

    assert!(
        set_default_language(
            an_administrator(),
            Path("pT-bR".to_owned()),
            reference_data(promoting),
        )
        .await
        .is_ok()
    );
}

#[tokio::test]
async fn a_colliding_code_surfaces_as_a_conflict_unaltered() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_language()
        .returning(|_actor, _code, _name, _is_rtl| Err(AppError::Conflict));

    let error = create_language(an_administrator(), reference_data(mock), a_create_body())
        .await
        .expect_err("a colliding code is an error");

    assert!(matches!(error, AppError::Conflict));
}

#[tokio::test]
async fn an_ordinary_caller_is_refused_by_the_handler_itself() {
    for outcome in [
        {
            let mut mock = MockIReferenceDataService::new();
            mock.expect_create_language().times(0);
            create_language(an_ordinary_user(), reference_data(mock), a_create_body())
                .await
                .err()
        },
        {
            let mut mock = MockIReferenceDataService::new();
            mock.expect_update_language().times(0);
            update_language(
                an_ordinary_user(),
                Path("en".to_owned()),
                reference_data(mock),
                an_update_body(),
            )
            .await
            .err()
        },
        {
            let mut mock = MockIReferenceDataService::new();
            mock.expect_delete_language().times(0);
            delete_language(
                an_ordinary_user(),
                Path("en".to_owned()),
                reference_data(mock),
            )
            .await
            .err()
        },
        {
            let mut mock = MockIReferenceDataService::new();
            mock.expect_set_default_language().times(0);
            set_default_language(
                an_ordinary_user(),
                Path("en".to_owned()),
                reference_data(mock),
            )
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
async fn an_update_answers_200_with_the_updated_language() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_update_language()
        .withf(|_actor, code, name, is_rtl| {
            code.as_str() == "pt-br" && name == "Português (Brasil)" && !is_rtl
        })
        .times(1)
        .returning(|_actor, code, name, is_rtl| {
            Ok(LanguageSummary {
                code: code.as_str().to_owned(),
                name: name.to_owned(),
                is_rtl,
                is_default: false,
            })
        });

    let Json(updated) = update_language(
        an_administrator(),
        Path("pt-br".to_owned()),
        reference_data(mock),
        an_update_body(),
    )
    .await
    .expect("the update succeeds");

    assert_eq!(updated.code, "pt-br");
    assert_eq!(updated.name, "Português (Brasil)");
}

#[tokio::test]
async fn an_update_with_a_body_that_fails_a_bound_never_reaches_the_service() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_update_language().times(0);

    let body = Ok(Json(UpdateLanguageRequest {
        name: "\t\n ".to_owned(),
        is_rtl: true,
    }));

    let error = update_language(
        an_administrator(),
        Path("pt-br".to_owned()),
        reference_data(mock),
        body,
    )
    .await
    .expect_err("a blank name is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["name"]),
        "expected the name rejection, got {error:?}"
    );
}

#[tokio::test]
async fn a_missing_language_is_a_404_from_each_by_code_route() {
    let mut updating = MockIReferenceDataService::new();
    updating
        .expect_update_language()
        .returning(|_actor, _code, _name, _is_rtl| Err(AppError::NotFound));

    let error = update_language(
        an_administrator(),
        Path("zz".to_owned()),
        reference_data(updating),
        an_update_body(),
    )
    .await
    .expect_err("an unknown code is an error");
    assert!(matches!(error, AppError::NotFound));

    let mut deleting = MockIReferenceDataService::new();
    deleting
        .expect_delete_language()
        .returning(|_actor, _code| Err(AppError::NotFound));

    let error = delete_language(
        an_administrator(),
        Path("zz".to_owned()),
        reference_data(deleting),
    )
    .await
    .expect_err("an unknown code is an error");
    assert!(matches!(error, AppError::NotFound));

    let mut promoting = MockIReferenceDataService::new();
    promoting
        .expect_set_default_language()
        .returning(|_actor, _code| Err(AppError::NotFound));

    let error = set_default_language(
        an_administrator(),
        Path("zz".to_owned()),
        reference_data(promoting),
    )
    .await
    .expect_err("an unknown code is an error");
    assert!(matches!(error, AppError::NotFound));
}

#[tokio::test]
async fn a_malformed_segment_is_a_422_from_each_by_code_route() {
    let mut updating = MockIReferenceDataService::new();
    updating.expect_update_language().times(0);

    let error = update_language(
        an_administrator(),
        Path(A_REJECTED_SEGMENT.to_owned()),
        reference_data(updating),
        an_update_body(),
    )
    .await
    .expect_err("a segment that is not a language tag is rejected");
    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["lang"]),
        "expected the language-tag rejection, got {error:?}"
    );

    let mut deleting = MockIReferenceDataService::new();
    deleting.expect_delete_language().times(0);

    let error = delete_language(
        an_administrator(),
        Path(A_REJECTED_SEGMENT.to_owned()),
        reference_data(deleting),
    )
    .await
    .expect_err("a segment that is not a language tag is rejected");
    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["lang"]),
        "expected the language-tag rejection, got {error:?}"
    );

    let mut promoting = MockIReferenceDataService::new();
    promoting.expect_set_default_language().times(0);

    let error = set_default_language(
        an_administrator(),
        Path(A_REJECTED_SEGMENT.to_owned()),
        reference_data(promoting),
    )
    .await
    .expect_err("a segment that is not a language tag is rejected");
    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["lang"]),
        "expected the language-tag rejection, got {error:?}"
    );
}

#[tokio::test]
async fn a_malformed_segment_is_rejected_before_the_body_is_looked_at() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_update_language().times(0);

    let body = Ok(Json(UpdateLanguageRequest {
        name: String::new(),
        is_rtl: false,
    }));

    let error = update_language(
        an_administrator(),
        Path(A_REJECTED_SEGMENT.to_owned()),
        reference_data(mock),
        body,
    )
    .await
    .expect_err("a bad segment and a bad body are both rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["lang"]),
        "the body was judged before the address: {error:?}"
    );
}

#[tokio::test]
async fn a_delete_answers_204_with_no_body() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_delete_language()
        .withf(|_actor, code| code.as_str() == "pt-br")
        .times(1)
        .returning(|_actor, _code| Ok(()));

    let status = delete_language(
        an_administrator(),
        Path("pt-br".to_owned()),
        reference_data(mock),
    )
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
async fn a_default_transition_answers_204_with_no_body() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_set_default_language()
        .withf(|_actor, code| code.as_str() == "pt-br")
        .times(1)
        .returning(|_actor, _code| Ok(()));

    let status = set_default_language(
        an_administrator(),
        Path("pt-br".to_owned()),
        reference_data(mock),
    )
    .await
    .expect("the transition succeeds");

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
    mock.expect_create_language()
        .withf(|actor, _code, _name, _is_rtl| actor.session().actor_id() == "7")
        .times(1)
        .returning(|_actor, _code, _name, _is_rtl| Ok(a_created_language()));

    let (status, _) = create_language(an_administrator(), reference_data(mock), a_create_body())
        .await
        .expect("the create succeeds");

    assert_eq!(status, StatusCode::CREATED);
}
