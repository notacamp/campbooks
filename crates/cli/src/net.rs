//! HTTP to the instance: capped reads, and errors that name a host and
//! nothing else.

use reqwest::StatusCode;
use secrecy::{ExposeSecret as _, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    ctx::Ctx,
    error::{EXIT_API, EXIT_NETWORK, Error, Result},
    origin::host_of,
};

/// The most of an answer the CLI reads.
const MAX_BODY: usize = 32 * 1024 * 1024;

/// An answer.
pub struct Reply {
    /// The status.
    pub status: StatusCode,
    /// The body.
    pub body: Vec<u8>,
}

impl Reply {
    /// The body as JSON; `null` when it isn't.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

/// The parts of an RFC 9457 problem document the CLI reads.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Problem {
    /// A short summary, in the person's language.
    pub title: Option<String>,
    /// What went wrong this time, in the person's language.
    pub detail: Option<String>,
    /// The stable reason.
    pub code: Option<String>,
}

impl Ctx {
    /// The error for a non-2xx `reply`: the problem's title, detail and
    /// code, or just the status when there is no problem document.
    pub fn answer_error(&self, reply: &Reply) -> Error {
        let document = reply.json();
        let problem = serde_json::from_value::<Problem>(document.clone())
            .ok()
            .filter(|problem| problem.title.is_some());
        let status = reply.status.as_str();
        let message = if let Some(problem) = problem {
            let title = problem.title.unwrap_or_default();
            let detail = problem.detail.unwrap_or_else(|| title.clone());
            let code = problem.code.unwrap_or_else(|| "-".to_owned());
            self.m.t(
                "errors.api_status",
                &[
                    ("status", status),
                    ("title", &title),
                    ("detail", &detail),
                    ("code", &code),
                ],
            )
        } else {
            self.m.t("errors.api_status_plain", &[("status", status)])
        };
        let error = Error::new(EXIT_API, "api_error", message);
        if document.is_object() {
            error.with_problem(document)
        } else {
            error
        }
    }

    /// The error for an instance that can't be reached.
    pub fn network_error(&self, url: &str) -> Error {
        Error::new(
            EXIT_NETWORK,
            "network",
            self.m.t("errors.network", &[("host", &host_of(url))]),
        )
    }

    /// Send `request` (to `url`) and read the answer, up to a limit.
    pub async fn send(&self, request: reqwest::RequestBuilder, url: &str) -> Result<Reply> {
        let mut response = request.send().await.map_err(|_| self.network_error(url))?;
        let status = response.status();
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| self.network_error(url))?
        {
            if body.len() + chunk.len() > MAX_BODY {
                return Err(Error::new(
                    EXIT_API,
                    "too_large",
                    self.m.t("errors.too_large", &[]),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Reply { status, body })
    }

    /// `GET url`, with `bearer` when given.
    pub async fn get(&self, url: &str, bearer: Option<&SecretString>) -> Result<Reply> {
        let mut request = self.http.get(url);
        if let Some(token) = bearer {
            request = request.bearer_auth(token.expose_secret());
        }
        self.send(request, url).await
    }

    /// `POST url` with `pairs` as a form.
    pub async fn post_form(&self, url: &str, pairs: &[(&str, &str)]) -> Result<Reply> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish();
        let request = self
            .http
            .post(url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(body);
        self.send(request, url).await
    }
}
