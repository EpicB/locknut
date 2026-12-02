use super::*;

#[test]
fn a_session_revoked_message_serializes_to_the_documented_envelope() {
    let json = serde_json::to_string(&RealtimeMessage::session_revoked())
        .expect("a message with an empty payload serializes");

    assert_eq!(json, r#"{"type":"session.revoked","payload":{}}"#);
}

#[test]
fn the_envelope_carries_exactly_two_fields_and_none_of_the_three_left_out() {
    let value =
        serde_json::to_value(RealtimeMessage::session_revoked()).expect("a message serializes");
    let object = match value {
        Value::Object(map) => map,
        other => panic!("a message serializes to a JSON object, got {other}"),
    };

    let keys: Vec<&str> = object.keys().map(String::as_str).collect();

    assert_eq!(
        keys,
        vec!["payload", "type"],
        "exactly the two wire fields — no id (nothing to deduplicate), no sentAt (invites \
         reasoning about an ordering this spec does not guarantee), no seq (a promise of \
         gap detection, which needs a replay buffer this design does not have)"
    );
}

#[test]
fn an_absent_payload_is_an_empty_object_and_never_null() {
    let value =
        serde_json::to_value(RealtimeMessage::session_revoked()).expect("a message serializes");

    let payload = value
        .get("payload")
        .expect("every message carries a payload field");

    assert!(
        payload.is_object(),
        "the payload is a JSON object whatever it holds: {payload}"
    );
    assert!(
        !payload.is_null(),
        "an empty payload is {{}} and never null: {payload}"
    );
    assert_eq!(payload, &Value::Object(Map::new()));
}

#[test]
fn a_payload_of_null_is_refused_rather_than_accepted_as_empty() {
    let refused =
        serde_json::from_str::<RealtimeMessage>(r#"{"type":"session.revoked","payload":null}"#);

    assert!(
        refused.is_err(),
        "null is not a payload this envelope can hold"
    );
}

#[test]
fn a_message_round_trips_and_an_omitted_payload_parses_as_empty() {
    let original = RealtimeMessage::session_revoked();
    let json = serde_json::to_string(&original).expect("a message serializes");

    let parsed: RealtimeMessage = serde_json::from_str(&json).expect("a message parses");
    assert_eq!(parsed, original);

    let without_payload: RealtimeMessage = serde_json::from_str(r#"{"type":"session.revoked"}"#)
        .expect("an omitted payload defaults to empty");
    assert_eq!(without_payload, original);
}

#[test]
fn the_message_type_serializes_to_its_stable_wire_string() {
    let json =
        serde_json::to_string(&MessageType::SessionRevoked).expect("the discriminator serializes");

    assert_eq!(json, r#""session.revoked""#);

    let parsed: MessageType =
        serde_json::from_str(r#""session.revoked""#).expect("the discriminator parses");
    assert_eq!(parsed, MessageType::SessionRevoked);
}

#[test]
fn the_close_codes_are_the_numbers_the_contract_publishes() {
    assert_eq!(CLOSE_GOING_AWAY, 1001);
    assert_eq!(CLOSE_MESSAGE_TOO_BIG, 1009);
    assert_eq!(CLOSE_SESSION_REVOKED, 4001);
    assert_eq!(CLOSE_TOKEN_EXPIRED, 4002);
    assert_eq!(CLOSE_CLIENT_TOO_SLOW, 4003);
}

#[test]
fn the_application_close_codes_stay_in_the_range_reserved_for_them() {
    for code in [
        CLOSE_SESSION_REVOKED,
        CLOSE_TOKEN_EXPIRED,
        CLOSE_CLIENT_TOO_SLOW,
    ] {
        assert!(
            (4000..=4999).contains(&code),
            "{code} is outside the private-use range this project's codes must live in"
        );
    }

    for code in [CLOSE_GOING_AWAY, CLOSE_MESSAGE_TOO_BIG] {
        assert!(
            !(4000..=4999).contains(&code),
            "{code} is a protocol close code, not an application one"
        );
    }
}
