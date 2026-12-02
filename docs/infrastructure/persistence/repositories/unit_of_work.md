# `src/infrastructure/persistence/repositories/unit_of_work.rs`

A [`UnitOfWork`] owns one [`DatabaseTransaction`] and hands out repositories bound to
it, so that a sequence of writes commits or rolls back together. It is opened by
[`RepositoryFactory::begin_transaction`](crate::infrastructure::persistence::RepositoryFactory::begin_transaction)
— never here — so that nothing outside `persistence/` holds a [`DatabaseConnection`] to start
one (technical-spec §9).

D17 names three operations and this preserves all three: [`repository`](UnitOfWork::repository)
to enlist work, [`save_changes`](UnitOfWork::save_changes) to commit, and
[`rollback`](UnitOfWork::rollback) to abort. The last two take `self` **by value**:
a committed or rolled-back unit of work cannot be used again, and the compiler
enforces that state machine rather than a `bool committed` field merely documenting
it.

### Why the transaction is an `Option`, and why a connection rides along

`save_changes` and `rollback` must *move* the transaction out of `self` to call
[`DatabaseTransaction::commit`] / [`rollback`](DatabaseTransaction::rollback), both of which consume it. But a
[`Drop`] impl (the abandonment backstop below) forbids moving a field out of `self`
by value (E0509), so the transaction is an `Option` that those methods
[`take`](Option::take), leaving `None` behind for `Drop` to recognise as "finished".

That makes [`repository`](UnitOfWork::repository) — which borrows the transaction
through `&self` — face a `None` case. It is unreachable in practice: `save_changes`
and `rollback` consume `self`, so no `&self` method can run after the `take`, and
`Drop` only runs once every borrow has ended. But the type must still be *total*.
Rather than panic (CLAUDE rule 1) or thread a `Result` through a call that cannot
fail, the unit of work also carries a cheap clone of the pool handle and falls back
to it, logging at `error!`. The fallback is dead code guarded by the borrow checker;
the log is how we would learn if that reasoning were ever wrong.

## `pub struct UnitOfWork`

Construct via
[`RepositoryFactory::begin_transaction`](crate::infrastructure::persistence::RepositoryFactory::begin_transaction).
Enlist work with [`repository`](Self::repository), then finish with exactly one of
[`save_changes`](Self::save_changes) or [`rollback`](Self::rollback). Dropping it
without doing so rolls the transaction back and logs at `error!`.

## `impl UnitOfWork`

### `pub(crate) fn new(transaction: DatabaseTransaction, connection: DatabaseConnection) -> Self`

`pub(crate)` because
[`RepositoryFactory::begin_transaction`](crate::infrastructure::persistence::RepositoryFactory::begin_transaction)
is the only constructor — opening a transaction goes through the pool's sole
owner (technical-spec §9).

### `pub fn repository<E: RepositoryEntity>(`

Every read and write on the returned repository runs inside the transaction, so
it commits or rolls back with [`save_changes`](Self::save_changes) /
[`rollback`](Self::rollback). The connection kind is [`DatabaseExecutor`], which
borrows the transaction — one `Repository` type and one method body serve both
the pooled and the transactional case (technical-spec §6 amendment).

The `None` branch is unreachable (the module docs explain why) and exists only to
keep this method total without a panic; if it is ever hit it logs at `error!` and
falls back to the pool.

### `pub async fn save_changes(mut self) -> Result<(), AppError>`

SeaORM has no change tracker, so every repository call was already durable within
the transaction by the time this runs; commit makes that durability permanent.
There is no pending-count to return, which is why this yields `()` and not the
C#'s row count (D17).

> `if let Some(transaction) = self.transaction.take() {`

`take` leaves `None` so `Drop` does not then log this as an abandonment. The
`None` arm is unreachable: `self` is owned here and the transaction is only
ever taken by this method or `rollback`, both of which consume `self`.

## `impl Drop for UnitOfWork`

### `fn drop(&mut self)`

`Drop` cannot be async, so it cannot issue `ROLLBACK` and await it. What actually
happens is that the dropped [`DatabaseTransaction`] returns its connection to the
pool without a `COMMIT`, and Postgres discards the uncommitted work. Reaching here
with the transaction still `Some` means a code path returned without calling
[`save_changes`](Self::save_changes) or [`rollback`](Self::rollback) — a bug — so
we log it at `error!`. On the intended paths the transaction is already `None` and
this is silent.
