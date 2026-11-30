//! The catalogue, invoke-by-id and the idempotency layer, through a small
//! test API composed exactly as the server composes the modules.

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, State},
    http::{Request, StatusCode, header},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use utoipa_axum::{router::OpenApiRouter, routes};

use super::*;
use crate::{
    auth::{Principal, PrincipalKind, Scope, ScopeName, Scoped},
    idempotency::{self, PruneIdempotency},
    jobs::{EnqueueOptions, Registry, Worker, enqueue},
    testing::{self, TestIdp},
};

struct TestWrite;
impl ScopeName for TestWrite {
    const NAME: &'static str = "test:write";
    const DESCRIPTION: &'static str = "Change test notes.";
}

struct TestRead;
impl ScopeName for TestRead {
    const NAME: &'static str = "test:read";
    const DESCRIPTION: &'static str = "Read test notes.";
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
struct ArchiveInput {
    reason: String,
}

/// Archive a note. Answers a fresh run id, so a replay is recognisable.
#[utoipa::path(
    post,
    path = "/api/v1/test/notes/{id}/archive",
    operation_id = "test.archive",
    params(("id" = String, Path)),
    request_body = ArchiveInput,
    security(("bearer" = ["test:write"])),
    extensions(("x-campbooks" = json!(Operation::command(Risk::Low)
        .undo("test.unarchive")
        .automation()
        .assistant()
        .records(["test.note"])))),
    responses((status = CREATED, body = Value)),
)]
async fn archive(
    Scoped { principal, .. }: Scoped<TestWrite>,
    Path(id): Path<String>,
    Json(input): Json<ArchiveInput>,
) -> (
    StatusCode,
    [(header::HeaderName, &'static str); 1],
    Json<Value>,
) {
    (
        StatusCode::CREATED,
        [(header::LOCATION, "/api/v1/test/notes/archived")],
        Json(json!({
            "id": id,
            "reason": input.reason,
            "by": principal.subject,
            "run": uuid::Uuid::now_v7(),
        })),
    )
}

/// Unarchive a note (the undo of `test.archive`). Rules may not call it.
#[utoipa::path(
    post,
    path = "/api/v1/test/notes/{id}/unarchive",
    operation_id = "test.unarchive",
    params(("id" = String, Path)),
    security(("bearer" = ["test:write"])),
    extensions(("x-campbooks" = json!(Operation::command(Risk::Low)
        .assistant()
        .records(["test.note"])))),
    responses((status = OK, body = Value)),
)]
async fn unarchive(_: Scoped<TestWrite>, Path(id): Path<String>) -> Json<Value> {
    Json(json!({ "id": id }))
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    label: Option<String>,
    limit: Option<u32>,
}

/// List notes; echoes its query.
#[utoipa::path(
    get,
    path = "/api/v1/test/notes",
    operation_id = "test.list_notes",
    params(("label" = Option<String>, Query), ("limit" = Option<u32>, Query)),
    security(("bearer" = ["test:read"])),
    extensions(("x-campbooks" = json!(Operation::query().assistant().records(["test.note"])))),
    responses((status = OK, body = Value)),
)]
async fn list_notes(_: Scoped<TestRead>, Query(query): Query<ListQuery>) -> Json<Value> {
    Json(json!({ "label": query.label, "limit": query.limit }))
}

/// Delete a note: high risk.
#[utoipa::path(
    delete,
    path = "/api/v1/test/w/{workspace_id}/notes/{id}",
    operation_id = "test.delete_note",
    params(("workspace_id" = String, Path), ("id" = String, Path)),
    security(("bearer" = ["test:write"])),
    extensions(("x-campbooks" = json!(Operation::command(Risk::High)
        .automation()
        .assistant()
        .records(["test.note"])))),
    responses((status = OK, body = Value)),
)]
async fn delete_note(
    _: Scoped<TestWrite>,
    Path((workspace, id)): Path<(String, String)>,
) -> Json<Value> {
    Json(json!({ "workspace": workspace, "id": id }))
}

/// Issue a secret, shown in this answer only.
#[utoipa::path(
    post,
    path = "/api/v1/test/secrets",
    operation_id = "test.issue_secret",
    security(("bearer" = ["test:write"])),
    extensions(("x-campbooks" = json!(Operation::command(Risk::High)
        .secret_once()
        .records(["test.secret"])))),
    responses((status = CREATED, body = Value)),
)]
async fn issue_secret(_: Scoped<TestWrite>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::CREATED,
        Json(json!({ "secret": uuid::Uuid::now_v7().to_string() })),
    )
}

/// Send the caller on to a secret link: a redirect whose `Location` is the
/// secret.
#[utoipa::path(
    post,
    path = "/api/v1/test/links",
    operation_id = "test.issue_link",
    security(("bearer" = ["test:write"])),
    extensions(("x-campbooks" = json!(Operation::command(Risk::High)
        .secret_once()
        .records(["test.secret"])))),
    responses((status = SEE_OTHER)),
)]
async fn issue_link(_: Scoped<TestWrite>) -> (StatusCode, [(header::HeaderName, String); 1]) {
    (
        StatusCode::SEE_OTHER,
        [(
            header::LOCATION,
            format!("https://app.example.com/accept/{}", uuid::Uuid::now_v7()),
        )],
    )
}

/// Take a while, then answer with a fresh run id (a request still in flight
/// when another arrives with its key).
#[utoipa::path(
    post,
    path = "/api/v1/test/slow",
    operation_id = "test.slow",
    security(("bearer" = ["test:write"])),
    extensions(("x-campbooks" = json!(Operation::command(Risk::Low).records(["test.note"])))),
    responses((status = CREATED, body = Value)),
)]
async fn slow(_: Scoped<TestWrite>) -> (StatusCode, Json<Value>) {
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    (
        StatusCode::CREATED,
        Json(json!({ "run": uuid::Uuid::now_v7() })),
    )
}

/// Answer an event stream that sends one frame and then never ends (a
/// streamed reply still being written).
#[utoipa::path(
    post,
    path = "/api/v1/test/events",
    operation_id = "test.events",
    security(("bearer" = ["test:write"])),
    extensions(("x-campbooks" = json!(Operation::command(Risk::Low).records(["test.note"])))),
    responses((status = OK, content_type = "text/event-stream", body = String)),
)]
async fn events(_: Scoped<TestWrite>) -> axum::response::Response {
    use futures_util::StreamExt as _;
    let frames = futures_util::stream::once(async {
        Ok::<_, std::convert::Infallible>(bytes::Bytes::from_static(b"data: one\n\n"))
    })
    .chain(futures_util::stream::pending());
    axum::response::Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(frames))
        .unwrap()
}

/// Reasons of the test operations.
static TEST_MESSAGES: crate::i18n::Catalogue =
    crate::i18n::Catalogue::new("test", [r#"{"errors": {"flaky": "Busy ({{run}})"}}"#; 4]);

/// Always fails with 503.
#[utoipa::path(
    post,
    path = "/api/v1/test/flaky",
    operation_id = "test.flaky",
    security(("bearer" = ["test:write"])),
    extensions(("x-campbooks" = json!(Operation::command(Risk::Low).automation()))),
    responses((status = SERVICE_UNAVAILABLE)),
)]
async fn flaky(_: Scoped<TestWrite>) -> crate::Error {
    crate::Error::Unavailable(
        TEST_MESSAGES
            .reason("flaky")
            .arg("run", uuid::Uuid::now_v7().to_string()),
    )
}

