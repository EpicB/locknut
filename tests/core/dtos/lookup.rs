use chrono::Utc;

use super::*;

/// A whole `lookup::Model`, every column set to something distinguishable, so the conversion
/// test can assert what is *dropped* and not only what is kept.
fn stored_row() -> lookup::Model {
    lookup::Model {
        lookup_id: 42,
        lookup_type: "country".to_owned(),
        code: "pt".to_owned(),
        name: "Portugal".to_owned(),
        created_on: Utc::now(),
        created_by: "7".to_owned(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
    }
}

#[test]
fn the_summary_serializes_to_exactly_the_three_camel_case_fields() {
    let json =
        serde_json::to_string(&LookupSummary::from(stored_row())).expect("the summary serializes");

    assert_eq!(
        json, r#"{"id":42,"code":"pt","name":"Portugal"}"#,
        "the wire keys are camelCase, in declaration order"
    );
}

#[test]
fn the_conversion_drops_the_category_the_audit_pair_and_the_soft_delete_pair() {
    let value =
        serde_json::to_value(LookupSummary::from(stored_row())).expect("the summary serializes");
    let object = match value {
        serde_json::Value::Object(map) => map,
        other => panic!("a lookup summary serializes to a JSON object, got {other}"),
    };

    let keys: Vec<&str> = object.keys().map(String::as_str).collect();

    assert_eq!(
        keys,
        vec!["code", "id", "name"],
        "exactly the three wire fields — no lookupType, no createdOn/createdBy, no \
         updatedOn/updatedBy, no isDeleted/deletedOn"
    );
}

#[test]
fn a_lookup_list_body_round_trips_through_the_cache_shape() {
    let served = vec![
        LookupSummary {
            id: 1,
            code: "pt".to_owned(),
            name: "Portugal".to_owned(),
        },
        LookupSummary {
            id: 2,
            code: "gb".to_owned(),
            name: "United Kingdom".to_owned(),
        },
    ];

    let body = serde_json::to_string(&served).expect("the list serializes");
    let parsed: Vec<LookupSummary> =
        serde_json::from_str(&body).expect("a cached list parses back");

    assert_eq!(parsed, served);
}

#[test]
fn an_empty_category_round_trips_as_an_empty_array() {
    let body = serde_json::to_string(&Vec::<LookupSummary>::new()).expect("an empty list");

    assert_eq!(body, "[]");
    assert!(
        serde_json::from_str::<Vec<LookupSummary>>(&body)
            .expect("an empty cached list parses back")
            .is_empty()
    );
}

#[test]
fn a_body_from_another_shape_does_not_parse_into_the_current_one() {
    assert!(serde_json::from_str::<Vec<LookupSummary>>(r#"[{"code":"pt"}]"#).is_err());
    assert!(serde_json::from_str::<Vec<LookupSummary>>("[").is_err());
}

/// A create body with the two variable fields filled in, so a test states only what it is
/// about. The category is a constant here — its grammar is [`LookupType`]'s and is tested
/// there.
fn create_body(code: &str, name: &str) -> String {
    let body = serde_json::json!({
        "lookupType": "countries",
        "code": code,
        "name": name,
    });
    body.to_string()
}

/// Deserialize **and** validate, in that order — which is the order
/// [`validated`](crate::web::controllers::validated) uses and the order the lower-casing depends on.
/// The two failure shapes are collapsed into the field names a 422 would report, so a test
/// asserts on the same thing the wire does: `Err(None)` is a body that did not deserialize
/// (`validated` reports no field for it), `Err(Some(names))` is a body that failed a rule.
#[track_caller]
fn accepted_or_rejected<T: serde::de::DeserializeOwned + Validate>(
    json: &str,
) -> Result<T, Option<Vec<String>>> {
    let value: T = serde_json::from_str(json).map_err(|_| None)?;

    match value.validate() {
        Ok(()) => Ok(value),
        Err(errors) => {
            let mut fields: Vec<String> = errors.errors().keys().map(ToString::to_string).collect();
            fields.sort_unstable();
            Err(Some(fields))
        }
    }
}

#[track_caller]
fn accepted_create(code: &str, name: &str) -> CreateLookupRequest {
    match accepted_or_rejected::<CreateLookupRequest>(&create_body(code, name)) {
        Ok(request) => request,
        Err(fields) => {
            panic!("({code:?}, {name:?}) is a valid create body, rejected: {fields:?}")
        }
    }
}

#[track_caller]
fn rejected_create(code: &str, name: &str) -> Option<Vec<String>> {
    match accepted_or_rejected::<CreateLookupRequest>(&create_body(code, name)) {
        Ok(request) => panic!(
            "({code:?}, {name:?}) was accepted as ({:?}, {:?})",
            request.code, request.name
        ),
        Err(fields) => fields,
    }
}

#[test]
fn a_mixed_case_code_is_lower_cased_as_it_deserializes() {
    assert_eq!(accepted_create("PT", "Portugal").code, "pt");
    assert_eq!(accepted_create("Doc-Type_2", "Passport").code, "doc-type_2");
}

#[test]
fn the_fold_runs_before_the_charset_rule_and_not_after_it() {
    assert_eq!(accepted_create("ISO3166-1", "ISO 3166-1").code, "iso3166-1");
}

#[test]
fn every_accepted_code_is_storable_without_the_check_constraint_firing() {
    for byte in u8::MIN..=u8::MAX {
        let candidate = format!("a{}", char::from(byte));
        let body = create_body(&candidate, "A name");

        let Ok(request) = accepted_or_rejected::<CreateLookupRequest>(&body) else {
            continue;
        };

        assert_eq!(
            request.code,
            request.code.to_lowercase(),
            "{candidate:?} was accepted as {:?}, which the check constraint would refuse",
            request.code
        );
    }
}

#[test]
fn a_code_may_carry_a_hyphen_where_a_category_may_not() {
    assert_eq!(accepted_create("iso-3166", "ISO 3166").code, "iso-3166");
    assert_eq!(accepted_create("iso_3166", "ISO 3166").code, "iso_3166");
}

#[test]
fn a_code_outside_the_alphabet_is_rejected_naming_only_the_field() {
    for code in [
        "", "pt ", " pt", "p t", "pt.", "pt/", "pt:", "pt%", "pt*", "pt\n", "pt\u{0}", "países",
        "國",
    ] {
        assert_eq!(
            rejected_create(code, "A name"),
            Some(vec!["code".to_owned()]),
            "{code:?} should be rejected as `code` and nothing else"
        );
    }
}

#[test]
fn the_code_bound_is_the_column_width() {
    assert_eq!(CODE_MAX_LEN, 64, "`lookups.code` is varchar(64)");

    let longest = "a".repeat(CODE_MAX_LEN);
    assert_eq!(accepted_create(&longest, "A name").code, longest);

    let over_long = "a".repeat(CODE_MAX_LEN + 1);
    assert_eq!(
        rejected_create(&over_long, "A name"),
        Some(vec!["code".to_owned()])
    );
}

#[test]
fn a_blank_or_whitespace_only_name_is_rejected() {
    for name in ["", " ", "\t", "\n", "   "] {
        assert_eq!(
            rejected_create("pt", name),
            Some(vec!["name".to_owned()]),
            "{name:?} should be rejected as `name`"
        );
    }
}

#[test]
fn a_name_is_stored_as_typed_and_not_trimmed() {
    assert_eq!(accepted_create("pt", " Portugal ").name, " Portugal ");
}

#[test]
fn the_name_bound_is_the_column_width_and_counts_characters() {
    assert_eq!(NAME_MAX_LEN, 128, "`lookups.name` is varchar(128)");
    let bound = usize::try_from(NAME_MAX_LEN).expect("128 fits a usize on every target");

    let longest = "á".repeat(bound);
    assert_eq!(accepted_create("pt", &longest).name, longest);

    let over_long = "a".repeat(bound + 1);
    assert_eq!(
        rejected_create("pt", &over_long),
        Some(vec!["name".to_owned()])
    );
}

#[test]
fn both_failing_fields_are_reported_together() {
    assert_eq!(
        rejected_create("", ""),
        Some(vec!["code".to_owned(), "name".to_owned()])
    );
}

#[test]
fn the_create_body_is_camel_case_and_refuses_anything_it_does_not_name() {
    assert!(
        accepted_or_rejected::<CreateLookupRequest>(
            r#"{"lookup_type":"countries","code":"pt","name":"Portugal"}"#
        )
        .is_err(),
        "the snake_case spelling is not the wire spelling"
    );

    for smuggled in [
        r#"{"lookupType":"countries","code":"pt","name":"Portugal","id":7}"#,
        r#"{"lookupType":"countries","code":"pt","name":"Portugal","isDeleted":true}"#,
        r#"{"lookupType":"countries","code":"pt","name":"Portugal","createdBy":"1"}"#,
    ] {
        assert_eq!(
            accepted_or_rejected::<CreateLookupRequest>(smuggled).err(),
            Some(None),
            "a smuggled field is a deserialization rejection: {smuggled}"
        );
    }
}

#[test]
fn a_create_body_missing_its_category_does_not_deserialize() {
    assert_eq!(
        accepted_or_rejected::<CreateLookupRequest>(r#"{"code":"pt","name":"Portugal"}"#).err(),
        Some(None)
    );
}

#[test]
fn the_update_body_refuses_a_smuggled_category() {
    assert_eq!(
        accepted_or_rejected::<UpdateLookupRequest>(
            r#"{"lookupType":"regions","code":"pt","name":"Portugal"}"#
        )
        .err(),
        Some(None)
    );

    assert_eq!(
        accepted_or_rejected::<UpdateLookupRequest>(r#"{"id":7,"code":"pt","name":"PT"}"#).err(),
        Some(None)
    );
}

#[test]
fn the_update_body_folds_and_bounds_its_code_exactly_as_the_create_body_does() {
    let updated = match accepted_or_rejected::<UpdateLookupRequest>(
        r#"{"code":"PT-Norte","name":"Norte"}"#,
    ) {
        Ok(request) => request,
        Err(fields) => panic!("a valid update body was rejected: {fields:?}"),
    };
    assert_eq!(updated.code, "pt-norte");

    assert_eq!(
        accepted_or_rejected::<UpdateLookupRequest>(r#"{"code":"pt!","name":"Norte"}"#).err(),
        Some(Some(vec!["code".to_owned()]))
    );
    assert_eq!(
        accepted_or_rejected::<UpdateLookupRequest>(r#"{"code":"pt","name":"  "}"#).err(),
        Some(Some(vec!["name".to_owned()]))
    );
}
