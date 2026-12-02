//! The delivery worker: one pass over the outbox, and the retry schedule behind it
//! (spec 2026-09-21-background-task-runner §7, §8, §14; D67 — **bare `§` references in this
//! module are to that spec**).

use std::fmt;
use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ActiveModelBehavior, ActiveModelTrait, ColumnTrait, DbErr, IntoActiveModel, RuntimeErr,
};
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use crate::core::entities::{outbox_message, password_reset_code, refresh_token, user};
use crate::core::enums::OutboxKind;
use crate::core::notifications::email::IEmailSender;
use crate::core::settings::config::Settings;
use crate::core::settings::error::AppError;
use crate::core::settings::session::SessionContext;
use crate::infrastructure::persistence::{MAX_PAGE_SIZE, Q, RepositoryEntity, RepositoryFactory};

/// What one delivery pass did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// Nothing was due, or another worker won the claim. No message was sent.
    Idle,
    /// One message was handed to the relay, accepted, and recorded as delivered.
    Delivered,
    /// The send failed or timed out, the budget of pick-ups is not spent, and the row is
    /// pending again at `now + retry_delay(…)`.
    Rescheduled,
    /// The message is undeliverable and is marked so. The row is **kept**: it is the only
    /// record that a security notice never arrived (§8.3), and only an operator removes it.
    Buried,
}

/// What one sweep pass did: the rows it deleted, and the one number it only observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SweepReport {
    /// Delivered notices deleted from `outbox_messages` — rows whose `delivered_at` is older
    /// than the retention window. Zero when the sweep's deletions are switched off, and zero
    /// when there was nothing old enough; the two are told apart by the log, not by this
    /// number.
    pub outbox_messages: u64,
    /// Refresh tokens deleted from `refresh_tokens` — rows whose `expires_at` is older than
    /// the retention window, live or spent, because both are equally dead once the expiry has
    /// passed (§9, §18.5).
    pub refresh_tokens: u64,
    /// Reset codes deleted from `password_reset_codes` — rows whose `expires_at` is older than
    /// the retention window, whatever killed them and whether anything did: past the expiry a
    /// live code and a redeemed one are equally unusable (§9, §18.5).
    pub password_reset_codes: u64,
    /// Undeliverable notices **counted and not touched**: `failed_at` set and `delivered_at`
    /// null (§8.3). Reported on every pass whether or not `sweep_enabled` — the switch
    /// governs deletion, never observation — and logged at WARN for as long as it is not
    /// zero, because each one is an account holder who was never told (criterion 9).
    pub undeliverable: u64,
}

impl SweepReport {
    /// Rows this pass actually deleted, across every table it swept.
    pub fn deleted_total(&self) -> u64 {
        self.outbox_messages
            .saturating_add(self.refresh_tokens)
            .saturating_add(self.password_reset_codes)
    }
}

/// Rows one sweep pass reads and hard-deletes from each table, per instance (§9).
pub const SWEEP_BATCH: u64 = MAX_PAGE_SIZE;

/// The batch ceiling has to be one the query builder will actually honour, and the failure it
/// would otherwise cause is silent, so it is a **compile** error rather than a test.
const _: () = {
    assert!(
        SWEEP_BATCH <= MAX_PAGE_SIZE,
        "SWEEP_BATCH above MAX_PAGE_SIZE is clamped away by `QueryOptions::take`, and a batch \
         that can never fill never logs that more rows remain"
    );
    assert!(SWEEP_BATCH > 0, "a zero batch sweeps nothing, forever");
};

/// Seconds in a day, for turning `retention_days` into a span.
const SECONDS_PER_DAY: u64 = 86_400;

/// The background delivery worker.
pub struct Worker {
    /// The only way this file reaches the database (CLAUDE rule 7). Never a connection.
    db: RepositoryFactory,
    /// The same `Arc<dyn IEmailSender>` the auth service holds; `main` clones it before that
    /// service moves it (spec task 18). Which implementation it is — the SMTP transport or a
    /// capturing sink — is decided by whoever assembles the process, never by a flag in here.
    mail: Arc<dyn IEmailSender>,
    /// Read per pass rather than copied into fields, so the worker's numbers are the same
    /// values `validate_worker` checked at boot and there is one place they live (§12).
    settings: Arc<Settings>,
}

