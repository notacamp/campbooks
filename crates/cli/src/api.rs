//! `campbooks api <METHOD> <PATH>`: a raw call to the signed-in instance.
//! The token only ever goes to the instance's own origin: the path must
//! start with `/api/`, an absolute URL is refused, and a redirect is never
//! followed.

use std::io::Read as _;

use reqwest::Method;
use secrecy::ExposeSecret as _;
use serde_json::{Map, Value};
use url::Url;

use crate::{
    commands::usage,
    ctx::Ctx,
    error::{Error, Result},
    origin::Origin,
    session::{self, Session},
    workspaces,
};

/// What `api` was asked for.
pub struct Request {
    /// `GET`, `POST`, `PUT`, `PATCH` or `DELETE`.
    pub method: String,
    /// A path under `/api/`, with `{workspace_id}` or `{ws}` if it is
    /// workspace-scoped.
    pub path: String,
    /// `key=value`, `key:=json`.
    pub fields: Vec<String>,
    /// A file with the body, or `-` for standard input.
    pub input: Option<String>,
}

/// How the fields and the input reach the instance.
enum Payload {
    Nothing,
    Query(Vec<(String, Value)>),
    Body(Value),
}

/// Make the call and print the answer.
pub async fn run(ctx: &mut Ctx, request: &Request) -> Result<()> {
    let method = parse_method(ctx, &request.method)?;
    // Everything that can be refused is refused before anything is sent,
    // the token refresh included.
    if !request.path.starts_with("/api/") {
        return Err(bad_path(ctx));
    }
    let payload = build_payload(ctx, &method, &request.fields, request.input.as_deref())?;
    let session = session::open(ctx).await?;
    let path = fill_workspace(ctx, &session, &request.path).await?;
    let mut url = target(ctx, &session.origin, &path)?;
    let builder = match payload {
        Payload::Nothing => ctx.http.request(method, url.clone()),
        Payload::Query(pairs) => {
            {
                let mut query = url.query_pairs_mut();
                for (name, value) in pairs {
                    query.append_pair(&name, &display(&value));
                }
            }
            ctx.http.request(method, url.clone())
        }
        Payload::Body(value) => ctx
            .http
            .request(method, url.clone())
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(&value).map_err(|_| ctx.internal("request body"))?),
    }
    .bearer_auth(session.token().expose_secret());
    let reply = ctx.send(builder, url.as_str()).await?;
    if !reply.status.is_success() {
        return Err(ctx.answer_error(&reply));
    }
    if reply.body.is_empty() {
        return Ok(());
    }
    match serde_json::from_slice::<Value>(&reply.body) {
        Ok(document) => ctx.out.data(&document),
        Err(_) => ctx.out.line(&String::from_utf8_lossy(&reply.body)),
    }
    Ok(())
}

fn bad_path(ctx: &Ctx) -> Error {
    usage("bad_path", ctx.m.t("errors.bad_path", &[]))
}

fn parse_method(ctx: &Ctx, method: &str) -> Result<Method> {
    match method.to_ascii_uppercase().as_str() {
        "GET" => Ok(Method::GET),
        "POST" => Ok(Method::POST),
        "PUT" => Ok(Method::PUT),
        "PATCH" => Ok(Method::PATCH),
        "DELETE" => Ok(Method::DELETE),
        _ => Err(usage(
            "bad_method",
            ctx.m.t("errors.bad_method", &[("method", method)]),
        )),
    }
}

/// Replace `{workspace_id}` and `{ws}` with the selected workspace; a path
/// without them needs none.
async fn fill_workspace(ctx: &Ctx, session: &Session, path: &str) -> Result<String> {
    if !path.contains("{workspace_id}") && !path.contains("{ws}") {
        return Ok(path.to_owned());
    }
    let id = workspaces::selected_id(ctx, session).await?;
    Ok(path.replace("{workspace_id}", &id).replace("{ws}", &id))
}

/// The URL of `path` on `origin`, only if it is still on `origin` and under
/// `/api/` once dot segments and the like are resolved.
fn target(ctx: &Ctx, origin: &Origin, path: &str) -> Result<Url> {
    Url::parse(&format!("{}{path}", origin.as_str()))
        .ok()
        .filter(|url| {
            url.origin().ascii_serialization() == origin.as_str()
                && url.path().starts_with("/api/")
                && url.username().is_empty()
        })
        .ok_or_else(|| bad_path(ctx))
}

/// Build what to send from `-f` fields and `--input`.
fn build_payload(
    ctx: &Ctx,
    method: &Method,
    fields: &[String],
    input: Option<&str>,
) -> Result<Payload> {
    let pairs = fields
        .iter()
        .map(|raw| parse_field(ctx, raw))
        .collect::<Result<Vec<_>>>()?;
    if *method == Method::GET {
        if input.is_some() {
            return Err(usage(
                "get_with_input",
                ctx.m.t("errors.get_with_input", &[]),
            ));
        }
        return Ok(if pairs.is_empty() {
            Payload::Nothing
        } else {
            Payload::Query(pairs)
        });
    }
    match (input, pairs.is_empty()) {
        (Some(_), false) => Err(usage(
            "input_conflict",
            ctx.m.t("errors.input_conflict", &[]),
        )),
        (Some(source), true) => read_input(ctx, source).map(Payload::Body),
        (None, true) => Ok(Payload::Nothing),
        (None, false) => Ok(Payload::Body(Value::Object(Map::from_iter(pairs)))),
    }
}

