//! The MCP server end to end (campbooks-cloud#426): an agent registers, a
//! person allows it in one workspace for `<origin>/mcp`, and the agent
//! lists and calls tools there over `POST /mcp`. Run with `--nocapture` to
//! see each step narrated.

use std::sync::{Arc, Mutex, PoisonError};

use axum::http::{Method, StatusCode, header};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Uuid};

use crate::identity_tests::{
    Browser, ORIGIN, Reply, create_workspace, sign_up_through_bff, step, world, world_with,
};

/// The agent's loopback callback.
const CALLBACK: &str = "http://127.0.0.1:33420/callback";
/// What the agent asks for: no `schedule:*`.
const SCOPE: &str = "conversations:read conversations:write conversations:send tasks:read \
                     tasks:write offline_access";

/// Every log line written while a test runs.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn form(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter().copied())
        .finish()
}

/// The agent registers itself (RFC 7591) for `scope`, or none; its client
/// id.
async fn register(browser: &Browser, scope: Option<&str>) -> String {
    let mut metadata = json!({
        "client_name": "Desk Agent",
        "redirect_uris": [CALLBACK],
        "grant_types": ["authorization_code", "refresh_token"],
    });
    if let Some(scope) = scope {
        metadata["scope"] = scope.into();
    }
    let registered = browser
        .raw(
            Method::POST,
            "/oauth2/register",
            &[("content-type", "application/json")],
            Some(metadata.to_string()),
        )
        .await;
    assert_eq!(
        registered.status,
        StatusCode::CREATED,
        "{}",
        registered.body
    );
    registered.json()["client_id"].as_str().unwrap().to_owned()
}

/// The agent's authorization request for `scope` and `resource`, with
/// `verifier`'s PKCE challenge.
fn authorize_url(client: &str, scope: &str, resource: &str, verifier: &str) -> String {
    let mut authorize = url::Url::parse(&format!("{ORIGIN}/oauth2/authorize")).unwrap();
    authorize
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client)
        .append_pair("redirect_uri", CALLBACK)
        .append_pair("scope", scope)
        .append_pair("state", "agent-state")
        .append_pair(
            "code_challenge",
            &campbooks_kernel::crypto::pkce_challenge(verifier),
        )
        .append_pair("code_challenge_method", "S256")
        .append_pair("resource", resource);
    authorize.into()
}

/// The person allows `client` in `workspace` for `resource`, asked for
/// `scope`; the token response.
async fn allow(
    browser: &mut Browser,
    client: &str,
    workspace: &str,
    resource: &str,
    scope: &str,
) -> Value {
    let verifier = campbooks_kernel::crypto::random_token();
    let authorize = authorize_url(client, scope, resource, &verifier);
    let next = browser.get(&authorize).await.location();
    let back = if let Some(request) = next.strip_prefix("/consent?request=") {
        let allowed = browser
            .send(
                Method::POST,
                &format!("/auth/consent/{request}"),
                Some(json!({ "decision": "allow", "workspace_id": workspace })),
            )
            .await;
        assert_eq!(allowed.status, StatusCode::OK, "{}", allowed.body);
        allowed.json()["redirect"].as_str().unwrap().to_owned()
    } else {
        // Allowed already: straight back to the agent.
        assert!(next.starts_with(CALLBACK), "{next}");
        next
    };
    let back = url::Url::parse(&back).unwrap();
    let code = back
        .query_pairs()
        .find(|(k, _)| k == "code")
        .unwrap()
        .1
        .into_owned();
    let tokens = browser
        .raw(
            Method::POST,
            "/oauth2/token",
            &[("content-type", "application/x-www-form-urlencoded")],
            Some(form(&[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", CALLBACK),
                ("code_verifier", &verifier),
                ("client_id", client),
                ("resource", resource),
            ])),
        )
        .await;
    assert_eq!(tokens.status, StatusCode::OK, "{}", tokens.body);
    tokens.json()
}

/// The access token of a token response.
fn access_token(tokens: &Value) -> String {
    tokens["access_token"].as_str().unwrap().to_owned()
}

/// The agent's side of the MCP server.
struct Agent<'a> {
    browser: &'a Browser,
    bearer: String,
    next_id: std::cell::Cell<u64>,
}

