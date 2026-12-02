//! Connection pool construction.

use std::error::Error as _;
use std::time::Duration;

use sea_orm::{ConnectOptions, Database, DatabaseConnection, DbErr, RuntimeErr};

use crate::core::settings::config::DatabaseSettings;
use crate::core::settings::error::AppError;

/// Opens the connection pool and proves it works before returning. With `Some`, every
/// connection in it cancels a statement that runs longer than `statement_timeout`; with `None`
/// no statement is timed. Which pool carries a timeout is `main`'s decision (D106): this
/// function does not read `settings.statement_timeout_secs`.
///
/// # Errors
/// Returns [`AppError::Database`] if the driver rejects the connection string or the
/// database cannot be reached within `connect_timeout_secs`. The error never contains
/// the connection string.
pub async fn connect(
    settings: &DatabaseSettings,
    statement_timeout: Option<Duration>,
) -> Result<DatabaseConnection, AppError> {
    let target = ConnectionTarget::parse(&settings.url);

    let mut options = ConnectOptions::new(settings.url.clone());
    options
        .max_connections(settings.max_connections)
        .min_connections(settings.min_connections)
        .connect_timeout(Duration::from_secs(settings.connect_timeout_secs))
        .acquire_timeout(Duration::from_secs(settings.acquire_timeout_secs))
        .idle_timeout(Duration::from_secs(settings.idle_timeout_secs))
        .max_lifetime(Duration::from_secs(settings.max_lifetime_secs))
        .sqlx_logging(settings.statement_logging)
        .connect_lazy(false);

    if let Some(timeout) = statement_timeout {
        options.statement_timeout(timeout);
    }

    let statement_timeout_ms = statement_timeout.map_or(0, |timeout| {
        u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)
    });

    tracing::info!(
        host = target.host_or_unknown(),
        max_connections = settings.max_connections,
        min_connections = settings.min_connections,
        connect_timeout_secs = settings.connect_timeout_secs,
        statement_timeout_ms,
        statement_logging = settings.statement_logging,
        "connecting to the database"
    );

    let connection = Database::connect(options)
        .await
        .map_err(|error| without_connection_string(&target, error))?;

    tracing::info!(
        host = target.host_or_unknown(),
        "database connection pool established"
    );

    Ok(connection)
}

/// The parts of a connection string that are safe to log, and the part that is not.
struct ConnectionTarget<'a> {
    /// The connection string as configured. Never logged; this exists only so
    /// [`without_connection_string`] can recognise it in a driver error.
    url: &'a str,
    /// Hostname or address, without port. Empty when it could not be determined.
    host: &'a str,
    /// The `user:password` segment, empty when the URL carries none. Never logged;
    /// this exists only so [`without_connection_string`] can recognise it.
    credentials: &'a str,
}

impl<'a> ConnectionTarget<'a> {
    /// Splits `postgres://user:password@host:5432/database?options` into its host and
    /// its credentials.
    fn parse(url: &'a str) -> Self {
        let empty = Self {
            url,
            host: "",
            credentials: "",
        };

        let Some((_scheme, after_scheme)) = url.split_once("://") else {
            return empty;
        };

        let authority = after_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or(after_scheme);

        let (credentials, host_port) = match authority.rsplit_once('@') {
            Some((credentials, host_port)) => (credentials, host_port),
            None => ("", authority),
        };

        let host = match host_port.strip_prefix('[') {
            Some(inside) => inside.split(']').next().unwrap_or(inside),
            None => host_port.split(':').next().unwrap_or(host_port),
        };

        Self {
            url,
            host,
            credentials,
        }
    }

    /// The host, or the literal `unknown` when it could not be parsed out.
    fn host_or_unknown(&self) -> &str {
        if self.host.is_empty() {
            "unknown"
        } else {
            self.host
        }
    }
}

/// Replaces a driver error that quotes the connection string with one that does not.
fn without_connection_string(target: &ConnectionTarget<'_>, error: DbErr) -> DbErr {
    let rendered = render_chain(&error);

    let quotes_url = !target.url.is_empty() && rendered.contains(target.url);

    let quotes_credentials =
        !target.credentials.is_empty() && rendered.contains(target.credentials);

    if quotes_url || quotes_credentials {
        return sanitized();
    }

    error
}

/// The error returned in place of one that quoted the connection string.
fn sanitized() -> DbErr {
    DbErr::Conn(RuntimeErr::Internal(
        "the database connection string was rejected by the driver; the driver's \
         message is withheld because it repeats the connection string, which carries \
         a password (security.md §1). Check APP__DATABASE__URL."
            .to_owned(),
    ))
}

/// Renders an error and every error beneath it into one string.
fn render_chain(error: &DbErr) -> String {
    let mut rendered = error.to_string();
    let mut source = error.source();

    while let Some(current) = source {
        rendered.push('\n');
        rendered.push_str(&current.to_string());
        source = current.source();
    }

    rendered
}

#[cfg(test)]
#[path = "../../../../tests/infrastructure/persistence/context/pool.rs"]
mod tests;
