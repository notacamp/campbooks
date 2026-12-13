//! The CLI reads the API's answers by field name. These tests keep those
//! names in step with `openapi/openapi.json`: a renamed field fails here, not
//! in a person's terminal (the CLI's version of "clients never hand-write API
//! types").

use serde_json::Value;

use crate::{
    net::Problem,
    read::{
        Address, AttentionList, BandReason, ConversationList, ConversationSummary, EventList,
        EventView, ItemView, NeedView, RecordRef, TaskList, TaskView,
    },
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
fn the_fields_the_day_commands_read_exist_in_the_api() {
    let document = openapi();
    let record = || RecordRef {
        kind: String::new(),
        id: String::new(),
    };
    assert_known(&document, "RecordRef", &fields(&record()));
    assert_known(
        &document,
        "ItemView",
        &fields(&ItemView {
            record: record(),
            reason: String::new(),
            band: None,
            band_reason: None,
            due_on: None,
            overdue: false,
        }),
    );
    assert_known(
        &document,
        "BandReason",
        &fields(&BandReason {
            rule: String::new(),
            days: None,
            on: None,
        }),
    );
    assert_known(
        &document,
        "AttentionList",
        &fields(&AttentionList {
            items: vec![],
            counts: Value::Null,
            tasks_elsewhere: None,
        }),
    );
}

#[test]
fn the_conversation_task_and_event_fields_exist_in_the_api() {
    let document = openapi();
    assert_known(
        &document,
        "Address",
        &fields(&Address {
            address: String::new(),
            name: None,
        }),
    );
    assert_known(
        &document,
        "NeedView",
        &fields(&NeedView {
            reason: String::new(),
        }),
    );
    assert_known(
        &document,
        "ConversationSummary",
        &fields(&ConversationSummary {
            id: String::new(),
            subject: String::new(),
            unread_count: 0,
            last_message_at: String::new(),
            latest_from: None,
            latest_from_you: false,
            need: None,
        }),
    );
    assert_known(
        &document,
        "ConversationList",
        &fields(&ConversationList {
            conversations: vec![],
            next_cursor: None,
        }),
    );
    assert_known(
        &document,
        "TaskView",
        &fields(&TaskView {
            id: String::new(),
            title: String::new(),
            overdue: false,
            due_on: None,
            plan: String::new(),
            plan_on: None,
        }),
    );
    assert_known(&document, "TaskList", &fields(&TaskList { tasks: vec![] }));
    assert_known(
        &document,
        "EventView",
        &fields(&EventView {
            id: String::new(),
            title: String::new(),
            all_day: false,
            starts: String::new(),
            ends: String::new(),
            place: None,
        }),
    );
    assert_known(
        &document,
        "EventList",
        &fields(&EventList {
            events: vec![],
            truncated: false,
        }),
    );
}

/// The query parameters of `GET path` in the OpenAPI document.
fn query_names(document: &Value, path: &str) -> Vec<String> {
    document["paths"][path]["get"]["parameters"]
        .as_array()
        .unwrap_or_else(|| panic!("no GET {path}"))
        .iter()
        .filter(|parameter| parameter["in"] == "query")
        .filter_map(|parameter| parameter["name"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn the_day_endpoints_take_the_parameters_the_cli_sends() {
    let document = openapi();
    let base = "/api/v1/w/{workspace_id}";
    let want: [(&str, &str, &[&str]); 4] = [
        ("attention", "attention:read", &["state", "utc_offset"]),
        (
            "conversations",
            "conversations:read",
            &["stream", "cursor", "limit", "ids"],
        ),
        (
            "tasks",
            "tasks:read",
            &[
                "state",
                "due_from",
                "due_to",
                "overdue",
                "undated",
                "ids",
                "utc_offset",
            ],
        ),
        ("schedule/events", "schedule:read", &["from", "to"]),
    ];
    for (resource, scope, names) in want {
        let path = format!("{base}/{resource}");
        let known = query_names(&document, &path);
        for name in names {
            assert!(
                known.iter().any(|known| known == name),
                "GET {resource} has no ?{name}"
            );
        }
        assert_eq!(
            document["paths"][&path]["get"]["security"][0]["bearer"][0], scope,
            "{resource} needs {scope}"
        );
    }
}

#[test]
fn the_endpoints_the_cli_calls_exist() {
    let document = openapi();
    assert!(document["paths"]["/api/v1/workspaces"]["get"].is_object());
    assert!(document["paths"]["/api/v1/w/{workspace_id}/conversations"]["get"].is_object());
    let scopes = &document["paths"]["/api/v1/workspaces"]["get"]["security"][0]["bearer"];
    assert_eq!(scopes[0], "workspaces:read", "login asks for it by default");
}
