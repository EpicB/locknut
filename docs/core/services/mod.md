# `src/core/services/mod.rs`

D97's `Core/Services/I*.cs` home: the `#[async_trait]` traits the handlers call, one file
each under [`general`], named as their impls in `src/services/general/` are (D100). The
three outbound seams went to the reference's other two homes — mail and SMS to
`src/core/notifications/`, the realtime push to `src/core/utilities/` — and what follows
holds for them too. Only the *contracts* live here — no
impl, no `Repository`, and (CLAUDE rule 7, code-style §7 \[HARD\]) no `DatabaseConnection`
or `DatabaseTransaction` anywhere in a signature. A service reaches persistence through
`Repository<E>`; the trait surface says nothing about how, which is what keeps the rule
mechanical rather than a matter of discipline.

Why traits at all, rather than the inherent-method structs D1 first reached for: the
trait boundary is what makes a handler substitutable under `mockall` (D15, testing.md).
`AppState` holds `Arc<dyn IAuthService>` / `Arc<dyn IUserService>` (§11), so a handler
test injects a `MockIAuthService` and exercises the failure paths — wrong password,
taken email, replayed refresh — with no database. `#[cfg_attr(test,
mockall::automock)]` generates those mocks; the attribute sits **above**
`#[async_trait]` because mockall has to read the un-desugared `async fn` signatures
before async-trait rewrites them.

Why `#[async_trait]` and not a bare `async fn` in the trait: a native `async fn` trait
is not dyn-compatible, so `Arc<dyn IAuthService>` could not be formed at all (§11).
async-trait rewrites each method to return a boxed future, which is — at the cost of one
allocation per call, nothing beside the round trip it precedes (D15). The `_ASSERT_DYN`
const in each trait's file pins that dyn-compatibility at compile time there rather than
leaving it to be discovered when `AppState` is wired.

Why `Result<_, AppError>` throughout and never `anyhow::Result`: a handler maps each
failure to an `ErrorCode` and a status, which needs the typed variant, not an erased
error (D6, code-style §3). `anyhow` is for `main` and tests, never a service signature.

Why the acting [`SessionContext`] is a threaded parameter on the [`IUserService`]
methods rather than ambient state: it is this codebase's `SessionProvider`, but
immutable and passed down instead of a mutable request-scoped service
(`src/core/settings/session.rs`). The repository needs it to stamp `created_by` / `updated_by`, and
threading it explicitly keeps identity out of ambient state a handler could forget to
set. [`IAuthService`] is the exception: `register`, `login`, and `refresh` arrive
unauthenticated (§9, §11), so each constructs the session it stamps with *itself* after
it knows the user, and takes no `SessionContext` argument. [`ILocalizationService`] takes
none either, for a neighbouring but not identical reason — its routes are public *and* it
writes nothing, so its internal session stamps nothing; its own doc draws that line.
[`IReferenceDataService`] is the third shape: its administrator writes take an
[`AdminActor`], which *carries* a session, so the authorization proof and the audit stamp are
one value and cannot disagree about who is acting (reference-data-crud technical-spec §9).

Every one of the nine is held as an `Arc<dyn _>` — eight in `AppState`, and [`IEmailSender`]
one layer down, as a constructor dependency of the auth service — so each has to stay
dyn-compatible, which `#[async_trait]` provides by boxing every method's future. The const
sits in the trait's own file so that a later change that broke it (a generic method, a
`Self`-returning one) fails at the definition, not wherever the trait is first held.