impl Worker {
    /// Assembles a worker over the process's repository factory, mail sender and settings.
    pub fn new(
        db: RepositoryFactory,
        mail: Arc<dyn IEmailSender>,
        settings: Arc<Settings>,
    ) -> Self {
        Self { db, mail, settings }
    }

    /// The worker's entire schedule: two intervals, ticking until the process says stop (§10).
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        let worker = Arc::new(self);

        let poll_period = tick_period(
            worker.settings.worker.poll_interval_secs,
            "worker.poll_interval_secs",
        );
        let sweep_period = tick_period(
            worker.settings.worker.sweep_interval_secs,
            "worker.sweep_interval_secs",
        );

        let mut poll = tokio::time::interval(poll_period);
        poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut sweep = tokio::time::interval(sweep_period);
        sweep.set_missed_tick_behavior(MissedTickBehavior::Delay);

        tracing::info!(
            poll_interval_secs = poll_period.as_secs(),
            sweep_interval_secs = sweep_period.as_secs(),
            sweep_enabled = worker.settings.worker.sweep_enabled,
            "the delivery worker started"
        );

        loop {
            if stopping(&shutdown) {
                break;
            }

            let tick = tokio::select! {
                biased;

                _changed = shutdown.changed() => continue,

                _ = poll.tick() => Tick::Poll,
                _ = sweep.tick() => Tick::Sweep,
            };

            let handle = {
                let worker = Arc::clone(&worker);
                let shutdown = shutdown.clone();
                tokio::spawn(async move {
                    match tick {
                        Tick::Poll => worker.drain(&shutdown).await,
                        Tick::Sweep => worker.sweep(Utc::now()).await.map(|_report| ()),
                    }
                })
            };

            match handle.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(
                    tick = tick.name(),
                    error = %error,
                    "the worker's tick ended on a database error; it is backing off until the \
                     next one. This line says what the loop did — whatever happened to an \
                     individual notice was logged by the pass that knows it"
                ),
                Err(join) if join.is_panic() => tracing::error!(
                    tick = tick.name(),
                    "a worker tick panicked; the loop carried on and the next tick runs as \
                     usual. The panic payload is deliberately not logged: it is arbitrary text \
                     from arbitrary depth and may carry anything the process was holding \
                     (§14). A notice claimed by that pass spent an attempt and is sent again \
                     once its lease expires"
                ),
                Err(_cancelled) => tracing::warn!(
                    tick = tick.name(),
                    "a worker tick was cancelled before it finished, which means the runtime \
                     is being torn down. A notice claimed by that pass is sent again once its \
                     lease expires"
                ),
            }
        }

        tracing::info!("the delivery worker stopped");
    }

    /// One poll tick: deliver due notices until there is a reason to stop (§10, §8.1).
    ///
    /// # Errors
    /// Returns whatever [`deliver_next`](Self::deliver_next) returned: [`AppError::Database`],
    /// for a failed claim, account read or settle, or for an instant that is not representable.
    async fn drain(&self, shutdown: &watch::Receiver<bool>) -> Result<(), AppError> {
        let mut delivered: u64 = 0;

        let ending = loop {
            if stopping(shutdown) {
                break "the shutdown signal arrived, so nothing further was claimed";
            }

            match self.deliver_next(Utc::now()).await? {
                Delivery::Delivered => delivered = delivered.saturating_add(1),
                Delivery::Idle => break "the queue held nothing due",
                Delivery::Rescheduled => {
                    break "a send failed and the notice is due again, so the rest of the \
                           backlog waits for the next tick (§8.1)";
                }
                Delivery::Buried => {
                    break "a notice was marked undeliverable, so the rest of the backlog waits \
                           for the next tick (§8.1)";
                }
            }
        };

        tracing::debug!(delivered, ending, "the delivery poll tick finished");

        Ok(())
    }

    /// One delivery pass, judged entirely against `now` (§7.2).
    ///
    /// # Errors
    /// Returns [`AppError::Database`] when **the database** failed — the claim, the account
    /// read or a settle — or when an instant this pass had to compute is outside the
    /// representable range (the coarse internal fault, `web/extensions/jwt.rs::sign`'s precedent). **A
    /// send failure is never an error here**: a refusal and a timeout are `Ok` outcomes, for
    /// the reason the module doc gives.
    pub async fn deliver_next(&self, now: DateTime<Utc>) -> Result<Delivery, AppError> {
        let worker = &self.settings.worker;

        let lease_until = instant_after(
            now,
            StdDuration::from_secs(worker.lease_secs),
            "the claim's lease",
        )?;
        let Some(claimed) = self
            .db
            .repository::<outbox_message::Entity>(&SessionContext::anonymous())
            .claim_next(now, lease_until)
            .await?
        else {
            return Ok(Delivery::Idle);
        };

        let message_id = claimed.outbox_message_id;

        let attempts = u32::try_from(claimed.attempts).map_err(|_| {
            internal_fault(
                "the claimed attempt count",
                "the column holds a negative number, which no writer in this repository \
                 produces",
            )
        })?;

        if attempts > worker.max_attempts {
            self.bury(message_id, now).await?;
            tracing::error!(
                message_id,
                kind = ?claimed.kind,
                user_id = claimed.user_id,
                attempts,
                max_attempts = worker.max_attempts,
                "the notice is undeliverable: its budget of pick-ups was already spent by \
                 claims that recorded no outcome, so it is marked and not sent. The attempts \
                 field counts pick-ups, not sends — this notice may have reached the relay \
                 fewer times than that, or never. The row is kept — it is the only record \
                 that the account holder was never told — and an operator re-queues or \
                 discards it with the statements in the README"
            );
            return Ok(Delivery::Buried);
        }

        let account = self
            .db
            .repository::<user::Entity>(&SessionContext::anonymous())
            .get_single(
                Q::<user::Entity>::new()
                    .filter(user::Column::UserId.eq(claimed.user_id))
                    .include_deleted(),
            )
            .await?;

        let Some(account) = account else {
            self.bury(message_id, now).await?;
            tracing::error!(
                message_id,
                kind = ?claimed.kind,
                user_id = claimed.user_id,
                attempts,
                "the notice is undeliverable: there is no account row to address it to, so \
                 nothing was sent. This requires the foreign key to have been dropped, and \
                 the row is kept as the record that the notice never arrived"
            );
            return Ok(Delivery::Buried);
        };

        let send_timeout = StdDuration::from_secs(worker.send_timeout_secs);
        let sent = match claimed.kind {
            OutboxKind::PasswordChanged => {
                let send = self.mail.send_password_changed(&account.email);
                tokio::time::timeout(send_timeout, send).await
            }
        };

        let failure = match sent {
            Ok(Ok(())) => {
                if let Err(error) = self.mark_delivered(message_id, now).await {
                    tracing::error!(
                        message_id,
                        kind = ?claimed.kind,
                        user_id = claimed.user_id,
                        attempts,
                        error = %error,
                        "the notice was sent and could not be recorded, and it will be sent \
                         again after its lease expires. This is the at-least-once guarantee: \
                         the account holder may receive the notice twice"
                    );
                    return Err(error);
                }

                tracing::debug!(
                    message_id,
                    kind = ?claimed.kind,
                    user_id = claimed.user_id,
                    attempts,
                    "the notice was delivered"
                );
                return Ok(Delivery::Delivered);
            }
            Ok(Err(error)) => SendFailure::Refused(error),
            Err(_elapsed) => SendFailure::TimedOut(send_timeout),
        };

        if attempts >= worker.max_attempts {
            self.bury(message_id, now).await?;
            tracing::error!(
                message_id,
                kind = ?claimed.kind,
                user_id = claimed.user_id,
                attempts,
                max_attempts = worker.max_attempts,
                failure = %failure,
                "the notice is undeliverable: its last attempt failed and its budget of \
                 pick-ups is spent. The attempts field counts pick-ups, not sends — a pass \
                 that died before its send spent one too, so this notice may have reached the \
                 relay fewer times than that. The row is kept — it is the only record that \
                 the account holder was never told — and an operator re-queues or discards \
                 it with the statements in the README"
            );
            return Ok(Delivery::Buried);
        }

        let delay = retry_delay(
            attempts,
            StdDuration::from_secs(worker.retry_base_secs),
            StdDuration::from_secs(worker.retry_max_secs),
        );
        let due_again = instant_after(now, delay, "the retry delay")?;
        self.reschedule(message_id, due_again).await?;
        tracing::warn!(
            message_id,
            kind = ?claimed.kind,
            user_id = claimed.user_id,
            attempts,
            max_attempts = worker.max_attempts,
            retry_in_secs = delay.as_secs(),
            failure = %failure,
            "the notice was not sent; it stays pending and is due again after the delay"
        );
        Ok(Delivery::Rescheduled)
    }

    /// Records a successful hand-off: `delivered_at = now`, and nothing else.
    async fn mark_delivered(&self, message_id: i64, now: DateTime<Utc>) -> Result<(), AppError> {
        self.settle(outbox_message::ActiveModel {
            outbox_message_id: Set(message_id),
            delivered_at: Set(Some(now)),
            ..Default::default()
        })
        .await
    }

    /// Makes the message due again at `due_again`, releasing the lease early: one column,
    /// both jobs (§5).
    async fn reschedule(&self, message_id: i64, due_again: DateTime<Utc>) -> Result<(), AppError> {
        self.settle(outbox_message::ActiveModel {
            outbox_message_id: Set(message_id),
            next_attempt_at: Set(due_again),
            ..Default::default()
        })
        .await
    }

    /// Marks the message undeliverable: `failed_at = now`, and nothing else. The row is never
    /// deleted by this process (§8.3).
    async fn bury(&self, message_id: i64, now: DateTime<Utc>) -> Result<(), AppError> {
        self.settle(outbox_message::ActiveModel {
            outbox_message_id: Set(message_id),
            failed_at: Set(Some(now)),
            ..Default::default()
        })
        .await
    }

    /// The one write path for all three settles: the generic `update`, by primary key,
    /// unfenced.
    async fn settle(&self, message: outbox_message::ActiveModel) -> Result<(), AppError> {
        self.db
            .repository::<outbox_message::Entity>(&SessionContext::anonymous())
            .update(message)
            .await?;
        Ok(())
    }

    /// One sweep pass, judged entirely against `now` (§9).
    ///
    /// # Errors
    /// Returns [`AppError::Database`] when a read or a delete failed, or when the retention
    /// cutoff is not a representable instant. A pass that fails partway has still durably
    /// deleted whatever it deleted before failing — there is no transaction spanning the jobs
    /// and there must not be one, because a single `UnitOfWork` over three tables would hold
    /// a write lock on every swept row for the length of the pass to buy an atomicity nothing
    /// reads. The next pass takes what this one left (D17, §9).
    pub async fn sweep(&self, now: DateTime<Utc>) -> Result<SweepReport, AppError> {
        let worker = &self.settings.worker;

        let undeliverable = self.undeliverable_count().await?;
        if undeliverable > 0 {
            tracing::warn!(
                undeliverable,
                "notices are marked undeliverable and will never be attempted again; each one \
                 is an account holder who was not told their password changed. The rows are \
                 kept and the sweep does not remove them — an operator re-queues or discards \
                 them with the statements in the README"
            );
        }

        if !worker.sweep_enabled {
            tracing::debug!(
                undeliverable,
                "the sweep's deletions are switched off; nothing was deleted and the \
                 undeliverable count above was still taken"
            );
            return Ok(SweepReport {
                undeliverable,
                ..SweepReport::default()
            });
        }

        let retention = StdDuration::from_secs(
            u64::from(worker.retention_days).saturating_mul(SECONDS_PER_DAY),
        );
        let cutoff = instant_before(now, retention, "the sweep's retention cutoff")?;

        let outbox_messages = self
            .sweep_batch::<outbox_message::Entity>(outbox_message::Column::DeliveredAt, cutoff)
            .await?;
        let refresh_tokens = self
            .sweep_batch::<refresh_token::Entity>(refresh_token::Column::ExpiresAt, cutoff)
            .await?;
        let password_reset_codes = self
            .sweep_batch::<password_reset_code::Entity>(
                password_reset_code::Column::ExpiresAt,
                cutoff,
            )
            .await?;

        let report = SweepReport {
            outbox_messages,
            refresh_tokens,
            password_reset_codes,
            undeliverable,
        };

        if report.deleted_total() > 0 {
            tracing::info!(
                outbox_messages = report.outbox_messages,
                refresh_tokens = report.refresh_tokens,
                password_reset_codes = report.password_reset_codes,
                retention_days = worker.retention_days,
                "the sweep deleted settled rows older than the retention window"
            );
        } else {
            tracing::debug!(
                retention_days = worker.retention_days,
                "the sweep found nothing older than the retention window"
            );
        }

        Ok(report)
    }

    /// How many notices are undeliverable right now: `failed_at` set **and** `delivered_at`
    /// null (§8.3).
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the count fails.
    async fn undeliverable_count(&self) -> Result<u64, AppError> {
        self.db
            .repository::<outbox_message::Entity>(&SessionContext::anonymous())
            .count(
                Q::<outbox_message::Entity>::new()
                    .filter(outbox_message::Column::FailedAt.is_not_null())
                    .filter(outbox_message::Column::DeliveredAt.is_null()),
            )
            .await
    }

    /// The whole deletion mechanism, once, generic over the entity: read up to
    /// [`SWEEP_BATCH`] rows whose `settled_at` column is older than `older_than`, oldest
    /// first, hard-delete them, return how many went.
    ///
    /// # Errors
    /// Returns [`AppError::Database`] if the read or any of the deletes fails. A delete that
    /// fails leaves earlier deletes of the same batch durably applied; the next pass reads
    /// the remainder (see [`sweep`](Self::sweep)'s note on why there is no transaction here).
    async fn sweep_batch<E>(
        &self,
        settled_at: E::Column,
        older_than: DateTime<Utc>,
    ) -> Result<u64, AppError>
    where
        E: RepositoryEntity,
        E::Model: IntoActiveModel<E::ActiveModel> + Send + Sync,
        E::ActiveModel: ActiveModelTrait<Entity = E> + ActiveModelBehavior + Send,
    {
        let entity = E::default();
        let table = entity.table_name();

        let repository = self.db.repository::<E>(&SessionContext::anonymous());

        let doomed = repository
            .get_list(
                Q::<E>::new()
                    .filter(settled_at.lt(older_than))
                    .order_asc(settled_at)
                    .take(SWEEP_BATCH),
            )
            .await?;

        let found = u64::try_from(doomed.len()).unwrap_or(u64::MAX);

        let deleted = repository
            .delete_range(
                doomed
                    .into_iter()
                    .map(IntoActiveModel::into_active_model)
                    .collect(),
                true,
            )
            .await?;

        if found >= SWEEP_BATCH {
            tracing::info!(
                table,
                found,
                deleted,
                batch = SWEEP_BATCH,
                "the sweep filled its batch on this table, so more rows are older than the \
                 retention window than one pass removes; consecutive passes saying this are \
                 the signal to move to a set-based delete"
            );
        }

        Ok(deleted)
    }
}

