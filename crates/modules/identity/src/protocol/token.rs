//! `/oauth2/token` (`authorization_code`, `refresh_token`,
//! `client_credentials`) and `/oauth2/revoke` (RFC 7009).
//!
//! Confidential clients authenticate with `client_secret_basic` or
//! `client_secret_post`; public clients send only `client_id` and rely on
//! PKCE. Only a workspace's own confidential client may use
//! `client_credentials`; its token is bound to its workspace. Every token is
//! for the API's resource or the MCP server's (RFC 8707: another `resource`
//! is `invalid_target`); a code or refresh token stays for the resource it
//! was authorized for, and naming the other one is `invalid_target` too.
//! Responses are `no-store`; errors are RFC 6749 §5.2 JSON. Nothing a
//! client sends is logged. Requests from the network count against a
//! per-address limit.

use std::time::Duration;

use axum::{
    Form, Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse as _, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use campbooks_kernel::{
    Operation, Result, Risk,
    rate_limit::{ClientIp, Limit, RateKey},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::Ctx;
use crate::{
    deps::Issuer,
    domain::{
        accounts,
        clients::{self, Client, Kind},
        consents, sessions,
        tokens::{self, Grant, Mint, OFFLINE_ACCESS, Refusal, TOKEN_LIFETIME},
        tracked,
    },
    events::RefreshReuseDetected,
    tracking,
    web::{no_store, oauth_error},
};

/// A token request (`application/x-www-form-urlencoded`).
#[derive(Deserialize, ToSchema)]
pub struct TokenForm {
    /// `authorization_code`, `refresh_token` or `client_credentials`.
    pub grant_type: Option<String>,
    /// The authorization code.
    pub code: Option<String>,
    /// The redirect URI the code was issued for.
    pub redirect_uri: Option<String>,
    /// The PKCE verifier.
    pub code_verifier: Option<String>,
    /// The refresh token.
    pub refresh_token: Option<String>,
    /// The client (`client_secret_post`, or a public client).
    pub client_id: Option<String>,
    /// The client's secret (`client_secret_post`).
    pub client_secret: Option<String>,
    /// Space-separated scopes (`client_credentials`: at most what the
    /// client was given; missing means all of them).
    pub scope: Option<String>,
    /// The resource the token is for (RFC 8707): the API's or the MCP
    /// server's resource URI. A code or refresh token is for the resource it
    /// was authorized for: naming another is `invalid_target`.
    pub resource: Option<String>,
}

/// Token requests one address may send.
const TOKEN_LIMIT: Limit = Limit::new("identity.token", 120, Duration::from_mins(1));

/// A revocation request (`application/x-www-form-urlencoded`).
#[derive(Deserialize, ToSchema)]
pub struct RevokeForm {
    /// The token to revoke.
    pub token: Option<String>,
    /// `refresh_token` or `access_token`; a hint only.
    pub token_type_hint: Option<String>,
    /// The client (`client_secret_post`, or a public client).
    pub client_id: Option<String>,
    /// The client's secret (`client_secret_post`).
    pub client_secret: Option<String>,
}

/// A successful token response (RFC 6749 §5.1).
#[derive(Serialize, ToSchema)]
pub struct TokenResponse {
    /// The access token, a JWT for the API.
    pub access_token: String,
    /// Always `Bearer`.
    pub token_type: &'static str,
    /// Seconds until the access token expires.
    pub expires_in: i64,
    /// A new refresh token (rotated on every use).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// The ID token (when `openid` was granted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    /// The granted scopes.
    pub scope: String,
}

/// The client id and secret a request presents: HTTP Basic (RFC 6749
/// §2.3.1, form-urlencoded id and secret) or the form fields; never both.
fn credentials(
    headers: &HeaderMap,
    client_id: Option<&str>,
    client_secret: Option<&str>,
) -> Option<(String, Option<String>)> {
    let basic = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Basic "))
        .and_then(|encoded| STANDARD.decode(encoded.trim()).ok())
        .and_then(|decoded| String::from_utf8(decoded).ok());
    match (basic, client_secret) {
        (Some(_), Some(_)) => None,
        (Some(pair), None) => {
            let (id, secret) = pair.split_once(':')?;
            let decode = |s: &str| {
                url::form_urlencoded::parse(format!("v={s}").as_bytes())
                    .next()
                    .map(|(_, v)| v.into_owned())
            };
            let id = decode(id)?;
            if client_id.is_some_and(|form_id| form_id != id) {
                return None;
            }
            Some((id, Some(decode(secret)?)))
        }
        (None, secret) => Some((client_id?.to_owned(), secret.map(ToOwned::to_owned))),
    }
}

/// The client a request authenticates as.
async fn authenticate(
    db: &sqlx::PgPool,
    issuer: &Issuer,
    headers: &HeaderMap,
    client_id: Option<&str>,
    client_secret: Option<&str>,
) -> Result<Option<Client>> {
    let Some((id, secret)) = credentials(headers, client_id, client_secret) else {
        return Ok(None);
    };
    let Some(client) = issuer.clients.find(db, &id).await? else {
        return Ok(None);
    };
    Ok(client.authenticates(secret.as_deref()).then_some(client))
}

/// Exchange an authorization code, a refresh token or a workspace client's
/// credentials for tokens.
#[utoipa::path(
    post,
    path = "/oauth2/token",
    tag = "identity",
    operation_id = "identity.token",
    extensions(("x-campbooks" = json!(Operation::command(Risk::Low).secret_once().records(["identity.authorization_code", "identity.refresh_token"]).access("identity.token", campbooks_kernel::authz::Action::Write)))),
    request_body(content = TokenForm, content_type = "application/x-www-form-urlencoded"),
    security(()),
    responses(
        (status = 200, description = "Tokens.", body = TokenResponse),
        (status = 400, description = "`invalid_request`, `invalid_grant`, `invalid_scope`, \
            `invalid_target`, `unauthorized_client` or `unsupported_grant_type`."),
        (status = 401, description = "`invalid_client`."),
        (status = 404, description = "Another identity provider serves this instance."),
        (status = 429, description = "`rate_limited`.", body = campbooks_kernel::Problem,
            content_type = "application/problem+json"),
    ),
)]
pub async fn token(
    State(ctx): State<Ctx>,
    ip: ClientIp,
    headers: HeaderMap,
    Form(form): Form<TokenForm>,
) -> Result<Response> {
    let issuer = ctx.issuer()?;
    ctx.state
        .rate_limits
        .check(&ctx.state.db, &TOKEN_LIMIT, &RateKey::ip(ip))
        .await?;
    let Some(client) = authenticate(
        &ctx.state.db,
        issuer,
        &headers,
        form.client_id.as_deref(),
        form.client_secret.as_deref(),
    )
    .await?
    else {
        return Ok(oauth_error(StatusCode::UNAUTHORIZED, "invalid_client"));
    };
    if let Some(refused) = refuse_early(issuer, &client, &form) {
        return Ok(refused);
    }
    let now = issuer.now();
    if form.grant_type.as_deref() == Some("client_credentials") {
        // Checked by `refuse_early`: the API's, the MCP server's, or none
        // (the API's).
        let resource = form.resource.as_deref().unwrap_or(&issuer.resource);
        return client_credentials(&ctx, issuer, &client, form.scope.as_deref(), resource, now)
            .await;
    }
    let mut tx = ctx.state.db.begin().await?;
    let (grant, refresh_token, nonce, family, code) = match form.grant_type.as_deref() {
        Some("authorization_code") => {
            let (Some(code), Some(redirect_uri), Some(verifier)) =
                (&form.code, &form.redirect_uri, &form.code_verifier)
            else {
                return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_request"));
            };
            match tokens::redeem_code(
                &mut tx,
                code,
                &client.id,
                redirect_uri,
                verifier,
                &issuer.resource,
                now,
            )
            .await?
            {
                Ok(redeemed) => {
                    if wrong_target(issuer, &form, &redeemed.grant) {
                        // Nothing is spent: the code stays as it was.
                        tx.rollback().await?;
                        return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_target"));
                    }
                    let refresh = if has_scope(&redeemed.grant, OFFLINE_ACCESS)
                        && client.may_use("refresh_token")
                    {
                        let (family, token) =
                            tokens::create_family(&mut tx, &redeemed.grant, &client, now).await?;
                        tokens::attach_family(&mut tx, code, family).await?;
                        Some((family, token))
                    } else {
                        None
                    };
                    let (family, refresh) = refresh.unzip();
                    (redeemed.grant, refresh, redeemed.nonce, family, true)
                }
                Err(refusal) => return refused(&ctx, tx, &client, refusal).await,
            }
        }
        Some("refresh_token") => {
            let Some(token) = &form.refresh_token else {
                return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_request"));
            };
            match tokens::rotate(&mut tx, token, &client, &issuer.resource, now).await? {
                Ok((grant, ..)) if wrong_target(issuer, &form, &grant) => {
                    // Nothing is rotated: the refresh token stays as it was.
                    tx.rollback().await?;
                    return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_target"));
                }
                Ok((grant, next, family)) => (grant, Some(next), None, Some(family), false),
                Err(refusal) => return refused(&ctx, tx, &client, refusal).await,
            }
        }
        Some(_) => {
            return Ok(oauth_error(
                StatusCode::BAD_REQUEST,
                "unsupported_grant_type",
            ));
        }
        None => return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_request")),
    };
    let exchanged = Issued {
        grant,
        refresh_token,
        nonce,
        family,
        code,
    };
    respond(&ctx, issuer, &client, tx, exchanged, now).await
}

