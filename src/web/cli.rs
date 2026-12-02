//! The binary's command-line surface.

use anyhow::Context;
use clap::{Parser, Subcommand};
use sea_orm::{ActiveValue::Set, ColumnTrait, ConnectionTrait};

use crate::core::dtos::auth::canonical_email;
use crate::core::entities::user;
use crate::core::enums::UserRole;
use crate::core::settings::session::SessionContext;
use crate::infrastructure::persistence::{Q, Repository};

/// Parsed command line for the `rust-backend` binary.
///
/// [`command`](Self::command) is `None` for a bare invocation, which the entry point
/// reads as "start the HTTP server". Any `Some` variant runs and exits instead.
#[derive(Debug, Parser)]
#[command(name = "rust-backend", version, about, long_about = None)]
pub struct Cli {
    /// The subcommand to run, or `None` to start the HTTP server.
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// A subcommand that runs to completion and exits, instead of starting the server.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Apply, revert, or report on schema migrations, then exit.
    ///
    /// Every action connects the same pool the server does and never binds a port.
    Migrate {
        /// Which migration operation to perform.
        #[command(subcommand)]
        action: MigrateAction,
    },
    /// Promote an existing account to the administrator role, then exit.
    ///
    /// The account must already exist and must not be deleted; this promotes, it never
    /// creates. Promoting an account that is already an administrator changes nothing
    /// and succeeds, so it is safe to run more than once.
    GrantAdmin {
        /// The account's email address, matched case-insensitively after trimming.
        email: String,
    },
}

/// The three schema-migration operations, mirroring `MigratorTrait`.
#[derive(Debug, Subcommand)]
pub enum MigrateAction {
    /// Apply pending migrations.
    Up {
        /// How many pending migrations to apply. Absent applies **all** pending —
        /// SeaORM reads a missing step count that way, and there is no harm in
        /// applying every migration that is not yet applied.
        #[arg(long)]
        steps: Option<u32>,
    },
    /// Revert applied migrations.
    Down {
        /// How many applied migrations to revert. Absent reverts exactly **one**
        /// (technical-spec §3): an unbounded `down` would roll the entire schema back
        /// by accident, so the default is the smallest safe step rather than "all".
        #[arg(long)]
        steps: Option<u32>,
    },
    /// Print which migrations are applied and which are pending, then exit.
    Status,
}

/// What [`grant_admin`] did — the two outcomes that are a success (§21).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrantAdminOutcome {
    /// The account held an ordinary role and now holds [`UserRole::Admin`]. One row written,
    /// with `updated_on` / `updated_by` stamped by the repository.
    Promoted {
        /// The canonical address of the promoted account.
        email: String,
    },
    /// The account already held [`UserRole::Admin`]. **No row was written**, so its audit
    /// columns are untouched.
    AlreadyAdministrator {
        /// The canonical address of the account that needed no change.
        email: String,
    },
}

/// Promote the account holding `email` to [`UserRole::Admin`].
///
/// # Errors
/// Returns an error — which `main`'s `anyhow::Result` prints to stderr as a context chain
/// before exiting non-zero — when no live account holds the address, when the only account
/// holding it is soft-deleted, or when the database refuses either read or the write. The
/// first two carry **distinct** messages; see the comment on the branch for why that diverges
/// from the opaque-401 posture and why it is safe here.
///
/// `anyhow` rather than [`AppError`](crate::core::settings::error::AppError): code-style §3 \[HARD\] bars
/// `anyhow::Result` from `services/`, `persistence/`, and `controllers/` signatures, and this is none of
/// them. The two failures have no HTTP meaning and inventing `AppError` variants for them
/// would put a CLI concern into the enum every handler's response is derived from.
pub async fn grant_admin<C: ConnectionTrait>(
    connection: C,
    email: &str,
) -> anyhow::Result<GrantAdminOutcome> {
    let users = Repository::<user::Entity, C>::new(connection, SessionContext::anonymous());

    let email = canonical_email(email);

    let account = users
        .get_single(Q::<user::Entity>::new().filter(user::Column::Email.eq(email.as_str())))
        .await
        .context("looking up the account")?;

    let Some(account) = account else {
        let retired = users
            .any(
                Q::<user::Entity>::new()
                    .filter(user::Column::Email.eq(email.as_str()))
                    .include_deleted(),
            )
            .await
            .context("checking for a retired account")?;

        if retired {
            anyhow::bail!(
                "the account for {email} is soft-deleted and cannot be promoted; restore it first"
            );
        }
        anyhow::bail!("no live account found for {email}");
    };

    if account.user_type == UserRole::Admin {
        return Ok(GrantAdminOutcome::AlreadyAdministrator { email });
    }

    users
        .update(user::ActiveModel {
            user_id: Set(account.user_id),
            user_type: Set(UserRole::Admin),
            ..Default::default()
        })
        .await
        .context("promoting the account")?;

    Ok(GrantAdminOutcome::Promoted { email })
}
