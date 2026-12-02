//! `outbox_message` — the queued notice over the `outbox_messages` table
//! (spec 2026-09-21-background-task-runner §3, §5).

use sea_orm::entity::prelude::*;

use crate::core::enums::OutboxKind;

/// An `outbox_messages` row: what kind of notice is owed, to which account, how many times it
/// has been claimed, when it is next due, the two terminal markers, and the creation audit
/// the repository stamps.
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "outbox_messages")]
pub struct Model {
    /// `BIGINT` auto-increment surrogate key; the database assigns it, so it is left unset on
    /// insert. It never crosses the wire — no endpoint reads this table — and it is the
    /// address a settle uses after a claim (§7.2).
    #[sea_orm(primary_key)]
    pub outbox_message_id: i64,
    /// Which message is owed, as the closed [`OutboxKind`] discriminant in the `SMALLINT`
    /// `kind` column. The worker matches on it exhaustively, so a second kind cannot be added
    /// without handling it (§3).
    pub kind: OutboxKind,
    /// Who the message is about — **not** where it goes. A foreign key onto `users.user_id`
    /// (`fk_outbox_messages_user_id`), deliberately not indexed because nothing reads this
    /// table by account. The address is read from this account's `users` row at send time,
    /// with `.include_deleted()`, so a soft-deleted account still gets its notice (§7.4).
    pub user_id: i64,
    /// How many times the row has been **claimed**, incremented by the claim itself as a
    /// column expression the database evaluates (§5). Counting at the claim rather than on
    /// failure is what makes a message that kills its worker burn budget and eventually get
    /// buried instead of crash-looping forever — counting on failure would never count the
    /// failure that matters most. So this is a **pick-up count, not a send count**: a row
    /// reading `attempts = 31` reached the relay thirty-one times, or fewer, or never.
    pub attempts: i32,
    /// When the message is next due while it is pending, and when the current claim's lease
    /// expires while it is claimed — one column, both jobs (§5). A worker that dies writes
    /// nothing, so the row becomes due again by itself once this instant passes: crash
    /// recovery is the absence of a write, which is why there is no `claimed_by` and no
    /// heartbeat column beside it.
    pub next_attempt_at: DateTimeUtc,
    /// Terminal: when the relay accepted the message. `NULL` until it does. A row with this
    /// set is no longer due, leaves `ix_outbox_messages_due`, and becomes the sweep's to
    /// delete once it is older than the retention window (§9).
    pub delivered_at: Option<DateTimeUtc>,
    /// Terminal: when the message was judged undeliverable — the budget of pick-ups above
    /// ran out, or there was no account row to address (§8.3). `NULL` until then. **Never
    /// deleted automatically**: it is the only record that a security notice was never delivered, it
    /// is counted and warned about on every sweep tick, and an operator re-queues it by
    /// clearing this column.
    pub failed_at: Option<DateTimeUtc>,
    /// `Creatable` — when the row was queued, stamped by
    /// [`Repository::add`](crate::infrastructure::persistence::Repository::add). Non-null. Because the enqueue happens
    /// inside the reset's transaction, this is also the instant the reset committed, which is
    /// the column a notice would read from if it ever had to say *when* the password changed
    /// (§18.11).
    pub created_on: DateTimeUtc,
    /// `Creatable` — the acting actor id, stamped from the session. The enqueue runs under
    /// the same `for_actor` session as the password write beside it in the same transaction,
    /// so this is the account's own id (§4). The worker never writes it: it acts as
    /// `SessionContext::anonymous()`, and neither the claim nor a settle stamps anything on a
    /// non-[`Updatable`](crate::infrastructure::persistence::Updatable) entity (§7.3).
    pub created_by: String,
}

/// No relations declared. The foreign key onto `users` is enforced by the database
/// (`fk_outbox_messages_user_id`); the worker loads the account through the generic read
/// rather than an eager join, because that read needs `.include_deleted()` on it and D16's
/// filter is the repository's to apply (§7.4) — exactly as [`super::refresh_token`] and
/// [`super::password_reset_code`] leave their `Relation` empty.
#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

crate::impl_repository_entity! {
    Entity,
    created: (Column::CreatedOn, Column::CreatedBy),
}
