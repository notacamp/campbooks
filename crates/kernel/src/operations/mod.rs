//! The operation catalogue (ADR 0013): the OpenAPI document generated from
//! the handlers is the one list of what Campbooks can do.
//!
//! Every operation is an ordinary axum handler with a `#[utoipa::path]` that
//! carries
//!
//! - a stable `operation_id`, `<module>.<verb>[_<noun>]`, never renamed;
//! - its `security` (a scope, or explicitly public);
//! - one vendor extension, `x-campbooks`, built from an [`Operation`]:
//!   whether it mutates, the operation that undoes it, whether automation
//!   rules, the assistant and MCP agents may call it, its [`Risk`], the record types
//!   it touches, and when it is counted in a tighter
//!   [rate-limit class](RateLimit) than its method's.
//!
//! ```text
//! #[utoipa::path(
//!     post,
//!     path = "/api/v1/conversations/threads/{id}/archive",
//!     operation_id = "conversations.archive",
//!     security(("bearer" = ["conversations:write"])),
//!     extensions(("x-campbooks" = json!(Operation::command(Risk::Low)
//!         .undo("conversations.unarchive")
//!         .automation()
//!         .assistant()
//!         .records(["conversations.thread"]).access("conversations.conversation", campbooks_kernel::authz::Action::Write)))),
//!     responses(…),
//! )]
//! pub async fn handler(…) -> Result<…> { … }
//! ```
//!
//! `cargo xtask arch` checks every operation of the generated document: an
//! `operationId` prefixed by its module and unique, a complete `x-campbooks`
//! block, explicit security, `undo` naming an existing mutating operation,
//! and `mutates` matching the HTTP method.
//!
//! The server [`compose`]s the modules' routes: it parses the document into
//! a [`Catalogue`], puts every route behind the idempotency layer and
//! installs the result in [`AppState`]. Automation and the assistant run
//! operations by id through [`invoke`], which dispatches a request through
//! that same router (same extractors, scope and membership checks,
//! idempotency) on behalf of a [`Principal`](crate::auth::Principal).

mod catalogue;
mod invoke;
mod read_rules;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use axum::Router;
use serde::{Deserialize, Serialize};
use utoipa_axum::router::OpenApiRouter;

use crate::{AppState, idempotency, rate_limit};

pub use catalogue::{Catalogue, OperationInfo};
pub(crate) use invoke::InvokedBy;
pub use invoke::{Caller, Invocation, InvokeError, Operations, Output, invoke};
pub use read_rules::ReadRules;

/// Name of the OpenAPI vendor extension that carries an [`Operation`].
pub const EXTENSION: &str = "x-campbooks";

/// The scopes an operation that opts MCP in may require (campbooks-cloud#426):
/// reading what a person sees in a workspace, and the changes the owner
/// allowed AI agents. Everything else (`identity:*`, `workspaces:write` and
/// `admin`, `admin:access`, `assistant:*`, `connectors:write`, `system:*`
/// and any scope added later) is refused until it is listed here: `cargo
/// xtask arch` refuses `x-campbooks.mcp` on an operation requiring another,
/// and the MCP server serves no tool that does. `conversations:send` covers
/// drafts only: sending is high-risk, so never an agent's.
pub const MCP_SCOPES: [&str; 14] = [
    "workspaces:read",
    "conversations:read",
    "pages:read",
    "schedule:read",
    "tasks:read",
    "attention:read",
    "search:read",
    "connectors:read",
    "conversations:write",
    "conversations:send",
    "pages:write",
    "schedule:write",
    "tasks:write",
    "attention:write",
];

/// How much harm a mistaken call can do. High-risk operations are a
/// person's own request only: none opts automation, the assistant or MCP
/// agents in (`cargo xtask arch`, campbooks-cloud#242), since a call's
/// `confirmed` flag is set by the code making it and proves no click. [`invoke`] still
/// refuses one that is not confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Easily reversed or harmless (archive, label, read).
    Low,
    /// Hard or impossible to reverse, or visible to other people (send,
    /// delete, pay).
    High,
}

