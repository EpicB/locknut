use super::*;

/// The committed defaults (§12), so the table below is the schedule production runs.
const BASE: StdDuration = StdDuration::from_secs(30);
const CAP: StdDuration = StdDuration::from_secs(3600);

fn secs(seconds: u64) -> StdDuration {
    StdDuration::from_secs(seconds)
}

/// Criterion 7's table: the delay is a pure function of the attempt count, the configured
/// base and the configured cap, doubling from the base and stopping at the cap.
#[test]
fn the_delay_doubles_from_the_base_and_stops_at_the_cap() {
    let table = [
        (1_u32, 30_u64),
        (2, 60),
        (3, 120),
        (4, 240),
        (5, 480),
        (6, 960),
        (7, 1920),
        (8, 3600),
        (9, 3600),
        (30, 3600),
        (31, 3600),
    ];

    for (attempts, expected) in table {
        assert_eq!(
            retry_delay(attempts, BASE, CAP),
            secs(expected),
            "attempt {attempts} waits {expected} s under the committed defaults"
        );
    }
}

/// Pure, and no jitter: the same arguments give the same answer, which is what lets a
/// test assert an exact due instant rather than a window (criterion 7's other half, in
/// `tests/worker.rs`).
#[test]
fn the_delay_is_a_function_of_its_arguments_and_nothing_else() {
    for attempts in [1_u32, 2, 7, 8, 1000] {
        assert_eq!(
            retry_delay(attempts, BASE, CAP),
            retry_delay(attempts, BASE, CAP),
            "no jitter, no clock, no state"
        );
    }
}

/// Absurd attempt counts saturate at the cap instead of overflowing.
#[test]
fn absurd_attempt_counts_saturate_at_the_cap() {
    for attempts in [32_u32, 33, 64, 1_000_000, u32::MAX - 1, u32::MAX] {
        assert_eq!(
            retry_delay(attempts, BASE, CAP),
            CAP,
            "attempt {attempts} saturates rather than overflowing"
        );
    }
}

/// The multiplication overflows before the exponent does when the base is absurd, and
/// that arm saturates too.
#[test]
fn an_absurd_base_saturates_at_the_cap_rather_than_overflowing() {
    let absurd = StdDuration::from_secs(u64::MAX / 2);

    assert_eq!(retry_delay(2, absurd, CAP), CAP);
    assert_eq!(retry_delay(31, absurd, CAP), CAP);
}

/// A cap at or below the base clamps the **first** delay as well, which is the reading
/// `validate_worker`'s "`retry_max_secs` is at least `retry_base_secs`" rejection exists
/// to keep out of a toml (§12): a ceiling below the base is really a shorter base, and
/// what it silently shortens is the outage this component rides out.
#[test]
fn a_cap_below_the_base_clamps_the_first_delay_too() {
    assert_eq!(retry_delay(1, BASE, secs(5)), secs(5));
    assert_eq!(retry_delay(4, BASE, secs(5)), secs(5));
    assert_eq!(retry_delay(1, BASE, BASE), BASE);
}

/// Zero is defined rather than left to underflow.
#[test]
fn a_zero_attempt_count_waits_the_base_delay() {
    assert_eq!(retry_delay(0, BASE, CAP), BASE);
}

/// §8.1's arithmetic, asserted rather than trusted: under the committed defaults the
/// thirty delays between the first attempt and the thirty-first add up to 86 610 s — a
/// little over 24 hours, which is the longest relay outage the system rides out without a
/// human (§18.1).
#[test]
fn the_committed_budget_spans_a_little_over_twenty_four_hours() {
    let total: u64 = (1..=30_u32)
        .map(|attempts| retry_delay(attempts, BASE, CAP).as_secs())
        .sum();

    assert_eq!(
        total, 86_610,
        "7 doubling delays (3810 s) and 23 hours at the cap"
    );
    assert!(
        total > 24 * 60 * 60,
        "the budget outlasts a night and most of the day after"
    );
}

/// `instant_after` refuses rather than panicking when the arithmetic leaves the
/// representable range, and the refusal is the coarse internal fault with an opaque
/// `Display` (security.md §11).
#[test]
fn an_unrepresentable_instant_is_an_error_value_and_never_a_panic() {
    let now = DateTime::<Utc>::MAX_UTC;

    let refused = instant_after(now, secs(60), "a test span")
        .expect_err("one minute past the end of representable time is not an instant");

    assert!(matches!(refused, AppError::Database(_)));
    assert_eq!(
        refused.to_string(),
        "database error",
        "the detail belongs in the source chain, never in a rendered body"
    );
}

/// The other of `instant_after`'s two checks: a span too large to become a
/// `chrono::Duration` at all is refused before anything is added.
#[test]
fn an_unrepresentable_span_is_refused_before_it_is_added() {
    let refused = instant_after(Utc::now(), StdDuration::from_secs(u64::MAX), "a test span")
        .expect_err("a span of 584 billion years is not a `chrono::Duration`");

    assert!(matches!(refused, AppError::Database(_)));
}

