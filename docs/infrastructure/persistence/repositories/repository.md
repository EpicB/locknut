# `src/infrastructure/persistence/repositories/repository.rs`

One [`Repository<E, C>`] body serves every entity and every connection kind. `E` is
the entity; `C` is the thing statements run against, and it is generic precisely so
that the same code runs against a pooled [`DatabaseConnection`] in production and a
borrowed [`sea_orm::DatabaseTransaction`] inside a [`UnitOfWork`] — the property
`testing.md` and D14 name, where the code exercised in a rolled-back transaction is
the *same* code, not the other arm of a `match` (technical-spec §6, §12 decision 1).

Two invariants live in this file and nowhere above it, which is what makes them
unbypassable rather than conventional:

- **Soft-delete filtering is unconditional** (D16, CLAUDE rule 5). Every read —
  [`get_single`](Repository::get_single), [`get_list`](Repository::get_list),
  [`get_data_table`](Repository::get_data_table), [`any`](Repository::any),
  [`count`](Repository::count) — routes through [`Repository::filtered_select`],
  which adds `is_deleted = false` whenever the entity soft-deletes and the caller has
  not asked for deleted rows. The predicate is added *here*, by the repository, so a
  service cannot forget it and `QueryOptions` cannot express its absence except
  through the one greppable [`QueryOptions::include_deleted`] escape hatch. The C#
  `GetSingle` and `Any` skip this filter; reproducing that gap is the bug D16 exists
  to prevent, so we do not.

- **Audit stamping is automatic** (CLAUDE rule 6). [`add`](Repository::add) stamps
  `created_on` / `created_by`, [`update`](Repository::update) stamps `updated_on` /
  `updated_by`, both from the [`SessionContext`] the repository was constructed with.
  An unauthenticated session stamps an empty author and the write still succeeds — it
  is never a panic and never a placeholder like `"system"` (technical-spec §8).

Neither invariant uses reflection. Which columns to filter and stamp comes from the
total, defaulted hooks on [`RepositoryEntity`], resolved at compile time — the
replacement for the reference's per-call `typeof(T).GetInterface(...)` (D14).

[`QueryOptions`]: crate::infrastructure::persistence::repositories::query::QueryOptions

## `pub struct Repository<E: RepositoryEntity, C: ConnectionTrait = DatabaseConnection>`

=== Box 1: the type, its bounds, and the factory ==============================

Constructed through [`RepositoryFactory::repository`] (pooled) or
[`UnitOfWork::repository`] (transactional), never by naming a connection type at a
call site — that is what keeps a service from ever holding a [`DatabaseConnection`]
(code-style §7 \[HARD\], CLAUDE rule 7). The `session` is carried so audit stamping
has an author; the [`PhantomData`] pins `E` without storing one.

`C` defaults to [`DatabaseConnection`] so the common, pooled case writes as
`Repository<E>`. Both [`DatabaseConnection`] and [`DatabaseExecutor`](sea_orm::DatabaseExecutor) implement
[`ConnectionTrait`], so one instantiation covers the pool and another covers the
transaction, with a single method body between them.

### `pub(in crate::infrastructure::persistence) connection: C,`

**Visible within `crate::infrastructure::persistence` and no further** (`pub(in crate::infrastructure::persistence)`). It was private
to this file until a per-entity sibling needed it: `src/infrastructure/persistence/repositories/outbox.rs` holds the
`outbox_message` claim as an inherent method on [`Repository`], which has to issue its
own guarded statement and so has to name this field (D66, spec
2026-09-21-background-task-runner §6). Who may reach it, exactly: this file, and any
other file under `src/infrastructure/persistence/`. Who still cannot: **everything else, and in particular
every service** — `src/services/` is outside `crate::infrastructure::persistence`, so a service that names this
field does not compile, and CLAUDE rule 7 and code-style §7 \[HARD\] keep being
enforced by the compiler rather than by review. The widening is deliberate and its
residue is stated in §19 risk 7: any future file under `src/infrastructure/persistence/` can reach it, which
is the intent, and `src/infrastructure/persistence/` has one owner.

