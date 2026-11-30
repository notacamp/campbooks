//! `campbooks login`: the authorization code flow with PKCE over a loopback
//! redirect (RFC 8252, RFC 7636), as the first-party public client
//! `campbooks-cli`.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use secrecy::{ExposeSecret as _, SecretString};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use url::Url;

use crate::{
    callback::{self, Expected, Outcome, Pages, safe_code},
    config::{Config, Profile},
    ctx::Ctx,
    discovery::{self, Discovery},
    error::{EXIT_AUTH, Error, Result},
    origin::Origin,
    pkce,
    workspaces::{self, Workspace},
};

/// The OAuth client id of this CLI.
pub const CLIENT_ID: &str = "campbooks-cli";

/// What `login` asks for without `--scope`: read-only.
const DEFAULT_SCOPES: [&str; 9] = [
    "openid",
    "email",
    "profile",
    "offline_access",
    "workspaces:read",
    "conversations:read",
    "attention:read",
    "tasks:read",
    "schedule:read",
];

/// The options of `login`.
pub struct Options {
    /// Print the address instead of opening a browser.
    pub no_browser: bool,
    /// Scopes to ask for besides the defaults.
    pub scopes: Vec<String>,
}

/// The token endpoint's answer to a code.
#[derive(Deserialize)]
struct Tokens {
    access_token: SecretString,
    refresh_token: Option<SecretString>,
    id_token: Option<String>,
    scope: Option<String>,
}

/// What the ID token says about the account (for display only).
struct Claims {
    sub: String,
    email: Option<String>,
    name: Option<String>,
}

/// Sign in.
pub async fn run(ctx: &mut Ctx, options: &Options) -> Result<()> {
    let origin = ctx.login_origin()?;
    let found = discovery::discover(ctx, &origin).await?;
    let scopes = requested_scopes(&options.scopes);
    let state = random(ctx)?;
    let nonce = random(ctx)?;
    let verifier = random(ctx)?;
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|_| ctx.internal("loopback listener"))?;
    let port = listener
        .local_addr()
        .map_err(|_| ctx.internal("loopback listener"))?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let url = authorize_url(
        ctx,
        &found,
        &[
            ("redirect_uri", redirect.as_str()),
            ("scope", scopes.join(" ").as_str()),
            ("state", state.as_str()),
            ("nonce", nonce.as_str()),
            ("code_challenge", pkce::challenge(&verifier).as_str()),
        ],
    )?;
    announce(ctx, &origin, &url, options.no_browser);
    let code = wait_for_code(ctx, &listener, &found, &state).await?;
    drop(listener);
    let tokens = exchange(ctx, &found, &redirect, &code, &verifier).await?;
    let claims = read_claims(ctx, &tokens, &found.issuer, &nonce)?;
    // Not having a workspace to default to is not a failed sign-in.
    let workspaces = workspaces::list(ctx, &origin, &tokens.access_token)
        .await
        .unwrap_or_default();
    store(ctx, &origin, found, &tokens, claims, &scopes, &workspaces)
}

/// The defaults and `--scope`s, each once, in order.
fn requested_scopes(extra: &[String]) -> Vec<String> {
    let mut scopes: Vec<String> = Vec::new();
    for scope in DEFAULT_SCOPES
        .into_iter()
        .chain(extra.iter().flat_map(|s| s.split_whitespace()))
    {
        if !scopes.iter().any(|known| known == scope) {
            scopes.push(scope.to_owned());
        }
    }
    scopes
}

fn random(ctx: &Ctx) -> Result<String> {
    pkce::random_token().ok_or_else(|| ctx.internal("random number generator"))
}

/// The authorization request: the fixed parameters and `params`.
fn authorize_url(ctx: &Ctx, found: &Discovery, params: &[(&str, &str)]) -> Result<String> {
    let mut url = Url::parse(&found.endpoints.authorization)
        .map_err(|_| ctx.internal("authorization endpoint"))?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", CLIENT_ID)
            .append_pair("code_challenge_method", "S256")
            .append_pair("resource", &found.resource);
        for (name, value) in params {
            query.append_pair(name, value);
        }
    }
    Ok(url.into())
}

/// Open the browser, or say where to go.
fn announce(ctx: &mut Ctx, origin: &Origin, url: &str, no_browser: bool) {
    if !no_browser {
        let line = ctx.m.t("login.opening", &[("host", &origin.host())]);
        ctx.out.note(&line);
        if (ctx.browser)(url) {
            let line = ctx.m.t("login.waiting", &[]);
            ctx.out.note(&line);
            return;
        }
    }
    let line = ctx.m.t("login.open_url", &[]);
    ctx.out.note(&line);
    ctx.out.note(url);
    let line = ctx.m.t("login.waiting", &[]);
    ctx.out.note(&line);
}

fn login_failed(ctx: &Ctx, reason: &str) -> Error {
    Error::new(
        EXIT_AUTH,
        "login_failed",
        ctx.m.t("errors.login_failed", &[("reason", reason)]),
    )
}

/// Wait for the browser's redirect.
async fn wait_for_code(
    ctx: &Ctx,
    listener: &TcpListener,
    found: &Discovery,
    state: &str,
) -> Result<SecretString> {
    let pages = Pages::new(&ctx.m);
    let expected = Expected {
        state,
        issuer: &found.issuer,
    };
    match callback::wait(listener, &expected, &pages, ctx.login_timeout).await {
        Some(Outcome::Code(code)) => Ok(code),
        Some(Outcome::Denied) => Err(Error::new(
            EXIT_AUTH,
            "denied",
            ctx.m.t("errors.denied", &[]),
        )),
        Some(Outcome::Failed(reason)) => Err(login_failed(ctx, &reason)),
        None => Err(Error::new(
            EXIT_AUTH,
            "timeout",
            ctx.m.t("errors.timeout", &[]),
        )),
    }
}

