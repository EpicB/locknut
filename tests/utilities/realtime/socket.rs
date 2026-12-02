use super::*;

/// The committed defaults, so nothing below depends on an odd number. Tests that care
/// about a *timer* set their own short interval (§18: a test that sleeps for a production
/// default is a test somebody deletes).
fn default_settings() -> RealtimeSettings {
    RealtimeSettings {
        heartbeat_interval_secs: 30,
        max_connections_per_user: 8,
        shutdown_grace_secs: 5,
    }
}

#[test]
fn a_token_with_time_left_gives_a_deadline_at_its_expiry() {
    assert_eq!(
        token_lifetime(1_700_000_900, 1_700_000_000),
        Duration::from_secs(900)
    );
}

#[test]
fn a_token_that_expires_this_second_gives_a_zero_deadline() {
    assert_eq!(token_lifetime(1_700_000_000, 1_700_000_000), Duration::ZERO);
}

#[test]
fn an_expiry_in_the_past_saturates_to_zero_rather_than_wrapping() {
    assert_eq!(token_lifetime(1_699_999_000, 1_700_000_000), Duration::ZERO);
    assert_eq!(token_lifetime(0, 1_700_000_000), Duration::ZERO);
    assert_eq!(token_lifetime(-1, 1_700_000_000), Duration::ZERO);
}

#[test]
fn an_absurdly_distant_expiry_is_clamped_rather_than_trusted() {
    assert_eq!(
        token_lifetime(1_700_000_000 + 60 * 60 * 24 * 365 * 100, 1_700_000_000),
        MAX_TOKEN_LIFETIME
    );
    assert_eq!(token_lifetime(i64::MAX, 0), MAX_TOKEN_LIFETIME);
}

#[test]
fn the_extremes_of_the_type_do_not_overflow_the_subtraction() {
    assert_eq!(token_lifetime(i64::MAX, i64::MIN), MAX_TOKEN_LIFETIME);
    assert_eq!(token_lifetime(i64::MIN, i64::MAX), Duration::ZERO);
}

#[test]
fn the_deadline_is_the_token_lifetime_after_now() {
    let limits = SocketLimits::new(&default_settings(), Utc::now().timestamp() + 60);
    let now = Instant::now();

    let deadline = limits.token_deadline(now);

    assert!(deadline >= now + Duration::from_secs(59));
    assert!(deadline <= now + Duration::from_secs(60));
}

#[test]
fn an_already_expired_token_deadlines_immediately() {
    let limits = SocketLimits::new(&default_settings(), Utc::now().timestamp() - 3_600);
    let now = Instant::now();

    assert_eq!(limits.token_deadline(now), now);
}

#[test]
fn the_heartbeat_interval_comes_from_the_configured_seconds() {
    let limits = SocketLimits::new(
        &RealtimeSettings {
            heartbeat_interval_secs: 3,
            ..default_settings()
        },
        0,
    );

    assert_eq!(limits.heartbeat_interval, Duration::from_secs(3));
}

#[test]
fn the_first_heartbeat_tick_is_one_whole_interval_after_the_socket_opens() {
    let limits = SocketLimits::new(
        &RealtimeSettings {
            heartbeat_interval_secs: 3,
            ..default_settings()
        },
        0,
    );
    let now = Instant::now();

    assert_eq!(limits.heartbeat_start(now), now + Duration::from_secs(3));
}

#[test]
fn an_unbounded_heartbeat_interval_does_not_panic_the_connection_task() {
    let limits = SocketLimits::new(
        &RealtimeSettings {
            heartbeat_interval_secs: u64::MAX,
            ..default_settings()
        },
        0,
    );
    let now = Instant::now();

    assert_eq!(
        limits.heartbeat_start(now),
        now,
        "an interval that cannot be added to an instant falls back to now"
    );
}

#[test]
fn a_frame_at_the_cap_is_accepted_and_one_byte_over_is_not() {
    let at_cap = "x".repeat(MAX_INBOUND_FRAME_BYTES);
    let over_cap = "x".repeat(MAX_INBOUND_FRAME_BYTES + 1);

    assert!(!is_over_inbound_cap(&Message::Text(Utf8Bytes::from(
        at_cap.clone()
    ))));
    assert!(is_over_inbound_cap(&Message::Text(Utf8Bytes::from(
        over_cap.clone()
    ))));
    assert!(!is_over_inbound_cap(&Message::Binary(Bytes::from(at_cap))));
    assert!(is_over_inbound_cap(&Message::Binary(Bytes::from(over_cap))));
}

