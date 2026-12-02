# `src/web/controllers/users.rs`

| Method | Path | Auth | Success |
|---|---|---|---|
| GET | `/api/users/me` | bearer | 200 |
| PUT | `/api/users/me` | bearer | 200 |

Both sit on the **protected** router behind
[`require_authenticated`](crate::web::middlewares::current_user::require_authenticated) (mounted via
[`guarded`](crate::web::startup::guarded)), so a request reaches a handler here only with a
verified [`CurrentUser`] in its extensions (technical-spec §10). Each handler is thin: it
derives the acting [`SessionContext`](crate::core::settings::session::SessionContext) from the caller's
own identity ([`CurrentUser::session`]), calls the one [`IUserService`] method with the
caller's own id, and maps the returned `user::Model` onto the [`UserProfileResponse`] wire
type — which names only the five safe fields and so cannot leak the `password_hash` a
`Model` holds (security §2). The ownership check — that a valid token is not entitlement
to a row — lives in the service, not here (technical-spec §10, security §4).

Taking `State<Arc<dyn IUserService>>` (resolved from `AppState` by its `FromRef` impl,
`src/web/startup.rs`) rather than `State<AppState>` is what lets the unit tests below inject a
`MockIUserService` and drive every path with no database (D15).

## `mod tests;`

### `async fn update_me_maps_a_forbidden_from_the_service()`

> `let mut mock = MockIUserService::new();`

The service is where ownership is enforced (technical-spec §10). A `Forbidden` it
returns must reach the wire as a 403, unaltered by the handler.

### `async fn a_blank_name_is_rejected_at_the_boundary_before_the_service()`

> `let mock = MockIUserService::new();`

The `validator` rule (`length(min = 1)`) fires in `validated` before the service is
called at all — the mock sets no expectation, so a call would fail the test. This
is the 422 boundary path proven without a database (mirrors `controllers/auth.rs`).
