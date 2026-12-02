use std::time::Duration;
use std::time::Instant;

use super::*;
use crate::utilities::realtime::CLOSE_SESSION_REVOKED;

/// A [`RealtimeSettings`] whose only meaningful field is the cap. The heartbeat interval and
/// the shutdown grace belong to `socket.rs` and the drain; the registry reads neither, and
/// these values are the committed defaults so nothing here depends on an odd number.
fn settings_capped_at(max_connections_per_user: u32) -> RealtimeSettings {
    RealtimeSettings {
        heartbeat_interval_secs: 30,
        max_connections_per_user,
        shutdown_grace_secs: 5,
    }
}

/// A registry with room for eight connections per account — the committed default.
fn a_registry() -> ConnectionRegistry {
    ConnectionRegistry::new(&settings_capped_at(8))
}

/// Everything currently queued for a handle, without waiting. `try_recv` rather than `recv`
/// so a test that expects *nothing* does not have to choose a timeout to prove it.
fn drain(handle: &mut ConnectionHandle) -> Vec<Outbound> {
    let mut items = Vec::new();
    while let Ok(item) = handle.inbox.try_recv() {
        items.push(item);
    }
    items
}

#[tokio::test]
async fn a_push_reaches_all_three_of_an_accounts_live_connections_once_each() {
    let registry = a_registry();
    let mut laptop = registry
        .register(7)
        .expect("the first connection is admitted");
    let mut phone = registry
        .register(7)
        .expect("the second connection is admitted");
    let mut tab = registry
        .register(7)
        .expect("the third connection is admitted");

    assert_eq!(registry.local_connection_count(7), 3);

    registry
        .send_to_user(7, &RealtimeMessage::session_revoked())
        .await;

    let expected = vec![Outbound::Message(RealtimeMessage::session_revoked())];
    assert_eq!(drain(&mut laptop), expected);
    assert_eq!(drain(&mut phone), expected);
    assert_eq!(drain(&mut tab), expected);
}

#[tokio::test]
async fn a_push_to_a_connection_of_another_account_reaches_nobody_elses() {
    let registry = a_registry();
    let mut mine = registry.register(7).expect("an account's connection");
    let mut theirs = registry.register(8).expect("another account's connection");

    registry
        .send_to_user(7, &RealtimeMessage::session_revoked())
        .await;

    assert_eq!(drain(&mut mine).len(), 1);
    assert!(drain(&mut theirs).is_empty());
}

#[tokio::test]
async fn a_push_to_an_account_with_no_live_connection_is_a_no_op() {
    let registry = a_registry();

    registry
        .send_to_user(404, &RealtimeMessage::session_revoked())
        .await;
    registry.disconnect_user(404, CLOSE_SESSION_REVOKED).await;

    assert_eq!(registry.local_connection_count(404), 0);

    let mut late = registry
        .register(404)
        .expect("a later connection is admitted");
    assert!(
        drain(&mut late).is_empty(),
        "a push to a disconnected account is dropped, not held for the next connection"
    );
}

#[tokio::test]
async fn deregistration_removes_that_connection_and_leaves_the_accounts_others() {
    let registry = a_registry();
    let mut first = registry.register(7).expect("the first connection");
    let mut second = registry.register(7).expect("the second connection");
    let mut third = registry.register(7).expect("the third connection");

    registry.deregister(7, second.connection_id());

    assert_eq!(registry.local_connection_count(7), 2);

    registry
        .send_to_user(7, &RealtimeMessage::session_revoked())
        .await;

    assert_eq!(drain(&mut first).len(), 1);
    assert_eq!(drain(&mut third).len(), 1);
    assert!(
        drain(&mut second).is_empty(),
        "a deregistered connection receives nothing"
    );
}

#[test]
fn deregistering_the_last_connection_leaves_no_entry_behind() {
    let registry = a_registry();
    let handle = registry.register(7).expect("a connection");

    registry.deregister(7, handle.connection_id());

    assert_eq!(registry.local_connection_count(7), 0);
    assert!(registry.lock().is_empty(), "the account's key is gone too");
}

#[test]
fn deregistering_an_id_that_is_already_gone_does_nothing() {
    let registry = a_registry();
    let kept = registry.register(7).expect("a connection");

    registry.deregister(7, kept.connection_id());
    registry.deregister(7, kept.connection_id());
    registry.deregister(999, kept.connection_id());

    assert_eq!(registry.local_connection_count(7), 0);
}

