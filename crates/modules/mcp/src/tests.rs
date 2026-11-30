//! The transport through the router: what reaches a method, and what is
//! refused before. Tools are called end to end in the server's tests
//! (`crates/server/src/mcp_tests.rs`).

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use campbooks_kernel::testing::{self, TestIdp};
use http_body_util::BodyExt as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;

use super::*;

const ORIGIN: &str = "https://app.example.com";
const RESOURCE: &str = "https://app.example.com/mcp";
const METADATA: &str = "https://app.example.com/.well-known/oauth-protected-resource/mcp";

struct Mcp {
    app: Router,
    idp: TestIdp,
}

struct Reply {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Value,
    raw: String,
}

async fn mcp() -> Mcp {
    mcp_limited(campbooks_kernel::config::RateLimitsConfig::default()).await
}

/// The MCP server, its callers counted with `limits`.
async fn mcp_limited(limits: campbooks_kernel::config::RateLimitsConfig) -> Mcp {
    let idp = TestIdp::start().await;
    let state = idp
        .state(testing::unreachable_pool())
        .with_api_limits(campbooks_kernel::rate_limit::api::ApiLimits::new(&limits));
    let deps = McpDeps {
        spec: Arc::new(json!({})),
        verifier: state.auth.for_audience(RESOURCE),
        resource: RESOURCE.to_owned(),
        metadata_url: METADATA.to_owned(),
        origin: ORIGIN.to_owned(),
    };
    Mcp {
        app: router(state, deps),
        idp,
    }
}

impl Mcp {
    /// A workspace's own client, for the MCP server.
    fn agent(&self) -> String {
        let mut claims = self.idp.claims("tasks:read");
        claims["sub"] = json!("cb_AAAAAAAAAAAAAAAAAAAAAA");
        claims["azp"] = json!("cb_AAAAAAAAAAAAAAAAAAAAAA");
        claims["aud"] = json!(RESOURCE);
        claims["workspace_id"] = json!("0193f1b2-0000-7000-8000-000000000001");
        self.idp.token(&claims)
    }

    async fn send(&self, method: Method, headers: &[(&str, &str)], body: &str) -> Reply {
        let mut request = Request::builder().method(method).uri(PATH);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(body.to_owned())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let raw = String::from_utf8_lossy(&bytes).into_owned();
        Reply {
            status,
            headers,
            body: serde_json::from_str(&raw).unwrap_or(Value::Null),
            raw,
        }
    }

    /// A POST with the agent's token.
    async fn post(&self, body: &str) -> Reply {
        let bearer = format!("Bearer {}", self.agent());
        self.send(
            Method::POST,
            &[
                ("authorization", &bearer),
                ("content-type", "application/json"),
            ],
            body,
        )
        .await
    }
}

fn challenge(reply: &Reply) -> &str {
    reply.headers[header::WWW_AUTHENTICATE].to_str().unwrap()
}

