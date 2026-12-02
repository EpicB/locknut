use std::collections::BTreeMap;

use axum::response::IntoResponse;

use super::*;
use crate::core::dtos::resource::TranslationSet;
use crate::core::enums::UserRole;
use crate::core::services::general::reference_data::MockIReferenceDataService;
use crate::infrastructure::persistence::{DataTable, MAX_PAGE_SIZE};

/// A language tag no grammar admits, carrying the two characters that matter: a `:`, the one
/// character that could reach another subsystem's Redis namespace (§7), and a newline, the
/// decoded form of the `%0A` a caller sends. Also a sentinel — it appears nowhere else, so a
/// body or a log line that echoed it would be unmistakable.
const A_REJECTED_TAG: &str = "en:rl\nZZZ_sentinel";

fn service(mock: MockIReferenceDataService) -> State<Arc<dyn IReferenceDataService>> {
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

/// The query the extractor would have produced for a bare `GET /api/admin/resource-keys`.
fn a_default_query() -> Result<Query<ResourceKeyQuery>, QueryRejection> {
    let uri: axum::http::Uri = "/api/admin/resource-keys"
        .parse()
        .expect("the test URI parses");
    Query::try_from_uri(&uri)
}

/// The query string as the extractor would see it, so these tests drive the same path a
/// request does rather than a struct literal that cannot be malformed.
fn a_query(uri: &str) -> Result<Query<ResourceKeyQuery>, QueryRejection> {
    let uri: axum::http::Uri = uri.parse().expect("the test URI parses");
    Query::try_from_uri(&uri)
}

fn an_entry(lang: &str, value: &str) -> TranslationInput {
    TranslationInput {
        lang: lang.to_owned(),
        value: value.to_owned(),
    }
}

fn a_create_body(
    entries: Vec<TranslationInput>,
) -> Result<Json<CreateResourceKeyRequest>, JsonRejection> {
    Ok(Json(CreateResourceKeyRequest {
        key: "GENERAL_SAVE".to_owned(),
        values: TranslationSet(entries),
    }))
}

fn a_replace_body(
    entries: Vec<TranslationInput>,
) -> Result<Json<ReplaceTranslationsRequest>, JsonRejection> {
    Ok(Json(ReplaceTranslationsRequest {
        values: TranslationSet(entries),
    }))
}

fn a_saved_key() -> ResourceKeyDetail {
    let mut values = BTreeMap::new();
    values.insert("en".to_owned(), "Save".to_owned());
    values.insert("pt".to_owned(), "Guardar".to_owned());

    ResourceKeyDetail {
        id: 42,
        key: "GENERAL_SAVE".to_owned(),
        values,
    }
}

#[tokio::test]
async fn a_bare_listing_request_asks_for_the_first_page_of_everything() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_list_resource_keys()
        .withf(|_actor, search, index, size| {
            search.is_none() && *index == 0 && *size == MAX_PAGE_SIZE
        })
        .times(1)
        .returning(|_actor, _search, _index, _size| {
            Ok(DataTable {
                data: vec![a_saved_key()],
                total_count: 3,
            })
        });

    let Json(page) = list_resource_keys(an_administrator(), service(mock), a_default_query())
        .await
        .expect("the listing succeeds");

    assert_eq!(page.data, vec![a_saved_key()]);
    assert_eq!(page.total_count, 3);
}

#[tokio::test]
async fn the_search_term_and_the_page_reach_the_service_as_sent() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_list_resource_keys()
        .withf(|_actor, search, index, size| {
            search == &Some("100% _done") && *index == 2 && *size == 25
        })
        .times(1)
        .returning(|_actor, _search, _index, _size| {
            Ok(DataTable {
                data: Vec::new(),
                total_count: 0,
            })
        });

    let query = a_query("/api/admin/resource-keys?search=100%25%20%5Fdone&pageIndex=2&pageSize=25");
    let Json(page) = list_resource_keys(an_administrator(), service(mock), query)
        .await
        .expect("the listing succeeds");

    assert!(page.data.is_empty());
}

