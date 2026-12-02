//! **The delivery tier, the sweep tier and the loop tier** for `Worker::deliver_next`,
//! `Worker::sweep` and `Worker::run` (tasks.md boxes 10, 15 and 17, technical-spec §17 tiers 6
//! and 7; spec.md §5 criteria 5, 6, 7, 8, 9, 10, 11, 12, 13, 15, 19–23, 24, 25 and 28). **Bare
//! `§` references in this file are to
//! the `2026-09-21-background-task-runner` technical spec.**
//!
//! A **real [`Worker`]** — the production struct, over a real migrated Postgres, over a
//! [`RepositoryFactory`] it built itself — driven one pass at a time against a test sender.
//! Nothing here is a mock of the worker: the only substitution is the relay, which is the one
//! thing a test cannot have. The sweep tier adds one more real component, and for the same
//! reason: criterion 20 is about **the refusal a client receives**, so the two presentations it
//! compares go through the production [`AuthService`], not through a repository call standing in
//! for one (see [`auth_over`]). The loop tier substitutes nothing at all beyond the relay: it
//! spawns the production [`Worker::run`] and stops it with a real `watch` channel.
//!
//! What each pass is judged against is an **argument**, so the schedule, the lease and the
//! budget are all reachable by moving `now` instead of waiting (§17). The two exceptions are
//! criterion 8 and the whole loop tier, below.
//!
//! # The criteria, and where each one is
//!
//! | Criterion | Test |
//! |---|---|
//! | 5 — one pass, exactly one message, to the row's address; a second finds nothing | [`one_pass_sends_exactly_one_notice_and_a_second_pass_finds_nothing_to_do`] |
//! | 6 — a pass before the notice is due does nothing | [`a_pass_before_the_notice_is_due_sends_nothing_and_spends_nothing`] |
//! | 7 (other half) — the row's due time moves by exactly `retry_delay` | [`each_failed_send_moves_the_due_time_by_exactly_the_retry_delay`] |
//! | 8 — a send that never returns is abandoned at the timeout and counted | [`a_send_that_never_returns_is_abandoned_at_the_configured_send_timeout`] |
//! | 9 (first half) — budget spent → kept, marked, never claimed again, one ERROR | [`a_notice_whose_budget_is_spent_is_kept_marked_and_never_claimed_again`] |
//! | 10 — the documented re-queue statement puts a dead letter back to work | [`a_dead_letter_re_queued_with_the_documented_statement_is_delivered_by_the_next_pass`] |
//! | 11 (pass half) — a claim that recorded nothing is recovered after its lease | [`a_notice_claimed_by_a_worker_that_recorded_nothing_is_sent_after_its_lease`] |
//! | 11 (pass half) — claims alone over the budget bury **without** a send | [`a_notice_whose_claims_alone_exceed_the_budget_is_buried_without_a_send`] |
//! | 12 — delivered is recorded only after success; a failed record is sent again | [`a_notice_that_could_not_be_recorded_is_sent_again_once_its_lease_passes`] |
//! | 13 — a soft-deleted account still receives its notice | [`an_account_soft_deleted_after_the_reset_still_receives_its_notice`] |
//! | 15 — two workers drain one queue: every notice once, none twice | [`two_workers_draining_one_queue_deliver_every_notice_exactly_once`] |
//! | §7.2 step 3 — no account row → bury, one ERROR, no send | [`a_message_whose_account_row_is_gone_is_buried_with_no_send`] |
//! | §7.2 step 1's fault — a negative count fails the pass, sends nothing, and self-corrects | [`a_negative_attempt_count_fails_the_pass_and_is_counted_back_towards_zero`] |
//! | 19 — old delivered goes; young delivered, pending and undeliverable stay | [`a_sweep_deletes_old_delivered_notices_and_leaves_every_other_kind_alone`] |
//! | §8.3's gloss — a **double-marked** row is swept as delivered and counted as neither | [`a_double_marked_notice_is_swept_as_delivered_and_is_not_counted_as_undeliverable`] |
//! | 20 (refresh tokens) — the same refusal after the row is swept as before | [`an_expired_refresh_token_is_refused_identically_after_the_sweep_deletes_its_row`] |
//! | 20 (reset codes) — the same refusal after the row is swept as before | [`an_expired_reset_code_is_refused_identically_after_the_sweep_deletes_its_row`] |
//! | 20's one moving number — the revoke and supersede counts shrink, and nobody reads them | [`sweeping_shrinks_the_two_counts_whose_callers_discard_them`] |
//! | 21 — two sweeps at once both succeed, and each row goes exactly once | [`two_sweeps_running_at_the_same_moment_both_succeed_and_delete_each_row_once`] |
//! | 22 and 9's count — the switch stops deletion, never the count, and never delivery | [`with_the_sweep_switched_off_nothing_is_deleted_and_the_undeliverable_count_is_still_reported`] |
//! | 23 — a backlog over one batch is worked off over passes, and the full pass says so | [`a_backlog_larger_than_one_batch_is_worked_off_over_consecutive_passes`] |
//! | 24 — an idle `run` ends promptly on the signal | [`an_idle_run_ends_promptly_when_the_shutdown_flag_is_flipped`] |
//! | 24 (other half) — a worker started after the signal claims nothing | [`a_worker_spawned_after_the_signal_claims_nothing_and_stops_at_once`] |
//! | 25 — a send in flight finishes; the notice behind it keeps its untouched budget | [`a_send_in_flight_when_the_signal_arrives_finishes_and_nothing_further_is_claimed`] |
//! | 28 — a panicking tick is one ERROR without the payload, and a later tick delivers | [`a_tick_that_panics_is_logged_without_its_payload_and_a_later_tick_delivers`] |
//! | §10's other arm — a tick's `Err` is **one WARN**, and the pass's ERROR is still the only one | [`a_tick_that_ends_on_a_database_error_is_one_warn_and_the_loop_carries_on`] |
//! | 31 — a subcommand boots the real binary and starts no worker | [`a_subcommand_boots_the_binary_and_starts_no_delivery_worker`] |
//!
//! Criterion 7's **first** half (the table of delays) is a pure unit test beside the function,
//! in `src/utilities/workflows/worker.rs`. Criterion 14 (two claimers, one row) is `tests/outbox_claim.rs`'s.
//! Criteria 26 and 27 are the process tier's, in `src/main.rs` (§17 tier 8): what the loop tier
//! can reach is the loop, not the wiring that starts and awaits it.
//!
//! **Criterion 31 is the exception, and it is at the bottom of this file** — "a subcommand
//! starts no worker" is settled by `main` *returning*, so no call inside this binary can answer
//! it and the only witness is what the real process printed. It boots the binary (tasks.md box
//! 20, §17 tier 8).
//!
//! **Both halves of criterion 20 are here** — refresh tokens *and* reset codes — because §18.5
//! was taken at its stated default and all three sweep jobs shipped (tasks 12, 13, 14). Neither
//! task 13 nor task 14 was struck, so neither half of the criterion is struck with it.
//!
//! # Every test here commits, into a private schema of its own (D26, §17)
//!
//! `testing.md` is `[HARD]` that a database test runs inside a transaction that is rolled back,
//! and D26 states the scoped exception this file takes. Its first wall is decisive and needs no
//! argument about concurrency: **a [`Worker`] holds a [`RepositoryFactory`], and there is no
//! constructor over a `DatabaseTransaction`** (§7.1, CLAUDE rule 7). A test that wanted to hand
//! one a doomed transaction has no seam to do it through, and adding one would mean changing
//! production code to suit a test.
//!
//! D26's second wall applies on top for criterion 15: two workers are two connections, and two
//! drains sharing one would serialise into two sequential passes that any implementation
//! passes.
//!
//! So each test **creates and drops its own schema**: `CREATE SCHEMA`, the real [`Migrator`]
//! inside it, pools whose `search_path` is that schema, every write committed for real, and an
//! explicit `DROP SCHEMA … CASCADE` at the end. The obligations are D26's: the schema name
//! carries its own creation time so [`drop_stale_schemas`] can tell debris from a live run, and
//! a panicking test skips its own teardown and is swept by the next run.
//!
//! **Run this suite alone**, never overlapping another `cargo test` run or a coverage run
//! against the same database. Two runs would each drop the other's schemas the moment one
//! outlived [`STALE_SCHEMA_SECS`], and the sweep cannot tell debris from a live run across
//! processes.
//!
//! One consequence of committing is worth stating, because the ERROR assertions depend on it:
//! `tracing` captures into a **single buffer per test binary**, so a line logged by one test is
//! visible to every other. Two of these tests reach the same bury arm and log the same sentence.
//! What separates them is the id in the line, which is why every schema restarts its identity
//! columns from a base of its own — see [`id_base`] and [`one_line_about`].
//!
//! # Which tests wait on the real clock, and why each has to
//!
//! Two subjects in this file are enforced against the runtime's timer rather than against an
//! argument, and no `now` moves either:
//!
//! - **Criterion 8**, the send timeout. That test runs with a **one-second**
//!   `send_timeout_secs` and a sender that never returns.
//! - **The whole loop tier.** `run` owns two intervals and reads `Utc::now()` itself (§10), so
//!   its tests run with a **one-second** `poll_interval_secs` and a sweep interval long enough
//!   that only the boot sweep fires. See [`FAST_POLL`] and [`BOOT_SWEEP_ONLY`].
//!
//! Both take the shape `tests/realtime.rs` takes for its heartbeat criteria: the smallest
//! interval the configuration can express, and never a committed default — a tier that
//! inherited `poll_interval_secs = 5` would spend five seconds per tick. Every wait is
//! **bounded**, either a [`settle_until`] poll or a `timeout` around a join, so a behaviour that
//! never happens fails by name instead of hanging the binary. Everywhere else in this file the
//! instants are literals.
//!
//! # Discretion, in the tests as well as in the code (§14, security.md §2 \[HARD\])
//!
//! No assertion message in this file prints a recipient address, a captured message, or the log
//! buffer. A failure here names a count, an id, an instant or a fixed phrase — for the reason
//! the worker's own lines do: a test that prints the buffer on failure puts every address in it
//! into CI output, and this suite's whole subject is a component that holds an address in a
//! local variable. `tests/notifications.rs::wait_for_log` prints its buffer deliberately,
//! because what it is hunting for is a secret it cannot otherwise name; nothing here needs that.
//!
//! [`Migrator`]: locknut::migrations::Migrator
//! [`AuthService`]: locknut::services::general::auth::AuthService

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration as StdDuration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use chrono::{DateTime, Duration, SubsecRound, Utc};
use sea_orm::ActiveValue::Set;
use sea_orm::{
    ColumnTrait, ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection,
    IntoActiveModel, Statement,
};
use sea_orm_migration::MigratorTrait;
use tokio::sync::{Barrier, watch};
use tokio::task::JoinHandle;

use locknut::core::entities::{outbox_message, password_reset_code, refresh_token, user};
use locknut::core::enums::{OutboxKind, UserRole};
use locknut::core::notifications::email::IEmailSender;
use locknut::core::services::general::auth::IAuthService;
use locknut::core::settings::config::Settings;
use locknut::core::settings::error::AppError;
use locknut::core::utilities::realtime::IRealtimePush;
use locknut::infrastructure::persistence::{Q, RepositoryFactory};
use locknut::migrations::Migrator;
use locknut::services::general::auth::AuthService;
use locknut::utilities::realtime::ConnectionRegistry;
use locknut::utilities::workflows::worker::{Delivery, SWEEP_BATCH, Worker, retry_delay};

use common::CapturingEmailSender;
use common::notice_senders::{GatedNoticeSender, RefusingNoticeSender};

// === The operator's re-queue statement (criterion 10, §8.3) ====================

/// **The re-queue statement, and the only copy of it in this file** (§8.3, criterion 10).
///
/// §8.3 words the operator's first move as "clear `failed_at`, zero `attempts`, set
/// `next_attempt_at` to the present", and this is that sentence as SQL. It lives here as one
/// `const` on purpose: **task 22 documents this statement and no other**, so a second copy in a
/// test body would be a second thing for the README to drift from. `README.md` quotes this
/// statement byte for byte, `$1` included, under "Re-queuing or discarding one" — whoever
/// changes one of the two changes the other, or the documented statement stops being the tested
/// one.
///
/// `now()` rather than a literal is what makes it the operator's statement rather than the
/// test's: "the present" is the database's present, which is why the pass that follows it is
/// the one place in this file whose `now` is not a fixture instant — see
/// [`an_instant_after_the_operators_present`].
const REQUEUE: &str = r#"UPDATE "outbox_messages"
   SET "failed_at" = NULL,
       "attempts" = 0,
       "next_attempt_at" = now()
 WHERE "outbox_message_id" = $1"#;

// === Fixture instants ==========================================================

/// When the fixture notice is due — the instant the enqueue writes (§4).
///
/// A literal rather than `Utc::now()`, for the reason `tests/outbox_claim.rs` gives:
/// `TIMESTAMPTZ` keeps microseconds and `DateTime<Utc>` keeps nanoseconds, so a value taken from
/// the clock comes back truncated and an equality assertion on it is a coin toss. The non-zero
/// microseconds are deliberate — the "not yet due" case below is one microsecond wide.
const DUE_AT: &str = "2026-09-21T08:30:00.123456Z";

/// One microsecond before [`DUE_AT`]: the last instant at which the notice is **not** due.
const A_MICROSECOND_EARLY: &str = "2026-09-21T08:30:00.123455Z";

/// Where a claim made at [`DUE_AT`] leases the row to, under the committed `lease_secs` of 120
/// (§12). Every test that does not override the lease can name this instant.
const LEASE_UNTIL: &str = "2026-09-21T08:32:00.123456Z";

/// One microsecond before [`LEASE_UNTIL`]: the last instant at which a claimed row is invisible
/// to everybody, including the worker that would otherwise recover it.
const A_MICROSECOND_BEFORE_THE_LEASE_ENDS: &str = "2026-09-21T08:31:59.999999Z";

/// Long enough after [`DUE_AT`] that every lease and every retry delay in this file has passed:
/// the instant a test uses to ask "and is it ever touched again?".
const A_DAY_LATER: &str = "2026-09-22T08:30:00.123456Z";

// === Fixed phrases from the worker's own log lines (§14) =======================
//
// Each is a substring of exactly one `tracing` call in `src/utilities/workflows/worker.rs`, so a phrase identifies
// an *arm*. It does not identify a *pass*: the buffer is the whole binary's, and two tests here
// reach the same arm. The message id does that, and [`one_line_about`] matches on both.

/// Step 6's bury: the last attempt failed and the budget is spent (criterion 9). Reached by two
/// tests below — the dead letter, and the re-queue that recovers one.
const BUDGET_SPENT: &str = "its last attempt failed and its budget of pick-ups is spent";

/// Step 2's bury: claims alone exceeded the budget, and nothing was sent (criterion 11).
const CLAIMS_SPENT: &str =
    "its budget of pick-ups was already spent by claims that recorded no outcome";

/// Step 5's failure to record (criterion 12).
const SENT_NOT_RECORDED: &str = "the notice was sent and could not be recorded";

/// Step 3's missing account row (§7.2 step 3).
const NO_ACCOUNT: &str = "there is no account row to address it to";

/// The timeout arm of `SendFailure`'s `Display`, with [`SEND_TIMEOUT`]'s number in it — so the
/// phrase names the setting that fired, not merely that something timed out.
const TIMED_OUT: &str = "the send did not finish within the configured send timeout of 1 s";

// === Harness constants =========================================================

/// The name every per-test schema of this file starts with, and the sweep's `LIKE` pattern.
/// Distinct from every other suite's, so no sweep can collect another's live schema.
const SCHEMA_PREFIX: &str = "test_worker_";

/// How old a leftover schema must be before the sweep drops it. Comfortably longer than a whole
/// `cargo test` run, so a concurrently running suite's live schema is never taken out from under
/// it, and short enough that the next run cleans up after a crashed one (D26).
const STALE_SCHEMA_SECS: u64 = 600;

/// The send timeout criterion 8 runs with: one second, the smallest the configuration can
/// express, and the only wall-clock wait in this file.
const SEND_TIMEOUT: StdDuration = StdDuration::from_secs(1);

/// The lease criterion 8 runs with. Longer than [`SEND_TIMEOUT`], because `validate_worker`
/// refuses a lease a legal send can outlive (§12) and a fixture that expressed a configuration
/// the boot would reject would be testing something nobody can deploy.
const TIMEOUT_TEST_LEASE_SECS: u64 = 4;

/// How many notices the two drainers of criterion 15 contest.
///
/// Six rather than two: with one notice each there is no interleaving to get wrong, and with a
/// backlog both workers claim from repeatedly, a claim that handed the same row to both would
/// have six chances to show itself as a duplicate notice.
const BACKLOG: usize = 6;

/// Distinguishes concurrently-running tests within one process.
static COUNTER: AtomicU64 = AtomicU64::new(0);

// === The private schema ========================================================

/// Seconds since the epoch, or 0 if the clock is before it.
fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A schema name carrying its own creation time, so the sweep can tell a live one from debris
/// without any shared state between processes. Digits, underscores and the prefix only — nothing
/// here can carry a quote, which is what makes the interpolation below safe.
fn unique_schema(ordinal: u64) -> String {
    format!(
        "{SCHEMA_PREFIX}{}_{}_{ordinal}",
        epoch_secs(),
        std::process::id(),
    )
}

