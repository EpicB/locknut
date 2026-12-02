use proptest::prelude::*;

use super::*;

/// Enough draws to make a systematically short or non-digit code a certainty rather than
/// a coin flip: a fault that fired on 10% of draws (the `to_string()` bug this module
/// guards against) would have to miss 20,000 times running to hide here.
const LARGE_SAMPLE: usize = 20_000;

/// The number of decades — leading-digit buckets — the keyspace divides into, one per
/// value of `code / 100_000`.
const DECADES: usize = 10;

/// How far a decade's share of [`LARGE_SAMPLE`] draws may sit from the uniform expectation
/// before the test calls it a bias.
const DECADE_TOLERANCE: f64 = 0.25;

#[test]
fn every_draw_is_exactly_six_ascii_digits() {
    for _ in 0..LARGE_SAMPLE {
        let issued = generate().expect("a code generates");

        assert_eq!(
            issued.plaintext.len(),
            RESET_CODE_LEN,
            "every draw is exactly RESET_CODE_LEN chars: {}",
            issued.plaintext
        );
        assert!(
            issued.plaintext.bytes().all(|byte| byte.is_ascii_digit()),
            "every draw is ASCII digits only: {}",
            issued.plaintext
        );
    }
}

#[test]
fn every_draw_is_inside_the_sampled_range_and_the_bottom_decade_is_reachable() {
    let mut zero_padded_draws = 0usize;

    for _ in 0..LARGE_SAMPLE {
        let issued = generate().expect("a code generates");
        let value: u32 = issued
            .plaintext
            .parse()
            .expect("a six-digit code parses as a number");

        assert!(
            value <= RESET_CODE_MAX,
            "a draw must fall inside 0..=RESET_CODE_MAX: {value}"
        );

        if issued.plaintext.starts_with('0') {
            zero_padded_draws += 1;
        }
    }

    assert!(
        zero_padded_draws > 0,
        "the sampled range must include the bottom decade: no zero-padded code in \
         {LARGE_SAMPLE} draws"
    );
}

#[test]
fn a_low_value_keeps_its_leading_zeros() {
    assert_eq!(format_code(7), "000007", "a single digit is left-padded");
    assert_eq!(format_code(0), "000000", "zero is all zeros, not \"0\"");
    assert_eq!(format_code(42), "000042", "two digits are left-padded");
    assert_eq!(
        format_code(99_999),
        "099999",
        "one digit short is padded by exactly one zero"
    );
    assert_eq!(
        format_code(RESET_CODE_MAX),
        "999999",
        "the top of the range is unpadded and still RESET_CODE_LEN wide"
    );
}

#[test]
fn the_same_code_hashes_stably() {
    let first = hash("000007");
    let second = hash("000007");

    assert_eq!(first, second, "the same code must hash to the same value");
}

#[test]
fn different_codes_hash_differently() {
    assert_ne!(
        hash("000007"),
        hash("000008"),
        "codes one apart must not share a stored hash"
    );
    assert_ne!(
        hash("000007"),
        hash("7"),
        "the padded code and its unpadded form are different credentials"
    );
}

#[test]
fn the_stored_hash_is_reproducible_from_the_plaintext() {
    let issued = generate().expect("a code generates");

    assert_eq!(
        issued.hash,
        hash(&issued.plaintext),
        "the stored hash must be reproducible from the code the person was mailed"
    );
}

#[test]
fn the_plaintext_never_equals_its_stored_hash() {
    let issued = generate().expect("a code generates");

    assert_ne!(
        issued.plaintext, issued.hash,
        "the plaintext must never equal the value stored for it"
    );
    assert_eq!(
        issued.hash.len(),
        64,
        "SHA-256 hex is exactly 64 chars, matching code_hash VARCHAR(64): {}",
        issued.hash
    );
}

#[test]
fn the_debug_impl_redacts_both_the_code_and_its_hash() {
    let issued = IssuedResetCode {
        plaintext: "000007".to_owned(),
        hash: hash("000007"),
    };

    let rendered = format!("{issued:?}");

    assert!(
        !rendered.contains("000007"),
        "Debug must not print the code: {rendered}"
    );
    assert!(
        !rendered.contains(&hash("000007")),
        "Debug must not print the stored hash: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "Debug must redact its fields: {rendered}"
    );
}

#[test]
fn no_decade_of_the_keyspace_is_missing_and_none_is_favoured() {
    let mut decade_counts = [0usize; DECADES];

    for _ in 0..LARGE_SAMPLE {
        let issued = generate().expect("a code generates");
        let value: u32 = issued
            .plaintext
            .parse()
            .expect("a six-digit code parses as a number");
        let decade = (value / 100_000) as usize;

        assert!(
            decade < DECADES,
            "a draw must fall inside 0..=RESET_CODE_MAX: {value}"
        );
        decade_counts[decade] += 1;
    }

    let expected = LARGE_SAMPLE as f64 / DECADES as f64;
    let (low, high) = (
        expected * (1.0 - DECADE_TOLERANCE),
        expected * (1.0 + DECADE_TOLERANCE),
    );

    for (decade, &count) in decade_counts.iter().enumerate() {
        assert!(
            count > 0,
            "decade {decade} ({decade}00000–{decade}99999) is unreachable: no draw in \
             {LARGE_SAMPLE} landed in it — counts {decade_counts:?}"
        );
        assert!(
            (low..=high).contains(&(count as f64)),
            "decade {decade} took {count} of {LARGE_SAMPLE} draws, outside the \
             {low:.0}–{high:.0} band a uniform sampler holds to — counts {decade_counts:?}"
        );
    }
}

#[test]
fn every_digit_reaches_every_position() {
    let mut seen = [[false; 10]; RESET_CODE_LEN];

    for _ in 0..LARGE_SAMPLE {
        let issued = generate().expect("a code generates");

        for (position, digit) in issued.plaintext.chars().enumerate() {
            let value = digit
                .to_digit(10)
                .expect("every char of a code is a decimal digit") as usize;
            seen[position][value] = true;
        }
    }

    for (position, digits) in seen.iter().enumerate() {
        for (digit, &was_seen) in digits.iter().enumerate() {
            assert!(
                was_seen,
                "digit {digit} never appeared at position {position} in {LARGE_SAMPLE} \
                 draws: that position does not range over all ten digits"
            );
        }
    }
}

proptest! {
    /// Every value the sampler can return renders to a code the boundary rule accepts and
    /// that parses back to the value drawn — the round-trip law `format_code` exists to
    /// hold, over the whole range rather than the five points asserted by hand above.
    #[test]
    fn a_sampled_value_renders_to_six_digits_and_parses_back_to_itself(
        value in 0u32..=RESET_CODE_MAX,
    ) {
        let rendered = format_code(value);

        prop_assert_eq!(
            rendered.len(),
            RESET_CODE_LEN,
            "every value renders to exactly RESET_CODE_LEN chars: {}",
            rendered
        );
        prop_assert!(
            rendered.bytes().all(|byte| byte.is_ascii_digit()),
            "every value renders as ASCII digits only: {}",
            rendered
        );
        prop_assert_eq!(
            rendered.parse::<u32>().ok(),
            Some(value),
            "a rendered code must parse back to the value drawn: {}",
            rendered
        );
    }
}
