# `src/web/cli.rs`

One binary serves the API, runs migrations, and promotes the first administrator,
and they are told apart here. **No subcommand means "run the server"** — that is why
[`Cli::command`] is an `Option` and why every existing runbook line, the `Dockerfile`
entrypoint, and a bare `cargo run` keep working untouched. Any subcommand instead
connects the same pool the server does, runs, and exits **without ever binding a
port** (dispatch lives in `main.rs`; technical-spec §10, reference-data-crud
technical-spec §21).

Parsing is `clap` with the `derive` feature, chosen over three alternatives
(technical-spec §10, handoff open question 6):

- **Hand-matched `std::env::args()`** — adequate for three words, but it has no
  `--help`, and a typo (`migrate upp`) falls silently through to "start the
  server", which is the worst possible answer to a mistyped migration command an
  operator is running under pressure.
- **`sea-orm-migration`'s `cli` feature** — a ready-made runner that expects to own
  the binary's entire argument surface. Ours has a default command that is *not* a
  migration, which that runner has no way to express.
- **A second binary** — D2's stated revisit trigger. Migrations must run from the
  same image as the server, so a second binary only doubles what that image builds.

clap gives all three back for free: generated `--help`, a non-zero exit on an
unrecognized subcommand, and room for `--to <version>` / `--dry-run` later without
hand-written parsing.

### Why one subcommand's body lives here and the other's does not

[`grant_admin`] is the behaviour of [`Command::GrantAdmin`], and it sits in the library
beside the type it implements rather than in `main.rs`. `migrate`'s body is in `main.rs`
only because there is nothing to move: `run_migration` is a thin dispatch over
`Migrator::up` / `down` / `status`, which are already library calls, and `tests/migrations.rs`
tests *those* — inside a rolled-back transaction — rather than shelling out to the binary.

`grant-admin` has a real body, so it needs the same seam or it would have no testable
form but a subprocess. A test that must assert "the promotion stamped `updated_on`" and
"the no-op wrote no row" against a spawned `cargo run` needs a committed database, an
environment, and hand-written cleanup — with no isolation between tests. Generic over
`C: ConnectionTrait`, exactly as [`Repository`] already is, the same function serves the
pooled connection in `main.rs` and a `DatabaseExecutor` borrowing a doomed transaction in
a test (reference-data-crud technical-spec §21).

What stays in `main.rs` is the dispatch arm and the operator-facing message strings, which
belong at the point of printing.

## `pub enum Command`

### `GrantAdmin`

The bootstrap path for the *first* administrator (reference-data-crud
technical-spec §21). No network route grants the role, so promotion requires shell
access to the running host and is therefore never reachable over HTTP — that
property is what chose a subcommand over an endpoint.

The doc comment below is operator-facing help text, not developer documentation:
clap renders it verbatim into `--help`, so the rationale lives here in comments
clap does not read, and `run_grant_admin` in `main.rs` carries the rest.

There is deliberately no `revoke-admin` counterpart. The property that justifies a
CLI is that it works when no administrator exists yet, and demotion has no such
bootstrap: by the time you want to demote somebody an administrator exists by
definition, so it is an ordinary authenticated administrative act, attributable to
a real actor id rather than to the empty string. It belongs on an administrative
user-role endpoint, which does not exist yet — the residue §21 names, tracked as
open question 14. What is *not* left open is lockout recovery: this command
promotes somebody else.

#### `email: String,`

Folded through `dtos::auth::canonical_email` before the lookup, so the casing
typed here does not have to match the casing that registered (D27, §21).

## `pub enum GrantAdminOutcome`

A value rather than a printed sentence, so a caller decides the wording and a test asserts
on the discriminant instead of parsing prose. The two *failures* stay `Err`: the caller
needs them to be loud and non-zero, not discriminated.

Both variants carry the **canonical** address — the one that was actually matched, which is
not necessarily the one the operator typed. It is returned rather than re-derived because
[`canonical_email`] is `pub(crate)` and the binary cannot reach it (D27), and §21 requires
the message to name the address; carrying it here is what lets the message strings live at
the point of printing without a second copy of the fold existing to build them.

