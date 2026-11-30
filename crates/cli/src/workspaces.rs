//! The person's workspaces, as the API lists them, and how one is picked.

use secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::{
    ctx::Ctx,
    error::{EXIT_USAGE, Error, Result},
    origin::Origin,
    session::Session,
};

/// A workspace.
#[derive(Debug, Clone)]
pub struct Workspace {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What it is for (`personal`, `team`…).
    pub kind: Option<String>,
    /// The person's role in it.
    pub role: Option<String>,
}

/// `GET /api/v1/workspaces`: the `WorkspaceList` schema.
#[derive(Debug, Serialize, Deserialize)]
pub struct List {
    /// The workspaces.
    pub workspaces: Vec<View>,
}

/// One entry: the `WorkspaceView` schema.
#[derive(Debug, Serialize, Deserialize)]
pub struct View {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What it is for.
    #[serde(default)]
    pub kind: Option<String>,
    /// The caller's role; absent for a client token.
    #[serde(default)]
    pub role: Option<String>,
}

/// The workspaces `bearer` can see on the instance at `origin`.
pub async fn list(ctx: &Ctx, origin: &Origin, bearer: &SecretString) -> Result<Vec<Workspace>> {
    let url = format!("{}/api/v1/workspaces", origin.as_str());
    let reply = ctx.get(&url, Some(bearer)).await?;
    if !reply.status.is_success() {
        return Err(ctx.answer_error(&reply));
    }
    let list: List =
        serde_json::from_slice(&reply.body).map_err(|_| ctx.internal("workspaces answer"))?;
    Ok(list
        .workspaces
        .into_iter()
        .map(|view| Workspace {
            id: view.id,
            name: view.name,
            kind: view.kind,
            role: view.role,
        })
        .collect())
}

/// The workspace `selector` names in `workspaces`: its id, or its name
/// (ignoring case) when only one has it.
pub fn pick<'a>(ctx: &Ctx, workspaces: &'a [Workspace], selector: &str) -> Result<&'a Workspace> {
    if let Some(found) = workspaces.iter().find(|workspace| workspace.id == selector) {
        return Ok(found);
    }
    let wanted = selector.trim().to_lowercase();
    let mut named = workspaces
        .iter()
        .filter(|workspace| workspace.name.to_lowercase() == wanted);
    match (named.next(), named.next()) {
        (Some(only), None) => Ok(only),
        (Some(_), Some(_)) => Err(Error::new(
            EXIT_USAGE,
            "ambiguous_workspace",
            ctx.m
                .t("errors.ambiguous_workspace", &[("selector", selector)]),
        )),
        (None, _) => Err(Error::new(
            EXIT_USAGE,
            "unknown_workspace",
            ctx.m
                .t("errors.unknown_workspace", &[("selector", selector)]),
        )),
    }
}

/// The id of the workspace a command acts in: `--workspace`, then
/// `CAMPBOOKS_WORKSPACE`, then the profile's default.
pub async fn selected_id(ctx: &Ctx, session: &Session) -> Result<String> {
    if let Some(selector) = &ctx.workspace {
        let all = list(ctx, &session.origin, session.token()).await?;
        return pick(ctx, &all, selector).map(|workspace| workspace.id.clone());
    }
    session
        .profile
        .as_ref()
        .and_then(|profile| profile.workspace_id.clone())
        .ok_or_else(|| {
            Error::new(
                EXIT_USAGE,
                "no_workspace",
                ctx.m.t("errors.no_workspace", &[]),
            )
        })
}
