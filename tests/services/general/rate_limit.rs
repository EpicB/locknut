use std::io;
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};

use tracing::Level;
use tracing_subscriber::fmt::MakeWriter;

use super::*;
use crate::core::settings::config::{
    AuthSettings, CorsSettings, DatabaseSettings, DocsSettings, Environment, LogFormat,
    ObservabilitySettings, RateLimitSettings, RealtimeSettings, RedisSettings, ServerSettings,
    SmsSettings, SmtpSettings, SmtpTls, UploadSettings, WorkerSettings,
};

/// A `tracing` writer that keeps what is written instead of printing it, so the one test
/// that asserts on a log line can read it back.
#[derive(Clone, Default)]
struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

impl CapturedLogs {
    /// Everything written so far, as text.
    fn contents(&self) -> String {
        let buffer = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&buffer).into_owned()
    }
}

impl io::Write for CapturedLogs {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for CapturedLogs {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// A test-only HS256 key. Never validated here (nothing in these tests signs anything);
/// kept past the 32-byte floor so it would survive a future `validate()`.
const TEST_JWT_SECRET: &str = "test-only-hs256-signing-key-0123456789abcdef";

/// Settings pointing the cache at a **refused** port, so every limiter call in this
/// module exercises the unreachable-store path. `127.0.0.1:1` is refused immediately
/// rather than hanging, which is what keeps these tests fast and non-flaky (the same
/// choice `redis/operations.rs`'s own tests make).
fn settings_with_dead_cache() -> Settings {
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
            argon2_memory_kib: 19_456,
            argon2_iterations: 2,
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

/// A limiter whose counter store is unreachable.
async fn limiter_over_a_dead_cache() -> RedisRateLimiter {
    let settings = settings_with_dead_cache();
    let cache = RedisHandle::connect(&settings.redis)
        .await
        .expect("the tolerant connect hands back a handle for a dead port");

    RedisRateLimiter::new(cache, Arc::new(settings))
}

#[tokio::test]
async fn the_source_check_fails_closed_when_the_counter_store_is_unreachable() {
    let limiter = limiter_over_a_dead_cache().await;
    let ip: IpAddr = "203.0.113.7".parse().expect("a valid address");

    let result = limiter.check_source(Endpoint::Login, ip).await;

    assert!(
        matches!(result, Err(AppError::RateLimited)),
        "an unreachable counter store must refuse, not admit: {result:?}"
    );
}

#[tokio::test]
async fn the_account_check_fails_closed_when_the_counter_store_is_unreachable() {
    let limiter = limiter_over_a_dead_cache().await;

    let result = limiter.check_account("person@example.com").await;

    assert!(
        matches!(result, Err(AppError::RateLimited)),
        "an unreachable counter store must refuse, not admit: {result:?}"
    );
}

#[tokio::test]
async fn the_recipient_check_fails_closed_when_the_counter_store_is_unreachable() {
    let limiter = limiter_over_a_dead_cache().await;

    let result = limiter.check_recipient("person@example.com").await;

    assert!(
        matches!(result, Err(AppError::RateLimited)),
        "an unreachable counter store must refuse, not admit: {result:?}"
    );
}

#[tokio::test]
async fn every_credential_dimension_shares_one_fail_closed_path() {
    let limiter = limiter_over_a_dead_cache().await;
    let ip: IpAddr = "203.0.113.11".parse().expect("a valid address");

    let outcomes = [
        limiter.check_source(Endpoint::ForgotPassword, ip).await,
        limiter.check_account("person@example.com").await,
        limiter.check_recipient("person@example.com").await,
    ];

    for outcome in &outcomes {
        assert!(
            matches!(outcome, Err(AppError::RateLimited)),
            "every credential dimension must fail closed: {outcome:?}"
        );
    }
}

#[tokio::test]
async fn the_public_read_dimension_admits_over_the_same_dead_cache() {
    let limiter = limiter_over_a_dead_cache().await;
    let ip: IpAddr = "203.0.113.12".parse().expect("a valid address");

    let credentials = [
        limiter.check_source(Endpoint::Login, ip).await,
        limiter.check_account("person@example.com").await,
        limiter.check_recipient("person@example.com").await,
    ];
    let subscriber = tracing_subscriber::fmt()
        .with_writer(CapturedLogs::default())
        .with_max_level(Level::WARN)
        .with_ansi(false)
        .finish();
    let read_admitted = {
        let _guard = tracing::subscriber::set_default(subscriber);
        limiter.admits_public_read(ip).await
    };

    for outcome in &credentials {
        assert!(
            matches!(outcome, Err(AppError::RateLimited)),
            "the credential dimensions must still fail closed: {outcome:?}"
        );
    }
    assert!(
        read_admitted,
        "an unreachable counter store must admit a public read, not refuse it: the reads \
         fail open (D37), and a fail-closed answer here would refuse the request and leave \
         the database idle"
    );
}

#[tokio::test]
async fn an_admitted_public_read_over_a_dead_cache_is_logged_at_warn() {
    let capture = CapturedLogs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(capture.clone())
        .with_max_level(Level::WARN)
        .with_ansi(false)
        .finish();
    let limiter = limiter_over_a_dead_cache().await;
    let ip: IpAddr = "203.0.113.14".parse().expect("a valid address");

    let admitted = {
        let _guard = tracing::subscriber::set_default(subscriber);
        limiter.admits_public_read(ip).await
    };

    assert!(
        admitted,
        "the read must be admitted for this to be the line"
    );
    let logged = capture.contents();
    assert!(
        logged.contains("dimension=\"public_read\""),
        "the admission must name its dimension: {logged}"
    );
    assert!(
        logged.contains("key=\"rl:pub:203.0.113.14\""),
        "the admission must name the counter key: {logged}"
    );
    assert!(
        !logged.contains("redis://") && !logged.contains("127.0.0.1:1"),
        "no connection string may reach a log line (security §2): {logged}"
    );
}

#[tokio::test]
async fn the_guarded_and_the_flat_counter_paths_refuse_indistinguishably() {
    let limiter = limiter_over_a_dead_cache().await;
    let ip: IpAddr = "203.0.113.13".parse().expect("a valid address");

    let guarded = limiter.check_source(Endpoint::Login, ip).await;
    let flat = limiter.check_recipient("person@example.com").await;

    let (guarded, flat) = match (guarded, flat) {
        (Err(guarded), Err(flat)) => (guarded, flat),
        (guarded, flat) => panic!("both dimensions must refuse: {guarded:?}, {flat:?}"),
    };
    assert_eq!(
        format!("{guarded}"),
        format!("{flat}"),
        "the guarded and flat counter paths must be indistinguishable to a client"
    );
}

#[tokio::test]
async fn a_fail_closed_refusal_carries_no_detail_to_the_client() {
    let limiter = limiter_over_a_dead_cache().await;
    let ip: IpAddr = "203.0.113.9".parse().expect("a valid address");

    let outage = limiter.check_source(Endpoint::Register, ip).await;

    let rendered = match outage {
        Err(ref error) => format!("{error}"),
        Ok(()) => panic!("the store is unreachable; the call must refuse"),
    };
    assert_eq!(
        rendered,
        format!("{}", AppError::RateLimited),
        "the outage refusal must be indistinguishable from a threshold refusal"
    );
    assert!(
        !rendered.contains("127.0.0.1") && !rendered.contains("redis"),
        "no infrastructure detail may reach the client: {rendered}"
    );
}

#[tokio::test]
async fn a_source_failure_report_swallows_an_unreachable_store() {
    let limiter = limiter_over_a_dead_cache().await;
    let ip: IpAddr = "203.0.113.15".parse().expect("a valid address");

    limiter.record_source_failure(Endpoint::Login, ip).await;
}

#[tokio::test]
async fn a_source_failure_report_leaves_the_next_admission_decision_alone() {
    let limiter = limiter_over_a_dead_cache().await;
    let ip: IpAddr = "203.0.113.16".parse().expect("a valid address");

    let before = limiter.check_source(Endpoint::Login, ip).await;
    limiter.record_source_failure(Endpoint::Login, ip).await;
    let after = limiter.check_source(Endpoint::Login, ip).await;

    assert_eq!(
        format!("{before:?}"),
        format!("{after:?}"),
        "a failure report must not change the admission decision either side of it"
    );
}

#[tokio::test]
async fn an_account_failure_report_swallows_an_unreachable_store() {
    let limiter = limiter_over_a_dead_cache().await;

    limiter.record_account_failure("person@example.com").await;
}

#[tokio::test]
async fn an_account_clear_swallows_an_unreachable_store() {
    let limiter = limiter_over_a_dead_cache().await;

    limiter.clear_account("person@example.com").await;
}

#[tokio::test]
async fn an_account_clear_leaves_the_next_admission_decision_alone() {
    let limiter = limiter_over_a_dead_cache().await;

    let before = limiter.check_account("person@example.com").await;
    limiter.clear_account("person@example.com").await;
    let after = limiter.check_account("person@example.com").await;

    assert_eq!(
        format!("{before:?}"),
        format!("{after:?}"),
        "a clear must not change the admission decision either side of it"
    );
}
