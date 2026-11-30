//! The loopback listener that receives the browser's redirect (RFC 8252
//! §7.3). It answers `GET /callback` only, takes a callback only when `state`
//! and `iss` are the ones this run expects, shows the browser a small page in
//! the person's language, and gives up when the time is up.

use std::time::Duration;

use secrecy::SecretString;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    time::{Instant, sleep, timeout, timeout_at},
};

use crate::{i18n::Messages, pkce};

/// The most of a request the listener reads.
const MAX_REQUEST: usize = 8 * 1024;
/// How long one connection may take to send its request.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// What this run expects the redirect to carry.
pub struct Expected<'a> {
    /// The `state` it sent.
    pub state: &'a str,
    /// The issuer, which must come back as `iss`.
    pub issuer: &'a str,
}

/// How the sign-in ended in the browser.
pub enum Outcome {
    /// The person allowed it: the authorization code.
    Code(SecretString),
    /// The person pressed Deny.
    Denied,
    /// The issuer sent another error (its code, made safe to show).
    Failed(String),
}

/// What a request to `/callback` is.
pub enum Verdict {
    /// Not from this run's authorization: `state` or `iss` is wrong or
    /// missing.
    Forged,
    /// From this run's authorization, with neither a code nor an error.
    Malformed,
    /// The real answer.
    Done(Outcome),
}

/// Decide what the query of a request to `/callback` is.
pub fn classify(query: &str, expected: &Expected<'_>) -> Verdict {
    let (mut state, mut issuer, mut code, mut error) = (None, None, None, None);
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        let slot = match name.as_ref() {
            "state" => &mut state,
            "iss" => &mut issuer,
            "code" => &mut code,
            "error" => &mut error,
            _ => continue,
        };
        if slot.is_none() {
            *slot = Some(value.into_owned());
        }
    }
    let (Some(state), Some(issuer)) = (state, issuer) else {
        return Verdict::Forged;
    };
    // Both are compared whatever the first says, so the time taken tells
    // nothing.
    let state_ok = pkce::same(&state, expected.state);
    let issuer_ok = pkce::same(&issuer, expected.issuer);
    if !(state_ok && issuer_ok) {
        return Verdict::Forged;
    }
    if let Some(error) = error {
        return Verdict::Done(if error == "access_denied" {
            Outcome::Denied
        } else {
            Outcome::Failed(safe_code(&error))
        });
    }
    match code {
        Some(code) if !code.is_empty() => Verdict::Done(Outcome::Code(SecretString::from(code))),
        _ => Verdict::Malformed,
    }
}

/// An error code as it is safe to show: letters, digits and `_ - .`, at
/// most 64 of them; `unknown` otherwise.
pub fn safe_code(code: &str) -> String {
    let safe = !code.is_empty()
        && code.len() <= 64
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if safe {
        code.to_owned()
    } else {
        "unknown".to_owned()
    }
}

/// The pages the browser is shown.
pub struct Pages {
    signed_in: String,
    cancelled: String,
    failed: String,
    not_found: String,
}

impl Pages {
    /// The pages in the language of `m`.
    pub fn new(m: &Messages) -> Self {
        let lang = m.locale().tag();
        let page = |title: &str, text: &str| html(lang, &m.t(title, &[]), &m.t(text, &[]));
        Self {
            signed_in: page("page.signed_in_title", "page.signed_in_text"),
            cancelled: page("page.cancelled_title", "page.cancelled_text"),
            failed: page("page.failed_title", "page.failed_text"),
            not_found: page("page.not_found_title", "page.not_found_text"),
        }
    }
}

