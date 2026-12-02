use utoipa::openapi::OpenApiVersion;
use utoipa::openapi::path::{Operation, PathItem};

use super::*;

const MOUNTED_PATHS: usize = 23;

const RENDERER_ORIGIN: &str = "https://cdn.jsdelivr.net";

/// Substrings that would mean the document is describing this repository rather than
/// this API — a file path, a module name, a connection string (spec criterion 11).
const FORBIDDEN: &[&str] = &[
    "src/",
    "tests/",
    ".rs",
    "HappyCompany",
    "postgres:",
    "redis:",
];

/// The operations on one path item, with the method each is mounted under.
fn operations(item: &PathItem) -> Vec<(&'static str, &Operation)> {
    [
        ("get", &item.get),
        ("put", &item.put),
        ("post", &item.post),
        ("delete", &item.delete),
        ("options", &item.options),
        ("head", &item.head),
        ("patch", &item.patch),
        ("trace", &item.trace),
    ]
    .into_iter()
    .filter_map(|(method, operation)| operation.as_ref().map(|operation| (method, operation)))
    .collect()
}

#[test]
fn the_document_builds_and_declares_openapi_3_1() {
    let document = document();

    assert!(matches!(document.openapi, OpenApiVersion::Version31));
    assert!(!document.paths.paths.is_empty());
}

/// One path item per mounted route literal, `/ws` excepted.
#[test]
fn every_mounted_literal_but_the_socket_has_a_path_item() {
    let document = document();

    assert_eq!(document.paths.paths.len(), MOUNTED_PATHS);
    assert!(!document.paths.paths.contains_key("/ws"));
}

/// Twenty-seven operations over twenty-three path items — four literals serve two methods
/// each, and the two documentation reads serve one each.
#[test]
fn the_operation_count_matches_the_router() {
    let total: usize = document()
        .paths
        .paths
        .values()
        .map(|item| operations(item).len())
        .sum();

    assert_eq!(total, 27);
}

/// The document describes the route that serves it (spec criterion 13).
#[test]
fn the_document_describes_the_route_that_serves_it() {
    let document = document();
    let item = document
        .paths
        .paths
        .get("/openapi.json")
        .expect("the document describes its own route");

    let methods: Vec<&str> = operations(item)
        .into_iter()
        .map(|(method, _)| method)
        .collect();
    assert_eq!(methods, ["get"]);

    let operation = item.get.as_ref().expect("the one operation is the GET");
    let statuses: Vec<&str> = operation
        .responses
        .responses
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(statuses, ["200", "404", "429"]);
}

/// The document describes the page that renders it, and describes it as what it is: one
/// `GET` answering HTML, plus the 404 a deployment with the documentation switched off
/// answers and the 429 every public read can answer.
#[test]
fn the_document_describes_the_page_that_renders_it() {
    let document = document();
    let item = document
        .paths
        .paths
        .get("/docs")
        .expect("the document describes the page");

    let methods: Vec<&str> = operations(item)
        .into_iter()
        .map(|(method, _)| method)
        .collect();
    assert_eq!(methods, ["get"]);

    let operation = item.get.as_ref().expect("the one operation is the GET");
    let statuses: Vec<&str> = operation
        .responses
        .responses
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(statuses, ["200", "404", "429"]);
}

/// The page and the policy that governs it name **one** origin, and it is the same one.
#[test]
fn the_page_and_its_policy_name_the_same_one_origin() {
    assert!(
        PAGE.contains(RENDERER_ORIGIN),
        "the page does not load its renderer from the origin the policy admits"
    );
    assert_eq!(
        PAGE.matches("https://").count(),
        1,
        "the page names an origin other than the one the policy admits"
    );

    for directive in ["script-src", "style-src", "font-src"] {
        assert!(
            CONTENT_SECURITY_POLICY.contains(&format!("{directive} ")),
            "the policy has no {directive}"
        );
    }
    assert_eq!(
        CONTENT_SECURITY_POLICY.matches("https://").count(),
        CONTENT_SECURITY_POLICY.matches(RENDERER_ORIGIN).count(),
        "the policy admits an origin the page does not use: {CONTENT_SECURITY_POLICY}"
    );
}

/// No `servers` list: the document is served by the instance it describes, and a wrong
/// base URL is worse than none (technical-spec §8).
#[test]
fn there_is_no_servers_list() {
    assert!(document().servers.is_none());
}

/// Exactly one scheme, HTTP bearer. Anything that could carry a token in a query
/// parameter or a cookie would be a credential in a place this API never accepts one.
#[test]
fn there_is_exactly_one_security_scheme_and_it_is_bearer() {
    let document = document();
    let components = document.components.expect("components are registered");

    assert_eq!(components.security_schemes.len(), 1);

    match components
        .security_schemes
        .get(BEARER_SCHEME)
        .expect("the bearer scheme is registered under its name")
    {
        SecurityScheme::Http(http) => {
            assert!(matches!(http.scheme, HttpAuthScheme::Bearer));
            assert_eq!(http.bearer_format.as_deref(), Some("JWT"));
        }
        _ => panic!("the one security scheme must be HTTP bearer"),
    }
}