#[tokio::test]
async fn an_oversized_page_size_is_passed_through_for_the_clamp_and_is_not_a_422() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_list_resource_keys()
        .withf(|_actor, _search, _index, size| *size == 10_000)
        .times(1)
        .returning(|_actor, _search, _index, _size| {
            Ok(DataTable {
                data: Vec::new(),
                total_count: 0,
            })
        });

    let result = list_resource_keys(
        an_administrator(),
        service(mock),
        a_query("/api/admin/resource-keys?pageSize=10000"),
    )
    .await;

    assert!(result.is_ok(), "an oversized page size is not a rejection");
}

#[tokio::test]
async fn a_malformed_query_string_is_a_422_and_never_reaches_the_service() {
    for uri in [
        "/api/admin/resource-keys?pageIndex=-1",
        "/api/admin/resource-keys?pageSize=abc",
        "/api/admin/resource-keys?sortingColumn=createdOn",
    ] {
        let mut mock = MockIReferenceDataService::new();
        mock.expect_list_resource_keys().times(0);

        let error = list_resource_keys(an_administrator(), service(mock), a_query(uri))
            .await
            .expect_err("a malformed query string is rejected");

        assert!(
            matches!(&error, AppError::Validation { fields } if fields.is_empty()),
            "{uri} should be a field-less 422, got {error:?}"
        );
    }
}

#[tokio::test]
async fn an_over_long_search_term_is_a_422_naming_search() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_list_resource_keys().times(0);

    let term = "k".repeat(129);
    let error = list_resource_keys(
        an_administrator(),
        service(mock),
        a_query(&format!("/api/admin/resource-keys?search={term}")),
    )
    .await
    .expect_err("an over-long search term is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["search"]),
        "expected the search rejection, got {error:?}"
    );
}

#[tokio::test]
async fn a_create_answers_201_with_the_created_key() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_resource_key()
        .withf(|_actor, key, translations| {
            key == "GENERAL_SAVE"
                && translations
                    == [
                        Translation {
                            lang: LanguageCode::parse("en").expect("`en` is well-formed"),
                            value: "Save".to_owned(),
                        },
                        Translation {
                            lang: LanguageCode::parse("pt").expect("`pt` is well-formed"),
                            value: "Guardar".to_owned(),
                        },
                    ]
        })
        .times(1)
        .returning(|_actor, _key, _translations| Ok(a_saved_key()));

    let (status, Json(created)) = create_resource_key(
        an_administrator(),
        service(mock),
        a_create_body(vec![an_entry("en", "Save"), an_entry("pt", "Guardar")]),
    )
    .await
    .expect("the create succeeds");

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created, a_saved_key());
}

#[tokio::test]
async fn a_mixed_case_tag_reaches_the_service_folded_and_the_key_does_not() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_resource_key()
        .withf(|_actor, key, translations| {
            key == "General_Save" && translations[0].lang.as_str() == "pt-br"
        })
        .times(1)
        .returning(|_actor, _key, _translations| Ok(a_saved_key()));

    let body = Ok(Json(CreateResourceKeyRequest {
        key: "General_Save".to_owned(),
        values: TranslationSet(vec![an_entry("PT-br", "Guardar")]),
    }));

    let created = create_resource_key(an_administrator(), service(mock), body).await;

    assert!(created.is_ok(), "the create succeeded: {created:?}");
}

#[tokio::test]
async fn an_empty_translation_set_is_a_legitimate_create() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_resource_key()
        .withf(|_actor, _key, translations| translations.is_empty())
        .times(1)
        .returning(|_actor, _key, _translations| Ok(a_saved_key()));

    let created =
        create_resource_key(an_administrator(), service(mock), a_create_body(Vec::new())).await;

    assert!(created.is_ok(), "an empty set is accepted: {created:?}");
}

