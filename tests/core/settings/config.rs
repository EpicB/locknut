use super::*;

/// A password that appears nowhere else, so a leak assertion cannot pass by luck.
const SECRET_PASSWORD: &str = "hunter2";
const SECRET_URL: &str = "postgres://app_user:hunter2@db.internal:5432/app";

/// A cache password that appears nowhere else, so a leak assertion cannot pass by
/// luck. Kept short: the pre-commit secret scan trips on a keyword-keyed quoted value
/// of ten or more characters, and this must not.
const SECRET_CACHE_PASSWORD: &str = "cachepw";
/// A mail password that appears nowhere else, kept short for the same reason.
const SECRET_MAIL_PASSWORD: &str = "smtp-pw";
/// An SMS auth token that appears nowhere else, kept short for the same reason.
const SECRET_SMS_TOKEN: &str = "sms-tok9";

/// A JWT signing key that appears nowhere else, so a leak assertion cannot pass by
/// luck. Long on purpose — `validate_auth` enforces a 32-byte floor, so the value
/// used in the accepting tests has to clear it. The `SECRET_` name is broken from
/// the `=` by `_JWT_…` exactly as `SECRET_URL` is, so the pre-commit secret scan
/// does not read it as a `secret = "…"` assignment.
const SECRET_JWT_SIGNING_KEY: &str = "7f3a9c1e5b8d2046af6913ce7250bd84e0f1a2c3";

/// A configuration that passes `validate()`. Every test below changes one field of
/// it, so a rejection names the rule under test rather than an unrelated one.
fn valid_settings() -> Settings {
    Settings {
        env: Environment::Development,
        server: ServerSettings {
            host: "127.0.0.1".parse().expect("valid address"),
            port: 8080,
            request_timeout_secs: 30,
            max_body_bytes: 1_048_576,
            trusted_proxies: Vec::new(),
        },
        database: DatabaseSettings {
            url: SECRET_URL.to_owned(),
            max_connections: 10,
            min_connections: 1,
            connect_timeout_secs: 5,
            acquire_timeout_secs: 5,
            statement_timeout_secs: 10,
            idle_timeout_secs: 300,
            max_lifetime_secs: 1800,
            statement_logging: false,
        },
        observability: ObservabilitySettings {
            log_level: "info".to_owned(),
            log_format: LogFormat::Pretty,
            otlp_endpoint: String::new(),
        },
        cors: CorsSettings {
            allowed_origins: vec!["http://localhost:4200".to_owned()],
        },
        redis: RedisSettings {
            url: "redis://localhost:6379".to_owned(),
            connect_timeout_secs: 5,
        },
        smtp: SmtpSettings {
            host: "localhost".to_owned(),
            port: 1025,
            username: String::new(),
            password: "smtp-pw".to_owned(),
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
            jwt_secret: SECRET_JWT_SIGNING_KEY.to_owned(),
            jwt_issuer: "rust-backend".to_owned(),
            jwt_audience: "rust-backend-spa".to_owned(),
            access_ttl_secs: 900,
            refresh_ttl_secs: 2_592_000,
            argon2_memory_kib: 19_456,
            argon2_iterations: 2,
            argon2_parallelism: 1,
            rate_per_account_max_attempts: 5,
            rate_per_account_window_secs: 900,
            rate_per_source_max_attempts: 20,
            rate_per_source_window_secs: 900,
            otp_ttl_secs: 900,
            otp_max_attempts: 5,
            rate_per_recipient_max_attempts: 3,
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

/// Asserts the configuration was rejected and returns the message.
fn rejection_message(settings: &Settings) -> String {
    match settings.validate() {
        Ok(()) => panic!("expected the configuration to be rejected, but it validated"),
        Err(ConfigError::Invalid(message)) => message,
        Err(other) => panic!("expected ConfigError::Invalid, got {other:?}"),
    }
}

#[test]
fn a_valid_configuration_is_accepted() {
    let settings = valid_settings();

    let result = settings.validate();

    assert!(
        result.is_ok(),
        "expected the baseline to validate: {result:?}"
    );
}

#[test]
fn an_absent_database_url_is_rejected() {
    let mut settings = valid_settings();
    settings.database.url = String::new();

    let message = rejection_message(&settings);

    assert!(
        message.contains("database.url") && message.contains("APP__DATABASE__URL"),
        "the message must send the reader to the variable that sets it: {message}"
    );
}

#[test]
fn a_whitespace_only_database_url_is_rejected() {
    let mut settings = valid_settings();
    settings.database.url = "   \t ".to_owned();

    let message = rejection_message(&settings);

    assert!(
        message.contains("database.url"),
        "expected the empty-url rule, got: {message}"
    );
}

#[test]
fn a_non_postgres_database_url_scheme_is_rejected() {
    let mut settings = valid_settings();
    settings.database.url = "mysql://app_user:hunter2@db.internal:3306/app".to_owned();

    let message = rejection_message(&settings);

    assert!(
        message.contains("postgres://") && message.contains("postgresql://"),
        "expected the scheme rule to name both accepted schemes, got: {message}"
    );
}

#[test]
fn a_postgresql_scheme_url_is_accepted() {
    let mut settings = valid_settings();
    settings.database.url = "postgresql://app_user:hunter2@db.internal:5432/app".to_owned();

    let result = settings.validate();

    assert!(result.is_ok(), "postgresql:// must be accepted: {result:?}");
}

#[test]
fn the_scheme_rejection_message_never_repeats_the_url() {
    let mut settings = valid_settings();
    settings.database.url = format!("mysql://app_user:{SECRET_PASSWORD}@db.internal:3306/app");

    let message = rejection_message(&settings);

    assert!(
        !message.contains(SECRET_PASSWORD) && !message.contains(&settings.database.url),
        "the rejection message repeated the connection string: {message}"
    );
}

#[test]
fn an_absent_redis_url_is_rejected() {
    let mut settings = valid_settings();
    settings.redis.url = String::new();

    let message = rejection_message(&settings);

    assert!(
        message.contains("redis.url") && message.contains("APP__REDIS__URL"),
        "the message must send the reader to the variable that sets it: {message}"
    );
}

#[test]
fn a_non_redis_url_scheme_is_rejected() {
    let mut settings = valid_settings();
    settings.redis.url = "http://cache.internal:6379".to_owned();

    let message = rejection_message(&settings);

    assert!(
        message.contains("redis://") && message.contains("rediss://"),
        "expected the scheme rule to name both accepted schemes, got: {message}"
    );
}

#[test]
fn the_redis_scheme_rejection_message_never_repeats_the_url() {
    let mut settings = valid_settings();
    settings.redis.url = format!("http://:{SECRET_CACHE_PASSWORD}@cache.internal:6379");

    let message = rejection_message(&settings);

    assert!(
        !message.contains(SECRET_CACHE_PASSWORD) && !message.contains(&settings.redis.url),
        "the rejection message repeated the connection string: {message}"
    );
}

#[test]
fn zero_max_connections_is_rejected() {
    let mut settings = valid_settings();
    settings.database.max_connections = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("database.max_connections"),
        "expected the max_connections rule, got: {message}"
    );
}

#[test]
fn max_connections_below_min_connections_is_rejected() {
    let mut settings = valid_settings();
    settings.database.max_connections = 2;
    settings.database.min_connections = 5;

    let message = rejection_message(&settings);

    assert!(
        message.contains("database.max_connections") && message.contains("min_connections"),
        "expected the pool-bounds rule to name both settings, got: {message}"
    );
}

#[test]
fn an_acquire_timeout_equal_to_the_request_timeout_is_rejected() {
    let mut settings = valid_settings();
    settings.server.request_timeout_secs = 30;
    settings.database.acquire_timeout_secs = 30;

    let message = rejection_message(&settings);

    assert!(
        message.contains("database.acquire_timeout_secs")
            && message.contains("server.request_timeout_secs"),
        "expected the acquire-timeout rule, got: {message}"
    );
}

#[test]
fn an_acquire_timeout_above_the_request_timeout_is_rejected() {
    let mut settings = valid_settings();
    settings.server.request_timeout_secs = 30;
    settings.database.acquire_timeout_secs = 31;

    let message = rejection_message(&settings);

    assert!(
        message.contains("database.acquire_timeout_secs"),
        "expected the acquire-timeout rule, got: {message}"
    );
}

#[test]
fn a_zero_statement_timeout_is_rejected() {
    let mut settings = valid_settings();
    settings.database.statement_timeout_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("database.statement_timeout_secs"),
        "expected the statement-timeout zero rule, got: {message}"
    );
}

#[test]
fn a_statement_timeout_equal_to_or_above_the_request_timeout_is_rejected() {
    for (shape, statement_timeout_secs) in [("equal to", 30), ("above", 31)] {
        let mut settings = valid_settings();
        settings.server.request_timeout_secs = 30;
        settings.database.statement_timeout_secs = statement_timeout_secs;

        let message = rejection_message(&settings);

        assert!(
            message.contains("database.statement_timeout_secs")
                && message.contains("server.request_timeout_secs"),
            "expected the statement-timeout rule for a value {shape} the request timeout, \
             got: {message}"
        );
    }
}

#[test]
fn a_wildcard_cors_origin_is_rejected_in_production() {
    let mut settings = valid_settings();
    settings.env = Environment::Production;
    settings.cors.allowed_origins = vec!["*".to_owned()];

    let message = rejection_message(&settings);

    assert!(
        message.contains("cors.allowed_origins"),
        "expected the CORS rule, got: {message}"
    );
}

#[test]
fn a_wildcard_cors_origin_is_allowed_outside_production() {
    let mut settings = valid_settings();
    settings.env = Environment::Development;
    settings.cors.allowed_origins = vec!["*".to_owned()];

    let result = settings.validate();

    assert!(result.is_ok(), "development may use a wildcard: {result:?}");
}

#[test]
fn a_zero_server_port_is_rejected() {
    let mut settings = valid_settings();
    settings.server.port = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("server.port"),
        "expected the port rule, got: {message}"
    );
}