/// What a code or refresh token was exchanged for, before signing.
struct Issued {
    grant: Grant,
    refresh_token: Option<String>,
    nonce: Option<String>,
    /// The refresh family the sign-in holds, stamped on the access token.
    family: Option<uuid::Uuid>,
    /// Whether an authorization code was redeemed (not a refresh token
    /// rotated): only that is tracked, once per sign-in per client.
    code: bool,
}

/// Commit `tx` and answer the tokens `exchanged` stands for, with an ID token
/// (carrying its nonce) when `openid` was granted.
async fn respond(
    ctx: &Ctx,
    issuer: &Issuer,
    client: &Client,
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    exchanged: Issued,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Response> {
    let Issued {
        grant,
        refresh_token,
        nonce,
        family,
        code,
    } = exchanged;
    // A code or refresh token of an app that needs consent stands on that
    // consent: revoked, replaced by one for another workspace, or narrower,
    // and nothing more is minted (the transaction rolls back). Its id goes on
    // the access token, so revoking it stops the token at once.
    let consent = if client.needs_consent() {
        let Some(consent) = consents::covering(
            &ctx.state.db,
            grant.account_id,
            &client.id,
            grant.workspace,
            &grant.scope,
        )
        .await?
        else {
            return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_grant"));
        };
        Some(consent)
    } else {
        None
    };
    // The allow-list is judged again at every exchange, so tightening it cuts
    // access at the next refresh (the transaction rolls back, nothing more
    // is minted).
    let allow = ctx.allow_list()?;
    if !accounts::is_allowed(
        &mut *ctx.state.db.acquire().await?,
        &allow,
        grant.account_id,
    )
    .await?
    {
        return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_grant"));
    }
    // Read under a share lock until the commit: a suspension or sign out
    // everywhere committing now is either seen here or waits, and then
    // takes an epoch later than these tokens.
    let Some(profile) = accounts::profile_for_minting(&mut tx, grant.account_id).await? else {
        return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_grant"));
    };
    // A sign-in from before the account's last revocation mints nothing
    // more, whatever code or refresh token it still holds.
    if profile.revoked_for(grant.auth_time) {
        return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_grant"));
    }
    // A refresh rotation (every few minutes per session) is routine and not
    // tracked; the sign-in it renews, its abuse and its end are.
    if code {
        ctx.state
            .tracker
            .track(
                &mut tx,
                &tracking::TokensIssued {
                    account_id: grant.account_id,
                    session_id: grant.session_id,
                    client_kind: tracked::client_kind(client.kind),
                    client_id: tracked::client_ref(&client.id),
                    refresh_token_issued: refresh_token.is_some(),
                    scope_count: i64::try_from(grant.scope.split_whitespace().count())
                        .unwrap_or(i64::MAX),
                    workspace_bound: grant.workspace.is_some(),
                    resource: Some(issuer.tracked_resource(&grant.resource)),
                },
            )
            .await?;
    }
    tx.commit().await?;
    if !client.is_first_party() {
        clients::touch(&ctx.state.db, &client.id, now).await?;
    }
    let signer = issuer.keys.signer(&ctx.state.db).await?;
    let amr = sessions::amr(&ctx.state.db, grant.session_id).await?;
    let mint = Mint {
        amr: &amr,
        family,
        consent,
        issuer: &issuer.url,
        signer: &signer,
        grant: &grant,
        profile: &profile,
        now,
    };
    let id_token = if has_scope(&grant, "openid") {
        Some(mint.id_token(nonce.as_deref())?)
    } else {
        None
    };
    let body = TokenResponse {
        access_token: mint.access_token()?,
        token_type: "Bearer",
        expires_in: TOKEN_LIFETIME.num_seconds(),
        refresh_token,
        id_token,
        scope: grant.scope.clone(),
    };
    Ok(no_store(Json(body).into_response()))
}

/// Whether the grant may not become a token here: the request names
/// another resource than the grant's, or the grant's is no longer served
/// (the MCP server switched off, `CAMPBOOKS_MCP__ENABLED=off`).
fn wrong_target(issuer: &Issuer, form: &TokenForm, grant: &Grant) -> bool {
    names_another_resource(form, grant) || !issuer.accepts_resource(&grant.resource)
}

/// RFC 8707 §2.2: whether the request names a resource other than the one
/// `grant` was authorized for. A token for one resource never becomes a
/// token for the other.
fn names_another_resource(form: &TokenForm, grant: &Grant) -> bool {
    form.resource
        .as_deref()
        .is_some_and(|resource| resource != grant.resource)
}

/// `unauthorized_client` for a grant type the client may not use, and
/// `invalid_target` for a resource other than the API's and the MCP
/// server's.
fn refuse_early(issuer: &Issuer, client: &Client, form: &TokenForm) -> Option<Response> {
    if let Some(grant_type) = form.grant_type.as_deref()
        && matches!(
            grant_type,
            "authorization_code" | "refresh_token" | "client_credentials"
        )
        && !client.may_use(grant_type)
    {
        return Some(oauth_error(StatusCode::BAD_REQUEST, "unauthorized_client"));
    }
    form.resource
        .as_deref()
        .is_some_and(|resource| !issuer.accepts_resource(resource))
        .then(|| oauth_error(StatusCode::BAD_REQUEST, "invalid_target"))
}

/// RFC 6749 §4.4: a workspace's own confidential client, acting on its own
/// behalf in its workspace, for at most the scopes it was given, for
/// `resource` (the API's or the MCP server's). No refresh token, no ID
/// token.
async fn client_credentials(
    ctx: &Ctx,
    issuer: &Issuer,
    client: &Client,
    requested: Option<&str>,
    resource: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Response> {
    let (Kind::Workspace, Some(workspace), true) =
        (client.kind, client.workspace, client.is_confidential())
    else {
        return Ok(oauth_error(StatusCode::BAD_REQUEST, "unauthorized_client"));
    };
    // What it was given, less anything a third party may no longer hold
    // (the rules can tighten after registration).
    let allowed: Vec<String> = client
        .allowed_scopes
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter(|scope| clients::third_party_may_hold(scope))
        .collect();
    let scope: Vec<&str> = match requested {
        None => allowed.iter().map(String::as_str).collect(),
        Some(requested) => {
            let mut scope: Vec<&str> = Vec::new();
            for name in requested.split_whitespace() {
                if !allowed.iter().any(|a| a == name) {
                    return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_scope"));
                }
                if !scope.contains(&name) {
                    scope.push(name);
                }
            }
            scope
        }
    };
    let scope = scope.join(" ");
    // Already within what a third party may hold; checked again so a token
    // for the MCP server can never carry more, whatever changes above.
    if !issuer.resource_may_carry(resource, &scope) {
        return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_scope"));
    }
    clients::touch(&ctx.state.db, &client.id, now).await?;
    let signer = issuer.keys.signer(&ctx.state.db).await?;
    let access_token = tokens::client_access_token(
        &issuer.url,
        &signer,
        &client.id,
        &scope,
        workspace,
        resource,
        now,
    )?;
    let body = TokenResponse {
        access_token,
        token_type: "Bearer",
        expires_in: TOKEN_LIFETIME.num_seconds(),
        refresh_token: None,
        id_token: None,
        scope,
    };
    Ok(no_store(Json(body).into_response()))
}

fn has_scope(grant: &Grant, scope: &str) -> bool {
    grant.scope.split_whitespace().any(|s| s == scope)
}

/// Commit what a refusal changed (a revoked family on reuse), record reuse,
/// and answer `invalid_grant`.
async fn refused(
    ctx: &Ctx,
    mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
    client: &Client,
    refusal: Refusal,
) -> Result<Response> {
    if let Refusal::Reused { account_id } = refusal {
        let now = ctx.issuer()?.now();
        let event = RefreshReuseDetected {
            account: account_id,
            client: client.id.clone(),
        };
        accounts::audit(
            &mut tx,
            Some(account_id),
            "refresh_reuse_detected",
            serde_json::json!({ "client": client.id }),
            now,
        )
        .await?;
        ctx.state.events.publish(&mut tx, &event).await?;
        ctx.state
            .tracker
            .track(
                &mut tx,
                &tracking::RefreshReuseDetected {
                    account_id,
                    client_kind: tracked::client_kind(client.kind),
                    client_id: tracked::client_ref(&client.id),
                },
            )
            .await?;
        tracing::warn!(
            client = %client.id,
            "a spent code or rotated refresh token was used again; its tokens are revoked"
        );
    }
    tx.commit().await?;
    Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_grant"))
}

/// Revoke a refresh token and every token rotated from the same sign-in.
/// Access tokens are not tracked: they live ten minutes. Unknown tokens
/// answer 200 too (RFC 7009 §2.2).
#[utoipa::path(
    post,
    path = "/oauth2/revoke",
    tag = "identity",
    operation_id = "identity.revoke",
    extensions(("x-campbooks" = json!(Operation::command(Risk::Low).records(["identity.refresh_token"]).access("identity.token", campbooks_kernel::authz::Action::Delete)))),
    request_body(content = RevokeForm, content_type = "application/x-www-form-urlencoded"),
    security(()),
    responses(
        (status = 200, description = "Revoked, or nothing to revoke."),
        (status = 401, description = "`invalid_client`."),
        (status = 404, description = "Another identity provider serves this instance."),
    ),
)]
pub async fn revoke(
    State(ctx): State<Ctx>,
    ip: ClientIp,
    headers: HeaderMap,
    Form(form): Form<RevokeForm>,
) -> Result<Response> {
    let issuer = ctx.issuer()?;
    ctx.state
        .rate_limits
        .check(&ctx.state.db, &TOKEN_LIMIT, &RateKey::ip(ip))
        .await?;
    let Some(client) = authenticate(
        &ctx.state.db,
        issuer,
        &headers,
        form.client_id.as_deref(),
        form.client_secret.as_deref(),
    )
    .await?
    else {
        return Ok(oauth_error(StatusCode::UNAUTHORIZED, "invalid_client"));
    };
    let Some(token) = &form.token else {
        return Ok(oauth_error(StatusCode::BAD_REQUEST, "invalid_request"));
    };
    let mut tx = ctx.state.db.begin().await?;
    if let Some((family, account_id)) =
        tokens::revoke_token(&mut tx, token, &client.id, issuer.now()).await?
    {
        ctx.state
            .tracker
            .track(
                &mut tx,
                &tracking::RefreshTokenRevoked {
                    family_id: family,
                    account_id,
                    client_kind: tracked::client_kind(client.kind),
                    client_id: tracked::client_ref(&client.id),
                },
            )
            .await?;
    }
    tx.commit().await?;
    Ok(no_store(StatusCode::OK.into_response()))
}
