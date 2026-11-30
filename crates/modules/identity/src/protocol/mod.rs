//! The issuer's protocol endpoints: OAuth 2.1 / OIDC
//! (`/.well-known/*`, `/oauth2/*`) and the provider round trips and actions
//! behind the sign-in screens (`/auth/*`).
//!
//! These serve browsers and OAuth clients, not the operation catalogue: like
//! the web BFF's, they are documented in the OpenAPI document but no
//! automation or assistant may call them. When the issuer does not run in
//! this process (another identity provider is configured), every one of them
//! answers 404.
//!
//! The sign-in and consent screens themselves are the web client's
//! (`/sign-in`, `/sign-in/new`, `/consent`); these endpoints redirect there
//! and answer their calls.

pub mod authorize;
pub mod consent;
pub mod discovery;
pub mod end_session;
mod link;
pub mod passkey;
pub mod register;
pub mod sign_in;
pub mod token;

use std::sync::Arc;

use axum::{
    Router,
    extract::{DefaultBodyLimit, FromRef},
    http::HeaderMap,
};
use campbooks_kernel::{AppState, Error, Result, config::AllowList};
use chrono::{DateTime, Utc};
use utoipa::openapi::OpenApi;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    deps::{Deps, Issuer},
    domain::accounts::ProviderIdentity,
    upstream::{Provider, client::Upstream},
};

/// The web client's sign-in screen.
pub const SIGN_IN_PATH: &str = "/sign-in";
/// The web client's new-account screen.
pub const NEW_ACCOUNT_PATH: &str = "/sign-in/new";

/// What the protocol handlers reach. Cheap to clone.
#[derive(Clone)]
pub struct Ctx {
    /// The application state.
    pub state: AppState,
    /// The module's dependencies.
    pub deps: Deps,
}

impl Ctx {
    /// The in-process issuer; 404 when another identity provider is used.
    pub fn issuer(&self) -> Result<&Arc<Issuer>> {
        self.deps.issuer.as_ref().ok_or(Error::NotFound)
    }
}

impl Ctx {
    /// Who may sign in at all (`CAMPBOOKS_SIGNUP__ALLOWED`). Startup rejects
    /// a malformed list; should one get here anyway, nobody is let in.
    pub fn allow_list(&self) -> Result<AllowList> {
        self.state
            .config
            .signup
            .allow_list()
            .map_err(|_| Error::internal("CAMPBOOKS_SIGNUP__ALLOWED is malformed"))
    }

    /// Whether the allow-list lets a provider identity in: its address must
    /// be one the provider verified, and listed.
    pub fn permits_identity(&self, identity: &ProviderIdentity) -> Result<bool> {
        let allow = self.allow_list()?;
        Ok(allow.permits(
            identity
                .email
                .as_deref()
                .filter(|_| identity.email_verified),
        ))
    }
}

impl FromRef<Ctx> for AppState {
    fn from_ref(ctx: &Ctx) -> Self {
        ctx.state.clone()
    }
}

impl Issuer {
    /// The client of `provider`, when this instance has one.
    pub fn upstream(&self, provider: Provider) -> Option<&Upstream> {
        self.upstreams.iter().find(|u| u.provider() == provider)
    }

    /// The time.
    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// Whether `resource` names a resource this issuer mints tokens for (RFC
    /// 8707): the API's, or the MCP server's while it is served, compared
    /// exactly.
    pub fn accepts_resource(&self, resource: &str) -> bool {
        resource == self.resource || (self.mcp_served && resource == self.mcp_resource)
    }

    /// Whether a token for `resource` may carry every scope of `scope`
    /// (space-separated). The API's may carry whatever the client may hold;
    /// the MCP server's only what a third party may hold (the OIDC scopes
    /// too), never `identity:*`, `workspaces:write`, `workspaces:admin` or
    /// `admin:access`, whoever the client is.
    pub fn resource_may_carry(&self, resource: &str, scope: &str) -> bool {
        resource != self.mcp_resource
            || scope
                .split_whitespace()
                .all(crate::domain::clients::third_party_may_hold)
    }

    /// The tracking plan's name of `resource` (never its URL).
    pub fn tracked_resource(&self, resource: &str) -> crate::tracking::TokenResource {
        if resource == self.mcp_resource {
            crate::tracking::TokenResource::Mcp
        } else {
            crate::tracking::TokenResource::Api
        }
    }

    /// The issuer session cookie the request carries.
    pub fn session_cookie(&self, headers: &HeaderMap) -> Option<String> {
        self.cookies.read(headers, crate::web::SESSION_COOKIE)
    }
}

fn openapi_router() -> OpenApiRouter<Ctx> {
    OpenApiRouter::new()
        .routes(routes!(discovery::openid_configuration))
        .routes(routes!(discovery::authorization_server_metadata))
        .routes(routes!(discovery::jwks))
        .routes(routes!(discovery::protected_resource))
        .routes(routes!(discovery::protected_resource_root))
        .routes(routes!(discovery::protected_resource_mcp))
        .routes(routes!(register::register))
        .routes(routes!(authorize::authorize))
        .routes(routes!(token::token))
        .routes(routes!(token::revoke))
        .routes(routes!(
            end_session::end_session,
            end_session::end_session_post
        ))
        .routes(routes!(sign_in::request))
        .routes(routes!(sign_in::start))
        .routes(routes!(sign_in::callback))
        .routes(routes!(sign_in::new_account, sign_in::create_account))
        .routes(routes!(consent::get, consent::answer))
        .merge(passkey_routes())
}

/// The passkey ceremonies, which read at most [`passkey::MAX_BODY`] bytes of
/// an unauthenticated body.
fn passkey_routes() -> OpenApiRouter<Ctx> {
    OpenApiRouter::new()
        .routes(routes!(passkey::sign_in_options))
        .routes(routes!(passkey::sign_in))
        .routes(routes!(passkey::sign_up_options))
        .routes(routes!(passkey::sign_up))
        .layer(DefaultBodyLimit::max(passkey::MAX_BODY))
}

/// The protocol endpoints over `state` and `deps`, ready to merge into the
/// server's application.
pub fn router(state: AppState, deps: Deps) -> Router {
    let (router, _) = openapi_router().split_for_parts();
    router.with_state(Ctx { state, deps })
}

/// Their OpenAPI document.
pub fn openapi() -> OpenApi {
    openapi_router().into_openapi()
}
