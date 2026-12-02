# `src/core/translation.rs`

The element type the two resource-key writes on
[`IReferenceDataService`](crate::core::services::general::reference_data::IReferenceDataService) take a slice of. It
exists at all because a *list* cannot be passed as scalars the way every other input on that
trait is (§10) — it is the one exception the methods table names, and it is a pair rather than
a request struct because that is all a pair is.

## Why it lives here and not in `src/core/dtos/`

[`TranslationInput`](crate::core::dtos::resource::TranslationInput) is the wire shape: it
deserializes `lang` as a `String`, because that is what arrives. This is the *validated* shape,
and Amendment 2 §E settles the boundary between them — the DTO never appears in a signature in
`src/core/services/`, and the language half is a [`LanguageCode`] and never a `String`. The
handler converts one into the other before the service call, exactly as
`/api/resources/{lang}` already parses its path segment before calling the service.

## Why the language half is a newtype

§7 makes both writes forget `i18n:v1:res:{code}` for every code involved, so **every value in
this struct reaches a Redis key builder on a write path**. Holding a [`LanguageCode`] *is* the
proof [`LanguageCode::parse`] ran; a `&str` accepted "because the handler already checked" is a
promise about a caller that does not exist yet, and a segment still carrying a `:` would
address a key space this application does not own. Same argument as
[`LookupType`](crate::core::lookup_type::LookupType) on the category read and [`LanguageCode`]
on the four language writes — this type only carries it into a collection.

No `Deserialize`, for the sentence [`language_code`](crate::core::language_code) already
writes: a serde-minted code would be a second way past the validator, and there is nothing for
one to parse — the wire shape has its own type. No `Serialize` either; the response is
[`ResourceKeyDetail`](crate::core::dtos::resource::ResourceKeyDetail), whose `values` is a map.

## `pub struct Translation`

Owned rather than borrowed. The handler builds these from a request body it is about to drop,
and a borrowing variant would tie every signature that takes a slice of them to that body's
lifetime — for two allocations per entry, on a path capped at a hundred entries (§12) and
reached at administrator frequency.

`Clone`, `Debug`, `PartialEq`, `Eq` as the sibling domain value types derive them. The equality
pair earns its place in the `mockall` argument predicates §19's handler tier uses, which are
the only place two of these are compared.

### `pub value: String,`

Not trimmed, not folded, and not rejected for being blank after trimming;
[`TranslationInput::value`](crate::core::dtos::resource::TranslationInput::value) carries that
argument and this type adds no rule of its own. A second bound here would be the same check
written twice with two chances to drift.