/// Which of the loop's two intervals fired (§10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tick {
    /// The delivery poll: drain due notices until there is a reason to stop.
    Poll,
    /// The scheduled sweep: delete settled rows past the retention window, and count the
    /// undeliverable ones.
    Sweep,
}

impl Tick {
    /// The word that names this tick in a log line.
    fn name(self) -> &'static str {
        match self {
            Self::Poll => "delivery",
            Self::Sweep => "sweep",
        }
    }
}

/// Whether the process has asked the worker to stop (§10).
fn stopping(shutdown: &watch::Receiver<bool>) -> bool {
    *shutdown.borrow() || shutdown.has_changed().is_err()
}

/// The period the loop runs an interval at when the setting says zero: one second, the
/// smallest period the timer accepts.
const ZERO_PERIOD_FLOOR: StdDuration = StdDuration::from_secs(1);

/// The period for one of the loop's intervals: the configured seconds, never zero.
fn tick_period(configured_secs: u64, setting: &'static str) -> StdDuration {
    if configured_secs == 0 {
        tracing::warn!(
            setting,
            floor_secs = ZERO_PERIOD_FLOOR.as_secs(),
            "a worker interval is configured as zero seconds, which the timer refuses; the \
             loop is running it at the floor instead. This configuration is rejected at boot, \
             so reaching this line means these settings were assembled without that check"
        );
        return ZERO_PERIOD_FLOOR;
    }

    StdDuration::from_secs(configured_secs)
}

