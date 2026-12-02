use super::*;

/// The whole rejection contract in one place: the variant, and the one field name the
/// operator's log line gets. Callers are separate `#[test]`s so a failure names the shape in
/// the test name; the message names the exact input inside a shape.
#[track_caller]
fn assert_rejected(raw: &str) {
    match LookupType::parse(raw) {
        Err(AppError::Validation { fields }) => {
            assert_eq!(
                fields,
                vec![FIELD],
                "{raw:?} was rejected, but not as the `type` parameter"
            );
        }
        Err(other) => {
            panic!("{raw:?} was rejected as {other:?}, not as a boundary validation failure")
        }
        Ok(lookup_type) => panic!("{raw:?} was accepted as {:?}", lookup_type.as_str()),
    }
}

#[track_caller]
fn parsed(raw: &str) -> LookupType {
    match LookupType::parse(raw) {
        Ok(lookup_type) => lookup_type,
        Err(err) => panic!("{raw:?} is a valid category but was rejected as {err:?}"),
    }
}

#[test]
fn a_lower_case_word_is_accepted() {
    assert_eq!(parsed("countries").as_str(), "countries");
}

#[test]
fn an_underscore_separated_category_is_accepted() {
    assert_eq!(parsed("document_types").as_str(), "document_types");
}

#[test]
fn digits_are_accepted() {
    assert_eq!(parsed("iso3166_1").as_str(), "iso3166_1");
    assert_eq!(parsed("iso4217").as_str(), "iso4217");
}

#[test]
fn a_single_character_category_is_accepted() {
    assert_eq!(parsed("a").as_str(), "a");
    assert_eq!(parsed("7").as_str(), "7");
    assert_eq!(parsed("_").as_str(), "_");
}

#[test]
fn mixed_case_input_is_lowercased() {
    assert_eq!(parsed("Countries").as_str(), "countries");
    assert_eq!(parsed("DOCUMENT_TYPES").as_str(), "document_types");
    assert_eq!(parsed("ISO3166_1").as_str(), "iso3166_1");
}

#[test]
fn two_spellings_of_one_category_compare_equal() {
    assert_eq!(parsed("Countries"), parsed("cOUNTRIES"));
    assert_ne!(parsed("countries"), parsed("country"));
}

#[test]
fn every_accessor_yields_the_same_lowercased_form() {
    let lookup_type = parsed("Document_Types");

    assert_eq!(lookup_type.as_str(), "document_types");
    assert_eq!(lookup_type.as_ref() as &str, "document_types");
    assert_eq!(lookup_type.to_string(), "document_types");
}

#[test]
fn the_longest_accepted_category_is_exactly_the_column_width() {
    let longest = "a".repeat(MAX_LEN);

    assert_eq!(parsed(&longest).as_str().len(), MAX_LEN);
}

#[test]
fn the_length_bound_is_the_column_width() {
    assert_eq!(MAX_LEN, 64, "`lookups.lookup_type` is varchar(64)");
}

#[test]
fn an_empty_category_is_rejected() {
    assert_rejected("");
}

#[test]
fn a_sixty_five_character_category_is_rejected() {
    let over_long = "a".repeat(MAX_LEN + 1);

    assert_rejected(&over_long);
}

#[test]
fn a_category_containing_a_colon_is_rejected() {
    assert_rejected("countries:");
    assert_rejected(":countries");
    assert_rejected("countries:rl");
    assert_rejected("rl:src");
}

#[test]
fn a_category_containing_a_hyphen_is_rejected() {
    assert_rejected("document-types");
    assert_rejected("-countries");
}

#[test]
fn a_category_containing_a_space_is_rejected() {
    assert_rejected("document types");
    assert_rejected("countries ");
    assert_rejected(" countries");
    assert_rejected(" ");
}

#[test]
fn a_category_containing_a_newline_is_rejected() {
    assert_rejected("countries\n");
    assert_rejected("count\nries");
    assert_rejected("\n");
}

#[test]
fn a_percent_encoded_control_character_is_rejected() {
    assert_rejected("countries%0a");
    assert_rejected("%0a");
    assert_rejected("countries\n");
}

#[test]
fn a_redis_glob_character_is_rejected() {
    assert_rejected("countr*");
    assert_rejected("countrie?");
    assert_rejected("countr[ie]s");
}

#[test]
fn a_non_ascii_letter_is_rejected() {
    assert_rejected("países");
    assert_rejected("國家");
}

#[test]
fn a_character_outside_the_permitted_set_is_rejected_by_construction() {
    for raw in [
        "countries.",
        "countries/",
        "countries\\",
        "countries%",
        "countries;",
        "countries'",
        "countries\"",
        "countries{}",
        "countries|",
        "countries@example.com",
        "countries\t",
        "countries\r",
        "countries\u{0}",
        "countries\u{7f}",
        "countries\u{200b}",
    ] {
        assert_rejected(raw);
    }
}

#[test]
fn no_accepted_category_can_carry_a_key_separator_or_a_glob() {
    for byte in u8::MIN..=u8::MAX {
        let candidate = format!("a{}", char::from(byte));

        let Ok(lookup_type) = LookupType::parse(&candidate) else {
            continue;
        };

        assert!(
            lookup_type
                .as_str()
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
            "{candidate:?} was accepted as {:?}, which is outside the key-safe alphabet",
            lookup_type.as_str()
        );
    }
}

#[test]
fn a_rejection_carries_the_field_name_and_never_the_value() {
    let sentinel = "secret_category_ZZZ:leaked";

    match LookupType::parse(sentinel) {
        Err(AppError::Validation { fields }) => {
            assert_eq!(fields, vec![FIELD]);
            assert!(
                !fields.iter().any(|field| field.contains("secret_category")),
                "the rejected value reached the field list: {fields:?}"
            );
        }
        other => panic!("expected a validation rejection, got {other:?}"),
    }

    let err = AppError::Validation {
        fields: vec![FIELD],
    };
    assert_eq!(err.to_string(), "validation failed");
}

#[test]
fn an_accepted_category_re_parses_to_itself() {
    for raw in ["countries", "Document_Types", "ISO3166_1", "_"] {
        let once = parsed(raw);
        let twice = parsed(once.as_str());

        assert_eq!(once, twice);
        assert_eq!(twice.as_str(), once.as_str());
    }
}

#[test]
fn a_digits_only_category_is_accepted() {
    assert_eq!(parsed("2026").as_str(), "2026");
}

#[test]
fn a_full_width_mixed_case_category_is_accepted_and_lowered() {
    let raw = "A".repeat(MAX_LEN);

    let lowered = parsed(&raw);

    assert_eq!(lowered.as_str().len(), MAX_LEN);
    assert_eq!(lowered.as_str(), "a".repeat(MAX_LEN));
}
