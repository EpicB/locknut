use std::io;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use tokio::sync::oneshot;
use tokio::task::{JoinError, JoinHandle};
use tracing::Level;
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::fmt::MakeWriter;

use super::*;

/// Short enough that the suite does not wait on it, long enough that a busy CI runner does
/// not trip the bound by scheduling alone.
const TEST_GRACE: Duration = Duration::from_millis(200);

/// A grace no shutdown would use, for the tests whose subject is the classification rather
/// than the clock.
const AMPLE_GRACE: Duration = Duration::from_secs(30);

/// How [`watch_loop`]'s line begins (background-loop-alerts criterion 1).
const EARLY_END: &str = "a background loop ended before shutdown was asked for";

/// The payload of every panic [`watch_loop`]'s tests provoke, which no captured line may hold.
const PANIC_SENTINEL: &str = "loop-panic-sentinel-5e9b";

/// A `tracing` writer that keeps what is written instead of printing it, as
/// `tests/services/general/rate_limit.rs` does, because this file is compiled into the binary
/// and cannot reach the library's test helpers.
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

/// Capture every WARN and above written on this thread, without colour, until the guard drops;
/// on `#[tokio::test]`'s one thread that includes every task the test spawns.
fn capture_logs() -> (CapturedLogs, DefaultGuard) {
    let logs = CapturedLogs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_max_level(Level::WARN)
        .with_ansi(false)
        .finish();

    (logs, tracing::subscriber::set_default(subscriber))
}

/// Spawn `stand_in` as the delivery worker behind its watcher, over a channel whose flag is set
/// and whose sender is already gone, so the watcher hands the ending on and writes no line. Both
/// halves hold, so that losing either half of [`watch_loop`]'s condition still keeps these tests
/// off the line: reached first on a thread with no capture, its callsite can cache an interest of
/// "never", and silence it for a test that does capture.
fn spawn_watched_after_shutdown(
    stand_in: impl Future<Output = ()> + Send + 'static,
) -> JoinHandle<Result<(), JoinError>> {
    tokio::spawn(watch_loop(
        "delivery_worker",
        tokio::spawn(stand_in),
        watch::channel(true).1,
    ))
}

/// The one captured line that holds [`EARLY_END`], which must be an ERROR; the test fails
/// unless there is exactly one.
#[track_caller]
fn the_early_end_line(logged: &str) -> &str {
    let lines: Vec<&str> = logged
        .lines()
        .filter(|line| line.contains(EARLY_END))
        .collect();
    let [line] = lines[..] else {
        panic!(
            "exactly one captured line holds the early-end phrase, not {}:\n{logged}",
            lines.len()
        );
    };
    assert!(
        line.contains("ERROR"),
        "the early-end line is an ERROR: {line}"
    );

    line
}

/// A worker that ends inside its grace is `Stopped`, which is the only outcome that lets the
/// process report a clean shutdown (criterion 27).
#[tokio::test]
async fn a_worker_that_ends_inside_the_grace_is_stopped() {
    let worker = spawn_watched_after_shutdown(async {});

    assert_eq!(stop_worker(worker, AMPLE_GRACE).await, WorkerStop::Stopped);
}

/// The wait is bounded by the grace even when the worker never ends (criterion 26).
#[tokio::test]
async fn a_worker_that_never_ends_is_abandoned_when_the_grace_expires() {
    let worker = spawn_watched_after_shutdown(std::future::pending::<()>());

    let started = Instant::now();
    let outcome = stop_worker(worker, TEST_GRACE).await;
    let elapsed = started.elapsed();

    assert_eq!(outcome, WorkerStop::TimedOut);
    assert!(
        elapsed >= TEST_GRACE,
        "the worker is given its whole grace before it is abandoned; it waited {elapsed:?}"
    );
    assert!(
        elapsed < TEST_GRACE * 10,
        "process exit is bounded by the grace, not by the send; it waited {elapsed:?}"
    );
}