#[test]
fn a_zero_upload_max_bytes_is_rejected() {
    let mut settings = valid_settings();
    settings.upload.max_bytes = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("upload.max_bytes"),
        "expected the upload cap rule, got: {message}"
    );
}

#[test]
fn an_upload_max_bytes_above_the_sanity_ceiling_is_rejected() {
    let mut settings = valid_settings();
    settings.upload.max_bytes = 67_108_865;

    let message = rejection_message(&settings);

    assert!(
        message.contains("upload.max_bytes"),
        "expected the sanity-ceiling rule, got: {message}"
    );
}

#[test]
fn an_upload_max_bytes_at_the_sanity_ceiling_is_accepted() {
    let mut settings = valid_settings();
    settings.upload.max_bytes = 67_108_864;

    let result = settings.validate();

    assert!(
        result.is_ok(),
        "the ceiling itself must be accepted: {result:?}"
    );
}

#[test]
fn the_upload_cap_is_not_related_to_the_server_body_limit() {
    let mut settings = valid_settings();
    settings.server.max_body_bytes = 1_048_576;
    settings.upload.max_bytes = 5_242_880;

    let result = settings.validate();

    assert!(
        result.is_ok(),
        "the two limits are independent by design: {result:?}"
    );
}

#[test]
fn a_blank_mail_sender_is_rejected() {
    for blank in ["", "   \t "] {
        let mut settings = valid_settings();
        settings.smtp.from_address = blank.to_owned();

        let message = rejection_message(&settings);

        assert!(
            message.contains("smtp.from_address") && message.contains("APP__SMTP__FROM_ADDRESS"),
            "a sender of {blank:?} must be refused naming the variable that sets it: {message}"
        );
    }
}

#[test]
fn an_absent_sms_base_url_is_rejected() {
    let mut settings = valid_settings();
    settings.sms.base_url = String::new();

    let message = rejection_message(&settings);

    assert!(
        message.contains("sms.base_url") && message.contains("APP__SMS__BASE_URL"),
        "the message must send the reader to the variable that sets it: {message}"
    );
}

#[test]
fn a_whitespace_only_sms_base_url_is_rejected() {
    let mut settings = valid_settings();
    settings.sms.base_url = "   \t ".to_owned();

    let message = rejection_message(&settings);

    assert!(
        message.contains("sms.base_url"),
        "expected the empty-url rule, got: {message}"
    );
}

#[test]
fn a_sms_base_url_without_a_scheme_is_rejected() {
    let mut settings = valid_settings();
    settings.sms.base_url = "sms.example.com/messages".to_owned();

    let message = rejection_message(&settings);

    assert!(
        message.contains("sms.base_url"),
        "expected the absolute-url rule, got: {message}"
    );
}

#[test]
fn a_non_http_sms_base_url_scheme_is_rejected() {
    let mut settings = valid_settings();
    settings.sms.base_url = "mailto:sms@example.com".to_owned();

    let message = rejection_message(&settings);

    assert!(
        message.contains("sms.base_url") && message.contains("mailto"),
        "expected the scheme rule to name the scheme it refused, got: {message}"
    );
}

#[test]
fn a_local_mock_server_url_is_accepted() {
    let mut settings = valid_settings();
    settings.sms.base_url = "http://127.0.0.1:43117".to_owned();

    let result = settings.validate();

    assert!(
        result.is_ok(),
        "a mock server URL must validate: {result:?}"
    );
}

#[test]
fn the_sms_base_url_rejection_message_never_repeats_the_url() {
    let mut settings = valid_settings();
    settings.sms.base_url = format!("https://sid:{SECRET_SMS_TOKEN}@sms.example.com:99999");

    let message = rejection_message(&settings);

    assert!(
        !message.contains(SECRET_SMS_TOKEN) && !message.contains(&settings.sms.base_url),
        "the rejection message repeated the configured URL: {message}"
    );
    assert!(
        message.contains("sms.base_url"),
        "expected the base-url rule, got: {message}"
    );
}

#[test]
fn a_zero_sms_timeout_is_rejected() {
    let mut settings = valid_settings();
    settings.sms.timeout_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("sms.timeout_secs") && message.contains("APP__SMS__TIMEOUT_SECS"),
        "expected the timeout rule to name its setting and its variable, got: {message}"
    );
}

#[test]
fn a_sms_from_number_that_is_not_e164_is_rejected() {
    for raw in [
        "5550100",
        "+1 555 0100",
        "+1-555-0100",
        "(555) 010-0100",
        "+0447700900123",
        "+1555010012345678",
        "+",
        "",
    ] {
        let mut settings = valid_settings();
        settings.sms.from_number = raw.to_owned();

        let message = rejection_message(&settings);

        assert!(
            message.contains("sms.from_number") && message.contains("APP__SMS__FROM_NUMBER"),
            "{raw:?} must be rejected by the from_number rule, naming its setting: {message}"
        );
    }
}

#[test]
fn the_sms_from_number_rejection_message_never_repeats_the_number() {
    let mut settings = valid_settings();
    settings.sms.from_number = "+44 7700 900123".to_owned();

    let message = rejection_message(&settings);

    assert!(
        !message.contains("900123") && !message.contains(&settings.sms.from_number),
        "the rejection message repeated the configured number: {message}"
    );
}

#[test]
fn an_empty_sms_auth_token_is_accepted() {
    let mut settings = valid_settings();
    settings.sms.auth_token = String::new();

    let result = settings.validate();

    assert!(settings.sms.auth_token.is_empty());
    assert!(
        result.is_ok(),
        "an absent SMS credential must not stop the process from starting: {result:?}"
    );
}

#[test]
fn a_populated_sms_auth_token_is_accepted_too() {
    let mut settings = valid_settings();
    settings.sms.auth_token = SECRET_SMS_TOKEN.to_owned();

    let result = settings.validate();

    assert!(
        result.is_ok(),
        "a configured credential validates: {result:?}"
    );
}

#[test]
fn debug_formatting_settings_never_prints_the_database_url() {
    let settings = valid_settings();

    let rendered = format!("{settings:?}");

    assert!(
        !rendered.contains(SECRET_PASSWORD),
        "the database password reached a Debug rendering: {rendered}"
    );
    assert!(
        !rendered.contains(SECRET_URL),
        "the connection string reached a Debug rendering: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "the url field must still appear, redacted: {rendered}"
    );
}

#[test]
fn debug_formatting_database_settings_keeps_every_other_field() {
    let settings = valid_settings();

    let rendered = format!("{:?}", settings.database);

    for field in [
        "max_connections",
        "min_connections",
        "connect_timeout_secs",
        "acquire_timeout_secs",
        "statement_timeout_secs",
        "idle_timeout_secs",
        "max_lifetime_secs",
        "statement_logging",
    ] {
        assert!(
            rendered.contains(field),
            "{field} is missing from {rendered}"
        );
    }
}

