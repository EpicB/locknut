//! Enums stored directly in columns.

use sea_orm::{DeriveActiveEnum, EnumIter};

/// The role a user account holds, stored in `users.user_type` as a `SMALLINT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumIter, DeriveActiveEnum)]
#[sea_orm(rs_type = "i16", db_type = "SmallInteger")]
pub enum UserRole {
    /// The default every self-registration receives.
    #[sea_orm(num_value = 1)]
    User,
    /// Elevated access.
    #[sea_orm(num_value = 2)]
    Admin,
}

/// What a queued outbox row is a message *of*, stored in `outbox_messages.kind` as a
/// `SMALLINT` (spec 2026-09-21-background-task-runner §3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumIter, DeriveActiveEnum)]
#[sea_orm(rs_type = "i16", db_type = "SmallInteger")]
pub enum OutboxKind {
    /// "Your password was changed" — queued inside the reset's own transaction and
    /// delivered to the address on the account's `users` row at send time.
    #[sea_orm(num_value = 1)]
    PasswordChanged,
}

#[cfg(test)]
#[path = "../../../tests/core/enums/mod.rs"]
mod tests;