/// A worker whose task ended without returning is `Panicked`, and the outcome carries
/// nothing from it.
#[tokio::test]
async fn a_worker_whose_task_panicked_is_reported_without_its_payload() {
    let worker = spawn_watched_after_shutdown(async {
        panic!("worker-panic-sentinel-a3f1");
    });

    let outcome = stop_worker(worker, AMPLE_GRACE).await;

    assert_eq!(outcome, WorkerStop::Panicked);
    assert!(
        !format!("{outcome:?}").contains("sentinel"),
        "the outcome must carry nothing from the panic payload: {outcome:?}"
    );
}

/// An expired grace **detaches** the worker; it does not cancel it (§10).
#[tokio::test]
async fn the_expired_grace_detaches_the_worker_rather_than_cancelling_it() {
    let (finished, still_running) = oneshot::channel::<()>();
    let worker = spawn_watched_after_shutdown(async move {
        tokio::time::sleep(TEST_GRACE * 2).await;
        let _ = finished.send(());
    });

    assert_eq!(stop_worker(worker, TEST_GRACE).await, WorkerStop::TimedOut);

    assert!(
        matches!(timeout(AMPLE_GRACE, still_running).await, Ok(Ok(()))),
        "the abandoned worker keeps running to the end of its pass; it is not aborted"
    );
}

/// A loop that panics before shutdown was asked for is logged at once, by one ERROR that names
/// it and says `panicked` but holds nothing of the payload, and its watcher still returns the
/// panic (background-loop-alerts criterion 1).
#[tokio::test]
async fn a_loop_that_panics_before_shutdown_is_logged_at_once_without_its_payload() {
    let (logs, _guard) = capture_logs();
    let (_shutdown, rx) = watch::channel(false);

    let result = watch_loop(
        "delivery_worker",
        tokio::spawn(async {
            panic!("{PANIC_SENTINEL}");
        }),
        rx,
    )
    .await;

    let logged = logs.contents();
    let line = the_early_end_line(&logged);
    assert!(
        line.contains("delivery_worker"),
        "the line names the loop: {line}"
    );
    assert!(
        line.contains("panicked"),
        "the line says how the loop ended: {line}"
    );
    assert!(
        !logged.contains(PANIC_SENTINEL),
        "no captured line may hold the panic's payload"
    );
    assert!(
        matches!(&result, Err(error) if error.is_panic()),
        "the watcher still hands its caller the panic"
    );
}

/// A loop that is cancelled before shutdown was asked for is logged the same way, with the
/// ending `cancelled`, and its watcher hands the cancellation on (background-loop-alerts
/// criterion 2).
#[tokio::test]
async fn a_loop_that_is_cancelled_before_shutdown_is_logged_as_cancelled() {
    let (logs, _guard) = capture_logs();
    let (_shutdown, rx) = watch::channel(false);
    let stand_in = tokio::spawn(std::future::pending::<()>());
    let abort = stand_in.abort_handle();
    let watcher = watch_loop("realtime_subscriber", stand_in, rx);

    abort.abort();
    let result = watcher.await;

    let logged = logs.contents();
    let line = the_early_end_line(&logged);
    assert!(
        line.contains("realtime_subscriber"),
        "the line names the loop: {line}"
    );
    assert!(
        line.contains("cancelled"),
        "the line says how the loop ended: {line}"
    );
    assert!(
        matches!(&result, Err(error) if error.is_cancelled()),
        "the watcher hands its caller the cancellation"
    );
}