### `pub(in crate::infrastructure::persistence) session: SessionContext,`

**Visible within `crate::infrastructure::persistence` and no further**, as `connection` above
is. It was private to this file until a per-entity sibling needed it:
`src/infrastructure/persistence/repositories/user.rs` holds
[`bump_session_version`](Repository::bump_session_version), which stamps `updated_by` from the
session's actor and so has to read this field (spec 2026-11-23-session-revocation, Amendment 1).
D66's argument for `connection` carries over unchanged: services are outside
`crate::infrastructure::persistence`, so a service that names either field does not build, and
CLAUDE rules 6 and 7 still hold by the compiler.

## `impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C>`

### `pub fn new(connection: C, session: SessionContext) -> Self`

Not called directly by services: [`RepositoryFactory::repository`] and
[`UnitOfWork::repository`] are the two production paths, and they exist so that
nothing outside `persistence/` names a connection type (code-style §7).

## `pub struct RepositoryFactory`

A single [`DatabaseConnection`] is a pool handle and cheap to clone, so each
[`repository`](Self::repository) call clones it into a fresh, owning
[`Repository`]. The factory is the seam that reconciles per-request identity with
D15's start-of-day service registry: a service holds the factory (not a connection,
not a repository) and calls `factory.repository::<E>(&session)` per operation, so
the author stamped is the request's, not the boot session's (technical-spec §6).

## `impl RepositoryFactory`

### `pub fn repository<E: RepositoryEntity>(`

The returned repository owns its (cloned) pool handle and has no lifetime, so a
service can hold the result across `await` points without borrowing the factory.

### `pub async fn begin_transaction(&self) -> Result<UnitOfWork, AppError>`

`begin_transaction` lives here rather than on [`UnitOfWork`] so that opening one
still goes through the only holder of the pool, and nothing outside `persistence/` ever
touches a [`DatabaseConnection`] to start it (technical-spec §9).

## `impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C>`

=== Box 2: reads returning models, and the shared select helpers ==============

### `fn filtered_select(&self, opts: &QueryOptions<E>) -> Select<E>`

The soft-delete filter is added here, unconditionally, whenever the entity
declares [`RepositoryEntity::soft_delete_columns`] and the caller has not set
[`QueryOptions::include_deleted`]. Because every read builds on this one helper,
there is exactly one place the predicate can be dropped, and dropping it takes
the greppable `include_deleted()` call — never an accident (CLAUDE rule 5).

Ordering and paging are deliberately *not* applied here, so the same helper backs
both the page fetch and the `COUNT(*)` of [`get_data_table`](Self::get_data_table),
which must count the unpaginated set.

> `for relation in opts.joins() {`

Joins let a related table be filtered on or projected through `*_as` reads.
Inner, because a filter or projection over a related row needs that row to
exist; typed eager loading of the related model is out of scope (query.rs).

> `if !opts.includes_deleted()`

D16: exclude soft-deleted rows unless the entity does not soft-delete at all,
or the caller explicitly opted in. This is the whole reason the ORM was
adopted over the C# original, which filtered here but not in `GetSingle`/`Any`.

### `fn ordered_select(&self, opts: &QueryOptions<E>) -> Select<E>`

Sort columns arrive already resolved through the per-entity allowlist
([`QueryOptions::order_by_key`]); no client string reaches SQL here (security §6).

### `fn paged_select(&self, opts: &QueryOptions<E>) -> Select<E>`

The limit is already clamped to [`crate::infrastructure::persistence::MAX_PAGE_SIZE`] at the point the
builder recorded it; a `None` offset or limit is a no-op.

### `pub async fn get_single(`

Filters soft-deleted rows by default — **the C# `GetSingle` does not** (D16).
Ordering from `opts` decides which row is "first"; paging is irrelevant to a
single-row fetch and a `LIMIT 1` is applied regardless.