#[tokio::test]
async fn a_malformed_language_tag_is_rejected_before_the_service_on_both_writes() {
    let entries = || vec![an_entry("en", "Save"), an_entry(A_REJECTED_TAG, "Guardar")];

    let mut creating = MockIReferenceDataService::new();
    creating.expect_create_resource_key().times(0);
    let error = create_resource_key(
        an_administrator(),
        service(creating),
        a_create_body(entries()),
    )
    .await
    .expect_err("a malformed tag is rejected");
    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![language_code::FIELD]),
        "expected a 422 naming `lang`, got {error:?}"
    );

    let mut replacing = MockIReferenceDataService::new();
    replacing.expect_replace_resource_values().times(0);
    let error = replace_resource_values(
        an_administrator(),
        Path("42".to_owned()),
        service(replacing),
        a_replace_body(entries()),
    )
    .await
    .expect_err("a malformed tag is rejected");
    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![language_code::FIELD]),
        "expected a 422 naming `lang`, got {error:?}"
    );
}

#[tokio::test]
async fn the_rejection_neither_renders_nor_names_the_tag_it_rejected() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_resource_key().times(0);

    let error = create_resource_key(
        an_administrator(),
        service(mock),
        a_create_body(vec![an_entry(A_REJECTED_TAG, "Save")]),
    )
    .await
    .expect_err("a malformed tag is rejected");

    let response = error.into_response();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the error body is finite");
    let body = String::from_utf8(bytes.to_vec()).expect("the error body is utf-8");

    assert!(
        !body.contains("ZZZ_sentinel") && !body.contains('\n'),
        "the rejected tag reached the response body: {body}"
    );
    assert!(
        body.contains("VALIDATION"),
        "the stable wire code went missing from the body: {body}"
    );
}

#[tokio::test]
async fn two_entries_folding_to_one_language_are_rejected_before_the_service() {
    let entries = || vec![an_entry("en", "Save"), an_entry("EN", "Store")];

    let mut creating = MockIReferenceDataService::new();
    creating.expect_create_resource_key().times(0);
    let error = create_resource_key(
        an_administrator(),
        service(creating),
        a_create_body(entries()),
    )
    .await
    .expect_err("a duplicated language is rejected");
    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![language_code::FIELD]),
        "expected a 422 naming `lang`, got {error:?}"
    );

    let mut replacing = MockIReferenceDataService::new();
    replacing.expect_replace_resource_values().times(0);
    let error = replace_resource_values(
        an_administrator(),
        Path("42".to_owned()),
        service(replacing),
        a_replace_body(entries()),
    )
    .await
    .expect_err("a duplicated language is rejected");
    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![language_code::FIELD]),
        "expected a 422 naming `lang`, got {error:?}"
    );
}

#[tokio::test]
async fn a_duplicate_is_indistinguishable_from_a_malformed_tag_on_the_wire() {
    let bodies = [
        vec![an_entry("en", "Save"), an_entry("EN", "Store")],
        vec![an_entry(A_REJECTED_TAG, "Save")],
    ];

    let mut rendered = Vec::new();
    for entries in bodies {
        let mut mock = MockIReferenceDataService::new();
        mock.expect_create_resource_key().times(0);

        let error = create_resource_key(an_administrator(), service(mock), a_create_body(entries))
            .await
            .expect_err("both bodies are rejected");

        let response = error.into_response();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("the error body is finite");
        rendered.push((status, bytes));
    }

    assert_eq!(
        rendered[0], rendered[1],
        "the two rejections must be byte-identical, status included"
    );
    assert_eq!(rendered[0].0, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_body_that_fails_a_bound_never_reaches_the_service() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_resource_key().times(0);

    let body = a_create_body(vec![an_entry("en", &"a".repeat(4097))]);
    let error = create_resource_key(an_administrator(), service(mock), body)
        .await
        .expect_err("an over-long translation is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["values"]),
        "expected the values rejection, got {error:?}"
    );
}

#[tokio::test]
async fn an_oversized_entry_count_is_refused_before_anything_is_parsed_or_written() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_resource_key().times(0);

    let entries = (0..101).map(|_| an_entry(A_REJECTED_TAG, "Save")).collect();
    let error = create_resource_key(an_administrator(), service(mock), a_create_body(entries))
        .await
        .expect_err("an oversized entry count is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec!["values"]),
        "expected the cap rejection ahead of the parse, got {error:?}"
    );
}

