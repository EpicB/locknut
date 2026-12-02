# `src/infrastructure/persistence/repositories/outbox.rs`

One method, and the only SQL-shaped thing in the background-task-runner slice: it hands
exactly one due `outbox_messages` row to exactly one worker, across any number of
processes, with no lock held across the send that follows.

**A row is *due at `now`*** when `delivered_at IS NULL AND failed_at IS NULL AND
next_attempt_at <= now`. That is a **state** predicate, not a soft-delete filter: this
entity is deliberately not [`SoftDeletable`](crate::infrastructure::persistence::SoftDeletable) (D16 and the reason
why are in `src/core/entities/outbox_message.rs`), so nothing here duplicates a
repository responsibility and CLAUDE rule 5 is not engaged.

## Why this is correct under READ COMMITTED, with any number of claimers

D25's argument, unchanged. Two workers read the same candidate. Both issue the guarded
update. The second blocks on the first's row lock; when the first commits, Postgres
re-evaluates the second's `WHERE` against the newly committed row (EPQ), in which
`next_attempt_at` is now the winner's lease and no longer `<= now`. Zero rows; the loser
gets `None` and does not loop.

**Correctness lives in the column predicates of the outer `UPDATE` and nowhere else** —
not in the candidate read, not in a lock, not in ordering. The candidate read can be
arbitrarily stale and the claim is still exclusive. That is what makes step 1 free to be
the ordinary generic read, with no lock and no transaction wrapped around the pair, and it
is the property any future rewrite of this method has to preserve: if a change moves the
exclusion anywhere other than that `WHERE`, it has changed the guarantee.

## One column is both the schedule and the lease

Claiming pushes `next_attempt_at` out to the lease, so the row is invisible to every other
claimer until the lease passes. A success writes `delivered_at`; a failure overwrites
`next_attempt_at` with `now + backoff`. **A worker that dies writes nothing — and the row
becomes due again by itself when the lease passes.** There is no `claimed_by`, no
`claimed_at`, no heartbeat and no reaper for stuck claims, because crash recovery is the
*absence* of a write. The polite shutdown path exercises the same mechanism as the crash
path, so the recovery path is not one that only runs during disasters (§10).

## `attempts` is counted at the claim, in the database

The increment is `attempts + 1` as a column expression Postgres evaluates against the row
it is updating — never the value step 1 read, plus one, which two concurrent claimers
would spend as one. Counting at the **claim** rather than on failure is what makes the
budget cover crashes: a message that kills its worker (a panic, an OOM, a power loss)
consumes one attempt every time it does, and is eventually buried instead of crash-looping
forever. Counting on failure would never count the failure that matters most, because
nothing survives to record it.

## Rejected, with the condition under which each wins

- **`SELECT … FOR UPDATE SKIP LOCKED` in a single claiming statement.** The purpose-built
  Postgres answer, and a throughput refinement only: its benefit is that a loser skips to
  the next row instead of going idle for a tick. *The condition under which it wins:*
  measured contention — many instances over a deep backlog. **When it is built, use the
  scalar form and keep the outer guard.** The warning for whoever builds it: its
  correctness depends on how the planner evaluates the locking subselect. `id = (SELECT …
  LIMIT 1 FOR UPDATE SKIP LOCKED)` is a scalar subquery and is evaluated **once**, whereas
  `id IN (SELECT … LIMIT 1 FOR UPDATE SKIP LOCKED)` can be re-evaluated **per outer row**
  and claim several rows under one lease — one lease, several messages, one of which is
  then sent by nobody until its lease expires. Keeping the outer guard means correctness
  still rests where this file says it rests, whatever the planner does with the subselect.
- **Read, then [`update`](crate::infrastructure::persistence::Repository::update) by key through the generic API.**
  Check-then-act: both workers read "due", both write, both send. This is the bug D25
  records, and criterion 14 exists to fail it.
- **A row-lock option on [`QueryOptions`](crate::infrastructure::persistence::QueryOptions).** It widens the
  most-depended-upon type in the codebase for one caller, and a lock is only useful inside
  a transaction held open across the send — the next rejection.
- **Hold a transaction open across the send** (lock the row, send, mark, commit). Crash
  recovery would be free, because the lock dies with the connection, but it pins a pooled
  connection for the duration of a relay conversation; a black-holing relay would hold one
  for the full send timeout per message, out of a pool shared with the request path.
- **The database's clock instead of `now` as a parameter.** Immune to clock skew, and
  untestable without sleeping or a clock-injection seam in SQL. The cost of the choice
  taken is that instances must agree to within the lease's margin (§5, §19 risk 3); the
  default lease is four times the send timeout partly to pay for it.

## Why this file exists at all (D32's call, made — D66, §6)

[`Repository`] carried **four** concrete-entity methods before this one, on two entities,
all of them in `src/infrastructure/persistence/repositories/repository.rs` (Box 8 and Box 9). D32 said that if a fourth
arrived, the shape to reach for was "probably an entity-specific extension trait defined
in `db/` and implemented per entity, rather than a wider inherent impl". `claim_next` is
the **fifth** method and the **third** entity, and the answer is this file: a per-entity
module under `src/infrastructure/persistence/` holding an inherent impl. The extension trait was declined — it
needs the same visibility widening, it would sit in the same place, and it adds exactly
one thing, an import at every call site, for an interface with one implementation (D15's
reasoning applied to `persistence/`). *The condition under which the trait wins:* a statement that
must be callable over **more than one** entity, which is D25's marker-trait shape.

The pressure D32 actually named was `repository.rs` eroding by one method per slice. This
file is the answer to that: the generic type's file stays generic, and **the next
concrete-entity method goes into a per-entity file of its own beside this one**, not into
`repository.rs`. Moving the existing four is a pure move that rides alone or not at all
(§18.10), so they are still there.

