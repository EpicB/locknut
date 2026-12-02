use std::collections::BTreeMap;

use sea_orm::entity::prelude::IdenStatic;

use super::*;
use crate::core::entities::language;

/// A non-Latin, right-to-left endonym, in a constant so the RTL run does not have to be read
/// inline in an assertion. `languages.name` is `VARCHAR(64)` — a character limit, not a byte
/// one — and this is also the value that shows the name reaches the wire as UTF-8 rather than
/// as `\u` escapes, which is what makes the byte-identity claim in the module doc a claim
/// about bytes.
const ARABIC_ENDONYM: &str = "العربية";

/// The ASCII sample: the default locale, left-to-right, so one assertion can hold the whole
/// serialized body as a literal.
fn english() -> LanguageSummary {
    LanguageSummary {
        code: "en".to_owned(),
        name: "English".to_owned(),
        is_rtl: false,
        is_default: true,
    }
}

#[test]
fn the_summary_serializes_to_exactly_the_four_camel_case_fields() {
    let json = serde_json::to_string(&english()).expect("the summary serializes");

    assert_eq!(
        json, r#"{"code":"en","name":"English","isRtl":false,"isDefault":true}"#,
        "the wire keys are camelCase, in declaration order"
    );
}

#[test]
fn a_right_to_left_locale_serializes_its_endonym_as_utf8_and_its_flags_as_booleans() {
    let arabic = LanguageSummary {
        code: "ar".to_owned(),
        name: ARABIC_ENDONYM.to_owned(),
        is_rtl: true,
        is_default: false,
    };

    let json = serde_json::to_string(&arabic).expect("the summary serializes");

    assert_eq!(
        json,
        format!(r#"{{"code":"ar","name":"{ARABIC_ENDONYM}","isRtl":true,"isDefault":false}}"#),
        "the endonym reaches the wire as UTF-8, and both flags as JSON booleans"
    );
}

#[test]
fn the_summary_serializes_no_identifier_and_no_audit_or_soft_delete_field() {
    let value: serde_json::Value = serde_json::to_value(english()).expect("the summary serializes");
    let object = match value {
        serde_json::Value::Object(map) => map,
        other => panic!("a language summary serializes to a JSON object, got {other}"),
    };

    let keys: Vec<&str> = object.keys().map(String::as_str).collect();

    assert_eq!(
        keys,
        vec!["code", "isDefault", "isRtl", "name"],
        "exactly the four wire fields — no languageId, no createdOn/createdBy, no \
         updatedOn/updatedBy, no isDeleted/deletedOn"
    );
}

#[test]
fn each_field_name_matches_the_languages_column_it_reads_from() {
    let LanguageSummary {
        code,
        name,
        is_rtl,
        is_default,
    } = english();
    let _ = (code, name, is_rtl, is_default);

    assert_eq!(language::Column::Code.as_str(), "code");
    assert_eq!(language::Column::Name.as_str(), "name");
    assert_eq!(language::Column::IsRtl.as_str(), "is_rtl");
    assert_eq!(language::Column::IsDefault.as_str(), "is_default");
}

#[test]
fn a_catalogue_map_serializes_at_the_top_level_with_no_envelope() {
    let mut catalogue = BTreeMap::new();
    catalogue.insert("GENERAL_SAVE".to_owned(), "Save".to_owned());
    catalogue.insert("GENERAL_CANCEL".to_owned(), "Cancel".to_owned());

    let json = serde_json::to_string(&catalogue).expect("the catalogue serializes");

    assert_eq!(
        json, r#"{"GENERAL_CANCEL":"Cancel","GENERAL_SAVE":"Save"}"#,
        "the identifier→text map is the whole body, in key order"
    );
}

#[test]
fn a_catalogue_map_serializes_byte_identically_whatever_order_it_was_built_in() {
    let mut built_forwards = BTreeMap::new();
    built_forwards.insert("A_KEY".to_owned(), "first".to_owned());
    built_forwards.insert("B_KEY".to_owned(), "second".to_owned());
    built_forwards.insert("C_KEY".to_owned(), "third".to_owned());

    let mut built_backwards = BTreeMap::new();
    built_backwards.insert("C_KEY".to_owned(), "third".to_owned());
    built_backwards.insert("B_KEY".to_owned(), "second".to_owned());
    built_backwards.insert("A_KEY".to_owned(), "first".to_owned());

    let forwards = serde_json::to_vec(&built_forwards).expect("the catalogue serializes");
    let backwards = serde_json::to_vec(&built_backwards).expect("the catalogue serializes");

    assert_eq!(
        forwards, backwards,
        "an ordered map makes two builds of one catalogue byte-identical"
    );
}

/// A create body with every field filled in, so a test states only what it is about. `code` is
/// a plain parameter because this type puts no rule on it — that is itself asserted below.
fn create_body(code: &str, name: &str, is_rtl: bool) -> String {
    serde_json::json!({ "code": code, "name": name, "isRtl": is_rtl }).to_string()
}

/// Deserialize **and** validate, in that order — which is the order
/// [`validated`](crate::web::controllers::validated) uses. The two failure shapes are collapsed into the
/// field names a 422 would report, so a test asserts on the same thing the wire does:
/// `Err(None)` is a body that did not deserialize (`validated` reports no field for it),
/// `Err(Some(names))` is a body that failed a rule. Deliberately the same helper
/// `dtos::lookup`'s tests use, spelled the same way, because the two request families must
/// answer a malformed body identically.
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
fn accepted_create(code: &str, name: &str, is_rtl: bool) -> CreateLanguageRequest {
    match accepted_or_rejected::<CreateLanguageRequest>(&create_body(code, name, is_rtl)) {
        Ok(request) => request,
        Err(fields) => {
            panic!("({code:?}, {name:?}) is a valid create body, rejected: {fields:?}")
        }
    }
}

#[track_caller]
fn rejected_create(code: &str, name: &str) -> Option<Vec<String>> {
    match accepted_or_rejected::<CreateLanguageRequest>(&create_body(code, name, false)) {
        Ok(request) => panic!(
            "({code:?}, {name:?}) was accepted as ({:?}, {:?})",
            request.code, request.name
        ),
        Err(fields) => fields,
    }
}

#[test]
fn a_well_formed_create_body_keeps_all_three_fields_as_sent() {
    let request = accepted_create("pt-BR", "Português", false);

    assert_eq!(request.code, "pt-BR");
    assert_eq!(request.name, "Português");
    assert!(!request.is_rtl);

    let rtl = accepted_create("ar", ARABIC_ENDONYM, true);
    assert_eq!(rtl.name, ARABIC_ENDONYM);
    assert!(rtl.is_rtl);
}

#[test]
fn the_code_field_carries_no_rule_so_the_handler_is_the_only_grammar() {
    assert_eq!(accepted_create("en:rl\n", "English", false).code, "en:rl\n");
    assert_eq!(accepted_create("", "English", false).code, "");
}

#[test]
fn a_create_body_missing_a_required_field_does_not_deserialize() {
    for body in [
        r#"{"name":"English","isRtl":false}"#,
        r#"{"code":"en","isRtl":false}"#,
        r#"{"code":"en","name":"English"}"#,
    ] {
        assert_eq!(
            accepted_or_rejected::<CreateLanguageRequest>(body).err(),
            Some(None),
            "a body missing a required field must not deserialize: {body}"
        );
    }
}

#[test]
fn a_create_body_naming_the_default_flag_is_refused_rather_than_obeyed_or_ignored() {
    for body in [
        r#"{"code":"en","name":"English","isRtl":false,"isDefault":true}"#,
        r#"{"code":"en","name":"English","isRtl":false,"isDefault":false}"#,
    ] {
        assert_eq!(
            accepted_or_rejected::<CreateLanguageRequest>(body).err(),
            Some(None),
            "a create body naming the default flag is a 422: {body}"
        );
    }
}

#[test]
fn the_create_body_is_camel_case_and_refuses_anything_it_does_not_name() {
    assert_eq!(
        accepted_or_rejected::<CreateLanguageRequest>(
            r#"{"code":"en","name":"English","is_rtl":false}"#
        )
        .err(),
        Some(None),
        "the snake_case spelling is not the wire spelling"
    );

    for smuggled in [
        r#"{"code":"en","name":"English","isRtl":false,"languageId":7}"#,
        r#"{"code":"en","name":"English","isRtl":false,"isDeleted":true}"#,
        r#"{"code":"en","name":"English","isRtl":false,"createdBy":"1"}"#,
    ] {
        assert_eq!(
            accepted_or_rejected::<CreateLanguageRequest>(smuggled).err(),
            Some(None),
            "a smuggled field is a deserialization rejection: {smuggled}"
        );
    }
}

#[test]
fn a_blank_or_whitespace_only_name_is_rejected() {
    for name in ["", " ", "\t", "\n", "   "] {
        assert_eq!(
            rejected_create("en", name),
            Some(vec!["name".to_owned()]),
            "{name:?} should be rejected as `name`"
        );
    }
}

#[test]
fn a_name_is_stored_as_typed_and_not_trimmed() {
    assert_eq!(accepted_create("en", " English ", false).name, " English ");
}

#[test]
fn the_name_bound_is_the_column_width_and_counts_characters() {
    assert_eq!(NAME_MAX_LEN, 64, "`languages.name` is varchar(64)");
    let bound = usize::try_from(NAME_MAX_LEN).expect("64 fits a usize on every target");

    let longest = "ع".repeat(bound);
    assert_eq!(accepted_create("ar", &longest, true).name, longest);

    let over_long = "a".repeat(bound + 1);
    assert_eq!(
        rejected_create("en", &over_long),
        Some(vec!["name".to_owned()])
    );
}

#[test]
fn the_update_body_keeps_the_two_editable_fields_under_the_create_bodys_rules() {
    let updated = match accepted_or_rejected::<UpdateLanguageRequest>(
        r#"{"name":"Português (Brasil)","isRtl":false}"#,
    ) {
        Ok(request) => request,
        Err(fields) => panic!("a valid update body was rejected: {fields:?}"),
    };
    assert_eq!(updated.name, "Português (Brasil)");
    assert!(!updated.is_rtl);

    assert_eq!(
        accepted_or_rejected::<UpdateLanguageRequest>(r#"{"name":"  ","isRtl":false}"#).err(),
        Some(Some(vec!["name".to_owned()]))
    );
    assert_eq!(
        accepted_or_rejected::<UpdateLanguageRequest>(&format!(
            r#"{{"name":"{}","isRtl":false}}"#,
            "a".repeat(65)
        ))
        .err(),
        Some(Some(vec!["name".to_owned()]))
    );
}

#[test]
fn the_update_body_refuses_a_smuggled_code_or_default_flag() {
    for body in [
        r#"{"code":"pt","name":"Português","isRtl":false}"#,
        r#"{"name":"Português","isRtl":false,"isDefault":true}"#,
        r#"{"languageId":7,"name":"Português","isRtl":false}"#,
    ] {
        assert_eq!(
            accepted_or_rejected::<UpdateLanguageRequest>(body).err(),
            Some(None),
            "an immutable or unnamed field must be a deserialization rejection: {body}"
        );
    }
}

#[test]
fn an_update_body_missing_its_direction_does_not_deserialize() {
    assert_eq!(
        accepted_or_rejected::<UpdateLanguageRequest>(r#"{"name":"Português"}"#).err(),
        Some(None)
    );
}
