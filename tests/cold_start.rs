//! The cold-start rig: the real `locknut` binary, started under the production layering
//! against the test Postgres and Redis and timed from outside the process (spec
//! `2026-09-23-deploy-runbook-and-cold-start-budget`, technical-spec §7 and §8).
//!
//! One `#[test]` runs [`ENV_RUNS`] runs one after another (one when the variable is unset or
//! empty). Each run creates an empty schema, runs `migrate up` as a child, finds a free port,
//! spawns the server, polls `GET /health` and then `GET /health/ready` until each answers 200,
//! sends SIGTERM through the host's `kill`, and then drops the schema and the working directory.
//! Four durations per run, in milliseconds, then minimum / median / maximum and what a process
//! can know about the machine it ran on:
//!
//! ```text
//! COLD_START_RUNS=10 cargo test --release --test cold_start -- --nocapture
//! ```
//!
//! That is the recorded run (`tasks.md` task 6). Under plain `cargo test` the same test runs once
//! in debug, and the block says `debug build — not a recorded run` on a line of its own, because
//! a debug number is not a budget (§16).
//!
//! ## What is asserted, and what is not
//!
//! Asserted, every run: `migrate up` exits 0, the server becomes live, it becomes ready, it
//! exits 0 on SIGTERM, and its last stdout line reports a clean shutdown (criteria 13–15).
//! **No duration is asserted anywhere in this file** (D69, §7). The three 60-second waits are
//! hang guards that stop a run which would otherwise never finish, and their messages say so. The
//! pin (§8) compares configuration and never time.
//!
//! ## Exactly this environment, and why the children do not run in the crate root
//!
//! Both children get `env_clear()` and then only the variables §7 step 4 lists, plus the mail
//! host and sender. Production has had no default for those two since D103 and refuses to boot
//! without them, so the rig sets them to what production inherited when the budget was recorded,
//! `localhost` and `no-reply@example.com`, and what is measured is unchanged. Nothing else is set.
//! That covers what this process would otherwise pass on. `tests/common` has already called
//! `dotenvy::dotenv()` here, so this process's environment holds whatever the developer's `.env`
//! says, and `RUST_LOG` may be set too.
//!
//! `env_clear()` does not cover `main`'s own `dotenvy::dotenv()`. That call looks for `.env` in
//! the child's working directory and then in each parent directory, and loads every variable the
//! child does not already have. From the crate root it would find the developer's `.env` and hand
//! the child any `APP__*` or `RUST_LOG` value it holds, and the timing would then be of that
//! developer's configuration and not the committed one. So each run's children work in a scratch
//! directory under `CARGO_TARGET_TMPDIR`. The directory holds copies of the two committed layers
//! the loader reads relative to the working directory (`config/default.toml` and
//! `config/production.toml`) and an **empty `.env`**. dotenvy stops at the first `.env` it finds,
//! so the empty file ends the search before it reaches the crate root. This is also how the image
//! is laid out: `WORKDIR /app`, `COPY config ./config`, and no `.env`.
//!
//! ## `reqwest` in a synchronous test
//!
//! The rig is synchronous because it spends its time on child processes (`tokio::process` is
//! not enabled, as `tests/worker.rs` notes beside its `migrate status` child). `reqwest::blocking` is compiled in only
//! because the OTLP exporter enables it for the whole tree, and `tests/telemetry_export.rs`'s
//! census keeps it out of `src/`. This test therefore builds the async client in plain
//! `#[test]` code and owns a current-thread tokio runtime (`rt`, `time` and `net` are enabled
//! features). Each probe is one `block_on` of one request. The same runtime runs the admin
//! connection that creates and drops schemas. Pooling is off, so every probe opens a fresh
//! connection as a platform's probe would, and no idle keep-alive connection is still open when
//! SIGTERM is sent. The proxy is off so a developer's `http_proxy` cannot carry a probe to
//! `127.0.0.1` somewhere else.

mod common;

use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TryGetable};
use sea_orm_migration::MigratorTrait;
use tokio::runtime::Runtime;

use locknut::migrations::Migrator;

// === Constants ================================================================

/// How many runs to make. Unset or empty means one run. Set to anything that is not a positive
/// whole number, it is a refusal ([`refuse`]) and never a fallback (criterion 15).
const ENV_RUNS: &str = "COLD_START_RUNS";

/// The spec every refusal and every pin message names.
const SPEC: &str = "2026-09-23-deploy-runbook-and-cold-start-budget";

/// Where that spec lives, so a message points at a folder a reader can open.
const SPEC_FOLDER: &str = ".agent-os/specs/2026-09-23-deploy-runbook-and-cold-start-budget/";

/// The binary under measurement: the one `cargo test` built, in the profile it built.
const BINARY: &str = env!("CARGO_BIN_EXE_locknut");

/// The crate root, where `git` is asked about the commit.
const MANIFEST_DIR: &str = env!("CARGO_MANIFEST_DIR");

/// The two committed layers the production configuration is made of. They are read by the pin
/// through the `config` crate with no environment source, and copied for the children to read.
/// `env!` is expanded at compile time, so these are fixed paths and not environment input.
const COMMITTED_DEFAULTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/config/default.toml");
const COMMITTED_PRODUCTION: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/config/production.toml");

/// Where each run's working directory is made. It is under `target/`, so it is never committed
/// and `cargo clean` removes any debris a killed test run leaves behind.
const SCRATCH_ROOT: &str = concat!(env!("CARGO_TARGET_TMPDIR"), "/cold_start");

/// The layering measured (Q4). `production` unless §18 #2 had forced the flip, which it did not.
const LAYERING: &str = "production";

/// The prefix of every schema this file creates, and its sweep's `LIKE` pattern. It is no
/// other suite's prefix, none of theirs is a prefix of it, and no other suite's sweep pattern
/// matches it.
const SCHEMA_PREFIX: &str = "test_cold_start_";

/// How old a leftover schema has to be before [`drop_stale_schemas`] drops it. One run with
/// every hang guard firing takes about three minutes, so 600 s cannot catch a live run.
const STALE_SCHEMA_SECS: u64 = 600;

/// The hang guard on each of the three waits. **Not a budget.** It only stops a run that would
/// otherwise never finish.
const HANG_GUARD: Duration = Duration::from_secs(60);

/// The gap between probes (§7 step 5 asks for 5–10 ms). `live_ms` and `ready_ms` are therefore
/// late by up to this much plus one request.
const PROBE_INTERVAL: Duration = Duration::from_millis(5);

/// The gap between `try_wait` calls after SIGTERM, so `exit_ms` is late by up to this much.
const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(1);

/// How long one probe request may take. Readiness answers within its own 2 s ceiling
/// (`READINESS_TIMEOUT`), so this only fires on a stuck connection, and the probe after it runs
/// normally.
const PROBE_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// What the server's last line says when both drains finished (`src/main.rs`).
const CLEAN_SHUTDOWN: &str = "shut down cleanly";

/// How the line begins that a background loop writes when it ends before shutdown was asked for
/// (`watch_loop` in `src/main.rs`, D112). A SIGTERM stop must not write it.
const EARLY_END: &str = "a background loop ended before shutdown was asked for";