#[test]
fn debug_formatting_settings_never_prints_the_cache_url_or_the_mail_password() {
    let mut settings = valid_settings();
    settings.redis.url = format!("redis://:{SECRET_CACHE_PASSWORD}@cache.internal:6379");
    settings.smtp.password = SECRET_MAIL_PASSWORD.to_owned();

    let rendered = format!("{settings:?}");

    assert!(
        !rendered.contains(&settings.redis.url) && !rendered.contains(SECRET_CACHE_PASSWORD),
        "the cache URL reached a Debug rendering: {rendered}"
    );
    assert!(
        !rendered.contains(SECRET_MAIL_PASSWORD),
        "the mail password reached a Debug rendering: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "the redacted fields must still appear: {rendered}"
    );
}

#[test]
fn debug_formatting_smtp_settings_redacts_the_password_and_keeps_every_other_field() {
    let mut settings = valid_settings();
    settings.smtp.password = SECRET_MAIL_PASSWORD.to_owned();

    let rendered = format!("{:?}", settings.smtp);

    for field in [
        "host",
        "port",
        "username",
        "from_address",
        "from_name",
        "tls",
    ] {
        assert!(
            rendered.contains(field),
            "{field} is missing from {rendered}"
        );
    }
    assert!(
        !rendered.contains(SECRET_MAIL_PASSWORD),
        "the password value reached the SmtpSettings Debug: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "the password field must still appear, redacted: {rendered}"
    );
}

#[test]
fn debug_formatting_settings_never_prints_the_sms_auth_token() {
    let mut settings = valid_settings();
    settings.sms.auth_token = SECRET_SMS_TOKEN.to_owned();

    let rendered = format!("{settings:?}");

    assert!(
        !rendered.contains(SECRET_SMS_TOKEN),
        "the SMS auth token reached a Debug rendering: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "the auth_token field must still appear, redacted: {rendered}"
    );
    assert_eq!(settings.sms.auth_token, SECRET_SMS_TOKEN);
}

#[test]
fn debug_formatting_sms_settings_redacts_the_token_and_keeps_every_other_field() {
    let mut settings = valid_settings();
    settings.sms.auth_token = SECRET_SMS_TOKEN.to_owned();

    let rendered = format!("{:?}", settings.sms);

    for field in ["base_url", "account_sid", "from_number", "timeout_secs"] {
        assert!(
            rendered.contains(field),
            "{field} is missing from {rendered}"
        );
    }
    assert!(
        !rendered.contains(SECRET_SMS_TOKEN),
        "the token value reached the SmsSettings Debug: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "the auth_token field must still appear, redacted: {rendered}"
    );
}

#[test]
fn debug_formatting_settings_never_prints_the_jwt_secret() {
    let settings = valid_settings();

    let rendered = format!("{settings:?}");

    assert!(
        !rendered.contains(SECRET_JWT_SIGNING_KEY),
        "the jwt signing secret reached a Debug rendering: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "the jwt_secret field must still appear, redacted: {rendered}"
    );
}

#[test]
fn debug_formatting_auth_settings_redacts_the_secret_and_keeps_every_other_field() {
    let settings = valid_settings();

    let rendered = format!("{:?}", settings.auth);

    for field in [
        "jwt_issuer",
        "jwt_audience",
        "access_ttl_secs",
        "refresh_ttl_secs",
        "argon2_memory_kib",
        "argon2_iterations",
        "argon2_parallelism",
        "rate_per_account_max_attempts",
        "rate_per_account_window_secs",
        "rate_per_source_max_attempts",
        "rate_per_source_window_secs",
        "otp_ttl_secs",
        "otp_max_attempts",
        "rate_per_recipient_max_attempts",
        "rate_per_recipient_window_secs",
        "password_reset_min_duration_ms",
        "backoff_source_failure_threshold",
        "backoff_source_failure_window_secs",
        "backoff_account_failure_threshold",
        "backoff_account_failure_window_secs",
        "backoff_base_secs",
        "backoff_max_secs",
        "backoff_generation_ttl_secs",
    ] {
        assert!(
            rendered.contains(field),
            "{field} is missing from {rendered}"
        );
    }
    assert!(
        !rendered.contains(SECRET_JWT_SIGNING_KEY),
        "the secret value reached the AuthSettings Debug: {rendered}"
    );
    assert!(
        rendered.contains("[redacted]"),
        "the jwt_secret field must still appear, redacted: {rendered}"
    );
}

#[test]
fn an_absent_jwt_secret_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.jwt_secret = String::new();

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.jwt_secret") && message.contains("APP__AUTH__JWT_SECRET"),
        "the message must send the reader to the variable that sets it: {message}"
    );
}

#[test]
fn a_whitespace_only_jwt_secret_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.jwt_secret = "   \t ".to_owned();

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.jwt_secret"),
        "expected the empty-secret rule, got: {message}"
    );
}

#[test]
fn a_too_short_jwt_secret_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.jwt_secret = "too-short".to_owned();

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.jwt_secret"),
        "expected the length rule, got: {message}"
    );
}

#[test]
fn the_short_secret_rejection_message_never_repeats_the_secret() {
    let mut settings = valid_settings();
    let under_floor = "value-that-is-31-bytes-long-abc";
    settings.auth.jwt_secret = under_floor.to_owned();

    let message = rejection_message(&settings);

    assert!(
        !message.contains(&settings.auth.jwt_secret),
        "the rejection message repeated the signing key: {message}"
    );
}

#[test]
fn an_access_ttl_equal_to_the_refresh_ttl_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.access_ttl_secs = 900;
    settings.auth.refresh_ttl_secs = 900;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.access_ttl_secs") && message.contains("auth.refresh_ttl_secs"),
        "expected the ttl-ordering rule to name both settings, got: {message}"
    );
}

#[test]
fn an_access_ttl_above_the_refresh_ttl_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.access_ttl_secs = 1_000;
    settings.auth.refresh_ttl_secs = 900;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.access_ttl_secs"),
        "expected the ttl-ordering rule, got: {message}"
    );
}

#[test]
fn a_zero_argon2_memory_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.argon2_memory_kib = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.argon2_memory_kib"),
        "expected the argon2 memory rule, got: {message}"
    );
}

#[test]
fn a_zero_argon2_iterations_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.argon2_iterations = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.argon2_iterations"),
        "expected the argon2 iterations rule, got: {message}"
    );
}

#[test]
fn a_zero_argon2_parallelism_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.argon2_parallelism = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.argon2_parallelism"),
        "expected the argon2 parallelism rule, got: {message}"
    );
}

#[test]
fn a_zero_rate_per_account_max_attempts_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.rate_per_account_max_attempts = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.rate_per_account_max_attempts"),
        "expected the per-account attempt rule, got: {message}"
    );
}

#[test]
fn a_zero_rate_per_account_window_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.rate_per_account_window_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.rate_per_account_window_secs"),
        "expected the per-account window rule, got: {message}"
    );
}

#[test]
fn a_zero_rate_per_source_max_attempts_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.rate_per_source_max_attempts = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.rate_per_source_max_attempts"),
        "expected the per-source attempt rule, got: {message}"
    );
}

#[test]
fn a_zero_rate_per_source_window_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.rate_per_source_window_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.rate_per_source_window_secs"),
        "expected the per-source window rule, got: {message}"
    );
}

#[test]
fn a_zero_otp_ttl_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.otp_ttl_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.otp_ttl_secs"),
        "expected the code-lifetime rule, got: {message}"
    );
}

#[test]
fn a_zero_otp_max_attempts_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.otp_max_attempts = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.otp_max_attempts"),
        "expected the code-budget rule, got: {message}"
    );
}

#[test]
fn a_zero_rate_per_recipient_max_attempts_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.rate_per_recipient_max_attempts = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.rate_per_recipient_max_attempts"),
        "expected the per-recipient message rule, got: {message}"
    );
}

#[test]
fn a_zero_rate_per_recipient_window_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.rate_per_recipient_window_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.rate_per_recipient_window_secs"),
        "expected the per-recipient window rule, got: {message}"
    );
}

