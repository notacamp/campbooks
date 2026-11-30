//! `POST /mcp`: the Streamable HTTP transport, stateless and JSON only.
//!
//! Each POST carries one JSON-RPC message and its bearer token. In order:
//! a foreign `Origin` is 403 (DNS rebinding), an unsupported
//! `MCP-Protocol-Version` 400, a missing or bad token 401 (with the MCP
//! server's `resource_metadata`), a token bound to no workspace 403, a body
//! over 1 MiB 413 (one that cannot be read 400), more than the agent's read
//! limit 429 (tool calls count as their operations do). A notification or a
//! response is 202 with no body; a
//! request gets its answer as `application/json`. There is no session and
//! no event stream: `GET` and `DELETE` are 405.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use campbooks_kernel::{
    AppState, Error,
    auth::{AuthFailure, Principal, PrincipalKind, TokenVerifier},
    crypto::random_token,
    operations::{self, Caller, Invocation, InvokeError},
    tracking::minted_client_id,
};
use http_body_util::{BodyExt as _, LengthLimitError, Limited};
use serde_json::{Value, json};

use crate::{
    PROTOCOL_VERSIONS,
    jsonrpc::{self, Message, RpcError, code},
    tools::{Tool, Tools},
};

/// Largest request body read.
pub(crate) const MAX_BODY: usize = 1024 * 1024;

/// Largest tool result returned: a larger one asks the agent to narrow its
/// query.
pub(crate) const MAX_RESULT: usize = 256 * 1024;

/// The header a client names its protocol version in after `initialize`.
const PROTOCOL_HEADER: &str = "mcp-protocol-version";

/// What every request needs.
pub(crate) struct Server {
    pub(crate) state: AppState,
    pub(crate) verifier: TokenVerifier,
    pub(crate) origin: String,
    pub(crate) tools: Tools,
}

/// `POST /mcp`.
pub(crate) async fn post(State(server): State<Arc<Server>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    if let Some(origin) = parts.headers.get(header::ORIGIN)
        && !same_origin(origin, &server.origin)
    {
        return Error::Forbidden.into_response();
    }
    if let Some(version) = parts.headers.get(PROTOCOL_HEADER)
        && !version
            .to_str()
            .is_ok_and(|version| PROTOCOL_VERSIONS.contains(&version.trim()))
    {
        let error = RpcError::new(
            code::INVALID_REQUEST,
            format!(
                "Unsupported MCP-Protocol-Version; this server speaks {}",
                PROTOCOL_VERSIONS.join(", ")
            ),
        );
        return (
            StatusCode::BAD_REQUEST,
            Json(jsonrpc::failure(&Value::Null, &error)),
        )
            .into_response();
    }
    let principal = match authenticate(&server.verifier, &parts.headers).await {
        Ok(principal) => principal,
        Err(error) => return error.into_response(),
    };
    let Some(workspace) = bound_workspace(&principal).map(ToOwned::to_owned) else {
        // A person's own token (no workspace) is the API's; an agent is
        // allowed in one workspace.
        return Error::Forbidden.into_response();
    };
    let bytes = match Limited::new(body, MAX_BODY).collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(error) if error.is::<LengthLimitError>() => {
            return Error::PayloadTooLarge(
                campbooks_kernel::i18n::MESSAGES.reason("body_too_large"),
            )
            .into_response();
        }
        Err(_) => {
            return Error::BadRequest(campbooks_kernel::i18n::MESSAGES.reason("body_unreadable"))
                .into_response();
        }
    };
    let message = match jsonrpc::parse(&bytes) {
        Ok(message) => message,
        Err((id, error)) => {
            return (StatusCode::BAD_REQUEST, Json(jsonrpc::failure(&id, &error))).into_response();
        }
    };
    // A tool call counts where its operation does (the agent's bucket for
    // that operation's class); everything else counts as one of its reads.
    let tool_call = matches!(&message, Message::Request { method, .. } if method == "tools/call");
    if !tool_call && let Err(error) = server.state.api_limits.count_agent_read(&principal) {
        return error.into_response();
    }
    match message {
        Message::Notification | Message::Response => StatusCode::ACCEPTED.into_response(),
        Message::Request { id, method, params } => {
            let call = Call {
                server: &server,
                principal: &principal,
                workspace: &workspace,
            };
            let outcome = call.dispatch(&method, params.unwrap_or(Value::Null)).await;
            Json(jsonrpc::reply(&id, outcome)).into_response()
        }
    }
}