/// A loop that returns before shutdown was asked for is logged the same way, with the ending
/// `returned`, and its watcher hands the loop's `Ok` on (background-loop-alerts criterion 2).
#[tokio::test]
async fn a_loop_that_returns_before_shutdown_is_logged_as_returned() {
    let (logs, _guard) = capture_logs();
    let (_shutdown, rx) = watch::channel(false);

    let result = watch_loop("delivery_worker", tokio::spawn(async {}), rx).await;

    let logged = logs.contents();
    let line = the_early_end_line(&logged);
    assert!(
        line.contains("delivery_worker"),
        "the line names the loop: {line}"
    );
    assert!(
        line.contains("returned"),
        "the line says how the loop ended: {line}"
    );
    assert!(
        result.is_ok(),
        "the watcher hands its caller the loop's own `Ok`"
    );
}

/// A loop that returns after the flag is set, while its watcher is already waiting on it, writes
/// no line (background-loop-alerts criterion 3).
#[tokio::test]
async fn a_loop_that_returns_after_the_flag_is_set_writes_no_line() {
    let (logs, _guard) = capture_logs();
    let (shutdown, rx) = watch::channel(false);
    let (release, released) = oneshot::channel::<()>();
    let watcher = tokio::spawn(watch_loop(
        "delivery_worker",
        tokio::spawn(async move {
            let _ = released.await;
        }),
        rx,
    ));
    tokio::task::yield_now().await;

    shutdown.send_replace(true);
    let _ = release.send(());
    let result = watcher.await;

    assert!(
        matches!(result, Ok(Ok(()))),
        "the stand-in returned, and its watcher handed that on"
    );
    let logged = logs.contents();
    assert!(
        !logged.contains(EARLY_END),
        "a loop that ends after the flag is set writes no line:\n{logged}"
    );
}

/// A loop that returns after every sender has dropped, while its watcher is already waiting on
/// it, writes no line (background-loop-alerts criterion 3).
#[tokio::test]
async fn a_loop_that_returns_after_every_sender_has_dropped_writes_no_line() {
    let (logs, _guard) = capture_logs();
    let (shutdown, rx) = watch::channel(false);
    let (release, released) = oneshot::channel::<()>();
    let watcher = tokio::spawn(watch_loop(
        "delivery_worker",
        tokio::spawn(async move {
            let _ = released.await;
        }),
        rx,
    ));
    tokio::task::yield_now().await;

    drop(shutdown);
    let _ = release.send(());
    let result = watcher.await;

    assert!(
        matches!(result, Ok(Ok(()))),
        "the stand-in returned, and its watcher handed that on"
    );
    let logged = logs.contents();
    assert!(
        !logged.contains(EARLY_END),
        "a loop that ends after every sender has dropped writes no line:\n{logged}"
    );
}

/// A worker that ended early leaves the service running, and a shutdown asked for later reads
/// `Panicked` without waiting out the worker's grace (background-loop-alerts criterion 4).
#[tokio::test]
async fn a_worker_that_ended_early_is_reported_at_shutdown_without_waiting_out_its_grace() {
    let (logs, _guard) = capture_logs();
    let (shutdown, rx) = watch::channel(false);
    let watcher = tokio::spawn(watch_loop(
        "delivery_worker",
        tokio::spawn(async {
            panic!("{PANIC_SENTINEL}");
        }),
        rx,
    ));

    let logged = timeout(AMPLE_GRACE, async {
        while !logs.contents().contains(EARLY_END) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    let still_serving = !*shutdown.borrow();
    shutdown.send_replace(true);
    let started = Instant::now();
    let outcome = stop_worker(watcher, TEST_GRACE).await;
    let elapsed = started.elapsed();

    assert!(
        logged.is_ok(),
        "the early end is logged while the service is still serving, within {AMPLE_GRACE:?}"
    );
    assert!(
        still_serving,
        "an early end does not ask the service to shut down"
    );
    assert_eq!(outcome, WorkerStop::Panicked);
    assert!(
        elapsed < TEST_GRACE,
        "a worker that already ended is answered at once, not after its grace; it waited \
         {elapsed:?}"
    );
    assert!(
        !logs.contents().contains(PANIC_SENTINEL),
        "no captured line may hold the panic's payload"
    );
}