## `pub async fn grant_admin<C: ConnectionTrait>(`

The bootstrap path for the first administrator (reference-data-crud technical-spec §21).
`users.user_type` **is** the entitlement — D28 has every request read the role off the
account row rather than trust a claim — so promoting it is a privilege grant, and it gets a
tested code path here instead of an untested `UPDATE` living in a runbook.

Idempotent: an account that already holds the role yields
[`GrantAdminOutcome::AlreadyAdministrator`] and **writes no row**, so a deploy script may
run it unconditionally without re-stamping the audit columns of an account it did not
change. That is the same shape as `set_default_language` short-circuiting on a language
that is already the default.

`connection` is consumed into a [`Repository`] on the first line and no query is issued
through it directly (CLAUDE rule 7). It is generic so that the pooled `DatabaseConnection`
and a `DatabaseExecutor` borrowing an open transaction are both accepted — the same
two-shapes-one-body arrangement `UnitOfWork::repository` uses. A
[`RepositoryFactory`](crate::infrastructure::persistence::RepositoryFactory) would have been the alternative, and it
cannot express the transactional case, which is the one a test needs.

**CLAUDE rule 1's pre-bind panic exemption is available to this code path and is declined.**
It only ever runs before a listener binds, so a panicking unwrap would be permitted by the
letter of the rule. The exemption exists for a dependency that cannot meaningfully recover
before a port is bound; "no account with that email" is not that — it is an ordinary
expected outcome with a required message and a required exit code, and a panic would hand an
operator a backtrace where a sentence belongs.

> `let users = Repository::<user::Entity, C>::new(connection, SessionContext::anonymous());`

Anonymous, because nobody is signed in — `SessionContext::anonymous`'s own doc names
"CLI subcommands that act on nobody's behalf" as a user. The consequence, stated so it
is not a surprise: `actor_id()` is `""`, so the promotion records **when** it happened
and not **who** did it. That is honest rather than lossy — there is no authenticated
actor, and the person is identified by having had shell access to the host, which no
column can represent. A placeholder like `"cli"` was rejected on `session.rs`'s own
stated ground: an invented author can collide with a real id.

The repository is what buys the three properties this subcommand depends on, none of
which a hand-written `UPDATE` would have: `update` stamps `updated_on` / `updated_by`
(CLAUDE rule 6), the D16 filter makes a retired account unpromotable rather than
silently promoted, and both are applied in one place rather than remembered here.

> `let email = canonical_email(email);`

Fold **before** comparing, through the same function the request path folds with rather
than a fourth copy of `trim().to_lowercase()` (D27, §21). `users.email` is stored
canonical and `ux_users_email_active` is keyed on `lower("email")`, so the comparison
below is an exact match with no `lower()` on either side. Without this line
`Admin@Example.com` misses an account that exists.

> `let retired = users`

The read above is D16-filtered, so a miss is either "no such account" or "retired".
A second read distinguishes them, and it runs **only** on the miss.

`.include_deleted()` is the greppable opt-out of the D16 filter (CLAUDE rule 5,
code-style §7 [HARD]) and this is a legitimate use of it: the question being asked
is literally about soft-deleted rows. A hand-written `is_deleted` condition would
answer the same question while duplicating the predicate the repository owns.
Anything matched here is necessarily retired, because the filtered read for the
same address just missed.

> `if retired {`

The two outcomes are reported **differently**, which is a deliberate divergence from
the opaque-401 posture the credential endpoints take. That posture exists to stop
account enumeration; the enumeration argument does not apply here, because this
surface has no attacker — only somebody who already has shell access to the host, and
who is owed the difference between "you typed the wrong address" and "that account
was retired" when a promotion fails at three in the morning.

> `if account.user_type == UserRole::Admin {`

The no-op, and the `return` is what makes it one: no row is written at all, so an
account that needed no change keeps the audit columns it had.

> `users`

`user_type` alone. The `ActiveModel`'s `NotSet` tracking means the `UPDATE` names only
this column plus the audit columns `update` stamps from the session (CLAUDE rule 6) —
never a hand-set `updated_on`, and never a column this command has no business touching.