/// A self-contained page: no script, no external asset.
fn html(lang: &str, title: &str, text: &str) -> String {
    let (lang, title, text) = (escape(lang), escape(title), escape(text));
    format!(
        "<!doctype html><html lang=\"{lang}\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{title}</title><style>\
:root{{color-scheme:light dark}}\
body{{font-family:system-ui,sans-serif;display:grid;place-items:center;min-height:100vh;margin:0;padding:16px;box-sizing:border-box}}\
main{{max-width:28rem;text-align:center}}\
h1{{font-size:1.5rem;margin:0 0 .5rem}}p{{margin:0;line-height:1.5}}\
</style></head><body><main><h1>{title}</h1><p>{text}</p></main></body></html>"
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Wait for the redirect on `listener`, for at most `limit`. `None` when the
/// time is up.
pub async fn wait(
    listener: &TcpListener,
    expected: &Expected<'_>,
    pages: &Pages,
    limit: Duration,
) -> Option<Outcome> {
    let deadline = Instant::now() + limit;
    loop {
        let stream = match timeout_at(deadline, listener.accept()).await {
            Err(_) => return None,
            Ok(Ok((stream, _))) => stream,
            Ok(Err(_)) => {
                sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        match timeout_at(deadline, handle(stream, expected, pages)).await {
            Ok(Some(outcome)) => return Some(outcome),
            Ok(None) => {}
            Err(_) => return None,
        }
    }
}

/// Answer one connection; the outcome when it was the real callback.
async fn handle(mut stream: TcpStream, expected: &Expected<'_>, pages: &Pages) -> Option<Outcome> {
    let Some(head) = read_head(&mut stream).await else {
        respond(&mut stream, 400, "Bad Request", &pages.failed).await;
        return None;
    };
    let Some(("GET", target)) = request_line(&head) else {
        respond(&mut stream, 404, "Not Found", &pages.not_found).await;
        return None;
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != "/callback" {
        respond(&mut stream, 404, "Not Found", &pages.not_found).await;
        return None;
    }
    match classify(query, expected) {
        Verdict::Forged | Verdict::Malformed => {
            respond(&mut stream, 400, "Bad Request", &pages.failed).await;
            None
        }
        Verdict::Done(outcome) => {
            let page = match &outcome {
                Outcome::Code(_) => &pages.signed_in,
                Outcome::Denied => &pages.cancelled,
                Outcome::Failed(_) => &pages.failed,
            };
            respond(&mut stream, 200, "OK", page).await;
            Some(outcome)
        }
    }
}

/// The request's head (up to the blank line), at most [`MAX_REQUEST`] bytes,
/// read in at most [`READ_TIMEOUT`]. `None` when it is bigger, slower or
/// cut short.
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let read = async {
        let mut head = Vec::with_capacity(1024);
        let mut chunk = [0_u8; 1024];
        loop {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            head.extend_from_slice(&chunk[..n]);
            if head.windows(4).any(|window| window == b"\r\n\r\n") {
                return Some(head);
            }
            if head.len() >= MAX_REQUEST {
                return None;
            }
        }
    };
    let head = timeout(READ_TIMEOUT, read).await.ok()??;
    Some(String::from_utf8_lossy(&head).into_owned())
}

/// `(method, target)` of the request line `GET /callback?x=1 HTTP/1.1`.
fn request_line(head: &str) -> Option<(&str, &str)> {
    let mut parts = head.lines().next()?.split(' ');
    let method = parts.next()?;
    let target = parts.next()?;
    parts
        .next()?
        .starts_with("HTTP/")
        .then_some((method, target))
}

/// Write a complete response and close.
async fn respond(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
Content-Type: text/html; charset=utf-8\r\n\
Content-Length: {}\r\n\
Cache-Control: no-store\r\n\
Referrer-Policy: no-referrer\r\n\
X-Content-Type-Options: nosniff\r\n\
Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret as _;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;
    use crate::i18n::Locale;

    const EXPECTED: Expected<'static> = Expected {
        state: "the-state",
        issuer: "https://app.example.com",
    };

    #[test]
    fn only_the_real_answer_is_taken() {
        let real = "code=abc&state=the-state&iss=https%3A%2F%2Fapp.example.com";
        assert!(matches!(
            classify(real, &EXPECTED),
            Verdict::Done(Outcome::Code(code)) if code.expose_secret() == "abc"
        ));
        for forged in [
            "code=abc",
            "code=abc&state=other&iss=https%3A%2F%2Fapp.example.com",
            "code=abc&state=the-state",
            "code=abc&state=the-state&iss=https%3A%2F%2Fevil.example.com",
            "",
        ] {
            assert!(
                matches!(classify(forged, &EXPECTED), Verdict::Forged),
                "{forged}"
            );
        }
        assert!(matches!(
            classify(
                "state=the-state&iss=https%3A%2F%2Fapp.example.com",
                &EXPECTED
            ),
            Verdict::Malformed
        ));
    }

    #[test]
    fn denying_and_other_errors_are_told_apart() {
        let query = |error: &str| {
            format!("error={error}&state=the-state&iss=https%3A%2F%2Fapp.example.com")
        };
        assert!(matches!(
            classify(&query("access_denied"), &EXPECTED),
            Verdict::Done(Outcome::Denied)
        ));
        assert!(matches!(
            classify(&query("invalid_scope"), &EXPECTED),
            Verdict::Done(Outcome::Failed(code)) if code == "invalid_scope"
        ));
        assert!(matches!(
            classify(&query("%3Cscript%3E"), &EXPECTED),
            Verdict::Done(Outcome::Failed(code)) if code == "unknown"
        ));
        assert!(matches!(
            classify("error=access_denied&state=x&iss=y", &EXPECTED),
            Verdict::Forged
        ));
    }

    #[test]
    fn pages_are_escaped_self_contained_and_in_the_persons_language() {
        let pt = Pages::new(&Messages::new(Locale::PtPt));
        assert!(pt.signed_in.contains("lang=\"pt-PT\""));
        assert!(pt.signed_in.contains("Sessão iniciada"));
        assert!(!pt.signed_in.contains("http"));
        assert!(!pt.signed_in.contains("<script"));
        assert_eq!(
            escape("<a href=\"x\">&"),
            "&lt;a href=&quot;x&quot;&gt;&amp;"
        );
    }

    /// Send `raw` to the listener's port and read the whole answer.
    async fn exchange(port: u16, raw: &[u8]) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let _ = stream.write_all(raw).await;
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer).await;
        answer
    }

    #[tokio::test]
    async fn the_listener_answers_the_callback_only_and_ignores_forgeries() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let pages = Pages::new(&Messages::new(Locale::En));
        let waiting = tokio::spawn(async move {
            wait(&listener, &EXPECTED, &pages, Duration::from_secs(20)).await
        });

        let other_path = exchange(port, b"GET /steal?code=x HTTP/1.1\r\n\r\n").await;
        assert!(other_path.starts_with("HTTP/1.1 404"), "{other_path}");
        let wrong_method = exchange(port, b"POST /callback HTTP/1.1\r\n\r\n").await;
        assert!(wrong_method.starts_with("HTTP/1.1 404"), "{wrong_method}");
        let forged = exchange(
            port,
            b"GET /callback?code=x&state=nope&iss=https%3A%2F%2Fapp.example.com HTTP/1.1\r\n\r\n",
        )
        .await;
        assert!(forged.starts_with("HTTP/1.1 400"), "{forged}");
        let huge = format!("GET /callback?x={} HTTP/1.1\r\n", "a".repeat(10_000));
        // Refused without waiting for the rest of it.
        let _ = exchange(port, huge.as_bytes()).await;
        assert!(!waiting.is_finished(), "still waiting for the real one");

        let real = exchange(
            port,
            b"GET /callback?code=the-code&state=the-state&iss=https%3A%2F%2Fapp.example.com HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .await;
        assert!(real.starts_with("HTTP/1.1 200"), "{real}");
        assert!(real.contains("Cache-Control: no-store"), "{real}");
        assert!(real.contains("You're signed in"), "{real}");
        let outcome = waiting.await.unwrap();
        assert!(matches!(
            outcome,
            Some(Outcome::Code(code)) if code.expose_secret() == "the-code"
        ));
    }

    #[tokio::test]
    async fn the_listener_gives_up_when_the_time_is_up() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let pages = Pages::new(&Messages::new(Locale::En));
        let outcome = wait(&listener, &EXPECTED, &pages, Duration::from_millis(100)).await;
        assert!(outcome.is_none());
    }
}
