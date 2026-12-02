use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::time::timeout;

use super::*;

const TEST_MEMORY_KIB: u32 = 8;
const TEST_ITERATIONS: u32 = 1;
const TEST_PARALLELISM: u32 = 1;

const A_PASSWORD: &str = "correct horse battery staple";
const A_DIFFERENT_PASSWORD: &str = "Tr0ub4dor&3";

/// Longer than any wait a correct tree makes in the bound's test, so a broken one fails and does
/// not hang.
const A_DEADLINE: Duration = Duration::from_secs(10);

/// How long the bound's test watches a call that has to wait.
const A_SHORT_WAIT: Duration = Duration::from_millis(100);

/// How long the bound's test watches the whole set stay out of reach. At least four times as
/// long as any other test in this binary holds every permit.
const THE_WINDOW: Duration = Duration::from_secs(1);

/// A panic message that nothing else writes, so the leak assertions cannot pass or fail by luck.
const A_PANIC_MESSAGE: &str = "join-fault-sentinel-4b9e";

/// Everything a log line could carry from an `AppError`: its `Display`, its `Debug`, and every
/// error beneath it.
fn everything_rendered(error: &AppError) -> String {
    let mut rendered = format!("{error}\n{error:?}");
    let mut source = error.source();

    while let Some(current) = source {
        rendered.push_str(&format!("\n{current}\n{current:?}"));
        source = current.source();
    }

    rendered
}

#[tokio::test]
async fn a_hash_verifies_against_its_own_password() {
    let phc = hash_password(
        A_PASSWORD.to_owned(),
        TEST_MEMORY_KIB,
        TEST_ITERATIONS,
        TEST_PARALLELISM,
    )
    .await
    .expect("hashing succeeds");

    let matches = verify_password(A_PASSWORD.to_owned(), phc)
        .await
        .expect("verification runs");

    assert!(matches, "a password must verify against its own hash");
}

#[tokio::test]
async fn a_hash_does_not_verify_against_a_wrong_password() {
    let phc = hash_password(
        A_PASSWORD.to_owned(),
        TEST_MEMORY_KIB,
        TEST_ITERATIONS,
        TEST_PARALLELISM,
    )
    .await
    .expect("hashing succeeds");

    let matches = verify_password(A_DIFFERENT_PASSWORD.to_owned(), phc)
        .await
        .expect("verification runs");

    assert!(!matches, "a different password must not verify");
}

#[tokio::test]
async fn hashing_produces_an_argon2id_phc_string_with_a_per_hash_salt() {
    let phc_a = hash_password(
        "same".to_owned(),
        TEST_MEMORY_KIB,
        TEST_ITERATIONS,
        TEST_PARALLELISM,
    )
    .await
    .expect("hashing succeeds");
    let phc_b = hash_password(
        "same".to_owned(),
        TEST_MEMORY_KIB,
        TEST_ITERATIONS,
        TEST_PARALLELISM,
    )
    .await
    .expect("hashing succeeds");

    assert!(
        phc_a.starts_with("$argon2id$"),
        "the stored form is an argon2id PHC string: {phc_a}"
    );
    assert_ne!(phc_a, phc_b, "the salt must be drawn per hash, not fixed");
    assert_ne!(phc_a, "same");
}

#[tokio::test]
async fn a_malformed_stored_hash_is_an_internal_error_not_a_wrong_password() {
    let result = verify_password("whatever".to_owned(), "not-a-phc-string".to_owned()).await;

    assert!(
        matches!(result, Err(AppError::Database(_))),
        "a malformed stored hash must surface as an internal error, got {result:?}"
    );
}

#[tokio::test]
async fn the_dummy_hash_runs_a_real_verification_and_never_matches() {
    let dummy = DummyHash::new(TEST_MEMORY_KIB, TEST_ITERATIONS, TEST_PARALLELISM)
        .await
        .expect("the dummy hash builds");

    assert!(
        dummy.phc.starts_with("$argon2id$"),
        "the dummy must hold a real argon2id hash: {}",
        dummy.phc
    );
    PasswordHash::new(&dummy.phc).expect("the dummy PHC parses as a real argon2 hash");

    let matches = verify_password("an-arbitrary-attempt".to_owned(), dummy.phc.clone())
        .await
        .expect("verification runs");
    assert!(!matches, "an arbitrary password must not match the dummy");

    dummy
        .verify("an-arbitrary-attempt".to_owned())
        .await
        .expect("the dummy verify runs a real verification");
}

#[tokio::test]
async fn the_dummy_hash_embeds_the_configured_cost_so_it_tracks_a_change() {
    let dummy = DummyHash::new(16, 3, 1)
        .await
        .expect("the dummy hash builds");

    assert!(
        dummy.phc.contains("m=16,t=3,p=1"),
        "the dummy PHC must carry the requested cost so its verify matches a real one: {}",
        dummy.phc
    );
}

#[test]
fn the_dummy_hash_debug_redacts_the_held_phc() {
    let dummy = DummyHash {
        phc: "$argon2id$v=19$m=8,t=1,p=1$c2FsdHNhbHQ$aGFzaGhhc2g".to_owned(),
    };

    let rendered = format!("{dummy:?}");

    assert!(
        !rendered.contains("argon2id") && rendered.contains("[redacted]"),
        "the dummy Debug must not print the held PHC: {rendered}"
    );
}

