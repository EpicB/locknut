use super::*;

/// The whole rejection contract in one place: the variant, and the one field name the
/// operator's log line gets. Callers are separate `#[test]`s so a failure names the
/// shape in the test name; the message names the exact input inside a shape.
#[track_caller]
fn assert_rejected(raw: &str) {
    match LanguageCode::parse(raw) {
        Err(AppError::Validation { fields }) => {
            assert_eq!(
                fields,
                vec![FIELD],
                "{raw:?} was rejected, but not as the `lang` path parameter"
            );
        }
        Err(other) => {
            panic!("{raw:?} was rejected as {other:?}, not as a boundary validation failure")
        }
        Ok(code) => panic!("{raw:?} was accepted as {:?}", code.as_str()),
    }
}

#[track_caller]
fn parsed(raw: &str) -> LanguageCode {
    match LanguageCode::parse(raw) {
        Ok(code) => code,
        Err(err) => panic!("{raw:?} is a valid language tag but was rejected as {err:?}"),
    }
}

#[test]
fn a_two_letter_code_is_accepted() {
    assert_eq!(parsed("en").as_str(), "en");
}

#[test]
fn a_three_letter_code_is_accepted() {
    assert_eq!(parsed("eng").as_str(), "eng");
}

#[test]
fn a_two_character_subtag_is_accepted() {
    assert_eq!(parsed("pt-br").as_str(), "pt-br");
}

#[test]
fn a_subtag_is_accepted_and_lowercased() {
    assert_eq!(parsed("pt-BR").as_str(), "pt-br");
}

#[test]
fn a_four_character_script_subtag_is_accepted() {
    assert_eq!(parsed("zh-Hant").as_str(), "zh-hant");
}

#[test]
fn a_numeric_subtag_is_accepted() {
    assert_eq!(parsed("es-419").as_str(), "es-419");
}

#[test]
fn an_eight_character_subtag_is_accepted() {
    assert_eq!(parsed("en-abcdefgh").as_str(), "en-abcdefgh");
}

#[test]
fn mixed_case_input_is_lowercased() {
    assert_eq!(parsed("EN").as_str(), "en");
    assert_eq!(parsed("Pt-Br").as_str(), "pt-br");
    assert_eq!(parsed("ZH-HANT").as_str(), "zh-hant");
}

#[test]
fn two_spellings_of_one_code_compare_equal() {
    assert_eq!(parsed("pt-BR"), parsed("PT-br"));
    assert_eq!(parsed("En"), parsed("eN"));
    assert_ne!(parsed("pt-br"), parsed("pt-pt"));
}

#[test]
fn every_accessor_yields_the_same_lowercased_form() {
    let code = parsed("PT-br");

    assert_eq!(code.as_str(), "pt-br");
    assert_eq!(code.as_ref() as &str, "pt-br");
    assert_eq!(code.to_string(), "pt-br");
}

#[test]
fn the_longest_accepted_code_fits_the_column() {
    let longest = parsed("eng-abcdefgh");

    assert_eq!(longest.as_str().len(), 12);
    assert!(longest.as_str().len() <= MAX_LEN);
}

#[test]
fn an_empty_code_is_rejected() {
    assert_rejected("");
}

#[test]
fn a_one_letter_code_is_rejected() {
    assert_rejected("e");
}

#[test]
fn a_four_letter_code_is_rejected() {
    assert_rejected("engl");
}

#[test]
fn an_all_digit_code_is_rejected() {
    assert_rejected("12");
    assert_rejected("419");
}

#[test]
fn a_seventeen_character_code_is_rejected() {
    let over_long = "en-abcdefghijklmn";
    assert_eq!(over_long.len(), MAX_LEN + 1);
    assert_rejected(over_long);
}

#[test]
fn a_code_containing_a_colon_is_rejected() {
    assert_rejected("en:");
    assert_rejected("en:rl");
    assert_rejected(":en");
}

#[test]
fn a_code_containing_a_space_is_rejected() {
    assert_rejected("e n");
    assert_rejected("en ");
    assert_rejected(" en");
}

#[test]
fn a_code_containing_a_newline_is_rejected() {
    assert_rejected("en\n");
    assert_rejected("e\nn");
    assert_rejected("\n");
}

#[test]
fn a_percent_encoded_control_character_is_rejected() {
    assert_rejected("en%0a");
    assert_rejected("%0a");
    assert_rejected("en\n");
}

#[test]
fn a_trailing_hyphen_with_no_subtag_is_rejected() {
    assert_rejected("en-");
    assert_rejected("eng-");
}

#[test]
fn a_hyphen_with_no_primary_subtag_is_rejected() {
    assert_rejected("-br");
    assert_rejected("-");
}

#[test]
fn a_one_character_subtag_is_rejected() {
    assert_rejected("en-b");
}

#[test]
fn a_nine_character_subtag_is_rejected() {
    assert_rejected("en-abcdefghi");
}

#[test]
fn a_subtag_containing_an_underscore_is_rejected() {
    assert_rejected("pt-b_r");
    assert_rejected("pt_BR");
}

#[test]
fn a_second_subtag_is_rejected() {
    assert_rejected("zh-Hant-TW");
    assert_rejected("en-US-x-private");
}

#[test]
fn a_non_ascii_letter_is_rejected() {
    assert_rejected("ên");
    assert_rejected("en-ção");
}

#[test]
fn a_character_outside_the_permitted_set_is_rejected_by_construction() {
    for raw in [
        "en*",
        "en?",
        "en[",
        "{en}",
        "e/n",
        "e.n",
        "e\\n",
        "en%",
        "en\t",
        "en\r",
        "en\u{0}",
        "en\u{7f}",
        "en\u{200b}",
        "en;",
        "en'",
        "en\"",
    ] {
        assert_rejected(raw);
    }
}