Reading the private `connection` field is why this lives in `src/infrastructure/persistence/` rather than beside
the entity: the field is `pub(in crate::infrastructure::persistence)` and no wider, so a service that names it still
does not compile (CLAUDE rule 7, by the compiler — §19 risk 7).

## `impl<C: ConnectionTrait> Repository<outbox_message::Entity, C>`

### `pub async fn claim_next(`

Returns `Some(row)` with the row **as the claim left it** — `attempts` already
incremented and `next_attempt_at` already equal to `lease_until` — or `None` when
there was nothing due or another claimer won the race. The caller sends the message
and settles the row through the generic [`update`](Repository::update) by primary key
(§7.2); this method neither sends nor settles nor loops.

The contract, in the order it happens (§5):

1. **Candidate.** Through the generic read: the due predicate, oldest
   `next_attempt_at` first, one row. No lock, no transaction. Nothing due → `Ok(None)`
   and no second statement.
2. **Guarded update**, addressed by the candidate's primary key **and repeating the
   whole due predicate**, setting `attempts = attempts + 1` (a column expression the
   database evaluates) and `next_attempt_at = lease_until`, and returning the row. One
   `UPDATE … RETURNING`, every value a bound parameter (code-style §7 \[HARD\]).
3. **Zero rows → `Ok(None)`.** Somebody else claimed it between the read and the
   write, or settled it, and the loser goes idle until its next tick rather than
   retrying here.

Repeating the due predicate in step 2 is not belt-and-braces: it is the **entire**
exclusion mechanism, for the reason the module doc gives. Removing it would leave a
claim that two workers can both win, which is a duplicate notice per claimer and a
budget spent twice.

`now` and `lease_until` are both parameters, so every instant this method is judged
against comes from its caller and no test of it has to sleep (§17). `lease_until` is
`now + lease_secs` in production (§12).

> `if lease_until <= now {`

Step 4 of §5's contract, checked first: a lease that does not extend past `now`
makes the whole statement below a no-op as far as exclusion goes, so it is refused
rather than issued. Nothing has touched the database at this point.

> `let Some(candidate) = self`

Step 1. The ordinary generic read — no lock, no `FOR UPDATE`, nothing held. It may
be arbitrarily stale by the time step 2 runs and the claim is still exclusive.
`get_single` applies `LIMIT 1` unconditionally (a single-row fetch ignores paging),
which is §5's `take(1)`; `order_asc` makes it the *oldest* due row, so a backlog
drains in the order it was queued rather than in whatever order the plan returns.

> `let claimed = outbox_message::Entity::update_many()`

Step 2. The guarded claim. The primary key addresses at most one row; the repeated
due predicate is what makes it at most *one claimer's* row.

> `.col_expr(`

`attempts + 1` evaluated by Postgres against the row it is updating, not
`candidate.attempts + 1` computed here: two claimers racing must spend two
units of the budget, and a read-modify-write from the loaded value silently
spends one. (The loser matches zero rows anyway — but the day this statement
stops being the only writer of this column, the arithmetic is still right.)

> `.col_expr(`

The lease. One column, both jobs: while pending it is when the row is due,
while claimed it is when the claim expires (module doc).

> `Ok(claimed.into_iter().next())`

Step 3. At most one row: the filter names a primary key. `None` is the guard
matching nothing — claimed, delivered or buried by somebody else between the read
and here — and the caller treats it exactly as "nothing was due".

## `fn due_at(now: DateTime<Utc>) -> Condition`

Written once and used by both statements of a claim, because two copies of it are two
places for it to drift — and a drift here means either a settled message being claimed
again or the guard no longer excluding a second claimer. `live_codes_for` in
`repository.rs` exists for the same reason.

`<=` rather than `<`: a row due exactly at `now` is due. The boundary is unobservable at
microsecond resolution and is stated so the choice is not accidental — and because the
lease refusal above is the strict complement of it (`lease_until <= now` is refused
precisely because such a row would still satisfy this predicate).

## `fn lease_does_not_exclude() -> AppError`

The coarse internal fault `web/extensions/jwt.rs::sign` returns for an unrepresentable expiry, in
the same spelling: [`AppError::Database`]'s `Display` is the opaque "database error", so
the detail below reaches a log through the source chain and never a response body
(security.md §11). The text is **fixed** — no instants are interpolated, so there is
nothing here for security.md §2's never-log list to catch, and nothing that varies for a
grep to miss.

## `mod tests;`

### `async fn a_lease_that_does_not_outlast_now_is_refused_before_any_statement()`

Both halves matter. The refusal itself is the guarantee — a claim whose new
`next_attempt_at` still satisfies the due predicate leaves the row due, so every other
worker claims it on its next tick and the message is sent once per instance rather
than once. And "before any statement" is why it is safe to refuse rather than clamp:
the row is left exactly as it was, so a caller with a broken lease computation cannot
burn a row's attempt budget on claims that exclude nobody.

The mock is loaded with **no** query results at all, so a candidate read would fail
with "query_results buffer is empty" rather than pass quietly; the drained transaction
log is the independent second mechanism, as `tests/reference_data_service.rs` uses it.
Neither the equal case nor the earlier case can reach a real database, which is why
this tier is a unit test and `tests/outbox_claim.rs` (task 7) owns everything that
needs one.

### `async fn a_lease_one_microsecond_past_now_is_accepted_and_reads_once()`

The mock answers that read with no rows, which is §5 step 1's "nothing due → `Ok(None)`
and no second statement" — so this also pins that a claim over an empty queue costs
exactly one statement, which is what a five-second poll against an idle instance is
doing all day.
