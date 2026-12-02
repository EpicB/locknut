# `src/infrastructure/persistence/context/pool.rs`

One function, called once, before the listener binds. The pool it returns is the
only `DatabaseConnection` the process owns; everything else borrows it through
`Repository` (code-style §7).

Nothing here may emit the connection string. It carries a password, so the URL is
not logged on the success path, not logged on the error path, and — see
[`without_connection_string`] — not carried out of this module inside a returned
error either.

## `pub async fn connect(`

Every field of [`DatabaseSettings`] but one maps onto a [`ConnectOptions`] setting, and the
connection is established **eagerly**: if the database is unreachable this returns
an error rather than a pool that will fail on first use. That is the whole point of
calling it at startup (technical-spec §3) — a lazy pool lets the process bind, pass
its liveness probe, and turn a wrong URL into a slow per-request failure instead of
a loud one at boot.

There is deliberately no retry loop. Every orchestrator this runs under already
restarts a container that exits, with backoff, and an in-process retry hides a
permanently wrong URL behind thirty seconds of silence (technical-spec §3).

The one field is `statement_timeout_secs`. The pool's statement timeout is the second
argument, and nothing here reads the field. `main` has two kinds of process to connect for,
and only it knows which one it is: the server's `run` passes the setting as `Some`, and
`run_subcommand` passes `None`, because a migration may legitimately run longer than any
request (`docs/main.md`).

It is a parameter, and an `Option<Duration>`, because each alternative loses something
(resource-bounds technical-spec §13.15). A boolean that made this function read the field
says nothing at a call site, and a test could not ask for a sub-second timeout through a
field counted in whole seconds. Zeroing the field in a cloned settings value gives zero the
meaning `validate` refuses it for. A `SET` after connecting holds for one connection, and
the pool opens more. A timeout on the database role lives outside this repository, and it
would bind `migrate`, which signs in as the same role.

> `.connect_lazy(false);`

False is already SeaORM's default. Set anyway, because it is the decision
this function exists to enforce and a silent upstream default flip would
otherwise turn eager startup into lazy startup with nothing to grep for.

> `options.statement_timeout(timeout);`

SeaORM hands this to sqlx as the startup option `statement_timeout`, in whole
milliseconds, and Postgres applies it at session start: to every connection the pool ever
opens, a reconnect included. There is no `SET` to forget. sqlx appends to an options
string and does not replace it, so a URL that already carries
`options=-c search_path=…`, which is how the suites that boot the binary are pointed at a
schema (`common::url_into_schema`), keeps its search path and gains the timeout. Nothing
else that signs in as the same role has it: an operator's `psql` session does not, and
neither does a subcommand.

Postgres cancels a statement that runs past it with SQLSTATE 57014,
`canceling statement due to statement timeout`. Time spent waiting for a lock counts. The
session stays usable, so the connection goes back to the pool and serves the next
statement. `tests/harness.rs` pins the part a caller can see: a pool held to one connection
answers the statement after the cancelled one. Inside a transaction the cancel aborts the
transaction, and every later statement in it fails until it is rolled back. To a caller the
cancel is an ordinary `DbErr`, so it is the existing [`AppError::Database`]. Nothing maps
the SQLSTATE, retries, or adds a variant, which D60 declined.

What it buys: a request the server's own timeout has dropped leaves its statement running,
because sqlx sends Postgres no cancel request, and that statement used to hold its
connection for as long as it ran. Now it holds it for at most the timeout. What it does
not bound: a transaction made of many short statements, a connection sitting idle inside a
transaction, and anything a subcommand runs.

> `let statement_timeout_ms = statement_timeout.map_or(0, |timeout| {`

What the line below reports: the timeout in milliseconds, the unit Postgres is handed, and
0 for `None`, which is what Postgres itself calls no timeout. The line therefore says what
the session was told and not what the configuration holds: `migrate` and `grant-admin` log
0 whatever the key says. A `Some` shorter than one millisecond would be sent as 0 as well,
and logged as 0.

Narrowed to a `u64` for the JSON log format. `Duration::as_millis` is a `u128`, which
`tracing` records through `Debug`, and production's line would carry the number as a
string. The saturation only satisfies the type: Postgres accepts nothing above
2,147,483,647 ms.

> `tracing::info!(`

Host, never URL. Logged before the attempt rather than after it so that a
connection failure has this line immediately above it — the returned error
cannot name the host without risking the rest of the string.

## `struct ConnectionTarget<'a>`

Parsed by hand rather than with the `url` crate, which is not a direct dependency
of this crate and would be `infra-agent`'s to add. The parse fails soft: a string
it cannot make sense of yields an empty `host` and empty `credentials`, so it logs
as `unknown` rather than as a partial string that might be part of the password.
`url` is always populated, so the whole-string leak check in
[`without_connection_string`] holds even when the parse gives up.

## `impl<'a> ConnectionTarget<'a>`

