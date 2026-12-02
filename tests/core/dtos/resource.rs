use super::super::page::Page;
use super::*;

/// The identifier used throughout, in the exact case the client's source holds it in — a key is
/// matched by exact equality, so an upper-case sample is the honest one.
const KEY: &str = "GENERAL_SAVE";

/// A detail with two translations, built in reverse code order so every assertion below is also
/// an assertion about the ordering the map imposes.
fn saved() -> ResourceKeyDetail {
    let mut values = BTreeMap::new();
    values.insert("pt".to_owned(), "Guardar".to_owned());
    values.insert("en".to_owned(), "Save".to_owned());

    ResourceKeyDetail {
        id: 42,
        key: KEY.to_owned(),
        values,
    }
}

#[test]
fn the_detail_serializes_to_exactly_the_three_camel_case_fields() {
    let json = serde_json::to_string(&saved()).expect("the detail serializes");

    assert_eq!(
        json, r#"{"id":42,"key":"GENERAL_SAVE","values":{"en":"Save","pt":"Guardar"}}"#,
        "the wire keys are camelCase, in declaration order, and the map is in code order"
    );
}

#[test]
fn the_detail_carries_no_audit_or_soft_delete_field_and_no_language_id() {
    let value = serde_json::to_value(saved()).expect("the detail serializes");
    let object = match value {
        serde_json::Value::Object(map) => map,
        other => panic!("a resource key detail serializes to a JSON object, got {other}"),
    };

    let keys: Vec<&str> = object.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec!["id", "key", "values"],
        "exactly the three wire fields — no createdOn/createdBy, no isDeleted/deletedOn"
    );

    let language_keys: Vec<&str> = match &object["values"] {
        serde_json::Value::Object(map) => map.keys().map(String::as_str).collect(),
        other => panic!("the values map serializes to a JSON object, got {other}"),
    };
    assert_eq!(
        language_keys,
        vec!["en", "pt"],
        "the map is keyed by language code, which is the only language address on the wire"
    );
}

#[test]
fn the_values_map_serializes_byte_identically_whatever_order_it_was_built_in() {
    let mut built_backwards = BTreeMap::new();
    built_backwards.insert("pt".to_owned(), "Guardar".to_owned());
    built_backwards.insert("en".to_owned(), "Save".to_owned());

    let mut built_forwards = BTreeMap::new();
    built_forwards.insert("en".to_owned(), "Save".to_owned());
    built_forwards.insert("pt".to_owned(), "Guardar".to_owned());

    let backwards = serde_json::to_vec(&ResourceKeyDetail {
        id: 42,
        key: KEY.to_owned(),
        values: built_backwards,
    })
    .expect("the detail serializes");
    let forwards = serde_json::to_vec(&ResourceKeyDetail {
        id: 42,
        key: KEY.to_owned(),
        values: built_forwards,
    })
    .expect("the detail serializes");

    assert_eq!(
        backwards, forwards,
        "an ordered map makes two builds of one translation set byte-identical"
    );
}