/// Where this test's identity columns start counting.
///
/// **This is what makes `message_id=` in a log line identify a test.** Every test in this binary
/// writes into the one captured buffer, and a private schema is a fresh sequence — so without
/// this, the first message of every test is `message_id=1`, and two tests that reach the same
/// bury arm produce two indistinguishable ERROR lines. Started a thousand apart per test, the
/// ids are unique across the binary and an assertion can say *which* pass logged.
///
/// Well clear of anything the migrations seed, and `BIGINT` has room for far more tests than
/// this file will ever hold.
fn id_base(ordinal: u64) -> u64 {
    (ordinal + 1) * 1_000
}

/// Drops any same-prefix schema older than [`STALE_SCHEMA_SECS`] — best effort.
///
/// The self-heal for a panicking test, which never reaches its own teardown (D26). Every failure
/// is swallowed: two concurrent runs may pick the same victim, and losing that race is not a
/// test failure. The `\_` escapes are real — `_` is a single-character wildcard in `LIKE`, so the
/// unescaped pattern would match names that merely resemble the prefix.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_worker\_%'",
    );
    let Ok(rows) = conn.query_all_raw(listing).await else {
        return;
    };

    let now = epoch_secs();
    for row in rows {
        let Ok(name) = row.try_get::<String>("", "nspname") else {
            continue;
        };
        // Defence in depth on an identifier that came back from the database rather than from
        // `unique_schema`: a name carrying a quote could not be interpolated safely.
        if name.contains('"') {
            continue;
        }
        let created = name
            .strip_prefix(SCHEMA_PREFIX)
            .and_then(|rest| rest.split('_').next())
            .and_then(|secs| secs.parse::<u64>().ok())
            .unwrap_or(0);
        if now.saturating_sub(created) < STALE_SCHEMA_SECS {
            continue;
        }

        let _ = conn
            .execute_unprepared(&format!("DROP SCHEMA \"{name}\" CASCADE"))
            .await;
    }
}

/// One test's private, migrated schema, and the pool that seeds it.
struct PrivateSchema {
    name: String,
    conn: DatabaseConnection,
}

impl PrivateSchema {
    /// Opens the seeding pool, creates the schema, applies the **real** migration set inside it,
    /// and installs this binary's log subscriber.
    ///
    /// One connection serves as both admin and seeding pool: `SET search_path` to a schema that
    /// does not exist yet is legal in Postgres, so the pool can be opened before the
    /// `CREATE SCHEMA` its own connection then runs (`tests/outbox_claim.rs`).
    ///
    /// [`common::captured_logs`] is called here rather than in the tests that read the buffer,
    /// so that no worker in this binary can emit before the subscriber exists — a `tracing`
    /// callsite first reached with no subscriber installed caches "never enabled", and a test
    /// that installed it later would be asserting against a buffer the *first* test's lines
    /// never reached.
    async fn migrated() -> Self {
        let _ = common::captured_logs();

        let ordinal = COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = unique_schema(ordinal);
        let conn = connect_to(&name, 2).await;

        drop_stale_schemas(&conn).await;
        conn.execute_unprepared(&format!("CREATE SCHEMA \"{name}\""))
            .await
            .expect("create this test's private schema");
        Migrator::up(&conn, None)
            .await
            .expect("apply the real migration set inside this test's schema");

        let base = id_base(ordinal);
        for restart in [
            format!(r#"ALTER TABLE "users" ALTER COLUMN "user_id" RESTART WITH {base}"#),
            format!(
                r#"ALTER TABLE "outbox_messages" ALTER COLUMN "outbox_message_id" RESTART WITH {base}"#
            ),
        ] {
            conn.execute_unprepared(&restart)
                .await
                .expect("this test's identity columns start counting from its own base");
        }

        Self { name, conn }
    }

    /// A **separate** pool over the same schema, holding exactly one connection.
    ///
    /// One connection per worker, and a pool of its own rather than a second handle on the
    /// seeding pool, so that neither drainer's statements can queue behind the other's — which
    /// would serialise them and quietly turn criterion 15 into two sequential drains.
    async fn separate_pool(&self) -> DatabaseConnection {
        connect_to(&self.name, 1).await
    }

    /// Drops this test's schema and everything in it. Best effort: a panicking test never gets
    /// here, which is what [`drop_stale_schemas`] exists for.
    async fn teardown(self) {
        let _ = self
            .conn
            .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.name))
            .await;
    }
}

/// A pool of `max_connections` whose `search_path` is `schema`, with one connection established
/// eagerly so that establishing it is never part of a race.
async fn connect_to(schema: &str, max_connections: u32) -> DatabaseConnection {
    let mut options = ConnectOptions::new(common::test_database_url());
    options
        .set_schema_search_path(schema.to_owned())
        .max_connections(max_connections)
        .min_connections(1)
        // Matches `persistence::context::pool`, which sets it from `statement_logging` (false in the committed
        // tomls). It also keeps SQL text — which carries a recipient address on no statement
        // this file runs, but would carry one the day a payload column arrived — out of the
        // captured buffer (§14).
        .sqlx_logging(false);

    Database::connect(options).await.unwrap_or_else(|error| {
        panic!(
            "could not connect to the test database: {error}\n\
             Is Postgres running? Start it with `docker compose up -d`, or point \
             TEST_DATABASE_URL at a reachable database (see .env.example)."
        )
    })
}

// === Fixtures ==================================================================

/// One of this file's literal instants as a `DateTime<Utc>`.
///
/// # Panics
/// Panics on a malformed literal — every caller passes a `const` from this file, so a failure
/// here is a typo in the fixture rather than a condition under test.
fn instant(rfc3339: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(rfc3339)
        .expect("the fixture instant is valid RFC 3339")
        .with_timezone(&Utc)
}

/// An instant comfortably after the database's own `now()` — **the one instant in this file that
/// is not a literal**, and criterion 10 is the only test that uses it.
///
/// [`REQUEUE`] is the operator's statement verbatim, and it says `now()`: the re-queued row is
/// due at the *database's* present, which no literal in this file can name. So the pass that
/// follows it stands an hour past this process's present, which is past the database's by any
/// skew two containers on one host can have.
///
/// Truncated to microseconds because that is `TIMESTAMPTZ`'s resolution: an untruncated
/// `Utc::now()` carries nanoseconds that the column cannot store, and the `delivered_at`
/// assertion against it would be a coin toss.
fn an_instant_after_the_operators_present() -> DateTime<Utc> {
    (Utc::now() + Duration::hours(1)).trunc_subsecs(6)
}

/// A `users` `ActiveModel` with only the caller-supplied columns set. The key and the audit /
/// soft-delete columns are left unset, so the database assigns the key and the repository stamps
/// the audit — never this helper (CLAUDE rule 6).
fn new_user(email: &str) -> user::ActiveModel {
    user::ActiveModel {
        email: Set(email.to_owned()),
        // A syntactically-plausible Argon2id PHC string; this suite tests delivery, not hashing,
        // so the value only has to round-trip as an opaque TEXT column.
        password_hash: Set(
            "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHR2YWx1ZQ$YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4"
                .to_owned(),
        ),
        full_name: Set("Outbox Recipient".to_owned()),
        user_type: Set(UserRole::User),
        ..Default::default()
    }
}

/// A queued `outbox_messages` `ActiveModel`: the kind, the account, and when it is due — every
/// column the enqueue sets (§4).
///
/// `attempts` is left unset on purpose, so every `attempts` assertion below starts from the
/// migration's `DEFAULT 0` rather than from a value this file wrote.
fn new_message(user_id: i64, due_at: DateTime<Utc>) -> outbox_message::ActiveModel {
    outbox_message::ActiveModel {
        kind: Set(OutboxKind::PasswordChanged),
        user_id: Set(user_id),
        next_attempt_at: Set(due_at),
        ..Default::default()
    }
}

/// Inserts an account and returns the row, so a test can address assertions at the **stored**
/// email rather than at the literal it passed in.
async fn seed_account(factory: &RepositoryFactory, email: &str) -> user::Model {
    factory
        .repository::<user::Entity>(&common::anonymous_session())
        .add(new_user(email))
        .await
        .expect("the account insert succeeds")
}

/// Queues one notice for `user_id`, due at `due_at`, and returns its id.
///
/// Stamped as the account itself, which is who the reset's transaction is acting as when the
/// real enqueue runs (§4). The worker is anonymous (§7.3) and never writes this column.
async fn queue(factory: &RepositoryFactory, user_id: i64, due_at: DateTime<Utc>) -> i64 {
    factory
        .repository::<outbox_message::Entity>(&common::actor_session(&user_id.to_string()))
        .add(new_message(user_id, due_at))
        .await
        .expect("the enqueue succeeds")
        .outbox_message_id
}

/// Reads one message back by its primary key, so an assertion can be made against the **table**
/// rather than against what a call returned.
async fn read_back(factory: &RepositoryFactory, message_id: i64) -> outbox_message::Model {
    factory
        .repository::<outbox_message::Entity>(&common::anonymous_session())
        .get_single(
            Q::<outbox_message::Entity>::new()
                .filter(outbox_message::Column::OutboxMessageId.eq(message_id)),
        )
        .await
        .expect("the primary-key read succeeds")
        .expect("the message is still in the table — the worker never deletes one (§8.3)")
}

/// A real [`Worker`] over `conn`'s pool, `mail` and `settings`.
///
/// The factory is built here, exactly as `main` builds it on the serve path: the worker holds a
/// pool handle and never a connection of its own (§7.1, CLAUDE rule 7).
fn worker_over(
    conn: &DatabaseConnection,
    mail: Arc<dyn IEmailSender>,
    settings: Settings,
) -> Worker {
    Worker::new(
        RepositoryFactory::new(conn.clone()),
        mail,
        Arc::new(settings),
    )
}

/// Claims the oldest due message and records **nothing** — the whole of a worker that died
/// mid-pass (criterion 11).
///
/// A crash is the *absence* of a write, so simulating one needs no seam and no injected failure:
/// it is a claim with no settle after it, which is exactly what this is. The claim goes through
/// the same `claim_next` the worker's step 1 calls.
async fn claim_and_die(
    factory: &RepositoryFactory,
    now: DateTime<Utc>,
    lease_until: DateTime<Utc>,
) {
    factory
        .repository::<outbox_message::Entity>(&common::anonymous_session())
        .claim_next(now, lease_until)
        .await
        .expect("the claim runs")
        .expect("the message is due, so the worker that is about to die claims it");
}

/// Writes `attempts` straight into the column, which no writer in this repository does.
///
/// The arrangement for step 1's checked conversion, and the only statement in this file that
/// sets this column by hand. Bound rather than interpolated (CLAUDE rule 8), like [`requeue`]
/// above.
async fn set_attempts(conn: &DatabaseConnection, message_id: i64, attempts: i32) {
    conn.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        r#"UPDATE "outbox_messages" SET "attempts" = $1 WHERE "outbox_message_id" = $2"#,
        [attempts.into(), message_id.into()],
    ))
    .await
    .expect("the test's own schema takes a count no writer produces");
}

/// Runs [`REQUEUE`] against `message_id` — the operator's move, from the operator's side.
async fn requeue(conn: &DatabaseConnection, message_id: i64) {
    conn.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        REQUEUE,
        [message_id.into()],
    ))
    .await
    .expect("the documented re-queue statement runs");
}

// === Log assertions ============================================================

/// Asserts that **exactly one** captured line names `message_id` and contains `phrase`, that it
/// also names `user_id`, and returns it.
///
/// Both halves of the filter are needed. The buffer is the whole binary's, so `phrase` alone is
/// not enough — two tests reach step 6's bury, and their ERROR lines are word for word the same.
/// `message_id` alone is not enough either, since a single message can be logged about more than
/// once. Together they name one pass over one row, which is what [`id_base`] exists to make
/// possible.
///
/// Counting rather than searching is what makes "one ERROR line" an assertion rather than a
/// hope: a bury that logged twice, or a retry loop that reached the same arm again, is a defect
/// this catches and `contains` would not.
///
/// The `user_id` assertion is criterion 9's "naming the message and the account id", and §14's
/// whole permitted vocabulary for a line about a notice: two ids an operator can act on, and
/// never the address.
///
/// **The buffer is not printed on failure** (§14, and the module docs): a count, the phrase and
/// the ids are enough to place the failure, and the buffer holds every fixture address in the
/// binary.
///
/// The trailing spaces are load-bearing: `message_id=1000` is a prefix of `message_id=10000`,
/// and each of these fields is followed by another.
fn one_line_about(logged: &str, phrase: &str, message_id: i64, user_id: i64) -> String {
    let needle = format!("message_id={message_id} ");
    let matched: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains(phrase) && line.contains(&needle))
        .collect();

    assert_eq!(
        matched.len(),
        1,
        "expected exactly one captured line about message {message_id} containing {phrase:?}, \
         found {}. The buffer is deliberately not printed here — see this file's module docs",
        matched.len()
    );

    assert!(
        matched[0].contains(&format!("user_id={user_id} ")),
        "the line must name the account so an operator knows who was not told"
    );

    matched[0].to_owned()
}

// === Criterion 5: one pass, one message ========================================

/// One pass over one pending notice sends exactly one message, to the address on the account's
/// row, and a second pass finds nothing to do.
///
/// The whole of the healthy path, and the second pass is the half that makes it a statement
/// about *exactly* one: a delivered row is terminal, so a worker that polls every few seconds
/// for the life of the process sends the notice once and never again. `delivered_at` is asserted
/// as the pass's own `now` rather than merely present, because that is what §7.2 step 5 writes
/// and what the sweep's retention window will later be measured from (§9).
#[tokio::test]
async fn one_pass_sends_exactly_one_notice_and_a_second_pass_finds_nothing_to_do() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-one-pass@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let mail = CapturingEmailSender::new();
    let worker = worker_over(
        &schema.conn,
        Arc::new(mail.clone()),
        common::mock_settings(),
    );

    let first = worker
        .deliver_next(instant(DUE_AT))
        .await
        .expect("the delivery pass runs");
    let second = worker
        .deliver_next(instant(A_DAY_LATER))
        .await
        .expect("the second delivery pass runs");

    assert_eq!(
        (first, second),
        (Delivery::Delivered, Delivery::Idle),
        "one due notice is one delivery, and the row is terminal afterwards"
    );
    assert_eq!(
        mail.password_changed_len(),
        1,
        "exactly one message reached the relay, from two passes over one notice"
    );
    assert_eq!(
        mail.password_changed_count_for(&account.email),
        1,
        "it went to the address on the account's row, which the worker reads at send time (§7.4)"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.delivered_at, row.failed_at, row.attempts),
        (Some(instant(DUE_AT)), None, 1),
        "the settle wrote the pass's own `now` into `delivered_at`, marked nothing else, and \
         spent one attempt"
    );

    schema.teardown().await;
}

// === Criterion 6: not yet due ==================================================

/// A pass run at an instant before the notice is due does nothing at all.
///
/// `Idle` alone would be satisfied by a pass that claimed the row and put it back, so the
/// assertions that matter are the two after it: nothing was sent, and the row still carries its
/// own schedule and its untouched budget. A claim that spent an attempt on a message it declined
/// to send would bury a notice that nobody ever tried to deliver.
#[tokio::test]
async fn a_pass_before_the_notice_is_due_sends_nothing_and_spends_nothing() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-not-due@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let mail = CapturingEmailSender::new();
    let worker = worker_over(
        &schema.conn,
        Arc::new(mail.clone()),
        common::mock_settings(),
    );

    let outcome = worker
        .deliver_next(instant(A_MICROSECOND_EARLY))
        .await
        .expect("the delivery pass runs");

    assert_eq!(
        outcome,
        Delivery::Idle,
        "a notice one microsecond short of due is not due: the pass is judged entirely against \
         its `now` argument (§7.2)"
    );
    assert!(
        mail.password_changed_is_empty(),
        "nothing was handed to the relay"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.attempts, row.next_attempt_at),
        (0, instant(DUE_AT)),
        "the row keeps its budget and its own schedule; no lease was written over it"
    );

    schema.teardown().await;
}

// === Criterion 7, the other half: the due time moves by exactly `retry_delay` ===

/// Each failed send leaves the notice pending and moves its due time by **exactly**
/// `retry_delay(attempts, base, cap)`, twice over, so the doubling is visible in the column.
///
/// The unit test beside the function pins the schedule as a table; this pins that the schedule
/// is the thing the database ends up holding. Two failures rather than one because a worker that
/// wrote a constant delay would pass the first assertion: the second move has to be *longer*
/// than the first, and it has to be longer by the amount the pure function says.
///
/// The expected instants are computed from the same `retry_delay` the worker calls rather than
/// from literals, which is deliberate and is safe for one reason — that function is already
/// pinned as a table of literals in `src/utilities/workflows/worker.rs`'s own tests. What is asserted here is the
/// *wiring*: that the settle writes `now + retry_delay(the claimed count)`, with the configured
/// base and cap, onto the row.
#[tokio::test]
async fn each_failed_send_moves_the_due_time_by_exactly_the_retry_delay() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-retry@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let settings = common::mock_settings();
    let base = StdDuration::from_secs(settings.worker.retry_base_secs);
    let cap = StdDuration::from_secs(settings.worker.retry_max_secs);
    let mail = RefusingNoticeSender::default();
    let sent = mail.0.clone();
    let worker = worker_over(&schema.conn, Arc::new(mail), settings);

    let first = worker
        .deliver_next(instant(DUE_AT))
        .await
        .expect("the first pass runs");
    let due_after_one = read_back(&factory, message_id).await.next_attempt_at;
    let second = worker
        .deliver_next(due_after_one)
        .await
        .expect("the second pass runs");
    let due_after_two = read_back(&factory, message_id).await.next_attempt_at;

    assert_eq!(
        (first, second),
        (Delivery::Rescheduled, Delivery::Rescheduled),
        "a refused send is never an `Err` — the relay's reachability is not a fault of the pass \
         (§7.2)"
    );
    assert_eq!(
        due_after_one - instant(DUE_AT),
        Duration::from_std(retry_delay(1, base, cap)).expect("30 s is a representable span"),
        "the first failure moves the due time by exactly the first delay of the schedule"
    );
    assert_eq!(
        due_after_two - due_after_one,
        Duration::from_std(retry_delay(2, base, cap)).expect("60 s is a representable span"),
        "and the second by exactly the second, which is twice the first — the growth is in the \
         column, not only in the pure function"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.delivered_at, row.failed_at, row.attempts),
        (None, None, 2),
        "a notice that has not been sent is neither delivered nor undeliverable: it is pending, \
         with two of its budget spent"
    );
    assert_eq!(
        sent.password_changed_len(),
        2,
        "both attempts really reached the relay, so the reschedules are about a refusal rather \
         than about a send that never happened"
    );

    schema.teardown().await;
}

