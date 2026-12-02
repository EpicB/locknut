# `src/core/dtos/user.rs`

Neither type carries a secret, so both derive `Debug`. What they carry instead is the
reason the response is a **distinct type from the entity**: [`UserProfileResponse`] names
exactly the five safe fields and so cannot leak the `password_hash` a `Model` holds
(security.md §2, code-style §12). [`UpdateProfileRequest`] is the sensitive-update DTO — it
carries `#[serde(deny_unknown_fields)]` (security.md §5) so a client cannot smuggle a
`role` or `email` a future version might start honouring. Both are camelCase (code-style
§12 \[HARD\]).

## `pub struct UpdateProfileRequest`

`deny_unknown_fields` is load-bearing, not tidiness (security.md §5): the update must
**refuse** a smuggled `role` or `email`, and that refusal is a serde *deserialization*
failure (an unknown field), not a `validator` failure — the field never reaches a
validatable struct. Only `full_name` changes; email and role are immutable here (spec.md).
The `length` bound mirrors the `full_name VARCHAR(200)` column (§1), rejecting a blank or
over-long name at the boundary (security.md §5 \[HARD\]).

### `pub full_name: String,`

The cap mirrors the `full_name VARCHAR(200)` column (§1). No other field is accepted —
an unknown field is rejected at deserialization (`deny_unknown_fields`), which is how
`role` and `email` are refused.

## `pub struct UserProfileResponse`

A **distinct type** from `user::Model` precisely so it can omit the hash — picking only
these five fields is the non-leakage guarantee (technical-spec §11, security.md §2,
spec.md). Built `From<user::Model>` in this module (code-style §12); the entity knows
nothing of the wire.

### `pub role: String,`

Mapped from the `UserRole` enum in the `From` impl. A string on the wire — never the
persisted `SMALLINT` discriminant — so a future renumber of the enum cannot shift the
wire value (technical-spec §3, the box's `role` mapping note).

### `pub created_on: DateTime<Utc>,`

`serde` support for `DateTime<Utc>` rides on the `sea-orm` `with-json` feature already
enabled.

## `impl From<user::Model> for UserProfileResponse`

The `password_hash` is **not** among them — that omission is the whole point of the
distinct type (security.md §2). `user_type` maps to a lowercase role string with an
exhaustive `match`, keeping the wire contract off the persisted discriminant and out of
`enums/mod.rs` (the box's `role` mapping note): adding a `UserRole` variant makes this `match`
a compile error until its wire spelling is chosen, which is the safe failure.

## `mod tests;`

### `fn the_response_never_serializes_the_password_hash()`

> `let stored_hash = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$c29tZWhhc2g".to_owned();`

The non-leakage guarantee, pinned (security.md §2, spec.md): the stored hash is set on
the source model but is not a field of the response, so it can never appear in the
serialized body.

### `fn an_extra_role_field_is_rejected_at_deserialization()`

> `let body = r#"{"fullName":"A Person","role":"admin"}"#;`

Proves `deny_unknown_fields` at the serde layer (not `.validate()`): a smuggled `role`
is an unknown field, so deserialization itself fails.

### `fn an_extra_email_field_is_rejected_at_deserialization()`

> `let body = r#"{"fullName":"A Person","email":"evil@example.com"}"#;`

The same for a smuggled `email` — the account's sign-in identifier is immutable here.

### `fn a_lone_full_name_deserializes_from_its_camel_case_key()`

> `let body = r#"{"fullName":"New Name"}"#;`

The positive case: the only accepted field, under its camelCase wire key.
