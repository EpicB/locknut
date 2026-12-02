//! Outbound notification transports.

pub mod email;
/// The invariants every rendered message body holds — ASCII, no URL scheme, no HTML tag over
/// every body on either channel, plus the 76-byte line rule over the email bodies alone, because
/// an SMS is billed in segments and has no transfer encoding to choose (outbound-notifications
/// technical-spec §3.1, §2, criteria 8 and 9). Asserted once over an enumeration of every message
/// rather than once per message. Test-only: it renders every message this crate can send and
/// nothing in it is reachable from a handler.
#[cfg(test)]
#[path = "../../../tests/infrastructure/notifications/mod.rs"]
mod message_invariants;
pub mod sms;

pub use email::mail::MailTransport;
pub use sms::client::SmsClient;