// === Criterion 8: the send timeout, and the one real timer =====================

/// A send that never returns is abandoned after the configured send timeout and counted as a
/// failed attempt.
///
/// **The one test in this file that waits on the real clock.** `tokio::time::timeout`'s deadline
/// is enforced against the runtime's timer, and no argument to `deliver_next` moves it — so this
/// runs at a one-second `send_timeout_secs`, which is the smallest the configuration can
/// express, exactly as `tests/realtime.rs` runs its heartbeat criteria at a one-second interval.
///
/// The sender is [`GatedNoticeSender`] with its gate never opened: the send is entered, parks
/// forever, and is dropped when the deadline passes. That the send was *entered* is asserted
/// through `arrived`, and that it never *completed* through the empty capture — without the
/// first, an empty capture would equally describe a pass that never called the sender at all,
/// and the test would pass for the wrong reason.
///
/// **Only a lower bound on the elapsed time is asserted**, and deliberately. Load can delay a
/// timer and cannot advance one, so `elapsed >= 1 s` fails only on a build that abandoned the
/// send early — the direction that matters, since an early abandon is a notice given up on while
/// the relay was still answering. An upper bound would be a stopwatch on a loaded machine, and
/// the failure it would be reaching for — a send that is never abandoned — hangs this test
/// rather than passing it.
#[tokio::test]
async fn a_send_that_never_returns_is_abandoned_at_the_configured_send_timeout() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-timeout@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let logs = common::captured_logs();
    let mut settings = common::mock_settings();
    settings.worker.send_timeout_secs = SEND_TIMEOUT.as_secs();
    settings.worker.lease_secs = TIMEOUT_TEST_LEASE_SECS;
    let base = StdDuration::from_secs(settings.worker.retry_base_secs);
    let cap = StdDuration::from_secs(settings.worker.retry_max_secs);
    let mail = GatedNoticeSender::new();
    let sent = mail.sent.clone();
    let arrivals = mail.clone();
    let worker = worker_over(&schema.conn, Arc::new(mail), settings);

    let started = Instant::now();
    let outcome = worker
        .deliver_next(instant(DUE_AT))
        .await
        .expect("a timed-out send is an `Ok` outcome, never a database error");
    let elapsed = started.elapsed();

    assert_eq!(
        outcome,
        Delivery::Rescheduled,
        "the send was abandoned and the notice stays pending; a timeout is a failed attempt, not \
         a dead letter, while the budget holds"
    );
    assert!(
        elapsed >= SEND_TIMEOUT,
        "the pass waited out the configured deadline rather than giving up early: {elapsed:?} \
         elapsed against a {SEND_TIMEOUT:?} timeout"
    );
    assert_eq!(
        arrivals.arrived(),
        1,
        "the send was entered and parked — without this the empty capture below would equally \
         describe a pass that never called the sender"
    );
    assert!(
        sent.password_changed_is_empty(),
        "and it never completed: the gate was never opened"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.attempts, row.delivered_at, row.failed_at),
        (1, None, None),
        "the abandoned send cost one attempt and recorded no outcome"
    );
    assert_eq!(
        row.next_attempt_at - instant(DUE_AT),
        Duration::from_std(retry_delay(1, base, cap)).expect("30 s is a representable span"),
        "and it is due again on the ordinary retry schedule"
    );
    one_line_about(&logs.contents(), TIMED_OUT, message_id, account.user_id);

    schema.teardown().await;
}

// === Criterion 9, first half: the dead letter ==================================

/// A notice that exhausts its retry budget is kept, marked undeliverable, never claimed again,
/// and reported once at ERROR naming the message and the account.
///
/// Four assertions and they are one behaviour — what "dead letter" means (§8.3). The row is
/// **not deleted**, because it is the only record that a security notice never arrived; it is
/// marked so no pass picks it up; and the marking is announced once, loudly, with the two ids an
/// operator needs to act on it. The pass a day later is the "never attempted again" half: with
/// the budget spent, a row whose `failed_at` did not exclude it from the claim would be retried
/// forever.
///
/// `max_attempts = 1` rather than the committed 31 so the budget is spent in one pass. That is
/// the setting under test, not a shortcut: what the test asserts is that *the configured* budget
/// is what buries, and a suite that hard-coded 31 attempts would be asserting the number rather
/// than the wiring.
#[tokio::test]
async fn a_notice_whose_budget_is_spent_is_kept_marked_and_never_claimed_again() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-dead-letter@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let logs = common::captured_logs();
    let mut settings = common::mock_settings();
    settings.worker.max_attempts = 1;
    let mail = RefusingNoticeSender::default();
    let sent = mail.0.clone();
    let worker = worker_over(&schema.conn, Arc::new(mail), settings);

    let buried = worker
        .deliver_next(instant(DUE_AT))
        .await
        .expect("the pass that spends the budget runs");
    let later = worker
        .deliver_next(instant(A_DAY_LATER))
        .await
        .expect("the pass a day later runs");

    assert_eq!(
        (buried, later),
        (Delivery::Buried, Delivery::Idle),
        "the last attempt failed, so the notice is undeliverable — and a day later, past every \
         lease, it is not picked up again"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.failed_at, row.delivered_at, row.attempts),
        (Some(instant(DUE_AT)), None, 1),
        "the row is kept and marked at the pass's own `now`; only an operator removes it (§8.3)"
    );
    assert_eq!(
        row.next_attempt_at,
        instant(LEASE_UNTIL),
        "the bury marked exactly one column — the row still carries the lease its last claim \
         wrote, untouched"
    );
    assert_eq!(
        sent.password_changed_len(),
        1,
        "one send in total: the budget was one attempt, and the pass a day later made none"
    );
    let line = one_line_about(&logs.contents(), BUDGET_SPENT, message_id, account.user_id);
    assert!(
        line.contains("ERROR"),
        "a notice nobody will ever receive is an ERROR, not a warning an operator scrolls past \
         (§14)"
    );

    schema.teardown().await;
}

// === Criterion 10: the operator's re-queue =====================================

/// A dead letter put back in the queue with the documented statement is delivered by the next
/// pass.
///
/// The recovery half of §8.3, and the reason burying is not deleting. The row is buried for
/// real — a refusing relay against a one-attempt budget — and then [`REQUEUE`], **the statement
/// task 22 documents**, is run against it exactly as an operator would run it. A second worker
/// with a working relay then delivers it on the next pass.
///
/// Two workers over one database rather than one worker with a switchable sender: which relay a
/// worker talks to is decided by whoever assembles it (§7.1), so "the relay came back" is a new
/// worker, not a flag inside one.
#[tokio::test]
async fn a_dead_letter_re_queued_with_the_documented_statement_is_delivered_by_the_next_pass() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-requeue@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let mut spending = common::mock_settings();
    spending.worker.max_attempts = 1;
    let refusing = worker_over(
        &schema.conn,
        Arc::new(RefusingNoticeSender::default()),
        spending,
    );
    assert_eq!(
        refusing
            .deliver_next(instant(DUE_AT))
            .await
            .expect("the pass that buries the notice runs"),
        Delivery::Buried,
        "the arrangement this test recovers from is a real dead letter"
    );
    let mail = CapturingEmailSender::new();
    let restored = worker_over(
        &schema.conn,
        Arc::new(mail.clone()),
        common::mock_settings(),
    );

    requeue(&schema.conn, message_id).await;
    let now = an_instant_after_the_operators_present();
    let outcome = restored
        .deliver_next(now)
        .await
        .expect("the pass after the re-queue runs");

    assert_eq!(
        outcome,
        Delivery::Delivered,
        "the re-queued notice is claimable again and is delivered by the very next pass"
    );
    assert_eq!(
        mail.password_changed_count_for(&account.email),
        1,
        "the account holder is told, late, which is the whole reason the row was kept"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.delivered_at, row.failed_at, row.attempts),
        (Some(now), None, 1),
        "`failed_at` was cleared by the statement, the budget started again from zero, and this \
         pass's claim spent the first of it"
    );

    schema.teardown().await;
}

// === Criterion 11, the pass half: crash recovery ===============================

/// A notice claimed by a worker that then recorded nothing is attempted by nobody before its
/// lease expires, and is sent by the first pass after it.
///
/// The worker half of criterion 11; `tests/outbox_claim.rs` owns the repository half. A crash is
/// the **absence** of a write, so it needs no injected failure: [`claim_and_die`] claims and
/// settles nothing, which is what a killed process, an out-of-memory kill and a panicked pass
/// all leave behind.
///
/// The pass one microsecond before the lease ends is the half that stops this being vacuous. Any
/// implementation delivers a message eventually; what the lease buys is that **nobody else
/// touches it in the meantime**, and that is the property a second worker would otherwise break
/// by sending the notice a second time.
#[tokio::test]
async fn a_notice_claimed_by_a_worker_that_recorded_nothing_is_sent_after_its_lease() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-recovery@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let mail = CapturingEmailSender::new();
    let worker = worker_over(
        &schema.conn,
        Arc::new(mail.clone()),
        common::mock_settings(),
    );
    claim_and_die(&factory, instant(DUE_AT), instant(LEASE_UNTIL)).await;

    let during_the_lease = worker
        .deliver_next(instant(A_MICROSECOND_BEFORE_THE_LEASE_ENDS))
        .await
        .expect("the pass during the lease runs");
    let sent_during_the_lease = mail.password_changed_len();
    let after_the_lease = worker
        .deliver_next(instant(LEASE_UNTIL))
        .await
        .expect("the pass after the lease runs");

    assert_eq!(
        (during_the_lease, sent_during_the_lease),
        (Delivery::Idle, 0),
        "for the whole of the lease the message is invisible and nothing is sent — that \
         invisibility is all that stops a second worker sending the same notice"
    );
    assert_eq!(
        after_the_lease,
        Delivery::Delivered,
        "and the first pass after the lease recovers it"
    );
    assert_eq!(
        mail.password_changed_count_for(&account.email),
        1,
        "the account holder is told once, by the second worker, after the first died holding it"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.delivered_at, row.attempts),
        (Some(instant(LEASE_UNTIL)), 2),
        "the recovery counts against the budget: a message that kills its worker burns an \
         attempt every time it does, and is eventually buried rather than retried forever"
    );

    schema.teardown().await;
}

/// A notice whose claims alone have exceeded the budget is buried **without a send**.
///
/// §7.2 step 2, and the half of criterion 11 that bounds the damage: a message that kills its
/// worker on every attempt cannot be retried forever, because the budget is charged at the claim
/// rather than at the failure. Here `max_attempts` is 1 and one claim has already died, so the
/// pass's own claim brings the count to 2 — strictly past the budget — and there is nothing left
/// to try.
///
/// **"Without a send" is asserted on the sender, not on the return value**, and that is a
/// property of the production type rather than a choice here: `Delivery::Buried` is returned by
/// both of §7.2's bury arms, so "buried before the send" and "buried after a failed send" are
/// indistinguishable from outside. The empty capture is the only observation that separates
/// them, and the one that matters — an account holder must not receive a notice from a pass that
/// had already decided the message was undeliverable.
#[tokio::test]
async fn a_notice_whose_claims_alone_exceed_the_budget_is_buried_without_a_send() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-claims-spent@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let logs = common::captured_logs();
    let mut settings = common::mock_settings();
    settings.worker.max_attempts = 1;
    let mail = CapturingEmailSender::new();
    let worker = worker_over(&schema.conn, Arc::new(mail.clone()), settings);
    claim_and_die(&factory, instant(DUE_AT), instant(LEASE_UNTIL)).await;

    let outcome = worker
        .deliver_next(instant(LEASE_UNTIL))
        .await
        .expect("the pass after the dead worker's lease runs");

    assert_eq!(
        outcome,
        Delivery::Buried,
        "the claim brought the count past the budget, so the message is undeliverable"
    );
    assert!(
        mail.password_changed_is_empty(),
        "and nothing was handed to the relay: the budget check is before the send, which is what \
         caps total sends per message at `max_attempts`"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.failed_at, row.delivered_at, row.attempts),
        (Some(instant(LEASE_UNTIL)), None, 2),
        "the row is kept and marked, with the budget visibly overspent by the claim that \
         recorded no outcome"
    );
    one_line_about(&logs.contents(), CLAIMS_SPENT, message_id, account.user_id);

    schema.teardown().await;
}

// === Criterion 12: a success that could not be recorded ========================

/// An [`IEmailSender`] that reports success after making the settle **impossible**.
///
/// The at-least-once guarantee's most interesting arm — "sent, and the record of it failed" —
/// is reachable from outside the worker only by breaking the database out from under it, and
/// **the private schema is this test's own to break** (§17). From inside the send, on a
/// connection of its own, this adds a check constraint that refuses a non-null `delivered_at`:
/// the message really goes out, and the `UPDATE` that would record it really cannot land.
///
/// *Rejected: a seam in `src/utilities/workflows/worker.rs`* — a failure injected through production code would
/// prove the worker handles a failure the test invented, not the one the database can hand it.
/// The constraint is a real Postgres refusal, arriving as a real `DbErr` through the real
/// repository.
///
/// The constraint is added **once** (`armed`), and then stays: the second pass's send therefore
/// fails to record too, which is what makes the duplicate visible rather than incidental.
struct SettleBreakingSender {
    /// Records the notice before the constraint is added, so "the send happened" is observable
    /// independently of whether anything could be written about it afterwards.
    sent: CapturingEmailSender,

    /// A pool of this test's own, over the same private schema. A connection rather than a
    /// repository because what this does is DDL, which no repository offers and none should.
    conn: DatabaseConnection,

    /// Whether the constraint still has to be added. `ALTER TABLE … ADD CONSTRAINT` has no
    /// `IF NOT EXISTS`, and the second send must not fail for the boring reason that the name is
    /// taken.
    armed: AtomicBool,
}

impl SettleBreakingSender {
    fn new(conn: DatabaseConnection) -> Self {
        Self {
            sent: CapturingEmailSender::new(),
            conn,
            armed: AtomicBool::new(true),
        }
    }
}

#[async_trait]
impl IEmailSender for SettleBreakingSender {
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

        if self.armed.swap(false, Ordering::SeqCst) {
            self.conn
                .execute_unprepared(
                    r#"ALTER TABLE "outbox_messages"
                         ADD CONSTRAINT "ck_delivery_cannot_be_recorded"
                         CHECK ("delivered_at" IS NULL)"#,
                )
                .await
                .expect("the test's own schema takes the constraint that breaks the settle");
        }

        Ok(())
    }
}

/// A notice the worker sent but could not record stays eligible, and is sent **again** once its
/// lease passes — which is the at-least-once guarantee, stated as a duplicate rather than
/// implied.
///
/// §7.2 step 5's failure arm, reached by [`SettleBreakingSender`]. Four things are asserted
/// because they are one behaviour seen from four sides: the pass returns the **database's**
/// error (a send failure never would — it is `Ok(Rescheduled)`), the ERROR line says the message
/// was sent and will be sent again, the row is left pending under its lease rather than marked
/// either way, and the next pass after that lease sends it a second time.
///
/// The second send is the point of the criterion. A duplicate notice is the price of never
/// losing one, and the price is paid here, visibly, rather than being described in a doc.
#[tokio::test]
async fn a_notice_that_could_not_be_recorded_is_sent_again_once_its_lease_passes() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-unrecorded@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let logs = common::captured_logs();
    let breaker = SettleBreakingSender::new(schema.separate_pool().await);
    let sent = breaker.sent.clone();
    let worker = worker_over(&schema.conn, Arc::new(breaker), common::mock_settings());

    let refused = worker
        .deliver_next(instant(DUE_AT))
        .await
        .expect_err("the settle could not land, and a database failure is an `Err`");

    assert!(
        matches!(refused, AppError::Database(_)),
        "a failure to record is the database's failure, reported as one: {refused:?}"
    );
    assert_eq!(
        refused.to_string(),
        "database error",
        "`AppError::Database`'s Display is opaque; the detail belongs in the source chain and \
         never in a rendered body (security.md §11)"
    );
    one_line_about(
        &logs.contents(),
        SENT_NOT_RECORDED,
        message_id,
        account.user_id,
    );
    assert_eq!(
        sent.password_changed_len(),
        1,
        "the message really went out before the record failed — that is why it cannot simply be \
         forgotten"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.delivered_at, row.failed_at, row.next_attempt_at),
        (None, None, instant(LEASE_UNTIL)),
        "the row is neither delivered nor buried: it is pending under the lease its claim wrote, \
         which is what makes it eligible again"
    );

    let during_the_lease = worker
        .deliver_next(instant(A_MICROSECOND_BEFORE_THE_LEASE_ENDS))
        .await
        .expect("the pass during the lease runs");
    let second = worker
        .deliver_next(instant(LEASE_UNTIL))
        .await
        .expect_err("the second send cannot be recorded either — the constraint is still there");

    assert_eq!(
        during_the_lease,
        Delivery::Idle,
        "nothing happens while the lease holds"
    );
    assert!(matches!(second, AppError::Database(_)));
    assert_eq!(
        sent.password_changed_len(),
        2,
        "and once the lease passes the notice is sent again. This is the duplicate at-least-once \
         buys: a message is recorded as delivered only after the relay accepted it, so a failure \
         to record costs a second notice and never a lost one (criterion 12)"
    );

    schema.teardown().await;
}

