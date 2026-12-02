# `src/core/extensions/password.rs`

Argon2id throughout (D12, security.md §3): the cost parameters arrive as raw numbers
rather than a config type, so this module names nothing above it (technical-spec §7).
Hashing and verification both run on the blocking pool, through `run_under`, because
Argon2 is CPU-bound and would otherwise stall the runtime under concurrent sign-in
(**\[HARD\]** CLAUDE rule 11, code-style §6), and at most one per core runs at once
(D105). The stored form is the PHC string, which carries its own parameters so the cost
can rise later without a schema change or a flag day (technical-spec §7, decision 1).

Nothing here logs a password or a hash (security.md §2): the functions take and return
plain values and emit no `tracing` events, and the only diagnostic that ever leaves —
an internal hashing fault's cause — is either the argon2 library's own description of the
failure *kind* or a fixed text written in this file. Neither carries the submitted password
or the hash bytes.

## `static HASH_PERMITS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(hash_permits()));`

The bound (D105; spec 2026-11-22-resource-bounds, technical-spec §5). Every hash and every
verification this process computes holds one of these permits from before its blocking task
starts until that task returns, so no more than `hash_permits()` of them run at once. Before
the bound, each concurrent sign-in or registration started a blocking thread of its own, and
tokio allows 512 of those.

It is one static for the whole process, and it is private to this file. Nothing outside can
add permits to it or close it, and no two owners can each build their own, as they could a
semaphore kept on the service or in the application state.

**The ceiling.** The most memory that hashing holds is the permits times the cost each hash is
computed at. At the committed cost, 19456 KiB is 19 MiB a hash, so 8 cores is 152 MiB.
Unbounded, it was 512 threads times 19 MiB, about 9.5 GiB.

**The condition on it.** That figure is exact only while every stored hash was made at the
current cost. A new hash is computed at the configured cost, but a verification is computed at
the parameters inside the stored hash. After the cost is lowered, a sign-in against an older
hash still holds the older, larger amount, and the ceiling is the permits times the largest
cost still stored.

**What a caller sees.** Nothing new on the wire. The bound equals the core count, so a hash
that waits is one that would have been time-sliced against the others anyway. How long a caller
can wait is under `acquire`.

The size is read once, when the static is first used. That is the dummy hash that
`AuthService::new` builds at boot, before the server listens. The bound does not follow a
later change to the cores the process may use. `Semaphore::new` panics above `usize::MAX >> 3`
permits. A core count cannot reach that, so nothing clamps it.

Why there is no setting, and when to add one, is the `ponytail:` comment on the static, which
stays in the source (D98).

## `fn hash_permits() -> usize`

`std::thread::available_parallelism()` honours the process's CPU affinity and a cgroup CPU
quota, so the count is the cores this process may use and not the cores of the machine. A
container with no CPU quota sees the host's cores: on a host with many cores and little
memory, the ceiling is the host's cores times the cost. When the count cannot be read the
bound is one, the smallest there is, and never none.

## `pub struct HashPermit(SemaphorePermit<'static>);`

A place in the hashing queue that a caller can take before the work that will need it. The
field is private, so outside this file a `HashPermit` comes from `acquire` and nowhere else:
nothing can make one up, and nothing can reach the semaphore through one.

It holds a permit borrowed from the static. A permit of a `'static` semaphore is
`SemaphorePermit<'static>`, which is `Send`, so it can be held across a caller's awaits and
moved into the blocking task. The owned form (`Arc<Semaphore>` and `OwnedSemaphorePermit`) was
the fallback, and it was not needed.

Dropping a permit that was never hashed on gives the place back at once. No memory is in use
then.

**The rule a caller keeps.** Nothing waits for a permit while it holds a database connection
or an open transaction. A wait lasts as long as the hashes ahead of it, and a connection held
through that wait is one the pool cannot lend to anyone else. The free `hash_password` and
`verify_password` wait for a permit, so they are for a caller that holds neither: registration
hashes before any database access, and sign-in has given its connection back before it
verifies. A caller that will hash inside a transaction takes its permit with
`HashPermit::acquire` before it opens the transaction, hashes on that permit with the permit's
own `hash_password`, and takes no second one. The reset is the one caller that hashes inside a
transaction (`AuthService::reset_within`), so it is the one this binds.

The rule runs one way. A caller that keeps it has its permit first, and does then wait for a
connection while it holds the permit. With every caller keeping it, nothing waits for a permit
while it holds a connection, so the two waits cannot form a cycle.

