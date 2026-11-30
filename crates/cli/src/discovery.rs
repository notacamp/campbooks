//! Finding the instance's endpoints: its authorization server metadata
//! (RFC 8414) and its API's protected-resource metadata (RFC 9728). Nothing
//! is hard-coded but the two well-known paths.

use serde_json::Value;

use crate::{
    config::Endpoints,
    ctx::Ctx,
    error::{EXIT_API, Error, Result},
    origin::Origin,
};

/// What the instance's metadata says.
pub struct Discovery {
    /// The issuer; always the instance's own origin.
    pub issuer: String,
    /// The endpoints; always on the instance's origin.
    pub endpoints: Endpoints,
    /// The API's resource identifier.
    pub resource: String,
}

/// Read the metadata of the instance at `origin`.
pub async fn discover(ctx: &Ctx, origin: &Origin) -> Result<Discovery> {
    let server = fetch(
        ctx,
        origin,
        &format!("{}/.well-known/oauth-authorization-server", origin.as_str()),
    )
    .await?;
    let resource = fetch(
        ctx,
        origin,
        &format!(
            "{}/.well-known/oauth-protected-resource/api",
            origin.as_str()
        ),
    )
    .await?;
    let not_an_instance = || {
        Error::new(
            EXIT_API,
            "not_an_instance",
            ctx.m
                .t("errors.not_an_instance", &[("host", &origin.host())]),
        )
    };
    let text = |document: &Value, name: &str| {
        document[name]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let issuer = text(&server, "issuer").ok_or_else(not_an_instance)?;
    if issuer.trim_end_matches('/') != origin.as_str() {
        return Err(not_an_instance());
    }
    // A token is only ever sent to the instance's own origin: an endpoint
    // elsewhere is refused, not followed.
    let endpoint = |name: &str| {
        text(&server, name)
            .filter(|url| origin.contains(url))
            .ok_or_else(not_an_instance)
    };
    Ok(Discovery {
        issuer: origin.as_str().to_owned(),
        endpoints: Endpoints {
            authorization: endpoint("authorization_endpoint")?,
            token: endpoint("token_endpoint")?,
            revocation: endpoint("revocation_endpoint")?,
        },
        resource: text(&resource, "resource").ok_or_else(not_an_instance)?,
    })
}

/// `GET url` as a JSON document.
async fn fetch(ctx: &Ctx, origin: &Origin, url: &str) -> Result<Value> {
    let reply = ctx.get(url, None).await?;
    if reply.status == reqwest::StatusCode::NOT_FOUND {
        return Err(Error::new(
            EXIT_API,
            "not_an_instance",
            ctx.m
                .t("errors.not_an_instance", &[("host", &origin.host())]),
        ));
    }
    if !reply.status.is_success() {
        return Err(Error::new(
            EXIT_API,
            "instance_refused",
            ctx.m.t(
                "errors.instance_refused",
                &[("host", &origin.host()), ("status", reply.status.as_str())],
            ),
        ));
    }
    match reply.json() {
        document @ Value::Object(_) => Ok(document),
        _ => Err(Error::new(
            EXIT_API,
            "not_an_instance",
            ctx.m
                .t("errors.not_an_instance", &[("host", &origin.host())]),
        )),
    }
}