### `pub async fn get_list(`

Filters soft-deleted rows by default (D16).

## `impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C>`

=== Box 3: projected reads ====================================================

### `pub async fn get_single_as<T>(`

`T` shapes the deserialization, **not** the `SELECT` list. [`Select::into_model`]
leaves the statement untouched, so this emits the same query as
[`get_single`](Self::get_single) — every column of `E`, named explicitly — and
[`FromQueryResult`] then picks `T`'s fields out of the returned row **by column
name**. This method cannot narrow what crosses the wire, and nothing else on the
current repository surface can either; [`get_list_as`](Self::get_list_as) carries
the full reasoning and names the sea-orm call that would. Soft-delete filtering is
applied exactly as in [`get_single`](Self::get_single) (D16).

### `pub async fn get_list_as<T>(&self, opts: impl Into<QueryOptions<E>>) -> Result<Vec<T>, AppError>`

As [`get_list`](Self::get_list), but each row is decoded into `T` instead of
`E::Model`. Soft-delete filtering, ordering, and paging are unchanged (D16).

**`T` shapes the deserialization, not the `SELECT` list.** The word "projection"
invites the opposite reading, so state it plainly: [`Select::into_model`] swaps
only the type rows are decoded into and leaves the statement alone. The query is
the same one [`get_list`](Self::get_list) emits — every column of `E`, named
explicitly — and [`FromQueryResult`] then picks `T`'s fields out of the returned
row **by column name**, ignoring the rest. So the full row still crosses the wire.
The same is true of [`get_single_as`](Self::get_single_as). Reaching for either to
make a wide table cheaper to read buys nothing; what it buys is not materializing
a `Model` and not writing the conversion off it.

**Narrowing the emitted columns is not reachable through this repository.** sea-orm
can do it — [`Select::into_partial_model`] against a `DerivePartialModel` target —
but that call requires `T: PartialModelTrait` where this one takes
`T: FromQueryResult`, and [`QueryOptions`] has no column-selection capability at
all. No combination of the current surface produces a narrower `SELECT`, so there
is nothing to find by looking harder: adding one is a new repository capability
(a `QueryOptions` addition plus a second bound here), not a call-site change.

## `impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C>`

=== Box 4: get_data_table, any, count =========================================

### `pub async fn get_data_table<T>(`

Two statements: a `COUNT(*)` over the filtered, **unpaginated** query, then the
page itself. `total_count` therefore reports matches, not rows returned, which is
what a pager needs. Both statements share [`filtered_select`](Self::filtered_select),
so the count excludes soft-deleted rows for the same reason the page does (D16).

> `let total_count = self.filtered_select(&opts).count(&self.connection).await?;`

Count first, over the filtered set with no `OFFSET`/`LIMIT`: `total_count` is
matches, not the size of the returned page (technical-spec §7).

### `pub async fn any(&self, opts: impl Into<QueryOptions<E>>) -> Result<bool, AppError>`

Filters soft-deleted rows by default — **the C# `Any` does not** (D16). A soft-
deleted row is not a match unless [`QueryOptions::include_deleted`] is set.
Implemented as a `LIMIT 1` fetch rather than a `COUNT`, which is the cheaper
question ("does one exist?") and needs no extra bound on the model.

### `pub async fn count(&self, opts: impl Into<QueryOptions<E>>) -> Result<u64, AppError>`

Promoted from a side effect of `GetDataTable` to a method of its own (D14).
Filters soft-deleted rows by default (D16); `OFFSET` / `LIMIT` on `opts` are
ignored, because a count is over the whole matching set.

## `impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C>`

=== Box 5: writes — add, add_range, update ====================================

### `fn stamp_creation(&self, model: &mut E::ActiveModel) -> Result<(), AppError>`

Uses [`ActiveModelTrait::try_set`] (fallible) rather than `set` (panics on a
type mismatch), so a mis-declared audit column returns [`AppError::Database`]
instead of bringing the process down (CLAUDE rule 1). The timestamp columns are
expected to be `DateTime<Utc>` (code-style §10); `try_set` is where a divergence
from that would surface.