## `impl HashPermit`

### `pub async fn acquire() -> Result<Self, AppError>`

The wait has no deadline of its own. The caller's request has one: a request that waits past
`server.request_timeout_secs` is answered by the timeout layer's 408, and it never hashes.
tokio's queue is first come, first served, and the wait is cancel-safe: a caller dropped while
it waits leaves the queue and takes nothing.

> `.map_err(|_| internal_fault("hashing permit", "the semaphore is closed"))`

Only a closed semaphore fails an acquire, and nothing closes this one. The error is mapped all
the same, to a fixed text, and never unwrapped (**\[HARD\]** CLAUDE rule 1).

### `pub async fn hash_password(`

The form for a caller that already holds its permit. It goes straight to `run_under` and
**takes no second permit**. With one core there is one permit, and a second acquire here would
wait for the permit its own caller holds, for ever. On more cores the same mistake passes
every test that does not hold the other permits, which is why the bound's test holds them
(phase 2, below).

There is no handed-permit form of verification, because nothing verifies inside a
transaction.

> `let salt = SaltString::generate(&mut OsRng);`

A fresh CSPRNG salt per hash; the PHC string embeds it (security.md §3).

## `async fn run_under<T, F>(permit: HashPermit, work: F) -> Result<T, AppError>`

The file's one `spawn_blocking` and its one join. Argon2 is CPU-bound and would otherwise
stall every other task on the worker thread it lands on (**\[HARD\]** CLAUDE rule 11,
code-style §6). The permit is an argument, so no hash starts without one: it is acquired
before the task is started, and never inside it.

**The permit is the task's and not the caller's.** A blocking task cannot be stopped once it
has started. A caller that is dropped while it awaits, because its request timed out or its
client went away, leaves the hash running to its end with its memory in use. The permit
counts that memory, so it stays with the task. Held by the awaiting future, it would be given
back the moment the caller was dropped, and the next hash would start while this one was
still running.

> `let HashPermit(_held) = permit;`

This line moves the permit into the closure, which drops it when `work` has returned or
unwound, after the hash has freed its memory. The binding has to be a name. A bare `_` binds
nothing, so the closure would not capture the permit, and it would stay behind with the
caller: the bound's test then fails in its third phase. Binding the field by name is also what
reads it, and the compiler reports a field that nothing reads.

## `pub async fn hash_password(`

`HashPermit::acquire`, then that permit's `hash_password`: the call waits for its place and
then hashes on it. It is for a caller that holds no connection and no open transaction (the
rule under `HashPermit`). The salt is drawn per call from the OS CSPRNG and embedded in
the returned PHC string (`$argon2id$v=19$m=...,t=...,p=...$salt$hash`), so the stored
value carries its own parameters and the cost can be raised later without a schema
change (technical-spec §7, decision 1). Inputs are owned because the blocking task
requires `'static` data.

## `pub async fn verify_password(password: String, phc: String) -> Result<bool, AppError>`

Acquires a permit and goes through `run_under`, as [`hash_password`] does.
Verification uses the library's constant-time comparison and the cost parameters
embedded in `phc`, never a raw `==` on hash bytes (security.md §3). Inputs are owned
because the blocking task requires `'static` data.

Returns `Ok(true)` when the password matches and `Ok(false)` when it does not — a wrong
password is an answer, not an error.

> `match Argon2::default().verify_password(password.as_bytes(), &parsed) {`

`Argon2::default()` is correct here: `verify_password` re-derives with the cost
parameters carried in `parsed`, not with any configured on the verifier.

> `Err(Argon2HashError::Password) => Ok(false),`

The one non-error failure: the password simply did not match.

> `Err(err) => Err(internal_fault("verification", err)),`

Anything else — an unsupported algorithm in the stored hash, a crypto fault —
is a server fault, not a rejected credential.

## `pub struct DummyHash`

A sign-in whose email resolves to no live account must still spend one Argon2id
verification before returning `INVALID_CREDENTIALS`, or the identical error bodies are
undone by a stopwatch (technical-spec §7, decision 4). The hash is built **once, at
construction, from the same cost parameters real hashes use**, so it tracks a cost
change automatically and [`verify`](Self::verify) then does exactly one verification —
matching the single verification a real sign-in performs. Building it fresh on each call
would instead do a hash *and* a verify, roughly twice the work, which would make the
unknown-email path measurably slower and reopen the very oracle this closes.

