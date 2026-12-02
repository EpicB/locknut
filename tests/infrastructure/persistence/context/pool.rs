use std::error::Error;
use std::fmt;
use std::sync::Arc;

use super::*;

/// A password that appears nowhere else, so a leak assertion cannot pass by luck.
const SECRET_PASSWORD: &str = "hunter2";

fn settings_with_url(url: &str) -> DatabaseSettings {
    DatabaseSettings {
        url: url.to_owned(),
        max_connections: 1,
        min_connections: 0,
        connect_timeout_secs: 1,
        acquire_timeout_secs: 1,
        statement_timeout_secs: 1,
        idle_timeout_secs: 1,
        max_lifetime_secs: 1,
        statement_logging: false,
    }
}

/// Everything an operator would see from an `AppError`: its `Display`, its `Debug`,
/// and every error beneath it. `main` prints this chain through `anyhow` and
/// `IntoResponse` logs it, so a leak anywhere in it is a leak.
fn everything_rendered(error: &AppError) -> String {
    let mut rendered = format!("{error}\n{error:?}");
    let mut source = error.source();

    while let Some(current) = source {
        rendered.push_str(&format!("\n{current}\n{current:?}"));
        source = current.source();
    }

    rendered
}

#[test]
fn parse_splits_a_normal_url_into_host_and_credentials() {
    let target = ConnectionTarget::parse("postgres://user:hunter2@db.example.com:5432/app");

    assert_eq!(target.host, "db.example.com");
    assert_eq!(target.credentials, "user:hunter2");
}

#[test]
fn parse_yields_empty_credentials_when_the_url_carries_none() {
    let target = ConnectionTarget::parse("postgres://localhost:5432/app");

    assert_eq!(target.host, "localhost");
    assert_eq!(target.credentials, "");
}

#[test]
fn parse_splits_on_the_last_at_sign_so_a_password_may_contain_one() {
    let target = ConnectionTarget::parse("postgres://user:p@ss@db.example.com:5432/app");

    assert_eq!(target.host, "db.example.com");
    assert_eq!(target.credentials, "user:p@ss");
}

#[test]
fn parse_unwraps_an_ipv6_literal_host() {
    let target = ConnectionTarget::parse("postgres://u:p@[::1]:5432/app");

    assert_eq!(target.host, "::1");
}

#[test]
fn parse_keeps_a_password_in_the_query_string_out_of_the_host_and_credentials() {
    let target = ConnectionTarget::parse("postgres://localhost/app?password=xy");

    assert_eq!(target.host, "localhost");
    assert_eq!(target.credentials, "");
    assert!(!target.host.contains("xy"));
}

#[test]
fn parse_gives_up_on_a_string_with_no_scheme_separator() {
    let target = ConnectionTarget::parse("this is not a connection string");

    assert_eq!(target.host, "");
    assert_eq!(target.credentials, "");
    assert_eq!(target.host_or_unknown(), "unknown");
}

#[test]
fn host_or_unknown_reports_the_parsed_host_when_there_is_one() {
    let target = ConnectionTarget::parse("postgres://db.example.com:5432/app");

    assert_eq!(target.host_or_unknown(), "db.example.com");
}

#[test]
fn an_error_quoting_the_whole_connection_string_is_replaced() {
    let url = "postgres://user:hunter2@db.example.com:5432/app";
    let target = ConnectionTarget::parse(url);
    let leaking = DbErr::Conn(RuntimeErr::Internal(format!(
        "The connection string '{url}' cannot be parsed."
    )));

    let replaced = without_connection_string(&target, leaking);

    let rendered = replaced.to_string();
    assert!(
        !rendered.contains(SECRET_PASSWORD) && !rendered.contains(url),
        "the driver's message was passed through: {rendered}"
    );
    assert!(
        rendered.contains("APP__DATABASE__URL"),
        "the replacement must still tell an operator where to look: {rendered}"
    );
}

#[test]
fn an_error_quoting_only_the_credentials_is_replaced() {
    let target = ConnectionTarget::parse("postgres://user:hunter2@db.example.com:5432/app");
    let leaking = DbErr::Conn(RuntimeErr::Internal(
        "authentication failed for user:hunter2".to_owned(),
    ));

    let replaced = without_connection_string(&target, leaking);

    assert!(
        !replaced.to_string().contains(SECRET_PASSWORD),
        "a partial leak got through: {replaced}"
    );
}

#[test]
fn an_unrelated_error_is_passed_through_unchanged() {
    let target = ConnectionTarget::parse("postgres://user:hunter2@db.example.com:5432/app");
    let unrelated = DbErr::Conn(RuntimeErr::Internal(
        "connection refused (os error 111)".to_owned(),
    ));

    let passed_through = without_connection_string(&target, unrelated.clone());

    assert_eq!(passed_through, unrelated);
}

#[test]
fn a_url_without_credentials_does_not_sanitize_every_error() {
    let target = ConnectionTarget::parse("postgres://localhost:5432/app");
    let unrelated = DbErr::Conn(RuntimeErr::Internal(
        "connection refused (os error 111)".to_owned(),
    ));

    let passed_through = without_connection_string(&target, unrelated.clone());

    assert_eq!(passed_through, unrelated);
}

#[test]
fn an_unset_connection_string_does_not_sanitize_every_error() {
    let target = ConnectionTarget::parse("");
    let unrelated = DbErr::Conn(RuntimeErr::Internal(
        "connection refused (os error 111)".to_owned(),
    ));

    let passed_through = without_connection_string(&target, unrelated.clone());

    assert_eq!(passed_through, unrelated);
}

/// An error whose `Display` says nothing and whose `source()` carries the leak.
#[derive(Debug)]
struct Opaque(Leaked);

#[derive(Debug)]
struct Leaked(String);

impl fmt::Display for Opaque {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the driver refused the connection")
    }
}

impl Error for Opaque {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

impl fmt::Display for Leaked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Error for Leaked {}

#[test]
fn an_error_quoting_the_url_beneath_two_sources_is_still_replaced() {
    let url = "postgres://user:hunter2@db.example.com:5432/app";
    let target = ConnectionTarget::parse(url);
    let nested = DbErr::TryIntoErr {
        from: "connection string",
        into: "connection",
        source: Arc::new(Opaque(Leaked(url.to_owned()))),
    };

    let replaced = without_connection_string(&target, nested);

    assert!(
        !replaced.to_string().contains(SECRET_PASSWORD),
        "a leak nested below Display got through: {replaced}"
    );
    assert!(
        replaced.to_string().contains("APP__DATABASE__URL"),
        "expected the sanitized replacement, got: {replaced}"
    );
}

#[tokio::test]
async fn connect_rejects_an_unparseable_connection_string_without_repeating_it() {
    let settings = settings_with_url("postgres://user:hunter2@db internal:5432/app");

    let error = connect(&settings, None)
        .await
        .expect_err("a connection string with a space in the host cannot be parsed");

    let rendered = everything_rendered(&error);
    assert!(
        !rendered.contains(SECRET_PASSWORD) && !rendered.contains(&settings.url),
        "the connection string reached the returned error: {rendered}"
    );
}

#[tokio::test]
async fn connect_rejects_an_unsupported_driver_without_repeating_the_connection_string() {
    let settings = settings_with_url("mysql://user:hunter2@db.example.com:3306/app");

    let error = connect(&settings, None)
        .await
        .expect_err("no MySQL driver is compiled in");

    let rendered = everything_rendered(&error);
    assert!(
        !rendered.contains(SECRET_PASSWORD) && !rendered.contains(&settings.url),
        "the connection string reached the returned error: {rendered}"
    );
}
