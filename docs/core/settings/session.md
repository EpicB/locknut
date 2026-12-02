# `src/core/settings/session.rs`

[`SessionContext`] is this codebase's `Core/Settings/SessionProvider.cs`, reduced to
the one question the persistence layer actually asks it: what string goes into
`created_by` and `updated_by`. The reference's provider is a mutable, request-scoped
service that middleware fills in; ours is an immutable value constructed once and
passed down, so nothing below the constructor can change identity mid-request.

**This module is the seam, and for now it is a stub with no producer.** Throughout
Phase 1b every repository is constructed with [`SessionContext::anonymous`] — there
is no HTTP identity yet, no token, no extractor. Phase 2's `CurrentUser` extractor
is what starts producing [`SessionContext::for_actor`], and when it does, nothing in
`persistence/` has to change. That is the entire reason this file exists ahead of the
authentication work rather than alongside it.

The dependency points one way: `persistence/` reads a `SessionContext`; `session.rs` knows
nothing about `persistence/`, entities, or SeaORM, and must not grow to.

## `pub struct SessionContext`

Construct with [`anonymous`](Self::anonymous) or [`for_actor`](Self::for_actor) and
pass it to `RepositoryFactory::repository`. Cloning is cheap enough to do per
operation; the type holds at most one `String`.

[`Default`] is [`anonymous`](Self::anonymous) — an unconstructed session is an
unauthenticated one, which is the direction that fails safe.

## `impl SessionContext`

### `pub fn anonymous() -> Self`

Used by every repository constructed in Phase 1b, by background jobs and CLI
subcommands that act on nobody's behalf, and by any request that reached a
handler without proving an identity.

### `pub fn for_actor(id: impl Into<String>) -> Self`

`id` is the caller's stable identifier as it should appear in the audit columns
— Phase 2 supplies the authenticated user id from a verified token subject, not
anything a client sent directly. Passing an empty `id` produces a context that
reports itself authenticated while stamping the same empty string as an
anonymous one; the type does not police this, because the only producer is the
extractor and an empty subject is a bug there, not here.

### `pub fn is_authenticated(&self) -> bool`

This answers "did someone construct this with an id", not "is this request
authorized to do the thing it is about to do". Entitlement is a per-resource
check elsewhere; a session that reports `true` proves only that identity was
established upstream.

### `pub fn actor_id(&self) -> &str`

Returns `""` when unauthenticated. The empty string is the *author*, not a
missing value and not an error: `created_by` is a non-null `VARCHAR` (the column
shapes are fixed by the Phase 2 schema), so an unattributed write needs some
string, and the reference implementation writes `String.Empty` in exactly this
case (`BaseRepository.cs`). An anonymous write therefore succeeds and records an
empty author — it never panics and never invents a placeholder like `"system"`
that could collide with a real id.

This is a deliberate, narrow exception to code-style §10 ("never use `""` to
mean absent"), recorded in technical-spec §8 along with the honest
counter-argument: a nullable `created_by` would distinguish "created by nobody"
from "created by someone whose id was empty", and is arguably the better
modelling. Changing it is a schema decision, so the convention is inherited
rather than re-litigated here. Do not widen this to `Option<&str>` without
changing the column — the audit-stamping tests assert on the empty string.

## `mod tests;`

### `fn an_anonymous_context_stamps_an_empty_author()`

> `let context = SessionContext::anonymous();`

The empty string is the author, not a missing value: `created_by` is a
non-null column, so an unattributed write records `""` and succeeds. It is
never a panic and never a placeholder like "system" that could collide with
a real id (technical-spec §8).

### `fn the_default_context_is_anonymous()`

> `let context = SessionContext::default();`

The fail-safe direction: an unconstructed session must be an unauthenticated
one. A derive change that reversed this would otherwise be silent, and every
repository built from a defaulted context would claim an identity it never
established.

### `fn an_empty_actor_id_still_reports_itself_authenticated()`

> `let context = SessionContext::for_actor("");`

Documented behaviour, asserted so a change to it is deliberate: the type does
not police an empty id, because the only producer is Phase 2's extractor and
an empty subject is a bug there rather than here.