// === Criterion 13: a soft-deleted recipient ====================================

/// An account soft-deleted between the reset and the delivery still receives its notice.
///
/// §7.4 and §18.9: the worker reads the recipient through the generic read with
/// `.include_deleted()`, because skipping a deleted account would make **deleting the account a
/// way to suppress the notice that the account was taken** — which is precisely what an attacker
/// who has just taken it would do.
///
/// The assertion that the account is really gone from an ordinary read is the non-vacuity guard:
/// without it, a delete that silently did nothing would leave this test passing while proving
/// nothing about `.include_deleted()` at all.
#[tokio::test]
async fn an_account_soft_deleted_after_the_reset_still_receives_its_notice() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-soft-deleted@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let accounts = factory.repository::<user::Entity>(&common::anonymous_session());
    accounts
        .delete(account.clone().into_active_model(), false)
        .await
        .expect("the account is soft-deleted");
    assert!(
        accounts
            .get_single(Q::<user::Entity>::new().filter(user::Column::UserId.eq(account.user_id)))
            .await
            .expect("the read runs")
            .is_none(),
        "the account really is invisible to an ordinary read (D16), so the delivery below is \
         about `.include_deleted()` and not about a delete that did nothing"
    );
    let mail = CapturingEmailSender::new();
    let worker = worker_over(
        &schema.conn,
        Arc::new(mail.clone()),
        common::mock_settings(),
    );

    let outcome = worker
        .deliver_next(instant(DUE_AT))
        .await
        .expect("the delivery pass runs");

    assert_eq!(
        outcome,
        Delivery::Delivered,
        "a soft-deleted account still gets the notice that its password was changed (§7.4)"
    );
    assert_eq!(
        mail.password_changed_count_for(&account.email),
        1,
        "to the address still on its row"
    );
    assert_eq!(
        read_back(&factory, message_id).await.delivered_at,
        Some(instant(DUE_AT)),
        "and the message is recorded as delivered, exactly as for a live account"
    );

    schema.teardown().await;
}

// === Criterion 15: two workers draining one queue ==============================

/// Two workers draining a backlog concurrently deliver every notice, and none of them twice.
///
/// Criterion 14 (`tests/outbox_claim.rs`) pins that two claimers over **one** row yield one
/// claim. This is the consequence at the worker's level and over a **queue**: two real `Worker`s,
/// on two threads, over a pool each, releasing from a barrier and draining until each finds
/// nothing due.
///
/// Each part is load-bearing, for `tests/outbox_claim.rs`'s reasons: a **multi-thread** runtime
/// so the two run on two threads rather than interleaving at await points on one; a **pool
/// each** so neither's statements queue behind the other's; a **committed** backlog (D26)
/// because nothing uncommitted is visible to the other connection at all.
///
/// One account per message, so "none delivered twice" is a count per mailbox rather than a total
/// that two notices to one account and none to another would satisfy. `attempts == 1` on every
/// row is the same statement from the queue's side: a row claimed twice would carry 2.
///
/// **How the split of work went is deliberately not asserted.** A scheduler that ran one worker
/// to completion before the other got its first claim has done nothing wrong, and a test that
/// demanded both do some work would be a flake with a plausible story.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_workers_draining_one_queue_deliver_every_notice_exactly_once() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let mut accounts = Vec::with_capacity(BACKLOG);
    for index in 0..BACKLOG {
        let account = seed_account(&factory, &format!("delivery-drain-{index}@example.com")).await;
        queue(&factory, account.user_id, instant(DUE_AT)).await;
        accounts.push(account);
    }
    let mail = CapturingEmailSender::new();
    let gate = Arc::new(Barrier::new(2));

    let drainers = [schema.separate_pool().await, schema.separate_pool().await].map(|conn| {
        let mail = mail.clone();
        let gate = Arc::clone(&gate);
        tokio::spawn(async move {
            let worker = worker_over(&conn, Arc::new(mail), common::mock_settings());
            gate.wait().await;

            let mut delivered = 0_usize;
            loop {
                match worker
                    .deliver_next(instant(DUE_AT))
                    .await
                    .expect("every pass of the drain runs")
                {
                    Delivery::Idle => break delivered,
                    Delivery::Delivered => delivered += 1,
                    other => panic!("a capturing sender never refuses a message, got {other:?}"),
                }
            }
        })
    });
    let [left, right] = drainers;
    let (left, right) = tokio::join!(left, right);
    let delivered = left.expect("a drainer's task ran to completion")
        + right.expect("a drainer's task ran to completion");

    assert_eq!(
        delivered, BACKLOG,
        "every notice in the backlog was delivered by exactly one of the two workers"
    );
    assert_eq!(
        mail.password_changed_len(),
        BACKLOG,
        "and the relay was handed exactly that many messages — no notice went out twice"
    );
    for (index, account) in accounts.iter().enumerate() {
        assert_eq!(
            mail.password_changed_count_for(&account.email),
            1,
            "account {index} was told exactly once"
        );
    }
    let rows = factory
        .repository::<outbox_message::Entity>(&common::anonymous_session())
        .get_list(Q::<outbox_message::Entity>::new())
        .await
        .expect("the queue reads back");
    assert!(
        rows.len() == BACKLOG
            && rows
                .iter()
                .all(|row| row.delivered_at.is_some() && row.failed_at.is_none()),
        "every row is recorded as delivered, and none as undeliverable"
    );
    assert!(
        rows.iter().all(|row| row.attempts == 1),
        "and each was claimed exactly once: a row handed to both workers would carry two attempts"
    );

    schema.teardown().await;
}

// === §7.2 step 3: no account row ===============================================

/// A message whose account row is gone is buried, with one ERROR line and no send.
///
/// The arm §7.2 step 3 calls unreachable "while the foreign key holds" — and writes out anyway,
/// because "cannot happen" plus `.unwrap()` is how a background loop turns a dropped constraint
/// into a process that dies every poll interval. Reaching it means dropping the foreign key and
/// removing the account, and **the private schema is this test's own to break** (§17).
///
/// This is the one permanent failure the worker can identify by itself (§8.2): there is nothing
/// to retry, because no delay makes an account row reappear. So it buries rather than
/// rescheduling, keeps the row as the record that the notice never arrived, and says so once.
#[tokio::test]
async fn a_message_whose_account_row_is_gone_is_buried_with_no_send() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-no-account@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let logs = common::captured_logs();
    schema
        .conn
        .execute_unprepared(
            r#"ALTER TABLE "outbox_messages" DROP CONSTRAINT "fk_outbox_messages_user_id""#,
        )
        .await
        .expect("the test's own schema gives up its foreign key");
    schema
        .conn
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"DELETE FROM "users" WHERE "user_id" = $1"#,
            [account.user_id.into()],
        ))
        .await
        .expect("the account row is removed outright, not soft-deleted");
    let mail = CapturingEmailSender::new();
    let worker = worker_over(
        &schema.conn,
        Arc::new(mail.clone()),
        common::mock_settings(),
    );

    let outcome = worker
        .deliver_next(instant(DUE_AT))
        .await
        .expect("a missing account is an `Ok` outcome, never a panic and never an `Err`");

    assert_eq!(
        outcome,
        Delivery::Buried,
        "there is no address to send to and no delay that would produce one, so the message is \
         undeliverable rather than rescheduled (§8.2)"
    );
    assert!(
        mail.password_changed_is_empty(),
        "and nothing was handed to the relay"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.failed_at, row.delivered_at),
        (Some(instant(DUE_AT)), None),
        "the row is kept and marked — it is the record that this account was never told"
    );
    one_line_about(&logs.contents(), NO_ACCOUNT, message_id, account.user_id);

    schema.teardown().await;
}

// === Step 1's checked conversion: a negative attempt count =====================

/// A hand-written negative `attempts` ends the pass as an internal fault, sends nothing, and is
/// counted back towards zero until a later pass delivers.
///
/// Step 1's `u32::try_from` is **the one width conversion in `src/utilities/workflows/worker.rs`**, and its failure
/// arm is unreachable through every writer this repository has: the column defaults to `0`, the
/// claim's only write is `attempts + 1`, and [`REQUEUE`] sets it to `0`. So the arrangement is a
/// hand-written `UPDATE` — **the private schema is this test's own to break** (§17), the same
/// licence [`a_message_whose_account_row_is_gone_is_buried_with_no_send`] takes above.
///
/// `-2` rather than `-1`, and that choice is the whole shape of the test. The claim brings a
/// `-2` to `-1`, which still does not convert, so the pass fails; the next pass after the lease
/// brings that `-1` to `0`, which does, and the notice goes. That is the self-correction step
/// 1's comment claims, and it is why this fault is an `Err` rather than a bury: the pass leaves
/// the row claimed and says nothing terminal about a message that is one claim away from being
/// deliverable.
///
/// What the arm is really there to prevent is the `as` that would otherwise be written in its
/// place: `-1 as u32` is a budget of 4 294 967 295, so a single mistyped `UPDATE` would turn a
/// notice into one that is retried until the heat death of the relay and never buried. The
/// second half of this test — delivery, not a bury — is what says the checked conversion costs
/// nothing in the case that matters.
#[tokio::test]
async fn a_negative_attempt_count_fails_the_pass_and_is_counted_back_towards_zero() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "delivery-negative-attempts@example.com").await;
    let message_id = queue(&factory, account.user_id, instant(DUE_AT)).await;
    set_attempts(&schema.conn, message_id, -2).await;
    let mail = CapturingEmailSender::new();
    let worker = worker_over(
        &schema.conn,
        Arc::new(mail.clone()),
        common::mock_settings(),
    );

    let faulted = worker.deliver_next(instant(DUE_AT)).await;

    assert!(
        matches!(faulted, Err(AppError::Database(_))),
        "a count that will not convert is the coarse internal fault, so the pass ends as an \
         `Err` the loop logs and backs off from (§10) — not a bury, not a delivery, and never \
         a panic (CLAUDE rule 1)"
    );
    assert!(
        mail.password_changed_is_empty(),
        "the conversion is step 1, before the account row is read and long before the send"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.attempts, row.delivered_at, row.failed_at),
        (-1, None, None),
        "the claim still spent its unit — that is what walks the count back towards zero — and \
         nothing else about the row moved: it is claimed until its lease passes, and settled \
         neither way"
    );

    let recovered = worker
        .deliver_next(instant(A_DAY_LATER))
        .await
        .expect("the pass after the lease runs");

    assert_eq!(
        recovered,
        Delivery::Delivered,
        "the second claim brings the count to `0`, which converts, so the notice is delivered \
         by a pass that needed no operator and no re-queue"
    );
    assert_eq!(
        mail.password_changed_count_for(&account.email),
        1,
        "exactly one message, to the address on the account row, once the count was \
         representable"
    );

    schema.teardown().await;
}

// ===============================================================================
// The sweep tier — `Worker::sweep` (tasks.md box 15, §9; criteria 19–23, and the
// count half of criterion 9)
// ===============================================================================
//
// Everything below judges a sweep against a `now` **argument**, exactly as the delivery tier
// judges a pass against one: the retention cutoff is the only time-dependent thing in `sweep`,
// so no test here waits out a retention window and none of them sleeps at all (§9, §17).
//
// The tier seeds rows the delivery half never writes — settled notices, expired credentials —
// and reads the outcome from two places: the returned `SweepReport`, and the table itself. Both,
// every time. A report is what the loop logs and what an operator sees; the table is what is
// actually gone, and a sweep that counted rows it did not delete would satisfy only the first.

// === The sweep's fixture instants ==============================================

/// The instant every sweep in this file is judged at.
///
/// Half an hour after [`DUE_AT`], so the one test that both delivers and sweeps can name the two
/// without either being ambiguous about which pass it belongs to — and carrying the same
/// non-zero microseconds, for the reason [`DUE_AT`] carries them: the cutoff below is this
/// instant minus the retention window, and the boundary cases around it are one microsecond
/// wide.
const SWEEP_NOW: &str = "2026-09-21T09:00:00.123456Z";

/// The retention cutoff a sweep at [`SWEEP_NOW`] computes: `SWEEP_NOW − retention_days`.
///
/// **Derived from the settings under test rather than written out as a literal**, for
/// [`each_failed_send_moves_the_due_time_by_exactly_the_retry_delay`]'s reason: a literal cutoff
/// would go on passing if the configured window were never applied at all, which is exactly the
/// failure these assertions exist to catch. The worker's own arithmetic is a fixed 86 400
/// seconds per day with both ends in UTC (`SECONDS_PER_DAY`, and §9's note on why a calendar day
/// would be the worse answer), which is what `Duration::days` reproduces here.
fn retention_cutoff(settings: &Settings) -> DateTime<Utc> {
    instant(SWEEP_NOW) - Duration::days(i64::from(settings.worker.retention_days))
}

/// One microsecond older than [`retention_cutoff`]: the youngest instant a sweep still deletes.
///
/// The sweep's predicate is `settled_at < cutoff`, so this instant and the cutoff itself are the
/// pair that pins that comparison as **strict** — a row settled exactly *at* the cutoff is kept,
/// and every test below that seeds a survivor seeds it there rather than somewhere comfortably
/// inside the window. A microsecond, because that is `TIMESTAMPTZ`'s resolution: there is no
/// instant between the two.
fn a_microsecond_past_the_cutoff(settings: &Settings) -> DateTime<Utc> {
    retention_cutoff(settings) - Duration::microseconds(1)
}

/// An instant comfortably inside the retention window, for a credential that is still live.
///
/// Read from the real clock rather than from [`SWEEP_NOW`], and that is deliberate: a token or a
/// code is judged live by `Repository::consume_if_live` and `live_codes_for` against
/// `Utc::now()`, which no argument moves (`src/infrastructure/persistence/repositories/repository.rs`). A fixture instant would make
/// a "still usable afterwards" assertion depend on this file's literals agreeing with the
/// calendar, which is not a property anybody should have to maintain.
fn still_live() -> DateTime<Utc> {
    (Utc::now() + Duration::days(1)).trunc_subsecs(6)
}

// === Fixed phrases from the sweep's own log lines (§14) ========================

/// Step 1's observation, logged at WARN while the count is not zero (criterion 9, §8.3).
const UNDELIVERABLE_WARN: &str = "notices are marked undeliverable and will never be attempted";

/// Step 2's DEBUG line — the one thing that tells a switched-off pass apart from a pass that
/// found nothing to delete, since both report zero deletions (criterion 22, `SweepReport`'s doc).
const SWITCHED_OFF: &str = "the sweep's deletions are switched off";

/// `sweep_batch`'s INFO line: this pass filled its batch on this table, so more rows remain than
/// one pass removes (criterion 23).
const FILLED_ITS_BATCH: &str = "the sweep filled its batch on this table";

// === Sweep fixtures ============================================================

/// How many old delivered notices the two concurrent sweepers of criterion 21 contest.
///
/// Comfortably **under** [`SWEEP_BATCH`], so neither sweeper fills its batch: criterion 21 is
/// about two passes racing over one set of rows, and a set that took two passes to clear would
/// leave "between them, each row once" to be argued rather than counted. Comfortably above one,
/// so there is an interleaving to get wrong.
const CONTESTED: usize = 40;

/// Queues one notice already in a terminal state: delivered, undeliverable, or — §8.3's fifth
/// kind — both.
///
/// The four kinds criterion 19 names and the fifth §9's sentence omits are all this one function
/// with different arguments, which is why it is written once. `next_attempt_at` is set to the
/// settled instant, which is what a row claimed and then settled at that instant carries; no
/// sweep predicate reads it, and no assertion below depends on it.
async fn queue_settled(
    factory: &RepositoryFactory,
    user_id: i64,
    delivered_at: Option<DateTime<Utc>>,
    failed_at: Option<DateTime<Utc>>,
) -> i64 {
    let settled = delivered_at
        .or(failed_at)
        .unwrap_or_else(|| instant(DUE_AT));

    factory
        .repository::<outbox_message::Entity>(&common::actor_session(&user_id.to_string()))
        .add(outbox_message::ActiveModel {
            kind: Set(OutboxKind::PasswordChanged),
            user_id: Set(user_id),
            next_attempt_at: Set(settled),
            delivered_at: Set(delivered_at),
            failed_at: Set(failed_at),
            ..Default::default()
        })
        .await
        .expect("the settled-row insert succeeds")
        .outbox_message_id
}

