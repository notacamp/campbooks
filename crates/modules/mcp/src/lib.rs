//! `campbooks-mcp` — the MCP server (campbooks-cloud#426): AI agents a
//! person connected call Campbooks' operations as tools, at `<origin>/mcp`.
//!
//! - **Transport**: MCP's Streamable HTTP, stateless and JSON only
//!   ([`transport`]): one JSON-RPC message per `POST /mcp`, answered as
//!   `application/json`; no session, no event stream, no batch.
//! - **Who**: every POST carries a bearer token the in-process issuer minted
//!   for `<origin>/mcp` (its own audience: an API token is refused here and
//!   an MCP token by the API), bound to the one workspace the person allowed
//!   the agent in on the consent screen, or a workspace's own client.
//! - **Tools** ([`tools`]): generated from the operation catalogue (ADR
//!   0013), one per operation that opts MCP in (`x-campbooks.mcp`, checked
//!   by `cargo xtask arch`: low-risk, in a workspace, JSON, and undoable or
//!   an undo). A token sees and calls the tools its scopes allow, never one
//!   managing accounts, workspaces, apps or the instance.
//! - **Calls** run through
//!   [`invoke`](campbooks_kernel::operations::invoke) as
//!   [`Caller::Mcp`](campbooks_kernel::operations::Caller::Mcp): the same
//!   router, extractors, scope, membership and resource checks as the API,
//!   counted in their own rate-limit bucket, tracked with the agent as the
//!   actor, and never the person's own request.
//!
//! The module adds no operation to the catalogue and owns no schema: it is
//! one plain router the server merges, like the issuer's protocol routes.

#![forbid(unsafe_code)]

use std::sync::Arc;

use axum::{Router, routing::post};
use campbooks_kernel::{AppState, auth::TokenVerifier};
use serde_json::Value;

mod jsonrpc;
pub mod tools;
mod transport;

pub use tools::{Tool, Tools, tool_name};

/// The module's name.
pub const NAME: &str = "mcp";

/// Where the MCP server is served.
pub const PATH: &str = "/mcp";

/// The protocol versions this server speaks, newest first.
/// (2025-03-26 is not among them: it requires batches, which this server
/// does not take.)
pub const PROTOCOL_VERSIONS: [&str; 2] = ["2025-11-25", "2025-06-18"];

/// What the router is built with.
#[derive(Debug, Clone)]
pub struct McpDeps {
    /// The full OpenAPI document as JSON: the tools' schemas.
    pub spec: Arc<Value>,
    /// The verifier of tokens for the MCP server: the API's (with its
    /// revocation) for the audience `resource`.
    pub verifier: TokenVerifier,
    /// The MCP server's resource identifier, `<origin>/mcp`: the audience
    /// of its tokens.
    pub resource: String,
    /// Its protected-resource metadata, named in every Bearer challenge
    /// (RFC 9728 §5.1).
    pub metadata_url: String,
    /// The instance's public origin: the only `Origin` a browser-borne
    /// request may name.
    pub origin: String,
}

/// The MCP server's router (`POST /mcp`; `GET`, `DELETE` and the rest 405),
/// its tools built once from `state`'s catalogue and `deps.spec`. An
/// operation that cannot be a tool is left out and logged.
pub fn router(state: AppState, deps: McpDeps) -> Router {
    let (tools, skipped) = match state.operations.catalogue() {
        Some(catalogue) => Tools::build(catalogue, &deps.spec),
        None => (Tools::default(), Vec::new()),
    };
    for why in &skipped {
        tracing::warn!(why = %why, "an MCP operation is not served as a tool");
    }
    tracing::debug!(tools = tools.len(), "MCP tools ready");
    let server = Arc::new(transport::Server {
        state,
        verifier: deps.verifier,
        origin: deps.origin,
        tools,
    });
    Router::new()
        .route(PATH, post(transport::post).fallback(transport::not_allowed))
        .with_state(server)
        .layer(axum::middleware::from_fn_with_state(
            Arc::<str>::from(deps.metadata_url),
            campbooks_kernel::auth::challenge_with_resource_metadata,
        ))
}

#[cfg(test)]
mod tests;
