use super::code_hash_matches;

/// The property the whole comparison exists for is *timing*, which a unit test cannot
/// observe. What it can pin is that the constant-time path is still a correct equality —
/// a comparator that always returned `true` would be constant-time and catastrophic —
/// and in particular that a difference in the **last** byte is detected, which is the
/// case a buggy fixed-length loop with an off-by-one bound would pass.
#[test]
fn matches_only_an_identical_hash() {
    let stored = "a".repeat(64);

    assert!(
        code_hash_matches(&stored, &stored),
        "identical hashes match"
    );

    let mut differs_last = stored.clone();
    differs_last.replace_range(63.., "b");
    assert!(
        !code_hash_matches(&stored, &differs_last),
        "a difference in the final byte is a mismatch"
    );

    let mut differs_first = stored.clone();
    differs_first.replace_range(..1, "b");
    assert!(
        !code_hash_matches(&stored, &differs_first),
        "a difference in the first byte is a mismatch"
    );
}

/// A length mismatch is a mismatch, and never a panic or an index out of bounds — the
/// stored value is always 64 hex characters, but a presented one arrives from a caller.
/// A prefix must not match either: `ct_eq` is only asked once the lengths agree.
#[test]
fn rejects_a_hash_of_the_wrong_length() {
    let stored = "a".repeat(64);

    assert!(!code_hash_matches(&stored, ""), "empty is not a match");
    assert!(
        !code_hash_matches(&stored, &"a".repeat(63)),
        "a shorter prefix is not a match"
    );
    assert!(
        !code_hash_matches(&stored, &"a".repeat(65)),
        "a longer superstring is not a match"
    );
}