/// Issues one `refresh_tokens` row for `presented`, expiring at `expires_at`.
///
/// The stored column is `web::extensions::refresh_token::hash(presented)` — **the production hash**, called
/// here rather than reimplemented, so the row this seeds is the row the refresh path looks up
/// and a change to the hashing cannot leave this fixture quietly matching nothing.
async fn seed_refresh_token(
    factory: &RepositoryFactory,
    user_id: i64,
    presented: &str,
    expires_at: DateTime<Utc>,
    consumed_at: Option<DateTime<Utc>>,
) -> i64 {
    factory
        .repository::<refresh_token::Entity>(&common::actor_session(&user_id.to_string()))
        .add(refresh_token::ActiveModel {
            token_hash: Set(locknut::web::extensions::refresh_token::hash(presented)),
            user_id: Set(user_id),
            expires_at: Set(expires_at),
            consumed_at: Set(consumed_at),
            ..Default::default()
        })
        .await
        .expect("the refresh-token insert succeeds")
        .refresh_token_id
}

/// Issues one `password_reset_codes` row for `code`, expiring at `expires_at`.
///
/// [`seed_refresh_token`]'s sibling, and the production hash for the same reason. `attempts` is
/// left unset so the row starts from the migration's `DEFAULT 0`, exactly as [`new_message`]
/// leaves the queue's.
async fn seed_reset_code(
    factory: &RepositoryFactory,
    user_id: i64,
    code: &str,
    expires_at: DateTime<Utc>,
    consumed_at: Option<DateTime<Utc>>,
) -> i64 {
    factory
        .repository::<password_reset_code::Entity>(&common::anonymous_session())
        .add(password_reset_code::ActiveModel {
            user_id: Set(user_id),
            code_hash: Set(locknut::core::extensions::reset_code::hash(code)),
            expires_at: Set(expires_at),
            consumed_at: Set(consumed_at),
            ..Default::default()
        })
        .await
        .expect("the reset-code insert succeeds")
        .password_reset_code_id
}

/// Every `outbox_messages` row still in this test's schema, by id, ascending.
///
/// Asserted against as a **set of ids** rather than as a count: a count agrees with itself just
/// as happily when the sweep deleted the wrong three rows.
async fn surviving_messages(factory: &RepositoryFactory) -> Vec<i64> {
    let mut ids: Vec<i64> = factory
        .repository::<outbox_message::Entity>(&common::anonymous_session())
        .get_list(Q::<outbox_message::Entity>::new())
        .await
        .expect("the queue reads back")
        .into_iter()
        .map(|row| row.outbox_message_id)
        .collect();
    ids.sort_unstable();
    ids
}

/// Every `refresh_tokens` row still in this test's schema, by id, ascending.
async fn surviving_tokens(factory: &RepositoryFactory) -> Vec<i64> {
    let mut ids: Vec<i64> = factory
        .repository::<refresh_token::Entity>(&common::anonymous_session())
        .get_list(Q::<refresh_token::Entity>::new())
        .await
        .expect("the refresh tokens read back")
        .into_iter()
        .map(|row| row.refresh_token_id)
        .collect();
    ids.sort_unstable();
    ids
}

/// Every `password_reset_codes` row still in this test's schema, by id, ascending.
async fn surviving_codes(factory: &RepositoryFactory) -> Vec<i64> {
    let mut ids: Vec<i64> = factory
        .repository::<password_reset_code::Entity>(&common::anonymous_session())
        .get_list(Q::<password_reset_code::Entity>::new())
        .await
        .expect("the reset codes read back")
        .into_iter()
        .map(|row| row.password_reset_code_id)
        .collect();
    ids.sort_unstable();
    ids
}

/// The production [`AuthService`] over this test's schema — criterion 20's presenting half.
///
/// Built here rather than reached for through `common::app_state`, because `AuthService::new`
/// needs none of the rest: no cache, no router, no rate limiter. Four arguments, of which the
/// mail sink and the push registry are never touched on a refused presentation.
///
/// **The refusal has to come from the production service.** Criterion 20 is a claim about what
/// a *client* receives — "exactly the refusal it received before" — and a repository call
/// returning `None` is one layer short of that: the mapping from that `None` to
/// `AppError::InvalidRefreshToken` is in `src/services/general/auth.rs`, and it is part of what the
/// criterion says does not change.
async fn auth_over(conn: &DatabaseConnection, settings: Settings) -> AuthService {
    let settings = Arc::new(settings);
    let realtime: Arc<dyn IRealtimePush> = Arc::new(ConnectionRegistry::new(&settings.realtime));

    AuthService::new(
        RepositoryFactory::new(conn.clone()),
        settings,
        Arc::new(CapturingEmailSender::new()),
        realtime,
    )
    .await
    .expect("the auth service builds")
}

/// One [`AppError`] as the bytes a client would receive: the rendered status and body.
///
/// Criterion 20 says **byte-identical**, so the comparison is made on the rendered response and
/// not on the variant or on `Display` alone — a refusal that changed only its `code` field would
/// satisfy a `matches!` and still be a different answer to a client.
///
/// This is the one place in this file whose failure message can print a response body, and it is
/// safe where the module docs' rule would otherwise forbid it: `AppError::into_response` builds
/// the body from the error code and the `Display` impl alone, never from the source chain and
/// never from the client input it declined to echo (`src/core/settings/error.rs`), so there is no address and
/// no credential in it to put into CI output.
async fn refusal(error: AppError) -> (StatusCode, String) {
    let response = error.into_response();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("a rendered error body is already in memory and collects");

    (status, String::from_utf8_lossy(&body).into_owned())
}

// === Log assertions for the sweep ==============================================

/// The value of a numeric `tracing` field on one captured line, if it carries one.
///
/// `undeliverable=3` and `undeliverable=30` are different lines, and `contains` cannot tell them
/// apart — which matters here in the way the trailing spaces matter in [`one_line_about`]: the
/// buffer is the whole binary's, and what identifies a sweep pass in it is the *value* of its
/// count rather than an id (no sweep line carries one).
fn numeric_field(line: &str, name: &str) -> Option<u64> {
    let key = format!("{name}=");
    let start = line.find(&key)? + key.len();
    let digits: String = line[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();

    digits.parse().ok()
}

/// Every captured line that contains `phrase` **and** carries `field = value`.
///
/// Both halves are needed, for [`one_line_about`]'s reason. The phrase identifies an arm of
/// `sweep`, of which this file reaches four, and the field value identifies which test's pass
/// logged it — so every sweep test below that asserts on a line count seeds a count no other
/// test in this binary seeds, which is [`id_base`]'s trick applied to the one number these lines
/// carry.
fn lines_naming<'a>(logged: &'a str, phrase: &str, field: &str, value: u64) -> Vec<&'a str> {
    logged
        .lines()
        .filter(|line| line.contains(phrase) && numeric_field(line, field) == Some(value))
        .collect()
}

// === Criterion 19: what a sweep deletes from the queue, and what it never does ==

/// A sweep deletes delivered notices older than the retention window and leaves every other kind
/// alone — whatever its age.
///
/// Criterion 19's four kinds, seeded together so the assertion is about the *set* that survives
/// rather than about one row at a time: a young delivered notice, **every pending notice**, and
/// **every undeliverable notice** stay, and the one old delivered row goes.
///
/// The two delivered rows are one microsecond apart across the cutoff, which is what makes this
/// a test of the predicate rather than of a comfortable margin: the sweep's filter is
/// `delivered_at < cutoff`, so the row *at* the cutoff is the youngest survivor and the row a
/// microsecond before it is the oldest casualty. The pending and undeliverable rows are both
/// older than either, which is the "whatever its age" half — they are excluded by the shape of
/// the test (a comparison against `NULL` is `NULL`, which is not `TRUE`) and not by a clause
/// somebody could drop.
///
/// `report.undeliverable` is asserted here too, because it is the same pass's observation of the
/// same fixture: one row is marked undeliverable, and the sweep counted it without touching it.
#[tokio::test]
async fn a_sweep_deletes_old_delivered_notices_and_leaves_every_other_kind_alone() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let settings = common::mock_settings();
    let past = a_microsecond_past_the_cutoff(&settings);
    let account = seed_account(&factory, "sweep-kinds@example.com").await;
    let old_delivered = queue_settled(&factory, account.user_id, Some(past), None).await;
    let young_delivered = queue_settled(
        &factory,
        account.user_id,
        Some(retention_cutoff(&settings)),
        None,
    )
    .await;
    let old_pending = queue(&factory, account.user_id, past).await;
    let old_undeliverable = queue_settled(&factory, account.user_id, None, Some(past)).await;
    let worker = worker_over(
        &schema.conn,
        Arc::new(CapturingEmailSender::new()),
        settings,
    );

    let report = worker
        .sweep(instant(SWEEP_NOW))
        .await
        .expect("the sweep pass runs");

    assert_eq!(
        report.outbox_messages, 1,
        "exactly one of the four rows was old enough and settled enough to delete"
    );
    let mut survivors = vec![young_delivered, old_pending, old_undeliverable];
    survivors.sort_unstable();
    assert_eq!(
        surviving_messages(&factory).await,
        survivors,
        "the delivered row at the cutoff, the old pending row and the old undeliverable row are \
         all still there; only the delivered row a microsecond past the cutoff is gone \
         (message {old_delivered})"
    );
    assert_eq!(
        report.undeliverable, 1,
        "and the pass counted the undeliverable row it did not touch (§8.3, criterion 9)"
    );

    schema.teardown().await;
}

// === §8.3's fifth kind: the double-marked row ==================================

/// A notice carrying **both** `delivered_at` and `failed_at` is swept as delivered, and is
/// counted as neither delivered nor undeliverable.
///
/// **This pins the gloss §9's sentence omits.** §9 says "never deleted: … an undeliverable row
/// of any age", and criterion 19's four kinds leave the case unpinned — but a row with both
/// markers *is* deleted, and that is the behaviour rather than a defect. §7.2's lease overrun
/// produces it: a message whose send succeeded after its lease expired is claimed again, sent
/// again, and marked delivered on a row a later pass had already buried. §8.3 treats such a row
/// as delivered everywhere, `sweep`'s own doc says so, and `undeliverable_count` guards on
/// `delivered_at IS NULL` precisely so this row is not counted as somebody who was never told —
/// the WARN line means "an account holder was not told", and a double-marked row is an account
/// holder who was told twice.
///
/// So what is asserted here is what the code does, not §9's looser wording: the row goes with
/// the delivered rows, and the count that decides whether an operator is woken ignores it.
///
/// The second assertion is one-directional and says so: the buffer is the whole binary's, and
/// no pass in it should ever log the WARN line with a zero count — that is criterion 9's "for as
/// long as that number is not zero", read from the other end. It can only catch a guard that is
/// already broken by the time this test reads the buffer; it can never fail for a reason that is
/// not that.
#[tokio::test]
async fn a_double_marked_notice_is_swept_as_delivered_and_is_not_counted_as_undeliverable() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let logs = common::captured_logs();
    let settings = common::mock_settings();
    let past = a_microsecond_past_the_cutoff(&settings);
    let account = seed_account(&factory, "sweep-double-marked@example.com").await;
    let double_marked = queue_settled(&factory, account.user_id, Some(past), Some(past)).await;
    let worker = worker_over(
        &schema.conn,
        Arc::new(CapturingEmailSender::new()),
        settings,
    );

    let report = worker
        .sweep(instant(SWEEP_NOW))
        .await
        .expect("the sweep pass runs");

    assert_eq!(
        (report.outbox_messages, report.undeliverable),
        (1, 0),
        "the double-marked row is swept as delivered and is not counted as undeliverable — \
         `failed_at` alone does not keep a row that also carries `delivered_at` (§8.3)"
    );
    assert!(
        surviving_messages(&factory).await.is_empty(),
        "so message {double_marked} really is gone from the table"
    );
    assert!(
        lines_naming(&logs.contents(), UNDELIVERABLE_WARN, "undeliverable", 0).is_empty(),
        "and no pass in this binary warns about a zero count: the WARN is for as long as the \
         number is not zero, and a zero one would page somebody about nothing (criterion 9)"
    );

    schema.teardown().await;
}

// === Criterion 20, first half: expired refresh tokens ==========================

/// The opaque refresh token whose row this test ages past the retention window.
const SWEPT_TOKEN: &str = "sweep-refresh-expired-token";

/// A refresh token expired just as long ago, but already redeemed — "consumed or not", from §9.
const SPENT_TOKEN: &str = "sweep-refresh-spent-token";

/// A refresh token expiring exactly **at** the cutoff: dead as a credential, inside the window
/// as a row.
const BOUNDARY_TOKEN: &str = "sweep-refresh-boundary-token";

/// A refresh token that is still live, and still usable after the pass.
const LIVE_TOKEN: &str = "sweep-refresh-live-token";

/// An expired refresh token presented after its row was swept receives **exactly** the refusal
/// it received before, and the pass takes no other row.
///
/// Criterion 20's first half, and the reason §9 can call this job behaviour-preserving.
/// `consume_if_live` guards on `token_hash` **and** `consumed_at IS NULL` **and**
/// `expires_at > now` in one `UPDATE … RETURNING`, so all three failures are the same thing —
/// the guard matched no row — and `AuthService` maps that single `None` to one
/// `AppError::InvalidRefreshToken` (`src/infrastructure/persistence/repositories/repository.rs:653`, `src/services/general/auth.rs:238`).
/// Deleting the row turns "expired" into "absent", and the two were already indistinguishable.
///
/// The comparison is on the **rendered** response — status and body bytes — because that is what
/// "byte-identical" means to the client the criterion is about (see [`refusal`]).
///
/// "And no others" is the second half, seeded three ways: a row expired just as long ago but
/// already redeemed goes too (§9's "consumed or not" — past the expiry a spent row and a live
/// one are equally dead); a row expiring exactly at the cutoff stays, which is the strict `<`
/// again; and the live token not only stays but **still works** afterwards, which is the
/// strongest form of the claim — a sweep that took a usable session would be a sweep that signed
/// somebody out.
#[tokio::test]
async fn an_expired_refresh_token_is_refused_identically_after_the_sweep_deletes_its_row() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let settings = common::mock_settings();
    let past = a_microsecond_past_the_cutoff(&settings);
    let account = seed_account(&factory, "sweep-refresh@example.com").await;
    seed_refresh_token(&factory, account.user_id, SWEPT_TOKEN, past, None).await;
    seed_refresh_token(&factory, account.user_id, SPENT_TOKEN, past, Some(past)).await;
    let at_the_boundary = seed_refresh_token(
        &factory,
        account.user_id,
        BOUNDARY_TOKEN,
        retention_cutoff(&settings),
        None,
    )
    .await;
    let live = seed_refresh_token(&factory, account.user_id, LIVE_TOKEN, still_live(), None).await;
    let auth = auth_over(&schema.conn, settings.clone()).await;
    let worker = worker_over(
        &schema.conn,
        Arc::new(CapturingEmailSender::new()),
        settings,
    );

    let before = auth
        .refresh(SWEPT_TOKEN)
        .await
        .expect_err("an expired refresh token is refused while its row is still there");
    let report = worker
        .sweep(instant(SWEEP_NOW))
        .await
        .expect("the sweep pass runs");
    let after = auth
        .refresh(SWEPT_TOKEN)
        .await
        .expect_err("and it is refused again once the row is gone");

    assert!(
        matches!(before, AppError::InvalidRefreshToken),
        "the refusal before the sweep is the opaque one, not something the sweep could improve \
         on: {before:?}"
    );
    assert_eq!(
        refusal(before).await,
        refusal(after).await,
        "byte-identical, status and body: deleting the row turned `expired` into `absent`, and \
         `consume_if_live` already answered those two the same way (criterion 20)"
    );
    assert_eq!(
        report.refresh_tokens, 2,
        "both rows past the cutoff went — the unconsumed one and the redeemed one, because past \
         the expiry they are equally dead (§9)"
    );
    let mut survivors = vec![at_the_boundary, live];
    survivors.sort_unstable();
    assert_eq!(
        surviving_tokens(&factory).await,
        survivors,
        "and no others: the row expiring exactly at the cutoff is inside the window, and the \
         live one is nowhere near it"
    );
    assert!(
        auth.refresh(LIVE_TOKEN).await.is_ok(),
        "the live token still redeems afterwards — the sweep signed nobody out"
    );

    schema.teardown().await;
}

// === Criterion 20, second half: expired reset codes ============================

/// The six-digit code whose row this test ages past the retention window.
const SWEPT_CODE: &str = "424242";

/// A code expired just as long ago and already dead — "whatever killed it, and whether anything
/// did", from §9.
const SPENT_CODE: &str = "434343";

/// A code expiring exactly **at** the cutoff: unusable as a credential, inside the window as a
/// row.
const BOUNDARY_CODE: &str = "444444";

/// A live code on a second account, redeemed after the pass to prove the sweep left it alone.
const LIVE_CODE: &str = "454545";

/// What the live code is redeemed for. Long enough to clear the registration rule a reset may
/// not be a way around, and inert.
const NEW_PASSWORD: &str = "sweep-tier-replacement-password";

