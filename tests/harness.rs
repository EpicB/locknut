//! Proves the integration harness end to end against real Postgres, and that
//! `persistence::connect` applies the statement timeout it is given.
//!
//! The first test turns "the harness compiles" into "the harness works":
//! it connects, opens a transaction, creates the fixture schema inside it, round-trips
//! one row, and lets the transaction roll back. It deliberately uses plain SeaORM rather
//! than the repository — the repository's D16 and audit behaviour is the required-tests
//! suite's job (tasks §8); this proves only connection, DDL, and rollback.
//!
//! The second is the pool's (D106, spec 2026-11-22-resource-bounds §11). Built through the
//! public `persistence::connect` with a statement timeout, a pool of one connection cancels a
//! statement that runs past it and then answers the next one; built without one, it lets the
//! same statement finish. It needs no schema and no transaction, and it lives here because a
//! file of its own under `tests/` is one more binary to link.

mod common;

use std::time::Duration;

use chrono::Utc;
use rust_backend::core::settings::config::DatabaseSettings;
use rust_backend::infrastructure::persistence::connect;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ConnectionTrait, DatabaseConnection, DbErr, EntityTrait,
    ExecResult, RuntimeErr, Statement, Value,
};

use common::fixture_widget;

#[tokio::test]
async fn the_harness_connects_creates_the_schema_and_round_trips_a_row() {
    let connection = common::test_connection().await;
    let txn = common::begin(&connection).await;
    common::create_fixture_tables(&txn).await;

    // Insert through a plain ActiveModel: no repository, so nothing stamps the audit
    // columns for us. `created_on` and `created_by` are NOT NULL with no DB default, so
    // this write must set them itself; the nullable columns stay unset (NULL).
    let inserted = fixture_widget::ActiveModel {
        name: Set("smoke".to_owned()),
        position: Set(1),
        is_deleted: Set(false),
        created_on: Set(Utc::now()),
        created_by: Set(String::new()),
        ..Default::default()
    }
    .insert(&txn)
    .await
    .expect("insert a fixture_widget row inside the transaction");

    let found = fixture_widget::Entity::find_by_id(inserted.id)
        .one(&txn)
        .await
        .expect("read the row back inside the same transaction");

    let widget = found.expect("the row just inserted is present before rollback");
    assert_eq!(widget.name, "smoke");

    // No commit and no explicit rollback: `txn` drops here, Postgres discards the
    // uncommitted work, and the fixture tables vanish with it.
}

/// The timeout the first pool below is built with. Sub-second, so the test costs about a
/// second and a quarter: this long to see the cancel, and [`SLEEP`] on the pool without one.
const STATEMENT_TIMEOUT: Duration = Duration::from_millis(250);

/// How long the statement both pools run sleeps: four times [`STATEMENT_TIMEOUT`], so the
/// cancel has a wide margin to land in, and the pool built without a timeout has provably
/// outlasted it when the statement returns.
const SLEEP: Duration = STATEMENT_TIMEOUT.saturating_mul(4);

/// Postgres's `query_canceled`, the SQLSTATE a statement timeout raises.
const QUERY_CANCELED: &str = "57014";

/// Runs `SELECT pg_sleep($1)` for [`SLEEP`] on `pool`: the one statement both pools are given.
async fn sleep_on(pool: &DatabaseConnection) -> Result<ExecResult, DbErr> {
    let statement = Statement::from_sql_and_values(
        pool.get_database_backend(),
        "SELECT pg_sleep($1)",
        vec![Value::from(SLEEP.as_secs_f64())],
    );

    pool.execute_raw(statement).await
}

/// The SQLSTATE the database attached to `error`, or `None` when `error` is not a database's
/// refusal of a statement. Read from the `sqlx` error SeaORM carries inside its own.
fn sqlstate(error: &DbErr) -> Option<String> {
    let (DbErr::Query(RuntimeErr::SqlxError(error)) | DbErr::Exec(RuntimeErr::SqlxError(error))) =
        error
    else {
        return None;
    };

    error
        .as_database_error()?
        .code()
        .map(|code| code.into_owned())
}

#[tokio::test]
async fn the_pools_statement_timeout_cancels_a_longer_statement_and_no_timeout_lets_it_finish() {
    let settings = DatabaseSettings {
        url: common::test_database_url(),
        max_connections: 1,
        min_connections: 0,
        connect_timeout_secs: 10,
        acquire_timeout_secs: 10,
        // `connect` does not read this one: the timeout is the argument beside the settings.
        statement_timeout_secs: 10,
        idle_timeout_secs: 60,
        max_lifetime_secs: 60,
        statement_logging: false,
    };
    let timed = connect(&settings, Some(STATEMENT_TIMEOUT))
        .await
        .expect("a pool with a statement timeout connects");
    let untimed = connect(&settings, None)
        .await
        .expect("a pool without a statement timeout connects");

    let cancelled = sleep_on(&timed)
        .await
        .expect_err("a statement that runs past the pool's timeout is cancelled");
    assert_eq!(
        sqlstate(&cancelled).as_deref(),
        Some(QUERY_CANCELED),
        "the statement failed, but not as a cancelled query: {cancelled}"
    );

    // One connection at most, so this proves the cancel left the pool able to serve: the
    // statement runs on the connection the cancel happened on, or on its replacement.
    let one = timed
        .query_one_raw(Statement::from_string(
            timed.get_database_backend(),
            "SELECT 1 AS one",
        ))
        .await
        .expect("the same pool answers the next statement")
        .expect("SELECT 1 returns a row")
        .try_get::<i32>("", "one")
        .expect("the answer decodes as an integer");
    assert_eq!(one, 1);

    sleep_on(&untimed)
        .await
        .expect("the same statement finishes on a pool built without a timeout");
}
