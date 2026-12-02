//! The held SMTP transport, and the sends that go through it.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use lettre::AsyncSmtpTransport;
use lettre::AsyncTransport;
use lettre::Tokio1Executor;
use lettre::transport::smtp::Error as SmtpError;
use lettre::transport::smtp::authentication::Credentials;
use sea_orm::{DbErr, RuntimeErr};

use super::password_changed::build_password_changed_message;
use super::password_reset::build_password_reset_message;
use crate::core::notifications::email::IEmailSender;
use crate::core::settings::config::{SmtpSettings, SmtpTls};
use crate::core::settings::error::AppError;

/// The held SMTP client, and the [`IEmailSender`] implementation over it.
#[derive(Clone)]
pub struct MailTransport {
    /// The lettre transport. Private: the credentials it may hold never leave this struct,
    /// which is what the hand-written `Debug` protects.
    transport: AsyncSmtpTransport<Tokio1Executor>,

    /// The SMTP configuration, retained for `from_address` and `from_name` — the two values
    /// `build` used to discard, and the two a `From` header is assembled from
    /// (password-reset technical-spec §7).
    smtp: Arc<SmtpSettings>,
}

impl MailTransport {
    /// Build the transport from configuration. Does **not** connect.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] — the existing coarse internal path, no new variant
    /// (technical-spec §5) — when the configuration cannot produce a transport: a host the
    /// builder rejects, or a TLS parameter it will not accept. Never on reachability. The
    /// message names `APP__SMTP__HOST` and withholds the library's own text; nothing on
    /// this path carries the password.
    pub fn build(settings: &SmtpSettings) -> Result<Self, AppError> {
        let builder = match settings.tls {
            SmtpTls::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&settings.host)
                .map_err(|_| transport_rejected())?,
            SmtpTls::StartTls => {
                AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&settings.host)
                    .map_err(|_| transport_rejected())?
            }
            // ponytail: `builder_dangerous` is plaintext — no TLS. This is the local-dev
            // mailpit path (`tls = "none"`, an in-cluster catch-all relay with no auth);
            // staging and production set `tls = "starttls"` / `"tls"` per config, so this
            // arm is never reached against a real relay. It is infallible, unlike the two
            // TLS constructors above, so it takes no `?`.
            SmtpTls::None => {
                AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&settings.host)
            }
        };

        let builder = builder.port(settings.port);

        let builder = if settings.username.is_empty() && settings.password.is_empty() {
            builder
        } else {
            builder.credentials(Credentials::new(
                settings.username.clone(),
                settings.password.clone(),
            ))
        };

        Ok(Self {
            transport: builder.build(),
            smtp: Arc::new(settings.clone()),
        })
    }
}

/// Renders the message here and hands it to the held transport — the whole of the
/// implementation (password-reset technical-spec §7).
#[async_trait]
impl IEmailSender for MailTransport {
    /// Build the message from configuration and these four values, then send it.
    ///
    /// # Errors
    /// [`AppError::Notify`] on the `"email"` channel, whether the message cannot be assembled
    /// (`envelope::build`'s three rejections) or the relay refuses the assembled one
    /// (`relay_refused`). One value for both, and neither the recipient, nor the code, nor the
    /// relay's response text is *representable* in it: the variant's only field is a
    /// `&'static str` (outbound-notifications technical-spec §14 and its 2026-08-03
    /// amendment). What the relay did is not in the returned value either — `relay_refused`
    /// logs its classification at the point it is computed, for the reason the module doc
    /// gives.
    async fn send_password_reset(
        &self,
        to: &str,
        code: &str,
        ttl: Duration,
        max_attempts: u32,
    ) -> Result<(), AppError> {
        let message = build_password_reset_message(&self.smtp, to, code, ttl, max_attempts)?;

        self.transport
            .send(message)
            .await
            .map_err(|error| relay_refused(&error))?;

        Ok(())
    }

    /// Build the password-changed notice for `to` from configuration, then send it.
    ///
    /// # Errors
    /// [`AppError::Notify`] on the `"email"` channel when the message cannot be assembled —
    /// a configured `from_address` the library will not parse, or a recipient it will not
    /// (`envelope::build`'s three rejections) — and the same value from `relay_refused` when
    /// the relay refuses the assembled message. Neither carries the recipient or the relay's
    /// own response text, which quotes the envelope back; neither carries anything else
    /// either, since the variant has one `&'static str` field and no cause.
    async fn send_password_changed(&self, to: &str) -> Result<(), AppError> {
        let message = build_password_changed_message(&self.smtp, to)?;

        self.transport
            .send(message)
            .await
            .map_err(|error| relay_refused(&error))?;

        Ok(())
    }
}

/// Classify a failed send into a shape an operator can act on, log that shape, and return a
/// value carrying nothing but the channel.
fn relay_refused(error: &SmtpError) -> AppError {
    let shape = if error.is_timeout() {
        "timed out before it answered"
    } else if error.is_transient() {
        "refused the message temporarily (4xx) — it may succeed if it is offered again"
    } else if error.is_permanent() {
        "refused the message permanently (5xx) — offering it again will not help"
    } else if error.is_tls() {
        "could not complete the TLS handshake; check the smtp.tls setting against the port"
    } else if error.is_transport_shutdown() {
        "was already shut down when the message was offered"
    } else if error.is_response() {
        "returned a response the client could not parse"
    } else if error.is_client() {
        "was not reached: the client failed before the relay answered"
    } else {
        "failed for a reason the client did not classify"
    };

    tracing::warn!(
        channel = "email",
        shape,
        "the SMTP relay did not accept the message; the library's message and the relay's \
         response text are withheld"
    );

    AppError::Notify { channel: "email" }
}

/// The fixed error returned when the configuration cannot produce a transport.
fn transport_rejected() -> AppError {
    AppError::Database(DbErr::Conn(RuntimeErr::Internal(
        "the SMTP transport could not be built from the configured host and TLS mode; \
         check APP__SMTP__HOST and the smtp.tls setting. The library's message is withheld \
         to keep this on the coarse internal path (technical-spec §5)."
            .to_owned(),
    )))
}

/// Prints an opaque placeholder for the transport, and the sender identity beside it.
impl fmt::Debug for MailTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailTransport")
            .field("transport", &"AsyncSmtpTransport<Tokio1Executor>")
            .field("from_address", &self.smtp.from_address)
            .field("from_name", &self.smtp.from_name)
            .finish()
    }
}

#[cfg(test)]
#[path = "../../../../tests/infrastructure/notifications/email/mail.rs"]
mod tests;
