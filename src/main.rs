//! Process entry point.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use rust_backend::core::notifications::email::IEmailSender;
use rust_backend::core::notifications::sms::ISmsSender;
use rust_backend::core::services::general::auth::IAuthService;
use rust_backend::core::services::general::localization::ILocalizationService;
use rust_backend::core::services::general::rate_limit::IRateLimiter;
use rust_backend::core::services::general::reference_data::IReferenceDataService;
use rust_backend::core::services::general::upload::IUploadService;
use rust_backend::core::services::general::user::IUserService;
use rust_backend::core::settings::config;
use rust_backend::core::utilities::realtime::IRealtimePush;
use rust_backend::infrastructure::persistence::RepositoryFactory;
use rust_backend::infrastructure::{notifications, persistence};
use rust_backend::migrations::Migrator;
use rust_backend::services::general::auth::AuthService;
use rust_backend::services::general::localization::LocalizationService;
use rust_backend::services::general::rate_limit::RedisRateLimiter;
use rust_backend::services::general::reference_data::ReferenceDataService;
use rust_backend::services::general::upload::UploadService;
use rust_backend::services::general::user::UserService;
use rust_backend::utilities::file_system::storage;
use rust_backend::utilities::logging::telemetry;
use rust_backend::utilities::realtime::{ConnectionRegistry, RedisFanout};
use rust_backend::utilities::redis::RedisHandle;
use rust_backend::utilities::workflows::worker::Worker;
use rust_backend::web::cli::{Cli, Command, GrantAdminOutcome, MigrateAction};
use rust_backend::web::startup::AppState;
use rust_backend::web::{cli, startup};
use sea_orm::DatabaseConnection;
use sea_orm_migration::MigratorTrait;
use tokio::net::TcpListener;
use tokio::signal;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let _ = dotenvy::dotenv();

    let settings = config::Settings::load().context("loading configuration")?;
    let mut telemetry = telemetry::init(&settings.observability, settings.env)
        .await
        .context("installing the tracing subscriber")?;

    let result = run(cli.command, settings, &mut telemetry).await;
    if let Err(error) = telemetry.shutdown().await {
        tracing::warn!(%error, "the final trace export failed; spans still queued are lost");
    }
    result
}

