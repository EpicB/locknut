# `src/web/controllers/docs.rs`

`info`, the one security scheme, the nine shared error responses, and the list of
operations the derive assembles into a single OpenAPI 3.1 document. The operations
themselves are described where they are implemented — one `#[utoipa::path]` beside
each handler — so a handler and its description cannot drift apart without the two
appearing in the same diff.

[`document()`] builds the value; [`openapi_json`] is the one route that serves it, and
[`page`] is the one route that renders it for a human — both on the public-read surface,
and both only while `docs.enabled` says so.

## `use axum::response::{Html, IntoResponse, Response as HttpResponse};`

axum's `Response` is aliased: this module already imports the generator's
`openapi::Response`, which is a description of a response rather than one.

## `const BEARER_SCHEME: &str = "bearerAuth";`

The name the one security scheme is registered under. Every `security(...)` in every
path attribute writes this same literal, and the census below proves it: an operation
naming a scheme that is not registered is a dangling reference a renderer silently
ignores, which would make an authenticated route look public.

## `fn envelope(description: &str) -> RefOr<Response>`

The reference is taken from [`ErrorBody`]'s own registered name rather than written out,
so renaming the schema cannot leave nine dangling `$ref`s behind.

## `macro_rules! error_responses`

One reusable response per error status, referenced by name from every operation that can
produce it. Hand-written rather than derived: the derive wants a type whose schema is the
body, and the body here is `ErrorBody`, which is `pub(crate)` — a public newtype over it
would be a private type in a public interface, and a private one would be dead weight.

## `struct BearerScheme;`

The one security scheme, added after the derive because a scheme is a component rather
than an operation and has no attribute of its own.

## `struct ApiDoc;`

> `crate::core::dtos::page::Page<crate::core::dtos::resource::ResourceKeyDetail>,`

`ResourceKeyQuery` is deliberately absent. It is an `IntoParams` type, so
`params(ResourceKeyQuery)` on the listing emits its three fields as query
parameters with their own inline schemas; registering it here as well would
add a component nothing `$ref`s — and one whose `search` is nullable where
the parameter of the same name is not, which is two answers to one question.

> `crate::web::controllers::auth::logout,`

Sign-out, listed after refresh and, like it, with no `security`: both authenticate by the
refresh token in the body, because an idle tab's access token has usually expired
(session-revocation technical-spec §13.10). The `auth` tag lists it, and the preamble's
Authentication paragraph says what it does not end.

## `pub fn document() -> utoipa::openapi::OpenApi`

Built on every call rather than cached: it is a few hundred microseconds of `BTreeMap`
inserts, and whoever serves it can decide for themselves whether that is worth a lock.

> `if document`

