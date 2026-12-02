use super::*;

/// The two projections the fold consumes, built without a database.
fn key_row(resource_key_id: i64, key: &str) -> KeyRow {
    KeyRow {
        resource_key_id,
        key: key.to_owned(),
    }
}

fn value_row(resource_key_id: i64, value: &str) -> ValueRow {
    ValueRow {
        resource_key_id,
        value: value.to_owned(),
    }
}

#[track_caller]
fn parsed(raw: &str) -> LanguageCode {
    match LanguageCode::parse(raw) {
        Ok(code) => code,
        Err(error) => panic!("{raw:?} is a valid language tag but was rejected as {error:?}"),
    }
}

#[test]
fn the_language_list_key_is_the_exact_literal_the_spec_names() {
    assert_eq!(LANGUAGES_CACHE_KEY, "i18n:v1:langs");
}

#[test]
fn the_catalogue_key_is_the_exact_literal_with_the_code_interpolated() {
    assert_eq!(resources_cache_key(&parsed("en")), "i18n:v1:res:en");
    assert_eq!(resources_cache_key(&parsed("pt-BR")), "i18n:v1:res:pt-br");
    assert_eq!(
        resources_cache_key(&parsed("ZH-Hant")),
        "i18n:v1:res:zh-hant"
    );
}

#[test]
fn two_spellings_of_one_code_address_one_cache_entry() {
    assert_eq!(
        resources_cache_key(&parsed("pt-BR")),
        resources_cache_key(&parsed("PT-br"))
    );
}

#[test]
fn the_variable_segment_of_the_catalogue_key_is_the_last_one() {
    let code = parsed("pt-BR");
    let key = resources_cache_key(&code);

    let (namespace, variable) = key
        .rsplit_once(':')
        .expect("the catalogue key carries a separator");

    assert_eq!(
        namespace, "i18n:v1:res",
        "the literal part precedes the code"
    );
    assert_eq!(
        variable,
        code.as_str(),
        "everything after the final separator is exactly the validated code"
    );
}

#[test]
fn the_two_key_spaces_cannot_collide_with_each_other_or_with_the_limiters() {
    let catalogue = resources_cache_key(&parsed("en"));

    assert_ne!(catalogue, LANGUAGES_CACHE_KEY);
    assert!(!catalogue.starts_with(LANGUAGES_CACHE_KEY));
    assert!(catalogue.starts_with("i18n:"));
    assert!(LANGUAGES_CACHE_KEY.starts_with("i18n:"));
    for family in ["rl:", "rlf:", "rlg:", "rlp:"] {
        assert!(!catalogue.starts_with(family));
        assert!(!LANGUAGES_CACHE_KEY.starts_with(family));
    }
}

#[test]
fn the_cache_lifetime_is_at_least_one_second() {
    assert!(RESOURCE_CACHE_TTL >= Duration::from_secs(1));
}

#[test]
fn a_value_whose_key_is_not_live_is_dropped() {
    let catalogue = join_catalogue(
        vec![key_row(1, "GENERAL_SAVE")],
        vec![value_row(1, "Save"), value_row(2, "Cancel")],
    );

    assert_eq!(catalogue.len(), 1);
    assert_eq!(
        catalogue.get("GENERAL_SAVE").map(String::as_str),
        Some("Save")
    );
    assert!(
        !catalogue.values().any(|text| text == "Cancel"),
        "a retired key's string must not be served under any identifier: {catalogue:?}"
    );
}

#[test]
fn a_key_with_no_value_is_absent_rather_than_empty() {
    let catalogue = join_catalogue(
        vec![key_row(1, "GENERAL_SAVE"), key_row(2, "GENERAL_CANCEL")],
        vec![value_row(1, "Save")],
    );

    assert_eq!(catalogue.len(), 1);
    assert!(
        !catalogue.contains_key("GENERAL_CANCEL"),
        "an untranslated key is absent from the map: {catalogue:?}"
    );
}

#[test]
fn every_live_key_with_a_value_is_present_in_key_order() {
    let catalogue = join_catalogue(
        vec![
            key_row(1, "GENERAL_SAVE"),
            key_row(2, "GENERAL_CANCEL"),
            key_row(3, "GENERAL_DELETE"),
        ],
        vec![
            value_row(3, "Delete"),
            value_row(1, "Save"),
            value_row(2, "Cancel"),
        ],
    );

    let entries: Vec<(&str, &str)> = catalogue
        .iter()
        .map(|(key, text)| (key.as_str(), text.as_str()))
        .collect();

    assert_eq!(
        entries,
        vec![
            ("GENERAL_CANCEL", "Cancel"),
            ("GENERAL_DELETE", "Delete"),
            ("GENERAL_SAVE", "Save"),
        ]
    );
}

#[test]
fn a_language_with_no_values_folds_to_an_empty_map() {
    let catalogue = join_catalogue(
        vec![key_row(1, "GENERAL_SAVE"), key_row(2, "GENERAL_CANCEL")],
        Vec::new(),
    );

    assert!(catalogue.is_empty());
}

#[test]
fn no_live_keys_drops_every_value() {
    let catalogue = join_catalogue(
        Vec::new(),
        vec![value_row(1, "Save"), value_row(2, "Cancel")],
    );

    assert!(
        catalogue.is_empty(),
        "no live key means no served string: {catalogue:?}"
    );
}

#[test]
fn an_empty_database_folds_to_an_empty_map() {
    let catalogue = join_catalogue(Vec::new(), Vec::new());

    assert!(catalogue.is_empty());
}

#[test]
fn a_language_list_body_round_trips_through_the_cache_shape() {
    let served = vec![
        LanguageSummary {
            code: "en".to_owned(),
            name: "English".to_owned(),
            is_rtl: false,
            is_default: true,
        },
        LanguageSummary {
            code: "ar".to_owned(),
            name: "العربية".to_owned(),
            is_rtl: true,
            is_default: false,
        },
    ];

    let body = serde_json::to_string(&served).expect("the list serializes");
    let parsed: Vec<LanguageSummary> =
        serde_json::from_str(&body).expect("a cached list parses back");

    assert_eq!(parsed, served);
}

#[test]
fn a_catalogue_body_round_trips_through_the_cache_shape() {
    let served = join_catalogue(
        vec![key_row(1, "GENERAL_SAVE")],
        vec![value_row(1, "Enregistrer")],
    );

    let body = serde_json::to_string(&served).expect("the catalogue serializes");
    let parsed: BTreeMap<String, String> =
        serde_json::from_str(&body).expect("a cached catalogue parses back");

    assert_eq!(parsed, served);
}

#[test]
fn a_body_from_another_shape_does_not_parse_into_the_current_one() {
    assert!(serde_json::from_str::<Vec<LanguageSummary>>(r#"[{"code":"en"}]"#).is_err());
    assert!(serde_json::from_str::<Vec<LanguageSummary>>("{").is_err());
    assert!(serde_json::from_str::<BTreeMap<String, String>>(r#"{"A":1}"#).is_err());
}