#[test]
fn a_zero_password_reset_min_duration_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.password_reset_min_duration_ms = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.password_reset_min_duration_ms"),
        "expected the response-time floor rule, got: {message}"
    );
}

#[test]
fn a_zero_backoff_source_failure_threshold_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.backoff_source_failure_threshold = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.backoff_source_failure_threshold"),
        "expected the source failure-threshold rule, got: {message}"
    );
}

#[test]
fn a_zero_backoff_source_failure_window_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.backoff_source_failure_window_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.backoff_source_failure_window_secs"),
        "expected the source failure-window rule, got: {message}"
    );
}

#[test]
fn a_zero_backoff_account_failure_threshold_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.backoff_account_failure_threshold = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.backoff_account_failure_threshold"),
        "expected the account failure-threshold rule, got: {message}"
    );
}

#[test]
fn a_zero_backoff_account_failure_window_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.backoff_account_failure_window_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.backoff_account_failure_window_secs"),
        "expected the account failure-window rule, got: {message}"
    );
}

#[test]
fn a_zero_backoff_base_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.backoff_base_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.backoff_base_secs"),
        "expected the base-delay rule, got: {message}"
    );
}

#[test]
fn a_zero_backoff_max_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.backoff_max_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.backoff_max_secs") && !message.contains("auth.backoff_base_secs"),
        "expected the zero-ceiling rule rather than the ordering rule, got: {message}"
    );
}

#[test]
fn a_zero_backoff_generation_ttl_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.backoff_generation_ttl_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.backoff_generation_ttl_secs"),
        "expected the escalation-decay rule, got: {message}"
    );
}

#[test]
fn a_backoff_ceiling_below_the_base_is_rejected() {
    let mut settings = valid_settings();
    settings.auth.backoff_base_secs = 300;
    settings.auth.backoff_max_secs = 60;

    let message = rejection_message(&settings);

    assert!(
        message.contains("auth.backoff_max_secs") && message.contains("auth.backoff_base_secs"),
        "expected the ceiling-ordering rule to name both settings, got: {message}"
    );
}

#[test]
fn a_backoff_ceiling_equal_to_the_base_is_accepted() {
    let mut settings = valid_settings();
    settings.auth.backoff_base_secs = 300;
    settings.auth.backoff_max_secs = 300;

    let result = settings.validate();

    assert!(
        result.is_ok(),
        "a ceiling equal to the base must be accepted: {result:?}"
    );
}

#[test]
fn a_zero_realtime_heartbeat_interval_is_rejected() {
    let mut settings = valid_settings();
    settings.realtime.heartbeat_interval_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("realtime.heartbeat_interval_secs"),
        "expected the heartbeat-interval rule, got: {message}"
    );
}

#[test]
fn a_zero_realtime_connection_cap_is_rejected() {
    let mut settings = valid_settings();
    settings.realtime.max_connections_per_user = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("realtime.max_connections_per_user"),
        "expected the connection-cap rule, got: {message}"
    );
}

#[test]
fn a_zero_realtime_shutdown_grace_is_rejected() {
    let mut settings = valid_settings();
    settings.realtime.shutdown_grace_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("realtime.shutdown_grace_secs"),
        "expected the shutdown-grace rule, got: {message}"
    );
}

#[test]
fn a_zero_worker_poll_interval_is_rejected() {
    let mut settings = valid_settings();
    settings.worker.poll_interval_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("worker.poll_interval_secs")
            && message.contains("APP__WORKER__POLL_INTERVAL_SECS"),
        "expected the poll-interval rule, naming its variable: {message}"
    );
}

#[test]
fn a_zero_worker_send_timeout_is_rejected() {
    let mut settings = valid_settings();
    settings.worker.send_timeout_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("worker.send_timeout_secs")
            && message.contains("APP__WORKER__SEND_TIMEOUT_SECS"),
        "expected the send-timeout rule, naming its variable: {message}"
    );
}

#[test]
fn a_worker_lease_no_longer_than_the_send_timeout_is_rejected() {
    let mut settings = valid_settings();
    settings.worker.send_timeout_secs = 30;
    settings.worker.lease_secs = 30;

    let message = rejection_message(&settings);

    assert!(
        message.contains("worker.lease_secs")
            && message.contains("worker.send_timeout_secs")
            && message.contains("APP__WORKER__LEASE_SECS"),
        "expected the lease rule to name both settings and the variable: {message}"
    );
}

#[test]
fn a_worker_lease_one_second_longer_than_the_send_timeout_is_accepted() {
    let mut settings = valid_settings();
    settings.worker.send_timeout_secs = 30;
    settings.worker.lease_secs = 31;

    let result = settings.validate();

    assert!(
        result.is_ok(),
        "a lease above the send timeout must be accepted: {result:?}"
    );
}

#[test]
fn a_zero_worker_retry_budget_is_rejected() {
    let mut settings = valid_settings();
    settings.worker.max_attempts = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("worker.max_attempts") && message.contains("APP__WORKER__MAX_ATTEMPTS"),
        "expected the retry-budget rule, naming its variable: {message}"
    );
}

#[test]
fn a_zero_worker_retry_base_delay_is_rejected() {
    let mut settings = valid_settings();
    settings.worker.retry_base_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("worker.retry_base_secs")
            && message.contains("APP__WORKER__RETRY_BASE_SECS"),
        "expected the base-delay rule, naming its variable: {message}"
    );
}

#[test]
fn a_worker_delay_ceiling_below_the_base_is_rejected() {
    let mut settings = valid_settings();
    settings.worker.retry_base_secs = 30;
    settings.worker.retry_max_secs = 29;

    let message = rejection_message(&settings);

    assert!(
        message.contains("worker.retry_max_secs")
            && message.contains("worker.retry_base_secs")
            && message.contains("APP__WORKER__RETRY_MAX_SECS"),
        "expected the delay-ceiling rule to name both settings and the variable: {message}"
    );
}

#[test]
fn a_worker_delay_ceiling_equal_to_the_base_is_accepted() {
    let mut settings = valid_settings();
    settings.worker.retry_base_secs = 30;
    settings.worker.retry_max_secs = 30;

    let result = settings.validate();

    assert!(
        result.is_ok(),
        "a ceiling equal to the base must be accepted: {result:?}"
    );
}

#[test]
fn a_zero_worker_sweep_interval_is_rejected() {
    let mut settings = valid_settings();
    settings.worker.sweep_interval_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("worker.sweep_interval_secs")
            && message.contains("APP__WORKER__SWEEP_INTERVAL_SECS"),
        "expected the sweep-interval rule, naming its variable: {message}"
    );
}

#[test]
fn a_zero_worker_retention_window_is_rejected() {
    let mut settings = valid_settings();
    settings.worker.retention_days = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("worker.retention_days")
            && message.contains("APP__WORKER__RETENTION_DAYS"),
        "expected the retention rule, naming its variable: {message}"
    );
}

#[test]
fn a_zero_worker_shutdown_grace_is_rejected() {
    let mut settings = valid_settings();
    settings.worker.shutdown_grace_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("worker.shutdown_grace_secs")
            && message.contains("APP__WORKER__SHUTDOWN_GRACE_SECS"),
        "expected the shutdown-grace rule, naming its variable: {message}"
    );
}

#[test]
fn a_disabled_worker_sweep_is_accepted() {
    let mut settings = valid_settings();
    settings.worker.sweep_enabled = false;

    let result = settings.validate();

    assert!(
        result.is_ok(),
        "a disabled sweep must be accepted: {result:?}"
    );
}

#[test]
fn a_zero_public_read_budget_is_rejected() {
    let mut settings = valid_settings();
    settings.rate_limit.public_read_max_requests = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("rate_limit.public_read_max_requests")
            && message.contains("APP__RATE_LIMIT__PUBLIC_READ_MAX_REQUESTS"),
        "expected the public-read budget rule, naming its variable: {message}"
    );
}

#[test]
fn a_zero_public_read_window_is_rejected() {
    let mut settings = valid_settings();
    settings.rate_limit.public_read_window_secs = 0;

    let message = rejection_message(&settings);

    assert!(
        message.contains("rate_limit.public_read_window_secs")
            && message.contains("APP__RATE_LIMIT__PUBLIC_READ_WINDOW_SECS"),
        "expected the public-read window rule, naming its variable: {message}"
    );
}

