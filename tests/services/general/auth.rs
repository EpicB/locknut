use std::sync::{Mutex, PoisonError};

use sea_orm::{DatabaseBackend, DatabaseConnection, DbErr, MockDatabase, MockExecResult, Value};
use tokio::time::timeout;

use super::*;
use crate::core::notifications::email::MockIEmailSender;
use crate::core::settings::config::{
    AuthSettings, CorsSettings, DatabaseSettings, DocsSettings, Environment, LogFormat,
    ObservabilitySettings, RateLimitSettings, RealtimeSettings, RedisSettings, ServerSettings,
    SmsSettings, SmtpSettings, SmtpTls, UploadSettings, WorkerSettings,
};
use crate::core::utilities::realtime::MockIRealtimePush;
use crate::utilities::realtime::CloseCode;

/// A test-only HS256 key, past the 32-byte floor so it would survive a future
/// `validate()`. Nothing in this module signs anything.
const TEST_JWT_SECRET: &str = "test-only-hs256-signing-key-0123456789abcdef";

/// The address on the `users` row the successful-reset tests resolve.
const ACCOUNT_ADDRESS: &str = "account@example.com";

/// The address the reset request names. See [`ACCOUNT_ADDRESS`].
const REQUESTED_ADDRESS: &str = "someone-else@example.com";

/// The code the successful-reset tests present. Its hash is what the mocked row holds, so
/// the constant-time comparison inside the repository actually matches.
const PRESENTED_CODE: &str = "123456";

/// How long one request for a hashing permit may wait while the reset's test takes them all.
const ONE_REQUEST: StdDuration = StdDuration::from_millis(50);

/// How long the taking of every hashing permit may go on starting over before the test fails.
const THE_TAKING: StdDuration = StdDuration::from_secs(30);

/// How long the reset's test watches a reset that has to wait for its permit.
const A_SHORT_WAIT: StdDuration = StdDuration::from_millis(100);

/// Longer than any wait a correct tree makes in the reset's test, so a broken one fails and does
/// not hang.
const A_DEADLINE: StdDuration = StdDuration::from_secs(10);

/// One KiB below the smallest memory cost Argon2 accepts, so a hash asked for at it is an error.
const AN_UNCOMPUTABLE_MEMORY_KIB: u32 = 7;

/// Everything the mocked push seam was asked to do, **in the order it was asked**.
type Pushes = Arc<Mutex<Vec<Push>>>;

/// One call on [`IRealtimePush`], as the recorder saw it.
#[derive(Clone, Debug, PartialEq)]
enum Push {
    /// [`IRealtimePush::send_to_user`], with the envelope it was handed.
    Sent {
        user_id: i64,
        message: RealtimeMessage,
    },
    /// [`IRealtimePush::disconnect_user`], with the close code it was handed.
    Closed { user_id: i64, code: CloseCode },
}