/// Whether the `Origin` header names this instance's origin: the same
/// scheme, host (case aside) and port (a scheme's default port spelt or
/// not). Anything that does not parse (`null` among them) is another.
fn same_origin(header: &HeaderValue, ours: &str) -> bool {
    let (Some(theirs), Ok(ours)) = (
        header
            .to_str()
            .ok()
            .and_then(|text| url::Url::parse(text.trim()).ok()),
        url::Url::parse(ours),
    ) else {
        return false;
    };
    let host = |url: &url::Url| url.host_str().map(str::to_ascii_lowercase);
    theirs.scheme() == ours.scheme()
        && host(&theirs).is_some()
        && host(&theirs) == host(&ours)
        && theirs.port_or_known_default() == ours.port_or_known_default()
}

/// `GET` and `DELETE /mcp`, and any other method: 405, `Allow: POST`.
pub(crate) async fn not_allowed() -> Response {
    let mut response = StatusCode::METHOD_NOT_ALLOWED.into_response();
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST"));
    response
}

/// The caller of the request's single `Authorization: Bearer` header,
/// verified for the MCP server's audience (revocation included).
async fn authenticate(verifier: &TokenVerifier, headers: &HeaderMap) -> Result<Principal, Error> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        let failure = if headers.contains_key(header::AUTHORIZATION) {
            AuthFailure::InvalidToken
        } else {
            AuthFailure::MissingToken
        };
        return Err(Error::Unauthorized(failure));
    };
    let value = value
        .to_str()
        .map_err(|_| Error::Unauthorized(AuthFailure::InvalidToken))?;
    let (scheme, token) = value.split_once(' ').unwrap_or((value, ""));
    if !scheme.eq_ignore_ascii_case("bearer") {
        return Err(Error::Unauthorized(AuthFailure::MissingToken));
    }
    let token = token.trim();
    if token.is_empty() {
        return Err(Error::Unauthorized(AuthFailure::InvalidToken));
    }
    verifier.verify(token).await
}

/// The one workspace the caller acts in: the workspace a person allowed an
/// agent in, or a workspace's own client's.
fn bound_workspace(principal: &Principal) -> Option<&str> {
    match principal.kind {
        PrincipalKind::User => principal.bound_workspace(),
        PrincipalKind::Client => principal.workspace.as_deref(),
    }
}

/// One request, authenticated.
struct Call<'a> {
    server: &'a Server,
    principal: &'a Principal,
    workspace: &'a str,
}