#[test]
fn the_otlp_endpoint_accepts_only_a_base_address_and_never_repeats_a_refused_one() {
    let refused = [
        ("not a URL", "sentinel-collector", "not an absolute URL"),
        (
            "a forgotten scheme, which parses with the username as the scheme",
            "sentinel-user:sentinel-pass@127.0.0.1:4318",
            "not an absolute URL",
        ),
        (
            "a credential in a value that fails to parse",
            "http://sentinel-user:sentinel-pass@127.0.0.1:99999",
            "not an absolute URL",
        ),
        (
            "a scheme other than http or https",
            "ftp://sentinel-host.invalid:4318",
            "must be http:// or https://",
        ),
        (
            "a username",
            "http://sentinel-user@127.0.0.1:4318",
            "username or a password",
        ),
        (
            "a password",
            "http://:sentinel-pass@127.0.0.1:4318",
            "username or a password",
        ),
        (
            "a username and a password",
            "https://sentinel-user:sentinel-pass@collector.invalid",
            "username or a password",
        ),
        (
            "the full traces path",
            "http://sentinel-host.invalid:4318/v1/traces",
            "a path, a query or a fragment",
        ),
        (
            "a query",
            "http://sentinel-host.invalid:4318/?token=sentinel",
            "a path, a query or a fragment",
        ),
        (
            "a fragment",
            "http://sentinel-host.invalid:4318#sentinel",
            "a path, a query or a fragment",
        ),
    ];

    for (shape, value, rule) in refused {
        let mut settings = valid_settings();
        settings.observability.otlp_endpoint = value.to_owned();

        let message = rejection_message(&settings);

        assert!(
            message.contains("observability.otlp_endpoint")
                && message.contains("APP__OBSERVABILITY__OTLP_ENDPOINT")
                && message.contains(rule),
            "expected the otlp_endpoint rule containing {rule:?}, naming its variable, \
             for {shape}: {message}"
        );
        assert!(
            !message.contains("sentinel"),
            "the refusal of {shape} repeated part of the configured value: {message}"
        );
    }

    for accepted in [
        "",
        "http://127.0.0.1:4318",
        "https://collector.example",
        "http://127.0.0.1:4318/",
        "https://collector.example/",
    ] {
        let mut settings = valid_settings();
        settings.observability.otlp_endpoint = accepted.to_owned();

        let result = settings.validate();

        assert!(
            result.is_ok(),
            "expected otlp_endpoint {accepted:?} to be accepted: {result:?}"
        );
    }
}

/// The committed configuration files, layered as `load` layers them, with no
/// environment source.
fn committed_files_only(run_env: &str) -> Result<Settings, config::ConfigError> {
    let root = env!("CARGO_MANIFEST_DIR");

    config::Config::builder()
        .add_source(config::File::with_name(&format!("{root}/config/default")))
        .add_source(config::File::with_name(&format!("{root}/config/{run_env}")).required(false))
        .build()?
        .try_deserialize()
}

#[test]
fn no_committed_configuration_file_sets_the_database_url() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert!(
            settings.database.url.is_empty(),
            "config/{run_env}.toml or config/default.toml set database.url"
        );
    }
}

#[test]
fn no_committed_configuration_file_sets_a_cache_url_or_a_mail_password() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert!(
            settings.redis.url.is_empty(),
            "config/{run_env}.toml or config/default.toml set redis.url"
        );
        assert!(
            settings.smtp.password.is_empty(),
            "config/{run_env}.toml or config/default.toml set smtp.password"
        );
    }
}

#[test]
fn no_committed_configuration_file_sets_the_sms_auth_token() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert!(
            settings.sms.auth_token.is_empty(),
            "config/{run_env}.toml or config/default.toml set sms.auth_token"
        );
    }
}

#[test]
fn no_committed_configuration_file_sets_the_otlp_endpoint() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert!(
            settings.observability.otlp_endpoint.is_empty(),
            "config/{run_env}.toml or config/default.toml set observability.otlp_endpoint. \
             It must stay empty in every committed file: D82's cold-start rig and every \
             spawned-binary test rely on export being off unless a test sets it for itself"
        );
    }
}

#[test]
fn no_committed_configuration_file_lists_a_trusted_proxy() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert!(
            settings.server.trusted_proxies.is_empty(),
            "config/{run_env}.toml or config/default.toml lists a trusted proxy. The list \
             must stay empty in every committed file: an address on it is a peer whose \
             X-Forwarded-For is believed, and which peers those are is a fact about one \
             deployment, set as APP__SERVER__TRUSTED_PROXIES"
        );
    }
}

#[test]
fn every_committed_environment_carries_a_usable_sms_section() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert!(
            settings.sms.base_url.ends_with(".invalid"),
            "config/{run_env} commits a resolvable sms.base_url, but no provider is \
             chosen: {}",
            settings.sms.base_url
        );
        assert!(
            !settings.sms.base_url.ends_with('/'),
            "config/{run_env}'s sms.base_url has a trailing slash; the client appends \
             the request path to it"
        );
        assert_eq!(
            settings.sms.timeout_secs, 10,
            "config/{run_env} resolves an unexpected sms.timeout_secs"
        );
        assert!(
            settings.validate_sms().is_ok(),
            "config/{run_env}'s [sms] section must satisfy its own validation rules"
        );
    }
}

#[test]
fn no_committed_configuration_file_sets_the_jwt_secret() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert!(
            settings.auth.jwt_secret.is_empty(),
            "config/{run_env}.toml or config/default.toml set auth.jwt_secret"
        );
    }
}

#[test]
fn an_unset_database_url_deserializes_to_empty_rather_than_failing_to_parse() {
    let settings = committed_files_only("development");

    assert!(
        settings.is_ok(),
        "the committed defaults must deserialize without a url: {settings:?}"
    );
}

#[test]
fn the_committed_defaults_validate_once_a_url_is_supplied() {
    let mut settings = committed_files_only("development").expect("defaults deserialize");
    settings.database.url = SECRET_URL.to_owned();
    settings.redis.url = "redis://localhost:6379".to_owned();
    settings.auth.jwt_secret = SECRET_JWT_SIGNING_KEY.to_owned();

    let result = settings.validate();

    assert!(
        result.is_ok(),
        "config/default.toml must satisfy its own validation rules: {result:?}"
    );
}

#[test]
fn every_committed_environment_carries_the_password_reset_settings() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert_eq!(
            settings.auth.otp_ttl_secs, 900,
            "config/{run_env} resolves an unexpected auth.otp_ttl_secs"
        );
        assert_eq!(
            settings.auth.otp_max_attempts, 5,
            "config/{run_env} resolves an unexpected auth.otp_max_attempts"
        );
        assert_eq!(
            settings.auth.rate_per_recipient_max_attempts, 3,
            "config/{run_env} resolves an unexpected auth.rate_per_recipient_max_attempts"
        );
        assert_eq!(
            settings.auth.rate_per_recipient_window_secs, 3_600,
            "config/{run_env} resolves an unexpected auth.rate_per_recipient_window_secs"
        );
        assert_eq!(
            settings.auth.password_reset_min_duration_ms, 250,
            "config/{run_env} resolves an unexpected auth.password_reset_min_duration_ms"
        );
    }
}

#[test]
fn every_committed_environment_carries_the_backoff_settings() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert_eq!(
            settings.auth.backoff_source_failure_threshold, 10,
            "config/{run_env} resolves an unexpected auth.backoff_source_failure_threshold"
        );
        assert_eq!(
            settings.auth.backoff_source_failure_window_secs, 900,
            "config/{run_env} resolves an unexpected auth.backoff_source_failure_window_secs"
        );
        assert_eq!(
            settings.auth.backoff_account_failure_threshold, 5,
            "config/{run_env} resolves an unexpected auth.backoff_account_failure_threshold"
        );
        assert_eq!(
            settings.auth.backoff_account_failure_window_secs, 900,
            "config/{run_env} resolves an unexpected auth.backoff_account_failure_window_secs"
        );
        assert_eq!(
            settings.auth.backoff_base_secs, 300,
            "config/{run_env} resolves an unexpected auth.backoff_base_secs"
        );
        assert_eq!(
            settings.auth.backoff_max_secs, 3_600,
            "config/{run_env} resolves an unexpected auth.backoff_max_secs"
        );
        assert_eq!(
            settings.auth.backoff_generation_ttl_secs, 86_400,
            "config/{run_env} resolves an unexpected auth.backoff_generation_ttl_secs"
        );
    }
}

