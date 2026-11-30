//! `whoami`, `workspaces`, `workspaces use`, `token` and `logout`.

use secrecy::ExposeSecret as _;
use serde_json::json;

use crate::{
    config::Profile,
    ctx::Ctx,
    error::{EXIT_USAGE, Error, Result},
    login::CLIENT_ID,
    origin::Origin,
    session::{self, not_signed_in},
    workspaces::{self, Workspace},
};

/// Print who is signed in, where, with what access and in which workspace.
/// Local, unless `--workspace` names one to look up.
pub async fn whoami(ctx: &mut Ctx) -> Result<()> {
    let config = ctx.config.load().map_err(|e| ctx.config_error(&e))?;
    let from_env = ctx.vars.get("CAMPBOOKS_TOKEN").is_some();
    let (origin, profile) = match session::select(ctx, &config)? {
        Some((origin, profile)) => (origin, Some(profile)),
        None if from_env => (ctx.login_origin()?, None),
        None => return Err(not_signed_in(ctx)),
    };
    let workspace = if ctx.workspace.is_some() {
        let session = session::open(ctx).await?;
        let id = workspaces::selected_id(ctx, &session).await?;
        let all = workspaces::list(ctx, &origin, session.token()).await?;
        all.into_iter().find(|workspace| workspace.id == id)
    } else {
        profile.as_ref().and_then(|profile| {
            profile.workspace_id.as_ref().map(|id| Workspace {
                id: id.clone(),
                name: profile.workspace_name.clone().unwrap_or_default(),
                kind: None,
                role: None,
            })
        })
    };
    print_whoami(ctx, &origin, profile.as_ref(), workspace.as_ref(), from_env);
    Ok(())
}

fn print_whoami(
    ctx: &mut Ctx,
    origin: &Origin,
    profile: Option<&Profile>,
    workspace: Option<&Workspace>,
    from_env: bool,
) {
    if ctx.out.json {
        let source = if from_env { "environment" } else { "stored" };
        ctx.out.data(&json!({
            "instance": origin.as_str(),
            "account": profile.map(|p| json!({ "id": p.sub, "email": p.email, "name": p.name })),
            "scopes": profile.map(|p| &p.scopes),
            "workspace": workspace.map(|w| json!({ "id": w.id, "name": w.name })),
            "token_source": source,
        }));
        return;
    }
    let label = |key: &str, value: &str| format!("{}: {value}", ctx.m.t(key, &[]));
    let mut lines = vec![label("whoami.instance", origin.as_str())];
    if let Some(profile) = profile {
        lines.push(label("whoami.account", &profile.account()));
        lines.push(label("whoami.scopes", &profile.scopes.join(" ")));
    }
    lines.push(label(
        "whoami.workspace",
        &match workspace {
            Some(w) if w.name.is_empty() => w.id.clone(),
            Some(w) => format!("{} ({})", w.name, w.id),
            None => ctx.m.t("whoami.no_workspace", &[]),
        },
    ));
    if from_env {
        lines.push(ctx.m.t("whoami.token_env", &[]));
    }
    for line in lines {
        ctx.out.line(&line);
    }
}

/// List the person's workspaces; the default is marked.
pub async fn workspaces(ctx: &mut Ctx) -> Result<()> {
    let session = session::open(ctx).await?;
    let all = workspaces::list(ctx, &session.origin, session.token()).await?;
    let default = session
        .profile
        .as_ref()
        .and_then(|profile| profile.workspace_id.as_deref());
    if ctx.out.json {
        let items: Vec<_> = all
            .iter()
            .map(|w| {
                json!({
                    "id": w.id, "name": w.name, "kind": w.kind, "role": w.role,
                    "default": (Some(w.id.as_str()) == default),
                })
            })
            .collect();
        ctx.out.data(&json!({ "workspaces": items }));
        return Ok(());
    }
    if all.is_empty() {
        let line = ctx.m.t("workspaces.empty", &[]);
        ctx.out.line(&line);
    }
    for w in &all {
        let mark = if Some(w.id.as_str()) == default {
            "*"
        } else {
            " "
        };
        let role = w.role.as_deref().unwrap_or_default();
        let text = format!("{mark} {}  {}  {role}", w.name, w.id);
        ctx.out.line(text.trim_end());
    }
    Ok(())
}

