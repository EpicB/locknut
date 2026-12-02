use super::*;

/// A stand-in element with two fields of its own, one of them camelCased, so an assertion on
/// the whole body can tell the wrapper's keys from the element's — and so a `rename_all`
/// dropped from either level is a different failure.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: i64,
    display_name: String,
}

fn row(id: i64, display_name: &str) -> Row {
    Row {
        id,
        display_name: display_name.to_owned(),
    }
}

/// A page of two rows out of fifty-seven matches — the page and the count deliberately
/// disagree, because that is the case a wrapper reporting `data.len()` would pass.
fn second_page() -> Page<Row> {
    Page {
        data: vec![row(11, "eleventh"), row(12, "twelfth")],
        total_count: 57,
    }
}

#[test]
fn a_populated_page_serializes_to_exactly_data_then_total_count() {
    let json = serde_json::to_string(&second_page()).expect("the page serializes");

    assert_eq!(
        json,
        r#"{"data":[{"id":11,"displayName":"eleventh"},{"id":12,"displayName":"twelfth"}],"totalCount":57}"#,
        "the wire keys are camelCase, in declaration order"
    );
}

#[test]
fn an_empty_page_is_an_empty_array_and_a_zero_count_rather_than_null() {
    let json = serde_json::to_string(&Page::<Row> {
        data: Vec::new(),
        total_count: 0,
    })
    .expect("the page serializes");

    assert_eq!(json, r#"{"data":[],"totalCount":0}"#);
}

#[test]
fn a_page_echoes_back_nothing_the_client_sent() {
    let value = serde_json::to_value(second_page()).expect("the page serializes");
    let object = match value {
        serde_json::Value::Object(map) => map,
        other => panic!("a page serializes to a JSON object, got {other}"),
    };

    let keys: Vec<&str> = object.keys().map(String::as_str).collect();

    assert_eq!(
        keys,
        vec!["data", "totalCount"],
        "exactly the two wire fields — no pageIndex or pageSize (the client sent them), no \
         pageCount or hasNext (derivable, and the rounding rule belongs in one codebase)"
    );
}

#[test]
fn the_total_count_is_the_match_count_and_not_the_page_length() {
    let page = second_page();

    assert_eq!(page.data.len(), 2);
    assert_eq!(page.total_count, 57);
}

#[test]
fn the_conversion_from_a_data_table_carries_both_fields_and_adds_none() {
    let table = DataTable {
        data: vec![row(1, "only")],
        total_count: 1,
    };

    let page: Page<Row> = table.into();

    assert_eq!(
        page,
        Page {
            data: vec![row(1, "only")],
            total_count: 1,
        }
    );
}

#[test]
fn an_empty_data_table_converts_to_the_empty_page_body() {
    let empty: Page<Row> = DataTable {
        data: Vec::new(),
        total_count: 0,
    }
    .into();

    let json = serde_json::to_string(&empty).expect("the page serializes");

    assert_eq!(json, r#"{"data":[],"totalCount":0}"#);
}

/// The one name the generic takes in the document, pinned where the generic lives.
#[test]
fn the_page_schema_is_named_for_its_one_instantiation() {
    use utoipa::OpenApi;

    use crate::core::dtos::ResourceKeyDetail;

    #[derive(OpenApi)]
    #[openapi(components(schemas(Page<ResourceKeyDetail>)))]
    struct OneInstantiation;

    let components = OneInstantiation::openapi()
        .components
        .expect("registering a schema gives the document components");
    let names: Vec<&str> = components.schemas.keys().map(String::as_str).collect();

    assert_eq!(
        names,
        vec!["Page_ResourceKeyDetail"],
        "the composed name of the only instantiation this API has"
    );

    let page = serde_json::to_value(&components.schemas["Page_ResourceKeyDetail"])
        .expect("the schema serializes");

    assert_eq!(page["type"], "object");
    assert!(page["properties"]["totalCount"].is_object());
    assert_eq!(page["properties"]["data"]["type"], "array");
    assert_eq!(page["properties"]["data"]["items"]["type"], "object");
}
