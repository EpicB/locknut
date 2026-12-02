//! The password-reset message: subject, body template, and the data it substitutes.

use std::time::Duration;

use lettre::Message;

use super::envelope;
use crate::core::settings::config::SmtpSettings;
use crate::core::settings::error::AppError;

/// The subject line. Deliberately says what the mail is without carrying the code itself:
/// a subject is what a lock screen, a notification bubble, and every mail-flow log along
/// the way display, and none of those is a place for a live credential (security.md §2).
const PASSWORD_RESET_SUBJECT: &str = "Your password reset code";

/// The plain-text body, as one template with three named holes: `{code}`, `{validity}`,
/// and `{attempts}`.
macro_rules! password_reset_body {
    () => {
        "Someone asked to reset the password for the account at this
address.

Your reset code is {code}

Type it into the page you asked for the reset on.

It is valid for {validity}, and it can be entered {attempts}
before it stops working. After that, ask for a new one.

We will never ask you for this code, and we will never send you
a link to click. A message that asks you for either is not from
us.

If you did not ask for this, you can ignore it. Your password
has not been changed, and it cannot be changed without the code
above.
"
    };
}

/// Render the body, hand it and the subject to [`envelope::build`]. Pure: no network, no
/// `self`, no I/O.
///
/// # Errors
/// Whatever [`envelope::build`] returns: [`AppError::Notify`] on the `"email"` channel, for
/// the three reasons and with the security property that function's `# Errors` states. This
/// one adds no failure of its own — a body is a `format!` and cannot fail.
pub(crate) fn build_password_reset_message(
    smtp: &SmtpSettings,
    to: &str,
    code: &str,
    ttl: Duration,
    max_attempts: u32,
) -> Result<Message, AppError> {
    envelope::build(
        smtp,
        to,
        PASSWORD_RESET_SUBJECT,
        render_password_reset_body(code, ttl, max_attempts),
    )
}

/// Fill the template. Separate from the assembly above only so the substitutions read in
/// one place; it is called exactly once.
fn render_password_reset_body(code: &str, ttl: Duration, max_attempts: u32) -> String {
    format!(
        password_reset_body!(),
        code = code,
        validity = validity_phrase(ttl),
        attempts = attempts_phrase(max_attempts),
    )
}

/// `"15 minutes"`, `"1 minute"`, `"45 seconds"` — whichever is honest for `ttl`.
fn validity_phrase(ttl: Duration) -> String {
    let seconds = ttl.as_secs();
    match (seconds / 60, seconds % 60) {
        (minutes, 0) if minutes > 0 => quantity(minutes, "minute"),
        _ => quantity(seconds, "second"),
    }
}

/// `"once"` or `"5 times"`. A budget of one is common enough to be worth reading as English.
fn attempts_phrase(max_attempts: u32) -> String {
    if max_attempts == 1 {
        "once".to_owned()
    } else {
        format!("{max_attempts} times")
    }
}

/// `"1 minute"` / `"15 minutes"`. Only ever applied to units whose plural is a trailing `s`.
fn quantity(count: u64, unit: &str) -> String {
    if count == 1 {
        format!("1 {unit}")
    } else {
        format!("{count} {unit}s")
    }
}

#[cfg(test)]
#[path = "../../../../tests/infrastructure/notifications/email/password_reset.rs"]
mod tests;