/// The `x-campbooks` metadata of one operation, written in its
/// `#[utoipa::path]` as
/// `extensions(("x-campbooks" = json!(Operation::query().records([…]))))`.
///
/// Start from [`query`](Self::query) (reads) or [`command`](Self::command)
/// (writes); automation and the assistant are opted in explicitly.
// The extension's flags are independent yes/no facts read by different
// consumers (the catalogue, automation, the assistant, the idempotency
// layer); an enum would only rename them.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    /// Whether the operation changes state. `true` only for
    /// POST/PUT/PATCH/DELETE, `false` only for GET/HEAD.
    pub mutates: bool,
    /// The `operationId` of the operation that reverses this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<String>,
    /// Whether automation rules may call it.
    pub automation: bool,
    /// Whether the assistant may call it.
    pub assistant: bool,
    /// Whether an AI agent may call it as a tool of the MCP server
    /// (campbooks-cloud#426): a workspace-scoped JSON operation that is
    /// low-risk and, when it changes something, undoable by another MCP
    /// operation (checked by `cargo xtask arch`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mcp: bool,
    /// How much harm a mistaken call can do.
    pub risk: Risk,
    /// The record types (`<module>.<record>`) it reads or changes.
    pub records: Vec<String>,
    /// Where a read takes its inputs, when not from the URL: `body` for a
    /// read served by POST because its inputs hold personal data
    /// (addresses, subjects) that URLs would leak to access logs, proxies
    /// and browser history. Only with `mutates: false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_in: Option<QueryIn>,
    /// The resource type it acts on and the action it takes, checked with
    /// [`authz::authorize`](crate::authz::authorize) (ADR 0017). Required
    /// by `cargo xtask arch` on every operation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<crate::authz::OperationAccess>,
    /// The per-caller rate-limit class it is counted in instead of the
    /// write class ([`rate_limit::api`](crate::rate_limit::api)). Only
    /// tighter classes exist, and only for mutating operations (checked by
    /// `cargo xtask arch`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limit: Option<RateLimit>,
    /// Its successful answer shows a secret this once (a new app's client
    /// secret, an invitation's link, a single-use ticket): the
    /// [idempotency](crate::idempotency) layer keeps no copy of it, and a
    /// replay of the key answers 409 `idempotency_secret_shown_once`.
    /// Only for mutating operations (checked by `cargo xtask arch`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret_once: bool,
}

/// A rate-limit class an operation declares to be counted in, tighter than
/// the write class its method gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateLimit {
    /// It sends mail in the caller's name: the send class, counted per
    /// person across all their apps.
    Send,
}

/// Where a read that is not a GET takes its inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryIn {
    /// The request body of a POST.
    Body,
}

impl Operation {
    /// A read: does not mutate, low risk, not exposed to automation or the
    /// assistant until opted in.
    pub fn query() -> Self {
        Self {
            mutates: false,
            undo: None,
            automation: false,
            assistant: false,
            mcp: false,
            risk: Risk::Low,
            records: Vec::new(),
            query_in: None,
            access: None,
            rate_limit: None,
            secret_once: false,
        }
    }

    /// A read served by POST, because its inputs hold personal data that
    /// must stay out of URLs (see [`query_in`](Self::query_in)).
    pub fn body_query() -> Self {
        Self {
            query_in: Some(QueryIn::Body),
            ..Self::query()
        }
    }

    /// A write of the given risk, not exposed to automation or the
    /// assistant until opted in.
    pub fn command(risk: Risk) -> Self {
        Self {
            mutates: true,
            risk,
            ..Self::query()
        }
    }

    /// Name the operation (`operationId`) that reverses this one.
    #[must_use]
    pub fn undo(mut self, operation_id: &str) -> Self {
        self.undo = Some(operation_id.to_owned());
        self
    }

