use axum::http::{HeaderName, HeaderValue};

use super::*;

/// One row of the extraction table: what the case is, the header lines to send, and the
/// token expected back — `None` meaning the one opaque 401 every rejection shares.
type Case<'a> = (&'a str, &'a [(&'a HeaderName, &'a str)], Option<&'a str>);

/// A [`HeaderMap`] from `(name, value)` lines, appended rather than inserted so a case can
/// send the same header twice — which is exactly what a client spreading its subprotocol
/// offer across two lines does.
fn headers(lines: &[(&HeaderName, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in lines {
        map.append(
            (*name).clone(),
            HeaderValue::from_str(value).expect("a header value written by this test"),
        );
    }
    map
}

#[test]
fn the_carrier_is_read_from_the_header_that_brought_it() {
    let cases: [Case<'_>; 12] = [
        ("no headers at all", &[], None),
        (
            "the bearer carrier",
            &[(&AUTHORIZATION, "Bearer a.b.c")],
            Some("a.b.c"),
        ),
        (
            "the subprotocol carrier",
            &[(&SEC_WEBSOCKET_PROTOCOL, "rust-backend.realtime.v1, a.b.c")],
            Some("a.b.c"),
        ),
        (
            "the subprotocol carrier with no space after the comma",
            &[(&SEC_WEBSOCKET_PROTOCOL, "rust-backend.realtime.v1,a.b.c")],
            Some("a.b.c"),
        ),
        (
            "the subprotocol carrier with generous whitespace",
            &[(
                &SEC_WEBSOCKET_PROTOCOL,
                "  rust-backend.realtime.v1 ,   a.b.c  ",
            )],
            Some("a.b.c"),
        ),
        (
            "the token offered before the name",
            &[(&SEC_WEBSOCKET_PROTOCOL, "a.b.c, rust-backend.realtime.v1")],
            Some("a.b.c"),
        ),
        (
            "the offer split across two header lines",
            &[
                (&SEC_WEBSOCKET_PROTOCOL, "rust-backend.realtime.v1"),
                (&SEC_WEBSOCKET_PROTOCOL, "a.b.c"),
            ],
            Some("a.b.c"),
        ),
        (
            "the fixed name and nothing else",
            &[(&SEC_WEBSOCKET_PROTOCOL, "rust-backend.realtime.v1")],
            None,
        ),
        (
            "a token with no fixed name",
            &[(&SEC_WEBSOCKET_PROTOCOL, "a.b.c")],
            None,
        ),
        (
            "another application's subprotocol entirely",
            &[(&SEC_WEBSOCKET_PROTOCOL, "graphql-ws, a.b.c")],
            None,
        ),
        (
            "authorization wins over a subprotocol offer",
            &[
                (&AUTHORIZATION, "Bearer header.token"),
                (
                    &SEC_WEBSOCKET_PROTOCOL,
                    "rust-backend.realtime.v1, offer.token",
                ),
            ],
            Some("header.token"),
        ),
        (
            "a broken authorization does not fall through to the offer",
            &[
                (&AUTHORIZATION, "Basic dXNlcjpwYXNz"),
                (
                    &SEC_WEBSOCKET_PROTOCOL,
                    "rust-backend.realtime.v1, offer.token",
                ),
            ],
            None,
        ),
    ];

    for (description, lines, expected) in cases {
        match (carried_token(&headers(lines)), expected) {
            (Ok(found), Some(want)) => assert_eq!(found, want, "{description}"),
            (Err(error), None) => assert!(
                matches!(error, AppError::Unauthenticated),
                "{description}: every refusal here is the one opaque 401, got {error:?}"
            ),
            (Ok(found), None) => panic!("{description}: expected a refusal, got {found:?}"),
            (Err(error), Some(want)) => {
                panic!("{description}: expected {want:?}, got {error:?}")
            }
        }
    }
}

#[test]
fn the_fixed_name_is_never_returned_as_the_token() {
    let map = headers(&[(
        &SEC_WEBSOCKET_PROTOCOL,
        "rust-backend.realtime.v1, rust-backend.realtime.v1",
    )]);

    assert!(
        carried_token(&map).is_err(),
        "an offer of the name twice carries no token"
    );
}

#[test]
fn the_transport_cap_leaves_room_for_the_application_cap_to_fire() {
    const APPLICATION_CAP_BYTES: usize = 16 * 1024;

    const {
        assert!(
            MAX_TRANSPORT_FRAME_BYTES > APPLICATION_CAP_BYTES,
            "the transport cap must sit strictly above the application cap, or the 1009 \
             close code is dead"
        );
    }
}
