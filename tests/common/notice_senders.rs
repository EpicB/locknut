//! The three [`IEmailSender`] doubles the notice tests drive: one that **refuses** the notice,
//! one that **parks** it, and one that offers it to a **real relay on a closed port**.
//!
//! They were `tests/notifications.rs`'s own until the background-task-runner slice gave the
//! password-changed notice a second sender — the worker's delivery pass — and a second test
//! binary to drive it from (spec 2026-09-21-background-task-runner §17). Nothing about them
//! changed in the move except the visibility it requires and the `common::` paths that became
//! `super::`; every test that drove them before drives them unedited.
//!
//! Each **wraps** [`CapturingEmailSender`](super::CapturingEmailSender) rather than replacing
//! it. The reset message is captured normally in all three, because that capture is the only
//! path from "a code was issued" to "present that code"; only the **notice** behaves
//! differently, and which difference a test wants is the question it is asking:
//!
//! | Double | The notice | What only this one can answer |
//! |---|---|---|
//! | [`RefusingNoticeSender`] | recorded, then `AppError::Notify` | what a refused send does to what the client sees, and to the row that owed the notice |
//! | [`GatedNoticeSender`] | parked on a semaphore until the test opens it | whether a caller **entered** the send at all, and what a caller that cannot finish one does — structurally, not by stopwatch |
//! | [`RelayRefusingNoticeSender`] | recorded, then offered to a real [`MailTransport`] aimed at a port nothing is listening on | what `src/infrastructure/notifications/email/mail.rs` itself renders and logs when a relay refuses |
//!
//! **The bare criterion numbers and `§` references in the docs below are
//! `tests/notifications.rs`'s**, which is where these three were written: spec
//! 2026-08-02-outbound-notifications and its technical spec. They travelled with the items
//! rather than being rewritten, so the argument a reader finds here is the one that was made
//! for it.
//!
//! [`IEmailSender`]: rust_backend::core::notifications::email::IEmailSender
//! [`MailTransport`]: rust_backend::infrastructure::notifications::MailTransport

use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use rust_backend::core::notifications::email::IEmailSender;
use rust_backend::core::settings::config::SmtpSettings;
use rust_backend::core::settings::error::AppError;
use rust_backend::infrastructure::notifications::MailTransport;
use tokio::sync::Semaphore;

/// An [`IEmailSender`] that delivers the reset message and **refuses the notice**, exactly as a
/// relay that rejects that one envelope does.
///
/// Criterion 7 is about the *notice's* failure, so only the notice fails here: the reset
/// message is delivered normally, which is also how the test reads the code out. The
/// both-messages-refused sink is `tests/password_reset.rs`'s `RefusingEmailSender`, where the
/// question is what the reset flow does when its own message is refused.
///
/// The error is the value `notifications/email/mail.rs::relay_refused` produces for a refused relay:
/// [`AppError::Notify`] on the `"email"` channel (the 2026-08-03 amendment to §14). A
/// stand-in for the production failure that has stopped resembling it is a stand-in for
/// nothing. It records the attempt *before* failing, so a test can tell "the send was refused"
/// from "the send never happened" — which are the same empty capture otherwise, and only one of
/// them is criterion 7.
#[derive(Clone, Default)]
pub struct RefusingNoticeSender(pub super::CapturingEmailSender);

#[async_trait]
impl IEmailSender for RefusingNoticeSender {
    async fn send_password_reset(
        &self,
        to: &str,
        code: &str,
        ttl: StdDuration,
        max_attempts: u32,
    ) -> Result<(), AppError> {
        self.0
            .send_password_reset(to, code, ttl, max_attempts)
            .await
    }

    async fn send_password_changed(&self, to: &str) -> Result<(), AppError> {
        self.0.send_password_changed(to).await?;

        Err(AppError::Notify { channel: "email" })
    }
}

/// An [`IEmailSender`] whose **notice send parks** until the test lets it through.
///
/// A gate with **zero permits** and a count of arrivals, which between them turn three
/// questions that look like stopwatches into structural ones. "The response came back in under
/// N milliseconds" is a measurement, and a measurement on a loaded machine is a flake with a
/// plausible story; "nothing can have completed, and here is who arrived" is not.
///
/// | Asked by | The question | Answered by |
/// |---|---|---|
/// | `tests/notifications.rs` (criterion 6, re-read under background-task-runner §16) | does the reset **enter** the send at all? | [`Self::arrived`] is still `0` when the response is in hand |
/// | `tests/worker.rs` (criterion 8) | what does a pass do about a send that never returns? | the pass ends at `send_timeout_secs` with the gate never opened |
/// | `tests/worker.rs` (criterion 25) | does a send in flight at shutdown get to finish? | [`Self::open`] after the signal, and the notice lands |
///
/// The first of those is **not** the question this double was built for, and the difference is
/// worth stating because the assertion changed shape with it. It used to prove the response did
/// not *wait* for the send: the send was a `tokio::spawn` (D31 §15), the test waited for
/// [`Self::arrived`] to reach 1 — launched and parked — and then asserted the capture was still
/// empty. The spawn is gone (background-task-runner §4), the reset queues a row instead, and
/// arrival is now the thing asserted **absent**: a caller that never arrives at a gate that
/// would park anybody is a send that was never entered, which is stronger and needs no waiting
/// at all.
///
/// [`Self::arrived`] stays load-bearing either way, in both directions. Where a send is expected
/// it separates "the send was parked" from "the send never happened", which are the same empty
/// capture otherwise; where none is expected it is the assertion itself.
///
/// The reset message is not gated: it is how the test gets a code, and gating it would only
/// mean parking the setup.
#[derive(Clone)]
pub struct GatedNoticeSender {
    /// Both captures, written *after* the gate lets a notice through — so an entry here means a
    /// send completed, never that one started.
    pub sent: super::CapturingEmailSender,