/// The four durations, in the order they are measured and printed.
const COLUMNS: [&str; 4] = ["migrate_up_ms", "live_ms", "ready_ms", "exit_ms"];

// === The rig (§7) =============================================================

/// The rig as a test: every run migrates, boots, serves both probes and exits cleanly on
/// SIGTERM, under the production layering. The durations are printed and never asserted.
#[test]
fn the_real_binary_migrates_boots_serves_and_exits_cleanly_under_the_production_layering() {
    // arrange: every refusal happens before anything is spawned or created
    let runs = read_run_count();
    let committed = committed_settings();
    // Built here in plain `#[test]` code and outside any runtime, which is §18 #10's claim.
    let client = reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .timeout(PROBE_REQUEST_TIMEOUT)
        .build()
        .expect("reqwest builds a client in a synchronous test (technical-spec §18 #10)");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a current-thread runtime builds with the features this crate enables");
    let admin = runtime.block_on(common::test_connection());
    runtime.block_on(drop_stale_schemas(&admin));
    let rig = Rig {
        runtime: &runtime,
        admin: &admin,
        client: &client,
        redis_url: common::test_redis_url(),
    };

    // act, and assert: each run asserts its own exit statuses, probes and last line
    let measured: Vec<Durations> = (1..=runs).map(|run| rig.one_run(run)).collect();

    // report
    println!(
        "{}",
        render_block(&measured, &Host::read(), &committed, cfg!(debug_assertions))
    );
    // Closed inside the runtime that opened it, not dropped after it.
    let _ = runtime.block_on(admin.close());
}

/// What every run shares: the runtime the probes and the admin connection use, the connection
/// that creates and drops schemas, the probe client, and the cache the server is pointed at.
struct Rig<'a> {
    runtime: &'a Runtime,
    admin: &'a DatabaseConnection,
    client: &'a reqwest::Client,
    redis_url: String,
}

/// One run's four durations.
#[derive(Clone, Copy)]
struct Durations {
    /// `migrate up` against an empty schema, measured around `Command::output()`. It includes
    /// process start, `Settings::load()` and the pool connect, which an operator also waits for.
    migrate_up: Duration,
    /// From T0, just before `spawn()`, to the first 200 from `GET /health`.
    live: Duration,
    /// From T0 to the first 200 from `GET /health/ready`.
    ready: Duration,
    /// From T_sig, just before the `kill` utility is run, until the child has been reaped. It
    /// includes `kill`'s own start-up, so it can only overstate.
    exit: Duration,
}

impl Durations {
    /// The four values in [`COLUMNS`] order.
    fn columns(&self) -> [Duration; 4] {
        [self.migrate_up, self.live, self.ready, self.exit]
    }
}

impl Rig<'_> {
    /// Steps 1–7 of §7, once.
    fn one_run(&self, run: usize) -> Durations {
        // 1. A fresh, empty schema, and a working directory that holds the committed layers and
        //    an empty `.env`.
        let scratch = Scratch::create(self.runtime, self.admin, run);

        // 2. `migrate up`, timed around `output()`.
        let mut migrate = self.child_command(&scratch);
        migrate.args(["migrate", "up"]);
        let started = Instant::now();
        let output = migrate
            .output()
            .unwrap_or_else(|error| panic!("could not start {BINARY}: {error}"));
        let migrate_up = started.elapsed();
        let printed = format!(
            "--- stdout ---\n{}--- stderr ---\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.status.success(),
            "`migrate up` exited with {} against an empty schema under the {LAYERING} layering \
             (run {run}). If the output names a configuration refusal the test cannot satisfy, \
             that is technical-spec §18 #2 proved false and Q4's flip is due:\n{printed}",
            output.status
        );
        // This checks the setup, not the binary. The measurement is of migrating an *empty*
        // schema. If the URL's `search_path` were ignored, `migrate up` would go to `public`,
        // could find it already migrated, exit 0 and time a no-op (§18 #7).
        let applied = scratch.applied_migrations();
        assert_eq!(
            applied,
            Migrator::migrations().len(),
            "`migrate up` exited 0, but this run's schema {} records {applied} applied \
             migrations instead of all {}. The child's connection string did not land in the \
             schema it was given (common::url_into_schema, technical-spec §18 #7), so \
             migrate_up_ms would time something other than an empty schema:\n{printed}",
            scratch.schema,
            Migrator::migrations().len()
        );

        // 3. A free port: bind, read, release. Port 0 cannot be passed through, because
        //    validation refuses it.
        let port = free_port();

        // 4. The server, with T0 taken immediately before `spawn()`.
        let mut command = self.child_command(&scratch);
        command
            .env("APP__SERVER__HOST", "127.0.0.1")
            .env("APP__SERVER__PORT", port.to_string());
        let (mut server, t0) = ServerChild::spawn(command);

        // 5. Liveness, then readiness, both measured from T0.
        let live = self.first_200(&mut server, port, "/health", t0, "live");
        let ready = self.first_200(&mut server, port, "/health/ready", t0, "ready");

        // 6. SIGTERM through the host's `kill` (§7, D82; Q6 if it is missing).
        let t_sig = Instant::now();
        send_sigterm(server.pid());
        let status = server.wait_for_exit(t_sig);
        let exit = t_sig.elapsed();
        server.finish_draining();

        assert!(
            status.success(),
            "the server exited with {status} on SIGTERM (run {run}); a clean shutdown exits 0 \
             (criterion 14):\n{}",
            server.output()
        );
        let last = server.last_stdout_line();
        assert!(
            last.contains(CLEAN_SHUTDOWN),
            "the server exited 0, but its last stdout line is not the clean-shutdown line \
             (criterion 14, run {run}). Last line: {last:?}\n{}",
            server.output()
        );
        let output = server.output();
        assert!(
            !output.contains(EARLY_END),
            "the server logged a background loop as ending before shutdown was asked for, on a \
             SIGTERM stop (background-loop-alerts criterion 6, run {run}):\n{output}"
        );

        // 7. The child has been reaped. Drop the schema and the working directory.
        drop(server);
        scratch.teardown();

        Durations {
            migrate_up,
            live,
            ready,
            exit,
        }
    }

    /// The binary, with `env_clear()`, run from the scratch directory. It gets the variables §7
    /// step 4 lists except the host and port. Only the server needs those, and the port is not
    /// chosen until step 3, after `migrate up` has run. It is given by absolute path, so it needs
    /// no `PATH`.
    ///
    /// The mail host and sender are the two additions to that list. Production has no default
    /// for either and refuses to boot without them (D103), so they are set to the values it
    /// inherited when the budget was recorded. Nothing sets any of the eight pinned settings, the
    /// rest of the SMTP relay, or any other value, so every one of them comes from the committed
    /// layers.
    fn child_command(&self, scratch: &Scratch<'_>) -> Command {
        let mut command = Command::new(BINARY);
        command
            .current_dir(&scratch.dir)
            .env_clear()
            .env("RUN_ENV", LAYERING)
            .env(
                "APP__DATABASE__URL",
                common::url_into_schema(&scratch.schema),
            )
            .env("APP__REDIS__URL", &self.redis_url)
            .env("APP__AUTH__JWT_SECRET", common::TEST_JWT_SECRET)
            .env("APP__UPLOAD__DIRECTORY", scratch.dir.join("uploads"))
            .env("APP__SMTP__HOST", "localhost")
            .env("APP__SMTP__FROM_ADDRESS", "no-reply@example.com");

        command
    }

    /// Polls `path` every [`PROBE_INTERVAL`] until the first 200 and returns the time since
    /// `since`.
    ///
    /// # Panics
    /// Panics with "did not become {state}" when [`HANG_GUARD`] passes first. That is a guard
    /// against a hung run and not a budget. Also panics at once if the child exits while it is
    /// being polled, because a dead server cannot become anything.
    fn first_200(
        &self,
        server: &mut ServerChild,
        port: u16,
        path: &str,
        since: Instant,
        state: &str,
    ) -> Duration {
        let url = format!("http://127.0.0.1:{port}{path}");
        let polling = Instant::now();

        loop {
            let answered = self
                .runtime
                .block_on(async { self.client.get(&url).send().await.map(|r| r.status()) });
            let elapsed = since.elapsed();
            if matches!(answered, Ok(status) if status == reqwest::StatusCode::OK) {
                return elapsed;
            }

            if let Some(status) = server.exited() {
                panic!(
                    "the server exited with {status} before it became {state}. If its output \
                     says the address is in use, another process took port {port} between the \
                     probe bind and the server's bind (technical-spec §16), and rerunning is \
                     the fix. If it names a configuration refusal the test cannot satisfy, that \
                     is §18 #2 proved false:\n{}",
                    server.output()
                );
            }
            if polling.elapsed() >= HANG_GUARD {
                panic!(
                    "did not become {state}: GET {url} has not answered 200 after {} s of \
                     polling. This is a hang guard that stops a run which would never finish. \
                     It is not a start-up budget, and this rig asserts no duration (D69, \
                     technical-spec §7). Last answer: {answered:?}. The child's output so \
                     far:\n{}",
                    HANG_GUARD.as_secs(),
                    server.output()
                );
            }

            std::thread::sleep(PROBE_INTERVAL);
        }
    }
}

