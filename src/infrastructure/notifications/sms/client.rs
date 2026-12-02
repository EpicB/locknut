//! The held HTTP client for the SMS channel, the one message it can send, and the four-way
//! classification of what the provider did with it (outbound-notifications technical-spec §10).
//! **Bare `§` references in this module are to that spec.**

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::StatusCode;
use reqwest::redirect;
use sea_orm::{DbErr, RuntimeErr};

use crate::core::PhoneNumber;
use crate::core::notifications::sms::ISmsSender;
use crate::core::settings::config::SmsSettings;
use crate::core::settings::error::AppError;

/// The held HTTP client, and the [`ISmsSender`] implementation over it.
pub struct SmsClient {
    /// The `reqwest` client, carrying the connection pool, the TLS configuration and — the part
    /// that matters most — the **total request timeout** [`build`](Self::build) set on it.
    http: reqwest::Client,

    /// The `[sms]` configuration, retained for `base_url`, `account_sid`, `auth_token` and
    /// `from_number` — every part of the request except the recipient and the text.
    sms: Arc<SmsSettings>,
}

/// The message, exactly as it goes on the wire — one GSM-7 segment, and no substitutions.
const PASSWORD_CHANGED_TEXT: &str = "Your password was changed and every session was signed \
                                     out. If this was not you, ask for a password reset on the \
                                     sign-in page. We never send links.";

/// The provider refused the message. Terminal: the same request will be refused again.
const MESSAGE_REJECTED: &str = "refused the message (4xx) — the credentials, the sender number \
                                or the destination were not accepted, and offering it again \
                                will not help";

/// The provider is having an outage. Not terminal: the same request may succeed later.
const PROVIDER_UNAVAILABLE: &str = "returned a server error (5xx) — the provider is failing, \
                                    and the message may succeed if it is offered again";

/// The request never reached a status: DNS, connect, TLS, a dropped socket, or the total request
/// timeout `build` set on the client.
const PROVIDER_UNREACHABLE: &str = "was not reached: the request failed or timed out before \
                                    any status came back — check that sms.base_url resolves \
                                    and that the network allows egress";

/// The provider answered with a status that is neither success nor failure: `1xx`, or a `3xx`
/// this client did not follow.
const UNCLASSIFIED_STATUS: &str = "answered with a status this client does not classify (1xx, \
                                   or a redirect it did not follow); the message was not \
                                   accepted";

impl SmsClient {
    /// Build the client from configuration. Opens no socket and contacts no provider.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] — the boot-time coarse internal path, no new variant —
    /// when `reqwest` will not construct a client at all, which on this feature set means its
    /// TLS backend or DNS resolver failed to initialise rather than anything an operator typed.
    /// It follows `mail.rs::transport_rejected` and **not** `relay_refused`, deliberately and
    /// for that function's stated reason: this fires pre-bind, is logged rather than rendered,
    /// and mirrors `redis/operations.rs::url_rejected` and `persistence/context/pool.rs::sanitized` by construction,
    /// so nobody greps Postgres over it. A send failure, which *is* an operational event, is
    /// [`AppError::Notify`] instead.
    ///
    /// The library's own message is withheld from that error, as it is everywhere else on this
    /// path: a `reqwest::Error`'s `Display` renders the request URL when it carries one, and
    /// that URL holds the provider account identifier (module docs, §13 hazard 1).
    pub fn build(sms: &SmsSettings) -> Result<Self, AppError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(sms.timeout_secs))
            .redirect(redirect::Policy::none())
            .build()
            .map_err(|_| client_rejected())?;

        Ok(Self {
            http,
            sms: Arc::new(sms.clone()),
        })
    }

    /// The provider's messages endpoint for the configured account (§10).
    fn messages_url(&self) -> String {
        format!(
            "{}/2010-04-01/Accounts/{}/Messages.json",
            self.sms.base_url, self.sms.account_sid
        )
    }
}

/// Sends §10's request through the held client and classifies the answer — the whole of the
/// implementation.
#[async_trait]
impl ISmsSender for SmsClient {
    /// Post the password-changed notice for `to` to the provider, and classify what came back.
    ///
    /// # Errors
    /// [`AppError::Notify`] on the `"sms"` channel for every failure: a `4xx`, a `5xx`, a status
    /// this client does not classify, and a request that never reached one. One value for four
    /// outcomes, because the variant's only field is a `&'static str` and so **cannot** carry
    /// the number, the body, or the provider's words about either (§14). The diagnosis is not
    /// lost — [`provider_refused`] logs the shape at the point it is computed, in fixed text
    /// from this file, which is what the 2026-08-03 narrowing of §13 asks for.
    ///
    /// Nothing surfaces this to a client, because nothing calls it (§8). The first caller will
    /// be a spawned send whose failure is logged against a `user_id` and never awaited — and it
    /// owes `rl:sms:{recipient}` and §21.1's verification question first, which is what the
    /// criterion 24 test exists to force somebody to read.
    async fn send_password_changed(&self, to: &PhoneNumber) -> Result<(), AppError> {
        let response = self
            .http
            .post(self.messages_url())
            .basic_auth(&self.sms.account_sid, Some(&self.sms.auth_token))
            .form(&[
                ("To", to.as_str()),
                ("From", self.sms.from_number.as_str()),
                ("Body", render_password_changed_body()),
            ])
            .send()
            .await
            .map_err(|_| provider_refused(PROVIDER_UNREACHABLE))?;

        match classify(response.status()) {
            None => Ok(()),
            Some(shape) => Err(provider_refused(shape)),
        }
    }
}

/// The message text. Zero substitutions today, and its own function anyway.
pub(in crate::infrastructure::notifications) fn render_password_changed_body() -> &'static str {
    PASSWORD_CHANGED_TEXT
}

/// Classify a provider response by status alone: `None` is success, `Some(shape)` is a failure
/// and the fixed text that names it (§10).
fn classify(status: StatusCode) -> Option<&'static str> {
    if status.is_success() {
        None
    } else if status.is_client_error() {
        Some(MESSAGE_REJECTED)
    } else if status.is_server_error() {
        Some(PROVIDER_UNAVAILABLE)
    } else {
        Some(UNCLASSIFIED_STATUS)
    }
}

/// Log the shape of a failed send where it is computed, and return a value carrying nothing but
/// the channel.
fn provider_refused(shape: &'static str) -> AppError {
    tracing::warn!(
        channel = "sms",
        shape,
        "the SMS provider did not accept the message; the client's own message, the request URL \
         and the provider's response body are all withheld"
    );

    AppError::Notify { channel: "sms" }
}

/// The fixed error returned when `reqwest` will not build a client at all.
fn client_rejected() -> AppError {
    AppError::Database(DbErr::Conn(RuntimeErr::Internal(
        "the SMS HTTP client could not be built; this is a TLS or resolver initialisation \
         failure rather than a bad [sms] value, since base_url, from_number and timeout_secs \
         are all validated separately at boot. The library's message is withheld because a \
         reqwest error renders the request URL, which carries the provider account identifier \
         (outbound-notifications technical-spec §13)."
            .to_owned(),
    )))
}

/// Prints an opaque placeholder for the client and the one setting that is neither a secret, a
/// credential-adjacent identifier, nor PII.
impl fmt::Debug for SmsClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmsClient")
            .field("http", &"reqwest::Client")
            .field("timeout_secs", &self.sms.timeout_secs)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
#[path = "../../../../tests/infrastructure/notifications/sms/client.rs"]
mod tests;
