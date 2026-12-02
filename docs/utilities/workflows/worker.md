# `src/utilities/workflows/worker.rs`

A new top-level leaf file, for the reason `src/utilities/file_system/storage.rs` is one: it is neither a
request-path service nor a module's worth of parts. It implements no trait (D15 — nothing
substitutes it, and a trait with one implementation and no second in sight is an interface
over nothing), it is **not** on `AppState` (no handler calls it), and it is **not** a
readiness input (D20, §11). It is constructed in `main` on the serve path only, so
`migrate` and `grant-admin` never start one.

## What it holds, and what it may not

A [`RepositoryFactory`], an `Arc<dyn IEmailSender>` and an `Arc<Settings>` — **never a
`DatabaseConnection` and never a `DatabaseTransaction`.** CLAUDE rule 7 and code-style §7
\[HARD\] bind this file exactly as they bind a service; "it is not a service" is not an
exemption, and the invariants the rule protects — D16's unconditional soft-delete filter
and D17's audit stamping — do not care which layer bypassed them. The factory is the only
seam, and the repository type is never named in a signature here, which is why each
settle below builds its own repository from it rather than taking one as a parameter.

**CLAUDE rule 1 binds every line of this file.** The exemption is for tests and pre-bind
startup code, and a loop that runs for the life of the process is neither. Every instant
computed here goes through [`instant_after`] (`now + lease`, `now + delay`) or
[`instant_before`] (`now − retention`), each checked twice over and each returning an error
value; there is no `.unwrap()`, no `.expect()` and no panicking arithmetic anywhere,
including on the account read that "cannot" miss.

## Identity (§7.3)

The worker acts as [`SessionContext::anonymous()`] — "background jobs … that act on
nobody's behalf" is that constructor's own doc, and D47 is the precedent. It is never
written anywhere: the claim is a guarded statement that bypasses stamping, the settles
stamp nothing because `outbox_message` is deliberately not `Updatable`, and the sweep's
deletions are hard deletes on three entities that declare no soft-delete columns, so
`Repository::delete` issues a `DELETE` and never routes through the stamping `update`.
*Rejected: a `system` actor* — `src/core/settings/session.rs` already explains that a placeholder id
could collide with a real one.

## At least once, and where that shows

A notice is recorded as delivered only **after** the sender reported success, so every
other outcome — a refusal, a timeout, a crash, or a failure to record the success — leaves
the row eligible to be sent again once its lease expires. A duplicate is therefore
possible and a loss is not, which is the whole trade this component was built to make
(§7.2, criterion 12). The settle is unfenced: it addresses the row by primary key and
names exactly **one** column besides it, so an interleaving with a second worker that
overran its lease costs at most a duplicate notice and, at worst, a cosmetic row carrying
both `delivered_at` and `failed_at` — which is treated as delivered everywhere (§8.3, §9).
That `update` names only the columns its caller `Set` is pinned by
`tests/repository.rs::update_names_only_the_changed_column_leaving_a_concurrent_change_intact`,
and every interleaving in §7.2 rests on it.

`Err` from [`Worker::deliver_next`] means **the database failed**. A send failure is never
an `Err`: it is `Ok(`[`Delivery::Rescheduled`]`)` or `Ok(`[`Delivery::Buried`]`)`. The
relay's reachability is not something this process can act on differently from one pass to
the next, and treating it as a fault of the pass would put a mail outage into the log as a
database outage.

## Logging and discretion (§14, security.md §2 \[HARD\])

> Every field of every line the worker writes is fixed text written in this repository, a
> message id, a message kind, an account id, an attempt count, a duration, or a row count.
> **No address, no code, no rendered body, no panic payload, and no error text that did not
> begin as fixed text in this repository.**

This file holds a recipient address in a local variable on its busiest path, which is
exactly why the rule is quoted here rather than referenced. The mechanics that make it
hold:

- A send failure is logged through [`AppError`]'s `Display`, and **every** `Display` on
  that type is a fixed format string written in `src/core/settings/error.rs` whose only interpolation is
  `Notify`'s `&'static str` channel. The type is the guarantee, not the discipline: there
  is no variant through which a relay's own words, an address or a body could arrive here
  (D54). The relay's description of a refusal is `relay_refused`'s business, in
  `src/infrastructure/notifications/email/mail.rs`, under that module's own tests.
- A timeout carries no error value at all; the line says so in fixed text and names the
  configured deadline.
- The `kind` field renders the [`OutboxKind`] variant name, which is fixed text in
  `src/core/enums/mod.rs`.

| Level | Event in this file |
|---|---|
| ERROR | the budget of pick-ups was already spent; the notice was sent and could not be recorded; there is no account row to address |
| WARN | a send failed and the notice will be retried; the undeliverable count is not zero |
| INFO | a sweep deleted rows, with counts; a sweep filled its batch |
| DEBUG | a notice was delivered; a sweep found nothing to delete; the sweep's deletions are switched off |

A database error is not logged here at all: it is returned, and the loop that calls this
logs it once at WARN (§10, §14).

## The address is read when the message is sent (§7.4), and the limit that has

The row stores `user_id`, never an address: the queue's table is structurally unable to
hold one (§3), and the worker reads `users.email` at send time through the generic read
with an explicit `.include_deleted()` — the only one in this file, and greppable — so a
soft-deleted account still gets the notice that its password was changed. That is safe
today because `users.email` has exactly one production writer, registration: with no
email-change endpoint, the address at send time *is* the address at reset time.

**The limit, stated (D62).** The day email becomes mutable, read-at-send-time is a
takeover-concealment window: an attacker resets the password, changes the address, and a
notice waiting out a relay outage goes to the attacker. On that day the answer is a
recipient snapshot taken in the reset's transaction, or a notice to the *old* address on
change — the outbound-notifications spec's §6 already says an email-change endpoint owes
the latter.

**The instrument** is the single-writer census over `users.email` (spec task 11, on
`tests/sms.rs`'s machinery): it classifies every production mention that could write that
column and fails on the commit that adds a second. The paragraph above is carried by that
test too, so the reader it fails for finds the limit in the failure rather than in a spec
folder.

## The other half: the sweep (§9)

[`Worker::sweep`] is the scheduled half — three deletions of rows that are already dead
(`outbox_messages` past their retention, then `refresh_tokens` and `password_reset_codes`
past their expiry), plus one observation that is not a deletion at all. It shares this
file, this struct and this identity with delivery and shares nothing else: no lease, no
attempt count, no relay, and no interleaving to reason about. What it does share is the
rule above it — every row it reaches, it reaches through
[`Repository`](crate::infrastructure::persistence::Repository) (CLAUDE rule 7).

## The loop, and the one thing that ends it (§10)

[`Worker::run`] is the whole of the worker's schedule: two `tokio::time::interval`s — the
delivery poll and the sweep, both `MissedTickBehavior::Delay`, so a pass that outran its
period is not followed by a burst of make-up ticks — selected over together with the
process's shutdown watch. **Nothing ends that loop except the signal.** Not a database
outage, not a relay outage, not a panic: a loop a bug can end is a loop that stops
delivering for the life of the process, in the component built to end silent loss, and §11
keeps the worker out of readiness on purpose. If a bug ends it anyway, the watcher
`main.rs` spawns over it (`watch_loop`, D112) writes one ERROR at that moment, and the
service keeps answering without it.

**Each tick's work runs in its own spawned task whose `JoinHandle` the loop awaits**, which
is the whole of how a panic is survived: it arrives as a join error instead of as the end
of this task. It is logged at ERROR **without its payload** — `JoinError`'s own `Display`
interpolates that payload (`tokio-1.53.1/src/runtime/task/error.rs:139–150`), so the value
is never rendered into a line here — and the next tick comes as usual (§14, criterion 28).
Because `attempts` is counted at the claim (§5), a message that panics its pass every time
still spends its budget and is buried, so the poison has an end. That is what the budget
*is*: a bound on how much damage one message may do, spent by the pick-up rather than by
the send, because the pass that matters most is the one that records nothing. **So the
column is a pick-up count, not a send count** — a buried row reading `attempts = 31`
reached the relay thirty-one times, or fewer, or never — and the two ERROR lines that bury
a message say so, because it is the first number an operator reads off a dead letter. The
README's dead-letter section is the operator's version of this paragraph.

*Rejected: `futures_util::FutureExt::catch_unwind`* — it needs a feature of a crate this
repository does not declare (§1, §13), for a guarantee a spawned task already gives.
*Rejected: letting the task die and having `main` exit the process* — it turns a bug on the
notice path into an HTTP outage, and into a crash loop for as long as the poisoned row is
due.

An `Err` never ends the loop either: it is logged once at WARN and the next tick tries
again. *The ceiling:* during a database outage that is one WARN per poll interval per
instance, forever. *The upgrade, when that noise is worth a line of code:* log on state
change only — the first failure and the recovery, not the repetitions between them.

**The two timer facts the loop rests on, read in tokio's source rather than remembered**
(§19 risk 2). An interval's **first tick completes immediately**: `interval(period)` is
`internal_interval_at(Instant::now(), period, …)`
(`tokio-1.53.1/src/time/interval.rs:73–76`), whose `Interval` holds
`delay: Box::pin(sleep_until(start))` (`:134–135`) with `start` already in the past, and
`poll_tick` begins `ready!(Pin::new(&mut self.delay).poll(cx))` (`:457–459`). That is why a
fresh process drains whatever the last one left, and sweeps, **before** its first wait. And
a **zero period is an `assert!`**, not an error value —
`assert!(period > Duration::new(0, 0), ...)`, whose message is "`period` must be non-zero."
(`:74`, and `:109` for `interval_at`). That is why §12 rejects a zero interval at boot, and
why [`tick_period`] declines to hand the timer a zero even so: CLAUDE rule 1 exempts
pre-bind startup code, and a loop that runs for the life of the process is not that.

## Not here yet

Until task 18 spawns one in `main`, nothing constructs a `Worker` outside tests — queued
notices are delivered by whoever calls [`deliver_next`](Worker::deliver_next) and rows are
swept by whoever calls [`sweep`](Worker::sweep), which is why the switch-over commit that
stops the request path from sending the notice lands **after** both the loop and its
wiring.

## `pub enum Delivery`

Four outcomes, and all four are `Ok`: a relay refusing a message is not a fault of the
pass (§7.2). The loop reads this to decide whether to keep draining — `Delivered` means
there may be more due right now, anything else ends the tick (§8.1, §10).

## `pub struct SweepReport`

Every field is a row count, which is one of the six things §14 lets a line from this file
carry. The loop logs the report and the tests assert on it (§10, criteria 19–23).

## `impl SweepReport`

### `pub fn deleted_total(&self) -> u64`

[`undeliverable`](Self::undeliverable) is deliberately **not** a term: it is an
observation of rows that are still there, and adding it here would make a pass that
deleted nothing log as a pass that deleted something.

The addition saturates. Every term is bounded by [`SWEEP_BATCH`], so a sum that
overflows `u64` needs about 10¹⁷ jobs and is unreachable — but this file adds a job
per box, `+` panics on overflow in a debug build, and CLAUDE rule 1 binds every line
here.

## `pub const SWEEP_BATCH: u64 = MAX_PAGE_SIZE;`

A constant and not a setting: it is the one number in this component nobody will tune
(§12), and a batch ceiling an operator can raise is a batch ceiling an operator can raise
to "all of them" — which is the long lock this batching exists to avoid.

**§9 names 500; this is [`MAX_PAGE_SIZE`], which is 200 today, and the difference is
deliberate.** The only `LIMIT` the query builder exposes is `QueryOptions::take`, and it
*clamps* rather than rejects (security.md §5, D14), so a `SWEEP_BATCH` of 500 would be a
number that never happens: every read would return at most 200 rows, the "the batch was
full" signal in [`sweep_batch`](Worker::sweep_batch) would compare 200 against 500 and
never fire, and a backlog would be worked off over hours with nothing in the log saying so
— criterion 23's signal, silently disabled by a constant that disagreed with the query it
configured. Naming the ceiling that the query actually applies keeps the constant, the
`LIMIT` and the log line saying one thing. Restoring §9's 500 needs an unclamped limit for
reads no client supplies a page size for, which is `src/infrastructure/persistence/`'s to add; it is in the
handoff and it changes one line here.

**Public so a test can follow it instead of restating it.**
`tests/worker.rs::a_backlog_larger_than_one_batch_is_worked_off_over_consecutive_passes`
seeds one row more than a batch, and while this constant was private it had to seed from
[`MAX_PAGE_SIZE`] and would need an edit on the day the two stop being the same number. The
visibility is the answer to that request, made where the constant lives (spec task 16); it
is the only thing this module exports that is not a type a caller needs.

## `const _: () =`

`QueryOptions::take` clamps to [`MAX_PAGE_SIZE`] instead of rejecting, so a larger
`SWEEP_BATCH` would read at most `MAX_PAGE_SIZE` rows while `sweep_batch`'s "the batch was
full" comparison waited for a count that can never arrive — criterion 23's signal switched
off by a constant that disagreed with the `LIMIT` it configured. If `src/infrastructure/persistence/` grows an
unclamped limit for reads no client supplies a page size for and §9's 500 is restored,
this is the line that says the two have to move together.

## `const SECONDS_PER_DAY: u64 = 86_400;`

A fixed 86 400 and not a calendar day: the cutoff is an instant subtracted from an
instant, both UTC, and UTC has no daylight-saving discontinuity to model. A retention
window that drifted by an hour twice a year would be a worse answer, not a better one.

## `pub struct Worker`

One pass is [`deliver_next`](Self::deliver_next), one sweep is [`sweep`](Self::sweep), and
[`run`](Self::run) is the loop that calls both on an interval until the process stops.
Cheap to clone the parts of — it holds a pool handle behind the factory, an `Arc` to the
sender and an `Arc` to the settings, and nothing per-message; [`run`](Self::run) wraps the
whole thing in one `Arc` so each tick's spawned task shares it rather than rebuilding it.

## `impl Worker`

### `pub fn new(`

Construction only: nothing is read, no connection is opened, and no task is spawned.

### `pub async fn run(self, mut shutdown: watch::Receiver<bool>)`

Spawned once from `main`, on the serve path only (spec task 18), and awaited there at
shutdown under `worker.shutdown_grace_secs`. It takes the `Worker` by value and wraps it
in an `Arc` here, because the only thing that ever needs to share it is the tick task
this function spawns.

#### The shape, and what each part of it buys

- **Two intervals, both [`MissedTickBehavior::Delay`].** The default, `Burst`, would
  follow a drain that outran its period with a make-up tick for every period it missed
  — a backlog answered by a burst of polls at the moment the database is already the
  slow thing. `Delay` treats a late tick as this tick and schedules the next a full
  period out.
- **Both fire immediately**, so a fresh process drains whatever the last one left, and
  sweeps, before its first wait. That is `tokio::time::interval`'s documented behaviour
  and it is checked in its source, not remembered — see the module doc for the lines.
- **The flag is read at the top of every iteration, which includes before the first
  [`select!`](tokio::select)**, so a worker spawned after the signal has already gone
  out exits without claiming anything (criterion 24).
- **A closed channel is a shutdown.** The sender lives in `main`; if it is gone, the
  process that would have flipped it is gone too. See [`stopping`].
- **`biased;`** so the signal is polled before either interval. Without it `select!`
  picks at random among the ready branches, and criterion 24's "promptly" would be a
  coin flip between exiting now and exiting after one more tick. It also fixes the boot
  order — drain first, sweep second — which is one less thing for a test to have to be
  indifferent to.

#### A pass, once begun, is never cancelled by the signal

The tick's work is **spawned** and its `JoinHandle` is awaited *outside* the
`select!`, so only the *wait* is interruptible: a send in flight when the signal
arrives finishes, and its outcome is recorded (criterion 25). What the signal does
instead is stop the *next* claim — [`drain`](Self::drain) reads the flag before every
one, including the first — so a shutdown ends the backlog rather than the message.
Cancelling the send instead was rejected in §10: a send abandoned mid-conversation may
or may not have been accepted by the relay, and finishing it, bounded by the send
timeout, is strictly better informed.

#### Nothing ends this loop except the signal

Three outcomes come back from the handle, and two of them are the point:

| Outcome | Line | Then |
|---|---|---|
| `Ok(Ok(()))` | whatever the pass itself logged | next tick |
| `Ok(Err(_))` — the database failed | **one WARN, never an ERROR** | next tick |
| `Err(_)` — the task panicked | one ERROR, **no payload** | next tick |

**Why the database arm is a WARN and not an ERROR.** §7.2's step 5 returns `Err` from a
pass that *did* send the message and could not record it, and that pass has **already**
logged its own ERROR — the honest one, naming the message and saying it will be sent
again (criterion 12). §7.2 does not distinguish that `Err` from a claim that never
reached the database, and it does not need to: backing off until the next tick is the
right answer either way. But an ERROR here would print a second error line for the one
event, and "exactly one ERROR line per event" is a property `tests/worker.rs` pins. So
the loop's own line is a WARN that says what the *loop* is doing — backing off — and
leaves the description of what happened to the pass that knows it. §14's table agrees:
"a pass hit a database error" is a WARN.

**Why the panic arm logs no payload.** A panic message is arbitrary text from arbitrary
depth — a transport panicking over a malformed address would put the address in it —
and security.md §2 \[HARD\] admits none of that into a log line. `JoinError`'s `Display`
*and* its `Debug` interpolate the payload, so the value is not rendered here at all,
not even behind `%` (§14, criterion 28). The runtime's own default panic hook still
prints the payload to stderr; silencing that is a process-wide decision and not this
loop's to make.

The third `Err` arm is a task that was cancelled rather than panicked, which can only
mean the runtime is being torn down under us. It is a WARN and the loop carries on; the
flag check at the top is what will end it.

> `if stopping(&shutdown) {`

Before the first `select!` and before every one after it: a worker spawned after
the signal, or woken by it, claims nothing (§10).

> `_changed = shutdown.changed() => continue,`

The signal only *wakes* the loop; the check above is the single place that
reads the flag and decides. Binding the `Result` and dropping it is
deliberate: `Ok(())` is a change (to `true` in this process, though the
type permits `false`) and `Err(_)` is a closed channel, and `stopping`
already treats both correctly. Note that nothing here calls
`borrow_and_update`, so this arm stays ready once the flag has flipped —
which is exactly what makes the next iteration's check the last one.

> `let handle = {`

The tick's work, isolated in its own task. The `JoinHandle` is awaited on the
next line and nowhere else: this is a spawn for the panic boundary, not for
concurrency, and there is never more than one tick task alive.

> `Tick::Sweep => worker.sweep(Utc::now()).await.map(|_report| ()),`

The report is the sweep's own to log (§9); the loop needs only to
know whether the pass reached the end of it.

### `async fn drain(&self, shutdown: &watch::Receiver<bool>) -> Result<(), AppError>`

The four endings, and all four are ordinary:

- **The shutdown flag is set** — checked **before every claim, including the first**,
  so a tick that wins a race against the signal claims nothing and a tick interrupted
  by it leaves the rest of the backlog pending, unclaimed, with its attempt counts
  untouched (criterion 25).
- **[`Delivery::Idle`]** — nothing is due, or another instance won the claim.
- **A send did not succeed** — [`Delivery::Rescheduled`] or [`Delivery::Buried`]. §8.1:
  during a relay outage this makes each instance spend **one** send timeout per poll
  interval rather than marching the whole backlog through it back to back, and a single
  poisoned message costs its neighbours one tick per failure, no more — it is
  rescheduled behind them.
- **An `Err`** — the database failed. It is returned, not logged here: [`run`](Self::run)
  logs it once, at WARN, and explains there why it is not an ERROR.

`Utc::now()` is read once per claim rather than once per tick, so a drain that works
through a long backlog judges each message against the clock as it actually is — the
lease it writes and the retry delay it computes are both measured from the instant of
the pass, not from the instant the tick fired.

> `let mut delivered: u64 = 0;`

`u64` and `saturating_add` for the arithmetic rule rather than for the risk: this is
bounded by how many notices a relay will accept in one tick, and `+` panics on
overflow in a debug build (CLAUDE rule 1).

> `tracing::debug!(delivered, ending, "the delivery poll tick finished");`

A count and fixed text written in this repository, which is all §14 allows. The
per-notice lines are `deliver_next`'s; this one is about the tick.

### `pub async fn deliver_next(&self, now: DateTime<Utc>) -> Result<Delivery, AppError>`

`now` is a parameter rather than a clock read so that every behaviour with time in it
— the due predicate, the lease, the retry schedule — is testable by moving an argument
and no test has to sleep (§17). Only the loop reads the clock.

The six steps, in order:

1. Claim one due message, leasing it until `now + lease_secs`. Nothing due, or another
   worker won the race → [`Delivery::Idle`], with no message sent.
2. **Budget check on the claimed count.** If the claim's `attempts` now *exceeds*
   `max_attempts`, bury without sending → [`Delivery::Buried`]. This is reachable only
   when earlier claims died without recording an outcome, and it is what caps the
   total sends per message at `max_attempts`.
3. **Resolve the recipient**: the `users` row by `user_id`, through the generic read
   with `.include_deleted()`, so a soft-deleted account still gets its notice (§7.4).
   No row cannot happen while the foreign key holds; the arm exists anyway — bury, one
   ERROR line, no send — and it is never an `.unwrap()`.
4. **Dispatch** on `kind`, one exhaustive `match` with **no wildcard arm**, so a
   second kind is a compile error until it is handled (§3). The send is wrapped in
   [`tokio::time::timeout`]: `SmtpSettings` carries no timeout of its own, so without
   this a relay that accepts a connection and then says nothing parks the worker
   forever and the lease becomes a fiction.
5. **Sent** → record `delivered_at = now` → [`Delivery::Delivered`]. If that record
   fails, log at ERROR that the message was sent and could not be recorded — and will
   be sent again after its lease — and return the error. That is the at-least-once
   guarantee showing itself honestly rather than quietly.
6. **Failed or timed out** → if `attempts >= max_attempts`, bury →
   [`Delivery::Buried`]; otherwise make it due again at `now + retry_delay(…)` →
   [`Delivery::Rescheduled`].

> `let lease_until = instant_after(`

Step 1. The lease is judged on this application's clock, so it is computed from the
pass's own `now` rather than from a second clock read that could straddle midnight
of a leap second, a suspend, or a test's fixed instant.

> `let attempts = u32::try_from(claimed.attempts).map_err(|_| {`

THE ONE WIDTH CONVERSION IN THIS FILE, and it is checked (§5 and §7.2 both leave it
unsaid). `attempts` is `i32` because Postgres has no unsigned integer type and the
column is `INTEGER`; `max_attempts` is `u32` because every neighbouring threshold in
the settings is, including `AuthSettings::otp_max_attempts`. Rather than widen at
each of the three comparisons below, the value is converted once, here, and
everything downstream is `u32` against `u32`.

`as` would wrap a negative silently into a budget of four billion, and `.unwrap()`
is CLAUDE rule 1, so the failure is a real arm: the coarse internal fault, which
leaves the row claimed and therefore retried once its lease passes. No writer in
this repository can produce a negative count — the column defaults to `0`, the
claim's only write is `attempts + 1`, and the documented re-queue statement sets it
to `0` — so this is reachable only by a hand-written `UPDATE`, and even then it
self-corrects: each claim counts the row one step back towards zero.

The other end is harmless and deliberately not an arm: a `max_attempts` above
`i32::MAX` is a budget the column cannot reach, which is an operator asking for
"never bury", and the database refuses the overflowing increment long before.

> `if attempts > worker.max_attempts {`

Step 2. Strictly greater: a claim that brings the count *to* the budget is the last
send, and step 6 buries the row when that send fails. Exceeding it means earlier
claims were spent without any outcome being recorded — a worker killed mid-pass, or
a pass that panicked — so the budget is gone and there is nothing left to try.

> `let account = self`

Step 3. `.include_deleted()` is the greppable opt-out of D16's unconditional filter
(CLAUDE rule 5, code-style §7 [HARD]) and this is the one use of it in this file: a
soft-deleted account still gets the notice that its password was changed, because
skipping it would make deleting an account a way to suppress the notice that the
account was taken (§7.4, §18.9). Nothing here hand-writes an `is_deleted` test.

> `self.bury(message_id, now).await?;`

Unreachable while `fk_outbox_messages_user_id` holds — and written out anyway,
because "cannot happen" plus `.unwrap()` is how a background loop turns a
dropped foreign key into a process that dies every poll interval. Settling
first and logging second means the ERROR line below describes a row that is
genuinely marked; if the settle fails instead, the pass returns that error, the
row stays claimed, and the next pass after its lease reaches the same arm.

> `let send_timeout = StdDuration::from_secs(worker.send_timeout_secs);`

Step 4. One exhaustive `match` and no wildcard arm: the second kind must be a
compile error here until somebody handles it (§3). The address goes into the send
and nowhere else — not into a local that outlives this expression, and never into a
log line (§14).

> `let failure = match sent {`

Step 5.

> `Err(_elapsed) => SendFailure::TimedOut(send_timeout),`

The `Elapsed` value is deliberately dropped: it says only that a deadline
passed, which the line below says in this repository's own words along with the
deadline itself.

> `if attempts >= worker.max_attempts {`

Step 6. No classification of the failure, and that is D54's condition reached and
declined (§8.2): every failure is retryable inside a bounded budget, because the
only oracle on offer is the relay's 4xx/5xx and a rotated SMTP password is a 5xx —
dead-lettering on it would bury every notice in exactly the window this component
exists for.

### `async fn settle(&self, message: outbox_message::ActiveModel) -> Result<(), AppError>`

Each caller marks **exactly one** column `Set` besides the key, and none of them ever
re-`Set`s a value read at claim time — a settle that carried `attempts` or
`next_attempt_at` back from the claimed model would overwrite whatever a concurrent
worker wrote in between, and the guarantee that `update` names only the changed column
is what every interleaving in §7.2 rests on.

`update` has no marker bound and `outbox_message` is not `Updatable`, so nothing is
stamped here and the worker's anonymous session reaches no column (§7.3, CLAUDE rule
6). The repository is built from the factory at each call rather than passed in,
because a parameter of that type would mean naming a `DatabaseConnection` in this file
(CLAUDE rule 7); a build is a pool-handle clone and a session clone, against a
round trip.

### `pub async fn sweep(&self, now: DateTime<Utc>) -> Result<SweepReport, AppError>`

`now` is a parameter for [`deliver_next`](Self::deliver_next)'s reason: the retention
cutoff is the only time-dependent thing here, and a test that can move it does not
have to wait thirty days. Only the loop reads the clock.

The order is fixed and it is the order the two halves are guaranteed in:

1. **The observation, before the switch is even read.** Notices with `failed_at` set
   and `delivered_at` null are counted, and while that count is not zero it is logged
   at WARN. This is [`SweepReport::undeliverable`], it is reported on every pass
   whether or not `sweep_enabled`, and nothing in this method ever deletes one of
   those rows: it is the only record that a security notice never arrived (§8.3,
   criteria 9 and 22).
2. **The switch.** `sweep_enabled = false` returns the report here, with the count in
   it and every deletion skipped. It is a legal hold or a forensic freeze, it governs
   deletion and nothing else, and delivery has no equivalent (§18.12).
3. **The deletions**, one call to [`sweep_batch`](Self::sweep_batch) per table, each
   bounded by [`SWEEP_BATCH`].

#### Job two: expired refresh tokens, and why it changes no behaviour

`refresh_tokens` with `expires_at` older than the cutoff, consumed or not — an
unconsumed row that expired a month ago is no more usable than a redeemed one.

**Checked, not assumed.** `Repository::consume_if_live` (`src/infrastructure/persistence/repositories/repository.rs:653`)
is the only read of this table on the refresh path, and its `UPDATE … RETURNING`
guards on `token_hash = ?` **and** `consumed_at IS NULL` **and** `expires_at > now`.
All three failures are the same thing — the guard matched no row — so the method
returns `None` for a token that is absent, one that was already spent, and one that
expired, with nothing distinguishing them. `AuthService` maps that single `None` to a
single `AppError::InvalidRefreshToken` (`src/services/general/auth.rs:238`). Deleting an
expired row therefore turns the second of those cases into the first, and the caller
cannot tell: the refusal a swept token receives is byte-identical to the refusal it
received the day before (criterion 20).

**What it costs: issuance history.** These rows are the only record of when a session
was handed out and when it was redeemed, and after the retention window that record is
gone. Nothing in this codebase reads it — there is no session list, no "your devices"
screen, and no audit report — so this is a forensic loss and not a functional one,
which is exactly why §18.5 makes it the owner's call and why this job is a task that
can be struck on its own.

**The one count that moves, and nobody reads it.** `revoke_all_for_user`
(`src/infrastructure/persistence/repositories/repository.rs:708`) stamps every row with `consumed_at IS NULL` and carries
no `expires_at` arm on purpose, so it currently stamps expired-but-unconsumed rows
too and counts them. Sweeping those rows away makes its returned count smaller. Its
one caller discards the value (`src/services/general/auth.rs:632`), so nothing observable
changes — recorded because the next reader who decides to log that number needs to
know it means "rows this statement killed" and not "sessions that were usable".

#### Job three: expired reset codes, and why it changes no behaviour

`password_reset_codes` with `expires_at` older than the cutoff, consumed or not —
whatever killed a code, and whether anything did, past its expiry it is unusable.

**Checked, not assumed.** Every read of this table goes through `live_codes_for`
(`src/infrastructure/persistence/repositories/repository.rs:978`), which is `user_id = ?` AND `consumed_at IS NULL` AND
`expires_at > now`, and it is the filter on all three of
`charge_attempt_and_consume_match`'s statements — the candidate read, the guarded
redeem, and the attempt charge. An expired row is therefore already invisible to the
presentation path: it is not loaded, not compared, not charged, and cannot be
redeemed. Deleting it removes a row nothing was going to look at. The two remaining
reachable paths say the same thing from their own directions — a wrong or dead code is
`Presentation::Rejected` and the endpoint's response is empty either way (§10 of the
reset spec), and `forgot-password`'s throttle lives in Redis, not in a count of rows
on this table, so sweeping cannot refill somebody's quota.

**What it costs: the same kind of history, and one count that moves.**
`supersede_live_for_user` (`src/infrastructure/persistence/repositories/repository.rs:793`) deliberately carries no
`expires_at` arm, so like `revoke_all_for_user` it stamps expired-but-unconsumed rows
and counts them; sweeping those away makes its count smaller, and its one caller
discards the value (`src/services/general/auth.rs:321`). `attempts` — how many times somebody
mistyped a code — goes with the row, and nothing reads it either: §16 OQ 4 of the
reset spec keeps it away from clients on purpose.

**What is never deleted, in the predicate rather than in a promise.** A job's filter
is `settled_column < cutoff`, and in SQL a comparison against `NULL` is `NULL`, which
is not `TRUE` — so a pending notice (`delivered_at IS NULL`) and an undeliverable one
(`failed_at` set, `delivered_at` still null) are excluded by the shape of the test and
not by an extra clause somebody could drop. Neither is reachable at any age
(criterion 19). The one row this does delete that a reader might not expect is the
cosmetic double-marked row carrying *both* `delivered_at` and `failed_at`, which §7.2
creates on a lease overrun and which §8.3 treats as delivered everywhere — including
here, and including in step 1's count.

**No cross-instance lock, and that is relied on rather than overlooked (§9).** Every
job deletes rows that are already dead and that no reader can observe: a delivered
notice is never read again, and the two credential tables are read through predicates
that already exclude what is swept (see [`sweep_batch`](Self::sweep_batch)). Two
instances sweeping at once race to delete the same rows and the race is harmless —
`Repository::delete` reports a row somebody else removed as `false` and not as an
error (`src/infrastructure/persistence/repositories/repository.rs:514–515`), each `DELETE` is its own transaction, so there
is nothing to deadlock on and the cost is wasted work bounded by one batch
(criterion 21). *The condition under which a lock becomes necessary:* a job that is
**not** idempotent — one that sends, charges, or writes a file. That job takes a
Postgres advisory lock, not a leader election; an election is a membership protocol,
and this component has no membership.

> `let undeliverable = self.undeliverable_count().await?;`

Step 1, above the switch on purpose: the observation is not a deletion and is not
governed by the thing that governs deletions (§8.3).

> `if !worker.sweep_enabled {`

Step 2.

> `let retention = StdDuration::from_secs(`

Step 3. `u64::from` widens a `u32` losslessly and the product of the widest
`retention_days` and a day's seconds is nowhere near `u64::MAX`; `saturating_mul`
is written anyway so no line of this file can overflow (CLAUDE rule 1). A zero
window cannot arrive — `validate_worker` rejects it at boot, because it would make
a row eligible the instant it is written (§12).

### `async fn undeliverable_count(&self) -> Result<u64, AppError>`

Both arms are load-bearing. Without the second, the cosmetic row that carries both
markers — §7.2's lease overrun, a notice that *was* delivered — would be counted as
one that never arrived, and the WARN line that is supposed to mean "somebody was not
told" would mean "somebody was told twice".

`Repository::count` and nothing else: no raw SQL, no new repository method, and no
hand-written `is_deleted` test — `outbox_messages` has no soft-delete columns to
filter on, so D16 adds nothing here and `.include_deleted()` would say nothing
(CLAUDE rule 5).

### `async fn sweep_batch<E>(`

`settled_at` is the column that says the row is finished with — `delivered_at` for a
notice, `expires_at` for a credential — and it is both the filter and the sort key, so
"oldest first" is the same order in every job and a backlog is worked off from the
far end rather than from wherever the plan happened to start. The delete is
`hard = true` explicitly: none of the swept entities declares soft-delete columns, so
`false` would delete the row for real anyway (`Repository::delete`'s documented sharp
edge), and a sweep that reads as "soft delete" while issuing a `DELETE` is the wrong
thing for the next reader to find. No read here needs `.include_deleted()` for the
same reason: there are no soft-deleted rows on these tables to include.

#### The four ceilings, all named (§9)

1. **[`SWEEP_BATCH`] rows per table, per pass, per instance.** One pass is not a
   catch-up mechanism; consecutive passes are.
2. **One `DELETE` statement per row.** `delete_range` is `delete` in a loop
   (`src/infrastructure/persistence/repositories/repository.rs`), so a full batch is a full batch of round trips, not one
   statement.
3. **A sequential scan on `expires_at`**, which has **no index** on either credential
   table — `refresh_tokens` is indexed on `token_hash` and `user_id`,
   `password_reset_codes` on `user_id`, and neither migration laid down an index on
   the expiry. Every pass over those two tables reads the whole table to find its
   batch.
4. **The first production sweep works off a historical backlog at that pace, over
   hours** — every row ever written to these three tables that is past the retention
   window, in units of one batch per sweep interval. Gently, which is the point, but
   the backlog is not gone after one tick and an operator watching the table sizes
   should not expect it to be.

*The signal that a ceiling was reached:* a pass that fills its batch says so at INFO,
here (criterion 23). One such line is a backlog; consecutive passes saying so is the
trigger. *The upgrade:* a set-based delete — a single `DELETE … WHERE settled < cutoff`
bounded by a subquery, which is the right home for D32's declined generic
`delete_many` and which would retire ceilings 1 and 2 together — plus an `expires_at`
index migration for ceiling 3. Both are `src/infrastructure/persistence/`'s and `migrations/`'s, not this
file's, which is why this file does neither and names them instead.

> `let entity = E::default();`

The entity's own declared table name, so the log field cannot drift from the table
the statement ran against, and it is fixed text written in this repository (§14).

> `let found = u64::try_from(doomed.len()).unwrap_or(u64::MAX);`

`usize` to `u64`: lossless on every target this runs on, and the impossible arm
saturates *upward* so the "batch was full" signal below fires rather than hides —
the failure mode worth choosing when the branch cannot be taken anyway. `.unwrap()`
would be CLAUDE rule 1 on a loop that runs for the life of the process.

> `Ok(deleted)`

`deleted` and `found` differ only when another instance removed a row between this
pass's read and its delete, which is the harmless race `sweep`'s doc describes.

## `enum Tick`

A value rather than two nearly identical branch bodies: the spawn, the join and all four
outcome lines are the same for both, and the only thing that differs is the work inside the
task and the word in the log. [`name`](Self::name) is fixed text written in this repository,
which is what §14 requires of every field of every line this file writes.

## `fn stopping(shutdown: &watch::Receiver<bool>) -> bool`

Two conditions, and the second is not paranoia. The `watch` sender lives in `main` for the
life of the server, so a **closed** channel means the process that would have flipped the
flag is already gone — `realtime::socket::run` reads a closed channel the same way, for the
same reason. Reading it as "not shutting down" would leave this loop polling a database
that is on its way down.

**`borrow` and deliberately not `borrow_and_update`.** Marking the value seen here would
make the `changed()` arm of the loop's `select!` wait for a *second* flip that never comes:
the version this receiver compares against must stay behind the sender's, so the arm is
ready from the moment of the signal until the loop reads the flag and breaks. It also means
the check cannot miss a flip that lands between it and the `select!` — the arm is already
ready when the loop gets there.

Takes `&Receiver` rather than `&mut`: [`drain`](Worker::drain) runs inside a spawned task
holding a clone of the receiver, and a predicate that needed unique access could not be
called from both places (`tokio-1.53.1/src/sync/watch.rs:738` — `has_changed` takes `&self`
and is `Err` exactly when every sender has dropped).

## `const ZERO_PERIOD_FLOOR: StdDuration = StdDuration::from_secs(1);`

Deliberately **not** the setting's committed default. `config.rs` owns what a number means
when nobody chose one; this constant only exists so that a value which cannot legally exist
cannot take the process down, and picking a plausible-looking 5 or 3600 here would hide the
misconfiguration behind a number that looks deliberate.

## `fn tick_period(configured_secs: u64, setting: &'static str) -> StdDuration`

`tokio::time::interval` asserts on a zero period rather than returning an error
(`tokio-1.53.1/src/time/interval.rs:74`), and CLAUDE rule 1 binds this file — its exemption
is for tests and pre-bind startup code, and a loop that runs for the life of the process is
neither. `validate_worker` rejects a zero interval at boot (§12, criterion 30), so this is
a second check on the same value and it should never fire; it is here because the failure
it prevents is the worst one this component has. A panic on the first tick would end
delivery for the life of the process, before a single notice moved, and readiness would not
show it (§11).

The WARN is what makes the clamp honest: a `Settings` that reached this line was assembled
without `validate_worker`, and the operator reading the log needs the setting's name to
find it.

## `pub fn retry_delay(attempts: u32, base: StdDuration, max: StdDuration) -> StdDuration`

Pure, total, and **without jitter**: messages that fail together retry together, which at
this volume is a herd of a handful of rows. The upgrade, when a relay operator complains,
is a jitter term in this one function.

With the committed defaults — 30 s base, 1 h cap, 31 attempts — the delays are 30, 60,
120, 240, 480, 960 and 1920 s, then 3600 s twenty-three times: 86 610 s between the first
attempt and the last, a little over 24 hours. The rule of thumb for an operator reading a
queue during an incident is that eight attempts cover the first hour and every attempt
after that buys one more hour.

Every arithmetic step is checked, because this function's inputs are whatever the database
and a toml say (CLAUDE rule 1): the doubling is a `checked_pow`, the multiplication is a
`checked_mul`, and either overflowing means the delay is already past the cap, so both
saturate to `max` — `u32::MAX` attempts against an absurd base is `max`, not a panic. The
final `min` is what makes a `max` below `base` clamp the *first* delay too, which is the
reading `validate_worker` refuses to let a toml express.

`attempts = 0` cannot arise from a claim (the claim increments before the pass reads it)
and is defined as the base delay rather than left to underflow.

## `enum SendFailure`

A private enum rather than two nearly identical log statements: the two failures differ by
one clause and share the whole retry-or-bury decision after them. Its `Display` is the
only thing either line renders, and it cannot carry anything §14 forbids — see the impl.

## `impl fmt::Display for SendFailure`

### `fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result`

[`AppError`]'s `Display` is a format string in `src/core/settings/error.rs` whose only interpolation
is [`AppError::Notify`]'s `&'static str` channel — so a relay's own words, an address
or a rendered body have nowhere to travel through this line, by the type rather than
by care taken here (D54). The timeout arm has no error value at all.

## `fn instant_after(`

The single place this file does instant arithmetic, and it is checked twice: once
converting the `std` span into a `chrono` one (which is fallible above `i64::MAX`
milliseconds), and once adding it (which is fallible near the ends of the representable
range). `chrono::Duration`'s `Add` panics on overflow, and CLAUDE rule 1 binds every line
here, so neither step may use the operator.

`what` names the computation for the log an operator reads through the error's source
chain, and is a literal at every call site — the fault's text is fixed text in this
repository (§14).

## `fn instant_before(`

[`instant_after`]'s mirror, and the sweep's only arithmetic on an instant: the retention
cutoff. It is checked in both of the same two places for the same two reasons —
`chrono::Duration`'s `Sub` panics on overflow exactly as its `Add` does, and CLAUDE rule 1
binds every line here.

Written out rather than expressed as `instant_after(now, −span)`: `StdDuration` has no
sign, so negating it would mean a `chrono::Duration` in this function's signature and a
caller free to pass a positive one, which would make a function named "before" move an
instant forward.

## `fn internal_fault(stage: &str, detail: &str) -> AppError`

[`AppError::Database`]'s `Display` is opaque ("database error"), so the detail below
reaches an operator through [`AppError::source_chain`] and never a response body
(security.md §11). Both arguments are literals at every call site, so the whole string is
fixed text written in this repository (§14).

## `mod tests;`

### `fn the_delay_doubles_from_the_base_and_stops_at_the_cap()`

The eighth row is the one that matters most: 30 × 2^7 is 3840, which is past the cap,
so the eighth attempt waits 3600 s and not 3840 — that is where §8.1's "eight attempts
cover the first hour" comes from.

### `fn absurd_attempt_counts_saturate_at_the_cap()`

Two different overflows are covered here, and both have to land on `max`: past 32
doublings `2^n` no longer fits a `u32` at all, and long before that the multiplication
leaves `Duration`'s range. A message cannot reach these counts under any committed
budget — the point is that the function is total for whatever the column holds, since
its input crosses the boundary from the database (CLAUDE rule 1).

### `fn a_zero_attempt_count_waits_the_base_delay()`

A claim increments before the pass reads the count, so no claimed row reaches
`retry_delay` with zero; the function is still total, and `attempts − 1` saturating at
zero makes the answer the base delay — the most conservative of the schedule rather
than the longest.

### `fn the_committed_budget_spans_a_little_over_twenty_four_hours()`

Thirty delays and not thirty-one: the last attempt's failure buries the message rather
than scheduling anything.

### `fn an_unrepresentable_instant_is_an_error_value_and_never_a_panic()`

`chrono::Duration`'s `Add` would panic here, which is why no line in this file uses
it.

### `fn the_retention_cutoff_is_the_window_before_the_pass()`

The whole of the sweep's time-dependence is this one subtraction: every job's filter
is `settled_column < cutoff`, so a cutoff that is off by a day is a retention window
that is off by a day on all three tables at once.

### `fn an_unrepresentable_cutoff_is_an_error_value_and_never_a_panic()`

`chrono::Duration`'s `Sub` would panic here, which is why the sweep does not use it.

### `fn the_undeliverable_count_is_not_a_deletion()`

The number chooses the log line: a pass that deleted nothing must reach the DEBUG
"found nothing" arm, and a standing undeliverable count — which is *always* non-zero
once a single notice has been buried, for as long as the operator leaves it — must not
drag every idle pass into logging at INFO that it deleted something.

### `fn a_send_failure_renders_as_fixed_text_on_both_arms()`

The assertion that matters is the negative one: the rendered line contains neither an
address nor a body, because there is no variant of [`AppError`] through which one
could arrive. Criterion 17's sentinel test drives the real paths; this pins the piece
of text those lines are built from.

### `fn a_flipped_flag_and_a_closed_channel_are_both_a_shutdown()`

The second is the one worth a test. The `watch` sender lives in `main` for the life of
the server, so a receiver that finds it gone is a receiver in a process on its way out;
reading that as "carry on" would leave the loop polling a database that is going away,
and the value it would read is still `false`, which is why the closed case cannot be
covered by the flag alone.

### `fn reading_the_flag_leaves_the_change_notification_for_the_select_arm()`

[`stopping`] uses `borrow`, not `borrow_and_update`, and this is what that distinction
buys: after a flip the receiver still reports a change pending, so the `changed()` arm
is ready the moment the loop reaches it. Swap in `borrow_and_update` and this fails —
and in production the loop would sleep through a signal that arrived between its check
and its `select!`, waking only on the next tick.

### `fn a_configured_interval_is_used_as_it_is_and_a_zero_is_floored()`

`tokio::time::interval` panics on a zero period
(`tokio-1.53.1/src/time/interval.rs:74`), and that panic would land on the loop's own
task before a single notice moved: delivery would be over for the life of the process,
and §11 keeps the worker out of readiness, so the one line to say so would be its
watcher's ERROR in `main.rs` (`watch_loop`, D112). `validate_worker`
rejects the value at boot; this is the second check, for a `Settings` assembled without
it.