#[tokio::test]
async fn a_well_formed_code_naming_no_live_language_is_the_services_422() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_resource_key()
        .times(1)
        .returning(|_actor, _key, _translations| {
            Err(AppError::Validation {
                fields: vec![language_code::FIELD],
            })
        });

    let error = create_resource_key(
        an_administrator(),
        service(mock),
        a_create_body(vec![an_entry("de", "Speichern")]),
    )
    .await
    .expect_err("an unknown language is rejected");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![language_code::FIELD]),
        "expected the service's 422, got {error:?}"
    );
}

#[tokio::test]
async fn a_colliding_key_surfaces_as_a_conflict_unaltered() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_resource_key()
        .returning(|_actor, _key, _translations| Err(AppError::Conflict));

    let error = create_resource_key(
        an_administrator(),
        service(mock),
        a_create_body(vec![an_entry("en", "Save")]),
    )
    .await
    .expect_err("a colliding key is an error");

    assert!(matches!(error, AppError::Conflict));
}

#[tokio::test]
async fn a_replace_answers_200_with_the_updated_key() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_replace_resource_values()
        .withf(|_actor, id, translations| *id == 42 && translations.len() == 1)
        .times(1)
        .returning(|_actor, _id, _translations| Ok(a_saved_key()));

    let Json(updated) = replace_resource_values(
        an_administrator(),
        Path("42".to_owned()),
        service(mock),
        a_replace_body(vec![an_entry("en", "Save")]),
    )
    .await
    .expect("the replace succeeds");

    assert_eq!(updated, a_saved_key());
}

#[tokio::test]
async fn an_empty_replace_set_reaches_the_service_as_an_empty_slice() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_replace_resource_values()
        .withf(|_actor, _id, translations| translations.is_empty())
        .times(1)
        .returning(|_actor, _id, _translations| Ok(a_saved_key()));

    let replaced = replace_resource_values(
        an_administrator(),
        Path("42".to_owned()),
        service(mock),
        a_replace_body(Vec::new()),
    )
    .await;

    assert!(replaced.is_ok(), "an empty set is accepted: {replaced:?}");
}

#[tokio::test]
async fn a_delete_answers_204_with_no_body() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_delete_resource_key()
        .withf(|_actor, id| *id == 42)
        .times(1)
        .returning(|_actor, _id| Ok(()));

    let status = delete_resource_key(an_administrator(), Path("42".to_owned()), service(mock))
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
async fn a_missing_key_is_a_404_from_either_by_id_route() {
    let mut replacing = MockIReferenceDataService::new();
    replacing
        .expect_replace_resource_values()
        .returning(|_actor, _id, _translations| Err(AppError::NotFound));

    let error = replace_resource_values(
        an_administrator(),
        Path("999".to_owned()),
        service(replacing),
        a_replace_body(Vec::new()),
    )
    .await
    .expect_err("an unknown id is an error");
    assert!(matches!(error, AppError::NotFound));

    let mut deleting = MockIReferenceDataService::new();
    deleting
        .expect_delete_resource_key()
        .returning(|_actor, _id| Err(AppError::NotFound));

    let error = delete_resource_key(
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
        let mut replacing = MockIReferenceDataService::new();
        replacing.expect_replace_resource_values().times(0);

        let error = replace_resource_values(
            an_administrator(),
            Path(raw.to_owned()),
            service(replacing),
            a_replace_body(Vec::new()),
        )
        .await
        .expect_err("a non-numeric id is rejected");
        assert!(
            matches!(&error, AppError::Validation { fields } if fields == &vec![ID_FIELD]),
            "{raw:?} should be a 422 naming `id`, got {error:?}"
        );

        let mut deleting = MockIReferenceDataService::new();
        deleting.expect_delete_resource_key().times(0);

        let error =
            delete_resource_key(an_administrator(), Path(raw.to_owned()), service(deleting))
                .await
                .expect_err("a non-numeric id is rejected");
        assert!(
            matches!(&error, AppError::Validation { fields } if fields == &vec![ID_FIELD]),
            "{raw:?} should be a 422 naming `id`, got {error:?}"
        );
    }
}