/// Edit a box inside a workspace: checks the box (a container) like a
/// module's handler, and notes it for the idempotency layer.
#[utoipa::path(
    post,
    path = "/api/v1/w/{workspace_id}/boxes/{id}/edit",
    operation_id = "test.edit_box",
    params(("workspace_id" = String, Path), ("id" = String, Path)),
    security(("bearer" = ["test:write"])),
    extensions(("x-campbooks" = json!(Operation::command(Risk::Low).records(["test.box"])))),
    responses((status = OK, body = Value)),
)]
async fn edit_box(
    State(state): State<AppState>,
    workspace: crate::tenancy::Workspace<TestWrite>,
    Path(path): Path<(String, String)>,
) -> Result<Json<Value>, crate::Error> {
    let id = path.1;
    let container = crate::RecordRef::new("test.box", &id);
    if !state
        .visibility
        .container_visible(&state.db, &workspace.access, &container)
        .await?
    {
        return Err(crate::Error::NotFound);
    }
    idempotency::checked_container(container);
    Ok(Json(json!({ "box": id, "run": uuid::Uuid::now_v7() })))
}

#[derive(Debug, Deserialize, utoipa::ToSchema)]
struct LookInput {
    title: String,
}

#[derive(Debug, Deserialize)]
struct VersionQuery {
    version: Option<u32>,
}

/// Look into a box: a read with a body and a query parameter, run in a
/// workspace, that MCP agents may call. Echoes its inputs and who ran it.
#[utoipa::path(
    post,
    path = "/api/v1/w/{workspace_id}/boxes/{id}/look",
    operation_id = "test.look_into_box",
    params(
        ("workspace_id" = String, Path),
        ("id" = String, Path),
        ("version" = Option<u32>, Query),
    ),
    request_body = LookInput,
    security(("bearer" = ["test:read"])),
    extensions(("x-campbooks" = json!(Operation::body_query()
        .assistant()
        .mcp()
        .records(["test.box"])))),
    responses((status = OK, body = Value)),
)]
async fn look_into_box(
    workspace: crate::tenancy::Workspace<TestRead>,
    Path(path): Path<(String, String)>,
    Query(query): Query<VersionQuery>,
    Json(input): Json<LookInput>,
) -> Json<Value> {
    let context = crate::tracking::current();
    Json(json!({
        "box": path.1,
        "title": input.title,
        "version": query.version,
        "own": workspace.on_own_request(),
        "invoked_by": workspace.invoked_by.map(|caller| caller.to_string()),
        "actor": context.as_ref().map(|c| json!(c.actor)),
        "on_behalf_of": context.as_ref().map(|c| json!(c.on_behalf_of)),
    }))
}

fn api() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(edit_box))
        .routes(routes!(look_into_box))
        .routes(routes!(archive))
        .routes(routes!(unarchive))
        .routes(routes!(list_notes))
        .routes(routes!(delete_note))
        .routes(routes!(flaky))
        .routes(routes!(issue_secret))
        .routes(routes!(issue_link))
        .routes(routes!(slow))
        .routes(routes!(events))
}

/// The test API over `state`: the HTTP router and the state that invokes
/// through it.
fn app(state: AppState) -> (Router, AppState) {
    let Composed { routes, state, .. } = compose(api(), state);
    (routes.with_state(state.clone()), state)
}

fn principal(scopes: &[&str]) -> Principal {
    Principal {
        subject: "user-1".to_owned(),
        kind: PrincipalKind::User,
        client_id: None,
        scopes: scopes.iter().map(|s| Scope::new(*s)).collect(),
        workspace: None,
        email: None,
        email_verified: false,
        name: None,
        expires_at: None,
        issued_at: None,
        auth_time: None,
        sign_in: None,
    }
}

fn status(error: &InvokeError) -> Option<StatusCode> {
    match error {
        InvokeError::Failed { status, .. } => Some(*status),
        _ => None,
    }
}

// --- catalogue ------------------------------------------------------------

#[test]
fn catalogue_reads_ids_metadata_and_routes() {
    let (_, spec) = api().split_for_parts();
    let catalogue = Catalogue::from_openapi(&spec);
    assert_eq!(catalogue.len(), 11);
    assert!(catalogue.get("test.issue_secret").unwrap().secret_once());
    assert!(!catalogue.get("test.archive").unwrap().secret_once());

    let archive = catalogue.get("test.archive").unwrap();
    assert_eq!(archive.method, axum::http::Method::POST);
    assert_eq!(archive.path, "/api/v1/test/notes/{id}/archive");
    assert_eq!(archive.scopes, ["test:write"]);
    assert!(archive.has_body && archive.mutates());
    assert_eq!(archive.path_params().collect::<Vec<_>>(), ["id"]);
    let meta = archive.meta.as_ref().unwrap();
    assert_eq!(meta.undo.as_deref(), Some("test.unarchive"));
    assert_eq!(meta.records, ["test.note"]);
    assert!(meta.allows(Caller::Automation) && meta.allows(Caller::Assistant));

    assert!(!meta.allows(Caller::Mcp), "MCP is opted in on its own");
    assert!(archive.query_params.is_empty());

    let list = catalogue.get("test.list_notes").unwrap();
    assert!(!list.mutates() && !list.has_body);
    assert!(!list.meta.as_ref().unwrap().allows(Caller::Automation));
    assert_eq!(list.query_params, ["label", "limit"]);

    let look = catalogue.get("test.look_into_box").unwrap();
    assert!(look.has_body && !look.mutates());
    assert_eq!(look.query_params, ["version"]);
    assert!(look.meta.as_ref().unwrap().allows(Caller::Mcp));

    let method = axum::http::Method::POST;
    assert_eq!(
        catalogue
            .route(&method, "/api/v1/test/notes/{id}/archive")
            .map(|op| op.id.as_str()),
        Some("test.archive")
    );
    // Nested under a prefix (the web client's `/bff`).
    assert_eq!(
        catalogue
            .route(&method, "/bff/api/v1/test/notes/{id}/archive")
            .map(|op| op.id.as_str()),
        Some("test.archive")
    );
    assert!(catalogue.route(&method, "/api/v1/test/notes").is_none());
}

/// A wildcard route (axum's `{*path}`) is found by its documented template
/// (`{path}`): the BFF's proxies are named in their requests' tracking
/// context.
#[test]
fn a_wildcard_route_is_found_by_its_documented_template() {
    let catalogue = Catalogue::from_json(&json!({
        "paths": {"/bff/api/{path}": {"get": {"operationId": "bff.api_get"}}}
    }));
    assert_eq!(
        catalogue
            .route(&axum::http::Method::GET, "/bff/api/{*path}")
            .map(|op| op.id.as_str()),
        Some("bff.api_get")
    );
    assert!(
        catalogue
            .route(&axum::http::Method::POST, "/bff/api/{*path}")
            .is_none()
    );
}

#[test]
fn metadata_serializes_as_the_extension() {
    let meta = Operation::command(Risk::High)
        .undo("mail.restore")
        .assistant()
        .records(["mail.message"]);
    assert_eq!(
        serde_json::to_value(&meta).unwrap(),
        json!({
            "mutates": true,
            "undo": "mail.restore",
            "automation": false,
            "assistant": true,
            "risk": "high",
            "records": ["mail.message"],
        })
    );
    assert_eq!(
        serde_json::to_value(Operation::query()).unwrap(),
        json!({"mutates": false, "automation": false, "assistant": false, "risk": "low", "records": []})
    );
    // `mcp` is written only when it is on, and read back.
    let mcp = Operation::query().assistant().mcp();
    let value = serde_json::to_value(&mcp).unwrap();
    assert_eq!(value["mcp"], true);
    assert_eq!(serde_json::from_value::<Operation>(value).unwrap(), mcp);
}