/// How long a message that has made `attempts` attempts waits before the next one:
/// `min(base × 2^(attempts − 1), max)`, saturating (§8.1).
pub fn retry_delay(attempts: u32, base: StdDuration, max: StdDuration) -> StdDuration {
    let doublings = attempts.saturating_sub(1);

    2_u32
        .checked_pow(doublings)
        .and_then(|factor| base.checked_mul(factor))
        .unwrap_or(max)
        .min(max)
}

/// Which way a send failed, for the one field of the WARN and ERROR lines that describes it.
enum SendFailure {
    /// The sender returned an error: the relay refused the message, or it could not be
    /// assembled from configuration and the address.
    Refused(AppError),
    /// The send did not finish inside the configured deadline and was abandoned. Carries the
    /// deadline so the line says which number to look at.
    TimedOut(StdDuration),
}

impl fmt::Display for SendFailure {
    /// Both arms are fixed text written in this repository (§14).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(error) => write!(f, "the sender refused the message: {error}"),
            Self::TimedOut(deadline) => write!(
                f,
                "the send did not finish within the configured send timeout of {} s",
                deadline.as_secs()
            ),
        }
    }
}

/// `now + delay`, or the coarse internal fault if that instant is not representable.
///
/// # Errors
/// Returns the coarse internal [`AppError::Database`], after `web/extensions/jwt.rs::sign`'s precedent
/// for an unrepresentable expiry. No new variant: a configuration that says "retry in four
/// hundred million years" is a server defect, not a condition a client can cause or a handler
/// can render.
fn instant_after(
    now: DateTime<Utc>,
    delay: StdDuration,
    what: &'static str,
) -> Result<DateTime<Utc>, AppError> {
    let delay = Duration::from_std(delay).map_err(|_| {
        internal_fault(
            what,
            "the configured span is outside the representable range",
        )
    })?;

    now.checked_add_signed(delay).ok_or_else(|| {
        internal_fault(
            what,
            "adding the configured span to the pass's instant leaves the representable range",
        )
    })
}

/// `now − span`, or the coarse internal fault if that instant is not representable.
///
/// # Errors
/// Returns the coarse internal [`AppError::Database`], for [`instant_after`]'s reason: a
/// retention window a hundred million years wide is a server defect, not a condition a client
/// can cause or a handler can render.
fn instant_before(
    now: DateTime<Utc>,
    span: StdDuration,
    what: &'static str,
) -> Result<DateTime<Utc>, AppError> {
    let span = Duration::from_std(span).map_err(|_| {
        internal_fault(
            what,
            "the configured span is outside the representable range",
        )
    })?;

    now.checked_sub_signed(span).ok_or_else(|| {
        internal_fault(
            what,
            "subtracting the configured span from the pass's instant leaves the representable \
             range",
        )
    })
}

/// The coarse internal fault `web/extensions/jwt.rs::sign` returns for an unrepresentable expiry, in
/// this file's words.
fn internal_fault(stage: &str, detail: &str) -> AppError {
    AppError::Database(DbErr::Conn(RuntimeErr::Internal(format!(
        "worker {stage} failed as an internal server fault: {detail}"
    ))))
}

#[cfg(test)]
#[path = "../../../tests/utilities/workflows/worker.rs"]
mod tests;