    /// Zero permits until the test adds one. Held as an `Arc` so the test and the state's
    /// `Arc<dyn IEmailSender>` share the one gate.
    gate: Arc<Semaphore>,

    /// How many notice sends have reached the gate. Incremented before parking.
    arrived: Arc<AtomicUsize>,
}

impl GatedNoticeSender {
    /// A sink with an empty capture and a closed gate.
    pub fn new() -> Self {
        Self {
            sent: super::CapturingEmailSender::new(),
            gate: Arc::new(Semaphore::new(0)),
            arrived: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Lets exactly one parked send through.
    pub fn open(&self) {
        self.gate.add_permits(1);
    }

    /// How many notice sends have reached the gate, completed or still parked.
    pub fn arrived(&self) -> usize {
        self.arrived.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl IEmailSender for GatedNoticeSender {
    async fn send_password_reset(
        &self,
        to: &str,
        code: &str,
        ttl: StdDuration,
        max_attempts: u32,
    ) -> Result<(), AppError> {
        self.sent
            .send_password_reset(to, code, ttl, max_attempts)
            .await
    }

    async fn send_password_changed(&self, to: &str) -> Result<(), AppError> {
        self.arrived.fetch_add(1, Ordering::SeqCst);

        let _permit = self
            .gate
            .acquire()
            .await
            .expect("the gate is never closed while a send is parked on it");

        self.sent.send_password_changed(to).await
    }
}

/// An [`IEmailSender`] whose reset message lands in a capture and whose **notice goes to a real
/// [`MailTransport`] pointed at a port nothing is listening on**.
///
/// The difference from [`RefusingNoticeSender`] above is the whole reason this exists, and it is
/// not a stylistic one. That sink *returns* `AppError::Notify { channel: "email" }` — the right
/// stand-in for criterion 7, whose subject is what the client sees. It renders no body and
/// reaches no line of `src/infrastructure/notifications/email/mail.rs`, so a log assertion against it would be asserting
/// that a test double is quiet.
///
/// This one substitutes only the relay's *socket*. `build_password_changed_message` renders the
/// real subject and the real body, `envelope::build` parses the real recipient, lettre really
/// attempts a connection, and `relay_refused` really classifies the failure and writes its WARN
/// — which is the line criteria 13 and 14 are about.
///
/// The reset message is *not* sent through the relay: it is how the test gets a code, and a
/// refused one would leave nothing to reset with. So the reset code reaches the buffer's world
/// through the capture, exactly as every other test in this file gets it.
#[derive(Clone)]
pub struct RelayRefusingNoticeSender {
    /// Both captures. The reset message is served entirely from here; the notice is recorded
    /// here *and* offered to the relay, so a test can tell "the send was refused" from "the send
    /// never happened".
    pub sent: super::CapturingEmailSender,

    /// The real transport, aimed at a closed port. Held so the criterion 14 test can call it
    /// directly and hold the `AppError` the spawned path swallows.
    pub relay: MailTransport,
}

impl RelayRefusingNoticeSender {
    /// A sink whose relay is the committed dev SMTP configuration with the host and port
    /// replaced by a loopback address nothing is bound to.
    ///
    /// The port is one the OS has just handed out and released, so the connect is **refused**
    /// immediately rather than resolving a name or waiting out a deadline — the same arrangement
    /// `tests/sms.rs::a_provider_that_is_not_listening_is_a_failure_rather_than_a_panic` uses,
    /// with the same caveat: a port freed a microsecond ago could in principle be taken by
    /// another process first, which would make this fail in the direction of a *different*
    /// relay failure, and there is no race-free arrangement that does not assume some port is
    /// free.
    ///
    /// Which of `relay_refused`'s eight classifications comes out is deliberately not asserted
    /// anywhere here. Every one of them is a `&'static str` written in that file, so the
    /// property this section is about holds for all eight identically; `src/infrastructure/notifications/email/mail.rs`'s
    /// own unit tests are where the split is pinned.
    ///
    /// Installs the subscriber before the transport can emit, so this is safe to call from a
    /// test that builds no [`TestApp`].
    pub fn new() -> Self {
        let _ = super::captured_logs();

        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let port = listener
            .local_addr()
            .expect("the bound address is readable")
            .port();
        drop(listener);

        // `tls = "none"` in the fixture, so this is `builder_dangerous` — plaintext, no
        // handshake to fail before the connection does, and no certificate for a loopback
        // address to be wrong about.
        let settings = SmtpSettings {
            host: "127.0.0.1".to_owned(),
            port,
            ..super::mock_settings().smtp
        };

        Self {
            sent: super::CapturingEmailSender::new(),
            relay: MailTransport::build(&settings)
                .expect("a plaintext transport builds from the fixture settings"),
        }
    }
}

#[async_trait]
impl IEmailSender for RelayRefusingNoticeSender {
    async fn send_password_reset(
        &self,
        to: &str,
        code: &str,
        ttl: StdDuration,
        max_attempts: u32,
    ) -> Result<(), AppError> {
        self.sent
            .send_password_reset(to, code, ttl, max_attempts)
            .await
    }

    async fn send_password_changed(&self, to: &str) -> Result<(), AppError> {
        self.sent.send_password_changed(to).await?;

        self.relay.send_password_changed(to).await
    }
}
