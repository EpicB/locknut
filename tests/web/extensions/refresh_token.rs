use super::*;

#[test]
fn the_same_plaintext_hashes_stably() {
    let a = hash("a-fixed-refresh-token");
    let b = hash("a-fixed-refresh-token");

    assert_eq!(a, b, "the same plaintext must hash to the same value");
}

#[test]
fn two_draws_differ_in_both_plaintext_and_hash() {
    let first = generate().expect("the first token generates");
    let second = generate().expect("the second token generates");

    assert_ne!(
        first.plaintext, second.plaintext,
        "two CSPRNG draws must not collide on the plaintext"
    );
    assert_ne!(
        first.hash, second.hash,
        "distinct plaintexts must not collide on the hash"
    );
}

#[test]
fn the_plaintext_never_equals_its_stored_hash() {
    let issued = generate().expect("a token generates");

    assert_ne!(
        issued.plaintext, issued.hash,
        "the plaintext must never equal the value stored for it"
    );
}

#[test]
fn the_struct_hash_matches_hashing_the_plaintext() {
    let issued = generate().expect("a token generates");

    assert_eq!(
        issued.hash,
        hash(&issued.plaintext),
        "the stored hash must be reproducible from the plaintext the client holds"
    );
}

#[test]
fn the_hash_is_exactly_sixty_four_lowercase_hex_chars() {
    let issued = generate().expect("a token generates");

    assert_eq!(
        issued.hash.len(),
        64,
        "SHA-256 hex is exactly 64 chars, matching VARCHAR(64): {}",
        issued.hash
    );
    assert!(
        issued
            .hash
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
        "the hash must be lowercase hex only: {}",
        issued.hash
    );
}

#[test]
fn the_plaintext_carries_the_full_entropy_as_lowercase_hex() {
    let issued = generate().expect("a token generates");

    assert_eq!(
        issued.plaintext.len(),
        TOKEN_ENTROPY_BYTES * 2,
        "32 bytes of entropy is 64 hex chars: {}",
        issued.plaintext
    );
    assert!(
        issued
            .plaintext
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
        "the plaintext is URL-safe lowercase hex: {}",
        issued.plaintext
    );
}

#[test]
fn a_known_vector_hashes_to_its_published_sha256() {
    assert_eq!(
        hash("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "hash must be SHA-256, matching the published vector for \"abc\""
    );
}

#[test]
fn the_debug_impl_redacts_both_the_plaintext_and_the_hash() {
    let issued = IssuedRefreshToken {
        plaintext: "a-live-refresh-token-plaintext".to_owned(),
        hash: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_owned(),
    };

    let rendered = format!("{issued:?}");

    assert!(
        !rendered.contains("a-live-refresh-token-plaintext"),
        "Debug must not print the plaintext: {rendered}"
    );
    assert!(
        !rendered.contains("ba7816bf"),
        "Debug must not print the stored hash: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "Debug must redact its fields: {rendered}"
    );
}