/// Sends SIGTERM with the host's `kill` utility (§7 step 6). Using the utility avoids a
/// dependency for one syscall (D82).
///
/// # Panics
/// Panics when `kill` cannot be run or refuses. The message names Q6, because a host without the
/// utility is §18 #1 proved false.
fn send_sigterm(pid: u32) {
    let pid = pid.to_string();
    let sent = Command::new("kill").args(["-TERM", &pid]).status();

    match sent {
        Ok(status) if status.success() => {}
        Ok(status) => panic!("`kill -TERM {pid}` exited with {status}"),
        Err(error) => panic!(
            "the `kill` utility could not be run ({error}). The rig signals with the host's \
             `kill` rather than a dependency (technical-spec §7, D82). A host without one is \
             §18 #1 proved false, which is Q6's flip: infra-agent adds `libc` as a \
             dev-dependency. It is not added here."
        ),
    }
}

/// A port nobody was listening on a moment ago. The race with another process taking it before
/// the child binds is §16's, and the child's own bind error reports it.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap_or_else(|error| panic!("could not bind a probe listener on 127.0.0.1:0: {error}"));

    listener
        .local_addr()
        .unwrap_or_else(|error| panic!("the probe listener has no local address: {error}"))
        .port()
}

// === The server child =========================================================

/// Bytes a drain thread has read from one of the child's pipes.
type Captured = Arc<Mutex<Vec<u8>>>;

/// The spawned server with both pipes drained on threads. **It cannot outlive the test.** Its
/// `Drop` kills and reaps the child if it is still running, so a panic anywhere in a run leaves
/// no server behind.
struct ServerChild {
    child: Child,
    stdout: Captured,
    stderr: Captured,
    drains: Vec<JoinHandle<()>>,
}

impl ServerChild {
    /// Spawns the server with both pipes drained, and returns it with T0, the instant taken
    /// immediately before `spawn()`.
    ///
    /// Both pipes are drained. A child whose pipe fills blocks and looks hung (§16). stdout is
    /// where the subscriber writes, and the last-line assertion reads it. stderr is where
    /// `main`'s error path writes, and a failed boot cannot be diagnosed without it.
    fn spawn(mut command: Command) -> (Self, Instant) {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let t0 = Instant::now();
        let child = command
            .spawn()
            .unwrap_or_else(|error| panic!("could not start {BINARY}: {error}"));

        // Guarded from here on: nothing below can leave an orphan.
        let mut server = Self {
            child,
            stdout: Captured::default(),
            stderr: Captured::default(),
            drains: Vec::with_capacity(2),
        };
        let stdout = server.child.stdout.take().expect("stdout was piped");
        let stderr = server.child.stderr.take().expect("stderr was piped");
        server
            .drains
            .push(drain(stdout, Arc::clone(&server.stdout)));
        server
            .drains
            .push(drain(stderr, Arc::clone(&server.stderr)));

        (server, t0)
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// The exit status, if the child has already exited.
    fn exited(&mut self) -> Option<ExitStatus> {
        self.child
            .try_wait()
            .unwrap_or_else(|error| panic!("could not ask whether the server exited: {error}"))
    }

    /// Waits for the child to exit, polling every [`EXIT_POLL_INTERVAL`].
    ///
    /// # Panics
    /// Panics with "did not exit" when [`HANG_GUARD`] passes after `signalled`. That is a guard
    /// against a hung run and not a termination budget. `Drop` then kills the child.
    fn wait_for_exit(&mut self, signalled: Instant) -> ExitStatus {
        loop {
            if let Some(status) = self.exited() {
                return status;
            }
            if signalled.elapsed() >= HANG_GUARD {
                panic!(
                    "did not exit: the server was still running {} s after SIGTERM. This is a \
                     hang guard that stops a run which would never finish. It is not a \
                     termination budget, and this rig asserts no duration (D69, technical-spec \
                     §7). The child is killed as this test unwinds. Its output so far:\n{}",
                    HANG_GUARD.as_secs(),
                    self.output()
                );
            }

            std::thread::sleep(EXIT_POLL_INTERVAL);
        }
    }

    /// Joins both drain threads. Call it only after the child has exited: each thread ends at
    /// EOF, which arrives once the child's pipes close, and the server starts no processes of
    /// its own that could keep them open.
    fn finish_draining(&mut self) {
        for drain in self.drains.drain(..) {
            let _ = drain.join();
        }
    }

    /// The last non-empty line the child wrote to stdout.
    fn last_stdout_line(&self) -> String {
        let stdout = lossy(&self.stdout);

        stdout
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or_default()
            .to_owned()
    }

    /// Everything captured so far, for a failure message. Quoting it is safe. The run creates
    /// no account and sends nothing, and the server logs a database host but never a connection
    /// string or a key. A boot that failed cannot be diagnosed without this output.
    fn output(&self) -> String {
        format!(
            "--- stdout ---\n{}--- stderr ---\n{}",
            lossy(&self.stdout),
            lossy(&self.stderr)
        )
    }
}

impl Drop for ServerChild {
    fn drop(&mut self) {
        // `try_wait` returns the saved status once the child has been reaped, so a run that
        // ended normally kills nothing here.
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Reads `pipe` to EOF on its own thread, appending every chunk to `into`.
fn drain(mut pipe: impl Read + Send + 'static, into: Captured) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0_u8; 8192];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => into
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend_from_slice(&chunk[..read]),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
    })
}

/// A captured pipe as text. Lossy, because this is only used to print it.
fn lossy(captured: &Captured) -> String {
    String::from_utf8_lossy(&captured.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
}

// === One run's schema and working directory ===================================

/// One run's empty schema and its working directory. Its `Drop` does the same cleanup as
/// [`Scratch::teardown`], best effort, so a panicking run leaves nothing behind. The
/// [`ServerChild`] is declared after this and is dropped first, so the server is gone before
/// its schema is.
struct Scratch<'a> {
    runtime: &'a Runtime,
    admin: &'a DatabaseConnection,
    schema: String,
    dir: PathBuf,
    torn_down: bool,
}

impl<'a> Scratch<'a> {
    /// Creates the schema, then the directory with copies of the two committed layers and an
    /// empty `.env`. The module doc explains why the children run from here and not from the
    /// crate root.
    fn create(runtime: &'a Runtime, admin: &'a DatabaseConnection, run: usize) -> Self {
        let pid = std::process::id();
        // Digits, underscores and the prefix only. Nothing here can hold a quote, so
        // interpolating it below is safe.
        let schema = format!("{SCHEMA_PREFIX}{}_{pid}_{run}", epoch_secs());
        let dir = Path::new(SCRATCH_ROOT).join(format!("{pid}-{run}"));
        // Guarded from here on, so a failure below is still cleaned up.
        let scratch = Self {
            runtime,
            admin,
            schema,
            dir,
            torn_down: false,
        };

        runtime
            .block_on(admin.execute_unprepared(&format!("CREATE SCHEMA \"{}\"", scratch.schema)))
            .unwrap_or_else(|error| panic!("could not create {}: {error}", scratch.schema));

        // A leftover from a killed test run with the same pid would otherwise carry its old
        // upload directory into this one.
        if scratch.dir.exists() {
            std::fs::remove_dir_all(&scratch.dir).unwrap_or_else(|error| {
                panic!("could not clear {}: {error}", scratch.dir.display())
            });
        }
        let config = scratch.dir.join("config");
        std::fs::create_dir_all(&config)
            .unwrap_or_else(|error| panic!("could not create {}: {error}", config.display()));
        for (committed, name) in [
            (COMMITTED_DEFAULTS, "default.toml"),
            (COMMITTED_PRODUCTION, "production.toml"),
        ] {
            std::fs::copy(committed, config.join(name))
                .unwrap_or_else(|error| panic!("could not copy {committed}: {error}"));
        }
        // Empty on purpose: dotenvy stops at the first `.env` it finds, so this one ends the
        // search before it reaches the developer's.
        std::fs::write(scratch.dir.join(".env"), "").unwrap_or_else(|error| {
            panic!(
                "could not write the empty .env in {}: {error}",
                scratch.dir.display()
            )
        });

        scratch
    }