Cargo sets `CARGO_PKG_LICENSE` to the empty string for a package that declares no
licence, and the derive faithfully turns that into `license: {name: "", identifier: ""}`
— a required field carrying nothing and an `identifier` that is not a valid SPDX
expression. Drop it rather than publish it. A declared licence (this package's is MIT)
has a non-empty name and survives.

## `const PAGE: &str = include_str!("docs.html");`

`include_str!` rather than a template or a file read: there is nothing in it that varies by
request or by deployment — the document it renders is named by a relative path, and the one
script it loads is pinned by version and by hash — so a page built per request would be the
same bytes assembled twice, and a page read from disk at request time would be a file the
container image has to be trusted to still contain.

## `const CONTENT_SECURITY_POLICY: &str = concat!(`

Set by the handler rather than by a layer: there is exactly one response in this tree that
is a document a browser executes, and a global header layer would put a script policy on
JSON responses that have no script, no style and no frame to govern.

Read it as the list of things the page is allowed to do, which is nearly nothing:

- `default-src 'none'` — everything not named below is refused, so a directive added to the
  page by accident fails closed;
- `script-src` — this origin and the one pinned CDN origin, and **no** `'unsafe-inline'` or
  `'unsafe-eval'` (spec criterion 24). The page has no inline script to hash: the renderer
  configures itself from attributes on its own element;
- `style-src` — the same two, plus `'unsafe-inline'`, because the renderer builds its
  stylesheet in the browser and injects it as a `<style>` element, which a policy without
  that source refuses. It is here and it is **only** here;
- `img-src 'self' data:` — the renderer's icons are data URLs. The one image it would
  otherwise fetch from a third origin (a vendor logo in the sidebar) is refused by this
  directive and the renderer falls back to text, which is the policy doing its job;
- `connect-src 'self'` — the page may fetch the description from the origin it was served
  from and from nowhere else, which is what makes the document's absent server list
  load-bearing: a try-it console, if one is ever rendered here, could reach only this
  deployment (spec criterion 30);
- `frame-ancestors 'none'` — nobody frames this page, which covers what an
  `X-Frame-Options` header would say, so that header is deliberately not also sent;
- `base-uri 'none'` and `form-action 'none'` — the page has no form and nothing may
  re-point its relative URLs.

## `pub async fn page(State(state): State<AppState>) -> Result<HttpResponse, AppError>`

> `Ok((`

`Html` carries `text/html; charset=utf-8`; the other two are this response's alone.

## `mod tests;`

### `const MOUNTED_PATHS: usize = 23;`

How many route literals the document describes. `/ws` is deliberately not one of them
(see [`DESCRIPTION`]), so this is every mounted literal minus that one.

Twenty-three: the twenty routes that existed before this module; the two documentation
routes — `/openapi.json` and `/docs` — which are mounted routes like any other and are
described like them (spec criterion 13); and sign-out, `/api/auth/logout`
(session-revocation technical-spec §6).

### `const RENDERER_ORIGIN: &str = "https://cdn.jsdelivr.net";`

The one origin the page is allowed to load anything from. It cannot be interpolated into
either [`CONTENT_SECURITY_POLICY`] (`concat!` takes literals) or the page (which is a
file), so it is written out in both and this constant exists for the test that proves the
two agree.

### `fn operations(item: &PathItem) -> Vec<(&'static str, &Operation)>`

`PathItem` holds one `Option<Operation>` per method rather than a map, so counting
or walking operations needs this.

### `fn every_mounted_literal_but_the_socket_has_a_path_item()`

The number is here to be updated deliberately: a route added to the router without
an attribute beside its handler fails this, which is the whole point of counting.

### `fn the_document_describes_the_route_that_serves_it()`

A document that omitted its own path would be the one route a client could not
discover from the document, and the census in `tests/openapi.rs` makes no exception
for it either. The 404 is part of the contract and is listed with the rest: a client
meeting one has met a deployment that switched the document off, not a broken server.

### `fn the_document_describes_the_page_that_renders_it()`

**Not 413.** A 413 is a surface fact stated once in the preamble — the body limit fires
before the method is matched, so any route can answer it — and this operation declares
no request body, which is the rule that decides whether an operation lists it.

### `fn the_page_and_its_policy_name_the_same_one_origin()`

They are written out separately — a policy is a header and a page is a file, and
neither can interpolate a constant — so this is what stops an edit to one from leaving
the other behind: a page pointing at an origin the policy does not admit renders
nothing, and a policy admitting an origin the page does not use is a permission granted
for no reason.

### `fn the_guarded_operations_and_only_those_require_the_bearer()`

Asserted against the registered scheme name rather than a literal, so a typo in a
path attribute fails here instead of becoming a dangling reference a renderer
silently ignores — which would make an authenticated route look public.

### `` const MAINTAINER_PROSE: &[&str] = &["\u{a7}", "[HARD]", "crate::", "[`", "](", "\\["]; ``

A standards citation, a decision number, a hard-rule marker, an intra-doc link, or a
rustdoc bracket link that has nothing to resolve against on the wire. Each is fine in a
`//` comment and wrong in a `///` one on a type the document is built from.

### `fn descriptions(value: &serde_json::Value, at: String, found: &mut Vec<(String, String)>)`

`info.description` is excluded on purpose: the preamble points a reader at
"README \u{a7}Realtime WebSocket" for the socket contract, which is a section reference a
client developer can act on rather than a standards citation.

### `fn no_description_is_written_for_the_maintainer()`

The generator lifts a `///` comment on a `ToSchema` or `IntoParams` type straight into
the document, so the comment style on those types is a wire decision: consumer-facing
prose in `///`, maintainer reasoning in `//`. This is the instrument for that rule —
it fails on the citations, decision numbers and intra-doc links that mark prose written
for the wrong reader.

### `fn the_document_leaks_nothing_internal()`

The generator lifts a handler's doc comment into the operation whenever the attribute
does not supply the text itself, and those comments cite files, decisions and agents.
Writing both `summary` and `description` in every attribute is what keeps them out;
this is the check that proves none slipped through.
