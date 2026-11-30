//! The CLI reads the API's answers by field name. These tests keep those
//! names in step with `openapi/openapi.json`: a renamed field fails here, not
//! in a person's terminal (the CLI's version of "clients never hand-write API
//! types").

use serde_json::Value;

use crate::{
    net::Problem,
    workspaces::{List, View},
};

fn openapi() -> Value {
    serde_json::from_str(include_str!("../../../openapi/openapi.json")).unwrap()
}

/// The property names of `schema` in the OpenAPI document.
fn properties(document: &Value, schema: &str) -> Vec<String> {
    document["components"]["schemas"][schema]["properties"]
        .as_object()
        .unwrap_or_else(|| panic!("no schema {schema}"))
        .keys()
        .cloned()
        .collect()
}

/// The names of the fields a struct reads, from its serialization.
fn fields<T: serde::Serialize>(value: &T) -> Vec<String> {
    serde_json::to_value(value)
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

fn assert_known(document: &Value, schema: &str, read: &[String]) {
    let known = properties(document, schema);
    for field in read {
        assert!(
            known.contains(field),
            "the CLI reads {schema}.{field}, which openapi.json does not have"
        );
    }
}

#[test]
fn the_fields_the_cli_reads_exist_in_the_api() {
    let document = openapi();
    assert_known(
        &document,
        "WorkspaceList",
        &fields(&List { workspaces: vec![] }),
    );
    assert_known(
        &document,
        "WorkspaceView",
        &fields(&View {
            id: String::new(),
            name: String::new(),
            kind: None,
            role: None,
        }),
    );
    assert_known(&document, "Problem", &fields(&Problem::default()));
}

#[test]
fn the_endpoints_the_cli_calls_exist() {
    let document = openapi();
    assert!(document["paths"]["/api/v1/workspaces"]["get"].is_object());
    assert!(document["paths"]["/api/v1/w/{workspace_id}/conversations"]["get"].is_object());
    let scopes = &document["paths"]["/api/v1/workspaces"]["get"]["security"][0]["bearer"];
    assert_eq!(scopes[0], "workspaces:read", "login asks for it by default");
}