### `pub async fn add(&self, mut model: E::ActiveModel) -> Result<E::Model, AppError>`

One `INSERT … RETURNING`. When the entity has no creation columns the stamp is a
no-op and the insert is unchanged (CLAUDE rule 6).

### `pub async fn add_range(&self, models: Vec<E::ActiveModel>) -> Result<Vec<E::Model>, AppError>`

Not atomic on its own — a failure partway leaves earlier inserts committed unless
this runs inside a [`UnitOfWork`] (D17). Empty input is `Ok(vec![])`, not an
error. For a single multi-row statement, use [`bulk_insert`](Self::bulk_insert).

### `pub async fn update(&self, mut model: E::ActiveModel) -> Result<E::Model, AppError>`

The `ActiveModel`'s `Set` / `Unchanged` / `NotSet` tracking means the `UPDATE`
names only the columns the caller changed (plus the stamped audit columns) — the
EF change-tracker behaviour, without a change tracker (technical-spec §7).

## `impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C>`

=== Box 6: deletes ============================================================

### `pub async fn delete(&self, model: E::ActiveModel, hard: bool) -> Result<bool, AppError>`

If the entity declares [`RepositoryEntity::soft_delete_columns`] **and** `hard`
is `false`: set `is_deleted = true` and `deleted_on = now`, then route through
[`update`](Self::update) so the update audit (`updated_on` / `updated_by`) is
stamped too. Otherwise issue a real `DELETE`.

**The sharp edge, stated (technical-spec §7):** an entity with *no* soft-delete
columns has `delete(.., false)` remove the row for real — there is nothing to
soft-delete, so `hard = false` and `hard = true` behave identically. This matches
the C# and is the reason `hard` is not defaulted away.

Returns whether a row was affected: `true` for a soft delete (the update
succeeded), or whether the `DELETE` removed a row for a hard delete.

> `self.update(model).await?;`

Through `update`, so the update audit stamps alongside the deletion.

### `pub async fn delete_range(`

`delete` per element (see its doc for the soft/hard and no-soft-delete-columns
semantics). Not atomic unless run inside a [`UnitOfWork`]. Empty input is
`Ok(0)`.

## `impl<E: RepositoryEntity, C: ConnectionTrait> Repository<E, C>`

=== Box 7: bulk_insert, bulk_update ===========================================

### `pub async fn bulk_insert(&self, mut models: Vec<E::ActiveModel>) -> Result<u64, AppError>`

Empty input short-circuits to `Ok(0)` without touching the database — an empty
list is not a failure, and it avoids emitting a zero-row statement.

Distinct from [`add_range`](Self::add_range), which is one statement per row and
returns the inserted models; this is one statement and returns only a count.

### `pub async fn bulk_update(&self, models: Vec<E::ActiveModel>) -> Result<u64, AppError>`

Postgres has no multi-row `UPDATE` with per-row values that SeaORM expresses, and
the `INSERT … ON CONFLICT DO UPDATE` trick is too clever to be the default path,
so this is genuinely `n` statements. **Atomicity is the caller's**: wrap the call
in a [`UnitOfWork`] to make the batch all-or-nothing (D17). Empty input is
`Ok(0)`.

## `impl<C: ConnectionTrait> Repository<refresh_token::Entity, C>`

=== Box 8: refresh-token guarded statements (D25, D32; technical-spec §8, §4) ==

The **first of two** blocks in this generic file scoped to a concrete entity — Box 9
below is the second, and the note there records what the count is now up to and what
would justify replacing both with something generic. Everything in Boxes 1–7 is generic
over `E`; this is `refresh_token::Entity`-only, because the guarantees these statements
carry — atomic, single-use redemption of a hash-addressed, expiring credential, and
wholesale revocation of one account's sessions — are refresh-token-specific in their
predicate shape. They live here rather than in the entity module because they read the
`connection` field the generic body owns, which is visible inside `crate::infrastructure::persistence` and nowhere
else; neither names an audit column, so `session` is untouched.