/// An expired reset code presented after its row was swept receives **exactly** the refusal it
/// received before, and the pass takes no other row.
///
/// Criterion 20's second half. Every read of `password_reset_codes` goes through
/// `live_codes_for` — `user_id = ?` AND `consumed_at IS NULL` AND `expires_at > now`
/// (`src/infrastructure/persistence/repositories/repository.rs:978`) — so an expired row is already invisible to the presentation
/// path: not loaded, not compared, not charged. Deleting it removes a row nothing was going to
/// look at, and `AuthService::reset_password` answers `AppError::InvalidOtp` either way.
///
/// The live code is on a **second** account deliberately. A live code on the presenting account
/// would have the failed presentations charged against it (`charge_attempt_and_consume_match`
/// charges every live row for the account, §14 decision 4), which would make the second
/// presentation a different situation from the first — and this test's whole claim is that the
/// two are the same situation.
#[tokio::test]
async fn an_expired_reset_code_is_refused_identically_after_the_sweep_deletes_its_row() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let settings = common::mock_settings();
    let past = a_microsecond_past_the_cutoff(&settings);
    let account = seed_account(&factory, "sweep-reset-code@example.com").await;
    let other = seed_account(&factory, "sweep-reset-code-live@example.com").await;
    seed_reset_code(&factory, account.user_id, SWEPT_CODE, past, None).await;
    seed_reset_code(&factory, account.user_id, SPENT_CODE, past, Some(past)).await;
    let at_the_boundary = seed_reset_code(
        &factory,
        account.user_id,
        BOUNDARY_CODE,
        retention_cutoff(&settings),
        None,
    )
    .await;
    let live = seed_reset_code(&factory, other.user_id, LIVE_CODE, still_live(), None).await;
    let auth = auth_over(&schema.conn, settings.clone()).await;
    let worker = worker_over(
        &schema.conn,
        Arc::new(CapturingEmailSender::new()),
        settings,
    );

    let before = auth
        .reset_password(&account.email, SWEPT_CODE, NEW_PASSWORD)
        .await
        .expect_err("an expired code is refused while its row is still there");
    let report = worker
        .sweep(instant(SWEEP_NOW))
        .await
        .expect("the sweep pass runs");
    let after = auth
        .reset_password(&account.email, SWEPT_CODE, NEW_PASSWORD)
        .await
        .expect_err("and it is refused again once the row is gone");

    assert!(
        matches!(before, AppError::InvalidOtp),
        "the refusal before the sweep is the single opaque one every rejection collapses to: \
         {before:?}"
    );
    assert_eq!(
        refusal(before).await,
        refusal(after).await,
        "byte-identical, status and body: an expired code was already invisible to \
         `live_codes_for`, so deleting it changes nothing a presenter can see (criterion 20)"
    );
    assert_eq!(
        report.password_reset_codes, 2,
        "both rows past the cutoff went — the unconsumed one and the consumed one, because past \
         the expiry a live code and a redeemed one are equally unusable (§9)"
    );
    let mut survivors = vec![at_the_boundary, live];
    survivors.sort_unstable();
    assert_eq!(
        surviving_codes(&factory).await,
        survivors,
        "and no others: the row expiring exactly at the cutoff is inside the window, and the \
         live code belongs to an account this pass had no business touching"
    );
    assert!(
        auth.reset_password(&other.email, LIVE_CODE, NEW_PASSWORD)
            .await
            .is_ok(),
        "the live code still redeems afterwards — the sweep invalidated nobody's reset"
    );

    schema.teardown().await;
}

// === Criterion 20's one moving number ==========================================

/// Sweeping makes `revoke_all_for_user` and `supersede_live_for_user` return smaller counts —
/// the one place the sweep is **not** invisible — and both callers discard the value.
///
/// Recorded as a test rather than only as a paragraph, because §9's "behaviour preserved" is a
/// claim about what a caller can observe, and this is the one number that moves under it. Both
/// statements filter on `consumed_at IS NULL` with **no `expires_at` arm** on purpose
/// (`src/infrastructure/persistence/repositories/repository.rs:708`, `:793`), so today they stamp expired-but-unconsumed rows and
/// count them; once those rows are gone the counts are smaller.
///
/// Two accounts of identical shape, counted from either side of the pass, because the count is
/// destructive — a second call after the first has stamped every row returns zero, so "before"
/// and "after" cannot be the same account.
///
/// **What this does not assert, and cannot:** that nothing observable moves. The only callers
/// are `src/services/general/auth.rs:632` and `:321`, and both write `.await?;` — the value is dropped
/// at the call site, so there is no observation to make from outside. The assertion that nothing
/// a client can see changed is the byte-identical refusal in the two tests above; this one pins
/// the number itself, so that the next reader who decides to log it knows it means "rows this
/// statement killed" and not "sessions that were usable".
#[tokio::test]
async fn sweeping_shrinks_the_two_counts_whose_callers_discard_them() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let settings = common::mock_settings();
    let past = a_microsecond_past_the_cutoff(&settings);
    let counted_before = seed_account(&factory, "sweep-counts-before@example.com").await;
    let counted_after = seed_account(&factory, "sweep-counts-after@example.com").await;
    for account in [&counted_before, &counted_after] {
        let id = account.user_id;
        seed_refresh_token(&factory, id, &format!("expired-token-{id}"), past, None).await;
        seed_refresh_token(
            &factory,
            id,
            &format!("live-token-{id}"),
            still_live(),
            None,
        )
        .await;
        seed_reset_code(&factory, id, "111111", past, None).await;
        seed_reset_code(&factory, id, "222222", still_live(), None).await;
    }
    let tokens = factory.repository::<refresh_token::Entity>(&common::anonymous_session());
    let codes = factory.repository::<password_reset_code::Entity>(&common::anonymous_session());
    let worker = worker_over(
        &schema.conn,
        Arc::new(CapturingEmailSender::new()),
        settings,
    );

    let revoked_before = tokens
        .revoke_all_for_user(counted_before.user_id)
        .await
        .expect("the revoke-all runs");
    let superseded_before = codes
        .supersede_live_for_user(counted_before.user_id)
        .await
        .expect("the supersede runs");
    let report = worker
        .sweep(instant(SWEEP_NOW))
        .await
        .expect("the sweep pass runs");
    let revoked_after = tokens
        .revoke_all_for_user(counted_after.user_id)
        .await
        .expect("the revoke-all runs");
    let superseded_after = codes
        .supersede_live_for_user(counted_after.user_id)
        .await
        .expect("the supersede runs");

    assert_eq!(
        (revoked_before, superseded_before),
        (2, 2),
        "before the sweep each statement stamps the expired-but-unconsumed row as well as the \
         live one: neither carries an `expires_at` arm"
    );
    assert_eq!(
        (revoked_after, superseded_after),
        (1, 1),
        "afterwards the expired rows are gone, so each statement kills one row instead of two. \
         This is the one number the sweep moves, and both callers discard it \
         (`src/services/general/auth.rs:632`, `:321`)"
    );
    assert_eq!(
        (report.refresh_tokens, report.password_reset_codes),
        (2, 2),
        "one expired row per account per table, and stamping them on the way past did not spare \
         them: the sweep's filter is the expiry, not the consumption"
    );

    schema.teardown().await;
}

// === Criterion 21: two sweeps at the same moment ===============================

/// Two sweeps running at the same moment over the same rows both return `Ok`, and between them
/// delete each row exactly once.
///
/// §9 relies on there being **no cross-instance lock**, so this is the test that says the
/// reliance is sound. Every job deletes rows that are already dead and that no reader can
/// observe; two instances racing to delete the same row are a `DELETE` that affects one row and
/// a `DELETE` that affects none, and `Repository::delete` reports the second as `false` rather
/// than as an error (`src/infrastructure/persistence/repositories/repository.rs:514–515`). Each statement is its own transaction, so
/// there is nothing to deadlock on and the cost is wasted work bounded by one batch.
///
/// Each part of the arrangement is load-bearing, for
/// [`two_workers_draining_one_queue_deliver_every_notice_exactly_once`]'s reasons: a
/// **multi-thread** runtime so the two run on two threads rather than interleaving at await
/// points on one; a **pool each** so neither's statements queue behind the other's; and a
/// **committed** fixture (D26), because nothing uncommitted is visible to the other connection
/// at all.
///
/// **How the work split is deliberately not asserted.** A scheduler that ran one sweeper to
/// completion before the other read anything has done nothing wrong — that is the wasted-work
/// case, and it is allowed. What is asserted is the sum, which is what "each row once" means.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_sweeps_running_at_the_same_moment_both_succeed_and_delete_each_row_once() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let settings = common::mock_settings();
    let past = a_microsecond_past_the_cutoff(&settings);
    let account = seed_account(&factory, "sweep-contested@example.com").await;
    for _ in 0..CONTESTED {
        queue_settled(&factory, account.user_id, Some(past), None).await;
    }
    let gate = Arc::new(Barrier::new(2));

    let sweepers = [schema.separate_pool().await, schema.separate_pool().await].map(|conn| {
        let gate = Arc::clone(&gate);
        let settings = settings.clone();
        tokio::spawn(async move {
            let worker = worker_over(&conn, Arc::new(CapturingEmailSender::new()), settings);
            gate.wait().await;

            worker.sweep(instant(SWEEP_NOW)).await
        })
    });
    let [left, right] = sweepers;
    let (left, right) = tokio::join!(left, right);
    let left = left
        .expect("a sweeper's task ran to completion")
        .expect("both concurrent sweeps return Ok — a row somebody else deleted is not an error");
    let right = right
        .expect("a sweeper's task ran to completion")
        .expect("both concurrent sweeps return Ok — a row somebody else deleted is not an error");

    assert_eq!(
        left.outbox_messages + right.outbox_messages,
        u64::try_from(CONTESTED).expect("the fixture size fits a u64"),
        "between them the two passes deleted each row exactly once: a row the loser also \
         reported would push this sum above the fixture"
    );
    assert!(
        surviving_messages(&factory).await.is_empty(),
        "and the table is empty, so neither pass gave up on a row the other had not taken"
    );

    schema.teardown().await;
}

// === Criterion 22, and criterion 9's count =====================================

/// How many undeliverable notices the switch test seeds.
///
/// **Three, and no other test in this binary seeds three**, which is what makes the log
/// assertions below exact: a sweep line carries no message id, so the count is what identifies
/// the pass that logged it (see [`lines_naming`] and [`id_base`]).
const BURIED_WHILE_SWITCHED_OFF: usize = 3;

/// With the sweep switched off, a pass deletes nothing, delivery is unaffected, and the
/// undeliverable count is still taken and still reported at WARN.
///
/// Criterion 22, and the half of criterion 9 that says the count is reported **whether or not**
/// `sweep_enabled`. The switch is a legal hold or a forensic freeze: it governs deletion, which
/// is the irreversible half, and it governs nothing else (§18.12). So the same fixture is put to
/// three questions in one pass — what was deleted (nothing), what was observed (three), and what
/// the log says — and then the switch is turned on and the same rows are swept, which is what
/// makes "nothing was deleted" a statement about the switch rather than about the fixture.
///
/// **Delivery is asserted through the switched-off worker itself**, not through a second one:
/// the claim is that this worker, with deletions disabled, still delivers — a flag that could
/// silently swallow a message is the thing `tests/common/mod.rs` records as not shipping here,
/// and delivery deliberately has no switch at all.
#[tokio::test]
async fn with_the_sweep_switched_off_nothing_is_deleted_and_the_undeliverable_count_is_still_reported()
 {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let logs = common::captured_logs();
    let mut off = common::mock_settings();
    off.worker.sweep_enabled = false;
    let past = a_microsecond_past_the_cutoff(&off);
    let account = seed_account(&factory, "sweep-switched-off@example.com").await;
    for _ in 0..BURIED_WHILE_SWITCHED_OFF {
        queue_settled(&factory, account.user_id, None, Some(past)).await;
    }
    let old_delivered = queue_settled(&factory, account.user_id, Some(past), None).await;
    let pending = queue(&factory, account.user_id, instant(DUE_AT)).await;
    let mail = CapturingEmailSender::new();
    let worker_off = worker_over(&schema.conn, Arc::new(mail.clone()), off.clone());
    let worker_on = worker_over(
        &schema.conn,
        Arc::new(CapturingEmailSender::new()),
        common::mock_settings(),
    );

    let frozen = worker_off
        .sweep(instant(SWEEP_NOW))
        .await
        .expect("the switched-off sweep pass runs");
    let everything = surviving_messages(&factory).await;
    let delivered = worker_off
        .deliver_next(instant(DUE_AT))
        .await
        .expect("the delivery pass runs");
    let thawed = worker_on
        .sweep(instant(SWEEP_NOW))
        .await
        .expect("the switched-on sweep pass runs");

    assert_eq!(
        (frozen.deleted_total(), frozen.undeliverable),
        (
            0,
            u64::try_from(BURIED_WHILE_SWITCHED_OFF).expect("three fits a u64")
        ),
        "the switched-off pass deleted nothing and still took the count: the switch governs \
         deletion, never observation (§8.3, criterion 22)"
    );
    assert_eq!(
        everything.len(),
        BURIED_WHILE_SWITCHED_OFF + 2,
        "and every row is still there, including the delivered one that was old enough to go \
         (message {old_delivered}) and the notice still waiting to be sent (message {pending})"
    );
    assert_eq!(
        (delivered, mail.password_changed_len()),
        (Delivery::Delivered, 1),
        "delivery is unaffected by the switch — it is a switch on the sweep's deletions, and \
         delivery has none"
    );
    assert_eq!(
        (thawed.outbox_messages, thawed.undeliverable),
        (
            1,
            u64::try_from(BURIED_WHILE_SWITCHED_OFF).expect("three fits a u64")
        ),
        "with the switch on, the same old delivered row goes — so the frozen pass was frozen \
         rather than out of work — and the three undeliverable rows are still counted and still \
         kept"
    );
    let logged = logs.contents();
    assert_eq!(
        lines_naming(
            &logged,
            UNDELIVERABLE_WARN,
            "undeliverable",
            u64::try_from(BURIED_WHILE_SWITCHED_OFF).expect("three fits a u64")
        )
        .len(),
        2,
        "both passes warned, the switched-off one included: criterion 9's report is on every \
         sweep tick, and each of those rows is an account holder who was not told"
    );
    assert_eq!(
        lines_naming(
            &logged,
            SWITCHED_OFF,
            "undeliverable",
            u64::try_from(BURIED_WHILE_SWITCHED_OFF).expect("three fits a u64")
        )
        .len(),
        1,
        "and the frozen pass said so once, which is the only thing that tells a switched-off \
         pass apart from one that found nothing to delete — both report zero deletions"
    );

    schema.teardown().await;
}

// === Criterion 23: a backlog larger than one batch =============================

/// A backlog larger than one batch is worked off over consecutive passes, and the pass that
/// fills its batch says so in the log.
///
/// **The fixture is seeded from [`SWEEP_BATCH`] itself**, one row more than a batch, so this
/// test follows the constant instead of restating it. It used to seed from `MAX_PAGE_SIZE` —
/// the number `SWEEP_BATCH` happens to equal today — because the constant was private; task 16
/// made it `pub` for exactly this, and the visibility is the only thing that changed.
///
/// **What that buys is the day §9's 500 is restored**, which needs an unclamped limit from
/// `src/infrastructure/persistence/` for reads no client supplies a page size for. On that day this test seeds 501 rows,
/// takes 500 in its first pass and one in its second, and needs no edit at all. While the two
/// numbers disagree, `QueryOptions::take` *clamps* rather than rejects (security.md §5, D14), so
/// a `SWEEP_BATCH` above `MAX_PAGE_SIZE` would be a number that never happens — every read would
/// return at most the page size and the "batch was full" comparison would wait for a count that
/// cannot arrive. `src/utilities/workflows/worker.rs` holds that as a compile-time assertion,
/// `SWEEP_BATCH <= MAX_PAGE_SIZE`, which is why this test can seed from the batch and say
/// nothing about the page size.
///
/// The rows are seeded with staggered `delivered_at`, so the survivor of the first pass is the
/// **newest** — which is `sweep_batch`'s `order_asc` doing its job. Oldest first is what makes a
/// backlog get worked off from the far end rather than from wherever the query plan started.
#[tokio::test]
async fn a_backlog_larger_than_one_batch_is_worked_off_over_consecutive_passes() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let logs = common::captured_logs();
    let settings = common::mock_settings();
    let oldest = retention_cutoff(&settings) - Duration::days(1);
    let account = seed_account(&factory, "sweep-backlog@example.com").await;
    let mut queued = Vec::new();
    for index in 0..=SWEEP_BATCH {
        let delivered_at =
            oldest + Duration::seconds(i64::try_from(index).expect("the batch fits an i64"));
        queued.push(queue_settled(&factory, account.user_id, Some(delivered_at), None).await);
    }
    let newest = *queued.last().expect("the backlog is not empty");
    let worker = worker_over(
        &schema.conn,
        Arc::new(CapturingEmailSender::new()),
        settings,
    );

    let first = worker
        .sweep(instant(SWEEP_NOW))
        .await
        .expect("the first sweep pass runs");
    let survived_the_first = surviving_messages(&factory).await;
    let second = worker
        .sweep(instant(SWEEP_NOW))
        .await
        .expect("the second sweep pass runs");

    assert_eq!(
        first.outbox_messages, SWEEP_BATCH,
        "one pass deletes at most one batch, however much older than the window the backlog is"
    );
    assert_eq!(
        survived_the_first,
        vec![newest],
        "and it took the oldest rows first, so what is left is the newest of the backlog"
    );
    assert_eq!(
        second.outbox_messages, 1,
        "the next pass takes the remainder: a backlog is worked off over consecutive passes, \
         which is the catch-up mechanism — one pass is not (§9)"
    );
    assert!(
        surviving_messages(&factory).await.is_empty(),
        "and then there is nothing left"
    );
    let logged = logs.contents();
    let filled = lines_naming(&logged, FILLED_ITS_BATCH, "batch", SWEEP_BATCH);
    assert_eq!(
        filled.len(),
        1,
        "exactly one pass in this binary filled its batch and said so — the first one here. \
         Consecutive lines like it are the operator's signal to move to a set-based delete"
    );
    assert_eq!(
        (
            numeric_field(filled[0], "found"),
            numeric_field(filled[0], "deleted")
        ),
        (Some(SWEEP_BATCH), Some(SWEEP_BATCH)),
        "and the line names the batch it filled and the rows it removed, which is what makes it \
         readable without the report beside it"
    );
    assert!(
        filled[0].contains(r#"table="outbox_messages""#),
        "naming the table it filled, from the entity's own declared table name (§14)"
    );

    schema.teardown().await;
}

