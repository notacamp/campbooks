//! Issuer metadata (OIDC Discovery 1.0, RFC 8414) and the
//! published signing keys.

use axum::{
    Json,
    extract::State,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use campbooks_kernel::{Operation, Result};

use super::Ctx;
use crate::{deps::Issuer, domain::clients::third_party_scopes};

/// How long others may cache the JWKS: an hour, well inside the week a new
/// key is published before it signs.
const JWKS_CACHE: &str = "public, max-age=3600";

/// Scopes every first-party client may ask for besides the API's.
pub const OIDC_SCOPES: [&str; 4] = ["openid", "profile", "email", "offline_access"];

fn metadata(issuer: &Issuer) -> serde_json::Value {
    let url = &issuer.url;
    let scopes: Vec<&str> = OIDC_SCOPES
        .iter()
        .copied()
        .chain(issuer.api_scopes.iter().map(|s| s.name))
        .collect();
    let mut metadata = serde_json::json!({
        "issuer": url,
        "authorization_endpoint": format!("{url}/oauth2/authorize"),
        "token_endpoint": format!("{url}/oauth2/token"),
        "revocation_endpoint": format!("{url}/oauth2/revoke"),
        "end_session_endpoint": format!("{url}/oauth2/end_session"),
        "jwks_uri": format!("{url}/oauth2/jwks"),
        "scopes_supported": scopes,
        "client_id_metadata_document_supported": issuer.clients.metadata_documents(),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token", "client_credentials"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post", "none"],
        "revocation_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post", "none"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["EdDSA"],
        "claims_supported": ["sub", "iss", "aud", "exp", "iat", "auth_time", "nonce", "sid", "amr",
            "email", "email_verified", "name"],
        "authorization_response_iss_parameter_supported": true,
        "prompt_values_supported": ["none", "login", "consent", "select_account"],
    });
    // Only where self-registration is on (CAMPBOOKS_OAUTH__DYNAMIC_REGISTRATION).
    if issuer.clients.dynamic_registration() {
        metadata["registration_endpoint"] = format!("{url}/oauth2/register").into();
    }
    metadata
}

/// OIDC Discovery metadata.
#[utoipa::path(
    get,
    path = "/.well-known/openid-configuration",
    tag = "identity",
    operation_id = "identity.openid_configuration",
    extensions(("x-campbooks" = json!(Operation::query().access("identity.discovery", campbooks_kernel::authz::Action::Read)))),
    security(()),
    responses(
        (status = 200, description = "The issuer's metadata.", body = Object),
        (status = 404, description = "Another identity provider serves this instance."),
    ),
)]
pub async fn openid_configuration(State(ctx): State<Ctx>) -> Result<Json<serde_json::Value>> {
    Ok(Json(metadata(ctx.issuer()?)))
}

/// OAuth 2.0 authorization server metadata (RFC 8414): the same document.
#[utoipa::path(
    get,
    path = "/.well-known/oauth-authorization-server",
    tag = "identity",
    operation_id = "identity.authorization_server_metadata",
    extensions(("x-campbooks" = json!(Operation::query().access("identity.discovery", campbooks_kernel::authz::Action::Read)))),
    security(()),
    responses(
        (status = 200, description = "The issuer's metadata.", body = Object),
        (status = 404, description = "Another identity provider serves this instance."),
    ),
)]
pub async fn authorization_server_metadata(
    State(ctx): State<Ctx>,
) -> Result<Json<serde_json::Value>> {
    Ok(Json(metadata(ctx.issuer()?)))
}

/// The issuer's published signing keys (JWKS): the key that signs now, its
/// successor once published, and recently retired ones.
#[utoipa::path(
    get,
    path = "/oauth2/jwks",
    tag = "identity",
    operation_id = "identity.jwks",
    extensions(("x-campbooks" = json!(Operation::query().records(["identity.signing_key"]).access("identity.signing_key", campbooks_kernel::authz::Action::Read)))),
    security(()),
    responses(
        (status = 200, description = "The JWKS.", body = Object),
        (status = 404, description = "Another identity provider serves this instance."),
    ),
)]
pub async fn jwks(State(ctx): State<Ctx>) -> Result<Response> {
    let issuer = ctx.issuer()?;
    let document = issuer.keys.jwks(&ctx.state.db).await?;
    let mut response = Json(document).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(JWKS_CACHE));
    Ok(response)
}

