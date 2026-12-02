//! The password-changed notice: subject and body for the mail sent after a reset commits.

use lettre::Message;

use super::envelope;
use crate::core::settings::config::SmtpSettings;
use crate::core::settings::error::AppError;

/// The subject line. States the fact and carries nothing else — a subject is what a lock
/// screen, a notification bubble and every mail-flow log along the way display
/// (security.md §2). It is also the whole message for a reader who never opens it, which is
/// why it says *changed* rather than something that needs the body to disambiguate.
const PASSWORD_CHANGED_SUBJECT: &str = "Your password was changed";

/// The plain-text body. No holes: this message's only datum is the recipient, and the
/// recipient goes in the envelope, not in the text.
macro_rules! password_changed_body {
    () => {
        "The password for the account at this address was changed.

Every session that was signed in has been signed out. Signing in
again needs the new password.

If you did not make this change, ask for a password reset from
the sign-in page straight away. A reset is confirmed with a code
sent to this address, and setting a new password signs every
session out again.

We will never ask you for your password, and we will never send
you a link to click. A message that asks you for either is not
from us.
"
    };
}

/// Render the body, hand it and the subject to [`envelope::build`]. Pure: no network, no
/// `self`, no I/O.
///
/// # Errors
/// Whatever [`envelope::build`] returns: [`AppError::Notify`] on the `"email"` channel, for
/// the three reasons and with the security property that function's `# Errors` states. This
/// one adds no failure of its own — the body is a literal and cannot fail to render.
///
/// **Its caller is [`MailTransport`](super::mail::MailTransport)'s
/// `send_password_changed`**, and a relay round trip is the whole of what that method adds to
/// this function. This carried a `#[cfg_attr(not(test), expect(dead_code, …))]` for the one
/// commit between the message landing and the seam being wired up — written as an `expect`
/// rather than an `allow` (CLAUDE.md rule 3) so that the lint would report the attribute as
/// stale the moment a caller arrived, and it did. That is the attribute working, and it is
/// gone.
pub(crate) fn build_password_changed_message(
    smtp: &SmtpSettings,
    to: &str,
) -> Result<Message, AppError> {
    envelope::build(
        smtp,
        to,
        PASSWORD_CHANGED_SUBJECT,
        render_password_changed_body(),
    )
}

/// Produce the body. Zero substitutions today, and kept as its own function anyway.
fn render_password_changed_body() -> String {
    password_changed_body!().to_owned()
}

#[cfg(test)]
#[path = "../../../../tests/infrastructure/notifications/email/password_changed.rs"]
mod tests;