impl Call<'_> {
    async fn dispatch(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        match method {
            "initialize" => Ok(initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(self.list()),
            "tools/call" => self.call(&params).await,
            _ => Err(RpcError::new(
                code::METHOD_NOT_FOUND,
                format!("Method not found: `{method}`"),
            )),
        }
    }

    fn list(&self) -> Value {
        let tools: Vec<&Value> = self
            .server
            .tools
            .allowed(self.principal)
            .map(|tool| &tool.definition)
            .collect();
        json!({ "tools": tools })
    }

    async fn call(&self, params: &Value) -> Result<Value, RpcError> {
        let unknown = || RpcError::new(code::INVALID_PARAMS, "Unknown tool");
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcError::new(code::INVALID_PARAMS, "`name` names the tool"))?;
        let tool = self
            .server
            .tools
            .get(name)
            .filter(|tool| tool.allowed(self.principal))
            .ok_or_else(unknown)?;
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => Value::Object(serde_json::Map::new()),
            Some(arguments @ Value::Object(_)) => arguments.clone(),
            Some(_) => {
                return Err(RpcError::new(
                    code::INVALID_PARAMS,
                    "`arguments` must be an object",
                ));
            }
        };
        if let Some(extra) = arguments
            .as_object()
            .into_iter()
            .flat_map(|fields| fields.keys())
            .find(|key| !tool.arguments.contains(key.as_str()))
        {
            return Ok(error_result(&format!(
                "`{name}` takes no argument `{extra}`; see its input schema."
            )));
        }
        let mut invocation = Invocation::new(
            Caller::Mcp,
            self.principal.clone(),
            tool.operation.clone(),
            arguments,
        )
        .in_workspace(self.workspace);
        if tool.mutates {
            invocation = invocation.idempotency_key(random_token());
        }
        let started = Instant::now();
        let outcome = operations::invoke(&self.server.state, invocation).await;
        self.log(tool, &outcome, started.elapsed());
        match outcome {
            Ok(output) => Ok(success(tool, output.body)),
            Err(InvokeError::Failed {
                status, problem, ..
            }) => Ok(error_result(&problem_text(status, &problem))),
            Err(InvokeError::InvalidInput(message)) => Ok(error_result(&message)),
            Err(InvokeError::NotAllowed { .. } | InvokeError::UnknownOperation(_)) => {
                Err(unknown())
            }
            Err(
                InvokeError::NotInstalled
                | InvokeError::ConfirmationRequired(_)
                | InvokeError::IdempotencyKeyRequired(_),
            ) => Err(RpcError::new(
                code::INTERNAL_ERROR,
                "This tool cannot run right now",
            )),
        }
    }

    /// One line per call: the tool, the agent (its client id when Campbooks
    /// minted it), the workspace, the status and how long it took. Never
    /// its arguments or its result.
    fn log(
        &self,
        tool: &Tool,
        result: &Result<operations::Output, InvokeError>,
        elapsed: Duration,
    ) {
        let status = match result {
            Ok(output) => output.status.as_u16(),
            Err(InvokeError::Failed { status, .. }) => status.as_u16(),
            Err(_) => 0,
        };
        let agent = self
            .principal
            .client_id
            .as_deref()
            .map_or("none", |client| {
                minted_client_id(client).unwrap_or("external")
            });
        tracing::info!(
            tool = %tool.name,
            client_id = agent,
            workspace = self.workspace,
            status,
            duration_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            "mcp tool called"
        );
    }
}

/// The `initialize` result: the version both speak (the client's when this
/// server speaks it, else the newest), what this server offers and how to
/// use it.
fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked
        .filter(|asked| PROTOCOL_VERSIONS.contains(asked))
        .unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": {
            "name": "campbooks",
            "title": "Campbooks",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "instructions": INSTRUCTIONS,
    })
}

/// What the agent is told when it connects.
const INSTRUCTIONS: &str = "Campbooks is an email client that sorts mail, tasks, calendar and \
     pages for a person or a small business. Every tool acts in the one workspace the person \
     allowed you in, with what their consent allows. A tool that changes something names the \
     tool that takes it back. Sending mail is the person's own job: you can prepare drafts, \
     never send them.";

/// A successful call: the answer as JSON text (and as structured content
/// when it is an object), and for a change the tool that takes it back.
fn success(tool: &Tool, body: Value) -> Value {
    // A read answers data: none (an empty or unreadable body) is no answer.
    if body.is_null() && !tool.mutates {
        return error_result("The operation answered no data.");
    }
    let text = if body.is_null() {
        "Done.".to_owned()
    } else {
        body.to_string()
    };
    if text.len() > MAX_RESULT {
        return error_result("The result is too large; narrow the query (filters, limit).");
    }
    let mut content = vec![json!({ "type": "text", "text": text })];
    let mut result = json!({ "isError": false });
    if tool.mutates
        && let Some(undo) = &tool.undo
    {
        content.push(json!({
            "type": "text",
            "text": format!(
                "Undo: call `{undo}` (its input schema says what it needs; ids come from this \
                 result)."
            ),
        }));
        result["_meta"] = json!({ "campbooks/undo": undo });
    }
    result["content"] = Value::Array(content);
    if body.is_object() {
        result["structuredContent"] = body;
    }
    result
}