// === The loop tier (§17 tier 7) ================================================
//
// Criteria 24, 25 and 28: `Worker::run` itself. Everything above this line is judged against an
// argument — `deliver_next` and `sweep` both take `now`, which is why no test of them waits for
// anything. **The loop is the one part of this component that reads the clock**, so the tier
// below is the one that cannot state the instant it wants, and every test in it therefore runs
// at a one-second poll interval and waits on a bounded poll for something to have happened
// (§17, and criterion 8's test above for the same trade at a one-second send timeout).
//
// Nothing here waits on a committed default. A tier that inherited `poll_interval_secs = 5`
// would spend five seconds per tick, in a suite that already commits for real against a
// containerised Postgres.

/// The poll interval every test in this tier runs at.
///
/// One second is the smallest period a toml can express and the smallest [`tick_period`] would
/// hand the timer, and it is also this tier's whole stopwatch: a loop that noticed the signal
/// only when its next tick came round would take up to this long to stop, and [`PROMPTLY`] is a
/// quarter of it.
///
/// [`tick_period`]: locknut::utilities::workflows::worker
const FAST_POLL: StdDuration = StdDuration::from_secs(1);

/// The sweep interval every test in this tier runs at: an hour, which — because an interval's
/// **first tick is immediate** — means exactly **one** sweep per test, the boot one.
///
/// That single sweep is load-bearing rather than incidental. It is the loop's *second* tick (the
/// `biased` select takes the poll first), so a line from it is proof that the loop got past its
/// first tick and is now parked waiting for the next one. Two tests below need exactly that
/// before they flip the flag — a signal sent while the loop is parked, with a full poll period
/// ahead of it, is what gives [`PROMPTLY`] its teeth — and one of them needs it for a second
/// reason: a tick that ran *after* the failing one is how "an `Err` never ends the loop" is
/// observed rather than assumed.
const BOOT_SWEEP_ONLY: u64 = 3_600;

/// How long after the flag is flipped an **idle** `run` may take to return (criterion 24).
///
/// 250 ms, and the number is picked from three directions rather than from comfort:
///
/// - It is **a quarter of [`FAST_POLL`]**. Both tests that assert it flip the flag with a full
///   poll period ahead of them, so a loop that noticed the signal only at its next tick takes
///   about a second and misses this by a factor of four. That defect is the reason the bound is
///   not simply "inside the grace", which a whole extra tick would also satisfy.
/// - It is **a twentieth of the fixture's `shutdown_grace_secs`**, which is criterion 24's own
///   words: "well inside the grace period".
/// - It is about **1600×** the 155 µs an idle loop actually took to return when this tier was
///   written. Tighter would be measuring the machine rather than the loop — this suite shares a
///   CI box with whatever else is running, and a scheduler that parks a task for 50 ms is a
///   loaded box and not a regression.
const PROMPTLY: StdDuration = StdDuration::from_millis(250);

/// The bound every join in this tier is made under, and **not** a promptness assertion.
///
/// A hang guard: without it, a loop that never returned would wedge the binary until the
/// harness timed the whole run out, with nothing in the output saying which test stopped.
/// Criterion 24's real bound is [`PROMPTLY`]; the two tests that have work to finish after the
/// signal — a parked send, a settle — assert only that they stopped at all.
const STOP_WITHIN: StdDuration = StdDuration::from_secs(10);

/// The bound [`settle_until`] waits under, for [`STOP_WITHIN`]'s reason: what it buys is a named
/// failure instead of a wedged binary.
const APPEARS_WITHIN: StdDuration = StdDuration::from_secs(10);

/// How many *healthy* notices sit behind the poisoned one in criterion 28's fixture.
///
/// Two rather than one, and it is [`lines_naming`]'s trick as much as an assertion: the tick
/// that recovers from the panic therefore logs `delivered=2`, a count no other test in this
/// binary produces, so criterion 25's assertion about a drain that delivered **one** and ended
/// on the signal cannot be answered by a line this test wrote. It also says something the
/// criterion is about — the poisoned message's neighbours are unaffected, and there is more
/// than one of them.
const NEIGHBOURS: usize = 2;

/// The retention window the idle-loop test runs with.
///
/// Not 30 because it is not about retention at all: it is [`id_base`]'s trick applied to the one
/// number a sweep line carries. `retention_days=17` appears on no other line in this binary, so
/// a [`SWEPT_NOTHING`] line carrying it is *this* test's boot sweep and not a neighbour's.
const IDLE_RETENTION_DAYS: u32 = 17;

/// The same trick for the test that runs a failing settle under the loop. A different number
/// from [`IDLE_RETENTION_DAYS`] because the two tests can be running at the same moment and each
/// counts its own line.
const UNRECORDED_RETENTION_DAYS: u32 = 19;

// === Fixed phrases from the loop's own log lines (§10, §14) ====================

/// `run`'s ERROR arm, and the **only** ERROR the loop itself writes (criterion 28).
///
/// A tick that came back as an `Err` is a WARN — see [`TICK_DATABASE_ERROR`] — so a build that
/// logged the database arm at ERROR would break the "exactly one ERROR line per event" property
/// this file pins, and this phrase is what tells the two arms apart in the buffer.
const TICK_PANICKED: &str = "a worker tick panicked; the loop carried on";

/// `run`'s WARN arm: the tick returned `Err`, the loop is backing off until the next one.
const TICK_DATABASE_ERROR: &str = "the worker's tick ended on a database error";

/// `drain`'s `ending` when the flag was set before a claim — the log's own account of criterion
/// 25's second half, and the one thing that tells "the backlog was not claimed because the
/// signal arrived" apart from "the backlog was not claimed because there was none".
const ENDED_ON_THE_SIGNAL: &str = "the shutdown signal arrived, so nothing further was claimed";

/// The sweep's DEBUG line when nothing was older than the retention window. Used here as a
/// marker that a tick completed, never as a claim about the sweep — that is the tier above.
const SWEPT_NOTHING: &str = "the sweep found nothing older than the retention window";

/// The panic message [`PanicOnceSender`] panics with, and the string criterion 28 hunts for.
///
/// Nonsense on purpose: it appears nowhere else in this repository, so one `contains` over the
/// captured buffer is a complete answer to "did the payload reach a log line?".
///
/// **The search is against the captured `tracing` buffer and deliberately not against process
/// stderr.** The runtime's own default panic hook still prints the payload to stderr, and `run`
/// does not silence it — silencing it is a process-wide decision the loop declined to take
/// (§10) — so a test that grepped stderr would fail against correct code and the next reader
/// would "fix" it by weakening the assertion. What security.md §2 \[HARD\] and §14 forbid is a
/// **log line**, and [`common::captured_logs`] is every log line this binary writes, at every
/// level down to `TRACE`.
const PANIC_SENTINEL: &str = "worker-tick-panic-sentinel-must-not-be-logged";

// === The loop tier's fixtures and waiting ======================================

/// An instant already comfortably in the past, at the column's resolution.
///
/// **This tier cannot use this file's literal instants, and that is its whole difference from
/// the tiers above.** `deliver_next` is judged against an argument, so those tests name the
/// instant they want; `run` reads `Utc::now()` itself (§10), so a notice is due to it only if
/// `next_attempt_at` is genuinely behind the clock when a tick fires. An hour is more skew than
/// two containers on one host can have, and the truncation is `an_instant_after_the_operators_present`'s:
/// `TIMESTAMPTZ` keeps microseconds, so an untruncated value would not come back equal to
/// itself.
fn already_due() -> DateTime<Utc> {
    (Utc::now() - Duration::hours(1)).trunc_subsecs(6)
}

/// Polls `condition` every 25 ms until it holds.
///
/// `tests/realtime.rs`'s helper of the same name, for the same reason: a fixed sleep either
/// passes early by luck or fails on a loaded machine, while a bounded poll fails only when the
/// thing genuinely never happened (§19 risk 3). This tier needs one because the loop's own
/// schedule is the subject and there is no `now` to move.
///
/// # Panics
/// Panics after `within`, naming the behaviour that did not occur. The captured buffer is never
/// printed — here or anywhere in this file — for the reason the module docs give.
async fn settle_until(within: StdDuration, describe: &str, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();

    loop {
        if condition() {
            return;
        }

        assert!(
            started.elapsed() < within,
            "{describe} did not happen within {within:?}"
        );
        tokio::time::sleep(StdDuration::from_millis(25)).await;
    }
}

/// Spawns `run` and hands back the switch that stops it and the handle that says it stopped.
///
/// The sender is returned rather than dropped, and that is not tidiness: `stopping` reads a
/// **closed** channel as a shutdown (§10), so a test that let the sender go out of scope would
/// be asserting that the loop notices a dead process rather than that it notices the flag.
///
/// `run` takes the `Worker` by value and returns `()`, so the handle carries nothing but the
/// fact of its return — which is the whole of what criteria 24 and 25 wait on.
fn spawn_loop(worker: Worker) -> (watch::Sender<bool>, JoinHandle<()>) {
    let (shutdown, receiver) = watch::channel(false);

    (shutdown, tokio::spawn(worker.run(receiver)))
}

/// Waits for `run` to return, bounded by [`STOP_WITHIN`], failing with which half did not
/// happen.
///
/// The second `expect` is worth its line rather than being `let _ =`: `run`'s whole claim is
/// that a panicking **tick** never reaches the loop (§10), so a `JoinError` here would mean the
/// isolation failed rather than that a pass did — a different defect from the one criterion 28
/// is about, and one that would otherwise surface as a confusing assertion failure further down.
async fn joined(handle: JoinHandle<()>) {
    tokio::time::timeout(STOP_WITHIN, handle)
        .await
        .expect("`run` returned after the signal rather than running on")
        .expect("`run` itself never panics: a panicking tick is isolated from the loop (§10)");
}

/// Every captured line **at ERROR level** that names `message_id`.
///
/// The level is read from the start of the line, which [`common::captured_logs`] is what makes
/// possible: its formatter is `without_time()` and `with_ansi(false)`, so every line begins with
/// the five-character level and nothing before it. `"ERROR "` is therefore an exact prefix
/// rather than a substring that a word inside some message could satisfy.
///
/// What it is for is the property §10 leans on and this file pins: **exactly one ERROR line per
/// event**. A pass that sent a notice and could not record it logs its own ERROR — the honest
/// one, naming the message — and returns `Err`; the loop that receives that `Err` logs a WARN
/// and not a second ERROR. So this count stays at one when the pass runs under `run` rather than
/// under a direct call, which is the only place that can be checked end to end.
fn error_lines_about(logged: &str, message_id: i64) -> Vec<&str> {
    let needle = format!("message_id={message_id} ");

    logged
        .lines()
        .filter(|line| line.starts_with("ERROR ") && line.contains(&needle))
        .collect()
}

/// An [`IEmailSender`] whose **first** notice send panics and whose every send after it
/// succeeds.
///
/// Criterion 28's double, and the one new double §17 says this spec needs. The panic payload is
/// [`PANIC_SENTINEL`] and nothing else, so the buffer search is exact rather than a guess at
/// what a panic message looks like.
///
/// Panicking on purpose is the point and not a lapse: CLAUDE rule 1 exempts tests, and what is
/// under test is precisely what the loop does with a panic arriving from arbitrary depth — a
/// transport, a repository, or this.
struct PanicOnceSender {
    /// Written only by the sends that do **not** panic, so this capture's length is "notices
    /// delivered after the poisoned one" and nothing else.
    sent: CapturingEmailSender,

    /// Whether the panic is still owed. Swapped once, so exactly one send panics however many
    /// ticks reach this sender — which is what makes "a later tick still delivers" observable
    /// rather than a second identical failure.
    armed: AtomicBool,
}

impl PanicOnceSender {
    fn new() -> Self {
        Self {
            sent: CapturingEmailSender::new(),
            armed: AtomicBool::new(true),
        }
    }
}

#[async_trait]
impl IEmailSender for PanicOnceSender {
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
        if self.armed.swap(false, Ordering::SeqCst) {
            panic!("{PANIC_SENTINEL}");
        }

        self.sent.send_password_changed(to).await
    }
}

// === Criterion 24: an idle loop stops on the signal ============================

/// An idle `run` returns when the flag is flipped, well inside the grace period and nowhere near
/// its next tick.
///
/// The flag is flipped once the loop has been through **both** of its boot ticks — the poll,
/// then the sweep, in the order `biased;` fixes — so the loop is parked with a full
/// [`FAST_POLL`] ahead of it at the moment of the signal. That is what makes [`PROMPTLY`] an
/// assertion about the `changed()` arm rather than about luck: a loop that only read the flag
/// when its next tick came round would return about a second later and miss the bound fourfold.
///
/// The boot sweep is identified by this test's own [`IDLE_RETENTION_DAYS`], because the buffer
/// is the whole binary's and three other tests in this tier write the same sentence.
#[tokio::test]
async fn an_idle_run_ends_promptly_when_the_shutdown_flag_is_flipped() {
    let schema = PrivateSchema::migrated().await;
    let logs = common::captured_logs();
    let mut settings = common::mock_settings();
    settings.worker.poll_interval_secs = FAST_POLL.as_secs();
    settings.worker.sweep_interval_secs = BOOT_SWEEP_ONLY;
    settings.worker.retention_days = IDLE_RETENTION_DAYS;
    let mail = CapturingEmailSender::new();
    let worker = worker_over(&schema.conn, Arc::new(mail.clone()), settings);
    let (shutdown, handle) = spawn_loop(worker);
    settle_until(
        APPEARS_WITHIN,
        "the loop's boot poll and boot sweep, after which it is parked",
        || {
            let logged = logs.contents();
            !lines_naming(
                &logged,
                SWEPT_NOTHING,
                "retention_days",
                u64::from(IDLE_RETENTION_DAYS),
            )
            .is_empty()
        },
    )
    .await;

    let signalled = Instant::now();
    shutdown
        .send(true)
        .expect("the loop still holds its receiver");
    joined(handle).await;
    let elapsed = signalled.elapsed();

    assert!(
        elapsed < PROMPTLY,
        "an idle loop returns on the signal rather than at its next tick: {elapsed:?} elapsed, \
         against a {PROMPTLY:?} bound and a {FAST_POLL:?} poll interval"
    );
    assert!(
        mail.password_changed_is_empty(),
        "an empty queue is an idle loop: nothing was handed to the relay"
    );

    schema.teardown().await;
}

/// A worker spawned **after** the signal has already gone out claims nothing and returns at
/// once, with a notice sitting due in front of it.
///
/// Criterion 24's other half, and the only test in this tier that is deterministic rather than
/// bounded: the flag is set before `run` is ever polled, so there is no race to lose. The
/// assertions that carry it are the row's, not the clock's — `attempts` still zero and
/// `next_attempt_at` still the instant the enqueue wrote means the loop never even *claimed*,
/// which is the flag being read before the first `select!` rather than after the first
/// (immediate) tick. Moving that check one line down would deliver the notice and fail here.
///
/// `run` still writes its "started" line before that check, so this worker logs started and
/// stopped microseconds apart. That is intended and is not what this test is about: the line
/// says a worker was constructed, which is true, and an operator reading a deploy log is better
/// served by seeing both than by seeing neither.
#[tokio::test]
async fn a_worker_spawned_after_the_signal_claims_nothing_and_stops_at_once() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let account = seed_account(&factory, "loop-late-start@example.com").await;
    let due_at = already_due();
    let message_id = queue(&factory, account.user_id, due_at).await;
    let mut settings = common::mock_settings();
    settings.worker.poll_interval_secs = FAST_POLL.as_secs();
    settings.worker.sweep_interval_secs = BOOT_SWEEP_ONLY;
    let mail = CapturingEmailSender::new();
    let worker = worker_over(&schema.conn, Arc::new(mail.clone()), settings);
    // Not `spawn_loop`: the whole subject is a flag that was already set when the loop started,
    // so the flip has to happen between the channel and the spawn.
    let (shutdown, receiver) = watch::channel(true);

    let started = Instant::now();
    let handle = tokio::spawn(worker.run(receiver));
    joined(handle).await;
    let elapsed = started.elapsed();

    assert!(
        elapsed < PROMPTLY,
        "a worker started after the signal exits at once: {elapsed:?} elapsed, against a \
         {PROMPTLY:?} bound"
    );
    assert!(
        mail.password_changed_is_empty(),
        "there was a notice due and nothing was sent"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (
            row.attempts,
            row.next_attempt_at,
            row.delivered_at,
            row.failed_at
        ),
        (0, due_at, None, None),
        "and it was never claimed either: the flag is read before the first `select!`, so the \
         tick that would have fired immediately never ran (§10)"
    );
    drop(shutdown);

    schema.teardown().await;
}

// === Criterion 25: a send in flight when the signal arrives ====================

