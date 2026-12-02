# `src/core/mod.rs`

D97's `Core` home for entities, the enums stored in their columns, the validated value
types a column's invariant travels in, and the service contracts. The validated value
types are [`language_code`] — the [`LanguageCode`] a locale tag reaches the localization
service and its cache key inside (db-driven-i18n technical-spec §11) — and
[`lookup_type`], the [`LookupType`] a reference-data category reaches its own cache key
inside for the same reason (reference-data-crud technical-spec §4). [`translation`] is the
third and the odd one: a *pair* of a [`LanguageCode`] and its text, validated, because the two
resource-key writes take a list and a list cannot be passed as scalars (that spec's §10 and
Amendment 2 §E). [`upload_filename`] is the fourth and the one that guards a value nothing
interpolates: the [`UploadFilename`] a sender's display label reaches
`uploads.original_filename` inside, which is never a path component, never a key, and — unlike
its three siblings — never logged either, so it has no `Display` and a redacting `Debug`
(file-upload technical-spec §9, §15). [`upload_kind`] is its counterpart and not a fifth
validated newtype: the [`UploadKind`] an uploaded file's *leading bytes* decide, a closed
allowlist whose two accessors return compile-time constants, so the content type and
extension stored for a file can carry no client byte (that spec's §7.1). [`phone_number`] is
the sixth and the one guarding a value nothing in this system stores: the [`PhoneNumber`] an
E.164 recipient reaches the SMS seam inside, which is refused rather than normalised because
guessing a country code means texting the wrong person, and which — like [`UploadFilename`]
and for the same PII reason — has no `Display` and a redacting `Debug`
(outbound-notifications technical-spec §9). All six sit
alongside
[`services`], the `#[async_trait]` `IAuthService` / `IUserService` traits (D15,
technical-spec §6), and the [`enums`] and [`entities`] earlier boxes populated. Like the
sibling modules, this `mod.rs` is the module's public surface and holds no logic
(code-style §8).

Since D97 three more things live here, as they do in the reference solution's `Core`: the
wire [`dtos`], the [`extensions`] (password hashing and reset codes) and the [`settings`]
(configuration, the error type and the session context). Since D100 two more do, the same
way: [`notifications`] (the mail and SMS seams) and [`utilities`] (the realtime push seam),
while [`services`] keeps the service contracts, one file each under `general`.
