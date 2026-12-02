//! The envelope every outbound email is assembled into.

use lettre::Address;
use lettre::Message;
use lettre::message::Mailbox;
use lettre::message::header::ContentType;

use crate::core::settings::config::SmtpSettings;
use crate::core::settings::error::AppError;

/// Assemble a plain-text message from configuration, a recipient, a subject and a body.
/// Pure: no network, no `self`, no I/O.
///
/// # Errors
/// [`AppError::Notify`] on the `"email"` channel — when the configured `from_address` will
/// not parse, when `to` will not parse, or when the library refuses the assembled message (a
/// non-ASCII address with no `SMTPUTF8` on the wire is the reachable case).
///
/// These three returned `AppError::Database(DbErr::Conn(RuntimeErr::Internal(…)))` until the
/// outbound-notifications slice: a documented workaround for having no better variant, and
/// one that was survivable only while email was the only channel. At two channels it becomes
/// actively misleading — an operator greps for a database problem and finds an SMS provider
/// outage, with nothing in the line to tell an SMTP refusal from an HTTP one
/// (outbound-notifications technical-spec §14).
///
/// **No message on this path carries the recipient or anything the body holds**, and now
/// none *can*: the variant's only field is `&'static str`, so neither an address nor a live
/// code has anywhere to be parked even by mistake. The caller logs what comes back
/// (password-reset technical-spec §11), and security.md §2 `\[HARD\]` forbids either
/// reaching a log line.
pub(crate) fn build(
    smtp: &SmtpSettings,
    to: &str,
    subject: &'static str,
    body: String,
) -> Result<Message, AppError> {
    let sender = smtp
        .from_address
        .parse::<Address>()
        .map_err(|_| sender_rejected())?;
    let from = Mailbox::new(Some(smtp.from_name.clone()), sender);

    let recipient = to.parse::<Address>().map_err(|_| recipient_rejected())?;

    Message::builder()
        .from(from)
        .to(Mailbox::new(None, recipient))
        .subject(subject)
        .header(ContentType::TEXT_PLAIN)
        .body(body)
        .map_err(|_| message_rejected())
}

/// The configured `from_address` is not an address the library will parse.
fn sender_rejected() -> AppError {
    AppError::Notify { channel: "email" }
}

/// The recipient address is not one the library will parse.
fn recipient_rejected() -> AppError {
    AppError::Notify { channel: "email" }
}

/// The library refused the assembled message.
fn message_rejected() -> AppError {
    AppError::Notify { channel: "email" }
}

#[cfg(test)]
#[path = "../../../../tests/infrastructure/notifications/email/envelope.rs"]
mod tests;