    /// How many migrations this run's schema records as applied.
    ///
    /// # Panics
    /// Panics naming §18 #7 if the schema has no bookkeeping table at all, which is where
    /// `migrate up` leaves things if it went somewhere else.
    fn applied_migrations(&self) -> usize {
        let statement = Statement::from_string(
            DatabaseBackend::Postgres,
            format!(
                "SELECT count(*) AS applied FROM \"{}\".\"seaql_migrations\"",
                self.schema
            ),
        );
        let row = self
            .runtime
            .block_on(self.admin.query_one_raw(statement))
            .unwrap_or_else(|error| {
                panic!(
                    "{} has no readable seaql_migrations after `migrate up` exited 0: {error}. \
                     The child's connection string did not land in this schema \
                     (common::url_into_schema, technical-spec §18 #7).",
                    self.schema
                )
            })
            .expect("count(*) always returns a row");
        let applied = i64::try_get(&row, "", "applied").expect("count(*) is a bigint");

        usize::try_from(applied).expect("a count is never negative")
    }

    /// Drops the schema and the directory, and fails if either cannot be dropped.
    fn teardown(mut self) {
        self.torn_down = true;

        self.runtime
            .block_on(
                self.admin
                    .execute_unprepared(&format!("DROP SCHEMA \"{}\" CASCADE", self.schema)),
            )
            .unwrap_or_else(|error| panic!("could not drop {}: {error}", self.schema));
        std::fs::remove_dir_all(&self.dir)
            .unwrap_or_else(|error| panic!("could not remove {}: {error}", self.dir.display()));
    }
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        if self.torn_down {
            return;
        }