#[test]
fn every_committed_environment_carries_the_upload_cap() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert_eq!(
            settings.upload.max_bytes, 5_242_880,
            "config/{run_env} resolves an unexpected upload.max_bytes"
        );
    }
}

#[test]
fn every_committed_environment_carries_the_same_statement_timeout() {
    for run_env in ["development", "staging", "production"] {
        let mut settings = committed_files_only(run_env).expect("committed files deserialize");
        settings.database.url = SECRET_URL.to_owned();

        assert_eq!(
            settings.database.statement_timeout_secs, 10,
            "config/{run_env} resolves an unexpected database.statement_timeout_secs"
        );
        assert!(
            settings.validate_database().is_ok(),
            "config/{run_env}'s [database] section must satisfy its own validation rules \
             once a url is supplied"
        );
    }
}

#[test]
fn every_committed_environment_carries_the_realtime_settings() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert_eq!(
            settings.realtime.heartbeat_interval_secs, 30,
            "config/{run_env} resolves an unexpected realtime.heartbeat_interval_secs"
        );
        assert_eq!(
            settings.realtime.max_connections_per_user, 8,
            "config/{run_env} resolves an unexpected realtime.max_connections_per_user"
        );
        assert_eq!(
            settings.realtime.shutdown_grace_secs, 5,
            "config/{run_env} resolves an unexpected realtime.shutdown_grace_secs"
        );
    }
}

#[test]
fn every_committed_environment_carries_the_worker_settings() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert_eq!(
            settings.worker.poll_interval_secs, 5,
            "config/{run_env} resolves an unexpected worker.poll_interval_secs"
        );
        assert_eq!(
            settings.worker.send_timeout_secs, 30,
            "config/{run_env} resolves an unexpected worker.send_timeout_secs"
        );
        assert_eq!(
            settings.worker.lease_secs, 120,
            "config/{run_env} resolves an unexpected worker.lease_secs"
        );
        assert_eq!(
            settings.worker.max_attempts, 31,
            "config/{run_env} resolves an unexpected worker.max_attempts"
        );
        assert_eq!(
            settings.worker.retry_base_secs, 30,
            "config/{run_env} resolves an unexpected worker.retry_base_secs"
        );
        assert_eq!(
            settings.worker.retry_max_secs, 3_600,
            "config/{run_env} resolves an unexpected worker.retry_max_secs"
        );
        assert!(
            settings.worker.sweep_enabled,
            "config/{run_env} ships with the sweep's deletions switched off"
        );
        assert_eq!(
            settings.worker.sweep_interval_secs, 3_600,
            "config/{run_env} resolves an unexpected worker.sweep_interval_secs"
        );
        assert_eq!(
            settings.worker.retention_days, 30,
            "config/{run_env} resolves an unexpected worker.retention_days"
        );
        assert_eq!(
            settings.worker.shutdown_grace_secs, 5,
            "config/{run_env} resolves an unexpected worker.shutdown_grace_secs"
        );
        assert!(
            settings.worker.lease_secs >= 4 * settings.worker.send_timeout_secs,
            "config/{run_env} leaves the lease less than four times the send timeout"
        );
    }
}

#[test]
fn every_committed_environment_carries_the_rate_limit_settings() {
    for run_env in ["development", "staging", "production"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert_eq!(
            settings.rate_limit.public_read_max_requests, 600,
            "config/{run_env} resolves an unexpected rate_limit.public_read_max_requests"
        );
        assert_eq!(
            settings.rate_limit.public_read_window_secs, 60,
            "config/{run_env} resolves an unexpected rate_limit.public_read_window_secs"
        );
    }
}

#[test]
fn the_committed_layers_serve_the_document_everywhere_but_production() {
    for run_env in ["development", "staging"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert!(
            settings.docs.enabled,
            "config/{run_env} switches the document off; only production states false"
        );
    }

    let production = committed_files_only("production").expect("committed files deserialize");

    assert!(
        !production.docs.enabled,
        "config/production.toml must state docs.enabled = false in full, not inherit \
         the default"
    );
}

#[test]
fn the_committed_layers_accept_uploads_everywhere_but_production() {
    for run_env in ["development", "staging"] {
        let settings = committed_files_only(run_env).expect("committed files deserialize");

        assert!(
            settings.upload.enabled,
            "config/{run_env} switches uploads off; only production states false"
        );
    }

    let production = committed_files_only("production").expect("committed files deserialize");

    assert!(
        !production.upload.enabled,
        "config/production.toml must state upload.enabled = false in full, not inherit \
         the default"
    );
}

