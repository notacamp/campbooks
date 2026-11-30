//! `GET /api/v1/w/{workspace_id}/connections` — the connections the caller
//! may see: their own, or all of the workspace's for owners, admins and
//! client tokens. Never a credential.

use axum::{Extension, Json, extract::State};
use campbooks_kernel::{
    AppState, Error, Operation, Problem, Result,
    authz::{self, Action},
    db::BeginFor as _,
    tenancy::{Access, Workspace, WorkspaceId},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    deps::Deps,
    domain::{connections, model::ConnectionView, resources},
    events::CONNECTION_RECORD,
    scopes::ConnectorsRead,
};

/// The caller's connections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ConnectionList {
    /// Oldest first.
    pub connections: Vec<ConnectionView>,
}

/// List connections.
#[utoipa::path(
    get,
    path = "/api/v1/w/{workspace_id}/connections",
    operation_id = "connectors.list_connections",
    tag = "connectors",
    security(("bearer" = ["connectors:read"])),
    extensions(("x-campbooks" = json!(Operation::query().assistant().mcp().records(["connectors.connection"]).access("connectors.connection", campbooks_kernel::authz::Action::Read)))),
    params(("workspace_id" = WorkspaceId, Path, description = "The workspace.")),
    responses(
        (status = OK, description = "The connections you may see.", body = ConnectionList),
        (status = UNAUTHORIZED, description = "No valid access token.", body = Problem,
            content_type = "application/problem+json"),
        (status = FORBIDDEN, description = "Missing scope.", body = Problem,
            content_type = "application/problem+json"),
        (status = NOT_FOUND, description = "No such workspace, or you are not a member.",
            body = Problem, content_type = "application/problem+json"),
    )
)]
pub async fn handler(
    State(state): State<AppState>,
    Extension(deps): Extension<Deps>,
    workspace: Workspace<ConnectorsRead>,
) -> Result<Json<ConnectionList>> {
    execute(&state, &deps, &workspace.access).await.map(Json)
}

/// The connections `access` may see.
pub async fn execute(state: &AppState, deps: &Deps, access: &Access) -> Result<ConnectionList> {
    authz::require_type(state, access, Action::Read, CONNECTION_RECORD, || {
        Error::Forbidden
    })?;
    let mut tx = state.db.begin_for(access.workspace).await?;
    let mut views = Vec::new();
    for connection in connections::list(&mut tx).await? {
        if resources::visible(&state.resources, access, connection.granted_by) {
            views.push(connections::view(&mut tx, connection, access.user, deps).await?);
        }
    }
    tx.commit().await?;
    Ok(ConnectionList { connections: views })
}

#[cfg(test)]
mod tests;