/// A send that is in flight when the signal arrives **finishes**, its outcome is recorded, and
/// the notice behind it is left pending, unclaimed, with its attempt count untouched.
///
/// The whole of criterion 25, and the fixture is [`GatedNoticeSender`] because the property is
/// structural rather than a measurement: with zero permits on the gate, the first send
/// *cannot* have completed while the test holds it, so flipping the flag at that moment is
/// provably flipping it mid-send. `arrived` is what keeps that honest — without it an empty
/// capture would equally describe a pass that had not entered the sender yet.
///
/// **The second notice's `attempts` is the assertion the whole criterion rests on.** Zero means
/// the drain read the flag *before* its next claim and stopped there: the backlog ended, the
/// message did not. Any other number means the signal cost a notice an attempt out of a budget
/// that exists to survive a relay outage — and at `max_attempts` it would mean the shutdown
/// buried it.
///
/// The drain's own line is asserted beside the rows because it is the only thing that tells
/// "nothing further was claimed because the signal arrived" apart from "nothing further was
/// claimed because there was nothing there". It is identified by `delivered=1`, a count no other
/// test in this tier produces — see [`NEIGHBOURS`].
#[tokio::test]
async fn a_send_in_flight_when_the_signal_arrives_finishes_and_nothing_further_is_claimed() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let logs = common::captured_logs();
    let first_account = seed_account(&factory, "loop-shutdown-in-flight@example.com").await;
    let second_account = seed_account(&factory, "loop-shutdown-untouched@example.com").await;
    let first_due = already_due();
    let second_due = first_due + Duration::seconds(1);
    let first_id = queue(&factory, first_account.user_id, first_due).await;
    let second_id = queue(&factory, second_account.user_id, second_due).await;
    let mut settings = common::mock_settings();
    settings.worker.poll_interval_secs = FAST_POLL.as_secs();
    settings.worker.sweep_interval_secs = BOOT_SWEEP_ONLY;
    let mail = GatedNoticeSender::new();
    let sent = mail.sent.clone();
    let gate = mail.clone();
    let worker = worker_over(&schema.conn, Arc::new(mail), settings);
    let (shutdown, handle) = spawn_loop(worker);
    settle_until(
        APPEARS_WITHIN,
        "the first notice's send reaching the gate",
        || gate.arrived() == 1,
    )
    .await;

    shutdown
        .send(true)
        .expect("the loop still holds its receiver");
    let delivered_while_parked = sent.password_changed_len();
    let second_while_parked = read_back(&factory, second_id).await.attempts;
    gate.open();
    joined(handle).await;

    assert_eq!(
        (delivered_while_parked, second_while_parked),
        (0, 0),
        "the signal really did arrive mid-send: the gate had no permit, so no send can have \
         completed, and the notice behind it had not been claimed either"
    );
    assert_eq!(
        sent.password_changed_len(),
        1,
        "the parked send finished after the signal rather than being cancelled with it"
    );
    assert_eq!(
        sent.password_changed_count_for(&first_account.email),
        1,
        "and it was the notice that was in flight"
    );
    assert_eq!(
        gate.arrived(),
        1,
        "the second notice's send was never entered: the drain reads the flag before every \
         claim, so a shutdown ends the backlog rather than the message (§10)"
    );
    let first = read_back(&factory, first_id).await;
    assert!(
        first.delivered_at.is_some_and(|at| at > first_due),
        "the outcome of the finished send was recorded, at the instant of the pass that sent it"
    );
    assert_eq!(
        (first.failed_at, first.attempts),
        (None, 1),
        "one attempt, and nothing about it says undeliverable"
    );
    let second = read_back(&factory, second_id).await;
    assert_eq!(
        (
            second.attempts,
            second.next_attempt_at,
            second.delivered_at,
            second.failed_at
        ),
        (0, second_due, None, None),
        "and the notice behind it is exactly as the enqueue left it — pending, unclaimed, its \
         budget untouched. A shutdown that spent an attempt would be a deploy that costs every \
         queued notice one retry"
    );
    assert_eq!(
        lines_naming(&logs.contents(), ENDED_ON_THE_SIGNAL, "delivered", 1).len(),
        1,
        "and the tick said why it stopped where it did, which is the only thing that tells the \
         signal apart from an empty queue"
    );

    schema.teardown().await;
}

// === Criterion 28: a tick that panics ==========================================

/// A pass that panics does not end the worker: the failure is one ERROR line **without the
/// payload**, and a later tick delivers.
///
/// Three notices and a sender that panics once. The first tick claims the oldest and panics
/// inside the send; the panic surfaces as a join error, the loop logs it and carries on; the
/// next tick claims the two behind it and delivers both. The poisoned row is left claimed under
/// its lease with one attempt spent — which is §10's "the poison has an end", since a message
/// that panics its pass every time still burns its budget and is eventually buried.
///
/// **The sentinel is searched for in the captured `tracing` buffer and deliberately not in
/// process stderr** — see [`PANIC_SENTINEL`] for why grepping stderr would fail against correct
/// code. The line is also asserted to carry no `error=` field: `JoinError`'s `Display` *and* its
/// `Debug` interpolate the panic payload (`tokio-1.53.1/src/runtime/task/error.rs:139–150`), so
/// the way `run` keeps the payload out is to never render the join error at all, and a field
/// holding it is the shape that regression would take.
#[tokio::test]
async fn a_tick_that_panics_is_logged_without_its_payload_and_a_later_tick_delivers() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let logs = common::captured_logs();
    let account = seed_account(&factory, "loop-panicking-pass@example.com").await;
    let poisoned_due = already_due();
    let poisoned_id = queue(&factory, account.user_id, poisoned_due).await;
    let mut neighbours = Vec::new();
    for behind in 1..=NEIGHBOURS {
        let due = poisoned_due + Duration::seconds(i64::try_from(behind).expect("two fits an i64"));
        neighbours.push(queue(&factory, account.user_id, due).await);
    }
    let mut settings = common::mock_settings();
    settings.worker.poll_interval_secs = FAST_POLL.as_secs();
    settings.worker.sweep_interval_secs = BOOT_SWEEP_ONLY;
    let mail = PanicOnceSender::new();
    let sent = mail.sent.clone();
    let worker = worker_over(&schema.conn, Arc::new(mail), settings);
    let (shutdown, handle) = spawn_loop(worker);
    settle_until(
        APPEARS_WITHIN,
        "the tick after the one that panicked",
        || sent.password_changed_len() == NEIGHBOURS,
    )
    .await;

    shutdown
        .send(true)
        .expect("the loop still holds its receiver");
    joined(handle).await;

    let logged = logs.contents();
    let panicked: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains(TICK_PANICKED))
        .collect();
    assert_eq!(
        panicked.len(),
        1,
        "one panicking tick is one line: the loop neither died with it nor logged it twice. The \
         buffer is deliberately not printed — see this file's module docs"
    );
    assert!(
        panicked[0].starts_with("ERROR "),
        "at ERROR level, which §14's table says is where a pass that panicked belongs"
    );
    assert!(
        panicked[0].contains(r#"tick="delivery""#),
        "naming which of the loop's two ticks it was, in fixed text written in this repository"
    );
    assert!(
        !logged.contains(PANIC_SENTINEL),
        "the panic payload reached no log line at any level: it is arbitrary text from arbitrary \
         depth, and a transport panicking over a malformed address would put the address in it \
         (§14, security.md §2)"
    );
    assert!(
        !panicked[0].contains("error="),
        "and nothing derived from the `JoinError` is rendered into the line either — both its \
         `Display` and its `Debug` interpolate that payload"
    );
    assert_eq!(
        sent.password_changed_len(),
        NEIGHBOURS,
        "a later tick delivered, which is the half of criterion 28 that says the worker survived \
         rather than merely logged"
    );
    for id in neighbours {
        let row = read_back(&factory, id).await;
        assert!(
            row.delivered_at.is_some() && row.failed_at.is_none() && row.attempts == 1,
            "the poisoned message's neighbours are delivered normally and cost one attempt each"
        );
    }
    let poisoned = read_back(&factory, poisoned_id).await;
    assert_eq!(
        (poisoned.attempts, poisoned.delivered_at, poisoned.failed_at),
        (1, None, None),
        "and the message whose pass panicked spent an attempt at the claim and recorded no \
         outcome: it is pending under its lease, and it is that spent attempt that gives a \
         message which panics every pass an end (§5, §10)"
    );

    schema.teardown().await;
}

// === The loop's other arm: a tick that ended on a database error ===============

/// A tick that ends on a database error is **one WARN**, the loop carries on, and the pass's own
/// ERROR is still the only ERROR about that message.
///
/// Not a numbered criterion of its own: it is §10's and §14's answer to why the database arm is
/// not an ERROR, run end to end. §7.2 step 5 returns `Err` from a pass that *did* send the
/// message and could not record it, and that pass has already logged the honest ERROR naming the
/// message — so a second ERROR from the loop would print two error lines for one event and break
/// the property [`one_line_about`] and [`error_lines_about`] pin everywhere above. The tier
/// above reaches the same arm by calling `deliver_next` directly; this is the only place the
/// *loop's* line sits beside the *pass's* line in one buffer, which is the only place the
/// property can be counted end to end.
///
/// [`SettleBreakingSender`] is the delivery tier's double, unchanged. Its constraint stays on
/// the table after the first send, so the row could fail again — it does not, because the claim
/// leased it for two minutes, and the loop's next tick therefore finds nothing due. That is why
/// "exactly one" below is a property of the code and not of when the flag happened to be
/// flipped.
///
/// The flag is flipped once the **boot sweep** has run, which is the tick after the failing one:
/// an `Err` is a WARN and a wait, never the end of the loop (§10).
#[tokio::test]
async fn a_tick_that_ends_on_a_database_error_is_one_warn_and_the_loop_carries_on() {
    let schema = PrivateSchema::migrated().await;
    let factory = RepositoryFactory::new(schema.conn.clone());
    let logs = common::captured_logs();
    let account = seed_account(&factory, "loop-unrecorded-settle@example.com").await;
    let message_id = queue(&factory, account.user_id, already_due()).await;
    let mut settings = common::mock_settings();
    settings.worker.poll_interval_secs = FAST_POLL.as_secs();
    settings.worker.sweep_interval_secs = BOOT_SWEEP_ONLY;
    settings.worker.retention_days = UNRECORDED_RETENTION_DAYS;
    let breaker = SettleBreakingSender::new(schema.separate_pool().await);
    let sent = breaker.sent.clone();
    let worker = worker_over(&schema.conn, Arc::new(breaker), settings);
    let (shutdown, handle) = spawn_loop(worker);
    settle_until(
        APPEARS_WITHIN,
        "the tick after the one that ended on a database error",
        || {
            let logged = logs.contents();
            !lines_naming(
                &logged,
                SWEPT_NOTHING,
                "retention_days",
                u64::from(UNRECORDED_RETENTION_DAYS),
            )
            .is_empty()
        },
    )
    .await;

    shutdown
        .send(true)
        .expect("the loop still holds its receiver");
    joined(handle).await;

    let logged = logs.contents();
    assert_eq!(
        sent.password_changed_len(),
        1,
        "the notice really went to the relay before the settle failed"
    );
    one_line_about(&logged, SENT_NOT_RECORDED, message_id, account.user_id);
    assert_eq!(
        error_lines_about(&logged, message_id).len(),
        1,
        "and that is the *only* ERROR line about the message: the loop's own line for the same \
         event is a WARN, so one event is one error line even end to end (§10, §14)"
    );
    let warned: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains(TICK_DATABASE_ERROR))
        .collect();
    assert_eq!(
        warned.len(),
        1,
        "the loop logged its own line once — what the *loop* did, leaving what happened to the \
         notice to the pass that knows it"
    );
    assert!(
        warned[0].starts_with(" WARN "),
        "at WARN, which is what keeps the ERROR count at one"
    );
    assert!(
        warned[0].contains(r#"tick="delivery""#) && warned[0].contains("error=database error"),
        "naming the tick and rendering the error through `AppError`'s opaque `Display`, which is \
         a fixed string in `src/core/settings/error.rs` and cannot carry a relay's words or an address (§14)"
    );
    assert_eq!(
        lines_naming(
            &logged,
            SWEPT_NOTHING,
            "retention_days",
            u64::from(UNRECORDED_RETENTION_DAYS)
        )
        .len(),
        1,
        "and the tick after the failing one ran: nothing ends this loop except the signal (§10)"
    );
    let row = read_back(&factory, message_id).await;
    assert_eq!(
        (row.delivered_at, row.failed_at, row.attempts),
        (None, None, 1),
        "the row is neither delivered nor buried: it is pending under the lease its claim wrote, \
         which is what makes it eligible again once the lease passes (criterion 12)"
    );

    schema.teardown().await;
}

// ===============================================================================
// The process tier — the binary itself (tasks.md box 20, §17 tier 8; criterion 31)
// ===============================================================================

/// The first line [`Worker::run`] writes, and the one string this tier must **not** find.
///
/// A substring of exactly one `tracing` call in `src/utilities/workflows/worker.rs` — the INFO that precedes the
/// first tick. `run` writes it before anything can go wrong inside it, so it is present for a
/// worker that starts and immediately fails, which is what makes its absence a statement about
/// the worker never being *constructed* rather than about it not getting far.
const WORKER_STARTED: &str = "the delivery worker started";

/// The line `persistence::context::pool::connect` writes once the pool is up. The vacuity guard for the test
/// below: it is an INFO from this repository's own code, so finding it proves the subscriber
/// was installed, that the level this process ran at reaches INFO, and that its output is the
/// stream being searched — three things an empty capture would otherwise satisfy silently.
const POOL_ESTABLISHED: &str = "database connection pool established";

/// sea-orm-migration's own INFO at the top of `Migrator::status`. The second guard: the
/// subcommand did not merely boot, it ran.
const MIGRATION_STATUS_CHECKED: &str = "Checking migration status";

/// **Criterion 31**: a subcommand boots the real binary and no delivery worker is ever started.
///
/// In the style of `tests/migrations.rs::a_failing_migrate_command_exits_non_zero`, and for the
/// same reason it is a process and not a call: `main` decides this, and it decides it by
/// *returning* — `run_subcommand` is reached before the pool, the listener, the router and the
/// one `tokio::spawn` that starts a worker, so there is no flag to read and no function to call
/// that would answer the question from inside this binary. The only witness is what the process
/// printed.
///
/// **Against the test database, in a private schema of its own.** `Migrator::status` calls
/// `install`, which creates `seaql_migrations` — so a run against the default search path would
/// migrate `public`, which `tests/migrations.rs` requires to stay unmigrated. The schema is this
/// test's, already carrying the real migration set, and it is reached by the one mechanism that
/// works from outside the process: sqlx's `options` parameter on the URL, which Postgres applies
/// as a `-c search_path=…` on connect.
///
/// Every setting the configuration requires is passed to the child and **nothing is written to
/// `.env`**: the JWT secret is this suite's own test constant and the cache URL the suite's test
/// cache, supplied for the length of one process. None may be left to `.env`, which the child
/// reads from its working directory or any parent: a developer's copy fills the gap locally,
/// and CI has none.
///
/// The child runs at `debug`, with any ambient `RUST_LOG` removed. Both halves matter: the start
/// line is INFO, so a child filtered to `warn` would pass this test for the wrong reason, and a
/// developer's exported `RUST_LOG` would otherwise decide what the assertion means.
#[tokio::test]
async fn a_subcommand_boots_the_binary_and_starts_no_delivery_worker() {
    let schema = PrivateSchema::migrated().await;

    // `std::process::Command` on the test's own thread: `tokio::process` is not a feature this
    // crate enables, and there is nothing else for this runtime to do while the child runs.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_locknut"))
        .args(["migrate", "status"])
        // `Settings::load` reads `config/default.toml` relative to the working directory.
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("APP__DATABASE__URL", common::url_into_schema(&schema.name))
        .env("APP__DATABASE__CONNECT_TIMEOUT_SECS", "5")
        .env("APP__AUTH__JWT_SECRET", common::TEST_JWT_SECRET)
        .env("APP__REDIS__URL", common::test_redis_url())
        .env("APP__OBSERVABILITY__LOG_LEVEL", "debug")
        .env_remove("RUST_LOG")
        .output()
        .expect("the locknut binary runs");

    // Both streams: the subscriber writes to stdout and `main`'s error path to stderr, and the
    // assertion below is about every line the process produced, wherever it went.
    let printed = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    // Printing a child's output is safe here and nowhere else in this file (§14): this process
    // sent nothing, read no account and issued no code, so there is no recipient, no message and
    // no one-time code in it to put into CI output — and a boot that failed is undiagnosable
    // without it.
    assert!(
        output.status.success(),
        "the subcommand has to succeed, or its output is the story of a process that never \
         reached the point where a worker would have been started:\n{printed}"
    );
    assert!(
        printed.contains(POOL_ESTABLISHED),
        "the child's own INFO lines are not in this output, so finding no worker line in it \
         says nothing at all:\n{printed}"
    );
    assert!(
        printed.contains(MIGRATION_STATUS_CHECKED),
        "the subcommand booted but did not run, so it stopped short of where a worker would \
         have been started anyway:\n{printed}"
    );

    assert!(
        !printed.contains(WORKER_STARTED),
        "a subcommand started a delivery worker. That is a `migrate` run sending password-changed \
         notices from a deploy's migration step — §10's `if command.is_none()` that must never \
         exist. The offending line is:\n{}",
        printed
            .lines()
            .find(|line| line.contains(WORKER_STARTED))
            .unwrap_or_default()
    );

    schema.teardown().await;
}