## `const DUMMY_INPUT: &str = "dummy-input-for-constant-time-login-not-a-secret";`

Not a credential and not a secret: it authenticates nobody and is no user's password.
Its only job is to give [`DummyHash::new`] a well-formed input so the resulting PHC is
structurally a real Argon2id hash at the configured cost, against which the
unknown-email path burns exactly one verification's worth of CPU (technical-spec §7,
decision 4).

## `impl DummyHash`

### `pub async fn new(memory_kib: u32, iterations: u32, parallelism: u32) -> Result<Self, AppError>`

Call this at service construction (boot) and hold the result: it performs one real
Argon2id hash, so it is not free, and rebuilding it per request would defeat the
timing parity it exists to provide.

### `pub async fn verify(&self, attempted_password: String) -> Result<(), AppError>`

The comparison result is intentionally not returned: the unknown-email path returns
`INVALID_CREDENTIALS` regardless, and the only guarantee that matters is that the
KDF actually ran, at the configured cost, before the caller answers (technical-spec
§7, decision 4). Returning `()` rather than the boolean makes it impossible for a
caller to branch on a comparison that has no meaning. Runs on the blocking pool
through [`verify_password`], so it takes one permit from the same queue as a real
verification, and the two branches of a failed sign-in wait alike (D105).

## `impl fmt::Debug for DummyHash`

The held value is structurally a password hash. It hashes only a public constant and so
leaks nothing about any user, but security.md §2's "never log a password hash" is
honoured mechanically rather than by argument: a redacting `Debug` lets a containing
type derive `Debug` without ever printing the PHC.

## `fn internal_fault(stage: &str, err: impl fmt::Display) -> AppError`

Mirrors `redis/operations.rs::url_rejected` and `notifications/email/mail.rs::transport_rejected`: a
hashing fault is a server defect, not a rejected credential, so it is **not** mapped to
`InvalidCredentials` and never becomes a client-facing auth code. [`AppError::Database`]'s
`Display` is opaque ("database error"), so the detail below reaches the log through the
source chain and never the response body (technical-spec §7, security.md §11).

Including the argon2 error text is safe: `argon2::Error` and `password_hash::Error`
describe the *kind* of failure (bad parameters, a malformed stored hash), never the
submitted password or the hash bytes — so this logs the shape of the fault, not a
credential (security.md §2). A join error's text is not safe in that way, because it quotes
a panic's message, so `join_fault` passes a fixed text in its place (D107, below).

## `fn join_fault(err: tokio::task::JoinError) -> AppError`

What `run_under` maps its join's error through. Neither failure should happen. The closures
take no `unwrap`. A blocking task that has started cannot be cancelled, and nothing aborts
this one before it starts, because `run_under` awaits the handle where it makes it: a
cancelled join can only mean the runtime is being torn down and the task never ran. A join
failure is a server fault all the same, and never a silent success.

**The text is one of two fixed ones** (D107; spec 2026-11-22-resource-bounds, technical-spec
§9): `the task panicked; its message is not recorded`, or `the task was cancelled`.
`internal_fault` puts its own words before it, as it does for every stage.

**Why the join error is not formatted.** tokio quotes a panic's message in a join error's
`Display` and in its `Debug`, whenever the payload is a string
(`tokio-1.53.1/src/runtime/task/error.rs:135-167`). A panic message is arbitrary text from
arbitrary depth, and the closure that would be panicking here holds a password. Before D107
the join error itself was handed to `internal_fault`, which formats what it is given, and
the renderer logs an error's source chain in the `source` field of `request failed`. So a
hashing task's panic message was written to the log, where security.md §2 wants the shape of
a failure and not its contents. It reached no response.

> `let cause = if err.is_panic() {`

Whether the task panicked is the one thing read from the join error, as in the worker's loop
(`src/utilities/workflows/worker.rs`). The error is then dropped, and neither its `Display`
nor its `Debug` is ever rendered.

**What does not change.** The variant, and with it the answer: 500, code `INTERNAL`, message
`database error`. A hashing fault is not the database's. D80 left that label standing and
D107 does too (resource-bounds technical-spec §13.19). `AppError::Internal` at this site is
that spec's §18 Q7, not built.