/// Everything after the subscriber: one subcommand, or the server from the pool to the verdict.
async fn run(
    command: Option<Command>,
    settings: config::Settings,
    telemetry: &mut telemetry::Telemetry,
) -> anyhow::Result<()> {
    if let Some(command) = command {
        return run_subcommand(command, &settings).await;
    }

    let statement_timeout = Duration::from_secs(settings.database.statement_timeout_secs);
    let connection = persistence::connect(&settings.database, Some(statement_timeout))
        .await
        .context("connecting to the database")?;

    let cache = RedisHandle::connect(&settings.redis)
        .await
        .context("connecting to the cache")?;

    let mail = notifications::MailTransport::build(&settings.smtp)
        .context("building the mail transport")?;

    let sms: Arc<dyn ISmsSender> = Arc::new(
        notifications::SmsClient::build(&settings.sms).context("building the SMS client")?,
    );

    storage::ensure_upload_dir(&settings.upload).context("verifying the upload directory")?;

    let settings = Arc::new(settings);
    let db = RepositoryFactory::new(connection);

    let sender: Arc<dyn IEmailSender> = Arc::new(mail);

    let worker_mail = Arc::clone(&sender);

    let users: Arc<dyn IUserService> = Arc::new(UserService::new(db.clone()));

    let limiter: Arc<dyn IRateLimiter> =
        Arc::new(RedisRateLimiter::new(cache.clone(), Arc::clone(&settings)));

    let localization: Arc<dyn ILocalizationService> =
        Arc::new(LocalizationService::new(db.clone(), cache.clone()));

    let reference_data: Arc<dyn IReferenceDataService> =
        Arc::new(ReferenceDataService::new(db.clone(), cache.clone()));

    let uploads: Arc<dyn IUploadService> = Arc::new(UploadService::new(
        db.clone(),
        PathBuf::from(&settings.upload.directory),
    ));

    let registry = Arc::new(ConnectionRegistry::new(&settings.realtime));

    let fanout = Arc::new(RedisFanout::new(Arc::clone(&registry), cache.clone())?);

    let subscriber = tokio::spawn(Arc::clone(&fanout).run_subscriber());

    let realtime: Arc<dyn IRealtimePush> = fanout;

    let auth: Arc<dyn IAuthService> = Arc::new(
        AuthService::new(
            db.clone(),
            Arc::clone(&settings),
            sender,
            Arc::clone(&realtime),
        )
        .await
        .context("building the auth service")?,
    );

    let shutdown = Arc::new(watch::channel(false).0);

    let (socket_drain, socket_drained) = mpsc::channel::<()>(1);

    let worker = tokio::spawn(
        Worker::new(db.clone(), worker_mail, Arc::clone(&settings)).run(shutdown.subscribe()),
    );

    tokio::spawn(watch_loop(
        "realtime_subscriber",
        subscriber,
        shutdown.subscribe(),
    ));

    let worker = tokio::spawn(watch_loop("delivery_worker", worker, shutdown.subscribe()));

    let state = AppState {
        settings,
        db,
        cache,
        auth,
        users,
        limiter,
        localization,
        reference_data,
        uploads,
        sms,
        realtime,
        registry,
        shutdown,
        socket_drain,
    };

    let addr = SocketAddr::new(state.settings.server.host, state.settings.server.port);
    let env = state.settings.env;

    let shutdown = Arc::clone(&state.shutdown);
    let grace = Duration::from_secs(state.settings.realtime.shutdown_grace_secs);

    let worker_grace = Duration::from_secs(state.settings.worker.shutdown_grace_secs);

    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;

    let router = startup::build(state).context("building the router")?;

    tracing::info!(
        %addr,
        env = %env,
        "listening"
    );

    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(shutdown))
    .await
    .context("serving")?;

    let (sockets, worker) = tokio::join!(
        drain_sockets(socket_drained, grace),
        stop_worker(worker, worker_grace)
    );

    let clean = matches!(sockets, SocketDrain::Complete) && worker == WorkerStop::Stopped;

    match sockets {
        SocketDrain::Complete => tracing::info!("websocket connections drained"),
        SocketDrain::TimedOut { still_running } => tracing::warn!(
            grace_secs = grace.as_secs(),
            still_running,
            "websocket drain timed out, connections were dropped without a close frame"
        ),
    }

    match worker {
        WorkerStop::Stopped => {}
        WorkerStop::TimedOut => tracing::warn!(
            grace_secs = worker_grace.as_secs(),
            "the delivery worker did not finish within its grace period and the process is \
             exiting with a pass still in flight. No notice is lost: one that had been claimed \
             was not recorded as sent, so after its lease expires a later pass sends it again \
             — which may mean one notice delivered twice"
        ),
        WorkerStop::Panicked => tracing::error!(
            "the delivery worker's task ended without returning; delivery had stopped before \
             this shutdown began. The failure's payload is deliberately not logged. A notice \
             claimed by the pass that ended is sent again once its lease expires"
        ),
    }

    if let Err(error) = telemetry.shutdown().await {
        tracing::warn!(%error, "the final trace export failed; spans still queued are lost");
    }

    if clean {
        tracing::info!("shut down cleanly");
    } else {
        tracing::warn!("shutdown was not clean");
    }

    Ok(())
}

/// Connect the pool, run one subcommand against it, and return.
async fn run_subcommand(command: Command, settings: &config::Settings) -> anyhow::Result<()> {
    // ponytail: one connect for both subcommands, and no statement timeout on it (D106). A
    // migration may legitimately run long, and `grant-admin` shares this connect; connect per
    // command when `grant-admin` needs the bound.
    let connection = persistence::connect(&settings.database, None)
        .await
        .context("connecting to the database")?;

    match command {
        Command::Migrate { action } => run_migration(action, &connection).await,
        Command::GrantAdmin { email } => run_grant_admin(&email, connection).await,
    }
}

/// Drive [`Migrator`] for one migrate action.
async fn run_migration(
    action: MigrateAction,
    connection: &DatabaseConnection,
) -> anyhow::Result<()> {
    match action {
        MigrateAction::Up { steps } => Migrator::up(connection, steps)
            .await
            .context("applying migrations"),
        MigrateAction::Down { steps } => Migrator::down(connection, steps.or(Some(1)))
            .await
            .context("reverting migrations"),
        MigrateAction::Status => Migrator::status(connection)
            .await
            .context("checking migration status"),
    }
}

/// Run one promotion and report it to the operator.
///
/// # Errors
/// Propagates [`cli::grant_admin`]'s error unchanged: no live account, a soft-deleted account,
/// or a database failure. `main`'s `anyhow::Result` prints the context chain to stderr and
/// exits non-zero, exactly as it does for [`run_migration`].
async fn run_grant_admin(email: &str, connection: DatabaseConnection) -> anyhow::Result<()> {
    match cli::grant_admin(connection, email).await? {
        GrantAdminOutcome::Promoted { email } => {
            println!("promoted {email} to administrator");
        }
        GrantAdminOutcome::AlreadyAdministrator { email } => {
            println!("{email} is already an administrator; no change made");
        }
    }
    Ok(())
}

