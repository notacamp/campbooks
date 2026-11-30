//! Being signed in: which profile a command acts on, and an access token
//! for it. The access token lives in memory only; each run starts with a
//! refresh, and a rotated refresh token is saved before the new access
//! token is used.

use secrecy::{ExposeSecret as _, SecretString};
use serde_json::Value;

use crate::{
    config::{Config, Profile},
    ctx::Ctx,
    error::{EXIT_API, EXIT_AUTH, Error, Result},
    login::CLIENT_ID,
    origin::Origin,
};

/// A signed-in run.
pub struct Session {
    /// The instance; the only host the token is sent to.
    pub origin: Origin,
    /// The profile, when there is one (there is none with only
    /// `CAMPBOOKS_TOKEN`).
    pub profile: Option<Profile>,
    token: SecretString,
}

impl Session {
    /// The access token.
    pub fn token(&self) -> &SecretString {
        &self.token
    }
}

/// The error for a person who isn't signed in.
pub fn not_signed_in(ctx: &Ctx) -> Error {
    Error::new(
        EXIT_AUTH,
        "not_signed_in",
        ctx.m.t("errors.not_signed_in", &[]),
    )
}

/// The profile a command acts on: the instance named with `--instance` or
/// `CAMPBOOKS_INSTANCE`, else the one signed in last.
pub fn select(ctx: &Ctx, config: &Config) -> Result<Option<(Origin, Profile)>> {
    let key = match ctx.named_origin()? {
        Some(origin) => origin.as_str().to_owned(),
        None => match &config.current {
            Some(current) => current.clone(),
            None => return Ok(None),
        },
    };
    let Some(profile) = config.profiles.get(&key) else {
        return Ok(None);
    };
    let origin = Origin::parse(&key).ok_or_else(|| ctx.internal("profile instance"))?;
    Ok(Some((origin, profile.clone())))
}

/// Sign in to what the command acts on: `CAMPBOOKS_TOKEN` as it is, or a
/// refresh of the stored sign-in.
pub async fn open(ctx: &Ctx) -> Result<Session> {
    let config = ctx.config.load().map_err(|e| ctx.config_error(&e))?;
    let selected = select(ctx, &config)?;
    if let Some(token) = ctx.vars.get("CAMPBOOKS_TOKEN") {
        let (origin, profile) = match selected {
            Some((origin, profile)) => (origin, Some(profile)),
            None => (ctx.login_origin()?, None),
        };
        return Ok(Session {
            origin,
            profile,
            token: SecretString::from(token.to_owned()),
        });
    }
    let Some((origin, profile)) = selected else {
        return Err(not_signed_in(ctx));
    };
    let refresh = ctx
        .secrets
        .load(origin.as_str())
        .map_err(|e| ctx.secrets_error(&e))?
        .ok_or_else(|| not_signed_in(ctx))?;
    let token = refresh_access(ctx, &origin, &profile, &refresh).await?;
    Ok(Session {
        origin,
        profile: Some(profile),
        token,
    })
}

/// Trade `refresh` for an access token. A rotated refresh token is saved
/// first; `invalid_grant` means the sign-in has ended, so the stored token
/// goes and the person is told to sign in again.
async fn refresh_access(
    ctx: &Ctx,
    origin: &Origin,
    profile: &Profile,
    refresh: &SecretString,
) -> Result<SecretString> {
    // The refresh token only goes to the instance it was issued by, even if
    // the profile file was edited.
    if !origin.contains(&profile.endpoints.token) {
        return Err(ctx.internal("profile endpoints"));
    }
    let reply = ctx
        .post_form(
            &profile.endpoints.token,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh.expose_secret()),
                ("client_id", CLIENT_ID),
                ("resource", &profile.resource),
            ],
        )
        .await?;
    let body = reply.json();
    if !reply.status.is_success() {
        return Err(if body["error"] == "invalid_grant" {
            ctx.secrets
                .delete(origin.as_str())
                .map_err(|e| ctx.secrets_error(&e))?;
            Error::new(
                EXIT_AUTH,
                "sign_in_ended",
                ctx.m.t("errors.sign_in_ended", &[("host", &origin.host())]),
            )
        } else {
            Error::new(
                EXIT_API,
                "instance_refused",
                ctx.m.t(
                    "errors.instance_refused",
                    &[("host", &origin.host()), ("status", reply.status.as_str())],
                ),
            )
        });
    }
    if let Some(rotated) = body["refresh_token"].as_str() {
        ctx.secrets
            .save(origin.as_str(), &SecretString::from(rotated.to_owned()))
            .map_err(|e| ctx.secrets_error(&e))?;
    }
    access_token(&body).ok_or_else(|| ctx.internal("token answer"))
}

/// `access_token` of a token endpoint answer.
fn access_token(body: &Value) -> Option<SecretString> {
    body["access_token"]
        .as_str()
        .filter(|token| !token.is_empty())
        .map(|token| SecretString::from(token.to_owned()))
}