/// The JSON body in a file, or on standard input for `-`.
fn read_input(ctx: &Ctx, source: &str) -> Result<Value> {
    let read = if source == "-" {
        let mut text = String::new();
        std::io::stdin().read_to_string(&mut text).map(|_| text)
    } else {
        std::fs::read_to_string(source)
    };
    let text = read.map_err(|_| {
        usage(
            "input_read",
            ctx.m.t("errors.input_read", &[("source", source)]),
        )
    })?;
    serde_json::from_str(&text).map_err(|_| usage("input_json", ctx.m.t("errors.input_json", &[])))
}

/// `key=value` (a number, `true`, `false` and `null` are typed; anything
/// else is a string) or `key:=json` (any JSON).
fn parse_field(ctx: &Ctx, raw: &str) -> Result<(String, Value)> {
    let bad = || usage("bad_field", ctx.m.t("errors.bad_field", &[("field", raw)]));
    let (key, value) = raw.split_once('=').ok_or_else(bad)?;
    if let Some(key) = key.strip_suffix(':') {
        if key.is_empty() {
            return Err(bad());
        }
        let json = serde_json::from_str(value)
            .map_err(|_| usage("bad_json", ctx.m.t("errors.bad_json", &[("field", key)])))?;
        return Ok((key.to_owned(), json));
    }
    if key.is_empty() {
        return Err(bad());
    }
    let typed = match serde_json::from_str::<Value>(value) {
        Ok(found @ (Value::Number(_) | Value::Bool(_) | Value::Null)) => found,
        _ => Value::String(value.to_owned()),
    };
    Ok((key.to_owned(), typed))
}

/// A value as it is written in a query string.
fn display(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::flow_tests::test_ctx;

    #[test]
    fn fields_are_typed_and_raw_json_is_kept() {
        let ctx = test_ctx();
        let field = |raw: &str| parse_field(&ctx, raw).unwrap();
        assert_eq!(field("limit=5"), ("limit".into(), json!(5)));
        assert_eq!(field("ratio=1.5"), ("ratio".into(), json!(1.5)));
        assert_eq!(field("done=true"), ("done".into(), json!(true)));
        assert_eq!(field("due=null"), ("due".into(), Value::Null));
        assert_eq!(field("id=007"), ("id".into(), json!("007")));
        assert_eq!(
            field("title=hello world"),
            ("title".into(), json!("hello world"))
        );
        assert_eq!(field("empty="), ("empty".into(), json!("")));
        assert_eq!(
            field("url=https://x.example/?a=b"),
            ("url".into(), json!("https://x.example/?a=b"))
        );
        assert_eq!(field("tags:=[\"a\",1]"), ("tags".into(), json!(["a", 1])));
        assert_eq!(field("n:=\"5\""), ("n".into(), json!("5")));
        for bad in ["nokey", "=x", ":=1", "x:=nope"] {
            assert!(parse_field(&ctx, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_api_paths_on_the_instance_are_called() {
        let ctx = test_ctx();
        let origin = Origin::parse("https://app.example.com").unwrap();
        let ok = target(&ctx, &origin, "/api/v1/workspaces?x=1").unwrap();
        assert_eq!(ok.as_str(), "https://app.example.com/api/v1/workspaces?x=1");
        for bad in [
            "/api/../bff/session",
            "/api/%2e%2e/bff/session",
            "/api/..\\..\\bff",
        ] {
            assert!(target(&ctx, &origin, bad).is_err(), "{bad}");
        }
        assert!(target(&ctx, &origin, "//evil.example/api/x").is_err());
        assert!(target(&ctx, &origin, "@evil.example/api/x").is_err());
    }

    #[test]
    fn a_get_puts_fields_in_the_query_and_the_rest_in_a_body() {
        let ctx = test_ctx();
        let fields = vec!["a=1".to_owned(), "b=x".to_owned()];
        assert!(matches!(
            build_payload(&ctx, &Method::GET, &fields, None).unwrap(),
            Payload::Query(pairs) if pairs.len() == 2
        ));
        assert!(matches!(
            build_payload(&ctx, &Method::POST, &fields, None).unwrap(),
            Payload::Body(body) if body == json!({"a": 1, "b": "x"})
        ));
        assert!(matches!(
            build_payload(&ctx, &Method::DELETE, &[], None).unwrap(),
            Payload::Nothing
        ));
        assert!(build_payload(&ctx, &Method::GET, &[], Some("body.json")).is_err());
        assert!(build_payload(&ctx, &Method::POST, &fields, Some("body.json")).is_err());
        assert_eq!(display(&json!(5)), "5");
        assert_eq!(display(&json!("x y")), "x y");
    }

    #[test]
    fn methods_are_the_five_and_case_insensitive() {
        let ctx = test_ctx();
        assert_eq!(parse_method(&ctx, "get").unwrap(), Method::GET);
        assert_eq!(parse_method(&ctx, "Patch").unwrap(), Method::PATCH);
        assert!(parse_method(&ctx, "TRACE").is_err());
        assert!(parse_method(&ctx, "CONNECT").is_err());
    }
}