/// A failed call, for the agent to read and correct.
fn error_result(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

/// What a problem+json answer says: its title, detail, code and status,
/// nothing internal.
fn problem_text(status: StatusCode, problem: &Value) -> String {
    let field = |key: &str| {
        problem
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    let mut text = field("title")
        .or_else(|| status.canonical_reason())
        .unwrap_or("Failed")
        .to_owned();
    if let Some(detail) = field("detail") {
        text.push_str(": ");
        text.push_str(detail);
    }
    let status = status.as_u16();
    match field("code") {
        Some(code) => format!("{text} ({status} {code})"),
        None => format!("{text} ({status})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_echoes_a_version_it_speaks_else_its_newest() {
        for version in PROTOCOL_VERSIONS {
            assert_eq!(
                initialize(&json!({ "protocolVersion": version }))["protocolVersion"],
                version
            );
        }
        for asked in [
            json!({ "protocolVersion": "2024-11-05" }),
            json!({}),
            Value::Null,
        ] {
            assert_eq!(initialize(&asked)["protocolVersion"], "2025-11-25");
        }
        let result = initialize(&Value::Null);
        assert_eq!(
            result["capabilities"],
            json!({ "tools": { "listChanged": false } })
        );
        assert_eq!(result["serverInfo"]["name"], "campbooks");
        assert!(
            result["instructions"]
                .as_str()
                .unwrap()
                .contains("never send")
        );
    }

    fn tool(mutates: bool) -> Tool {
        Tool {
            name: "tasks_list".to_owned(),
            operation: "tasks.list".to_owned(),
            mutates,
            undo: mutates.then(|| "tasks_not_needed".to_owned()),
            scopes: vec!["tasks:read".to_owned()],
            arguments: std::collections::BTreeSet::new(),
            definition: json!({}),
        }
    }

    #[test]
    fn a_result_is_its_json_and_a_change_names_its_undo() {
        let read = success(&tool(false), json!({"tasks": []}));
        assert_eq!(read["isError"], false);
        assert_eq!(read["structuredContent"], json!({"tasks": []}));
        assert!(read.get("_meta").is_none());
        let change = success(&tool(true), json!({"id": "t"}));
        assert_eq!(change["_meta"]["campbooks/undo"], "tasks_not_needed");
        assert!(
            change["content"][1]["text"]
                .as_str()
                .unwrap()
                .contains("its input schema says what it needs")
        );
        // A change answering nothing is done; a read answering nothing is no
        // answer.
        assert_eq!(
            success(&tool(true), Value::Null)["content"][0]["text"],
            "Done."
        );
        let empty = success(&tool(false), Value::Null);
        assert_eq!(empty["isError"], true, "{empty}");
    }

    #[test]
    fn a_result_over_256_kib_asks_to_narrow_the_query() {
        let big = json!({"text": "a".repeat(MAX_RESULT)});
        let refused = success(&tool(false), big);
        assert_eq!(refused["isError"], true);
        assert!(
            refused["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("narrow the query")
        );
        assert!(refused.get("structuredContent").is_none());
        let fits = success(&tool(false), json!({"text": "a".repeat(MAX_RESULT - 100)}));
        assert_eq!(fits["isError"], false);
    }

    #[test]
    fn an_origin_is_ours_by_scheme_host_and_port() {
        let ours = "https://app.example.com";
        for same in [
            "https://app.example.com",
            "https://APP.Example.com",
            "https://app.example.com:443",
            " https://app.example.com ",
        ] {
            assert!(
                same_origin(&HeaderValue::from_str(same.trim()).unwrap(), ours),
                "{same}"
            );
        }
        for other in [
            "http://app.example.com",
            "https://app.example.com:8443",
            "https://evil.example.com",
            "https://app.example.com.evil.example",
            "null",
            "",
            "app.example.com",
        ] {
            assert!(
                !same_origin(&HeaderValue::from_static(other), ours),
                "{other}"
            );
        }
        assert!(same_origin(
            &HeaderValue::from_static("http://localhost:8080"),
            "http://localhost:8080"
        ));
        assert!(!same_origin(
            &HeaderValue::from_static("http://localhost:8081"),
            "http://localhost:8080"
        ));
    }

    #[test]
    fn a_problem_reads_as_its_title_detail_code_and_status() {
        assert_eq!(
            problem_text(
                StatusCode::NOT_FOUND,
                &json!({ "title": "Not found", "detail": "This resource does not exist.",
                    "code": "not_found", "status": 404, "instance": "/x" })
            ),
            "Not found: This resource does not exist. (404 not_found)"
        );
        assert_eq!(
            problem_text(StatusCode::BAD_GATEWAY, &Value::Null),
            "Bad Gateway (502)"
        );
    }
}