**What this does not close.** No panic hook is installed, so Rust's default one still prints
a panic's message and location to standard error, and the collector ships that stream
(`observability/collector.yaml`). The service's own lines no longer carry a hashing task's
panic message. The log store can still receive it. A hook is edge-hardening's §18 Q4, not
built.

## `mod tests;`

### `const TEST_MEMORY_KIB: u32 = 8;`

Argon2's floor (`MIN_M_COST` is 8 KiB, one lane): the smallest valid cost, chosen so
the suite exercises the real KDF without the production memory cost slowing it down.

### `const A_DEADLINE: Duration = Duration::from_secs(10);`

Every wait the bound's test makes is under this deadline or a shorter one, so a tree that leaks
a permit, or takes one twice, fails in ten seconds where it would otherwise hang the binary.
A correct tree needs milliseconds, or as long as another test in the binary holds permits.

### `const A_SHORT_WAIT: Duration = Duration::from_millis(100);`

Phase 2 gives each free function this long, and each must still be waiting when it ends. A
timeout that must elapse cannot flake towards failure on a slow machine. It could pass wrongly
only if an unbounded hash at 8 KiB took longer than this.

### `const THE_WINDOW: Duration = Duration::from_secs(1);`

Phase 3's "every permit stays out of reach" would pass for the wrong reason if something else
held a permit for the whole window. Within the test nothing can, because the phases run in
sequence. An ordinary hash at 8 KiB lasts milliseconds, and tokio's queue is first come,
first served: the waiter at its head is handed every permit that is released, so later
arrivals cannot keep it out. What is left is another test that holds permits on purpose. One
does: the reset's test (`tests/services/general/auth.rs`,
`a_reset_takes_its_permit_before_its_transaction_and_needs_no_second`). It holds every permit
for about 150 ms and then for one hash at 8 KiB, which is under a quarter of this window, and
a change to any of those figures keeps that ratio (resource-bounds technical-spec §11).

While the window lasts, every other hash in the library's test binary waits with it. Those
are this file's other tests and the ones that build an `AuthService`
(`tests/services/general/auth.rs`). One of them reads a clock: the reset's test, whose waits
are written with this window in mind. Its taking of the permits starts over until a 30-second
deadline, and its last phase gives a permit ten seconds to come back. So the wait fails none
of them.

### `async fn hashing_produces_an_argon2id_phc_string_with_a_per_hash_salt()`

> `assert_ne!(phc_a, phc_b, "the salt must be drawn per hash, not fixed");`

A per-hash CSPRNG salt means the same password hashes to two different strings.

> `assert_ne!(phc_a, "same");`

The stored form is never the plaintext.

### `async fn a_malformed_stored_hash_is_an_internal_error_not_a_wrong_password()`

> `let result = verify_password("whatever".to_owned(), "not-a-phc-string".to_owned()).await;`

A corrupt hash column is a server fault (500-class), never a silent `Ok(false)`
that would read as "wrong password" (technical-spec §7).

### `async fn the_dummy_hash_runs_a_real_verification_and_never_matches()`

> `assert!(`

Not a no-op: it holds a well-formed argon2id PHC at the given cost, so a
verification against it does the same KDF work a real verify does.

> `let matches = verify_password("an-arbitrary-attempt".to_owned(), dummy.phc.clone())`

An arbitrary attempt performs a real verification and comes back a definite
non-match — proof the path is not short-circuited to a constant answer.

> `dummy`

The public primitive completes its one verification without erroring.

### `async fn the_dummy_hash_embeds_the_configured_cost_so_it_tracks_a_change()`

> `let dummy = DummyHash::new(16, 3, 1)`

Cost parity is the whole point: the dummy verify must cost the same as a real
one, which means the dummy PHC's embedded parameters must equal the configured
Argon2 cost (technical-spec §7). Deriving it from the same numbers at
construction is what makes that hold without a hand-maintained constant PHC.

### `fn the_dummy_hash_debug_redacts_the_held_phc()`

> `let dummy = DummyHash {`

security.md §2: never log a password hash. The redacting Debug is what lets a
containing service derive Debug without leaking the PHC.

### `async fn at_most_one_hash_per_core_runs_at_once_and_its_task_keeps_the_permit()`

The bound's test (resource-bounds technical-spec §11). It is one function in three phases,
because the phases share the static with each other and with every other test in the binary
that hashes, and in sequence none of them can be the reason another passes. It reaches the
static, `hash_permits`, `run_under` and the permit's private field through `use super::*`
(D99). It is sound for a permit count of one. Rejected as observables: elapsed time, resident
memory, and "a burst completes".

