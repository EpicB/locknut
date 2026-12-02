# `src/services/general/user.rs`

The simplest of the two services: no hashing, no tokens, no settings — it composes
nothing but the generic repository, so [`new`](UserService::new) is sync and infallible
(unlike [`AuthService::new`](crate::services::general::auth::AuthService::new), which stands up a
timing-parity dummy hash). It reaches persistence exclusively through
[`RepositoryFactory`] / `Repository<E>` and never holds a `DatabaseConnection` (CLAUDE
rule 7), and it hand-writes no `is_deleted` filter — the D16 default read drops a
soft-deleted account for free (CLAUDE rule 5).

Two flows:

- **get_by_id** reads through a repository built from the acting session and maps a
  missing (or soft-deleted, via D16) row to [`AppError::NotFound`].
- **update_profile** checks ownership **first**, in the service, before it touches
  persistence: the acting session must own the row it writes ([`AppError::Forbidden`]
  otherwise), which is where `UserService.EditUser` places the check in the reference
  (technical-spec §10, security §4). It is trivially true for `/me`, but written here so
  the first `/{id}` route inherits it — a valid token proves identity, never entitlement
  to a row. Then it confirms the account exists ([`AppError::NotFound`] if absent) and
  persists a minimal `ActiveModel` through [`Repository::update`], which stamps
  `updated_on` / `updated_by` from the session (CLAUDE rule 6); only `full_name` is Set,
  so no other column is touched.

[`RepositoryFactory`]: crate::infrastructure::persistence::RepositoryFactory
[`Repository::update`]: crate::infrastructure::persistence::Repository::update

## `impl UserService`

### `pub fn new(db: RepositoryFactory) -> Self`

Sync and infallible — unlike the auth service, this one composes no hashing or token
helper and reads no settings, so there is nothing to fail at construction.

## `impl IUserService for UserService`

### `async fn get_by_id(`

> `self.db`

The D16 default filter drops a soft-deleted account for free, so a `None` here is a
missing *or* deleted row — both are the same opaque 404, with no hand-written
`is_deleted` condition (CLAUDE rule 5).

### `async fn update_profile(`

> `if session.actor_id() != user_id.to_string() {`

Ownership check, in the service, before any persistence (technical-spec §10,
security §4 [HARD]): the acting session must own the row it is about to write.
`actor_id()` is the decimal user id the token's `sub` carried and `for_actor`
stamped, so a plain string compare is the check. Trivially true for `/me`, but
written here so the first `/{id}` route inherits it rather than re-deriving it.

> `let repo = self.db.repository::<user::Entity>(session);`

The repository owns its cloned pool handle, so it can back both the existence read
and the update without re-borrowing the factory.

> `repo.get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(user_id)))`

Confirm the account exists first, so a missing (or soft-deleted, via D16) row is a
clean 404 rather than the update's coarse "no row matched the primary key" 500.

> `let model = user::ActiveModel {`

Only `full_name` changes; every other field stays `NotSet`, so the `UPDATE` names
just it plus the audit columns `update` stamps from `session` (CLAUDE rule 6). No
hand-set audit column, no email, no role — those are immutable here (technical-spec
§11).

## `mod tests;`

### `async fn updating_another_users_profile_is_forbidden_before_any_query()`

> `let service = service_over_mock();`

The acting session owns account 1; the update targets account 2. The ownership
check fails and returns `Forbidden` without touching the database.

### `async fn an_anonymous_session_cannot_update_a_profile()`

> `let service = service_over_mock();`

An anonymous session stamps the empty author and owns no account, so it fails the
ownership check for any `user_id` — the fail-safe direction (src/core/settings/session.rs). A
route that reached the service without a `CurrentUser` cannot write a profile.
