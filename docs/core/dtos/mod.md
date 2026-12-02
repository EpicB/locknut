# `src/core/dtos/mod.rs`

D97's `Core/DTOs` home: the boundary where snake_case Rust meets the camelCase wire.
Every type here carries `#[serde(rename_all = "camelCase")]` (code-style §12 \[HARD\]),
request and response types are **distinct** (an entity `Model` is never a request body —
that is how a client would otherwise assign itself a role, code-style §12), and the
conversions from domain and entity types (`From<user::Model>`, `From<IssuedTokens>`) live
here so the entity and the service stay ignorant of the wire (code-style §12). Validation
rules ride on the request types via `validator`; the route box runs them at the boundary,
before any service (security.md §5 \[HARD\]).

Split to mirror the route split: [`auth`] holds the credential DTOs the
register/sign-in/refresh handlers exchange, [`user`] the profile DTOs the `/users/me`
handlers exchange, [`localization`] the language summary `GET /api/languages` returns and the
two bodies the administrator language writes accept — and the written-down reason
`GET /api/resources/{lang}` has no DTO at all, since an absence is only readable if something
says it was chosen (db-driven-i18n technical-spec §9), and
[`lookup`] the reference-data entry `GET /api/lookups/{type}` returns, which carries an id
where the language summary deliberately does not (reference-data-crud technical-spec §12).
Like the sibling modules, this `mod.rs` is the module's public surface and holds no logic
(code-style §8).

Two of them answer to no single endpoint. [`page`] holds the `{ data, totalCount }` wrapper
every paged response takes, which lives apart because the shape is a precedent the next paged
endpoint inherits rather than a property of the first one (reference-data-crud technical-spec
Amendment 1 part A); [`resource`] holds the whole administrator resource-key surface — the
detail the listing pages over, that listing's query string, and the two write bodies with the
translation entry they carry — which lives apart from [`localization`] because it is the
editing surface: a different reader, a different guard, and the one localization response
deliberately not cached. [`resource`] is also where the first **query-string** DTO landed, and
it is validated by `controllers::validated_query` for the reason every body is validated by
`controllers::validated` — `Query<T>`'s own rejection is a `text/plain` 400 and this API answers 422
in one JSON envelope (reference-data-crud technical-spec §12, §14).

[`upload`] is the first module here with a **response type and no request type**: its endpoint
takes `multipart/form-data`, so there is no JSON body to deserialize and no struct for
`validator` to hang rules on — the filename is validated by a domain newtype and the bytes by
the service's sniff, neither of which has a wire shape (file-upload technical-spec §13). It is
also the first whose response holds a **domain newtype** rather than a `String`, so that the
never-log guarantee on a sender's filename survives a `#[derive(Debug)]` on the DTO.