/// Make a workspace the default.
pub async fn workspaces_use(ctx: &mut Ctx, selector: &str) -> Result<()> {
    let session = session::open(ctx).await?;
    let all = workspaces::list(ctx, &session.origin, session.token()).await?;
    let chosen = workspaces::pick(ctx, &all, selector)?.clone();
    let mut config = ctx.config.load().map_err(|e| ctx.config_error(&e))?;
    if let Some(profile) = config.profiles.get_mut(session.origin.as_str()) {
        profile.workspace_id = Some(chosen.id.clone());
        profile.workspace_name = Some(chosen.name.clone());
        ctx.config.save(&config).map_err(|e| ctx.config_error(&e))?;
    }
    if ctx.out.json {
        ctx.out
            .data(&json!({ "workspace": { "id": chosen.id, "name": chosen.name } }));
    } else {
        let line = ctx.m.t("workspaces.now", &[("name", &chosen.name)]);
        ctx.out.line(&line);
    }
    Ok(())
}

/// Print a fresh access token, for `curl`.
pub async fn token(ctx: &mut Ctx) -> Result<()> {
    let session = session::open(ctx).await?;
    let token = session.token().expose_secret().to_owned();
    if ctx.out.json {
        ctx.out
            .data(&json!({ "access_token": token, "token_type": "Bearer" }));
    } else {
        ctx.out.line(&token);
    }
    Ok(())
}

/// Revoke the refresh token at the instance, then forget it and the
/// profile, whether or not the instance answered.
pub async fn logout(ctx: &mut Ctx) -> Result<()> {
    let mut config = ctx.config.load().map_err(|e| ctx.config_error(&e))?;
    let from_env = ctx.vars.get("CAMPBOOKS_TOKEN").is_some();
    let Some((origin, profile)) = session::select(ctx, &config)? else {
        let host = match ctx.named_origin()? {
            Some(origin) => origin.host(),
            None => ctx.login_origin()?.host(),
        };
        let line = if from_env {
            ctx.m.t("logout.token_env", &[])
        } else {
            ctx.m.t("logout.not_signed_in", &[("host", &host)])
        };
        say(ctx, None, false, &line);
        return Ok(());
    };
    let revoked = revoke(ctx, &origin, &profile).await?;
    ctx.secrets
        .delete(origin.as_str())
        .map_err(|e| ctx.secrets_error(&e))?;
    config.profiles.remove(origin.as_str());
    if config.current.as_deref() == Some(origin.as_str()) {
        config.current = config.profiles.keys().next().cloned();
    }
    ctx.config.save(&config).map_err(|e| ctx.config_error(&e))?;
    let key = if revoked {
        "logout.done"
    } else {
        "logout.revoke_failed"
    };
    let line = ctx.m.t(key, &[("host", &origin.host())]);
    say(ctx, Some(&origin), revoked, &line);
    Ok(())
}

/// A result line: JSON under `--json`, the message otherwise. `origin` is
/// the instance signed out of, if there was one.
fn say(ctx: &mut Ctx, origin: Option<&Origin>, revoked: bool, line: &str) {
    if ctx.out.json {
        ctx.out.data(&json!({
            "instance": origin.map(Origin::as_str),
            "signed_out": origin.is_some(),
            "revoked": revoked,
        }));
    } else {
        ctx.out.line(line);
    }
}

/// End the sign-in on the instance's side. `Ok(true)` when it did, or when
/// there was nothing to end; `Ok(false)` when it couldn't be reached.
async fn revoke(ctx: &Ctx, origin: &Origin, profile: &Profile) -> Result<bool> {
    let Some(token) = ctx
        .secrets
        .load(origin.as_str())
        .map_err(|e| ctx.secrets_error(&e))?
    else {
        return Ok(true);
    };
    // The token only goes to the instance's own origin.
    if !origin.contains(&profile.endpoints.revocation) {
        return Ok(false);
    }
    let reply = ctx
        .post_form(
            &profile.endpoints.revocation,
            &[
                ("token", token.expose_secret()),
                ("token_type_hint", "refresh_token"),
                ("client_id", CLIENT_ID),
            ],
        )
        .await;
    Ok(matches!(reply, Ok(reply) if reply.status.is_success()))
}

/// A usage error with `code` and `message`.
pub fn usage(code: &'static str, message: String) -> Error {
    Error::new(EXIT_USAGE, code, message)
}