/// The bound, in three phases: the count, the public functions behind it, and a permit that
/// outlives its caller.
#[tokio::test]
async fn at_most_one_hash_per_core_runs_at_once_and_its_task_keeps_the_permit() {
    let bound = hash_permits();
    let every = u32::try_from(bound).expect("the permit count fits a u32");
    let a_hash = || {
        hash_password(
            A_PASSWORD.to_owned(),
            TEST_MEMORY_KIB,
            TEST_ITERATIONS,
            TEST_PARALLELISM,
        )
    };

    let running = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let callers: Vec<_> = (0..2 * bound)
        .map(|_| {
            let (running, peak) = (Arc::clone(&running), Arc::clone(&peak));
            tokio::spawn(async move {
                let permit = HashPermit::acquire().await?;
                run_under(permit, move || {
                    peak.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(50));
                    running.fetch_sub(1, Ordering::SeqCst);
                })
                .await
            })
        })
        .collect();
    for caller in callers {
        timeout(A_DEADLINE, caller)
            .await
            .expect("phase 1: every caller ends before the deadline")
            .expect("phase 1: no caller is cancelled")
            .expect("phase 1: every closure completes");
    }
    let peak = peak.load(Ordering::SeqCst);
    assert!(
        peak <= bound,
        "phase 1: {peak} closures ran at once on {bound} permits"
    );

    let phc = timeout(A_DEADLINE, a_hash())
        .await
        .expect("phase 2: a hash ends before the deadline")
        .expect("hashing succeeds");
    let mut held = timeout(A_DEADLINE, HASH_PERMITS.acquire_many(every))
        .await
        .expect("phase 2: every permit is had before the deadline")
        .expect("the semaphore is open");
    assert!(
        timeout(A_SHORT_WAIT, a_hash()).await.is_err(),
        "phase 2: hash_password completed while the test held every permit"
    );
    assert!(
        timeout(
            A_SHORT_WAIT,
            verify_password(A_PASSWORD.to_owned(), phc.clone())
        )
        .await
        .is_err(),
        "phase 2: verify_password completed while the test held every permit"
    );
    let handed = HashPermit(held.split(1).expect("the test holds at least one permit"));
    timeout(
        A_DEADLINE,
        handed.hash_password(
            A_PASSWORD.to_owned(),
            TEST_MEMORY_KIB,
            TEST_ITERATIONS,
            TEST_PARALLELISM,
        ),
    )
    .await
    .expect("phase 2: a hash on a handed permit ends while the test holds every other")
    .expect("hashing succeeds");
    drop(held);
    timeout(A_DEADLINE, a_hash())
        .await
        .expect("phase 2: hash_password ends once the permits are back")
        .expect("hashing succeeds");
    let matches = timeout(A_DEADLINE, verify_password(A_PASSWORD.to_owned(), phc))
        .await
        .expect("phase 2: verify_password ends once the permits are back")
        .expect("verification runs");
    assert!(
        matches,
        "phase 2: the password verifies against its own hash"
    );

    let (started, has_started) = tokio::sync::oneshot::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let caller = tokio::spawn(async move {
        let permit = HashPermit::acquire().await?;
        run_under(permit, move || {
            let _ = started.send(());
            let _ = released.recv();
        })
        .await
    });
    timeout(A_DEADLINE, has_started)
        .await
        .expect("phase 3: the closure starts before the deadline")
        .expect("the closure says that it has started");
    caller.abort();
    let abandoned = timeout(A_DEADLINE, caller)
        .await
        .expect("phase 3: the aborted caller ends before the deadline");
    assert!(
        matches!(&abandoned, Err(err) if err.is_cancelled()),
        "phase 3: the caller was not cancelled: {abandoned:?}"
    );
    assert!(
        timeout(THE_WINDOW, HASH_PERMITS.acquire_many(every))
            .await
            .is_err(),
        "phase 3: every permit could be had while an abandoned call's task was still running"
    );
    drop(release);
    let _every_permit = timeout(A_DEADLINE, HASH_PERMITS.acquire_many(every))
        .await
        .expect("phase 3: every permit is had once the task has returned")
        .expect("the semaphore is open");
}

/// What `join_fault` makes of a task that panicked and of one that was cancelled: one fixed text
/// each, and nothing of the panic's message (D107).
#[tokio::test]
async fn a_failed_hashing_task_is_a_fixed_text_and_never_the_panics_message() {
    let unwinding: tokio::task::JoinHandle<()> = tokio::task::spawn_blocking(|| {
        std::panic::resume_unwind(Box::new(A_PANIC_MESSAGE.to_owned()))
    });
    let panicked = unwinding
        .await
        .expect_err("a blocking task that unwinds is joined with an error");
    let (displayed, debugged) = (panicked.to_string(), format!("{panicked:?}"));
    let never_finishes = tokio::spawn(std::future::pending::<()>());
    never_finishes.abort();
    let cancelled = never_finishes
        .await
        .expect_err("an aborted task is joined with an error");

    let from_the_panic = everything_rendered(&join_fault(panicked));
    let from_the_cancellation = everything_rendered(&join_fault(cancelled));

    assert!(
        displayed.contains(A_PANIC_MESSAGE) && debugged.contains(A_PANIC_MESSAGE),
        "nothing to keep out: the join error does not quote its message: {displayed} / {debugged}"
    );
    assert!(
        !from_the_panic.contains(A_PANIC_MESSAGE),
        "the panic's message reached the returned error: {from_the_panic}"
    );
    assert!(
        from_the_panic.contains("the task panicked; its message is not recorded"),
        "a task that panicked is not said to have panicked: {from_the_panic}"
    );
    assert!(
        from_the_cancellation.contains("the task was cancelled"),
        "a task that was cancelled is not said to have been: {from_the_cancellation}"
    );
}