### `pub async fn consume_if_live(`

Issues a single guarded `UPDATE ... RETURNING`: sets `consumed_at = now` on the
row whose `token_hash` matches, **but only while it is still live** —
`consumed_at IS NULL` **and** `expires_at > now`. Returns `Some(row)` when the
guard fired (the returned [`refresh_token::Model`] carries the owning `user_id` the
caller stamps the replacement token's `created_by` with), and `None` when no live
row matched: the token was absent, already consumed, or expired. The caller (the
AuthService refresh path) maps `None` to
[`AppError::InvalidRefreshToken`].

This is the primitive that makes the §8 rotation's replay guarantee real, and the
reason it is *guarded* rather than an [`update`](Self::update) by primary key.
Under READ COMMITTED two concurrent redemptions of the same token both read
`consumed_at IS NULL`; an update-by-key would then let both write and issue two
token pairs — the exact bug D25 records. Here the liveness test lives *inside* the
one `UPDATE`'s `WHERE`, so Postgres re-evaluates it against the freshly-committed
row for the second writer (EPQ): the loser sees `consumed_at IS NOT NULL`, matches
zero rows, and gets `None`. The race is closed without raising the shared
transaction's isolation above the READ COMMITTED every other unit-of-work caller
runs at (D25, D17). `token_hash` is uniquely indexed, so the guard affects at most
one row and the returned vector holds at most one model.

A single `now` fixes both the `expires_at > now` guard and the `consumed_at = now`
stamp, so a token is judged live and marked spent against the same instant.

> `Ok(consumed.into_iter().next())`

Unique `token_hash` ⇒ at most one row returned; `None` is the guard matching
nothing (absent / consumed / expired, and the EPQ loser of a concurrent race).

### `pub async fn revoke_all_for_user(&self, user_id: i64) -> Result<u64, AppError>`

One `UPDATE … SET consumed_at = now WHERE user_id = ? AND consumed_at IS NULL`, over
the non-unique `ix_refresh_tokens_user_id`. That index was laid down by the
authentication slice's migration with the comment "supports revoke-all-for-a-user,
which this slice does not yet expose but which the index makes cheap when it lands"
(`m20260724_000002_create_refresh_tokens`) — **this is that payoff**, and the reason
the statement is a single indexed sweep rather than a read of every token followed by
n updates.

Called inside the password-reset transaction, alongside the password write and the
code consumption (D17, technical-spec §13). One unit of work, three effects: there is
no window in which the password has changed and the intruder's sessions have not.
Reset is the recovery path for a *compromised* account, so leaving a live refresh
token behind would hand the account straight back — the owner changes their password
and the attacker keeps rotating a token indefinitely, minting a fresh one each time.
A **failed** reset revokes nothing, or a wrong code would be a session-killing weapon
pointable at any known address; enforcing that is the caller's, since this method has
no notion of why it was called.

The predicate is `consumed_at IS NULL` and deliberately carries no `expires_at > now`
arm: an unconsumed row that has already expired is dead either way, and stamping it
costs one row-write while keeping this statement's shape identical to
[`supersede_live_for_user`](Repository::supersede_live_for_user)'s. What it must not
do is re-stamp an already-consumed row, which would overwrite the instant a token was
actually redeemed and lose the only record of a rotation. The returned count is
therefore "rows this statement killed", not "sessions that were still usable".

This revokes refresh tokens only. Access tokens are retired by
[`bump_session_version`](Repository::bump_session_version) (D108), whose page is
`docs/infrastructure/persistence/repositories/user.md`.

## `impl<C: ConnectionTrait> Repository<password_reset_code::Entity, C>`

=== Box 9: password-reset-code guarded statements (D32, technical-spec §4) =====

The second concrete-entity block, and the one that takes the count to **four**:
`consume_if_live` and `revoke_all_for_user` in Box 8, and the two below. (This comment
said "three" and then listed four until the 2026-09-21 background-task-runner slice
counted them; D32's own title and comparison are off by the same one, and D66 records the
correction.) That count is the thing to notice here, because D25 described exactly **one**
scoped exception and
named "a second single-use, hash-addressed credential (password-reset tokens, OTP)" as
the trigger to generalise it behind a marker trait naming `token_hash` / `consumed_at` /
`expires_at`. That credential has arrived, the trigger was reached, and it **did not
apply**: a reset request carries the email *and* the code, so the account resolves first
by canonical email (D27) and the code row is found by `user_id` — the hash is compared,
never searched by. A trait over the three would abstract over the addressing column, the
row arity, and whether a miss has a side effect, which is everything that distinguishes
them, and each method would name one implementation.

**Do not re-derive any of that.** It is written down, with the rejected alternatives (a
marker trait; a generic `Repository::update_many`, which is the right long-term shape and
too large to ride on a reset flow), in technical-spec §4 of spec
2026-07-26-password-reset-otp and in **D32**. Both also state the revised trigger:
generalise when a credential appears that is genuinely hash-addressed *and* single-use
*and* has no failure side effect — i.e. a third `consume_if_live`. That trigger still
stands and has not fired.

**Where the next one goes: not here.** D32 also asked what a reader arriving with one more
concrete-entity method should reach for, and guessed at an entity-specific extension trait.
That question has been answered, and the answer is neither this file nor a trait: the
**fifth** method, `claim_next` on `outbox_message::Entity`, went into a per-entity file of
its own, `src/infrastructure/persistence/repositories/outbox.rs`, as an inherent impl (D66, spec
2026-09-21-background-task-runner §6). The trait was declined there, with the condition
under which it would win — a statement callable over more than one entity — and so was
adding a Box 10 below, which is precisely the "wider inherent impl" D32 warned against.
**A sixth method belongs in a file beside `outbox.rs`, named for its entity.** The
generic-repository property is what D14 and D16 exist to protect; the erosion of roughly
one method per slice is what that arrangement stops, and this file does not grow again.

Boxes 8 and 9 stay where they are on purpose: moving them into per-entity files is a pure
move, and a pure move rides alone or not at all (§18.10).

As in Box 8, these live here rather than in the entity module because they read the
`connection` field, which is visible inside `crate::infrastructure::persistence` and nowhere else, and neither
names an audit column, so `session` is untouched.

### `pub async fn supersede_live_for_user(&self, user_id: i64) -> Result<u64, AppError>`

One `UPDATE … SET consumed_at = now WHERE user_id = ? AND consumed_at IS NULL`, over
the non-unique `ix_password_reset_codes_user_id` — the access path every statement in
this block uses, because this table is addressed by owner and never by hash
(technical-spec §1, §2). Called inside the issuing transaction, immediately before the
new code is inserted, so that asking twice replaces a code rather than accumulating
one.

The predicate deliberately carries no `expires_at > now` arm, for the reason
[`revoke_all_for_user`](Repository::revoke_all_for_user) states: an unconsumed row that
has already expired is dead either way, and re-stamping an *already consumed* row —
which the `consumed_at IS NULL` arm is what prevents — would overwrite the instant a
code was actually redeemed. So the count is "rows this statement killed", which
includes any expired-but-unconsumed leftovers, not "codes that were still usable".

**Not atomic against a concurrent request, deliberately.** Two simultaneous reset
requests can each supersede and then insert, leaving two live codes: technical-spec
§14 decision 3 rejects the partial unique index that would prevent it, because the
invariant has exactly one code path maintaining it and the index would buy a
unique-violation race on requests that must both still answer 202. The residue is
absorbed by [`charge_attempt_and_consume_match`](Self::charge_attempt_and_consume_match),
which charges a failed attempt against **every** live row, so N outstanding codes
share one budget instead of buying N of them (§14 decision 4). That mitigation is
load-bearing, which is why it has a test of its own.

### `pub async fn charge_attempt_and_consume_match(`

The verify primitive. Its semantics are stated here in full because its name cannot
carry them (technical-spec §4):

1. **Load** the live rows for `user_id` — `consumed_at IS NULL AND expires_at > now`,
   which is the *whole* liveness test this table has and the reason the entity is not
   `SoftDeletable` (an `is_deleted` beside it would be a second, weaker way to say the
   same thing). The read goes through [`get_list`](Self::get_list) rather than a bare
   `find`, so it is the same filtered path every other read takes and would pick up
   D16's predicate on the day this entity declared one.
2. **Compare** every loaded row's `code_hash` in **constant time**
   (`subtle::ConstantTimeEq`), never with `==`. This table is addressed by owner, so
   the hash is compared rather than matched by an index, and `==` on a 64-character hex
   string short-circuits at the first differing byte — a byte-at-a-time timing oracle
   that yields the stored hash, from which a six-digit preimage falls out in under a
   second (D32, security §3). Every row is compared even after a match has been found,
   so the loop's cost does not depend on *which* row matched either.
3. **On a match:** one guarded `UPDATE … RETURNING` sets `consumed_at` on that row,
   re-asserting liveness in its `WHERE`. `Some(row)` is the redeemed code; the caller
   writes the new password hash in the same transaction (§14 decision 1, security §3:
   "mark consumed inside the same transaction that accepts them").
4. **On no match:** one `UPDATE` charges `attempts = attempts + 1` on every live row
   and, in that same statement, sets `consumed_at` on those the increment brings to
   `max_attempts`. The cap **kills** the code rather than refusing the attempt, so
   someone who mistypes five times must request another — which the email warned them
   about (§14 decision 4). Charging *every* live row is what makes two outstanding
   codes share one budget rather than buy two, and what makes §12's guess-rate
   arithmetic true rather than approximately true.

**How the atomicity guarantee is achieved.** The spec fixes one property: this is
atomic *with respect to a concurrent presentation*, so two racing guesses can neither
both redeem one code nor both spend the same single unit of budget. It is three
statements rather than one — the comparison happens in Rust, so the rows must come
back before the decision is made — and the guarantee does **not** come from the
enclosing transaction's isolation, which is the READ COMMITTED every unit-of-work
caller shares and which D25 declined to raise for one credential path. It comes from
both mutations being **single guarded statements whose predicates re-assert what the
load observed**:

- The redeem carries `consumed_at IS NULL AND expires_at > now` in its `WHERE`, so
  Postgres EPQ re-evaluates it against the freshly-committed row for the second
  writer: the loser matches zero rows and gets `None`, exactly as `consume_if_live`'s
  guard behaves. Two presentations of the correct code redeem it once.
- The charge computes `attempts + 1` **in the database**, so two concurrent misses
  spend two units and not one: the second writer's EPQ re-read applies its increment to
  the row version the first one committed. A read-modify-write from the loaded value
  would silently lose one, which is precisely how a guess budget gets doubled.
- The cap is applied inside that same statement, as a `CASE` over `attempts + 1`,
  rather than by a follow-up `UPDATE … WHERE attempts >= cap`. Splitting them would
  leave a window in which a row has reached the cap but is not yet consumed, and a
  concurrent presentation of the *correct* code would be redeemed against a budget
  that is already spent.

What is deliberately not guaranteed: the row set can change between the load and the
charge. A code inserted by a concurrent issuing transaction is charged too, which is
the direction §14 decision 4 wants (a fresh code must not launder an outstanding
guess), and a code consumed concurrently is not, because the charge carries the same
liveness predicate. A miss with no live rows at all skips the charge entirely: there is
nothing to charge, and no statement is emitted.

`max_attempts` is a parameter rather than a configuration read, because `persistence/` holds no
settings — the caller passes `AuthSettings::otp_max_attempts` (technical-spec §5),
which is also what makes the cap testable at 1 and 2 without a config file. It is
taken as a `u32` to match the width of the neighbouring thresholds in `AuthSettings`
and clamped to `SMALLINT`'s range, so an absurd configured cap becomes an unreachable
one rather than an error; `attempts` cannot exceed `i16::MAX` anyway. A cap *lowered*
below a live row's existing `attempts` takes effect on that row's next charge rather
than retroactively, because liveness — not the budget — is what the load filters on.

> `let now = Utc::now();`

One `now` for the whole presentation: the same instant judges a row live, stamps a
redeemed row, and stamps one the charge kills.

> `let live = self`

Step 1. Ordered by key so that, in the astronomically unlikely event of two live
rows sharing a hash, the oldest is the one redeemed — deterministic rather than
whatever the plan returns first.

> `let mut matched: Option<&password_reset_code::Model> = None;`

Step 2. Every row is compared, and the loop does not break on the first hit: the
per-row compare is constant-time, and not short-circuiting the *loop* keeps the
total cost independent of which row matched.

> `if let Some(row) = matched {`

Step 3. The guarded redeem. Addressed by primary key *and* re-asserting liveness,
so the EPQ loser of a concurrent presentation matches zero rows and returns `None`.

> `return Ok(consumed.into_iter().next());`

At most one row: the filter names a primary key. `None` is the guard matching
nothing — the row was redeemed, superseded, or capped by a concurrent writer
between the load and here — and the caller maps it to the same opaque failure
as a wrong code.

> `if live.is_empty() {`

Step 4. A miss. Nothing live means nothing to charge and no statement to emit.

> `let cap = i16::try_from(max_attempts).unwrap_or(i16::MAX);`

The cap, in the column's own type. `try_from` cannot be an error path here — a
configured cap above 32767 is absurd, not fatal — so it clamps to an unreachable
cap rather than returning (CLAUDE rule 1 forbids the panicking alternatives).

> `let charged = Expr::col(password_reset_code::Column::Attempts).add(1);`

`attempts + 1`, evaluated by Postgres against the pre-update row, and reused by the
`CASE` so the increment and the cap test cannot disagree. Both SET expressions see
the same old value, which is SQL's `UPDATE` semantics, and the increment happening
in the database is what stops two concurrent misses from spending one unit.

> `Expr::case(charged.clone().gte(cap), Expr::val(now))`

`CASE WHEN attempts + 1 >= cap THEN now ELSE consumed_at END` — the row
reaching the cap dies in the same statement that charges it. The `ELSE` is
the column itself: a row under the cap keeps its (null) value, and naming
the column rather than a bare `NULL` also types the `CASE` for Postgres.

## `fn live_codes_for(user_id: i64, now: DateTime<Utc>) -> Condition`

Written once and shared by the load, the guarded redeem, and the charge in
[`Repository::charge_attempt_and_consume_match`], because three copies of a liveness test
are three places for it to drift — and here a drift means either a dead code being
redeemed or a live one being missed. `now` is passed in rather than read from the clock so
that all three statements of one presentation judge against the same instant.

Not `expires_at >= now`: a code that expires exactly now is expired. The boundary is
unobservable at microsecond resolution and stated only so the choice is not accidental.

## `fn code_hash_matches(stored: &str, presented: &str) -> bool`

`subtle::ConstantTimeEq` over the bytes, with the length compared first because
`ct_eq` on slices of unequal length cannot be constant-time and reports a mismatch
outright. The leak that remains is the length of a value that is always a 64-character
SHA-256 hex, which is public (technical-spec §2); what must not leak is the position of
the first differing byte, and that is what `==` would give away.

Why it matters here and not for `refresh_tokens`: a refresh token is found *by* its
hash through a unique index, so no comparison happens in our process at all. A reset code
is found by its owner and compared, and the value being compared against is the hash of a
six-digit code — 10⁶ preimages, so recovering the hash recovers the code (D32).