#[test]
fn operations_without_metadata_mutate_by_method() {
    let spec = json!({ "paths": { "/x": {
        "post": { "operationId": "x.post" },
        "get": { "operationId": "x.get" },
    }}});
    let catalogue = Catalogue::from_json(&spec);
    assert!(catalogue.get("x.post").unwrap().mutates());
    assert!(!catalogue.get("x.get").unwrap().mutates());
}

// --- invoke ---------------------------------------------------------------

#[tokio::test]
async fn invokes_a_read_with_query_input() {
    let (_, state) = app(testing::state(testing::unreachable_pool()));
    let output = invoke(
        &state,
        Invocation::new(
            Caller::Assistant,
            principal(&["test:read"]),
            "test.list_notes",
            json!({ "label": "a b&c", "limit": 3 }),
        ),
    )
    .await
    .unwrap();
    assert_eq!(output.status, StatusCode::OK);
    assert_eq!(output.body, json!({ "label": "a b&c", "limit": 3 }));
    assert!(!output.replayed);
}

#[tokio::test]
async fn refuses_callers_the_operation_does_not_opt_in() {
    let (_, state) = app(testing::state(testing::unreachable_pool()));
    let error = invoke(
        &state,
        Invocation::new(
            Caller::Automation,
            principal(&["test:read"]),
            "test.list_notes",
            Value::Null,
        ),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&error, InvokeError::NotAllowed { operation, caller: Caller::Automation } if operation == "test.list_notes"),
        "{error:?}"
    );
}