#[tokio::test]
async fn an_agent_initializes_pings_and_lists_its_tools() {
    let mcp = mcp().await;
    let reply = mcp
        .post(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-06-18","capabilities":{},
                "clientInfo":{"name":"test","version":"1"}}}"#,
        )
        .await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.raw);
    assert_eq!(reply.headers[header::CONTENT_TYPE], "application/json");
    assert!(reply.headers.get("mcp-session-id").is_none(), "stateless");
    assert_eq!(reply.body["id"], 1);
    assert_eq!(reply.body["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(reply.body["result"]["serverInfo"]["name"], "campbooks");

    let reply = mcp
        .post(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
        .await;
    assert_eq!(reply.status, StatusCode::ACCEPTED);
    assert!(reply.raw.is_empty());

    let reply = mcp
        .post(r#"{"jsonrpc":"2.0","id":"p","method":"ping"}"#)
        .await;
    assert_eq!(
        reply.body,
        json!({"jsonrpc": "2.0", "id": "p", "result": {}})
    );

    // No catalogue is installed here: no tools.
    let reply = mcp
        .post(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
        .await;
    assert_eq!(reply.body["result"], json!({"tools": []}));

    let reply = mcp
        .post(r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"tasks_list"}}"#)
        .await;
    assert_eq!(reply.body["error"]["code"], -32_602, "{}", reply.raw);

    let reply = mcp
        .post(r#"{"jsonrpc":"2.0","id":4,"method":"resources/list"}"#)
        .await;
    assert_eq!(reply.body["error"]["code"], -32_601, "{}", reply.raw);
}

#[tokio::test]
async fn what_is_not_one_message_is_400() {
    let mcp = mcp().await;
    let reply = mcp.post("{").await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.body["error"]["code"], -32_700);
    let reply = mcp
        .post(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#)
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.body["error"]["code"], -32_600);
    assert_eq!(reply.body["id"], Value::Null);
}

#[tokio::test]
async fn a_body_over_one_mebibyte_is_413() {
    let mcp = mcp().await;
    let big = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":{{"x":"{}"}}}}"#,
        "a".repeat(transport::MAX_BODY)
    );
    assert_eq!(mcp.post(&big).await.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn only_this_instances_origin_and_known_versions_pass() {
    let mcp = mcp().await;
    let bearer = format!("Bearer {}", mcp.agent());
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let with = |extra: (&'static str, &'static str)| {
        let bearer = bearer.clone();
        let mcp = &mcp;
        async move {
            mcp.send(Method::POST, &[("authorization", &bearer), extra], ping)
                .await
        }
    };
    assert_eq!(with(("origin", ORIGIN)).await.status, StatusCode::OK);
    for foreign in [
        "https://evil.example.com",
        "null",
        "https://app.example.com:8443",
    ] {
        let reply = mcp
            .send(
                Method::POST,
                &[("authorization", &bearer), ("origin", foreign)],
                ping,
            )
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{foreign}");
    }
    // Refused before the token is looked at.
    let reply = mcp
        .send(
            Method::POST,
            &[("origin", "https://evil.example.com")],
            ping,
        )
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN);

    for version in PROTOCOL_VERSIONS {
        let reply = mcp
            .send(
                Method::POST,
                &[
                    ("authorization", &bearer),
                    ("mcp-protocol-version", version),
                ],
                ping,
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{version}");
    }
    // 2025-03-26 needs batches, which this server does not take.
    for unknown in ["2024-11-05", "2025-03-26"] {
        let reply = with(("mcp-protocol-version", unknown)).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{unknown}");
    }
    let reply = with(("mcp-protocol-version", "2024-11-05")).await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.body["error"]["code"], -32_600);
}

#[tokio::test]
async fn a_token_for_the_mcp_server_bound_to_a_workspace_or_401_403() {
    let mcp = mcp().await;
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let metadata = format!(r#"resource_metadata="{METADATA}""#);

    // No token: 401, naming the MCP server's metadata.
    let reply = mcp.send(Method::POST, &[], ping).await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(challenge(&reply), format!("Bearer {metadata}"));

    // A token for the API (its audience): 401.
    let mut claims = mcp.idp.claims("tasks:read");
    claims["sub"] = json!("cb_AAAAAAAAAAAAAAAAAAAAAA");
    claims["azp"] = json!("cb_AAAAAAAAAAAAAAAAAAAAAA");
    claims["workspace_id"] = json!("0193f1b2-0000-7000-8000-000000000001");
    let api = format!("Bearer {}", mcp.idp.token(&claims));
    let reply = mcp
        .send(Method::POST, &[("authorization", &api)], ping)
        .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{}", reply.raw);
    assert!(
        challenge(&reply).contains(&metadata),
        "{}",
        challenge(&reply)
    );

    // Garbage, another scheme, two headers.
    for headers in [
        vec![("authorization", "Bearer nope")],
        vec![("authorization", "Basic YTpi")],
        vec![("authorization", "Bearer ")],
        vec![("authorization", "Bearer a"), ("authorization", "Bearer b")],
    ] {
        let reply = mcp.send(Method::POST, &headers, ping).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{headers:?}");
        assert!(challenge(&reply).contains(&metadata));
    }

    // A person's token for the MCP server but bound to no workspace: 403.
    let mut claims = mcp.idp.claims("tasks:read");
    claims["aud"] = json!(RESOURCE);
    let unbound = format!("Bearer {}", mcp.idp.token(&claims));
    let reply = mcp
        .send(Method::POST, &[("authorization", &unbound)], ping)
        .await;
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{}", reply.raw);
}

#[tokio::test]
async fn only_post_is_served() {
    let mcp = mcp().await;
    let bearer = format!("Bearer {}", mcp.agent());
    for method in [Method::GET, Method::DELETE, Method::PUT, Method::PATCH] {
        let reply = mcp
            .send(method.clone(), &[("authorization", &bearer)], "")
            .await;
        assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
        assert_eq!(reply.headers[header::ALLOW], "POST", "{method}");
    }
}

#[tokio::test]
async fn a_refused_params_answer_names_the_request() {
    let mcp = mcp().await;
    let reply = mcp
        .post(r#"{"jsonrpc":"2.0","id":"r1","method":"tools/call","params":"x"}"#)
        .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.body["id"], "r1");
    assert_eq!(reply.body["error"]["code"], -32_602);
}

/// `initialize`, `ping`, `tools/list` and notifications count as the
/// agent's reads: over its limit, 429 with `Retry-After`, as the API answers.
#[tokio::test]
async fn an_agent_over_its_read_limit_is_429() {
    let mcp = mcp_limited(campbooks_kernel::config::RateLimitsConfig {
        reads: 2,
        ..campbooks_kernel::config::RateLimitsConfig::default()
    })
    .await;
    let ping = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    assert_eq!(mcp.post(ping).await.status, StatusCode::OK);
    let listed = mcp
        .post(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
        .await;
    assert_eq!(listed.status, StatusCode::OK);
    let over = mcp.post(ping).await;
    assert_eq!(over.status, StatusCode::TOO_MANY_REQUESTS, "{}", over.raw);
    assert!(over.headers.contains_key(header::RETRY_AFTER));
    assert_eq!(over.body["code"], "rate_limited");
}