> `let callers: Vec<_> = (0..2 * bound)`

**Phase 1, the count.** Twice as many closures as there are permits go through `run_under` at
once, each on a permit from `HashPermit::acquire`. Each adds one to a shared counter, records
the peak, sleeps 50 ms and subtracts one. **Observable: the peak number of closures running
at once, counted by the closures themselves.** A closure subtracts before it returns and its
permit is dropped after it returns, so in a correct tree the peak cannot pass the bound,
whatever else in the binary is hashing. With `run_under` dropping its permit before it starts
the task, the peak is every closure.

> `let mut held = timeout(A_DEADLINE, HASH_PERMITS.acquire_many(every))`

**Phase 2, the public functions are behind the bound, and a handed permit is enough.** The
test takes every permit in one request. `hash_password` and then `verify_password` each get
`A_SHORT_WAIT`, and each must still be waiting when it ends. **Observable: whether a call
completes while the test holds every permit, and whether one completes on a permit it was
handed while the test holds every other.** The two waits also pin the size. The static has at
least `hash_permits()` permits, because the request for that many completed, and it has no
more, because nothing was left for the two calls.

> `let handed = HashPermit(held.split(1).expect("the test holds at least one permit"));`

One permit is split off what the test holds and wrapped through the private field. The hash on
it must complete while the test still holds the rest. This is the rule that a handed permit
takes no second one: with a second acquire inside `HashPermit::hash_password`, the call below
this line runs into its deadline.

> `drop(held);`

Released, both free functions complete, each under the deadline.

> `let caller = tokio::spawn(async move {`

**Phase 3, the permit outlives its caller.** A `run_under` call is spawned whose closure says
that it has started and then blocks. The caller is aborted, and the test waits until it is
gone. Every permit must then stay out of reach for the whole of `THE_WINDOW`, because the
abandoned task still holds one. **Observable: whether every permit can be had while an
abandoned call's task is still running.** The closure is then released, and the whole set is
had. With the permit kept by the awaiting future and not moved into the closure, phases 1 and
2 pass and this phase fails: the abort gives the permit back while the closure is still
blocked.

> `let _ = released.recv();`

The receive also ends when its sender is dropped. A failing assertion drops the sender as the
test unwinds, so it cannot leave a permit held for the rest of the binary.

### `async fn a_failed_hashing_task_is_a_fixed_text_and_never_the_panics_message()`

The join test (D107; resource-bounds technical-spec §11). It calls `join_fault` itself,
reached through `use super::*` (D99), on two real join errors, and reads what comes back
through `everything_rendered`: the error's `Display`, its `Debug`, and every error beneath
it, which is more than the renderer logs of it. That helper is a copy of the one in
`tests/infrastructure/persistence/context/pool.rs`, which is private to its module. The test
takes no permit and makes no wait that the tree decides, so it needs no deadline, and it
neither delays the bound's test nor waits on it.

It pins the mapping function and not its call site: nothing here makes `run_under` join a
task that panics. That `run_under` maps its join through `join_fault` is read from the
source (resource-bounds spec, criterion 23).

> `std::panic::resume_unwind(Box::new(A_PANIC_MESSAGE.to_owned()))`

The blocking task unwinds with the sentinel as its payload, a `String`, which is what a
formatted panic message is. `resume_unwind` was chosen over the panic macro, which `tests/`
allows. It does not call the panic hook, so nothing is printed to standard error, and when
the test fails the only sentinel in its output is the one in the returned error. tokio builds
the join error from the payload either way, and the first assertion checks that it quotes it.

> `let never_finishes = tokio::spawn(std::future::pending::<()>());`

The cancelled half. A blocking task cannot be aborted once it has started, so this join
error comes from an async task that never finishes, aborted. It is the same type either way,
and `is_panic()` is all `join_fault` reads of it.

> `displayed.contains(A_PANIC_MESSAGE) && debugged.contains(A_PANIC_MESSAGE),`

Asserted first, on the join error's own two renderings, which are taken before `join_fault`
consumes it. Without this the test would pass against a tokio that quoted nothing, and would
prove nothing.

> `!from_the_panic.contains(A_PANIC_MESSAGE),`

The assertion the fix is for. With `join_fault` formatting the join error again, the test
fails here, and its message prints the chain with the sentinel in it.