        let _ = self
            .runtime
            .block_on(self.admin.execute_unprepared(&format!(
                "DROP SCHEMA IF EXISTS \"{}\" CASCADE",
                self.schema
            )));
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Drops leftover `test_cold_start_…` schemas older than [`STALE_SCHEMA_SECS`]. These come from
/// a test process killed hard enough that no `Drop` ran. The `\_` escapes are needed because an
/// unescaped `_` in `LIKE` matches any character.
async fn drop_stale_schemas(conn: &DatabaseConnection) {
    let listing = Statement::from_string(
        DatabaseBackend::Postgres,
        r"SELECT nspname FROM pg_namespace WHERE nspname LIKE 'test\_cold\_start\_%'",
    );
    let Ok(rows) = conn.query_all_raw(listing).await else {
        return;
    };

    let now = epoch_secs();
    for row in rows {
        let Ok(name) = row.try_get::<String>("", "nspname") else {
            continue;
        };
        // This name came back from the database, so check it before interpolating it.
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

fn epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

// === The run count (criterion 15) =============================================

/// [`ENV_RUNS`] read from the environment, refusing on anything that is not a positive whole
/// number. Only the rig calls this. The unit tests call [`run_count`] and
/// [`resolve_run_count`] with strings, so no test changes the process environment.
fn read_run_count() -> usize {
    let raw = match std::env::var(ENV_RUNS) {
        Ok(raw) => Some(raw),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(raw)) => {
            refuse(&format!("{ENV_RUNS} is set to {raw:?}, which is not text."))
        }
    };

    resolve_run_count(raw.as_deref())
}

/// [`run_count`], or the refusal.
fn resolve_run_count(raw: Option<&str>) -> usize {
    run_count(raw).unwrap_or_else(|detail| refuse(&detail))
}

/// How many runs `raw` asks for. Absent or exactly empty is one run (criterion 15, §13).
///
/// # Errors
/// Returns the refusal's detail, naming [`ENV_RUNS`] and quoting the value, for anything else
/// that is not a positive whole number. That includes zero, which would measure nothing, and a
/// value that is only whitespace, which is set but holds no number.
fn run_count(raw: Option<&str>) -> Result<usize, String> {
    let Some(raw) = raw else {
        return Ok(1);
    };
    if raw.is_empty() {
        return Ok(1);
    }

    match raw.trim().parse::<usize>() {
        Ok(0) => Err(format!(
            "{ENV_RUNS} is set to {raw:?}, and zero runs would measure nothing."
        )),
        Ok(runs) => Ok(runs),
        Err(error) => Err(format!(
            "{ENV_RUNS} is set to {raw:?}, which is not a whole number of runs ({error})."
        )),
    }
}

/// Stops the rig before anything is spawned, saying which variable was wrong.
///
/// **Never a fallback.** If a mistyped recorded run quietly became one debug-sized run, its
/// output could be pasted as a record. That is why this returns `!` and not a default.
///
/// # Panics
/// Always.
fn refuse(detail: &str) -> ! {
    panic!(
        "the cold-start rig refuses to start: {detail}\n\
         No schema was created and no process was spawned. One run is what happens when \
         {ENV_RUNS} is unset or empty, and never what happens when it is set to something this \
         rig will not run (spec {SPEC}, criterion 15)."
    );
}

// === The print block (§7) =====================================================

/// What a process can know about the machine it ran on. The recorder adds the date and the
/// machine's name by hand.
struct Host {
    /// `std::thread::available_parallelism()`, or `unknown`.
    parallelism: String,
    /// The `MemTotal` line of `/proc/meminfo`, or `unknown`.
    mem_total: String,
    /// `git rev-parse --short HEAD` and whether `git status --porcelain` is empty, or `unknown`.
    commit: String,
    /// `rustc --version` in the crate root, so under `rust-toolchain.toml`, or `unknown`. §8's
    /// record names the toolchain, and §7's list does not, so it is printed here and not typed
    /// in by hand.
    toolchain: String,
}

impl Host {
    fn read() -> Self {
        let parallelism = std::thread::available_parallelism()
            .map_or_else(|_| "unknown".to_owned(), |cores| cores.to_string());
        let mem_total = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|meminfo| {
                meminfo
                    .lines()
                    .find_map(|line| line.strip_prefix("MemTotal:"))
                    .map(|value| value.trim().to_owned())
            })
            .unwrap_or_else(|| "unknown".to_owned());
        let commit = match (
            in_crate_root("git", &["rev-parse", "--short", "HEAD"]),
            in_crate_root("git", &["status", "--porcelain"]),
        ) {
            (Some(head), Some(status)) => {
                let tree = if status.trim().is_empty() {
                    "clean"
                } else {
                    "dirty"
                };
                format!("{} ({tree})", head.trim())
            }
            _ => "unknown".to_owned(),
        };
        let toolchain = in_crate_root("rustc", &["--version"])
            .map_or_else(|| "unknown".to_owned(), |version| version.trim().to_owned());

        Self {
            parallelism,
            mem_total,
            commit,
            toolchain,
        }
    }
}

/// `<program> <args>` in the crate root, as text, or `None` when it is absent or fails.
fn in_crate_root(program: &str, args: &[&str]) -> Option<String> {
    Command::new(program)
        .args(args)
        .current_dir(MANIFEST_DIR)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The block §7 asks for, the thing a recorder pastes. Every line comes from the run, apart from
/// the date and the machine's name.
fn render_block(
    runs: &[Durations],
    host: &Host,
    committed: &Measured,
    debug_build: bool,
) -> String {
    let profile = if debug_build { "debug" } else { "release" };
    let plural = if runs.len() == 1 { "" } else { "s" };
    let mut block = format!(
        "\ncold start · {LAYERING} layering · {} run{plural} · {profile} build\n",
        runs.len()
    );
    if debug_build {
        block.push_str("debug build — not a recorded run\n");
    }

    block.push_str(&format!(
        "\n{:<8}{:>15}{:>10}{:>10}{:>10}\n",
        "run", COLUMNS[0], COLUMNS[1], COLUMNS[2], COLUMNS[3]
    ));
    for (index, run) in runs.iter().enumerate() {
        let [migrate_up, live, ready, exit] = run.columns().map(millis);
        block.push_str(&format!(
            "{:<8}{migrate_up:>15}{live:>10}{ready:>10}{exit:>10}\n",
            index + 1
        ));
    }
    let spreads: Vec<Spread> = (0..COLUMNS.len())
        .map(|column| spread(runs.iter().map(|run| run.columns()[column]).collect()))
        .collect();
    for (label, pick) in [
        ("min", Spread::min as fn(&Spread) -> Duration),
        ("median", Spread::median),
        ("max", Spread::max),
    ] {
        let [migrate_up, live, ready, exit] =
            [0, 1, 2, 3].map(|column| millis(pick(&spreads[column])));
        block.push_str(&format!(
            "{label:<8}{migrate_up:>15}{live:>10}{ready:>10}{exit:>10}\n"
        ));
    }

    block.push_str(&format!(
        "\nprofile                {profile}\n\
         layering               {LAYERING}: config/default.toml, then config/{LAYERING}.toml, \
         then the environment below\n\
         child environment      RUN_ENV, APP__DATABASE__URL, APP__REDIS__URL, \
         APP__AUTH__JWT_SECRET, APP__UPLOAD__DIRECTORY, APP__SMTP__HOST, \
         APP__SMTP__FROM_ADDRESS; the server also APP__SERVER__HOST and APP__SERVER__PORT. \
         Nothing else: env_clear(), and a working directory holding copies of the two layers \
         and an empty .env\n\
         available_parallelism  {}\n\
         MemTotal               {}\n\
         commit                 {}\n\
         toolchain              {}\n\
         pinned settings        {}\n\
         resolution             live_ms and ready_ms are first 200s under a {} ms probe \
         interval; exit_ms is under a {} ms wait poll and includes the kill utility's own start\n\
         recorder adds          the date and the machine's name\n",
        host.parallelism,
        host.mem_total,
        host.commit,
        host.toolchain,
        settings_line(committed),
        PROBE_INTERVAL.as_millis(),
        EXIT_POLL_INTERVAL.as_millis(),
    ));

    block
}

/// A duration in whole milliseconds, rounded to nearest.
fn millis(duration: Duration) -> u128 {
    (duration.as_micros() + 500) / 1000
}

/// One column's minimum, median and maximum.
struct Spread {
    min: Duration,
    median: Duration,
    max: Duration,
}

impl Spread {
    fn min(&self) -> Duration {
        self.min
    }
    fn median(&self) -> Duration {
        self.median
    }
    fn max(&self) -> Duration {
        self.max
    }
}

/// The spread of one column. For an even count the median is the mean of the two middle values.
///
/// # Panics
/// Panics on an empty column. [`run_count`] never allows zero runs, so this cannot happen.
fn spread(mut values: Vec<Duration>) -> Spread {
    values.sort_unstable();
    let count = values.len();
    assert!(count > 0, "a spread of no runs; run_count refuses zero");
    let middle = count / 2;
    let median = if count % 2 == 1 {
        values[middle]
    } else {
        (values[middle - 1] + values[middle]) / 2
    };

    Spread {
        min: values[0],
        median,
        max: values[count - 1],
    }
}

// === The pin (§8, criterion 16) ================================================

/// Whether a cold-start budget has been published, and when its configuration was last read
/// against the committed files.
///
/// **The variant keeps the pin honest.** Until a run is recorded, nothing exists for the
/// committed files to be pinned *to*. Eight constants holding today's values and compared with
/// today's values would pass forever and look like a working pin. This type keeps that from
/// being read as a measurement, and it makes task 7's edit a change of **state** rather than a
/// change of comment.
enum PinRecord {
    /// No cold-start run has been recorded (`tasks.md` tasks 6 and 7). The eight constants are
    /// what this rig was written against, not a measurement. Nothing is pinned to them:
    /// [`pin_verdict`] returns nothing, and the test prints the comparison instead of asserting
    /// it.
    NotYetRecorded,

    /// A budget is published in the three homes D70 names, and the eight constants are the
    /// configuration it is a statement about.
    Published {
        /// `YYYY-MM-DD`, as the run's handoff and the amendment date it.
        date: &'static str,
        /// The commit the print block named.
        commit: &'static str,
    },
}

/// The published cold-start budget, and therefore whether the eight below are pinned to
/// anything. Stamped in task 7 with the run task 6 recorded on 2026-09-23 at commit `d0b225d`
/// of the pre-release history (clean tree). The eight below were checked against that commit's
/// `config/` before stamping, so they are the configuration that run measured.
const PIN: PinRecord = PinRecord::Published {
    date: "2026-09-23",
    commit: "d0b225d",
};

/// `database.connect_timeout_secs` (`config/default.toml:49`, not overridden in production).
/// With the eager pool, it bounds `migrate_up_ms` and `live_ms`.
const RECORDED_DATABASE_CONNECT_TIMEOUT_SECS: u64 = 5;

/// `database.min_connections` (`config/default.toml:48`), the eager minimum opened before bind.
const RECORDED_DATABASE_MIN_CONNECTIONS: u64 = 1;

/// `redis.connect_timeout_secs` (`config/production.toml:21`). It bounds `live_ms` when the
/// store is slow, because the one connect attempt happens before bind.
const RECORDED_REDIS_CONNECT_TIMEOUT_SECS: u64 = 5;

/// `auth.argon2_memory_kib` (`config/production.toml:109`). With the two costs below it sets the
/// warm-up hash in `AuthService::new`, the one CPU-bound step on the boot path.
const RECORDED_ARGON2_MEMORY_KIB: u64 = 19456;

/// `auth.argon2_iterations` (`config/production.toml:110`).
const RECORDED_ARGON2_ITERATIONS: u64 = 2;

/// `auth.argon2_parallelism` (`config/production.toml:111`).
const RECORDED_ARGON2_PARALLELISM: u64 = 1;

/// `realtime.shutdown_grace_secs` (`config/production.toml:184`). It bounds the socket drain,
/// one half of `exit_ms`.
const RECORDED_REALTIME_SHUTDOWN_GRACE_SECS: u64 = 5;

/// `worker.shutdown_grace_secs` (`config/production.toml:230`). It bounds the worker stop, the
/// other half of `exit_ms`.
const RECORDED_WORKER_SHUTDOWN_GRACE_SECS: u64 = 5;

/// One pinned setting: the dotted key the `config` crate is asked for, the constant that
/// records it, and that constant's value.
struct Pinned {
    key: &'static str,
    constant: &'static str,
    recorded: u64,
}

/// The eight in one order. Reading, comparing, printing and stamping all go through this one
/// table, so a key cannot be spelled two ways.
const PINNED: [Pinned; 8] = [
    Pinned {
        key: "database.connect_timeout_secs",
        constant: "RECORDED_DATABASE_CONNECT_TIMEOUT_SECS",
        recorded: RECORDED_DATABASE_CONNECT_TIMEOUT_SECS,
    },
    Pinned {
        key: "database.min_connections",
        constant: "RECORDED_DATABASE_MIN_CONNECTIONS",
        recorded: RECORDED_DATABASE_MIN_CONNECTIONS,
    },
    Pinned {
        key: "redis.connect_timeout_secs",
        constant: "RECORDED_REDIS_CONNECT_TIMEOUT_SECS",
        recorded: RECORDED_REDIS_CONNECT_TIMEOUT_SECS,
    },
    Pinned {
        key: "auth.argon2_memory_kib",
        constant: "RECORDED_ARGON2_MEMORY_KIB",
        recorded: RECORDED_ARGON2_MEMORY_KIB,
    },
    Pinned {
        key: "auth.argon2_iterations",
        constant: "RECORDED_ARGON2_ITERATIONS",
        recorded: RECORDED_ARGON2_ITERATIONS,
    },
    Pinned {
        key: "auth.argon2_parallelism",
        constant: "RECORDED_ARGON2_PARALLELISM",
        recorded: RECORDED_ARGON2_PARALLELISM,
    },
    Pinned {
        key: "realtime.shutdown_grace_secs",
        constant: "RECORDED_REALTIME_SHUTDOWN_GRACE_SECS",
        recorded: RECORDED_REALTIME_SHUTDOWN_GRACE_SECS,
    },
    Pinned {
        key: "worker.shutdown_grace_secs",
        constant: "RECORDED_WORKER_SHUTDOWN_GRACE_SECS",
        recorded: RECORDED_WORKER_SHUTDOWN_GRACE_SECS,
    },
];

/// What the committed files give for each of [`PINNED`], in [`PINNED`]'s order.
struct Measured {
    committed: [u64; 8],
}

/// Reads [`Measured`] from `config/default.toml` layered with `config/production.toml`.
///
/// Files only, and **no environment source**. `Settings::load()` is never called, because it
/// reads `APP__*` from the process environment, and in a test process that is the developer's
/// `.env` (the rule in `tests/realtime_load.rs`'s module doc, extended to the production layer
/// because the values measured are the production ones).
///
/// # Panics
/// Panics naming the key when a file cannot be read or a key is missing or not a count. Each of
/// these means the setup is broken, not that something was found.
fn committed_settings() -> Measured {
    let layered = config::Config::builder()
        .add_source(config::File::new(
            COMMITTED_DEFAULTS,
            config::FileFormat::Toml,
        ))
        .add_source(config::File::new(
            COMMITTED_PRODUCTION,
            config::FileFormat::Toml,
        ))
        .build()
        .unwrap_or_else(|error| {
            panic!("could not layer {COMMITTED_DEFAULTS} with {COMMITTED_PRODUCTION}: {error}")
        });

    Measured {
        committed: PINNED.map(|pinned| {
            let value = layered.get_int(pinned.key).unwrap_or_else(|error| {
                panic!(
                    "the committed layers have no integer at {}: {error}",
                    pinned.key
                )
            });
            u64::try_from(value)
                .unwrap_or_else(|_| panic!("{} is {value}, which is not a count", pinned.key))
        }),
    }
}

/// The eight as `key=value`, on one line, as the record quotes them.
fn settings_line(committed: &Measured) -> String {
    PINNED
        .iter()
        .zip(committed.committed)
        .map(|(pinned, value)| format!("{}={value}", pinned.key))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// One of the eight, as the record has it and as the committed files have it now.
struct Drift {
    key: &'static str,
    recorded: u64,
    committed: u64,
}

/// Every one of the eight whose committed value is not its recorded one.
fn drift_from_the_record(committed: &Measured) -> Vec<Drift> {
    PINNED
        .iter()
        .zip(committed.committed)
        .filter(|(pinned, committed)| pinned.recorded != *committed)
        .map(|(pinned, committed)| Drift {
            key: pinned.key,
            recorded: pinned.recorded,
            committed,
        })
        .collect()
}

/// The failure text, or `None` when there is nothing to fail about.
///
/// Two different states give `None`. Either no budget is published, so nothing is pinned, or a
/// budget is published and the committed files still match it. Only the second is a passing
/// pin. The first is a dormant pin, and the caller prints that fact so a green test is not read
/// as the second.
fn pin_verdict(record: &PinRecord, drifts: &[Drift]) -> Option<String> {
    let PinRecord::Published { date, commit } = record else {
        return None;
    };
    if drifts.is_empty() {
        return None;
    }

    // Written for someone who has never seen this test and has just changed one line of
    // configuration.
    let moved = if drifts.len() == 1 {
        "One of the eight has moved since".to_owned()
    } else {
        format!("{} of the eight have moved since", drifts.len())
    };
    let mut message = format!(
        "config/default.toml layered with config/production.toml is no longer the configuration \
         the published cold-start budget was measured on (spec {SPEC}, criterion 16).\n\
         \n\
         If you have not met this before: this repository publishes a cold-start budget. It is \
         how long the release binary takes to apply every migration to an empty database, to \
         answer GET /health, to answer GET /health/ready, and to exit on SIGTERM. It is in \
         README.md under \"The cold-start budget\", beside the roadmap tick, and in full in the \
         dated record in {SPEC_FOLDER}technical-spec.md, and a platform's start-up allowance \
         and termination grace are derived from it. Those numbers are a statement about a \
         configuration. The eight settings they depend on were last read against the committed \
         files on {date}, at commit {commit}. {moved}, so the published budget now describes a \
         configuration nobody deploys.\n\n"
    );
    for Drift {
        key,
        recorded,
        committed,
    } in drifts
    {
        message.push_str(&format!(
            "  {key}: the published budget was measured with {recorded}; the committed files \
             now give {committed}\n"
        ));
    }

    let predates = match drifts {
        [only] => format!(
            "{} moving from {} to {}",
            only.key, only.recorded, only.committed
        ),
        _ => "the moves listed above".to_owned(),
    };
    message.push_str(&format!(
        "\nTwo ways out, and this test does not know which is right:\n\
         \n\
         \x20 1. Re-measure and re-stamp. Record a new run on the configuration the files now \
         give,\n\
         \n\
         \x20        {ENV_RUNS}=10 cargo test --release --test cold_start -- --nocapture\n\
         \n\
         \x20    as {SPEC_FOLDER}tasks.md task 6 describes. Then stamp PIN and the eight \
         RECORDED_* constants in tests/cold_start.rs with that run's date, commit and values \
         (task 7). This test compares nothing while {ENV_RUNS} is set, so it never blocks that \
         run.\n\
         \n\
         \x20 2. Or re-word the published statement. Keep the published numbers and correct \
         what is published (README.md's \"The cold-start budget\", the roadmap annotation beside \
         the tick, and a dated amendment in {SPEC_FOLDER}technical-spec.md) to say they predate \
         {predates}. Then reset PIN in tests/cold_start.rs to PinRecord::NotYetRecorded, and \
         this comparison goes back to being a printed note until a run is recorded again.\n"
    ));

    Some(message)
}

/// Whether this is a run someone asked to record, in which case the pin compares nothing.
/// Re-measuring is one of the two ways out of a drift, and an instrument that blocked its own
/// fix would be worse than none (the load rig's rule, `tests/realtime_load.rs`).
fn recording_run() -> bool {
    std::env::var_os(ENV_RUNS).is_some_and(|runs| !runs.is_empty())
}

/// What the pin prints while no run has been recorded. It is printed and not asserted: with
/// no published budget, a drift is information for task 7 and not a failure.
fn pin_dormant_note(committed: &Measured, drifts: &[Drift]) -> String {
    let mut note = format!(
        "the cold-start pin in tests/cold_start.rs is dormant: nothing is pinned yet. No run \
         has been recorded (spec {SPEC}, {SPEC_FOLDER}tasks.md tasks 6 and 7), so the eight \
         RECORDED_* constants are what this rig was written against, not a measurement. \
         Changing any of them in config/ fails nothing until task 7 stamps PIN.\n"
    );

    if drifts.is_empty() {
        note.push_str(
            "config/default.toml layered with config/production.toml still gives every one of \
             them.\n",
        );
    } else {
        note.push_str(
            "These have moved since the rig was written. That is not a failure, but a recorder \
             should know it:\n",
        );
        for Drift {
            key,
            recorded,
            committed,
        } in drifts
        {
            note.push_str(&format!(
                "  {key}: the rig was written against {recorded}; the committed files now give \
                 {committed}\n"
            ));
        }
    }

    note.push_str(&format!(
        "Task 7 stamps what the recorded run actually ran under. As of this file, that is:\n{}",
        pin_stamp(committed)
    ));

    note
}

/// The stamp as task 7 pastes it, generated from what was just read, so the values offered are
/// the ones the run used.
fn pin_stamp(committed: &Measured) -> String {
    let mut stamp = "\n    const PIN: PinRecord = PinRecord::Published {\n\
         \x20       date: \"YYYY-MM-DD\",\n\
         \x20       commit: \"<the print block's commit>\",\n\
         \x20   };\n"
        .to_owned();
    for (pinned, value) in PINNED.iter().zip(committed.committed) {
        stamp.push_str(&format!("    const {}: u64 = {value};\n", pinned.constant));
    }

    stamp
}

/// Fails the ordinary suite, naming this spec, when the committed production layering is no
/// longer the configuration the published budget was measured on (criterion 16). It needs no
/// database, no server and no runtime.
///
/// It compares nothing during a recording run ([`recording_run`]), and while the pin is dormant
/// it prints the comparison instead of asserting it. A dormant pin that failed would amount to
/// asserting that nobody may edit `config/`.
#[test]
fn the_committed_production_layering_is_still_the_one_the_cold_start_budget_was_measured_on() {
    // arrange
    let committed = committed_settings();

    if recording_run() {
        println!(
            "the cold-start pin compares nothing: {ENV_RUNS} is set, and re-measuring is one of \
             the two ways out of a drift, so a recorded run is never blocked by it (spec {SPEC}, \
             criterion 16). If this run is recorded ({SPEC_FOLDER}tasks.md task 6; a debug build \
             is not a record), stamp the pin with the date, the commit the block printed, and \
             these eight:\n{}",
            pin_stamp(&committed)
        );
        return;
    }

    // act
    let drifts = drift_from_the_record(&committed);

    // assert
    if let Some(failure) = pin_verdict(&PIN, &drifts) {
        panic!("{failure}");
    }
    if matches!(PIN, PinRecord::NotYetRecorded) {
        println!("{}", pin_dormant_note(&committed, &drifts));
    }
}

// === Unit tests: the pin ======================================================

/// A drift the committed tree cannot produce, for exercising the verdict.
fn one_drift() -> Vec<Drift> {
    vec![Drift {
        key: "redis.connect_timeout_secs",
        recorded: 5,
        committed: 3,
    }]
}

/// The eight as the record has them, so the notes have something to print.
fn as_recorded() -> Measured {
    Measured {
        committed: PINNED.map(|pinned| pinned.recorded),
    }
}

#[test]
fn a_dormant_pin_passes_and_says_nothing_is_pinned_yet() {
    // arrange
    let drifts = one_drift();

    // act
    let verdict = pin_verdict(&PinRecord::NotYetRecorded, &drifts);
    let note = pin_dormant_note(&as_recorded(), &drifts);

    // assert
    assert!(
        verdict.is_none(),
        "the pin bites with no budget published, so every edit to config/ would fail a test \
         about a number that does not exist: {verdict:?}"
    );
    assert!(
        note.contains("nothing is pinned yet"),
        "a green dormant pin does not say that it pins nothing, so it reads as a passing one: \
         {note}"
    );
}

#[test]
fn a_published_pin_with_one_drifted_setting_fails_naming_it_both_values_the_folder_and_both_ways_out()
 {
    // arrange
    let published = PinRecord::Published {
        date: "2026-09-25",
        commit: "1a2b3c4",
    };
    let drifts = one_drift();

    // act
    let failure = pin_verdict(&published, &drifts)
        .expect("a published budget with a moved setting is a failure");

    // assert: the setting, both values, and the record they were last read against
    assert!(
        failure.contains("redis.connect_timeout_secs"),
        "the message does not name the setting that moved: {failure}"
    );
    assert!(
        failure.contains("measured with 5;") && failure.contains("now give 3"),
        "the message does not give both the recorded and the committed value: {failure}"
    );
    assert!(
        failure.contains("2026-09-25") && failure.contains("1a2b3c4"),
        "the message does not date the statement it defends: {failure}"
    );
    // The folder, so the failure leads somewhere.
    assert!(
        failure.contains(SPEC_FOLDER),
        "a failure about config/ that does not name the spec folder is a puzzle: {failure}"
    );
    // Both ways out.
    assert!(
        failure.contains("Re-measure and re-stamp")
            && failure.contains("COLD_START_RUNS=10 cargo test --release --test cold_start"),
        "the message does not say how to re-measure and re-stamp: {failure}"
    );
    assert!(
        failure.contains("re-word the published statement")
            && failure.contains("reset PIN")
            && failure.contains("PinRecord::NotYetRecorded"),
        "the message offers only the re-measuring way out: {failure}"
    );
}

#[test]
fn a_published_pin_on_an_unmoved_configuration_passes() {
    // arrange
    let published = PinRecord::Published {
        date: "2026-09-25",
        commit: "1a2b3c4",
    };

    // act
    let verdict = pin_verdict(&published, &drift_from_the_record(&as_recorded()));

    // assert
    assert!(
        verdict.is_none(),
        "the pin fails on a configuration that has not moved: {verdict:?}"
    );
}

// === Unit tests: the run count ================================================

#[test]
fn an_absent_run_count_is_one_run() {
    assert_eq!(run_count(None), Ok(1));
}

#[test]
fn an_empty_run_count_is_one_run() {
    assert_eq!(run_count(Some("")), Ok(1));
}

#[test]
fn a_whole_number_is_that_many_runs() {
    assert_eq!(run_count(Some("3")), Ok(3));
    assert_eq!(run_count(Some(" 10 ")), Ok(10));
}

#[test]
fn a_run_count_that_does_not_parse_is_refused_naming_the_variable_and_the_value() {
    // act
    let refused = run_count(Some("x")).expect_err("\"x\" is not a number of runs");

    // assert
    assert!(
        refused.contains("COLD_START_RUNS") && refused.contains("\"x\""),
        "the refusal must name the variable and show the value: {refused}"
    );
}

#[test]
fn zero_runs_and_whitespace_are_refused_rather_than_run_once() {
    for raw in ["0", "  ", "-1", "3.5"] {
        assert!(
            run_count(Some(raw)).is_err(),
            "{raw:?} was accepted as a run count, but a set value that is not a positive whole \
             number is a refusal"
        );
    }
}

#[test]
#[should_panic(expected = "the cold-start rig refuses to start: COLD_START_RUNS is set to \"x\"")]
fn the_refusal_stops_the_rig_rather_than_falling_back_to_one_run() {
    resolve_run_count(Some("x"));
}

// === Unit tests: the print block ==============================================

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

fn a_run(value: u64) -> Durations {
    Durations {
        migrate_up: ms(value),
        live: ms(value),
        ready: ms(value),
        exit: ms(value),
    }
}

fn a_host() -> Host {
    Host {
        parallelism: "8".to_owned(),
        mem_total: "16000000 kB".to_owned(),
        commit: "1a2b3c4 (clean)".to_owned(),
        toolchain: "rustc 1.95.0 (59807616e 2026-04-14)".to_owned(),
    }
}

#[test]
fn the_median_of_an_odd_count_is_the_middle_value() {
    let measured = spread(vec![ms(30), ms(10), ms(20)]);

    assert_eq!(
        (measured.min, measured.median, measured.max),
        (ms(10), ms(20), ms(30))
    );
}

#[test]
fn the_median_of_an_even_count_is_the_mean_of_the_middle_two() {
    let measured = spread(vec![ms(40), ms(10), ms(30), ms(20)]);

    assert_eq!(measured.median, ms(25));
}

#[test]
fn a_debug_build_says_it_is_not_a_recorded_run_on_its_own_line() {
    // act
    let block = render_block(&[a_run(5)], &a_host(), &as_recorded(), true);

    // assert
    assert!(
        block
            .lines()
            .any(|line| line == "debug build — not a recorded run"),
        "a debug block does not carry the label on a line of its own, so a debug number can be \
         quoted as a budget (§16):\n{block}"
    );
}

#[test]
fn a_release_build_names_its_profile_and_carries_no_debug_label() {
    // act
    let block = render_block(&[a_run(5), a_run(7)], &a_host(), &as_recorded(), false);

    // assert
    assert!(
        block.lines().next().is_some_and(str::is_empty)
            && block
                .lines()
                .nth(1)
                .is_some_and(|first| first.contains("production layering")
                    && first.contains("2 runs")
                    && first.contains("release build")),
        "the block's first line does not name the layering, the run count and the profile:\n{block}"
    );
    assert!(
        !block.contains("not a recorded run"),
        "a release block carries the debug label:\n{block}"
    );
}

#[test]
fn the_block_prints_every_run_and_the_spread_of_each_duration() {
    // act
    let block = render_block(
        &[a_run(10), a_run(30), a_run(20)],
        &a_host(),
        &as_recorded(),
        false,
    );

    // assert
    for expected in [
        "migrate_up_ms",
        "live_ms",
        "ready_ms",
        "exit_ms",
        "min",
        "median",
        "max",
        "available_parallelism  8",
        "MemTotal               16000000 kB",
        "commit                 1a2b3c4 (clean)",
        "toolchain              rustc 1.95.0",
        "database.connect_timeout_secs=5",
        "worker.shutdown_grace_secs=5",
    ] {
        assert!(
            block.contains(expected),
            "the block is missing {expected:?}:\n{block}"
        );
    }
    let runs = block
        .lines()
        .filter(|line| {
            line.split_whitespace()
                .next()
                .is_some_and(|first| first.parse::<usize>().is_ok())
        })
        .count();
    assert_eq!(runs, 3, "one line per run:\n{block}");
}
