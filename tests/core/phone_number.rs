use super::*;

/// The whole rejection contract in one place: the variant, and the one field name the
/// operator's log line gets. Callers are separate `#[test]`s so a failure names the shape
/// in the test name; the message names the exact input inside a shape.
#[track_caller]
fn assert_rejected(raw: &str) {
    match PhoneNumber::parse(raw) {
        Err(AppError::Validation { fields }) => {
            assert_eq!(
                fields,
                vec![PhoneNumber::FIELD],
                "{raw:?} was rejected, but not as the `phone` field"
            );
        }
        Err(other) => {
            panic!("{raw:?} was rejected as {other:?}, not as a boundary validation failure")
        }
        Ok(number) => panic!("{raw:?} was accepted as {:?}", number.as_str()),
    }
}

#[track_caller]
fn parsed(raw: &str) -> PhoneNumber {
    match PhoneNumber::parse(raw) {
        Ok(number) => number,
        Err(err) => panic!("{raw:?} is a valid E.164 number but was rejected as {err:?}"),
    }
}

#[test]
fn an_international_number_is_accepted_unchanged() {
    for raw in ["+15550100", "+447700900123", "+81312345678", "+3312345678"] {
        assert_eq!(parsed(raw).as_str(), raw);
    }
}

#[test]
fn a_single_digit_number_is_accepted() {
    assert_eq!(parsed("+1").as_str(), "+1");
    assert_eq!(parsed("+9").as_str(), "+9");
}

#[test]
fn a_fifteen_digit_number_is_accepted() {
    let longest = format!("+1{}", "5".repeat(MAX_DIGITS - 1));

    assert_eq!(parsed(&longest).as_str(), longest);
    assert_eq!(parsed(&longest).as_str().len(), MAX_LEN);
}

#[test]
fn a_zero_that_is_not_the_first_digit_is_accepted() {
    assert_eq!(parsed("+10").as_str(), "+10");
    assert_eq!(parsed("+1005550100").as_str(), "+1005550100");
    assert_eq!(parsed("+440").as_str(), "+440");
}

#[test]
fn an_accepted_number_re_parses_to_itself() {
    for raw in ["+1", "+15550100", "+447700900123"] {
        let once = parsed(raw);
        let twice = parsed(once.as_str());

        assert_eq!(once.as_str(), twice.as_str());
        assert!(once == twice);
    }
}

#[test]
fn a_number_without_a_leading_plus_is_rejected() {
    assert_rejected("447700900123");
    assert_rejected("00447700900123");
    assert_rejected("15550100");
}

#[test]
fn an_empty_number_is_rejected() {
    assert_rejected("");
}

#[test]
fn a_plus_with_no_digits_is_rejected() {
    assert_rejected("+");
}

#[test]
fn a_leading_zero_after_the_plus_is_rejected() {
    assert_rejected("+0");
    assert_rejected("+07700900123");
    assert_rejected("+0447700900123");
}

#[test]
fn a_number_containing_a_space_is_rejected() {
    assert_rejected("+44 7700 900123");
    assert_rejected(" +447700900123");
    assert_rejected("+447700900123 ");
    assert_rejected("+ 447700900123");
    assert_rejected(" ");
}

#[test]
fn a_number_containing_a_hyphen_is_rejected() {
    assert_rejected("+1-555-0100");
    assert_rejected("+44-7700900123");
    assert_rejected("+1555-0100");
}

#[test]
fn a_number_containing_parentheses_is_rejected() {
    assert_rejected("+1(555)0100");
    assert_rejected("(555)0100");
    assert_rejected("+44(0)7700900123");
}

#[test]
fn a_number_containing_any_other_non_digit_is_rejected() {
    for raw in [
        "+1.555.0100",
        "+15550100x123",
        "+15550100;ext=123",
        "+1_555_0100",
        "+1/5550100",
        "++15550100",
        "+15550100+",
        "+1555\u{0000}0100",
        "+15550100\n",
        "+1555\t0100",
        "+15550100\r\n",
        "tel:+15550100",
        "+1e5",
    ] {
        assert_rejected(raw);
    }
}

#[test]
fn a_non_ascii_digit_is_rejected() {
    assert_rejected("+٤٤٧٧٠٠٩٠٠١٢٣");
    assert_rejected("+१५५५०१००");
    assert_rejected("+１５５５０１００");
    assert_rejected("＋15550100");
    assert_rejected("+1５550100");
}

#[test]
fn a_sixteen_digit_number_is_rejected() {
    let over_long = format!("+1{}", "5".repeat(MAX_DIGITS));

    assert_eq!(over_long.len(), MAX_LEN + 1);
    assert_rejected(&over_long);
}

#[test]
fn a_national_format_is_rejected_rather_than_normalised() {
    for raw in [
        "(555) 010-0100",
        "555-010-0100",
        "07700 900123",
        "0044 7700 900123",
        "+44 (0) 7700 900123",
    ] {
        assert_rejected(raw);
    }
}

#[test]
fn the_digit_bound_is_e164s() {
    assert_eq!(MAX_DIGITS, 15, "E.164 allows at most 15 digits");
    assert_eq!(MAX_LEN, MAX_DIGITS + 1, "the `+` and the digits");
}

#[test]
fn no_accepted_number_can_carry_anything_but_a_plus_and_digits() {
    for byte in u8::MIN..=u8::MAX {
        let candidate = format!("+1{}5", char::from(byte));

        let Ok(number) = PhoneNumber::parse(&candidate) else {
            continue;
        };

        let mut chars = number.as_str().chars();
        assert_eq!(
            chars.next(),
            Some('+'),
            "a number containing byte {byte:#04x} was accepted without a leading `+`"
        );
        assert!(
            chars.all(|ch| ch.is_ascii_digit()),
            "a number containing byte {byte:#04x} was accepted with a non-digit in it"
        );
    }
}

#[test]
fn a_rejection_carries_the_field_name_and_never_the_value() {
    let sentinel = "+44 7700 900123 ZZZ";

    match PhoneNumber::parse(sentinel) {
        Err(AppError::Validation { fields }) => {
            assert_eq!(fields, vec![PhoneNumber::FIELD]);
            assert!(
                !fields.iter().any(|field| field.contains("900123")),
                "the rejected value reached the field list: {fields:?}"
            );
        }
        other => panic!("expected a validation rejection, got {other:?}"),
    }

    let err = AppError::Validation {
        fields: vec![PhoneNumber::FIELD],
    };
    assert_eq!(err.to_string(), "validation failed");
}

#[test]
fn the_debug_impl_redacts_the_held_number() {
    let sentinel = "+447700900123";
    let number = parsed(sentinel);

    let rendered = format!("{number:?}");

    assert!(
        !rendered.contains(sentinel) && !rendered.contains("900123"),
        "Debug must redact the number: {rendered}"
    );
    assert!(
        !rendered.chars().any(|ch| ch.is_ascii_digit()),
        "Debug must reveal no digit of the number: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "Debug must redact the number: {rendered}"
    );
    assert_eq!(number.as_str(), sentinel);
}

#[test]
fn a_number_inside_a_derived_debug_is_redacted_too() {
    #[derive(Debug)]
    struct Holder {
        to: PhoneNumber,
    }

    let holder = Holder {
        to: parsed("+447700900123"),
    };

    let rendered = format!("{holder:?}");

    assert!(
        !rendered.contains("900123"),
        "a containing struct's derived Debug leaked the number: {rendered}"
    );
    assert_eq!(holder.to.as_str(), "+447700900123");
}