#[tokio::test]
async fn an_account_at_the_cap_is_refused_and_its_existing_connections_are_untouched() {
    let registry = ConnectionRegistry::new(&settings_capped_at(2));
    let mut first = registry.register(7).expect("the first connection");
    let mut second = registry.register(7).expect("the second connection");

    let refused = registry.register(7);

    assert!(
        matches!(refused, Err(AppError::RateLimited)),
        "the connection over the cap is refused with RateLimited (429)"
    );
    assert_eq!(registry.local_connection_count(7), 2);

    registry
        .send_to_user(7, &RealtimeMessage::session_revoked())
        .await;

    let expected = vec![Outbound::Message(RealtimeMessage::session_revoked())];
    assert_eq!(
        drain(&mut first),
        expected,
        "the oldest connection was not evicted and received the push"
    );
    assert_eq!(drain(&mut second), expected);
}

#[test]
fn the_cap_is_per_account_and_not_per_instance() {
    let registry = ConnectionRegistry::new(&settings_capped_at(1));
    let _mine = registry.register(7).expect("my one connection");

    assert!(registry.register(7).is_err());
    assert!(
        registry.register(8).is_ok(),
        "another account has its own allowance"
    );
}

#[test]
fn a_slot_freed_by_a_close_admits_the_next_connection() {
    let registry = ConnectionRegistry::new(&settings_capped_at(2));
    let first = registry.register(7).expect("the first connection");
    let _second = registry.register(7).expect("the second connection");
    assert!(registry.register(7).is_err());

    registry.deregister(7, first.connection_id());

    assert!(
        registry.register(7).is_ok(),
        "the next connection is admitted once a slot is free"
    );
}

#[test]
fn a_handle_dropped_without_deregistering_does_not_hold_a_cap_slot() {
    let registry = ConnectionRegistry::new(&settings_capped_at(1));

    let abandoned = registry.register(7).expect("the first connection");
    drop(abandoned);

    assert!(
        registry.register(7).is_ok(),
        "the abandoned entry was pruned rather than holding the account's only slot"
    );
}

#[test]
fn the_prune_frees_only_the_abandoned_slot_and_leaves_live_connections_alone() {
    let registry = ConnectionRegistry::new(&settings_capped_at(2));

    let live = registry.register(7).expect("the live connection");
    drop(registry.register(7).expect("the abandoned connection"));
    assert_eq!(registry.local_connection_count(7), 2);

    let _replacement = registry
        .register(7)
        .expect("the abandoned slot is reclaimed");

    assert_eq!(
        registry.local_connection_count(7),
        2,
        "one live, one new — the abandoned entry is gone, not merely uncounted"
    );
    assert!(
        registry.register(7).is_err(),
        "the live connection still counts against the cap"
    );
    drop(live);
}

#[tokio::test]
async fn a_push_to_a_connection_with_a_full_queue_does_not_block_the_caller() {
    let registry = a_registry();
    let _stalled = registry.register(7).expect("a connection nobody drains");

    for _ in 0..OUTBOUND_QUEUE_DEPTH {
        registry
            .send_to_user(7, &RealtimeMessage::session_revoked())
            .await;
    }

    let started = Instant::now();
    registry
        .send_to_user(7, &RealtimeMessage::session_revoked())
        .await;
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_millis(100),
        "a push into a full queue returned in {elapsed:?}, which is not non-blocking"
    );
}

#[tokio::test]
async fn a_connection_that_overflows_is_closed_with_4003_and_removed_from_the_registry() {
    let registry = a_registry();
    let mut stalled = registry.register(7).expect("a connection nobody drains");

    for _ in 0..=OUTBOUND_QUEUE_DEPTH {
        registry
            .send_to_user(7, &RealtimeMessage::session_revoked())
            .await;
    }

    assert_eq!(
        registry.local_connection_count(7),
        0,
        "the too-slow connection is removed from the registry"
    );

    let queued = drain(&mut stalled);
    assert_eq!(
        queued.len(),
        OUTBOUND_QUEUE_DEPTH + 1,
        "the queue holds its full depth of messages plus the reserved close"
    );
    assert_eq!(
        queued.last(),
        Some(&Outbound::Close(CLOSE_CLIENT_TOO_SLOW)),
        "the close is the last thing on the queue, behind everything that did fit"
    );
    assert!(
        queued[..OUTBOUND_QUEUE_DEPTH]
            .iter()
            .all(|item| matches!(item, Outbound::Message(_))),
        "everything before the close is a message"
    );
}