    /// Let automation rules call it.
    #[must_use]
    pub fn automation(mut self) -> Self {
        self.automation = true;
        self
    }

    /// Let the assistant call it.
    #[must_use]
    pub fn assistant(mut self) -> Self {
        self.assistant = true;
        self
    }

    /// Let AI agents call it as a tool of the MCP server.
    #[must_use]
    pub fn mcp(mut self) -> Self {
        self.mcp = true;
        self
    }

    /// The record types (`<module>.<record>`) it reads or changes.
    #[must_use]
    pub fn records<I, S>(mut self, records: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.records = records.into_iter().map(Into::into).collect();
        self
    }

    /// The resource type (`<module>.<record>`, in the access catalogue) it
    /// acts on, and the action (ADR 0017).
    #[must_use]
    pub fn access(mut self, resource: &str, action: crate::authz::Action) -> Self {
        self.access = Some(crate::authz::OperationAccess {
            resource: resource.to_owned(),
            action,
        });
        self
    }

    /// Count it in the rate-limit class `class` instead of the write class.
    #[must_use]
    pub fn rate_limit(mut self, class: RateLimit) -> Self {
        self.rate_limit = Some(class);
        self
    }

    /// Its successful answer shows a secret this once: never stored for
    /// replay (see the `secret_once` field).
    #[must_use]
    pub fn secret_once(mut self) -> Self {
        self.secret_once = true;
        self
    }

    /// Whether `caller` may invoke an operation carrying this metadata.
    pub fn allows(&self, caller: Caller) -> bool {
        match caller {
            Caller::Automation => self.automation,
            Caller::Assistant => self.assistant,
            Caller::Mcp => self.mcp,
        }
    }
}

/// The composed API, ready to serve.
pub struct Composed {
    /// Every route, behind the idempotency layer; attach the state to serve it.
    pub routes: Router<AppState>,
    /// The OpenAPI document: the operation catalogue.
    pub spec: utoipa::openapi::OpenApi,
    /// The state with these operations installed, so
    /// [`invoke`] reaches the very same routes.
    pub state: AppState,
}

impl std::fmt::Debug for Composed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Composed")
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

/// Compose `api` (every module's routes) over `state`: parse its document
/// into the [`Catalogue`], put every route behind the
/// [idempotency](crate::idempotency) layer and, outside it, the per-caller
/// [rate limits](crate::rate_limit::api) (so a replay counts and a 429
/// never claims a key), with the
/// [`localize`](crate::i18n::localize) layer on both sides of it (inside,
/// so a stored response is already in the caller's language; outside, for
/// the idempotency layer's own problems), all inside the request's
/// [tracking context](crate::tracking::http), and install the result in the
/// state's [`Operations`]. HTTP requests and [`invoke`] then go through the
/// same router.
pub fn compose(api: OpenApiRouter<AppState>, state: AppState) -> Composed {
    let (routes, spec) = api.split_for_parts();
    let catalogue = Arc::new(Catalogue::from_openapi(&spec));
    let localize = || axum::middleware::from_fn_with_state(state.clone(), crate::i18n::localize);
    let routes = routes
        .route_layer(localize())
        .route_layer(axum::middleware::from_fn_with_state(
            idempotency::Idempotency::new(&state, Arc::clone(&catalogue)),
            idempotency::middleware,
        ))
        .route_layer(axum::middleware::from_fn_with_state(
            rate_limit::api::CallerLimits::api(&state, Arc::clone(&catalogue)),
            rate_limit::api::middleware,
        ))
        .route_layer(localize());
    // Outermost: the request's tracking context (ADR 0020), for the layers
    // above and the handler, invoked operations included.
    let routes = crate::tracking::http::around(
        routes,
        crate::tracking::http::HttpTracking::new(Arc::clone(&catalogue)),
    );
    let state = state.with_operations(Operations::new(routes.clone(), catalogue));
    Composed {
        routes,
        spec,
        state,
    }
}