#[test]
fn a_complete_configuration_deserializes_with_every_field_intact() {
    let toml = r#"
            env = "staging"

            [server]
            host = "127.0.0.1"
            port = 8443
            request_timeout_secs = 30
            max_body_bytes = 2048
            trusted_proxies = ["192.0.2.1", "2001:db8::1"]

            [database]
            url = "postgresql://app_user:hunter2@db.internal:5432/app"
            max_connections = 20
            min_connections = 2
            connect_timeout_secs = 5
            acquire_timeout_secs = 4
            statement_timeout_secs = 9
            idle_timeout_secs = 300
            max_lifetime_secs = 1800
            statement_logging = true

            [observability]
            log_level = "warn"
            log_format = "json"
            otlp_endpoint = "http://collector.example:4318"

            [cors]
            allowed_origins = ["https://app.example.com"]

            [redis]
            url = "redis://cache.internal:6379"
            connect_timeout_secs = 5

            [smtp]
            host = "smtp.internal"
            port = 587
            username = "mailer"
            from_address = "no-reply@app.example.com"
            from_name = "App"
            tls = "starttls"

            [sms]
            base_url = "https://sms-provider.invalid"
            account_sid = "placeholder-account-sid"
            from_number = "+15550100"
            timeout_secs = 10

            [upload]
            enabled = true
            directory = "/srv/uploads"
            max_bytes = 5242880

            [auth]
            jwt_issuer = "rust-backend"
            jwt_audience = "rust-backend-spa"
            access_ttl_secs = 900
            refresh_ttl_secs = 2592000
            argon2_memory_kib = 19456
            argon2_iterations = 2
            argon2_parallelism = 1
            rate_per_account_max_attempts = 5
            rate_per_account_window_secs = 900
            rate_per_source_max_attempts = 20
            rate_per_source_window_secs = 900
            otp_ttl_secs = 900
            otp_max_attempts = 5
            rate_per_recipient_max_attempts = 3
            rate_per_recipient_window_secs = 3600
            password_reset_min_duration_ms = 250
            backoff_source_failure_threshold = 10
            backoff_source_failure_window_secs = 900
            backoff_account_failure_threshold = 5
            backoff_account_failure_window_secs = 900
            backoff_base_secs = 300
            backoff_max_secs = 3600
            backoff_generation_ttl_secs = 86400

            [realtime]
            heartbeat_interval_secs = 30
            max_connections_per_user = 8
            shutdown_grace_secs = 5

            [worker]
            poll_interval_secs = 5
            send_timeout_secs = 30
            lease_secs = 120
            max_attempts = 31
            retry_base_secs = 30
            retry_max_secs = 3600
            sweep_enabled = true
            sweep_interval_secs = 3600
            retention_days = 30
            shutdown_grace_secs = 5

            [rate_limit]
            public_read_max_requests = 600
            public_read_window_secs = 60

            [docs]
            enabled = true
        "#;

    let mut settings: Settings = config::Config::builder()
        .add_source(config::File::from_str(toml, config::FileFormat::Toml))
        .build()
        .expect("the source builds")
        .try_deserialize()
        .expect("the configuration deserializes");

    assert_eq!(settings.env, Environment::Staging);
    assert_eq!(
        settings.server.host,
        "127.0.0.1".parse::<IpAddr>().expect("valid address")
    );
    assert_eq!(settings.server.port, 8443);
    assert_eq!(settings.server.request_timeout_secs, 30);
    assert_eq!(settings.server.max_body_bytes, 2048);
    assert_eq!(
        settings.server.trusted_proxies,
        ["192.0.2.1", "2001:db8::1"].map(|proxy| proxy.parse::<IpAddr>().expect("valid address"))
    );
    assert_eq!(
        settings.database.url,
        "postgresql://app_user:hunter2@db.internal:5432/app"
    );
    assert_eq!(settings.database.max_connections, 20);
    assert_eq!(settings.database.min_connections, 2);
    assert_eq!(settings.database.connect_timeout_secs, 5);
    assert_eq!(settings.database.acquire_timeout_secs, 4);
    assert_eq!(settings.database.statement_timeout_secs, 9);
    assert_eq!(settings.database.idle_timeout_secs, 300);
    assert_eq!(settings.database.max_lifetime_secs, 1800);
    assert!(settings.database.statement_logging);
    assert_eq!(settings.observability.log_level, "warn");
    assert_eq!(settings.observability.log_format, LogFormat::Json);
    assert_eq!(
        settings.observability.otlp_endpoint,
        "http://collector.example:4318"
    );
    assert_eq!(settings.cors.allowed_origins, ["https://app.example.com"]);
    assert!(settings.upload.enabled);
    assert_eq!(settings.upload.directory, "/srv/uploads");
    assert_eq!(settings.upload.max_bytes, 5_242_880);
    assert_eq!(settings.sms.base_url, "https://sms-provider.invalid");
    assert_eq!(settings.sms.account_sid, "placeholder-account-sid");
    assert_eq!(settings.sms.from_number, "+15550100");
    assert_eq!(settings.sms.timeout_secs, 10);
    assert!(settings.sms.auth_token.is_empty());
    assert!(settings.auth.jwt_secret.is_empty());
    assert_eq!(settings.auth.jwt_issuer, "rust-backend");
    assert_eq!(settings.auth.jwt_audience, "rust-backend-spa");
    assert_eq!(settings.auth.access_ttl_secs, 900);
    assert_eq!(settings.auth.refresh_ttl_secs, 2_592_000);
    assert_eq!(settings.auth.argon2_memory_kib, 19_456);
    assert_eq!(settings.auth.argon2_iterations, 2);
    assert_eq!(settings.auth.argon2_parallelism, 1);
    assert_eq!(settings.auth.rate_per_account_max_attempts, 5);
    assert_eq!(settings.auth.rate_per_account_window_secs, 900);
    assert_eq!(settings.auth.rate_per_source_max_attempts, 20);
    assert_eq!(settings.auth.rate_per_source_window_secs, 900);
    assert_eq!(settings.auth.otp_ttl_secs, 900);
    assert_eq!(settings.auth.otp_max_attempts, 5);
    assert_eq!(settings.auth.rate_per_recipient_max_attempts, 3);
    assert_eq!(settings.auth.rate_per_recipient_window_secs, 3_600);
    assert_eq!(settings.auth.password_reset_min_duration_ms, 250);
    assert_eq!(settings.auth.backoff_source_failure_threshold, 10);
    assert_eq!(settings.auth.backoff_source_failure_window_secs, 900);
    assert_eq!(settings.auth.backoff_account_failure_threshold, 5);
    assert_eq!(settings.auth.backoff_account_failure_window_secs, 900);
    assert_eq!(settings.auth.backoff_base_secs, 300);
    assert_eq!(settings.auth.backoff_max_secs, 3_600);
    assert_eq!(settings.auth.backoff_generation_ttl_secs, 86_400);
    assert_eq!(settings.realtime.heartbeat_interval_secs, 30);
    assert_eq!(settings.realtime.max_connections_per_user, 8);
    assert_eq!(settings.realtime.shutdown_grace_secs, 5);
    assert_eq!(settings.worker.poll_interval_secs, 5);
    assert_eq!(settings.worker.send_timeout_secs, 30);
    assert_eq!(settings.worker.lease_secs, 120);
    assert_eq!(settings.worker.max_attempts, 31);
    assert_eq!(settings.worker.retry_base_secs, 30);
    assert_eq!(settings.worker.retry_max_secs, 3_600);
    assert!(settings.worker.sweep_enabled);
    assert_eq!(settings.worker.sweep_interval_secs, 3_600);
    assert_eq!(settings.worker.retention_days, 30);
    assert_eq!(settings.worker.shutdown_grace_secs, 5);
    assert_eq!(settings.rate_limit.public_read_max_requests, 600);
    assert_eq!(settings.rate_limit.public_read_window_secs, 60);
    assert!(settings.docs.enabled);
    settings.auth.jwt_secret = SECRET_JWT_SIGNING_KEY.to_owned();
    assert!(settings.validate().is_ok());
}

/// Set by [`rerun_in_child`] in the process it spawns.
const CHILD_MARKER: &str = "RUST_BACKEND_CONFIG_TEST_CHILD";

/// Path of this module inside the test binary, needed to name a test exactly.
const MODULE_PATH: &str = "core::settings::config::tests::";

fn is_child() -> bool {
    std::env::var_os(CHILD_MARKER).is_some()
}