/// An MCP agent's call: it may call only what opts MCP in; in a
/// workspace, the declared query parameter goes to the query and the rest
/// to the body; the handler sees a call that is not the person's own; and
/// what it tracks is the agent's, by its client id, on the person's behalf.
#[tokio::test]
async fn an_mcp_agent_calls_only_mcp_operations_never_as_the_person() {
    let switches = SwitchPorts(std::sync::Arc::default());
    let state =
        testing::state(testing::unreachable_pool()).with_membership(std::sync::Arc::new(switches));
    let (_, state) = app(state);
    let agent = "dcr_AAAAAAAAAAAAAAAAAAAAAA";
    let person = uuid::Uuid::now_v7().to_string();
    let mut principal = principal(&["test:read", "test:write"]);
    principal.subject.clone_from(&person);
    principal.client_id = Some(agent.to_owned());
    let workspace = crate::tenancy::WorkspaceId::new().to_string();
    principal.workspace = Some(workspace.clone());

    let output = invoke(
        &state,
        Invocation::new(
            Caller::Mcp,
            principal.clone(),
            "test.look_into_box",
            json!({ "id": "b1", "title": "Q3", "version": 4 }),
        )
        .in_workspace(workspace.clone()),
    )
    .await
    .unwrap();
    assert_eq!(output.body["box"], "b1");
    assert_eq!(output.body["title"], "Q3");
    assert_eq!(output.body["version"], 4);
    assert_eq!(output.body["own"], false);
    assert_eq!(output.body["invoked_by"], "mcp");
    assert_eq!(
        output.body["actor"],
        json!({ "type": "agent", "id": agent })
    );
    assert_eq!(
        output.body["on_behalf_of"],
        json!({ "type": "user", "id": person })
    );

    // An agent known by its metadata document (a URL) has no id.
    principal.client_id = Some("https://agent.example.com/client.json".to_owned());
    let output = invoke(
        &state,
        Invocation::new(
            Caller::Mcp,
            principal.clone(),
            "test.look_into_box",
            json!({ "id": "b1", "title": "Q3" }),
        )
        .in_workspace(workspace.clone()),
    )
    .await
    .unwrap();
    assert_eq!(output.body["actor"], json!({ "type": "agent" }));
    assert_eq!(output.body["version"], Value::Null);

    for operation in ["test.archive", "test.list_notes", "test.delete_note"] {
        let error = invoke(
            &state,
            Invocation::new(Caller::Mcp, principal.clone(), operation, json!({}))
                .idempotency_key("k")
                .confirmed(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(
                &error,
                InvokeError::NotAllowed {
                    caller: Caller::Mcp,
                    ..
                }
            ),
            "{operation}: {error:?}"
        );
    }
}

/// An MCP agent's call runs only in the workspace its principal is bound
/// to: another, or none, is refused before dispatch.
#[tokio::test]
async fn an_mcp_call_runs_only_in_the_agents_workspace() {
    let switches = SwitchPorts(std::sync::Arc::default());
    let state =
        testing::state(testing::unreachable_pool()).with_membership(std::sync::Arc::new(switches));
    let (_, state) = app(state);
    let mut principal = principal(&["test:read"]);
    principal.subject = uuid::Uuid::now_v7().to_string();
    let workspace = crate::tenancy::WorkspaceId::new().to_string();
    principal.workspace = Some(workspace.clone());
    // Only in the workspace its principal is bound to: another, or none,
    // is refused before dispatch.
    for elsewhere in [Some(crate::tenancy::WorkspaceId::new().to_string()), None] {
        let mut call = Invocation::new(
            Caller::Mcp,
            principal.clone(),
            "test.look_into_box",
            json!({ "id": "b1", "title": "Q3" }),
        );
        call.workspace = elsewhere;
        let error = invoke(&state, call).await.unwrap_err();
        assert!(
            matches!(
                &error,
                InvokeError::NotAllowed {
                    caller: Caller::Mcp,
                    ..
                }
            ),
            "{error:?}"
        );
    }
    let mut unbound = principal.clone();
    unbound.workspace = None;
    let error = invoke(
        &state,
        Invocation::new(
            Caller::Mcp,
            unbound,
            "test.look_into_box",
            json!({ "id": "b1", "title": "Q3" }),
        )
        .in_workspace(workspace.clone()),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&error, InvokeError::NotAllowed { .. }),
        "{error:?}"
    );

    invoke(
        &state,
        Invocation::new(
            Caller::Mcp,
            principal,
            "test.look_into_box",
            json!({ "id": "b1", "title": "Q3" }),
        )
        .in_workspace(workspace),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn a_missing_scope_fails_as_over_http() {
    let (_, state) = app(testing::state(testing::unreachable_pool()));
    let error = invoke(
        &state,
        Invocation::new(
            Caller::Assistant,
            principal(&["test:write"]),
            "test.list_notes",
            Value::Null,
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(status(&error), Some(StatusCode::FORBIDDEN), "{error:?}");
    let InvokeError::Failed { problem, .. } = error else {
        unreachable!()
    };
    assert_eq!(problem["code"], "insufficient_scope");
}

#[tokio::test]
async fn refuses_unknown_unconfirmed_and_keyless_calls_before_dispatch() {
    let (_, state) = app(testing::state(testing::unreachable_pool()));
    let p = principal(&["test:write"]);

    let unknown = invoke(
        &state,
        Invocation::new(Caller::Assistant, p.clone(), "test.nope", Value::Null),
    )
    .await;
    assert!(matches!(unknown, Err(InvokeError::UnknownOperation(id)) if id == "test.nope"));

    let delete = Invocation::new(
        Caller::Automation,
        p.clone(),
        "test.delete_note",
        json!({ "id": "n1" }),
    )
    .in_workspace("ws-1")
    .idempotency_key("k1");
    let unconfirmed = invoke(&state, delete.clone()).await;
    assert!(matches!(
        unconfirmed,
        Err(InvokeError::ConfirmationRequired(id)) if id == "test.delete_note"
    ));

    let keyless = invoke(
        &state,
        Invocation::new(
            Caller::Automation,
            p.clone(),
            "test.archive",
            json!({ "id": "n1", "reason": "done" }),
        ),
    )
    .await;
    assert!(matches!(
        keyless,
        Err(InvokeError::IdempotencyKeyRequired(id)) if id == "test.archive"
    ));

    let not_an_object = invoke(
        &state,
        Invocation::new(Caller::Assistant, p.clone(), "test.list_notes", json!([1])),
    )
    .await;
    assert!(matches!(not_an_object, Err(InvokeError::InvalidInput(_))));

    let missing_param = invoke(
        &state,
        Invocation::new(
            Caller::Automation,
            p,
            "test.archive",
            json!({ "reason": "done" }),
        )
        .idempotency_key("k2"),
    )
    .await;
    assert!(
        matches!(&missing_param, Err(InvokeError::InvalidInput(m)) if m.contains("`id`")),
        "{missing_param:?}"
    );
}

#[tokio::test]
async fn without_installed_operations_nothing_runs() {
    let state = testing::state(testing::unreachable_pool());
    let error = invoke(
        &state,
        Invocation::new(
            Caller::Assistant,
            principal(&[]),
            "test.list_notes",
            Value::Null,
        ),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InvokeError::NotInstalled));
}

#[sqlx::test(migrations = "../../migrations")]
async fn invokes_a_mutation_once_per_key(db: PgPool) {
    let (_, state) = app(testing::state(db));
    let call = || {
        Invocation::new(
            Caller::Automation,
            principal(&["test:write"]),
            "test.archive",
            json!({ "id": "n/1", "reason": "done" }),
        )
        .idempotency_key("rule-7:event-42")
    };
    let first = invoke(&state, call()).await.unwrap();
    assert_eq!(first.status, StatusCode::CREATED);
    assert_eq!(first.body["id"], "n/1");
    assert_eq!(first.body["reason"], "done");
    assert_eq!(first.body["by"], "user-1");
    assert!(!first.replayed);

    let again = invoke(&state, call()).await.unwrap();
    assert!(again.replayed);
    assert_eq!(again.body, first.body);
}

#[sqlx::test(migrations = "../../migrations")]
async fn high_risk_runs_once_confirmed_and_fills_the_workspace(db: PgPool) {
    let (_, state) = app(testing::state(db));
    let output = invoke(
        &state,
        Invocation::new(
            Caller::Assistant,
            principal(&["test:write"]),
            "test.delete_note",
            json!({ "id": "n1" }),
        )
        .in_workspace("ws-1")
        .idempotency_key("k")
        .confirmed(),
    )
    .await
    .unwrap();
    assert_eq!(output.body, json!({ "workspace": "ws-1", "id": "n1" }));
}

// --- idempotency over HTTP --------------------------------------------------

struct Http {
    app: Router,
    token: String,
    idp: TestIdp,
}

async fn http(db: PgPool) -> Http {
    let idp = TestIdp::start().await;
    let (app, _) = app(idp.state(db));
    let token = idp.token(&idp.claims("test:read test:write"));
    Http { app, token, idp }
}

impl Http {
    /// The same app, called with a token for user `subject`.
    fn as_user(&self, subject: &str) -> Self {
        let mut claims = self.idp.claims("test:write");
        claims["sub"] = json!(subject);
        Self {
            app: self.app.clone(),
            token: self.idp.token(&claims),
            idp: self.idp.clone(),
        }
    }

    /// The same app, called by the same person through app `client`.
    fn through_app(&self, client: &str) -> Self {
        let mut claims = self.idp.claims("test:write");
        claims["azp"] = json!(client);
        Self {
            app: self.app.clone(),
            token: self.idp.token(&claims),
            idp: self.idp.clone(),
        }
    }

    async fn send(
        &self,
        method: &str,
        uri: &str,
        key: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {}", self.token));
        if let Some(key) = key {
            request = request.header(idempotency::HEADER, key);
        }
        let body = match body {
            Some(body) => {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            headers,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
}

const ARCHIVE: &str = "/api/v1/test/notes/n1/archive";

#[sqlx::test(migrations = "../../migrations")]
async fn replays_an_identical_request(db: PgPool) {
    let http = http(db).await;
    let body = json!({ "reason": "done" });
    let (status, headers, first) = http
        .send("POST", ARCHIVE, Some("k-1"), Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));

    let (status, headers, again) = http.send("POST", ARCHIVE, Some("k-1"), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(again, first, "the stored response, not a second run");
    assert_eq!(headers[idempotency::REPLAYED_HEADER], "true");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(headers[header::LOCATION], "/api/v1/test/notes/archived");
}

#[sqlx::test(migrations = "../../migrations")]
async fn without_a_key_every_request_runs(db: PgPool) {
    let http = http(db).await;
    let body = json!({ "reason": "done" });
    let (_, _, first) = http.send("POST", ARCHIVE, None, Some(body.clone())).await;
    let (_, _, second) = http.send("POST", ARCHIVE, None, Some(body)).await;
    assert_ne!(first["run"], second["run"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn reusing_a_key_for_another_request_is_422(db: PgPool) {
    let http = http(db).await;
    let (status, ..) = http
        .send("POST", ARCHIVE, Some("k"), Some(json!({ "reason": "a" })))
        .await;
    assert_eq!(status, StatusCode::CREATED);

    let (status, headers, problem) = http
        .send("POST", ARCHIVE, Some("k"), Some(json!({ "reason": "b" })))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(headers[header::CONTENT_TYPE], crate::error::PROBLEM_JSON);
    assert_eq!(problem["status"], 422);

    // Another operation (or path) with the same key is a different request too.
    let (status, ..) = http
        .send("POST", "/api/v1/test/notes/n1/unarchive", Some("k"), None)
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

// --- keyed request hashes (campbooks-cloud#335) ------------------------------

/// What the layer hashes of a POST to `path` with `body` (no query): the
/// input of the keyed hash, and all a plain SHA-256 used to cover.
fn hashed_input(path: &str, body: &Value) -> Vec<u8> {
    let body = body.to_string();
    let parts: [&[u8]; 4] = [b"POST\0", path.as_bytes(), b"\0\0", body.as_bytes()];
    parts.concat()
}

/// The stored request hash of `key`, read as the table's owner.
async fn stored_hash(db: &PgPool, key: &str) -> Vec<u8> {
    sqlx::query_scalar("SELECT request_hash FROM kernel.idempotency WHERE key = $1")
        .bind(key)
        .fetch_one(db)
        .await
        .unwrap()
}

/// The stored hash is the HMAC under the key derived from the instance
/// secret, never the plain SHA-256 anyone holding the database could test
/// a body's secret against; an identical retry still replays.
#[sqlx::test(migrations = "../../migrations")]
async fn the_stored_hash_is_keyed_not_a_plain_digest(db: PgPool) {
    use aws_lc_rs::digest;

    let http = http(db.clone()).await;
    let body = json!({ "reason": "hunter2" });
    let (status, _, first) = http
        .send("POST", ARCHIVE, Some("keyed"), Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::CREATED);

    let stored = stored_hash(&db, "keyed").await;
    let input = hashed_input(ARCHIVE, &body);
    let plain = digest::digest(&digest::SHA256, &input);
    assert_ne!(
        stored,
        plain.as_ref(),
        "never the plain SHA-256 of the request"
    );
    assert_eq!(
        stored,
        crate::crypto::hmac_sha256(
            &crate::crypto::derive_bytes(
                &testing::request_hash_secret(),
                idempotency::HASH_PURPOSE
            ),
            &input
        ),
    );

    let (status, headers, again) = http.send("POST", ARCHIVE, Some("keyed"), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(headers[idempotency::REPLAYED_HEADER], "true");
    assert_eq!(again, first);
}

/// Two installs with different instance secrets store different hashes for
/// one request, and neither matches the other's.
#[sqlx::test(migrations = "../../migrations")]
async fn two_installs_hash_one_request_apart(db: PgPool) {
    let http = http(db.clone()).await;
    let other = Http {
        app: app(http
            .idp
            .state(db.clone())
            .with_request_hasher(idempotency::RequestHasher::new(
                &crate::crypto::SecretKey::from_bytes([0x77; crate::crypto::SECRET_KEY_LEN]),
            )))
        .0,
        token: http.token.clone(),
        idp: http.idp.clone(),
    };
    let body = json!({ "reason": "done" });
    for (install, key) in [(&http, "one"), (&other, "two")] {
        let (status, ..) = install
            .send("POST", ARCHIVE, Some(key), Some(body.clone()))
            .await;
        assert_eq!(status, StatusCode::CREATED);
    }
    assert_ne!(stored_hash(&db, "one").await, stored_hash(&db, "two").await);

    // A retry through the install that did not hash it is refused, never
    // run again.
    let (status, headers, problem) = other.send("POST", ARCHIVE, Some("one"), Some(body)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["code"], "idempotency_key_reused");
    assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));
}

/// A row stored before the hash was keyed (its plain SHA-256), still
/// unexpired, answers a retry with 422 and is never run again: the row
/// keeps its answer and is not taken over.
#[sqlx::test(migrations = "../../migrations")]
async fn a_row_with_an_old_plain_hash_is_refused_never_run_again(db: PgPool) {
    use aws_lc_rs::digest;

    let http = http(db.clone()).await;
    let body = json!({ "reason": "done" });
    let (status, ..) = http
        .send("POST", ARCHIVE, Some("old"), Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let plain = digest::digest(&digest::SHA256, &hashed_input(ARCHIVE, &body));
    sqlx::query("UPDATE kernel.idempotency SET request_hash = $1 WHERE key = 'old'")
        .bind(plain.as_ref())
        .execute(&db)
        .await
        .unwrap();
    let before = stored(&db).await;

    let (status, headers, problem) = http.send("POST", ARCHIVE, Some("old"), Some(body)).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(problem["code"], "idempotency_key_reused");
    assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));
    assert_eq!(stored(&db).await, before, "the row is left as it was");
    assert_eq!(stored_hash(&db, "old").await, plain.as_ref());
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_key_still_in_flight_is_409(db: PgPool) {
    let http = http(db.clone()).await;
    // Another process holds the key for an identical request right now.
    let (_, _, _) = http
        .send(
            "POST",
            ARCHIVE,
            Some("busy"),
            Some(json!({ "reason": "x" })),
        )
        .await;
    sqlx::query(
        "UPDATE kernel.idempotency SET state = 'pending', response_status = NULL,
             response_body = NULL WHERE key = 'busy'",
    )
    .execute(&db)
    .await
    .unwrap();
    let (status, _, problem) = http
        .send(
            "POST",
            ARCHIVE,
            Some("busy"),
            Some(json!({ "reason": "x" })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["status"], 409);

    assert_eq!(problem["code"], "idempotency_key_in_flight");

    // Once abandoned (its process died), it is never run again: it may have
    // committed before its answer was stored (campbooks-cloud#63).
    sqlx::query(
        "UPDATE kernel.idempotency SET created_at = now() - interval '1 hour' WHERE key = 'busy'",
    )
    .execute(&db)
    .await
    .unwrap();
    let (status, headers, problem) = http
        .send(
            "POST",
            ARCHIVE,
            Some("busy"),
            Some(json!({ "reason": "x" })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "idempotency_outcome_unknown");
    assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));

    // Once expired, the key is free again.
    sqlx::query(
        "UPDATE kernel.idempotency SET expires_at = now() - interval '1 second'
          WHERE key = 'busy'",
    )
    .execute(&db)
    .await
    .unwrap();
    let (status, ..) = http
        .send(
            "POST",
            ARCHIVE,
            Some("busy"),
            Some(json!({ "reason": "x" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
}

/// A request that committed its effects, then stopped before its answer was
/// stored (simulated: the key left pending, with no answer, its process
/// gone), is never run again with its key: a retry right away hears it is
/// in flight, and once it is abandoned that its outcome is unknown
/// (campbooks-cloud#63).
#[sqlx::test(migrations = "../../migrations")]
async fn a_crash_between_the_commit_and_the_stored_answer_never_runs_twice(db: PgPool) {
    let http = http(db.clone()).await;
    let body = json!({ "reason": "x" });
    let (status, ..) = http
        .send("POST", ARCHIVE, Some("crash"), Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    // What a crash after the commit and before the store leaves.
    sqlx::query(
        "UPDATE kernel.idempotency
            SET state = 'pending', response_status = NULL, response_content_type = NULL,
                response_location = NULL, response_body = NULL
          WHERE key = 'crash'",
    )
    .execute(&db)
    .await
    .unwrap();
    let (status, _, problem) = http
        .send("POST", ARCHIVE, Some("crash"), Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(problem["code"], "idempotency_key_in_flight");
    sqlx::query(
        "UPDATE kernel.idempotency SET created_at = now() - interval '3 minutes'
          WHERE key = 'crash'",
    )
    .execute(&db)
    .await
    .unwrap();
    for _ in 0..2 {
        let (status, headers, problem) = http
            .send("POST", ARCHIVE, Some("crash"), Some(body.clone()))
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{problem}");
        assert_eq!(problem["code"], "idempotency_outcome_unknown");
        assert!(problem["run"].is_null(), "the handler did not run");
        assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));
    }
    // Another request with the key is still another request.
    let (status, ..) = http
        .send(
            "POST",
            ARCHIVE,
            Some("crash"),
            Some(json!({ "reason": "y" })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

/// Two requests with one key at once: one runs, the other hears it is in
/// flight, and a retry afterwards replays the one answer.
#[sqlx::test(migrations = "../../migrations")]
async fn concurrent_requests_with_one_key_run_once(db: PgPool) {
    let http = http(db).await;
    let (first, second) = tokio::join!(
        http.send("POST", "/api/v1/test/slow", Some("together"), None),
        async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            http.send("POST", "/api/v1/test/slow", Some("together"), None)
                .await
        },
    );
    // Exactly one ran, whichever it was; the other heard it was in flight.
    let (ran, refused) = match (first.0, second.0) {
        (StatusCode::CREATED, StatusCode::CONFLICT) => (first, second),
        (StatusCode::CONFLICT, StatusCode::CREATED) => (second, first),
        other => panic!(
            "one 201 and one 409, not {other:?}: {} / {}",
            first.2, second.2
        ),
    };
    assert_eq!(refused.2["code"], "idempotency_key_in_flight");
    let (status, headers, again) = http
        .send("POST", "/api/v1/test/slow", Some("together"), None)
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(headers[idempotency::REPLAYED_HEADER], "true");
    assert_eq!(again["run"], ran.2["run"], "it ran once");
}

#[sqlx::test(migrations = "../../migrations")]
async fn server_errors_release_the_key(db: PgPool) {
    let http = http(db.clone()).await;
    let (status, _, first) = http
        .send("POST", "/api/v1/test/flaky", Some("f"), None)
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, headers, second) = http
        .send("POST", "/api/v1/test/flaky", Some("f"), None)
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));
    assert_ne!(first["detail"], second["detail"], "ran again");
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM kernel.idempotency")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

/// An event stream is never buffered to be stored: its head arrives while
/// its body is still being written, its key is released, and a retry runs
/// again (campbooks-cloud#288).
#[sqlx::test(migrations = "../../migrations")]
async fn an_event_stream_is_never_stored(db: PgPool) {
    use http_body_util::BodyExt as _;
    let http = http(db.clone()).await;
    for _ in 0..2 {
        let request = Request::post("/api/v1/test/events")
            .header(header::AUTHORIZATION, format!("Bearer {}", http.token))
            .header(idempotency::HEADER, "stream-1")
            .body(Body::empty())
            .unwrap();
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            http.app.clone().oneshot(request),
        )
        .await
        .expect("the head comes before the stream ends")
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "ran, not 409");
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        assert!(
            !response
                .headers()
                .contains_key(idempotency::REPLAYED_HEADER)
        );
        let mut body = response.into_body();
        let frame = body.frame().await.unwrap().unwrap();
        assert_eq!(frame.into_data().unwrap(), "data: one\n\n");
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM kernel.idempotency")
            .fetch_one(&db)
            .await
            .unwrap();
        assert_eq!(rows, 0, "the key is released");
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn reads_ignore_the_header_and_bad_keys_are_400(db: PgPool) {
    let http = http(db.clone()).await;
    let (status, ..) = http
        .send("GET", "/api/v1/test/notes?label=x", Some("read-key"), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, ..) = http
        .send(
            "POST",
            ARCHIVE,
            Some(&"k".repeat(300)),
            Some(json!({ "reason": "x" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM kernel.idempotency")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

#[sqlx::test(migrations = "../../migrations")]
async fn keys_belong_to_their_caller(db: PgPool) {
    let http = http(db).await;
    let body = json!({ "reason": "done" });
    let (_, _, mine) = http
        .send("POST", ARCHIVE, Some("shared"), Some(body.clone()))
        .await;

    let other = http.as_user("someone-else");
    let (status, headers, theirs) = other
        .send("POST", ARCHIVE, Some("shared"), Some(body))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));
    assert_ne!(mine["run"], theirs["run"]);
    assert_eq!(theirs["by"], "someone-else");
}

/// One person's keys through two apps are separate (campbooks-cloud#213,
/// item 3): the same key with another body is no 422 across apps, and each
/// app's replay is its own.
#[sqlx::test(migrations = "../../migrations")]
async fn a_persons_keys_are_per_app(db: PgPool) {
    let http = http(db).await;
    let helper = http.through_app("mail-helper");
    let (status, _, web) = http
        .send(
            "POST",
            ARCHIVE,
            Some("k-1"),
            Some(json!({ "reason": "done" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, headers, app) = helper
        .send(
            "POST",
            ARCHIVE,
            Some("k-1"),
            Some(json!({ "reason": "later" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{app}");
    assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));
    assert_ne!(web["run"], app["run"]);
    assert_eq!(app["by"], web["by"], "the same person");

    let (status, headers, again) = helper
        .send(
            "POST",
            ARCHIVE,
            Some("k-1"),
            Some(json!({ "reason": "later" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(headers[idempotency::REPLAYED_HEADER], "true");
    assert_eq!(again, app, "the app's own answer");
}

#[sqlx::test(migrations = "../../migrations")]
async fn anonymous_requests_pass_through(db: PgPool) {
    let http = http(db.clone()).await;
    let response = http
        .app
        .clone()
        .oneshot(
            Request::post(ARCHIVE)
                .header(idempotency::HEADER, "k")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"reason":"x"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM kernel.idempotency")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

#[sqlx::test(migrations = "../../migrations")]
async fn expired_keys_are_pruned_and_reusable(db: PgPool) {
    // As the runtime role, like the server: the prune works in the kernel
    // scope, which may delete expired keys only.
    let state = testing::state(testing::app_role_pool(&db).await);
    let (_, invoking) = app(state.clone());
    let call = || {
        Invocation::new(
            Caller::Automation,
            principal(&["test:write"]),
            "test.archive",
            json!({ "id": "n1", "reason": "done" }),
        )
        .idempotency_key("old")
    };
    let first = invoke(&invoking, call()).await.unwrap();
    sqlx::query("UPDATE kernel.idempotency SET expires_at = now() - interval '1 second'")
        .execute(&db)
        .await
        .unwrap();

    // An expired key is free again: the call runs anew.
    let second = invoke(&invoking, call()).await.unwrap();
    assert!(!second.replayed);
    assert_ne!(first.body["run"], second.body["run"]);

    sqlx::query("UPDATE kernel.idempotency SET expires_at = now() - interval '1 second'")
        .execute(&db)
        .await
        .unwrap();
    // A key still live is kept.
    invoke(&invoking, call().idempotency_key("live"))
        .await
        .unwrap();
    let state = state.with_registry(Registry::build(&[]).unwrap());
    let mut tx = db.begin().await.unwrap();
    enqueue(&mut tx, &PruneIdempotency, EnqueueOptions::default())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let stats = Worker::new(state).run_until_idle().await;
    assert_eq!(stats.succeeded, 1, "{stats:?}");
    let keys: Vec<String> = sqlx::query_scalar("SELECT key FROM kernel.idempotency")
        .fetch_all(&db)
        .await
        .unwrap();
    assert_eq!(keys, ["live"]);
}

const SECRETS: &str = "/api/v1/test/secrets";

/// A stored key: its key, state, status, body and content type.
type Kept = (String, String, Option<i16>, Option<Vec<u8>>, Option<String>);

/// What `kernel.idempotency` holds, read as the table's owner.
async fn stored(db: &PgPool) -> Vec<Kept> {
    sqlx::query_as(
        "SELECT key, state, response_status, response_body, response_content_type
           FROM kernel.idempotency ORDER BY key",
    )
    .fetch_all(db)
    .await
    .unwrap()
}

/// A redirect from an operation showing a secret is withheld too, its
/// `Location` (the secret) not kept (campbooks-cloud#213, item 4).
#[sqlx::test(migrations = "../../migrations")]
async fn a_secret_redirect_is_withheld_without_its_location(db: PgPool) {
    let http = http(testing::app_role_pool(&db).await).await;
    let (status, headers, _) = http
        .send("POST", "/api/v1/test/links", Some("l-1"), None)
        .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let link = headers[header::LOCATION].to_str().unwrap().to_owned();
    let kept: (String, Option<i16>, Option<String>) =
        sqlx::query_as("SELECT state, response_status, response_location FROM kernel.idempotency")
            .fetch_one(&db)
            .await
            .unwrap();
    assert_eq!(kept, ("withheld".to_owned(), Some(303), None), "{link}");
    let (status, headers, problem) = http
        .send("POST", "/api/v1/test/links", Some("l-1"), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(headers[idempotency::REPLAYED_HEADER], "true");
    assert_eq!(problem["code"], "idempotency_secret_shown_once");
    assert!(!headers.contains_key(header::LOCATION));
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_secret_is_shown_once_and_never_stored(db: PgPool) {
    let http = http(testing::app_role_pool(&db).await).await;
    let (status, headers, first) = http.send("POST", SECRETS, Some("s-1"), None).await;
    assert_eq!(status, StatusCode::CREATED);
    assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));
    let secret = first["secret"].as_str().unwrap().to_owned();

    // Only that the key was used: no body, no content type.
    assert_eq!(
        stored(&db).await,
        [(
            "s-1".to_owned(),
            "withheld".to_owned(),
            Some(201),
            Some(Vec::new()),
            None
        )]
    );
    let everything: String = sqlx::query_scalar(
        "SELECT coalesce(string_agg(row_to_json(i)::text || encode(i.response_body, 'escape'), ''), '')
           FROM kernel.idempotency i",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert!(!everything.contains(&secret), "{everything}");

    // A replay neither runs the operation again nor shows the secret.
    let (status, headers, problem) = http.send("POST", SECRETS, Some("s-1"), None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{problem}");
    assert_eq!(problem["code"], "idempotency_secret_shown_once");
    assert_eq!(headers[idempotency::REPLAYED_HEADER], "true");
    assert!(!problem.to_string().contains(&secret));
    // The key stays bound to its first request.
    let (status, ..) = http
        .send("POST", ARCHIVE, Some("s-1"), Some(json!({ "reason": "x" })))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    // A new key is a new secret.
    let (status, _, second) = http.send("POST", SECRETS, Some("s-2"), None).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_ne!(second["secret"], first["secret"]);

    // Ordinary operations still replay their stored answer.
    let body = json!({ "reason": "done" });
    let (_, _, archived) = http
        .send("POST", ARCHIVE, Some("a-1"), Some(body.clone()))
        .await;
    let (status, headers, again) = http.send("POST", ARCHIVE, Some("a-1"), Some(body)).await;
    assert_eq!((status, again), (StatusCode::CREATED, archived));
    assert_eq!(headers[idempotency::REPLAYED_HEADER], "true");
}

/// What a kernel-scope transaction of `pool` sees of the keys, and how many
/// it rewrites when it tries.
async fn in_kernel_scope(pool: &PgPool) -> (i64, u64) {
    let mut tx = crate::db::begin_kernel(pool).await.unwrap();
    let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM kernel.idempotency")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let rewritten = sqlx::query("UPDATE kernel.idempotency SET response_body = ''::bytea")
        .execute(&mut *tx)
        .await
        .unwrap()
        .rows_affected();
    tx.commit().await.unwrap();
    (seen, rewritten)
}

#[sqlx::test(migrations = "../../migrations")]
async fn idempotency_keys_are_their_callers_only(db: PgPool) {
    use crate::db::{BeginFor as _, begin_as_idempotency_caller};

    let pool = testing::app_role_pool(&db).await;
    let http = http(pool.clone()).await;
    let body = json!({ "reason": "done" });
    let (status, ..) = http
        .send("POST", ARCHIVE, Some("mine"), Some(body.clone()))
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let owner: String = sqlx::query_scalar("SELECT principal FROM kernel.idempotency")
        .fetch_one(&db)
        .await
        .unwrap();
    let count = "SELECT count(*) FROM kernel.idempotency";

    // A workspace transaction sees no key, changes none and forges none.
    let mut tx = pool
        .begin_for(crate::tenancy::WorkspaceId::new())
        .await
        .unwrap();
    let seen: i64 = sqlx::query_scalar(count).fetch_one(&mut *tx).await.unwrap();
    assert_eq!(seen, 0);
    for change in [
        "UPDATE kernel.idempotency SET response_body = '\\x7b7d'::bytea",
        "DELETE FROM kernel.idempotency",
    ] {
        let done = sqlx::query(change).execute(&mut *tx).await.unwrap();
        assert_eq!(done.rows_affected(), 0, "{change}");
    }
    let forged = sqlx::query(
        "INSERT INTO kernel.idempotency (principal, key, operation_id, request_hash, expires_at)
         VALUES ($1, 'forged', 'test.archive', '\\x00', now() + interval '1 day')",
    )
    .bind(&owner)
    .execute(&mut *tx)
    .await
    .unwrap_err();
    assert!(
        forged.to_string().contains("row-level security"),
        "{forged}"
    );
    drop(tx);

    // Nor does a transaction that set nothing, or one naming another caller.
    let seen: i64 = sqlx::query_scalar(count).fetch_one(&pool).await.unwrap();
    assert_eq!(seen, 0);
    for (caller, expected) in [("user:someone-else", 0), (owner.as_str(), 1)] {
        let mut tx = begin_as_idempotency_caller(&pool, caller).await.unwrap();
        let seen: i64 = sqlx::query_scalar(count).fetch_one(&mut *tx).await.unwrap();
        assert_eq!(seen, expected, "{caller}");
        tx.commit().await.unwrap();
    }

    // The kernel scope sees expired keys only, and may only delete them.
    assert_eq!(in_kernel_scope(&pool).await, (0, 0));

    // The caller's own replay still works.
    let (status, headers, _) = http.send("POST", ARCHIVE, Some("mine"), Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(headers[idempotency::REPLAYED_HEADER], "true");

    sqlx::query("UPDATE kernel.idempotency SET expires_at = now() - interval '1 second'")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(in_kernel_scope(&pool).await, (1, 0));
}

// --- a replay is authorized like the request it repeats ---------------------

/// Membership and container visibility the test switches off.
#[derive(Debug, Default)]
struct Switches {
    left: std::sync::atomic::AtomicBool,
    hidden: std::sync::atomic::AtomicBool,
}

#[derive(Debug, Clone)]
struct SwitchPorts(std::sync::Arc<Switches>);

impl crate::tenancy::Membership for SwitchPorts {
    fn resolve<'a>(
        &'a self,
        _db: &'a PgPool,
        principal: &'a Principal,
        workspace: crate::tenancy::WorkspaceId,
    ) -> crate::tenancy::MembershipFuture<'a> {
        let member = !self.0.left.load(std::sync::atomic::Ordering::SeqCst);
        let user = principal
            .subject
            .parse::<uuid::Uuid>()
            .ok()
            .map(crate::tenancy::UserId::from_uuid);
        Box::pin(async move {
            Ok(member.then_some(crate::tenancy::Access {
                workspace,
                user,
                role: Some(crate::tenancy::Role::Member),
            }))
        })
    }
}

impl crate::changes::Visibility for SwitchPorts {
    fn container_visible<'a>(
        &'a self,
        _db: &'a PgPool,
        _access: &'a crate::tenancy::Access,
        _container: &'a crate::RecordRef,
    ) -> crate::changes::VisibilityFuture<'a> {
        let visible = !self.0.hidden.load(std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move { Ok(visible) })
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_replay_needs_the_access_the_first_run_had(db: PgPool) {
    let idp = TestIdp::start().await;
    let switches = SwitchPorts(std::sync::Arc::default());
    let state = idp
        .state(db)
        .with_membership(std::sync::Arc::new(switches.clone()))
        .with_visibility(std::sync::Arc::new(switches.clone()));
    let (app, _) = app(state);
    let subject = uuid::Uuid::now_v7().to_string();
    let token = |scopes: &str| {
        let mut claims = idp.claims(scopes);
        claims["sub"] = json!(subject);
        idp.token(&claims)
    };
    let http = Http {
        app,
        token: token("test:write"),
        idp: idp.clone(),
    };
    let ws = crate::tenancy::WorkspaceId::new();
    let uri = format!("/api/v1/w/{ws}/boxes/b1/edit");
    let (status, _, first) = http.send("POST", &uri, Some("k-box"), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, headers, again) = http.send("POST", &uri, Some("k-box"), None).await;
    assert_eq!((status, again.clone()), (StatusCode::OK, first.clone()));
    assert_eq!(headers[idempotency::REPLAYED_HEADER], "true");

    // Out of the box: the stored response is not served (the 404 the
    // handler gives), and the operation does not run again either.
    switches
        .0
        .hidden
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, headers, body) = http.send("POST", &uri, Some("k-box"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));
    switches
        .0
        .hidden
        .store(false, std::sync::atomic::Ordering::SeqCst);

    // Out of the workspace: 404 too.
    switches
        .0
        .left
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, ..) = http.send("POST", &uri, Some("k-box"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    switches
        .0
        .left
        .store(false, std::sync::atomic::Ordering::SeqCst);

    // Without the scope any more: 403, like the handler.
    let reader = Http {
        app: http.app.clone(),
        token: token("test:read"),
        idp: idp.clone(),
    };
    let (status, headers, _) = reader.send("POST", &uri, Some("k-box"), None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));

    // Allowed again: the same stored response.
    let (status, _, last) = http.send("POST", &uri, Some("k-box"), None).await;
    assert_eq!((status, last), (StatusCode::OK, first));
}

// --- a workspace's keys go with it (campbooks-cloud#65) ---------------------

/// Every key with the workspace it records, as the database owner.
async fn workspace_keys(db: &PgPool) -> Vec<(String, Option<String>)> {
    sqlx::query_as("SELECT key, workspace_id FROM kernel.idempotency ORDER BY key")
        .fetch_all(db)
        .await
        .unwrap()
}

/// A key of a `{workspace_id}` route records that workspace, taken from the
/// matched route alone: a `workspace_id` in the body changes nothing, and a
/// route outside a workspace records none. The workspace's purge deletes its
/// keys through `kernel.purge_workspace_idempotency`, only in a transaction
/// working in that workspace, and leaves every other key.
#[sqlx::test(migrations = "../../migrations")]
async fn a_workspace_routes_keys_name_it_and_go_with_its_purge(db: PgPool) {
    use crate::db::BeginFor as _;

    let idp = TestIdp::start().await;
    let switches = SwitchPorts(std::sync::Arc::default());
    let state = idp
        .state(db.clone())
        .with_membership(std::sync::Arc::new(switches.clone()))
        .with_visibility(std::sync::Arc::new(switches));
    let (app, _) = app(state);
    let http = Http {
        app,
        token: idp.token(&idp.claims("test:write")),
        idp: idp.clone(),
    };
    let (ws, elsewhere) = (
        crate::tenancy::WorkspaceId::new(),
        crate::tenancy::WorkspaceId::new(),
    );
    let claimed = json!({ "workspace_id": elsewhere.to_string(), "reason": "done" });
    for (uri, key) in [
        (format!("/api/v1/w/{ws}/boxes/b1/edit"), "k-box"),
        (format!("/api/v1/w/{elsewhere}/boxes/b2/edit"), "k-other"),
        (ARCHIVE.to_owned(), "k-note"),
    ] {
        let (status, _, body) = http
            .send("POST", &uri, Some(key), Some(claimed.clone()))
            .await;
        assert!(status.is_success(), "{uri}: {status} {body}");
    }
    assert_eq!(
        workspace_keys(&db).await,
        [
            ("k-box".to_owned(), Some(ws.to_string())),
            ("k-note".to_owned(), None),
            ("k-other".to_owned(), Some(elsewhere.to_string())),
        ]
    );

    // Refused unless the transaction works in that workspace.
    let pool = testing::app_role_pool(&db).await;
    let purge = "SELECT kernel.purge_workspace_idempotency($1, 100)";
    for mut tx in [
        pool.begin().await.unwrap(),
        pool.begin_for(elsewhere).await.unwrap(),
    ] {
        let refused = sqlx::query_scalar::<_, i64>(purge)
            .bind(ws.to_string())
            .fetch_one(&mut *tx)
            .await
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("in a transaction working in that workspace"),
            "{refused}"
        );
    }
    assert_eq!(workspace_keys(&db).await.len(), 3, "nothing was deleted");

    // In the workspace: its key goes, expired or not; the others stay, and
    // the transaction still sees no key at all.
    let mut tx = pool.begin_for(ws).await.unwrap();
    let deleted: i64 = sqlx::query_scalar(purge)
        .bind(ws.to_string())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(deleted, 1);
    let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM kernel.idempotency")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(seen, 0);
    tx.commit().await.unwrap();
    assert_eq!(
        crate::idempotency::purge_workspace(&pool, &ws.to_string())
            .await
            .unwrap(),
        0,
        "nothing left; the purge's own short transactions"
    );
    assert_eq!(
        workspace_keys(&db).await,
        [
            ("k-note".to_owned(), None),
            ("k-other".to_owned(), Some(elsewhere.to_string())),
        ]
    );
}

/// The app over `db` with membership and visibility switched on, and a
/// writer's client.
async fn workspace_http(db: &PgPool) -> Http {
    let idp = TestIdp::start().await;
    let switches = SwitchPorts(std::sync::Arc::default());
    let state = idp
        .state(db.clone())
        .with_membership(std::sync::Arc::new(switches.clone()))
        .with_visibility(std::sync::Arc::new(switches));
    let (app, _) = app(state);
    Http {
        app,
        token: idp.token(&idp.claims("test:write")),
        idp: idp.clone(),
    }
}

/// A percent-encoded workspace segment records the workspace the router
/// decodes for the handler, not the raw text.
#[sqlx::test(migrations = "../../migrations")]
async fn a_percent_encoded_workspace_segment_records_the_decoded_workspace(db: PgPool) {
    let http = workspace_http(&db).await;
    let ws = crate::tenancy::WorkspaceId::new();
    let id = ws.to_string();
    let encoded = format!("%{:02X}{}", id.as_bytes()[0], &id[1..]);
    let uri = format!("/api/v1/w/{encoded}/boxes/b1/edit");
    let (status, _, body) = http.send("POST", &uri, Some("k-enc"), None).await;
    assert!(status.is_success(), "{uri}: {status} {body}");
    assert_eq!(workspace_keys(&db).await, [("k-enc".to_owned(), Some(id))]);
}

/// A key taken again once expired records its new route's workspace, not
/// the old one's.
#[sqlx::test(migrations = "../../migrations")]
async fn an_expired_key_taken_again_records_its_new_workspace(db: PgPool) {
    let http = workspace_http(&db).await;
    let (first, second) = (
        crate::tenancy::WorkspaceId::new(),
        crate::tenancy::WorkspaceId::new(),
    );
    let (status, ..) = http
        .send(
            "POST",
            &format!("/api/v1/w/{first}/boxes/b1/edit"),
            Some("k"),
            None,
        )
        .await;
    assert!(status.is_success());
    sqlx::query("UPDATE kernel.idempotency SET expires_at = now() - interval '1 second'")
        .execute(&db)
        .await
        .unwrap();
    let (status, headers, _) = http
        .send(
            "POST",
            &format!("/api/v1/w/{second}/boxes/b1/edit"),
            Some("k"),
            None,
        )
        .await;
    assert!(status.is_success());
    assert!(
        !headers.contains_key(idempotency::REPLAYED_HEADER),
        "ran again"
    );
    assert_eq!(
        workspace_keys(&db).await,
        [("k".to_owned(), Some(second.to_string()))]
    );
}

/// A replay of a request whose `{workspace_id}` segment is percent-encoded
/// checks the access to the workspace the router decoded: it is served while
/// the caller may work there, and refused (404) once they may not
/// (campbooks-cloud#267).
#[sqlx::test(migrations = "../../migrations")]
async fn a_replay_with_a_percent_encoded_workspace_checks_its_access(db: PgPool) {
    let idp = TestIdp::start().await;
    let switches = SwitchPorts(std::sync::Arc::default());
    let state = idp
        .state(db)
        .with_membership(std::sync::Arc::new(switches.clone()))
        .with_visibility(std::sync::Arc::new(switches.clone()));
    let (app, _) = app(state);
    let http = Http {
        app,
        token: idp.token(&idp.claims("test:write")),
        idp: idp.clone(),
    };
    let id = crate::tenancy::WorkspaceId::new().to_string();
    let uri = format!(
        "/api/v1/w/%{:02X}{}/boxes/b1/edit",
        id.as_bytes()[0],
        &id[1..]
    );
    let (status, _, first) = http.send("POST", &uri, Some("k-enc"), None).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (status, headers, again) = http.send("POST", &uri, Some("k-enc"), None).await;
    assert_eq!((status, again), (StatusCode::OK, first));
    assert_eq!(headers[idempotency::REPLAYED_HEADER], "true");

    switches
        .0
        .left
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, headers, _) = http.send("POST", &uri, Some("k-enc"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!headers.contains_key(idempotency::REPLAYED_HEADER));
}