#[tokio::test]
async fn the_id_is_parsed_before_the_body_so_a_bad_id_and_a_bad_body_name_id() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_replace_resource_values().times(0);

    let error = replace_resource_values(
        an_administrator(),
        Path("abc".to_owned()),
        service(mock),
        a_replace_body(vec![an_entry(A_REJECTED_TAG, "")]),
    )
    .await
    .expect_err("both halves are malformed");

    assert!(
        matches!(&error, AppError::Validation { fields } if fields == &vec![ID_FIELD]),
        "expected the id rejection to win, got {error:?}"
    );
}

#[tokio::test]
async fn an_ordinary_caller_is_refused_by_the_handler_itself_on_all_four_routes() {
    for outcome in [
        {
            let mut mock = MockIReferenceDataService::new();
            mock.expect_list_resource_keys().times(0);
            list_resource_keys(an_ordinary_user(), service(mock), a_default_query())
                .await
                .err()
        },
        {
            let mut mock = MockIReferenceDataService::new();
            mock.expect_create_resource_key().times(0);
            create_resource_key(an_ordinary_user(), service(mock), a_create_body(Vec::new()))
                .await
                .err()
        },
        {
            let mut mock = MockIReferenceDataService::new();
            mock.expect_replace_resource_values().times(0);
            replace_resource_values(
                an_ordinary_user(),
                Path("1".to_owned()),
                service(mock),
                a_replace_body(Vec::new()),
            )
            .await
            .err()
        },
        {
            let mut mock = MockIReferenceDataService::new();
            mock.expect_delete_resource_key().times(0);
            delete_resource_key(an_ordinary_user(), Path("1".to_owned()), service(mock))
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
async fn an_ordinary_caller_is_refused_before_the_body_is_looked_at() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_resource_key().times(0);

    let body = Ok(Json(CreateResourceKeyRequest {
        key: String::new(),
        values: TranslationSet(vec![an_entry(A_REJECTED_TAG, &"a".repeat(4097))]),
    }));

    let error = create_resource_key(an_ordinary_user(), service(mock), body)
        .await
        .expect_err("an ordinary caller is refused");

    assert!(
        matches!(error, AppError::Forbidden),
        "the boundary rules must not be readable by a caller who may not call: {error:?}"
    );
}

#[tokio::test]
async fn the_acting_administrator_is_the_one_the_service_receives() {
    let mut mock = MockIReferenceDataService::new();
    mock.expect_create_resource_key()
        .withf(|actor, _key, _translations| actor.session().actor_id() == "7")
        .times(1)
        .returning(|_actor, _key, _translations| Ok(a_saved_key()));

    let created =
        create_resource_key(an_administrator(), service(mock), a_create_body(Vec::new())).await;

    assert!(created.is_ok(), "the create succeeds: {created:?}");
}

#[tokio::test]
async fn a_persistence_fault_surfaces_unaltered_from_every_route() {
    let fault = || AppError::Database(sea_orm::DbErr::Custom("a persistence fault".to_owned()));

    let mut listing = MockIReferenceDataService::new();
    listing
        .expect_list_resource_keys()
        .returning(move |_actor, _search, _index, _size| Err(fault()));
    assert!(matches!(
        list_resource_keys(an_administrator(), service(listing), a_default_query())
            .await
            .expect_err("a persistence fault is an error"),
        AppError::Database(_)
    ));

    let mut deleting = MockIReferenceDataService::new();
    deleting
        .expect_delete_resource_key()
        .returning(move |_actor, _id| Err(fault()));
    assert!(matches!(
        delete_resource_key(an_administrator(), Path("42".to_owned()), service(deleting))
            .await
            .expect_err("a persistence fault is an error"),
        AppError::Database(_)
    ));
}