/// Redeem the code.
async fn exchange(
    ctx: &Ctx,
    found: &Discovery,
    redirect: &str,
    code: &SecretString,
    verifier: &str,
) -> Result<Tokens> {
    let reply = ctx
        .post_form(
            &found.endpoints.token,
            &[
                ("grant_type", "authorization_code"),
                ("code", code.expose_secret()),
                ("redirect_uri", redirect),
                ("client_id", CLIENT_ID),
                ("code_verifier", verifier),
                ("resource", &found.resource),
            ],
        )
        .await?;
    if !reply.status.is_success() {
        let reason = reply.json()["error"]
            .as_str()
            .map_or_else(|| "response".to_owned(), safe_code);
        return Err(login_failed(ctx, &reason));
    }
    serde_json::from_slice(&reply.body).map_err(|_| login_failed(ctx, "response"))
}

/// The claims of the ID token, which came straight from the token endpoint
/// over TLS and authorizes nothing: only its `nonce` is checked, so it
/// belongs to this run.
fn read_claims(ctx: &Ctx, tokens: &Tokens, issuer: &str, nonce: &str) -> Result<Claims> {
    let fail = || login_failed(ctx, "id_token");
    let payload = tokens
        .id_token
        .as_deref()
        .and_then(|token| token.split('.').nth(1))
        .ok_or_else(fail)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload).map_err(|_| fail())?;
    let claims: Value = serde_json::from_slice(&bytes).map_err(|_| fail())?;
    if !pkce::same(claims["nonce"].as_str().unwrap_or_default(), nonce) {
        return Err(login_failed(ctx, "nonce"));
    }
    if claims["iss"].as_str().is_some_and(|iss| iss != issuer) {
        return Err(login_failed(ctx, "issuer"));
    }
    let text = |name: &str| claims[name].as_str().map(str::to_owned);
    Ok(Claims {
        sub: text("sub").ok_or_else(fail)?,
        email: text("email"),
        name: text("name"),
    })
}

/// Keep the sign-in: the refresh token first, then the profile; and say so.
fn store(
    ctx: &mut Ctx,
    origin: &Origin,
    found: Discovery,
    tokens: &Tokens,
    claims: Claims,
    requested: &[String],
    workspaces: &[Workspace],
) -> Result<()> {
    let Some(refresh) = &tokens.refresh_token else {
        return Err(login_failed(ctx, "refresh_token"));
    };
    ctx.secrets
        .save(origin.as_str(), refresh)
        .map_err(|e| ctx.secrets_error(&e))?;
    let granted = tokens.scope.as_deref().map_or_else(
        || requested.to_vec(),
        |scope| scope.split_whitespace().map(str::to_owned).collect(),
    );
    let default = workspaces.first();
    let profile = Profile {
        issuer: found.issuer,
        endpoints: found.endpoints,
        resource: found.resource,
        sub: claims.sub,
        email: claims.email,
        name: claims.name,
        scopes: granted,
        workspace_id: default.map(|workspace| workspace.id.clone()),
        workspace_name: default.map(|workspace| workspace.name.clone()),
    };
    let mut config: Config = ctx.config.load().map_err(|e| ctx.config_error(&e))?;
    config
        .profiles
        .insert(origin.as_str().to_owned(), profile.clone());
    config.current = Some(origin.as_str().to_owned());
    ctx.config.save(&config).map_err(|e| ctx.config_error(&e))?;
    report(ctx, origin, &profile, workspaces.len());
    Ok(())
}

/// What `login` prints once it has signed in.
fn report(ctx: &mut Ctx, origin: &Origin, profile: &Profile, workspace_count: usize) {
    if ctx.out.json {
        let workspace = profile
            .workspace_id
            .as_ref()
            .map(|id| json!({ "id": id, "name": profile.workspace_name }));
        ctx.out.data(&json!({
            "instance": origin.as_str(),
            "account": { "id": profile.sub, "email": profile.email, "name": profile.name },
            "workspace": workspace,
            "scopes": profile.scopes,
        }));
        return;
    }
    let line = ctx.m.t(
        "login.done",
        &[("host", &origin.host()), ("account", &profile.account())],
    );
    ctx.out.line(&line);
    let line = match &profile.workspace_name {
        Some(name) => ctx.m.t("login.workspace", &[("workspace", name)]),
        None => ctx.m.t("login.workspace_none", &[]),
    };
    ctx.out.line(&line);
    if workspace_count > 1 {
        let line = ctx.m.t("login.workspace_several", &[]);
        ctx.out.line(&line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_scopes_are_read_only_and_extras_are_added_once() {
        let scopes = requested_scopes(&[]);
        assert_eq!(
            scopes.join(" "),
            "openid email profile offline_access workspaces:read conversations:read \
             attention:read tasks:read schedule:read"
        );
        let more = requested_scopes(&["tasks:write tasks:read".to_owned(), "mail:send".to_owned()]);
        assert_eq!(more.len(), 11);
        assert_eq!(&more[9..], ["tasks:write", "mail:send"]);
        assert!(scopes.iter().all(|s| !s.ends_with(":write")));
    }
}