/// Resolve on SIGINT or SIGTERM so in-flight requests finish before the process
/// exits. Without SIGTERM, every container stop is a hard kill.
async fn shutdown_signal(shutdown: Arc<watch::Sender<bool>>) {
    let ctrl_c = async {
        if let Err(error) = signal::ctrl_c().await {
            tracing::error!(%error, "failed to listen for ctrl-c");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(error) => tracing::error!(%error, "failed to listen for SIGTERM"),
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => tracing::info!("received ctrl-c, shutting down"),
        () = terminate => tracing::info!("received SIGTERM, shutting down"),
    }

    shutdown.send_replace(true);
}

/// Wait for every socket task to finish, bounded by `realtime.shutdown_grace_secs` (§14).
async fn drain_sockets(mut drained: mpsc::Receiver<()>, grace: Duration) -> SocketDrain {
    match timeout(grace, async { while drained.recv().await.is_some() {} }).await {
        Ok(()) => SocketDrain::Complete,
        Err(_) => SocketDrain::TimedOut {
            still_running: drained.sender_strong_count(),
        },
    }
}

/// How the socket drain ended (§14) — the return type that keeps the process's last log line
/// honest.
#[derive(Debug)]
enum SocketDrain {
    /// Every socket task released its drain sender within the grace, which it does only after
    /// its close frame has been written or has timed out on a peer that was already gone. So
    /// every connection still open when the signal arrived was told `1001 Going Away` as far as
    /// its peer was reachable at all, and the shutdown is clean.
    Complete,
    /// The grace expired first. `still_running` connections are about to be dropped without a
    /// close frame, and their clients will see a `1006` rather than the `1001` the contract
    /// promises (§5). Not an error the process can act on — the grace is the bound, and
    /// exceeding it is what the bound is for — but it is not a clean shutdown and the caller
    /// must not report one.
    TimedOut { still_running: usize },
}

/// Await one long-lived task, and write one ERROR at once if it ended before shutdown was asked
/// for (D112).
///
/// # Errors
/// Returns the task's own join error, a panic or a cancellation, unchanged and never rendered.
async fn watch_loop(
    task: &'static str,
    handle: tokio::task::JoinHandle<()>,
    shutdown: watch::Receiver<bool>,
) -> Result<(), tokio::task::JoinError> {
    let result = handle.await;

    let asked = *shutdown.borrow() || shutdown.has_changed().is_err();
    if !asked {
        let ending = match &result {
            Ok(()) => "returned",
            Err(error) if error.is_panic() => "panicked",
            Err(_) => "cancelled",
        };
        tracing::error!(
            task,
            ending,
            "a background loop ended before shutdown was asked for; the service keeps serving \
             without it until the process restarts. The failure's payload is deliberately not \
             logged"
        );
    }

    result
}

/// Wait for the delivery worker to finish the pass it is in, through its [`watch_loop`],
/// bounded by `worker.shutdown_grace_secs` (background-task-runner technical-spec §10).
async fn stop_worker(
    worker: tokio::task::JoinHandle<Result<(), tokio::task::JoinError>>,
    grace: Duration,
) -> WorkerStop {
    match timeout(grace, worker).await {
        Ok(Ok(Ok(()))) => WorkerStop::Stopped,
        Ok(Ok(Err(_)) | Err(_)) => WorkerStop::Panicked,
        Err(_) => WorkerStop::TimedOut,
    }
}

/// How the delivery worker's shutdown ended (§10) — the second half of the process's last log
/// line, and the reason that line can be honest.
#[derive(Debug, PartialEq, Eq)]
enum WorkerStop {
    /// The loop saw the flag, finished any pass it had begun, and returned inside the grace.
    /// Every message it claimed was settled — delivered, rescheduled or buried — so nothing is
    /// waiting on a lease and nothing will be sent twice on account of this shutdown.
    Stopped,
    /// The grace expired first. The pass in flight is abandoned unrecorded, which costs at most
    /// one duplicate notice after its lease expires and costs no notice at all (§10). Not a
    /// clean shutdown, and the caller must not report one.
    TimedOut,
    /// The task ended without returning. [`Worker::run`] isolates every tick in its own task
    /// and survives a panic there, so this is the loop itself, and delivery stopped for the life
    /// of this process when it ended. If that was before shutdown was asked for, its
    /// [`watch_loop`] logged it at that moment (D112). The value carrying the reason is
    /// deliberately not kept: it is a panic payload, and no log line may hold one.
    Panicked,
}

/// [`watch_loop`]'s line and [`stop_worker`]'s three outcomes through it, over stand-in tasks
/// rather than a real [`Worker`].
#[cfg(test)]
#[path = "../tests/main.rs"]
mod tests;