/// Settings whose Argon2 cost is the cheapest the KDF accepts. Every construction of the
/// service below runs one real hash for the timing-parity dummy, and these tests are about
/// control flow rather than cost, so paying the production 19 MiB here would buy nothing
/// but a slow suite.
fn cheap_settings() -> Settings {
    Settings {
        env: Environment::Development,
        server: ServerSettings {
            host: "127.0.0.1".parse().expect("a valid address"),
            port: 0,
            request_timeout_secs: 5,
            max_body_bytes: 1024,
            trusted_proxies: Vec::new(),
        },
        database: DatabaseSettings {
            url: "postgres://localhost:5432/app_test".to_owned(),
            max_connections: 5,
            min_connections: 1,
            connect_timeout_secs: 5,
            acquire_timeout_secs: 2,
            statement_timeout_secs: 3,
            idle_timeout_secs: 300,
            max_lifetime_secs: 1800,
            statement_logging: false,
        },
        observability: ObservabilitySettings {
            log_level: "off".to_owned(),
            log_format: LogFormat::Pretty,
            otlp_endpoint: String::new(),
        },
        cors: CorsSettings {
            allowed_origins: vec!["http://localhost:4200".to_owned()],
        },
        redis: RedisSettings {
            url: "redis://127.0.0.1:1".to_owned(),
            connect_timeout_secs: 1,
        },
        smtp: SmtpSettings {
            host: "localhost".to_owned(),
            port: 1025,
            username: String::new(),
            password: String::new(),
            from_address: "no-reply@example.com".to_owned(),
            from_name: "rust-backend".to_owned(),
            tls: SmtpTls::None,
        },
        sms: SmsSettings {
            base_url: "https://sms-provider.invalid".to_owned(),
            account_sid: "placeholder-account-sid".to_owned(),
            auth_token: String::new(),
            from_number: "+15550100".to_owned(),
            timeout_secs: 10,
        },
        upload: UploadSettings {
            enabled: true,
            directory: "./uploads".to_owned(),
            max_bytes: 5_242_880,
        },
        auth: AuthSettings {
            jwt_secret: TEST_JWT_SECRET.to_owned(),
            jwt_issuer: "rust-backend".to_owned(),
            jwt_audience: "rust-backend-spa".to_owned(),
            access_ttl_secs: 900,
            refresh_ttl_secs: 2_592_000,
            argon2_memory_kib: 8,
            argon2_iterations: 1,
            argon2_parallelism: 1,
            rate_per_account_max_attempts: 1_000,
            rate_per_account_window_secs: 900,
            rate_per_source_max_attempts: 1_000,
            rate_per_source_window_secs: 900,
            otp_ttl_secs: 900,
            otp_max_attempts: 5,
            rate_per_recipient_max_attempts: 1_000,
            rate_per_recipient_window_secs: 3_600,
            password_reset_min_duration_ms: 250,
            backoff_source_failure_threshold: 10,
            backoff_source_failure_window_secs: 900,
            backoff_account_failure_threshold: 5,
            backoff_account_failure_window_secs: 900,
            backoff_base_secs: 300,
            backoff_max_secs: 3_600,
            backoff_generation_ttl_secs: 86_400,
        },
        realtime: RealtimeSettings {
            heartbeat_interval_secs: 30,
            max_connections_per_user: 8,
            shutdown_grace_secs: 5,
        },
        worker: WorkerSettings {
            poll_interval_secs: 5,
            send_timeout_secs: 30,
            lease_secs: 120,
            max_attempts: 31,
            retry_base_secs: 30,
            retry_max_secs: 3_600,
            sweep_enabled: true,
            sweep_interval_secs: 3_600,
            retention_days: 30,
            shutdown_grace_secs: 5,
        },
        rate_limit: RateLimitSettings {
            public_read_max_requests: 600,
            public_read_window_secs: 60,
        },
        docs: DocsSettings { enabled: true },
    }
}

/// A live account row whose address is [`ACCOUNT_ADDRESS`].
fn a_live_account() -> user::Model {
    user::Model {
        user_id: 7,
        email: ACCOUNT_ADDRESS.to_owned(),
        password_hash: "not-a-hash".to_owned(),
        full_name: "Someone".to_owned(),
        user_type: UserRole::User,
        last_login: None,
        created_on: Utc::now(),
        created_by: String::new(),
        updated_on: None,
        updated_by: None,
        is_deleted: false,
        deleted_on: None,
        session_version: 0,
    }
}

/// A live, unexpired reset code holding the hash of [`PRESENTED_CODE`], so the repository's
/// constant-time comparison finds it and the presentation is accepted.
fn a_redeemable_code() -> password_reset_code::Model {
    password_reset_code::Model {
        password_reset_code_id: 1,
        user_id: 7,
        code_hash: reset_code::hash(PRESENTED_CODE),
        attempts: 0,
        expires_at: Utc::now() + Duration::seconds(900),
        consumed_at: None,
        created_on: Utc::now(),
        created_by: String::new(),
    }
}

