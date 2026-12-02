# `src/core/services/general/user.rs`

## `pub trait IUserService: Send + Sync`

Both methods take the acting [`SessionContext`] explicitly: the read builds the
repository from it (D16), and the update needs it to stamp `updated_by`. The handler
derives it from the request's `CurrentUser` (`CurrentUser::session()`) and passes the
caller's own id for `/me` — there is no ambient session to read (`src/core/settings/session.rs`).

Authorization is the impl's job, not the URL's (§10, security §4 \[HARD\]): the impl
confirms the caller owns the row before it writes, where `UserService.EditUser` places
the check in the reference — trivially true for `/me`, but written where the first
`/{id}` route will need it. A valid token proves identity, never entitlement to a row.

### `async fn get_by_id(`

`session` builds the repository, so the D16 default filter drops a soft-deleted
account for free — no hand-written `is_deleted` (CLAUDE rule 5). The handler passes
the caller's own id for `/me`.

### `async fn update_profile(`

Only `full_name` changes — email and role are immutable here (spec.md; the DTO
rejects unknown and immutable fields before this runs, code-style §12). The ownership
check (§10) lives in the impl; `Repository::update` stamps `updated_on` / `updated_by`
from `session` (CLAUDE rule 6). `full_name` is boundary-validated before the call.

## `mod tests;`

### `async fn the_user_service_is_mockable_and_returns_a_profile()`

> `let profile = user::Model {`

The same end-to-end proof for `MockIUserService`: a mocked `get_by_id` hands back
a `user::Model`, confirming the trait's `Model` return type mocks cleanly.

> `password_hash: "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$c29tZWhhc2g".to_owned(),`

Any string; the trait does not verify it. Shaped like a real Argon2id PHC
hash so the fixture reads honestly (technical-spec §7).