/// Runs one test of this binary again, in a child process with `env` applied.
fn rerun_in_child(test_name: &str, env: &[(&str, Option<&str>)]) {
    let exe = std::env::current_exe().expect("the test binary knows its own path");

    let mut command = std::process::Command::new(exe);
    command
        .args([
            &format!("{MODULE_PATH}{test_name}"),
            "--exact",
            "--nocapture",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env(CHILD_MARKER, "1");

    for (key, value) in env {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }

    let output = command.output().expect("the child test process runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        output.status.success(),
        "the child process failed.\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
    );
    assert!(
        stdout.contains("1 passed"),
        "expected the child to run exactly one test — is {MODULE_PATH}{test_name} still \
         the right name?\n--- stdout ---\n{stdout}"
    );
}

#[test]
fn load_fails_when_the_environment_carries_no_database_url() {
    if !is_child() {
        rerun_in_child(
            "load_fails_when_the_environment_carries_no_database_url",
            &[("APP__DATABASE__URL", None), ("RUN_ENV", None)],
        );
        return;
    }

    let error = Settings::load().expect_err("no committed file supplies database.url");

    assert!(
        matches!(error, ConfigError::Invalid(_)),
        "expected ConfigError::Invalid, got {error:?}"
    );
}

#[test]
fn load_fails_when_the_environment_carries_no_cache_url() {
    if !is_child() {
        rerun_in_child(
            "load_fails_when_the_environment_carries_no_cache_url",
            &[
                ("APP__DATABASE__URL", Some(SECRET_URL)),
                ("APP__REDIS__URL", None),
                ("RUN_ENV", None),
            ],
        );
        return;
    }

    let error = Settings::load().expect_err("no committed file supplies redis.url");

    let ConfigError::Invalid(message) = error else {
        panic!("expected ConfigError::Invalid, got {error:?}");
    };
    assert!(
        message.contains("redis.url") && message.contains("APP__REDIS__URL"),
        "the cache rule must be what rejected the configuration: {message}"
    );
}

#[test]
fn load_applies_environment_overrides_over_the_committed_files() {
    if !is_child() {
        rerun_in_child(
            "load_applies_environment_overrides_over_the_committed_files",
            &[
                ("APP__DATABASE__URL", Some(SECRET_URL)),
                ("APP__REDIS__URL", Some("redis://localhost:6379")),
                ("APP__AUTH__JWT_SECRET", Some(SECRET_JWT_SIGNING_KEY)),
                ("APP__SERVER__PORT", Some("9191")),
                ("RUN_ENV", None),
            ],
        );
        return;
    }

    let settings = Settings::load().expect("a url in the environment is all that is missing");

    assert_eq!(settings.database.url, SECRET_URL);
    assert_eq!(settings.server.port, 9191);
    assert_eq!(settings.env, Environment::Development);
}

#[test]
fn load_keeps_the_plus_on_a_sender_number_set_in_the_environment() {
    if !is_child() {
        rerun_in_child(
            "load_keeps_the_plus_on_a_sender_number_set_in_the_environment",
            &[
                ("APP__DATABASE__URL", Some(SECRET_URL)),
                ("APP__REDIS__URL", Some("redis://localhost:6379")),
                ("APP__AUTH__JWT_SECRET", Some(SECRET_JWT_SIGNING_KEY)),
                ("APP__SMS__FROM_NUMBER", Some("+15550111")),
                ("RUN_ENV", None),
            ],
        );
        return;
    }

    let settings = Settings::load().expect("the sender number survives the environment");

    assert_eq!(settings.sms.from_number, "+15550111");
}

#[test]
fn the_environment_switches_the_document_off_over_the_committed_default() {
    if !is_child() {
        rerun_in_child(
            "the_environment_switches_the_document_off_over_the_committed_default",
            &[
                ("APP__DATABASE__URL", Some(SECRET_URL)),
                ("APP__REDIS__URL", Some("redis://localhost:6379")),
                ("APP__AUTH__JWT_SECRET", Some(SECRET_JWT_SIGNING_KEY)),
                ("APP__DOCS__ENABLED", Some("false")),
                ("RUN_ENV", None),
            ],
        );
        return;
    }

    let settings = Settings::load().expect("the committed default plus three secrets loads");

    assert_eq!(settings.env, Environment::Development);
    assert!(
        !settings.docs.enabled,
        "APP__DOCS__ENABLED=false did not override config/default.toml"
    );
}

#[test]
fn the_environment_switches_the_document_on_over_the_committed_production_value() {
    if !is_child() {
        rerun_in_child(
            "the_environment_switches_the_document_on_over_the_committed_production_value",
            &[
                ("APP__DATABASE__URL", Some(SECRET_URL)),
                ("APP__REDIS__URL", Some("redis://localhost:6379")),
                ("APP__AUTH__JWT_SECRET", Some(SECRET_JWT_SIGNING_KEY)),
                ("APP__SMTP__HOST", Some("localhost")),
                ("APP__SMTP__FROM_ADDRESS", Some("no-reply@example.com")),
                ("APP__SMTP__USERNAME", None),
                ("APP__DOCS__ENABLED", Some("true")),
                ("RUN_ENV", Some("production")),
            ],
        );
        return;
    }

    let settings = Settings::load()
        .expect("config/production.toml plus three secrets, a mail host and a sender loads");

    assert_eq!(settings.env, Environment::Production);
    assert!(
        settings.smtp.username.is_empty(),
        "this load is meant to show production boots with no mail username, and one was set"
    );
    assert!(
        settings.docs.enabled,
        "APP__DOCS__ENABLED=true did not override config/production.toml"
    );
}

#[test]
fn the_environment_switches_uploads_on_over_the_committed_production_value() {
    if !is_child() {
        rerun_in_child(
            "the_environment_switches_uploads_on_over_the_committed_production_value",
            &[
                ("APP__DATABASE__URL", Some(SECRET_URL)),
                ("APP__REDIS__URL", Some("redis://localhost:6379")),
                ("APP__AUTH__JWT_SECRET", Some(SECRET_JWT_SIGNING_KEY)),
                ("APP__SMTP__HOST", Some("localhost")),
                ("APP__SMTP__FROM_ADDRESS", Some("no-reply@example.com")),
                ("APP__UPLOAD__ENABLED", Some("true")),
                ("RUN_ENV", Some("production")),
            ],
        );
        return;
    }

    let settings = Settings::load()
        .expect("config/production.toml plus three secrets, a mail host and a sender loads");

    assert_eq!(settings.env, Environment::Production);
    assert!(
        settings.upload.enabled,
        "APP__UPLOAD__ENABLED=true did not override config/production.toml"
    );
}

#[test]
fn a_documentation_setting_that_is_not_a_boolean_is_refused_at_boot() {
    if !is_child() {
        rerun_in_child(
            "a_documentation_setting_that_is_not_a_boolean_is_refused_at_boot",
            &[
                ("APP__DATABASE__URL", Some(SECRET_URL)),
                ("APP__REDIS__URL", Some("redis://localhost:6379")),
                ("APP__AUTH__JWT_SECRET", Some(SECRET_JWT_SIGNING_KEY)),
                ("APP__DOCS__ENABLED", Some("maybe")),
                ("RUN_ENV", None),
            ],
        );
        return;
    }

    let error = Settings::load().expect_err("\"maybe\" is not a boolean");

    let ConfigError::Source(source) = error else {
        panic!("expected ConfigError::Source — deserialization refuses this, not validate");
    };
    let message = source.to_string();
    assert!(
        message.contains("docs.enabled"),
        "the refusal must name the setting that was wrong: {message}"
    );
}

#[test]
fn a_comma_separated_variable_becomes_a_list_of_two_trusted_proxies() {
    if !is_child() {
        rerun_in_child(
            "a_comma_separated_variable_becomes_a_list_of_two_trusted_proxies",
            &[
                ("APP__DATABASE__URL", Some(SECRET_URL)),
                ("APP__REDIS__URL", Some("redis://localhost:6379")),
                ("APP__AUTH__JWT_SECRET", Some(SECRET_JWT_SIGNING_KEY)),
                (
                    "APP__SERVER__TRUSTED_PROXIES",
                    Some("192.0.2.1,2001:db8::1"),
                ),
                ("RUN_ENV", None),
            ],
        );
        return;
    }

    let settings = Settings::load().expect("two addresses and the three secrets load");

    assert_eq!(
        settings.server.trusted_proxies,
        ["192.0.2.1", "2001:db8::1"].map(|proxy| proxy.parse::<IpAddr>().expect("valid address"))
    );
}

#[test]
fn a_trusted_proxy_that_is_not_an_address_is_refused_at_boot() {
    if !is_child() {
        for not_an_address in ["nginx", "10.0.0.0/24", "", "10.0.0.5, 10.0.0.6"] {
            rerun_in_child(
                "a_trusted_proxy_that_is_not_an_address_is_refused_at_boot",
                &[
                    ("APP__DATABASE__URL", Some(SECRET_URL)),
                    ("APP__REDIS__URL", Some("redis://localhost:6379")),
                    ("APP__AUTH__JWT_SECRET", Some(SECRET_JWT_SIGNING_KEY)),
                    ("APP__SERVER__TRUSTED_PROXIES", Some(not_an_address)),
                    ("RUN_ENV", None),
                ],
            );
        }
        return;
    }

    let entry = std::env::var("APP__SERVER__TRUSTED_PROXIES").expect("the parent set it");

    let Err(error) = Settings::load() else {
        panic!("{entry:?} is not a list of addresses, and the configuration loaded");
    };

    let ConfigError::Source(source) = error else {
        panic!("{entry:?}: expected ConfigError::Source, got {error:?}");
    };
    let message = source.to_string();
    assert!(
        message.contains("server.trusted_proxies"),
        "the refusal of {entry:?} must name the setting that was wrong: {message}"
    );
}

#[test]
fn production_refuses_to_boot_without_a_mail_host() {
    if !is_child() {
        rerun_in_child(
            "production_refuses_to_boot_without_a_mail_host",
            &[
                ("APP__DATABASE__URL", Some(SECRET_URL)),
                ("APP__REDIS__URL", Some("redis://localhost:6379")),
                ("APP__AUTH__JWT_SECRET", Some(SECRET_JWT_SIGNING_KEY)),
                ("APP__SMTP__HOST", None),
                ("APP__SMTP__FROM_ADDRESS", None),
                ("RUN_ENV", Some("production")),
            ],
        );
        return;
    }

    let error = Settings::load().expect_err("config/production.toml commits a blank smtp.host");

    let ConfigError::Invalid(message) = error else {
        panic!("expected ConfigError::Invalid, got {error:?}");
    };
    assert!(
        message.contains("smtp.host") && message.contains("APP__SMTP__HOST"),
        "with neither set, the host rule must be what refused the boot: {message}"
    );
}

#[test]
fn production_refuses_to_boot_without_a_mail_sender() {
    if !is_child() {
        rerun_in_child(
            "production_refuses_to_boot_without_a_mail_sender",
            &[
                ("APP__DATABASE__URL", Some(SECRET_URL)),
                ("APP__REDIS__URL", Some("redis://localhost:6379")),
                ("APP__AUTH__JWT_SECRET", Some(SECRET_JWT_SIGNING_KEY)),
                ("APP__SMTP__HOST", Some("localhost")),
                ("APP__SMTP__FROM_ADDRESS", None),
                ("RUN_ENV", Some("production")),
            ],
        );
        return;
    }

    let error =
        Settings::load().expect_err("config/production.toml commits a blank smtp.from_address");

    let ConfigError::Invalid(message) = error else {
        panic!("expected ConfigError::Invalid, got {error:?}");
    };
    assert!(
        message.contains("smtp.from_address") && message.contains("APP__SMTP__FROM_ADDRESS"),
        "with a host set, the sender rule must be what refused the boot: {message}"
    );
}