### `fn parse(url: &'a str) -> Self`

> `let authority = after_scheme`

The authority stops at the path, the query, or the fragment. Cutting here
first is what keeps a `?password=…` parameter out of everything below.

> `let (credentials, host_port) = match authority.rsplit_once('@') {`

Split on the *last* `@`: a password may legally contain one.

> `Some(inside) => inside.split(']').next().unwrap_or(inside),`

IPv6 literal, `[::1]:5432`.

### `fn host_or_unknown(&self) -> &str`

Saying `unknown` is better than omitting the field: an operator reading the
log learns that the connection string is malformed, which is the likeliest
cause of the failure that follows.

## `fn without_connection_string(target: &ConnectionTarget<'_>, error: DbErr) -> DbErr`

This is not defensive programming for its own sake. `sea_orm::Database::connect`
formats the URL into its own error text when the string will not parse —
`"The connection string '{url}' cannot be parsed."` — and that `DbErr` becomes the
`source()` of [`AppError::Database`], which is logged with its source chain and, at
startup, printed by `anyhow`. Passing it through unchanged would put the database
password in the process's first log line (security.md §1, §2).

The check is on the rendered chain rather than on a variant, because the leak is in
a string SeaORM builds, not in a shape we can match on.

> `let quotes_url = !target.url.is_empty() && rendered.contains(target.url);`

The whole string, verbatim, as SeaORM's parse failure emits it.

> `let quotes_credentials =`

A partial leak: the `user:password` segment without the rest. No driver is
known to do this, which is the reason to check for it rather than to trust it.

## `fn render_chain(error: &DbErr) -> String`

`Display` on the outermost error is not enough: `DbErr` nests the offending text
one or two `source()` levels down, and that is exactly what the error-branch
logging walks.

## `mod tests;`

### `fn parse_splits_a_normal_url_into_host_and_credentials()`

--- ConnectionTarget::parse -------------------------------------------------

### `fn parse_splits_on_the_last_at_sign_so_a_password_may_contain_one()`

> `let target = ConnectionTarget::parse("postgres://user:p@ss@db.example.com:5432/app");`

Splitting on the first `@` would report `ss@db.example.com` as the host and
leave half the password out of the leak check below.

### `fn parse_keeps_a_password_in_the_query_string_out_of_the_host_and_credentials()`

> `let target = ConnectionTarget::parse("postgres://localhost/app?password=xy");`

The authority is cut at `/`, `?`, and `#` before anything else, which is what
stops `?password=…` from being logged as part of the host (security.md §1).

The value is two characters because the pre-commit secret scan matches
`password=` followed by three or more, and a synthetic fixture is not worth
loosening that pattern for. Length is irrelevant to what this asserts.

> `assert!(!target.host.contains("xy"));`

Belt and braces: the query string reached neither field, whole or in part.

### `fn parse_gives_up_on_a_string_with_no_scheme_separator()`

> `let target = ConnectionTarget::parse("this is not a connection string");`

Failing soft matters: a partial parse of a malformed string could log a
fragment of the password as if it were a hostname.

### `fn an_error_quoting_the_whole_connection_string_is_replaced()`

--- without_connection_string -----------------------------------------------

### `fn an_unrelated_error_is_passed_through_unchanged()`

> `let target = ConnectionTarget::parse("postgres://user:hunter2@db.example.com:5432/app");`

The sanitizer exists to remove one specific leak, not to swallow every
diagnostic. An operator whose database is refusing connections needs to read
that, and this is the assertion that keeps the check narrow.

### `fn a_url_without_credentials_does_not_sanitize_every_error()`

> `let target = ConnectionTarget::parse("postgres://localhost:5432/app");`

`"anything".contains("")` is true, so without its emptiness guard the
credentials check would replace every error a passwordless URL ever produced.

### `fn an_unset_connection_string_does_not_sanitize_every_error()`

> `let target = ConnectionTarget::parse("");`

The same emptiness guard, on the url side.

### `struct Opaque(Leaked);`

Written here rather than borrowed from SeaORM because every `DbErr` variant that
holds a source also formats that source into its own `Display` — so none of them
can tell "the check walks `source()`" apart from "the check reads `Display`".
This one can: the offending text is two `source()` levels below the `DbErr` and
appears in no `Display` above it.

### `fn an_error_quoting_the_url_beneath_two_sources_is_still_replaced()`

> `assert!(`

The precondition the test rests on: nothing at the surface leaks, so a check
that read only `Display` would have passed this error through.

### `async fn connect_rejects_an_unparseable_connection_string_without_repeating_it()`

--- connect ------------------------------------------------------------------

Both cases below fail before any socket is opened, so they need no database.
They are the two places SeaORM formats the connection string into its own error
text, which is the leak `without_connection_string` exists to stop.

Each passes `None` for the statement timeout, which plays no part in a connect that
fails on its string. The timeout's own test needs Postgres, and is in `tests/harness.rs`.