/// RFC 9728 protected-resource metadata of `resource` (the API's or the
/// MCP server's identifier, named `name`): the issuer that protects it and
/// the scopes a third party may ask for (`scopes`, besides the OIDC ones).
fn resource_metadata(
    issuer: &Issuer,
    resource: &str,
    name: &str,
    scopes: Vec<String>,
) -> serde_json::Value {
    let scopes: Vec<String> = OIDC_SCOPES
        .iter()
        .map(|s| (*s).to_owned())
        .chain(scopes)
        .collect();
    serde_json::json!({
        "resource": resource,
        "authorization_servers": [issuer.url],
        "scopes_supported": scopes,
        "bearer_methods_supported": ["header"],
        "resource_name": name,
    })
}

/// The API's metadata.
fn api_metadata(issuer: &Issuer) -> serde_json::Value {
    resource_metadata(
        issuer,
        &issuer.resource,
        "Campbooks API",
        third_party_scopes(&issuer.api_scopes),
    )
}

/// The URL of the API's protected-resource metadata (RFC 9728 §3.1: the
/// well-known path inserted before the resource's path), for
/// `WWW-Authenticate: Bearer resource_metadata=`.
pub fn resource_metadata_url(issuer: &Issuer) -> String {
    format!(
        "{}{RESOURCE_METADATA_PATH}{}",
        issuer.url,
        crate::deps::API_RESOURCE_PATH
    )
}

/// The URL of the MCP server's protected-resource metadata (RFC 9728 §3.1),
/// for its `WWW-Authenticate: Bearer resource_metadata=`.
pub fn mcp_resource_metadata_url(issuer: &Issuer) -> String {
    format!(
        "{}{RESOURCE_METADATA_PATH}{}",
        issuer.url,
        crate::deps::MCP_RESOURCE_PATH
    )
}

/// The well-known path of protected-resource metadata.
const RESOURCE_METADATA_PATH: &str = "/.well-known/oauth-protected-resource";

/// The API's protected-resource metadata (RFC 9728), at the path RFC 9728
/// §3.1 derives from its resource identifier, `<origin>/api`.
#[utoipa::path(
    get,
    path = "/.well-known/oauth-protected-resource/api",
    tag = "identity",
    operation_id = "identity.protected_resource_metadata",
    extensions(("x-campbooks" = json!(Operation::query().access("identity.discovery", campbooks_kernel::authz::Action::Read)))),
    security(()),
    responses(
        (status = 200, description = "The API's metadata.", body = Object),
        (status = 404, description = "Another identity provider serves this instance."),
    ),
)]
pub async fn protected_resource(State(ctx): State<Ctx>) -> Result<Json<serde_json::Value>> {
    Ok(Json(api_metadata(ctx.issuer()?)))
}

/// The same document at the root, for clients that look there.
#[utoipa::path(
    get,
    path = "/.well-known/oauth-protected-resource",
    tag = "identity",
    operation_id = "identity.protected_resource_metadata_root",
    extensions(("x-campbooks" = json!(Operation::query().access("identity.discovery", campbooks_kernel::authz::Action::Read)))),
    security(()),
    responses(
        (status = 200, description = "The API's metadata.", body = Object),
        (status = 404, description = "Another identity provider serves this instance."),
    ),
)]
pub async fn protected_resource_root(State(ctx): State<Ctx>) -> Result<Json<serde_json::Value>> {
    Ok(Json(api_metadata(ctx.issuer()?)))
}

/// The MCP server's protected-resource metadata (RFC 9728), at the path RFC
/// 9728 §3.1 derives from its resource identifier, `<origin>/mcp`. Its
/// tokens are for it alone: the API refuses them, and it refuses the API's.
#[utoipa::path(
    get,
    path = "/.well-known/oauth-protected-resource/mcp",
    tag = "identity",
    operation_id = "identity.protected_resource_metadata_mcp",
    extensions(("x-campbooks" = json!(Operation::query().access("identity.discovery", campbooks_kernel::authz::Action::Read)))),
    security(()),
    responses(
        (status = 200, description = "The MCP server's metadata.", body = Object),
        (status = 404, description = "Another identity provider serves this instance."),
    ),
)]
pub async fn protected_resource_mcp(State(ctx): State<Ctx>) -> Result<Json<serde_json::Value>> {
    let issuer = ctx.issuer()?;
    // Switched off (`CAMPBOOKS_MCP__ENABLED=off`): no MCP server to describe.
    if !issuer.mcp_served {
        return Err(campbooks_kernel::Error::NotFound);
    }
    // What its tools need, nothing more: a client that asks for every
    // listed scope (as MCP clients do) asks for what an agent may hold.
    let scopes = campbooks_kernel::operations::MCP_SCOPES
        .into_iter()
        .filter(|scope| issuer.api_scopes.iter().any(|s| s.name == *scope))
        .map(ToOwned::to_owned)
        .collect();
    Ok(Json(resource_metadata(
        issuer,
        &issuer.mcp_resource,
        "Campbooks MCP",
        scopes,
    )))
}