#[test]
fn a_key_with_no_live_translations_serializes_its_map_as_an_empty_object() {
    let json = serde_json::to_string(&ResourceKeyDetail {
        id: 7,
        key: KEY.to_owned(),
        values: BTreeMap::new(),
    })
    .expect("the detail serializes");

    assert_eq!(json, r#"{"id":7,"key":"GENERAL_SAVE","values":{}}"#);
}

#[test]
fn the_administrator_listing_body_is_a_page_of_details() {
    let body = serde_json::to_string(&Page {
        data: vec![saved()],
        total_count: 3,
    })
    .expect("the page serializes");

    assert_eq!(
        body,
        r#"{"data":[{"id":42,"key":"GENERAL_SAVE","values":{"en":"Save","pt":"Guardar"}}],"totalCount":3}"#
    );
}

/// A translation entry with both fields filled in, so a test states only what it is about.
fn entry_body(lang: &str, value: &str) -> String {
    serde_json::json!({ "lang": lang, "value": value }).to_string()
}

/// Deserialize **and** validate, in that order — which is the order
/// [`validated`](crate::web::controllers::validated) uses. The two failure shapes are collapsed into the
/// field names a 422 would report, so a test asserts on the same thing the wire does:
/// `Err(None)` is a body that did not deserialize (`validated` reports no field for it),
/// `Err(Some(names))` is a body that failed a rule. Deliberately the same helper the two
/// sibling request families use, spelled the same way, because all three must answer a
/// malformed body identically.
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
fn accepted_entry(lang: &str, value: &str) -> TranslationInput {
    match accepted_or_rejected::<TranslationInput>(&entry_body(lang, value)) {
        Ok(request) => request,
        Err(fields) => panic!("({lang:?}, …) is a valid entry, rejected: {fields:?}"),
    }
}

#[track_caller]
fn rejected_entry(lang: &str, value: &str) -> Option<Vec<String>> {
    match accepted_or_rejected::<TranslationInput>(&entry_body(lang, value)) {
        Ok(request) => panic!("({lang:?}, …) was accepted as ({:?}, …)", request.lang),
        Err(fields) => fields,
    }
}

#[test]
fn a_well_formed_entry_keeps_both_fields_exactly_as_sent() {
    let entry = accepted_entry("pt-BR", " Guardar ");

    assert_eq!(entry.lang, "pt-BR");
    assert_eq!(entry.value, " Guardar ");
}

#[test]
fn the_lang_field_carries_no_rule_so_the_handler_is_the_only_grammar() {
    assert_eq!(accepted_entry("en:rl\n", "Save").lang, "en:rl\n");
    assert_eq!(accepted_entry("", "Save").lang, "");
}

#[test]
fn an_entry_missing_a_field_does_not_deserialize() {
    for body in [r#"{"value":"Save"}"#, r#"{"lang":"en"}"#, "{}"] {
        assert_eq!(
            accepted_or_rejected::<TranslationInput>(body).err(),
            Some(None),
            "an entry missing a required field must not deserialize: {body}"
        );
    }
}

#[test]
fn an_entry_refuses_anything_it_does_not_name_including_the_references_own_field() {
    for smuggled in [
        r#"{"languageId":7,"value":"Save"}"#,
        r#"{"lang":"en","value":"Save","languageId":7}"#,
        r#"{"lang":"en","value":"Save","resourceValueId":3}"#,
        r#"{"lang":"en","value":"Save","isDeleted":true}"#,
    ] {
        assert_eq!(
            accepted_or_rejected::<TranslationInput>(smuggled).err(),
            Some(None),
            "a smuggled field is a deserialization rejection: {smuggled}"
        );
    }
}

#[test]
fn an_empty_value_is_rejected_because_removing_a_translation_has_another_spelling() {
    assert_eq!(
        rejected_entry("en", ""),
        Some(vec!["value".to_owned()]),
        "an empty translation is rejected as `value` and nothing else"
    );
}

#[test]
fn a_whitespace_only_value_is_accepted_because_a_translation_is_not_a_display_name() {
    assert_eq!(accepted_entry("en", " ").value, " ");
    assert_eq!(accepted_entry("en", "\n").value, "\n");
}

#[test]
fn the_value_bound_is_four_thousand_and_ninety_six_characters_and_counts_characters() {
    assert_eq!(
        VALUE_MAX_LEN, 4096,
        "§12's application bound on a translation"
    );
    let bound = usize::try_from(VALUE_MAX_LEN).expect("4096 fits a usize on every target");

    let longest = "本".repeat(bound);
    assert_eq!(accepted_entry("ja", &longest).value, longest);

    let over_long = "a".repeat(bound + 1);
    assert_eq!(
        rejected_entry("en", &over_long),
        Some(vec!["value".to_owned()])
    );
}

/// `n` well-formed entries, all in different languages, so a body is over-long for exactly
/// one reason.
fn entries(n: usize) -> serde_json::Value {
    serde_json::Value::Array(
        (0..n)
            .map(|i| serde_json::json!({ "lang": format!("x-{i}"), "value": "Save" }))
            .collect(),
    )
}

fn create_body(key: &str, values: serde_json::Value) -> String {
    serde_json::json!({ "key": key, "values": values }).to_string()
}

#[test]
fn a_create_body_keeps_the_key_exactly_as_sent_including_its_case() {
    let request = match accepted_or_rejected::<CreateResourceKeyRequest>(&create_body(
        "General_Save",
        entries(1),
    )) {
        Ok(request) => request,
        Err(fields) => panic!("a mixed-case key is valid, rejected: {fields:?}"),
    };

    assert_eq!(request.key, "General_Save");
    assert_eq!(request.values.0.len(), 1);
}

#[test]
fn the_key_bound_is_one_to_a_hundred_and_twenty_eight_and_rejects_a_blank() {
    assert_eq!(KEY_MAX_LEN, 128, "§12's bound, and `VARCHAR(128)`");
    let bound = usize::try_from(KEY_MAX_LEN).expect("128 fits a usize on every target");

    let longest = "K".repeat(bound);
    assert!(
        accepted_or_rejected::<CreateResourceKeyRequest>(&create_body(&longest, entries(0)))
            .is_ok(),
        "a key of exactly the bound is accepted"
    );

    for key in ["", &"K".repeat(bound + 1), "   ", "\t\n"] {
        assert_eq!(
            accepted_or_rejected::<CreateResourceKeyRequest>(&create_body(key, entries(0))).err(),
            Some(Some(vec!["key".to_owned()])),
            "an unusable key is rejected as `key` and nothing else: {key:?}"
        );
    }
}

#[test]
fn a_hundred_entries_are_accepted_and_a_hundred_and_one_are_not() {
    assert_eq!(
        MAX_TRANSLATION_ENTRIES, 100,
        "§12's cap on a translation set"
    );
    let cap = MAX_TRANSLATION_ENTRIES;

    assert!(
        accepted_or_rejected::<CreateResourceKeyRequest>(&create_body(
            "GENERAL_SAVE",
            entries(cap)
        ))
        .is_ok(),
        "exactly the cap is accepted"
    );
    assert_eq!(
        accepted_or_rejected::<CreateResourceKeyRequest>(&create_body(
            "GENERAL_SAVE",
            entries(cap + 1)
        ))
        .err(),
        Some(Some(vec!["values".to_owned()])),
        "one entry over the cap is rejected as `values`"
    );

    let replace = |n: usize| serde_json::json!({ "values": entries(n) }).to_string();
    assert!(
        accepted_or_rejected::<ReplaceTranslationsRequest>(&replace(cap)).is_ok(),
        "exactly the cap is accepted on the replace body too"
    );
    assert_eq!(
        accepted_or_rejected::<ReplaceTranslationsRequest>(&replace(cap + 1)).err(),
        Some(Some(vec!["values".to_owned()])),
        "one entry over the cap is rejected on the replace body too"
    );
}

#[test]
fn an_empty_translation_set_is_accepted_by_both_bodies() {
    assert!(
        accepted_or_rejected::<CreateResourceKeyRequest>(&create_body("GENERAL_SAVE", entries(0)))
            .is_ok()
    );
    assert!(accepted_or_rejected::<ReplaceTranslationsRequest>(r#"{"values":[]}"#).is_ok());
}

#[test]
fn a_bad_entry_inside_the_list_is_one_rejection_naming_the_outer_field() {
    let too_long = serde_json::json!([{ "lang": "en", "value": "a".repeat(4097) }]);

    assert_eq!(
        accepted_or_rejected::<CreateResourceKeyRequest>(&create_body(
            "GENERAL_SAVE",
            too_long.clone()
        ))
        .err(),
        Some(Some(vec!["values".to_owned()]))
    );
    assert_eq!(
        accepted_or_rejected::<ReplaceTranslationsRequest>(
            &serde_json::json!({ "values": too_long }).to_string()
        )
        .err(),
        Some(Some(vec!["values".to_owned()]))
    );
}

#[test]
fn two_entries_naming_one_language_deserialize_here_because_this_layer_cannot_see_it() {
    let colliding = serde_json::json!([
        { "lang": "en", "value": "Save" },
        { "lang": "EN", "value": "Store" },
    ]);

    assert!(
        accepted_or_rejected::<CreateResourceKeyRequest>(&create_body("GENERAL_SAVE", colliding))
            .is_ok(),
        "the collision is invisible to a type that has parsed nothing"
    );
}

#[test]
fn neither_body_accepts_a_field_it_does_not_name() {
    for smuggled in [
        r#"{"id":1,"key":"GENERAL_SAVE","values":[]}"#,
        r#"{"key":"GENERAL_SAVE","values":[],"isDeleted":true}"#,
        r#"{"key":"GENERAL_SAVE","values":[],"createdBy":"7"}"#,
    ] {
        assert_eq!(
            accepted_or_rejected::<CreateResourceKeyRequest>(smuggled).err(),
            Some(None),
            "a smuggled field is a deserialization rejection: {smuggled}"
        );
    }

    for smuggled in [
        r#"{"key":"GENERAL_SAVE","values":[]}"#,
        r#"{"id":1,"values":[]}"#,
        r#"{"values":[],"pageSize":1}"#,
    ] {
        assert_eq!(
            accepted_or_rejected::<ReplaceTranslationsRequest>(smuggled).err(),
            Some(None),
            "a smuggled field is a deserialization rejection: {smuggled}"
        );
    }
}

#[test]
fn a_create_body_missing_either_field_does_not_deserialize() {
    for body in [r#"{"key":"GENERAL_SAVE"}"#, r#"{"values":[]}"#, "{}"] {
        assert_eq!(
            accepted_or_rejected::<CreateResourceKeyRequest>(body).err(),
            Some(None),
            "a create body missing a required field must not deserialize: {body}"
        );
    }

    assert_eq!(
        accepted_or_rejected::<ReplaceTranslationsRequest>("{}").err(),
        Some(None),
        "an absent `values` is not an empty one"
    );
}

#[track_caller]
fn query(uri: &str) -> Result<ResourceKeyQuery, ()> {
    let uri: axum::http::Uri = uri.parse().expect("the test URI parses");
    axum::extract::Query::try_from_uri(&uri)
        .map(|axum::extract::Query(parsed)| parsed)
        .map_err(|_| ())
}

#[test]
fn a_bare_path_is_a_valid_listing_request() {
    let parsed = query("/api/admin/resource-keys").expect("a bare path is a valid query");

    assert_eq!(parsed.search, None);
    assert_eq!(parsed.page_index, 0);
    assert_eq!(parsed.page_size, MAX_PAGE_SIZE);
    assert!(parsed.validate().is_ok());
}

#[test]
fn an_oversized_page_size_deserializes_and_is_left_for_the_clamp() {
    let parsed = query("/api/admin/resource-keys?pageSize=10000").expect("it deserializes");

    assert_eq!(parsed.page_size, 10_000);
    assert!(
        parsed.validate().is_ok(),
        "an oversized page size is clamped downstream, never rejected"
    );
}

#[test]
fn a_negative_page_index_does_not_deserialize_at_all() {
    assert!(query("/api/admin/resource-keys?pageIndex=-1").is_err());
    assert!(query("/api/admin/resource-keys?pageSize=-1").is_err());
    assert!(query("/api/admin/resource-keys?pageIndex=abc").is_err());
}

#[test]
fn the_search_term_is_bounded_at_a_hundred_and_twenty_eight_characters() {
    assert_eq!(SEARCH_MAX_LEN, 128, "§12's bound on the search term");
    let bound = usize::try_from(SEARCH_MAX_LEN).expect("128 fits a usize");

    let longest = "k".repeat(bound);
    let parsed =
        query(&format!("/api/admin/resource-keys?search={longest}")).expect("it deserializes");
    assert_eq!(parsed.search.as_deref(), Some(longest.as_str()));
    assert!(parsed.validate().is_ok());

    let over_long = "k".repeat(bound + 1);
    let parsed =
        query(&format!("/api/admin/resource-keys?search={over_long}")).expect("it deserializes");
    assert!(parsed.validate().is_err(), "an over-long term is rejected");
}

#[test]
fn a_search_term_containing_a_wildcard_reaches_the_boundary_untouched() {
    let parsed =
        query("/api/admin/resource-keys?search=100%25%20%5Fdone").expect("it deserializes");

    assert_eq!(parsed.search.as_deref(), Some("100% _done"));
}

#[test]
fn the_query_refuses_the_references_sort_parameter() {
    assert!(query("/api/admin/resource-keys?sortingColumn=createdOn").is_err());
    assert!(query("/api/admin/resource-keys?searchKeyword=save").is_err());
    assert!(query("/api/admin/resource-keys?page=2").is_err());
}

/// The newtype is transparent in the document exactly as it is on the wire.
#[test]
fn the_translation_set_describes_itself_as_an_array_of_entries() {
    use utoipa::PartialSchema;

    let schema = serde_json::to_value(<TranslationSet as PartialSchema>::schema())
        .expect("the schema serializes");

    assert_eq!(schema["type"], "array");
    assert_eq!(
        schema["items"]["$ref"], "#/components/schemas/TranslationInput",
        "the entries are the shared entry schema, not a second inline copy"
    );
}

/// `values` is a map with string values and no enumerated keys (criterion 14).
#[test]
fn the_detail_describes_its_values_as_an_unenumerated_string_map() {
    use utoipa::PartialSchema;

    let schema = serde_json::to_value(<ResourceKeyDetail as PartialSchema>::schema())
        .expect("the schema serializes");
    let values = &schema["properties"]["values"];

    assert_eq!(values["type"], "object");
    assert_eq!(values["additionalProperties"]["type"], "string");
    assert!(
        values.get("enum").is_none() && values.get("properties").is_none(),
        "the keys are not enumerated: {values}"
    );
}

/// The query string is three parameters, spelled the way the client sends them (criterion 14).
#[test]
fn the_query_declares_exactly_its_three_camel_case_parameters() {
    use utoipa::IntoParams;
    use utoipa::openapi::path::ParameterIn;

    let params = <ResourceKeyQuery as IntoParams>::into_params(|| None);
    let names: Vec<&str> = params.iter().map(|param| param.name.as_str()).collect();

    assert_eq!(names, vec!["search", "pageIndex", "pageSize"]);
    assert!(
        params
            .iter()
            .all(|param| param.parameter_in == ParameterIn::Query),
        "every one of them is read from the query string"
    );
}
