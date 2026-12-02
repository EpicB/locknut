use super::*;

#[test]
fn an_anonymous_context_reports_itself_unauthenticated() {
    let context = SessionContext::anonymous();

    assert!(!context.is_authenticated());
}

#[test]
fn an_anonymous_context_stamps_an_empty_author() {
    let context = SessionContext::anonymous();

    assert_eq!(context.actor_id(), "");
}

#[test]
fn an_actor_context_reports_itself_authenticated() {
    let context = SessionContext::for_actor("user-42");

    assert!(context.is_authenticated());
}

#[test]
fn an_actor_context_stamps_the_actor_id() {
    let context = SessionContext::for_actor("user-42");

    assert_eq!(context.actor_id(), "user-42");
}

#[test]
fn for_actor_accepts_an_owned_string() {
    let context = SessionContext::for_actor(String::from("user-42"));

    assert_eq!(context.actor_id(), "user-42");
}

#[test]
fn the_default_context_is_anonymous() {
    let context = SessionContext::default();

    assert!(!context.is_authenticated());
    assert_eq!(context.actor_id(), "");
}

#[test]
fn an_empty_actor_id_still_reports_itself_authenticated() {
    let context = SessionContext::for_actor("");

    assert!(context.is_authenticated());
    assert_eq!(context.actor_id(), "");
}