/// Every operation behind the guard requires the bearer; no public one does.
#[test]
fn the_guarded_operations_and_only_those_require_the_bearer() {
    const GUARDED: &[&str] = &[
        "/api/users/me",
        "/api/uploads",
        "/api/admin/lookups",
        "/api/admin/lookups/{id}",
        "/api/admin/languages",
        "/api/admin/languages/{code}",
        "/api/admin/languages/{code}/default",
        "/api/admin/resource-keys",
        "/api/admin/resource-keys/{id}/values",
        "/api/admin/resource-keys/{id}",
    ];

    for (path, item) in &document().paths.paths {
        let guarded = GUARDED.contains(&path.as_str());

        for (method, operation) in operations(item) {
            let requirements = operation.security.as_deref().unwrap_or_default();

            assert_eq!(
                !requirements.is_empty(),
                guarded,
                "{method} {path}: security requirement does not match its surface"
            );

            for requirement in requirements {
                let requirement =
                    serde_json::to_value(requirement).expect("a requirement serializes");

                assert!(
                    requirement.get(BEARER_SCHEME).is_some(),
                    "{method} {path}: names a scheme that is not registered"
                );
            }
        }
    }
}

/// Every operation carries text written for a client developer — both halves, because a
/// missing one is where a handler's internal doc comment would otherwise land.
#[test]
fn every_operation_has_a_summary_and_a_description() {
    for (path, item) in &document().paths.paths {
        for (method, operation) in operations(item) {
            assert!(operation.summary.is_some(), "{method} {path}: no summary");
            assert!(
                operation.description.is_some(),
                "{method} {path}: no description"
            );
        }
    }
}

/// `/ws` is absent from `paths` but named in the preamble, so a reader of the raw JSON
/// still finds the socket and its contract (technical-spec §3.5).
#[test]
fn the_preamble_points_at_the_socket() {
    let description = document()
        .info
        .description
        .expect("the document has a description");

    assert!(description.contains("/ws"));
    assert!(description.contains("README §Realtime WebSocket"));
}

/// The nine shared error responses are registered, so the operations' references resolve.
#[test]
fn the_shared_error_responses_are_registered() {
    let document = document();
    let components = document.components.expect("components are registered");

    for name in [
        "Unauthorized",
        "Forbidden",
        "NotFound",
        "Conflict",
        "PayloadTooLarge",
        "UnsupportedMediaType",
        "UnprocessableEntity",
        "TooManyRequests",
        "InternalServerError",
    ] {
        assert!(
            components.responses.contains_key(name),
            "the shared {name} response is missing"
        );
    }
}

/// Markers of maintainer prose — text written for whoever maintains this crate rather
/// than for whoever calls the API (spec criterion 12).
const MAINTAINER_PROSE: &[&str] = &["\u{a7}", "[HARD]", "crate::", "[`", "](", "\\["];

/// Every description the document carries **outside `info`**, with the JSON pointer it
/// sits at so a failure names the schema or operation to fix.
fn descriptions(value: &serde_json::Value, at: String, found: &mut Vec<(String, String)>) {
    match value {
        serde_json::Value::Object(fields) => {
            for (key, child) in fields {
                if key == "description"
                    && let Some(text) = child.as_str()
                {
                    found.push((format!("{at}/{key}"), text.to_owned()));
                }

                descriptions(child, format!("{at}/{key}"), found);
            }
        }
        serde_json::Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                descriptions(child, format!("{at}/{index}"), found);
            }
        }
        _ => {}
    }
}

/// `true` when `text` contains a capital `D` immediately followed by a digit — a decision
/// number, which no wire description has any use for.
fn cites_a_decision(text: &str) -> bool {
    text.as_bytes()
        .windows(2)
        .any(|pair| pair[0] == b'D' && pair[1].is_ascii_digit())
}

/// Every schema, parameter and operation description is written for a client developer.
#[test]
fn no_description_is_written_for_the_maintainer() {
    let document = serde_json::to_value(document()).expect("it serializes");
    let mut found = Vec::new();

    for section in ["paths", "components"] {
        if let Some(value) = document.get(section) {
            descriptions(value, format!("/{section}"), &mut found);
        }
    }

    assert!(
        found.len() > 100,
        "expected the document to carry descriptions at all, found {}",
        found.len()
    );

    for (at, text) in &found {
        for needle in FORBIDDEN.iter().chain(MAINTAINER_PROSE) {
            assert!(!text.contains(needle), "{at} contains {needle:?}: {text}");
        }

        assert!(
            !cites_a_decision(text),
            "{at} cites a decision number: {text}"
        );
    }
}

/// Nothing in the document describes this repository.
#[test]
fn the_document_leaks_nothing_internal() {
    let serialized = serde_json::to_string_pretty(&document()).expect("it serializes");

    for needle in FORBIDDEN {
        assert!(
            !serialized.contains(needle),
            "the serialized document contains {needle:?}"
        );
    }
}