#[tokio::test]
async fn a_slow_connection_being_dropped_does_not_affect_any_other() {
    let registry = a_registry();
    let mut stalled = registry
        .register(7)
        .expect("the connection that falls behind");
    let mut sibling = registry
        .register(7)
        .expect("the same account's other connection");
    let mut stranger = registry.register(8).expect("another account's connection");

    for _ in 0..=OUTBOUND_QUEUE_DEPTH {
        registry
            .send_to_user(7, &RealtimeMessage::session_revoked())
            .await;
        let _ = drain(&mut sibling);
    }

    assert_eq!(
        registry.local_connection_count(7),
        1,
        "the account keeps its healthy connection"
    );
    assert_eq!(registry.local_connection_count(8), 1);

    assert_eq!(
        drain(&mut stalled).last(),
        Some(&Outbound::Close(CLOSE_CLIENT_TOO_SLOW))
    );

    registry
        .send_to_user(7, &RealtimeMessage::session_revoked())
        .await;
    registry
        .send_to_user(8, &RealtimeMessage::session_revoked())
        .await;

    assert_eq!(
        drain(&mut sibling).len(),
        1,
        "the sibling still receives after its neighbour was dropped"
    );
    assert_eq!(drain(&mut stranger).len(), 1);
}

#[tokio::test]
async fn a_message_then_a_close_arrive_in_that_order_on_one_queue() {
    let registry = a_registry();
    let mut handle = registry.register(7).expect("a connection");

    registry
        .send_to_user(7, &RealtimeMessage::session_revoked())
        .await;
    registry.disconnect_user(7, CLOSE_SESSION_REVOKED).await;

    assert_eq!(
        drain(&mut handle),
        vec![
            Outbound::Message(RealtimeMessage::session_revoked()),
            Outbound::Close(CLOSE_SESSION_REVOKED),
        ]
    );
}

#[tokio::test]
async fn a_disconnect_closes_every_connection_of_that_account_and_frees_their_slots() {
    let registry = ConnectionRegistry::new(&settings_capped_at(2));
    let mut first = registry.register(7).expect("the first connection");
    let mut second = registry.register(7).expect("the second connection");
    let mut stranger = registry.register(8).expect("another account's connection");

    registry.disconnect_user(7, CLOSE_SESSION_REVOKED).await;

    assert_eq!(registry.local_connection_count(7), 0);
    assert_eq!(
        drain(&mut first),
        vec![Outbound::Close(CLOSE_SESSION_REVOKED)]
    );
    assert_eq!(
        drain(&mut second),
        vec![Outbound::Close(CLOSE_SESSION_REVOKED)]
    );
    assert!(
        drain(&mut stranger).is_empty(),
        "another account's connection is untouched"
    );
    assert!(
        registry.register(7).is_ok(),
        "the closed connections' cap slots are free at once"
    );
}

#[test]
fn connection_ids_are_unique_across_accounts_and_across_reuse() {
    let registry = a_registry();
    let first = registry.register(7).expect("a connection");
    let second = registry.register(8).expect("another account's connection");
    registry.deregister(7, first.connection_id());
    let third = registry.register(7).expect("a replacement connection");

    assert_ne!(first.connection_id(), second.connection_id());
    assert_ne!(first.connection_id(), third.connection_id());
    assert_eq!(first.user_id(), 7);
    assert_eq!(second.user_id(), 8);
}

#[tokio::test]
async fn a_connection_whose_task_has_gone_is_evicted_on_the_next_push() {
    let registry = ConnectionRegistry::new(&settings_capped_at(1));
    let handle = registry.register(7).expect("a connection");
    drop(handle);

    registry
        .send_to_user(7, &RealtimeMessage::session_revoked())
        .await;

    assert_eq!(registry.local_connection_count(7), 0);
    assert!(registry.register(7).is_ok(), "the slot was reclaimed");
}

#[test]
fn a_poisoned_lock_is_recovered_rather_than_propagated() {
    let registry = std::sync::Arc::new(a_registry());
    let kept = registry.register(7).expect("a connection");

    let poisoner = std::sync::Arc::clone(&registry);
    let panicked = std::thread::spawn(move || {
        let _guard = poisoner.lock();
        panic!("a panic while holding the registry lock");
    })
    .join();
    assert!(panicked.is_err(), "the spawned thread really did panic");
    assert!(
        registry.connections.is_poisoned(),
        "…and really did poison the lock"
    );

    assert_eq!(
        registry.local_connection_count(7),
        1,
        "the registry still answers after the lock was poisoned"
    );
    assert!(registry.register(7).is_ok());
    registry.deregister(7, kept.connection_id());
}