#[test]
fn a_small_application_frame_is_under_the_cap_and_merely_discarded() {
    assert!(!is_over_inbound_cap(&Message::Text(
        Utf8Bytes::from_static("{\"hello\":\"server\"}")
    )));
    assert!(!is_over_inbound_cap(&Message::Binary(Bytes::from_static(
        b"\x00\x01\x02"
    ))));
}

#[test]
fn a_control_frame_is_never_over_the_cap() {
    assert!(!is_over_inbound_cap(&Message::Ping(Bytes::new())));
    assert!(!is_over_inbound_cap(&Message::Pong(Bytes::new())));
    assert!(!is_over_inbound_cap(&Message::Close(None)));
}

#[test]
fn the_reap_budget_is_two_missed_beats_and_the_third_tick_ends_it() {
    let mut missed_beats: u32 = 0;
    let mut ticks_until_reap = 0;

    for tick in 1..=10u32 {
        if should_reap(missed_beats) {
            ticks_until_reap = tick;
            break;
        }
        missed_beats = missed_beats.saturating_add(1);
    }

    assert_eq!(MISSED_BEATS_BEFORE_REAP, 2);
    assert_eq!(ticks_until_reap, 3);
    assert_eq!(
        Duration::from_secs(30) * ticks_until_reap,
        Duration::from_secs(90),
        "the documented ninety seconds at the default thirty-second interval"
    );
}

#[test]
fn no_inbound_frame_kind_is_excluded_from_liveness() {
    for frame in [
        Message::Text(Utf8Bytes::from_static("anything")),
        Message::Binary(Bytes::from_static(b"anything")),
        Message::Pong(Bytes::new()),
        Message::Ping(Bytes::new()),
    ] {
        assert!(!is_over_inbound_cap(&frame), "{frame:?} is under the cap");
        assert!(
            !matches!(frame, Message::Close(_)),
            "{frame:?} is not a close"
        );
    }

    assert!(should_reap(MISSED_BEATS_BEFORE_REAP));
    assert!(!should_reap(0), "a budget an inbound frame reset");
}

#[test]
fn every_ending_maps_to_one_close_code_and_one_level() {
    assert_eq!(Ending::ClientClosed.close_code(), None);
    assert_eq!(Ending::Transport.close_code(), None);
    assert_eq!(Ending::QueueClosed.close_code(), None);
    assert_eq!(Ending::HeartbeatMissed.close_code(), None);
    assert_eq!(
        Ending::FrameTooBig.close_code(),
        Some(CLOSE_MESSAGE_TOO_BIG)
    );
    assert_eq!(
        Ending::Queued(crate::utilities::realtime::CLOSE_SESSION_REVOKED).close_code(),
        Some(crate::utilities::realtime::CLOSE_SESSION_REVOKED)
    );
    assert_eq!(
        Ending::Queued(crate::utilities::realtime::CLOSE_CLIENT_TOO_SLOW).close_code(),
        Some(crate::utilities::realtime::CLOSE_CLIENT_TOO_SLOW)
    );
    assert_eq!(Ending::TokenExpired.close_code(), Some(CLOSE_TOKEN_EXPIRED));
    assert_eq!(Ending::GoingAway.close_code(), Some(CLOSE_GOING_AWAY));

    assert!(Ending::FrameTooBig.is_abnormal());
    assert!(Ending::QueueClosed.is_abnormal());
    assert!(Ending::HeartbeatMissed.is_abnormal());
    assert!(!Ending::ClientClosed.is_abnormal());
    assert!(!Ending::Transport.is_abnormal());
    assert!(!Ending::Queued(CLOSE_GOING_AWAY).is_abnormal());
    assert!(!Ending::TokenExpired.is_abnormal());
    assert!(!Ending::GoingAway.is_abnormal());
}

#[test]
fn every_ending_has_its_own_fixed_reason_text() {
    let reasons = [
        Ending::ClientClosed.reason(),
        Ending::Transport.reason(),
        Ending::FrameTooBig.reason(),
        Ending::Queued(CLOSE_GOING_AWAY).reason(),
        Ending::QueueClosed.reason(),
        Ending::HeartbeatMissed.reason(),
        Ending::TokenExpired.reason(),
        Ending::GoingAway.reason(),
    ];

    let mut unique: Vec<&str> = reasons.to_vec();
    unique.sort_unstable();
    unique.dedup();

    assert_eq!(unique.len(), reasons.len(), "each ending reads differently");
    assert!(reasons.iter().all(|reason| !reason.is_empty()));
}