impl Agent<'_> {
    async fn post(&self, headers: &[(&str, &str)], body: &Value) -> Reply {
        let mut all = vec![
            ("authorization", self.bearer.as_str()),
            ("content-type", "application/json"),
            ("accept", "application/json, text/event-stream"),
        ];
        all.extend_from_slice(headers);
        self.browser
            .raw(Method::POST, "/mcp", &all, Some(body.to_string()))
            .await
    }

    /// A JSON-RPC request; its whole answer.
    async fn rpc(&self, method: &str, params: Value) -> Value {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let reply = self
            .post(
                &[("mcp-protocol-version", "2025-06-18")],
                &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{method}: {}", reply.body);
        assert_eq!(reply.headers[header::CONTENT_TYPE], "application/json");
        let answer = reply.json();
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    /// `tools/call`: its result.
    async fn call(&self, tool: &str, arguments: Value) -> Value {
        let answer = self
            .rpc(
                "tools/call",
                json!({ "name": tool, "arguments": arguments }),
            )
            .await;
        assert!(answer.get("error").is_none(), "{tool}: {answer}");
        answer["result"].clone()
    }
}

fn text_of(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[sqlx::test(migrations = "../../migrations")]
#[allow(clippy::too_many_lines, reason = "one narrated walk-through")]
async fn an_agent_allowed_in_one_workspace_calls_its_tools_over_mcp(db: PgPool) {
    let logs = Logs::default();
    let writer = logs.clone();
    let _logging = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let (mut browser, google, _) = world(db.clone()).await;
    println!("\nAn AI agent connects to Campbooks' MCP server at <origin>/mcp:");
    sign_up_through_bff(&mut browser, &google).await;
    let home = create_workspace(&mut browser, "Home").await;
    let work = create_workspace(&mut browser, "Work").await;
    let made = browser
        .send(
            Method::POST,
            &format!("/bff/api/v1/w/{work}/tasks"),
            Some(json!({ "title": "Quarterly report" })),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{}", made.body);
    let works_task = made.json()["id"].as_str().unwrap().to_owned();
    step("Ana signed up; workspaces Home and Work, a task in Work");

    // Without a token, the MCP server names its metadata (RFC 9728).
    let anonymous = browser
        .raw(
            Method::POST,
            "/mcp",
            &[("content-type", "application/json")],
            Some(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#.to_owned()),
        )
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    let metadata_url = format!("{ORIGIN}/.well-known/oauth-protected-resource/mcp");
    assert_eq!(
        anonymous.headers[header::WWW_AUTHENTICATE],
        format!(r#"Bearer resource_metadata="{metadata_url}""#).as_str()
    );
    let metadata = browser.raw(Method::GET, &metadata_url, &[], None).await;
    assert_eq!(metadata.json()["resource"], format!("{ORIGIN}/mcp"));
    step(
        "POST /mcp, no token -> 401 resource_metadata=<origin>/.well-known/oauth-protected-resource/mcp",
    );

    let client = register(&browser, Some(SCOPE)).await;
    let mcp_token = access_token(
        &allow(
            &mut browser,
            &client,
            &home,
            &format!("{ORIGIN}/mcp"),
            SCOPE,
        )
        .await,
    );
    step(&format!(
        "{client} registers; Ana allows it in Home for <origin>/mcp ({SCOPE})"
    ));

    // The agent's own HTTP client: no cookies.
    let outside = browser.another();
    let agent = Agent {
        browser: &outside,
        bearer: format!("Bearer {mcp_token}"),
        next_id: std::cell::Cell::new(1),
    };
    let initialized = agent
        .rpc(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "desk-agent", "version": "1.0" } }),
        )
        .await;
    assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(initialized["result"]["serverInfo"]["name"], "campbooks");
    let notified = agent
        .post(
            &[],
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        )
        .await;
    assert_eq!(notified.status, StatusCode::ACCEPTED);
    let pinged = agent
        .post(&[], &json!({ "jsonrpc": "2.0", "id": 0, "method": "ping" }))
        .await;
    assert_eq!(pinged.headers[header::CACHE_CONTROL], "no-store");
    step("initialize -> protocol 2025-06-18, server campbooks; notifications/initialized -> 202");

    let listed = agent.rpc("tools/list", json!({})).await;
    let names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_owned())
        .collect();
    for present in [
        "conversations_list",
        "conversations_archive",
        "conversations_create_draft",
        "conversations_delete_draft",
        "tasks_create",
        "tasks_not_needed",
    ] {
        assert!(names.iter().any(|n| n == present), "{present}: {names:?}");
    }
    for absent in [
        "conversations_send_draft",
        "workspaces_delete",
        "conversations_report_spam",
        "schedule_list_events",
    ] {
        assert!(!names.iter().any(|n| n == absent), "{absent}: {names:?}");
    }
    step(&format!(
        "tools/list -> {} tools (conversations_list, tasks_create, ...); no send, no delete, \
         nothing its scopes do not allow",
        names.len()
    ));

    let conversations = agent.call("conversations_list", json!({})).await;
    assert_eq!(conversations["isError"], false, "{conversations}");
    assert!(
        conversations["structuredContent"].is_object(),
        "{conversations}"
    );
    step("tools/call conversations_list -> Home's conversations");

    let created = agent
        .call("tasks_create", json!({ "title": "Renew the domain" }))
        .await;
    assert_eq!(created["isError"], false, "{created}");
    assert_eq!(created["_meta"]["campbooks/undo"], "tasks_not_needed");
    assert!(
        created["content"][1]["text"]
            .as_str()
            .unwrap()
            .contains("tasks_not_needed")
    );
    // The same call again is another task: each call has a fresh key.
    let again = agent
        .call("tasks_create", json!({ "title": "Renew the domain" }))
        .await;
    assert_eq!(again["isError"], false, "{again}");
    assert_ne!(
        again["structuredContent"]["id"], created["structuredContent"]["id"],
        "two calls, two tasks"
    );
    let task = &created["structuredContent"];
    let task_id = task["id"].as_str().unwrap().to_owned();
    step(&format!(
        "tools/call tasks_create -> {task_id}, _meta campbooks/undo = tasks_not_needed"
    ));
    let undone = agent
        .call(
            "tasks_not_needed",
            json!({ "task_id": task_id, "revision": task["revision"] }),
        )
        .await;
    assert_eq!(undone["isError"], false, "{undone}");
    assert_eq!(undone["structuredContent"]["state"], "not_needed");
    // The person sees it in Home, made by the agent for her.
    let seen = browser
        .get(&format!("/bff/api/v1/w/{home}/tasks/{task_id}"))
        .await;
    assert_eq!(seen.status, StatusCode::OK, "{}", seen.body);
    assert_eq!(seen.json()["task"]["state"], "not_needed", "{}", seen.body);
    step("tools/call tasks_not_needed -> the task is not needed (Ana sees it so)");

    // Another workspace's record: 404, as if it did not exist.
    let elsewhere = agent
        .call("tasks_get", json!({ "task_id": works_task }))
        .await;
    assert_eq!(elsewhere["isError"], true, "{elsewhere}");
    assert!(text_of(&elsewhere).contains("404"), "{elsewhere}");
    // An argument no tool takes (the workspace is the token's).
    let smuggled = agent
        .call("tasks_list", json!({ "workspace_id": work }))
        .await;
    assert_eq!(smuggled["isError"], true, "{smuggled}");
    step("tasks_get of Work's task -> isError 404; a workspace_id argument -> refused");

    // Drafts: the agent discards its own, never Ana's.
    let ana: Uuid =
        sqlx::query_scalar("SELECT user_id FROM workspaces.members WHERE workspace_id = $1::uuid")
            .bind(&home)
            .fetch_one(&db)
            .await
            .unwrap();
    let inbox = campbooks_conversations::dev::create_inbox(
        &campbooks_kernel::testing::state(db.clone()),
        home.parse().unwrap(),
        "ana@example.com",
        &[(
            campbooks_kernel::tenancy::UserId::from_uuid(ana),
            campbooks_conversations::model::InboxRole::Manager,
        )],
    )
    .await
    .unwrap();
    let drafted = agent
        .call(
            "conversations_create_draft",
            json!({ "kind": "new", "inbox_id": inbox, "body": "Draft from the agent." }),
        )
        .await;
    assert_eq!(drafted["isError"], false, "{drafted}");
    assert_eq!(
        drafted["_meta"]["campbooks/undo"],
        "conversations_delete_draft"
    );
    let draft = drafted["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let discarded = agent
        .call("conversations_delete_draft", json!({ "draft_id": draft }))
        .await;
    assert_eq!(discarded["isError"], false, "{discarded}");
    let anas = browser
        .send(
            Method::POST,
            &format!("/bff/api/v1/w/{home}/drafts"),
            Some(json!({ "kind": "new", "inbox_id": inbox, "body": "Ana's own." })),
        )
        .await;
    assert_eq!(anas.status, StatusCode::CREATED, "{}", anas.body);
    let anas = anas.json()["id"].as_str().unwrap().to_owned();
    let refused = agent
        .call("conversations_delete_draft", json!({ "draft_id": anas }))
        .await;
    assert_eq!(refused["isError"], true, "{refused}");
    let said = text_of(&refused);
    assert!(
        said.contains("409") && said.contains("draft_not_the_agents"),
        "{said}"
    );
    let kept = browser
        .get(&format!("/bff/api/v1/w/{home}/drafts/{anas}"))
        .await;
    assert_eq!(kept.status, StatusCode::OK, "{}", kept.body);
    step(
        "conversations_create_draft then _delete_draft -> discarded; on Ana's draft -> isError 409 draft_not_the_agents, kept",
    );

    // A tool its scopes do not allow, or none at all: invalid params.
    for tool in ["schedule_list_events", "conversations_send_draft", "nope"] {
        let refused = agent
            .rpc("tools/call", json!({ "name": tool, "arguments": {} }))
            .await;
        assert_eq!(refused["error"]["code"], -32_602, "{tool}: {refused}");
    }
    step("tools/call schedule_list_events (no schedule:read), conversations_send_draft -> -32602");

    // Tokens of one resource are not the other's.
    let in_api = outside
        .raw(
            Method::GET,
            &format!("/api/v1/w/{home}/tasks"),
            &[("authorization", &agent.bearer)],
            None,
        )
        .await;
    assert_eq!(in_api.status, StatusCode::UNAUTHORIZED, "{}", in_api.body);
    let api_token = access_token(
        &allow(
            &mut browser,
            &client,
            &home,
            &format!("{ORIGIN}/api"),
            SCOPE,
        )
        .await,
    );
    let with_api = Agent {
        browser: &outside,
        bearer: format!("Bearer {api_token}"),
        next_id: std::cell::Cell::new(1),
    }
    .post(
        &[],
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    )
    .await;
    assert_eq!(
        with_api.status,
        StatusCode::UNAUTHORIZED,
        "{}",
        with_api.body
    );
    step("the /mcp token on /api -> 401; an /api token on /mcp -> 401");

    // The transport's own refusals.
    let foreign = agent
        .post(
            &[("origin", "https://evil.example.com")],
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
        )
        .await;
    assert_eq!(foreign.status, StatusCode::FORBIDDEN);
    let get = outside
        .raw(
            Method::GET,
            "/mcp",
            &[("authorization", &agent.bearer)],
            None,
        )
        .await;
    assert_eq!(get.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(get.headers[header::ALLOW], "POST");
    step("Origin: https://evil.example.com -> 403; GET /mcp -> 405 Allow: POST");

    // Ana takes the agent's access back: its token stops at once.
    let apps = browser.get("/bff/api/v1/identity/consents").await;
    assert_eq!(apps.status, StatusCode::OK, "{}", apps.body);
    let consents: Vec<String> = apps.json()["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|app| app["client_id"] == client.as_str())
        .map(|app| app["id"].as_str().unwrap().to_owned())
        .collect();
    assert!(!consents.is_empty(), "{}", apps.body);
    for consent in consents {
        let revoked = browser
            .send(
                Method::DELETE,
                &format!("/bff/api/v1/identity/consents/{consent}"),
                None,
            )
            .await;
        assert!(revoked.status.is_success(), "{}", revoked.body);
    }
    let after = agent
        .post(
            &[],
            &json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/list" }),
        )
        .await;
    assert_eq!(after.status, StatusCode::UNAUTHORIZED, "{}", after.body);
    step("Ana revokes Desk Agent in her connected apps -> its /mcp token: 401");

    let text = String::from_utf8_lossy(&logs.0.lock().unwrap_or_else(PoisonError::into_inner))
        .into_owned();
    assert!(text.contains("mcp tool called"), "one line per tools/call");
    for secret in [mcp_token.as_str(), api_token.as_str(), "Renew the domain"] {
        assert!(
            !text.contains(secret),
            "a log line holds a token or content"
        );
    }
    step("every log line checked: one per tool call, no token, no task title");
}

/// Claude Code's case: an agent whose metadata names no scope (so it reads
/// only) asks for every scope the MCP server lists, and gets the MCP tools,
/// changes included, for the MCP server alone.
#[sqlx::test(migrations = "../../migrations")]
async fn an_agent_that_named_no_scope_gets_what_the_mcp_tools_need(db: PgPool) {
    let (mut browser, google, _) = world(db).await;
    println!("\nAn agent that names no scope of its own (like Claude Code) connects:");
    sign_up_through_bff(&mut browser, &google).await;
    let home = create_workspace(&mut browser, "Home").await;
    let metadata = browser
        .raw(
            Method::GET,
            &format!("{ORIGIN}/.well-known/oauth-protected-resource/mcp"),
            &[],
            None,
        )
        .await;
    let listed: Vec<String> = metadata.json()["scopes_supported"]
        .as_array()
        .unwrap()
        .iter()
        .map(|scope| scope.as_str().unwrap().to_owned())
        .collect();
    assert!(listed.iter().any(|s| s == "tasks:write"), "{listed:?}");
    for absent in [
        "assistant:write",
        "connectors:write",
        "system:read",
        "workspaces:write",
        "identity:read",
    ] {
        assert!(!listed.iter().any(|s| s == absent), "{absent}: {listed:?}");
    }
    let every = listed.join(" ");
    step(&format!(
        "the MCP server lists only what its tools need: {every}"
    ));

    let client = register(&browser, None).await;
    let api = authorize_url(
        &client,
        &every,
        &format!("{ORIGIN}/api"),
        "v".repeat(43).as_str(),
    );
    let refused = browser.get(&api).await.location();
    assert!(refused.contains("error=invalid_scope"), "{refused}");
    step(&format!(
        "{client} registers naming no scope; asking the API for all of it -> invalid_scope (it reads only)"
    ));

    let tokens = allow(
        &mut browser,
        &client,
        &home,
        &format!("{ORIGIN}/mcp"),
        &every,
    )
    .await;
    assert_eq!(tokens["scope"], every.as_str());
    step("asking <origin>/mcp for the same -> consent, allowed in Home; the token holds all of it");

    let outside = browser.another();
    let agent = Agent {
        browser: &outside,
        bearer: format!("Bearer {}", access_token(&tokens)),
        next_id: std::cell::Cell::new(1),
    };
    let tools = agent.rpc("tools/list", json!({})).await;
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    for present in [
        "conversations_archive",
        "tasks_create",
        "schedule_list_events",
    ] {
        assert!(names.contains(&present), "{present}: {names:?}");
    }
    step(&format!(
        "tools/list -> {} tools, changes included (conversations_archive, tasks_create, ...)",
        names.len()
    ));
}

/// Without the in-process issuer there is no MCP server: `/mcp` is not
/// found, like any other unknown path.
#[tokio::test]
async fn without_the_in_process_issuer_there_is_no_mcp_server() {
    let app = crate::router(
        campbooks_kernel::testing::state(campbooks_kernel::testing::unreachable_pool()),
        None,
    );
    let response = tower::ServiceExt::oneshot(
        app,
        axum::http::Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            ))
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

/// Switched off (`CAMPBOOKS_MCP__ENABLED=off`), `/mcp` is not served even
/// where the issuer runs.
#[sqlx::test(migrations = "../../migrations")]
async fn switched_off_there_is_no_mcp_server(db: PgPool) {
    let (browser, _, _) = world_with(db, |composition| {
        let issuer = composition
            .identity
            .issuer
            .as_mut()
            .and_then(Arc::get_mut)
            .unwrap();
        issuer.mcp_served = false;
    })
    .await;
    let off = browser
        .raw(
            Method::POST,
            "/mcp",
            &[("content-type", "application/json")],
            Some(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_owned()),
        )
        .await;
    assert_eq!(off.status, StatusCode::NOT_FOUND, "{}", off.body);
    // Nor any metadata, nor a token for it.
    let metadata = browser
        .raw(
            Method::GET,
            "/.well-known/oauth-protected-resource/mcp",
            &[],
            None,
        )
        .await;
    assert_eq!(metadata.status, StatusCode::NOT_FOUND, "{}", metadata.body);
}