/// A mail sender that must not be asked for **either** message.
fn a_sender_that_must_not_be_asked() -> MockIEmailSender {
    let mut mail = MockIEmailSender::new();
    mail.expect_send_password_reset().never();
    mail.expect_send_password_changed().never();
    mail
}

/// A push seam that records every call it receives, in order, and does nothing else.
fn a_recording_push() -> (MockIRealtimePush, Pushes) {
    let pushes: Pushes = Arc::new(Mutex::new(Vec::new()));

    let mut realtime = MockIRealtimePush::new();
    let sent = Arc::clone(&pushes);
    realtime
        .expect_send_to_user()
        .returning(move |user_id, message| {
            sent.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Push::Sent {
                    user_id,
                    message: message.clone(),
                });
        });
    let closed = Arc::clone(&pushes);
    realtime
        .expect_disconnect_user()
        .returning(move |user_id, code| {
            closed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Push::Closed { user_id, code });
        });

    (realtime, pushes)
}

/// The pushes recorded so far, in the order the seam received them.
fn pushed(pushes: &Pushes) -> Vec<Push> {
    pushes
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Give the detached send its turn, without a clock.
async fn let_the_detached_send_run() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

/// A service over a mock connection that answers **one** account lookup with no rows, and
/// a mail sender that must not be asked for anything.
async fn service_over_an_empty_account_table() -> (AuthService, DatabaseConnection) {
    service_over_an_empty_account_table_sending(a_sender_that_must_not_be_asked()).await
}

/// [`service_over_an_empty_account_table`] over a caller-supplied sender, for the tests
/// that read what the sender was handed instead of asserting it was handed nothing.
async fn service_over_an_empty_account_table_sending(
    mail: MockIEmailSender,
) -> (AuthService, DatabaseConnection) {
    let (realtime, _pushes) = a_recording_push();
    service_over_an_empty_account_table_pushing(mail, realtime).await
}

/// [`service_over_an_empty_account_table_sending`] over a caller-supplied push seam as
/// well, for the tests that read what the seam was asked to do.
async fn service_over_an_empty_account_table_pushing(
    mail: MockIEmailSender,
    realtime: MockIRealtimePush,
) -> (AuthService, DatabaseConnection) {
    let conn = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results([Vec::<user::Model>::new()])
        .into_connection();

    let service = AuthService::new(
        RepositoryFactory::new(conn.clone()),
        Arc::new(cheap_settings()),
        Arc::new(mail),
        Arc::new(realtime),
    )
    .await
    .expect("the cheap Argon2 parameters build a dummy hash");

    (service, conn)
}

/// A service whose mock answers a **complete, successful** presentation, in statement
/// order: the account lookup, the live-code load, the guarded redeem's `RETURNING`, the
/// password write's `RETURNING`, the session-version bump's row count, the refresh-token
/// revocation's row count, and the queue insert's `RETURNING`.
async fn service_over_a_redeemable_code(
    mail: MockIEmailSender,
) -> (AuthService, DatabaseConnection) {
    let (realtime, _pushes) = a_recording_push();
    service_over_a_redeemable_code_pushing(mail, realtime).await
}

/// [`service_over_a_redeemable_code`] over a caller-supplied push seam.
async fn service_over_a_redeemable_code_pushing(
    mail: MockIEmailSender,
    realtime: MockIRealtimePush,
) -> (AuthService, DatabaseConnection) {
    let conn = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results([vec![a_live_account()]])
        .append_query_results([vec![a_redeemable_code()]])
        .append_query_results([vec![a_redeemable_code()]])
        .append_query_results([vec![a_live_account()]])
        .append_exec_results([MockExecResult {
            last_insert_id: 0,
            rows_affected: 1,
        }])
        .append_exec_results([MockExecResult {
            last_insert_id: 0,
            rows_affected: 1,
        }])
        .append_query_results([vec![a_queued_notice()]])
        .into_connection();

    let service = AuthService::new(
        RepositoryFactory::new(conn.clone()),
        Arc::new(cheap_settings()),
        Arc::new(mail),
        Arc::new(realtime),
    )
    .await
    .expect("the cheap Argon2 parameters build a dummy hash");

    (service, conn)
}

/// The row the queue insert's `RETURNING` hands back.
fn a_queued_notice() -> outbox_message::Model {
    outbox_message::Model {
        outbox_message_id: 1,
        kind: OutboxKind::PasswordChanged,
        user_id: 7,
        attempts: 0,
        next_attempt_at: Utc::now(),
        delivered_at: None,
        failed_at: None,
        created_on: Utc::now(),
        created_by: "7".to_owned(),
    }
}

/// Every statement the mock connection saw, flattened, **SQL only**.
fn statements(conn: DatabaseConnection) -> Vec<String> {
    conn.into_transaction_log()
        .iter()
        .flat_map(|entry| entry.statements().iter().map(|s| s.sql.clone()))
        .collect()
}

/// Whether `sql` is an `UPDATE` of `table` whose `SET` list assigns `column`. The list alone,
/// because a `SELECT` and a `RETURNING` on `users` name every column.
fn assigns(sql: &str, table: &str, column: &str) -> bool {
    let Some(rest) = sql.strip_prefix(&format!(r#"UPDATE "{table}" SET "#)) else {
        return false;
    };
    let set_list = rest.split(" WHERE ").next().unwrap_or(rest);
    set_list
        .split(", ")
        .any(|assignment| assignment.starts_with(&format!(r#""{column}" = "#)))
}

/// Every hashing permit there is, taken one request at a time through [`HashPermit::acquire`].
async fn every_hash_permit() -> Vec<HashPermit> {
    let bound = std::thread::available_parallelism().map_or(1, |cores| cores.get());
    let taking = async {
        let mut held = Vec::with_capacity(bound);
        while held.len() < bound {
            match timeout(ONE_REQUEST, HashPermit::acquire()).await {
                Ok(permit) => held.push(permit.expect("the semaphore is open")),
                Err(_) => held.clear(),
            }
        }
        held
    };
    let held = timeout(THE_TAKING, taking)
        .await
        .expect("taking every permit: all of them are held before the overall deadline");
    assert!(
        timeout(ONE_REQUEST, HashPermit::acquire()).await.is_err(),
        "taking every permit: one more was free while the test held {bound}"
    );
    held
}

/// A service over `conn` whose mail sender and push seam must not be asked for anything:
/// sign-out sends nothing and touches no socket (D110).
async fn service_signing_out_over(conn: &DatabaseConnection) -> AuthService {
    let mut realtime = MockIRealtimePush::new();
    realtime.expect_send_to_user().never();
    realtime.expect_disconnect_user().never();

    AuthService::new(
        RepositoryFactory::new(conn.clone()),
        Arc::new(cheap_settings()),
        Arc::new(a_sender_that_must_not_be_asked()),
        Arc::new(realtime),
    )
    .await
    .expect("the cheap Argon2 parameters build a dummy hash")
}

#[tokio::test]
async fn an_unregistered_address_is_accepted_and_nothing_is_sent() {
    let (service, _conn) = service_over_an_empty_account_table().await;

    service
        .request_password_reset("nobody@example.com")
        .await
        .expect("an unknown address is not an error, and cannot be made into one");
}

#[tokio::test]
async fn an_unregistered_request_writes_nothing_and_opens_no_transaction() {
    let (service, conn) = service_over_an_empty_account_table().await;

    service
        .request_password_reset("nobody@example.com")
        .await
        .expect("an unknown address is not an error");

    let statements = statements(conn);
    assert_eq!(
        statements.len(),
        1,
        "the unregistered branch ran more than the account lookup: {statements:?}"
    );
    assert!(
        statements[0].starts_with("SELECT"),
        "the one statement was not the lookup: {statements:?}"
    );
}

#[tokio::test]
async fn the_account_lookup_carries_the_soft_delete_predicate() {
    let (service, conn) = service_over_an_empty_account_table().await;

    service
        .request_password_reset("nobody@example.com")
        .await
        .expect("an unknown address is not an error");

    let log = conn.into_transaction_log();
    let sql = log[0].statements()[0].sql.clone();
    assert!(
        sql.contains(r#""users"."is_deleted""#),
        "the D16 predicate is absent from the account lookup:\n{sql}"
    );
}

#[tokio::test]
async fn an_unregistered_address_cannot_be_reset() {
    let (service, _conn) = service_over_an_empty_account_table().await;

    let error = service
        .reset_password("nobody@example.com", "123456", "a-new-password")
        .await
        .expect_err("no account means no redeemable code");

    assert!(matches!(error, AppError::InvalidOtp));
}

#[tokio::test]
async fn a_rejected_presentation_commits_rather_than_rolling_back() {
    let (service, conn) = service_over_an_empty_account_table().await;

    let _ = service
        .reset_password("nobody@example.com", "123456", "a-new-password")
        .await;

    let log = conn.into_transaction_log();
    let committed = log.iter().any(|entry| {
        entry
            .statements()
            .iter()
            .any(|s| s.sql.eq_ignore_ascii_case("COMMIT"))
    });
    let rolled_back = log.iter().any(|entry| {
        entry
            .statements()
            .iter()
            .any(|s| s.sql.eq_ignore_ascii_case("ROLLBACK"))
    });
    assert!(
        committed,
        "the rejected presentation did not commit: {log:?}"
    );
    assert!(
        !rolled_back,
        "the rejected presentation rolled back, returning the attempt budget it spent: \
         {log:?}"
    );
}

#[tokio::test]
async fn an_accepted_reset_queues_the_notice_inside_the_transaction_before_the_commit() {
    let (service, conn) = service_over_a_redeemable_code(a_sender_that_must_not_be_asked()).await;

    service
        .reset_password(REQUESTED_ADDRESS, PRESENTED_CODE, "a-brand-new-passphrase")
        .await
        .expect("a live code presented against a live account redeems");

    let_the_detached_send_run().await;

    let statements = statements(conn);
    let enqueue = statements
        .iter()
        .position(|sql| sql.starts_with(r#"INSERT INTO "outbox_messages""#))
        .unwrap_or_else(|| panic!("the accepted reset queued no notice; it ran {statements:?}"));
    let commit = statements
        .iter()
        .position(|sql| sql.eq_ignore_ascii_case("COMMIT"))
        .unwrap_or_else(|| panic!("the accepted reset never committed: {statements:?}"));
    let password_write = statements
        .iter()
        .position(|sql| sql.starts_with(r#"UPDATE "users""#))
        .unwrap_or_else(|| panic!("the accepted reset wrote no password: {statements:?}"));

    assert!(
        password_write < enqueue && enqueue < commit,
        "the enqueue is not between the password write and the commit, so it is not in the \
         transaction that changed the password: {statements:?}"
    );

    assert!(
        statements[enqueue].starts_with(
            r#"INSERT INTO "outbox_messages" ("kind", "user_id", "next_attempt_at", "created_on", "created_by")"#
        ),
        "the enqueue named a different column set: {}",
        statements[enqueue]
    );
}

#[tokio::test]
async fn an_accepted_reset_bumps_the_session_version_after_the_password_and_before_the_commit() {
    let (service, conn) = service_over_a_redeemable_code(a_sender_that_must_not_be_asked()).await;

    service
        .reset_password(REQUESTED_ADDRESS, PRESENTED_CODE, "a-brand-new-passphrase")
        .await
        .expect("a live code presented against a live account redeems");

    let statements = statements(conn);
    let at = |what: &str, found: &dyn Fn(&str) -> bool| {
        statements
            .iter()
            .position(|sql| found(sql))
            .unwrap_or_else(|| panic!("the accepted reset ran no {what}: {statements:?}"))
    };
    let password = at("password write", &|sql| {
        assigns(sql, "users", "password_hash")
    });
    let bump = at("session-version bump", &|sql| {
        assigns(sql, "users", "session_version")
    });
    let revocation = at("revocation", &|sql| {
        sql.starts_with(r#"UPDATE "refresh_tokens""#)
    });
    let commit = at("commit", &|sql| sql.eq_ignore_ascii_case("COMMIT"));

    assert!(
        password < bump && bump < revocation && revocation < commit,
        "the bump is not after the password write and before the revocation and the commit: \
         {statements:?}"
    );
}

#[tokio::test]
async fn a_rejected_reset_bumps_nothing() {
    let conn = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results([vec![a_live_account()]])
        .append_query_results([vec![a_redeemable_code()]])
        .append_exec_results([MockExecResult {
            last_insert_id: 0,
            rows_affected: 1,
        }])
        .into_connection();
    let (realtime, _pushes) = a_recording_push();
    let service = AuthService::new(
        RepositoryFactory::new(conn.clone()),
        Arc::new(cheap_settings()),
        Arc::new(a_sender_that_must_not_be_asked()),
        Arc::new(realtime),
    )
    .await
    .expect("the cheap Argon2 parameters build a dummy hash");

    let error = service
        .reset_password(REQUESTED_ADDRESS, "654321", "a-brand-new-passphrase")
        .await
        .expect_err("a wrong code against a live code is rejected");
    assert!(matches!(error, AppError::InvalidOtp));

    let statements = statements(conn);
    assert!(
        statements
            .iter()
            .any(|sql| sql.starts_with(r#"UPDATE "password_reset_codes""#)),
        "the control: the wrong code must reach the charge, but the reset ran {statements:?}"
    );
    assert!(
        !statements
            .iter()
            .any(|sql| assigns(sql, "users", "session_version")),
        "a rejected reset moved the session version: {statements:?}"
    );
}

#[tokio::test]
async fn a_rejected_presentation_queues_nothing() {
    let (service, conn) =
        service_over_an_empty_account_table_sending(a_sender_that_must_not_be_asked()).await;

    let error = service
        .reset_password(REQUESTED_ADDRESS, PRESENTED_CODE, "a-brand-new-passphrase")
        .await
        .expect_err("no account means no redeemable code");
    assert!(matches!(error, AppError::InvalidOtp));

    let_the_detached_send_run().await;

    let statements = statements(conn);
    assert!(
        !statements
            .iter()
            .any(|sql| sql.contains(r#""outbox_messages""#)),
        "a failed reset touched the queue: {statements:?}"
    );
}

#[tokio::test]
async fn a_successful_reset_pushes_session_revoked_and_then_closes_the_sockets() {
    let (realtime, pushes) = a_recording_push();
    let (service, _conn) =
        service_over_a_redeemable_code_pushing(a_sender_that_must_not_be_asked(), realtime).await;

    service
        .reset_password(REQUESTED_ADDRESS, PRESENTED_CODE, "a-brand-new-passphrase")
        .await
        .expect("a live code presented against a live account redeems");

    let_the_detached_send_run().await;

    assert_eq!(
        pushed(&pushes),
        vec![
            Push::Sent {
                user_id: 7,
                message: RealtimeMessage::session_revoked(),
            },
            Push::Closed {
                user_id: 7,
                code: CLOSE_SESSION_REVOKED,
            },
        ],
        "the push and the close did not both happen, in that order, against that account"
    );
}

#[tokio::test]
async fn the_reset_returns_before_anything_is_pushed() {
    let (realtime, pushes) = a_recording_push();
    let (service, _conn) =
        service_over_a_redeemable_code_pushing(a_sender_that_must_not_be_asked(), realtime).await;

    service
        .reset_password(REQUESTED_ADDRESS, PRESENTED_CODE, "a-brand-new-passphrase")
        .await
        .expect("a live code presented against a live account redeems");

    assert!(
        pushed(&pushes).is_empty(),
        "the reset awaited the push: the seam had already been called when the call \
         returned, which puts fanout latency on the caller's answer"
    );

    let_the_detached_send_run().await;
    assert_eq!(pushed(&pushes).len(), 2);
}

#[tokio::test]
async fn a_rejected_presentation_pushes_nothing_and_closes_nothing() {
    let (realtime, pushes) = a_recording_push();
    let (service, _conn) =
        service_over_an_empty_account_table_pushing(a_sender_that_must_not_be_asked(), realtime)
            .await;

    let error = service
        .reset_password(REQUESTED_ADDRESS, PRESENTED_CODE, "a-brand-new-passphrase")
        .await
        .expect_err("no account means no redeemable code");
    assert!(matches!(error, AppError::InvalidOtp));

    let_the_detached_send_run().await;

    assert!(
        pushed(&pushes).is_empty(),
        "a failed reset reached the push seam: {:?}",
        pushed(&pushes)
    );
}

/// The reset's permit, in three phases: taken before the transaction, enough when handed in,
/// and the reset completing once the permits are back.
#[tokio::test]
async fn a_reset_takes_its_permit_before_its_transaction_and_needs_no_second() {
    let (unregistered, conn) = service_over_an_empty_account_table().await;
    let (redeeming, _conn) =
        service_over_a_redeemable_code(a_sender_that_must_not_be_asked()).await;
    let a_reset = || unregistered.reset_password("nobody@example.com", "123456", "a-new-password");
    let mut held = every_hash_permit().await;

    let waiting = timeout(A_SHORT_WAIT, a_reset()).await;
    assert!(
        waiting.is_err(),
        "phase 1: the timeout must elapse, but the reset completed while the test held every \
         permit: {waiting:?}"
    );
    let log = statements(conn);
    assert!(
        log.is_empty(),
        "phase 1: the mock's log must be empty once the waiting reset is dropped, but it holds \
         {log:?}"
    );

    let uow = redeeming
        .db
        .begin_transaction()
        .await
        .expect("phase 2: the mock opens a transaction");
    let handed = held
        .pop()
        .expect("phase 2: the test holds at least one permit");
    let outcome = timeout(
        A_DEADLINE,
        redeeming.reset_within(
            &uow,
            REQUESTED_ADDRESS,
            &reset_code::hash(PRESENTED_CODE),
            "a-brand-new-passphrase",
            handed,
        ),
    )
    .await
    .expect("phase 2: a reset handed one permit ends while the test holds every other")
    .expect("phase 2: a live code presented against a live account redeems");
    assert_eq!(
        outcome,
        Presentation::Accepted {
            user_id: 7,
            message_id: 1,
        },
        "phase 2: the reset handed one permit did not redeem its code"
    );
    uow.save_changes().await.expect("phase 2: the mock commits");

    drop(held);
    let released = timeout(A_DEADLINE, a_reset())
        .await
        .expect("phase 3: the reset ends once the permits are back");
    assert!(
        matches!(released, Err(AppError::InvalidOtp)),
        "phase 3: the reset must answer as it does for an address nobody registered, but it \
         answered {released:?}"
    );
}

#[tokio::test]
async fn a_rejected_reset_computes_no_hash() {
    let control = hash_password(
        "a-new-password".to_owned(),
        AN_UNCOMPUTABLE_MEMORY_KIB,
        1,
        1,
    )
    .await
    .map(|_| "a hash");
    assert!(
        matches!(control, Err(AppError::Database(_))),
        "the control: a hash at {AN_UNCOMPUTABLE_MEMORY_KIB} KiB must be an error, got {control:?}"
    );

    let (mut service, _conn) = service_over_an_empty_account_table().await;
    let mut settings = cheap_settings();
    settings.auth.argon2_memory_kib = AN_UNCOMPUTABLE_MEMORY_KIB;
    service.settings = Arc::new(settings);

    let rejected = service
        .reset_password("nobody@example.com", "123456", "a-new-password")
        .await;
    assert!(
        matches!(rejected, Err(AppError::InvalidOtp)),
        "a reset for an address nobody registered must compute no hash, but it answered \
         {rejected:?}"
    );
}

#[tokio::test]
async fn logging_out_a_live_token_consumes_it_in_one_statement_outside_a_transaction() {
    let issued = refresh::generate().expect("the OS supplies the token's entropy");
    let conn = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results([vec![refresh_token::Model {
            refresh_token_id: 1,
            token_hash: issued.hash.clone(),
            user_id: 7,
            expires_at: Utc::now() + Duration::days(30),
            consumed_at: Some(Utc::now()),
            created_on: Utc::now(),
            created_by: "7".to_owned(),
            session_version: 0,
        }]])
        .into_connection();
    let service = service_signing_out_over(&conn).await;

    let outcome = service.logout(&issued.plaintext).await;
    assert!(
        outcome.is_ok(),
        "signing out a live token must answer Ok, but it answered {outcome:?}"
    );

    let log = conn.into_transaction_log();
    let executed: Vec<_> = log.iter().flat_map(|entry| entry.statements()).collect();
    let printable: Vec<String> = executed
        .iter()
        .map(|statement| {
            statement
                .sql
                .replace(&issued.plaintext, "<plaintext>")
                .replace(&issued.hash, "<hash>")
        })
        .collect();
    let bound: Vec<&Value> = executed
        .iter()
        .filter_map(|statement| statement.values.as_ref())
        .flat_map(|values| values.0.iter())
        .collect();

    assert!(
        !executed
            .iter()
            .any(|statement| statement.sql.eq_ignore_ascii_case("BEGIN")),
        "sign-out opened a transaction around its one statement: {printable:?}"
    );
    assert_eq!(
        executed.len(),
        1,
        "sign-out ran other than one statement: {printable:?}"
    );
    assert!(
        assigns(&executed[0].sql, "refresh_tokens", "consumed_at"),
        "the one statement is not the guarded consume: {printable:?}"
    );
    assert!(
        bound.contains(&&Value::from(issued.hash.clone())),
        "the control: the consume must bind the token's hash, and none of its {} bound values \
         is it",
        bound.len()
    );
    assert!(
        !executed
            .iter()
            .any(|statement| statement.sql.contains(&issued.plaintext)),
        "the plaintext token is in the statement text"
    );
    assert!(
        !bound
            .iter()
            .any(|value| format!("{value:?}").contains(&issued.plaintext)),
        "the plaintext token is among the bound values"
    );
}

#[tokio::test]
async fn logging_out_a_dead_token_is_ok() {
    let conn = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_results([Vec::<refresh_token::Model>::new()])
        .into_connection();
    let service = service_signing_out_over(&conn).await;

    let outcome = service.logout("a-token-no-live-row-holds").await;
    assert!(
        outcome.is_ok(),
        "a token that is not live must get the answer a live one gets, but it answered \
         {outcome:?}"
    );
}

#[tokio::test]
async fn a_database_fault_while_logging_out_is_a_database_error() {
    let conn = MockDatabase::new(DatabaseBackend::Postgres)
        .append_query_errors([DbErr::Custom("the consume failed".to_owned())])
        .into_connection();
    let service = service_signing_out_over(&conn).await;

    let outcome = service.logout("a-token-no-live-row-holds").await;
    assert!(
        matches!(outcome, Err(AppError::Database(_))),
        "a fault in the consume must be the coarse 500, but it answered {outcome:?}"
    );
}

#[test]
fn a_non_database_error_passes_through_unmapped() {
    assert!(matches!(
        map_unique_violation(AppError::NotFound),
        AppError::NotFound
    ));
}

#[test]
fn a_non_unique_database_error_stays_the_coarse_internal_fault() {
    let mapped = map_unique_violation(AppError::Database(DbErr::Custom(
        "some unrelated failure".to_owned(),
    )));
    assert!(matches!(mapped, AppError::Database(_)));
}