/// The retention cutoff is `now` minus the window, to the second.
#[test]
fn the_retention_cutoff_is_the_window_before_the_pass() {
    let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0)
        .expect("a fixed timestamp well inside the representable range");
    let thirty_days = StdDuration::from_secs(30 * SECONDS_PER_DAY);

    let cutoff = instant_before(now, thirty_days, "a test window")
        .expect("thirty days before a 2027 instant is an instant");

    assert_eq!(
        now - cutoff,
        Duration::days(30),
        "the committed default keeps a settled row for thirty days"
    );
}

/// `instant_before` refuses rather than panicking at the other end of time, and the
/// refusal is `instant_after`'s coarse internal fault with the same opaque `Display`.
#[test]
fn an_unrepresentable_cutoff_is_an_error_value_and_never_a_panic() {
    let refused = instant_before(DateTime::<Utc>::MIN_UTC, secs(60), "a test window")
        .expect_err("one minute before the start of representable time is not an instant");

    assert!(matches!(refused, AppError::Database(_)));
    assert_eq!(
        refused.to_string(),
        "database error",
        "the detail belongs in the source chain, never in a rendered body"
    );

    let refused_span = instant_before(
        Utc::now(),
        StdDuration::from_secs(u64::MAX),
        "a test window",
    )
    .expect_err("a window of 584 billion years is not a `chrono::Duration`");

    assert!(matches!(refused_span, AppError::Database(_)));
}

/// `deleted_total` counts deletions and not observations.
#[test]
fn the_undeliverable_count_is_not_a_deletion() {
    let observed_only = SweepReport {
        undeliverable: 7,
        ..SweepReport::default()
    };
    assert_eq!(observed_only.deleted_total(), 0);

    let deleted_some = SweepReport {
        outbox_messages: 3,
        refresh_tokens: 5,
        password_reset_codes: 11,
        undeliverable: 7,
    };
    assert_eq!(
        deleted_some.deleted_total(),
        19,
        "every table's deletions are a term; the observation is not"
    );

    assert_eq!(
        SweepReport::default().deleted_total(),
        0,
        "the report a switched-off sweep returns deletes nothing"
    );
}

/// A send failure renders as fixed text in both of its shapes, and the refusal arm can
/// carry nothing an [`AppError`] cannot (§14).
#[test]
fn a_send_failure_renders_as_fixed_text_on_both_arms() {
    let refused = SendFailure::Refused(AppError::Notify { channel: "email" }).to_string();
    assert_eq!(
        refused,
        "the sender refused the message: email notification failed"
    );

    let timed_out = SendFailure::TimedOut(secs(30)).to_string();
    assert_eq!(
        timed_out,
        "the send did not finish within the configured send timeout of 30 s"
    );
}

/// The loop's shutdown predicate: a flipped flag **and** a closed channel are both a stop
/// (§10).
#[test]
fn a_flipped_flag_and_a_closed_channel_are_both_a_shutdown() {
    let (signal, shutdown) = watch::channel(false);
    assert!(
        !stopping(&shutdown),
        "a fresh channel carrying `false` is not a shutdown"
    );

    signal.send_replace(true);
    assert!(stopping(&shutdown), "the flipped flag is a shutdown");

    let (signal, shutdown) = watch::channel(false);
    drop(signal);
    assert!(
        stopping(&shutdown),
        "a closed channel is a shutdown, even though the value in it is still `false`"
    );
}

/// Reading the flag must not consume the notification the loop's `select!` arm waits on.
#[test]
fn reading_the_flag_leaves_the_change_notification_for_the_select_arm() {
    let (signal, shutdown) = watch::channel(false);
    signal.send_replace(true);

    assert!(stopping(&shutdown));
    assert_eq!(
        shutdown.has_changed().ok(),
        Some(true),
        "`stopping` must leave the change unseen, or the loop's `changed()` arm would wait \
         for a second flip that never comes"
    );
}

/// A configured interval is used as it is, and a zero — which cannot legally exist — is
/// floored rather than handed to a timer that asserts on it.
#[test]
fn a_configured_interval_is_used_as_it_is_and_a_zero_is_floored() {
    assert_eq!(tick_period(5, "worker.poll_interval_secs"), secs(5));
    assert_eq!(
        tick_period(3_600, "worker.sweep_interval_secs"),
        secs(3_600)
    );

    assert_eq!(
        tick_period(0, "worker.poll_interval_secs"),
        ZERO_PERIOD_FLOOR,
        "a zero period is floored, never passed to the timer"
    );
    assert!(
        !ZERO_PERIOD_FLOOR.is_zero(),
        "the floor is the whole point of the clamp"
    );
}

/// Each tick names itself in fixed text, which is all a log field from the worker may be
/// (§14).
#[test]
fn each_tick_names_itself_in_fixed_text() {
    assert_eq!(Tick::Poll.name(), "delivery");
    assert_eq!(Tick::Sweep.name(), "sweep");
}
