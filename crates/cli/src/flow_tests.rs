//! The CLI end to end against a stand-in instance (wiremock): discovery, a
//! full sign-in through the loopback listener with a simulated browser,
//! forged callbacks, refresh rotation, revocation, `api`'s refusals, the
//! `0600` check and the locale fallback.

use std::{
    collections::HashMap,
    io::Write,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use url::form_urlencoded;
use wiremock::{
    Mock, MockServer, Request, Respond, ResponseTemplate,
    matchers::{method, path, path_regex},
};

use crate::{
    ctx::{BrowserOpener, Ctx, Globals, Runtime, Vars},
    execute,
    fsutil::tests::TestDir,
    output::Out,
    pkce,
    secrets::FileSecrets,
};

/// A buffer the CLI writes to and the test reads from.
#[derive(Clone, Default)]
pub struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl SharedBuf {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl Write for SharedBuf {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A context for unit tests that touch no file and no network.
pub fn test_ctx() -> Ctx {
    let runtime = Runtime {
        vars: Vars::default(),
        config_dir: Some(PathBuf::from("/nonexistent/campbooks-cli-test")),
        secrets: Box::new(FileSecrets::new(PathBuf::from(
            "/nonexistent/campbooks-cli-test/credentials.json",
        ))),
        browser: Arc::new(|_| false),
        out: Out::new(
            Box::new(SharedBuf::default()),
            Box::new(SharedBuf::default()),
            false,
            false,
        ),
        login_timeout: Duration::from_secs(1),
    };
    let globals = Globals {
        json: false,
        locale: None,
        instance: None,
        workspace: None,
    };
    Ctx::new(runtime, globals).unwrap_or_else(|_| panic!("a test context"))
}

// ---------------------------------------------------------------- the instance

/// The stand-in issuer's memory.
#[derive(Default)]
struct Idp {
    uri: String,
    authorizations: Mutex<Vec<HashMap<String, String>>>,
    challenge: Mutex<String>,
    nonce: Mutex<String>,
    redirect: Mutex<String>,
    current_refresh: Mutex<String>,
    issued: AtomicUsize,
    code_redemptions: AtomicUsize,
    refreshes: AtomicUsize,
    sign_in_ended: Mutex<bool>,
    revocations: Mutex<Vec<HashMap<String, String>>>,
    bearers: Mutex<Vec<String>>,
}

fn b64(text: &str) -> String {
    URL_SAFE_NO_PAD.encode(text)
}

fn form(request: &Request) -> HashMap<String, String> {
    form_urlencoded::parse(&request.body).into_owned().collect()
}

fn problem(status: u16, title: &str, detail: &str, code: &str) -> ResponseTemplate {
    ResponseTemplate::new(status)
        .insert_header("content-type", "application/problem+json")
        .set_body_json(json!({
            "type": "about:blank", "title": title, "status": status,
            "detail": detail, "code": code,
        }))
}

impl Idp {
    fn tokens(&self, scope: &str) -> Value {
        let n = self.issued.fetch_add(1, Ordering::SeqCst) + 1;
        *self.current_refresh.lock().unwrap() = format!("refresh-{n}");
        let claims = json!({
            "iss": self.uri, "sub": "account-1", "aud": "campbooks-cli",
            "nonce": *self.nonce.lock().unwrap(),
            "email": "ada@example.com", "name": "Ada",
        });
        json!({
            "access_token": format!("access-{n}"),
            "refresh_token": format!("refresh-{n}"),
            "id_token": format!("{}.{}.sig", b64("{\"alg\":\"none\"}"), b64(&claims.to_string())),
            "token_type": "Bearer", "expires_in": 3600, "scope": scope,
        })
    }

    fn redeem(&self, form: &HashMap<String, String>) -> ResponseTemplate {
        self.code_redemptions.fetch_add(1, Ordering::SeqCst);
        let verifier = form.get("code_verifier").cloned().unwrap_or_default();
        let right = form.get("code").is_some_and(|code| code == "good-code")
            && form
                .get("client_id")
                .is_some_and(|id| id == "campbooks-cli")
            && form.get("redirect_uri") == Some(&self.redirect.lock().unwrap().clone())
            && form.get("resource") == Some(&format!("{}/api", self.uri))
            && pkce::challenge(&verifier) == *self.challenge.lock().unwrap();
        if !right {
            return ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"}));
        }
        let scope = self.authorizations.lock().unwrap()[0]["scope"].clone();
        ResponseTemplate::new(200).set_body_json(self.tokens(&scope))
    }

    fn refresh(&self, form: &HashMap<String, String>) -> ResponseTemplate {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        let known = *self.current_refresh.lock().unwrap() == form["refresh_token"];
        if *self.sign_in_ended.lock().unwrap() || !known {
            return ResponseTemplate::new(400).set_body_json(json!({"error": "invalid_grant"}));
        }
        ResponseTemplate::new(200).set_body_json(self.tokens("openid"))
    }
}

struct Token(Arc<Idp>);

impl Respond for Token {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let form = form(request);
        match form.get("grant_type").map(String::as_str) {
            Some("authorization_code") => self.0.redeem(&form),
            Some("refresh_token") => self.0.refresh(&form),
            _ => {
                ResponseTemplate::new(400).set_body_json(json!({"error": "unsupported_grant_type"}))
            }
        }
    }
}

/// A stand-in instance.
struct Instance {
    server: MockServer,
    idp: Arc<Idp>,
}

impl Instance {
    async fn start() -> Self {
        let server = MockServer::start().await;
        let idp = Arc::new(Idp {
            uri: server.uri(),
            ..Idp::default()
        });
        let uri = server.uri();
        Mock::given(method("GET"))
            .and(path("/.well-known/oauth-authorization-server"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issuer": uri,
                "authorization_endpoint": format!("{uri}/oauth2/authorize"),
                "token_endpoint": format!("{uri}/oauth2/token"),
                "revocation_endpoint": format!("{uri}/oauth2/revoke"),
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/.well-known/oauth-protected-resource/api"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "resource": format!("{uri}/api"),
                "authorization_servers": [uri],
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/oauth2/token"))
            .respond_with(Token(idp.clone()))
            .mount(&server)
            .await;
        let seen = idp.clone();
        Mock::given(method("POST"))
            .and(path("/oauth2/revoke"))
            .respond_with(move |request: &Request| {
                seen.revocations.lock().unwrap().push(form(request));
                ResponseTemplate::new(200)
            })
            .mount(&server)
            .await;
        let seen = idp.clone();
        Mock::given(method("GET"))
            .and(path("/api/v1/workspaces"))
            .respond_with(move |request: &Request| {
                let bearer = request
                    .headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or_default()
                    .to_owned();
                seen.bearers.lock().unwrap().push(bearer.clone());
                if bearer.len() < 8 {
                    return problem(401, "Unauthorized", "Sign in to continue.", "missing_token");
                }
                let workspace = |id: &str, name: &str| {
                    json!({"id": id, "name": name, "kind": "personal", "accent": "ink",
                           "created_at": "2026-01-01T00:00:00Z", "role": "owner"})
                };
                ResponseTemplate::new(200).set_body_json(
                    json!({"workspaces": [workspace("w-home", "Home"), workspace("w-work", "Work")]}),
                )
            })
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v1/w/[^/]+/conversations$"))
            .respond_with(|request: &Request| {
                ResponseTemplate::new(200).set_body_json(json!({
                    "path": request.url.path(), "query": request.url.query(),
                    "authorization": request.headers.get("authorization")
                        .and_then(|v| v.to_str().ok()),
                    "accept_language": request.headers.get("accept-language")
                        .and_then(|v| v.to_str().ok()),
                    "user_agent": request.headers.get("user-agent")
                        .and_then(|v| v.to_str().ok()),
                }))
            })
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/missing"))
            .respond_with(problem(
                404,
                "Not found",
                "This resource does not exist, or you cannot see it.",
                "not_found",
            ))
            .mount(&server)
            .await;
        Self { server, idp }
    }

    fn uri(&self) -> String {
        self.server.uri()
    }

    fn host(&self) -> String {
        self.uri().trim_start_matches("http://").to_owned()
    }
}

// ------------------------------------------------------------ the browser

#[derive(Clone, Copy)]
enum Visit {
    Allow,
    Deny,
    ForgedThenAllow,
    Nothing,
}

/// What the person's browser does at the authorize URL: land on the CLI's
/// loopback `/callback`.
async fn visit(idp: &Idp, query: &HashMap<String, String>, how: Visit) {
    let client = reqwest::Client::new();
    let redirect = &query["redirect_uri"];
    let state = &query["state"];
    let get = |pairs: &[(&str, &str)]| {
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish();
        client.get(format!("{redirect}?{query}")).send()
    };
    let iss = idp.uri.as_str();
    match how {
        Visit::Nothing => {}
        Visit::Allow => {
            let _ = get(&[("code", "good-code"), ("state", state), ("iss", iss)]).await;
        }
        Visit::Deny => {
            let _ = get(&[("error", "access_denied"), ("state", state), ("iss", iss)]).await;
        }
        Visit::ForgedThenAllow => {
            let _ = get(&[("code", "evil"), ("state", "not-the-state"), ("iss", iss)]).await;
            let _ = get(&[
                ("code", "evil"),
                ("state", state),
                ("iss", "https://evil.example"),
            ])
            .await;
            let _ = get(&[("code", "evil"), ("state", state)]).await;
            let _ = get(&[("code", "good-code"), ("state", state), ("iss", iss)]).await;
        }
    }
}

/// Remember the authorization request, then do what `how` says.
fn note_and_visit(idp: &Arc<Idp>, url: &str, how: Visit) {
    let query: HashMap<String, String> = url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    *idp.challenge.lock().unwrap() = query["code_challenge"].clone();
    *idp.nonce.lock().unwrap() = query["nonce"].clone();
    *idp.redirect.lock().unwrap() = query["redirect_uri"].clone();
    idp.authorizations.lock().unwrap().push(query.clone());
    let idp = idp.clone();
    tokio::spawn(async move { visit(&idp, &query, how).await });
}

fn browser(idp: &Arc<Idp>, how: Visit) -> BrowserOpener {
    let idp = idp.clone();
    Arc::new(move |url: &str| {
        note_and_visit(&idp, url, how);
        true
    })
}

// ------------------------------------------------------------- the machine

struct Machine {
    dir: TestDir,
    vars: Vec<(String, String)>,
    browser: BrowserOpener,
    timeout: Duration,
}

struct Run {
    code: i32,
    out: String,
    err: String,
}

impl Machine {
    fn new() -> Self {
        Self {
            dir: TestDir::new(),
            vars: vec![("LANG".to_owned(), "en_US.UTF-8".to_owned())],
            browser: Arc::new(|_| panic!("no browser was expected")),
            timeout: Duration::from_secs(30),
        }
    }

    fn with_var(mut self, name: &str, value: &str) -> Self {
        self.vars.push((name.to_owned(), value.to_owned()));
        self
    }

    fn with_browser(mut self, browser: BrowserOpener) -> Self {
        self.browser = browser;
        self
    }

    fn credentials(&self) -> PathBuf {
        self.dir.0.join("credentials.json")
    }

    fn config(&self) -> PathBuf {
        self.dir.0.join("config.toml")
    }

    fn runtime(&self, out: &SharedBuf, err: &SharedBuf) -> Runtime {
        let mut vars: Vec<(String, String)> = self.vars.clone();
        vars.push((
            "CAMPBOOKS_CONFIG_DIR".to_owned(),
            self.dir.0.display().to_string(),
        ));
        Runtime {
            vars: Vars::from_pairs(vars),
            config_dir: Some(self.dir.0.clone()),
            secrets: Box::new(FileSecrets::new(self.credentials())),
            browser: self.browser.clone(),
            out: Out::new(Box::new(out.clone()), Box::new(err.clone()), false, false),
            login_timeout: self.timeout,
        }
    }

    async fn run(&self, args: &[&str]) -> Run {
        let (out, err) = (SharedBuf::default(), SharedBuf::default());
        let words = std::iter::once("campbooks")
            .chain(args.iter().copied())
            .map(Into::into)
            .collect();
        let code = execute(words, self.runtime(&out, &err)).await;
        Run {
            code,
            out: out.text(),
            err: err.text(),
        }
    }

    /// `campbooks --instance <uri> <args>`.
    async fn on(&self, instance: &Instance, args: &[&str]) -> Run {
        let uri = instance.uri();
        let mut all = vec!["--instance", uri.as_str()];
        all.extend_from_slice(args);
        self.run(&all).await
    }

    fn stored_refresh(&self) -> String {
        let text = std::fs::read_to_string(self.credentials()).unwrap_or_default();
        let tokens: HashMap<String, String> = serde_json::from_str(&text).unwrap_or_default();
        tokens.values().next().cloned().unwrap_or_default()
    }
}

fn json_of(text: &str) -> Value {
    serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {text}"))
}

/// A machine whose browser lets the CLI in, and a stand-in instance.
async fn signed_in() -> (Machine, Instance) {
    let instance = Instance::start().await;
    let machine = Machine::new().with_browser(browser(&instance.idp, Visit::Allow));
    let run = machine.on(&instance, &["login"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    (machine, instance)
}

// ------------------------------------------------------------------- tests

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one scenario read top to bottom: sign in, use, sign out"
)]
async fn signing_in_and_using_the_cli_end_to_end() {
    let instance = Instance::start().await;
    let machine = Machine::new().with_browser(browser(&instance.idp, Visit::Allow));

    let login = machine.on(&instance, &["login"]).await;
    assert_eq!(login.code, 0, "{}", login.err);
    assert!(login.err.contains("Opening your browser"), "{}", login.err);
    assert!(login.err.contains("Waiting for you"), "{}", login.err);
    let host = instance.host();
    assert!(
        login
            .out
            .contains(&format!("Signed in to {host} as Ada <ada@example.com>.")),
        "{}",
        login.out
    );
    assert!(login.out.contains("Workspace: Home."), "{}", login.out);
    assert!(
        login.out.contains("more than one workspace"),
        "{}",
        login.out
    );

    // What was asked of the issuer.
    let asked = instance.idp.authorizations.lock().unwrap()[0].clone();
    assert_eq!(asked["response_type"], "code");
    assert_eq!(asked["client_id"], "campbooks-cli");
    assert_eq!(asked["code_challenge_method"], "S256");
    assert_eq!(asked["resource"], format!("{}/api", instance.uri()));
    assert!(asked["redirect_uri"].starts_with("http://127.0.0.1:"));
    assert!(asked["redirect_uri"].ends_with("/callback"));
    assert_eq!(
        asked["scope"],
        "openid email profile offline_access workspaces:read conversations:read \
         attention:read tasks:read schedule:read"
    );
    for random in ["state", "nonce", "code_challenge"] {
        assert_eq!(asked[random].len(), 43, "{random}");
    }
    assert_ne!(asked["state"], asked["nonce"]);

    // Secrets and profile are kept apart.
    let config = std::fs::read_to_string(machine.config()).unwrap();
    assert!(
        config.contains("tasks:read") && config.contains("Home"),
        "{config}"
    );
    assert!(
        !config.contains("refresh-1") && !config.contains("access-1"),
        "{config}"
    );
    assert_eq!(machine.stored_refresh(), "refresh-1");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(machine.credentials())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    let whoami = machine.on(&instance, &["--json", "whoami"]).await;
    let who = json_of(&whoami.out);
    assert_eq!(who["account"]["email"], "ada@example.com");
    assert_eq!(who["workspace"]["id"], "w-home");
    assert_eq!(who["token_source"], "stored");
    assert!(who["scopes"].as_array().unwrap().len() >= 9);
    assert_eq!(
        instance.idp.refreshes.load(Ordering::SeqCst),
        0,
        "whoami is local"
    );

    let list = machine.on(&instance, &["workspaces"]).await;
    assert_eq!(list.code, 0, "{}", list.err);
    assert!(list.out.contains("* Home  w-home  owner"), "{}", list.out);
    assert!(list.out.contains("  Work  w-work  owner"), "{}", list.out);
    // The refresh token rotated, and the new one was saved first.
    assert_eq!(machine.stored_refresh(), "refresh-2");

    let used = machine.on(&instance, &["workspaces", "use", "work"]).await;
    assert_eq!(used.code, 0, "{}", used.err);
    assert!(
        used.out.contains("Now using the workspace \"Work\"."),
        "{}",
        used.out
    );

    let call = machine
        .on(
            &instance,
            &[
                "api",
                "GET",
                "/api/v1/w/{ws}/conversations",
                "-f",
                "limit=5",
            ],
        )
        .await;
    assert_eq!(call.code, 0, "{}", call.err);
    let answer = json_of(&call.out);
    assert_eq!(answer["path"], "/api/v1/w/w-work/conversations");
    assert_eq!(answer["query"], "limit=5");
    assert_eq!(answer["authorization"], "Bearer access-4");
    assert_eq!(answer["accept_language"], "en");
    assert!(
        answer["user_agent"]
            .as_str()
            .unwrap()
            .starts_with("campbooks-cli/")
    );

    let other = machine
        .on(
            &instance,
            &[
                "--workspace",
                "Home",
                "api",
                "GET",
                "/api/v1/w/{workspace_id}/conversations",
            ],
        )
        .await;
    assert_eq!(
        json_of(&other.out)["path"],
        "/api/v1/w/w-home/conversations"
    );

    let token = machine.on(&instance, &["token"]).await;
    assert!(token.out.trim().starts_with("access-"), "{}", token.out);
    assert!(!token.err.contains("access-"));

    let logout = machine.on(&instance, &["logout"]).await;
    assert_eq!(logout.code, 0, "{}", logout.err);
    assert!(
        logout.out.contains(&format!("Signed out of {host}.")),
        "{}",
        logout.out
    );
    let revoked = instance.idp.revocations.lock().unwrap().clone();
    assert_eq!(revoked.len(), 1);
    assert!(revoked[0]["token"].starts_with("refresh-"));
    assert_eq!(revoked[0]["client_id"], "campbooks-cli");
    assert!(!machine.credentials().exists());
    assert!(!machine.config().exists());

    let after = machine.on(&instance, &["whoami"]).await;
    assert_eq!(after.code, 3);
    assert!(after.err.contains("not signed in"), "{}", after.err);
}

#[tokio::test]
async fn a_forged_callback_is_refused_and_the_real_one_taken() {
    let instance = Instance::start().await;
    let machine = Machine::new().with_browser(browser(&instance.idp, Visit::ForgedThenAllow));
    let run = machine.on(&instance, &["login"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(
        instance.idp.code_redemptions.load(Ordering::SeqCst),
        1,
        "only the real code was redeemed"
    );
    assert_eq!(machine.stored_refresh(), "refresh-1");
}

#[tokio::test]
async fn denying_stores_nothing_and_exits_3() {
    let instance = Instance::start().await;
    let machine = Machine::new().with_browser(browser(&instance.idp, Visit::Deny));
    let run = machine.on(&instance, &["login"]).await;
    assert_eq!(run.code, 3);
    assert!(run.err.contains("cancelled"), "{}", run.err);
    assert!(!machine.credentials().exists() && !machine.config().exists());
    assert_eq!(instance.idp.code_redemptions.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn without_a_browser_the_address_is_printed() {
    let instance = Instance::start().await;
    let machine = Machine::new();
    let (out, err) = (SharedBuf::default(), SharedBuf::default());
    let uri = instance.uri();
    let argv = [
        "campbooks",
        "--instance",
        uri.as_str(),
        "login",
        "--no-browser",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    let finishing = {
        let (err, idp) = (err.clone(), instance.idp.clone());
        async move {
            let line = loop {
                let text = err.text();
                if let Some(line) = text.lines().find(|l| l.contains("/oauth2/authorize?")) {
                    break line.to_owned();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            };
            note_and_visit(&idp, &line, Visit::Allow);
        }
    };
    let (code, ()) = tokio::join!(execute(argv, machine.runtime(&out, &err)), finishing);
    assert_eq!(code, 0, "{}", err.text());
    assert!(
        err.text().contains("Open this address in a browser"),
        "{}",
        err.text()
    );
    assert!(!err.text().contains("Opening your browser"));
    assert_eq!(machine.stored_refresh(), "refresh-1");
}

#[tokio::test]
async fn nobody_finishing_in_time_ends_with_exit_3() {
    let instance = Instance::start().await;
    let mut machine = Machine::new().with_browser(browser(&instance.idp, Visit::Nothing));
    machine.timeout = Duration::from_millis(300);
    let run = machine.on(&instance, &["login"]).await;
    assert_eq!(run.code, 3);
    assert!(run.err.contains("within 5 minutes"), "{}", run.err);
    assert!(!machine.credentials().exists());
}

#[tokio::test]
async fn a_sign_in_that_ended_is_cleared_and_exits_3() {
    let (machine, instance) = signed_in().await;
    *instance.idp.sign_in_ended.lock().unwrap() = true;
    let run = machine.on(&instance, &["token"]).await;
    assert_eq!(run.code, 3);
    assert!(
        run.err.contains("ended. Run `campbooks login`"),
        "{}",
        run.err
    );
    assert!(run.err.contains(&instance.host()), "{}", run.err);
    assert!(!run.err.contains("refresh-"), "no token in a message");
    assert_eq!(machine.stored_refresh(), "", "the stored token is gone");
    let again = machine.on(&instance, &["token"]).await;
    assert_eq!(again.code, 3);
    assert!(again.err.contains("not signed in"), "{}", again.err);
}

#[cfg(unix)]
#[tokio::test]
async fn a_credentials_file_others_can_read_is_refused() {
    use std::os::unix::fs::PermissionsExt as _;

    let (machine, instance) = signed_in().await;
    std::fs::set_permissions(
        machine.credentials(),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let run = machine.on(&instance, &["token"]).await;
    assert_eq!(run.code, 1);
    assert!(run.err.contains("chmod 600"), "{}", run.err);
    assert_eq!(
        instance.idp.refreshes.load(Ordering::SeqCst),
        0,
        "nothing was sent"
    );
}

#[tokio::test]
async fn api_never_leaves_the_instance_or_follows_a_redirect() {
    let (machine, instance) = signed_in().await;
    let evil = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&evil)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/redirect"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", format!("{}/steal", evil.uri())),
        )
        .mount(&instance.server)
        .await;

    for bad in [
        format!("{}/steal", evil.uri()),
        "https://evil.example/steal".to_owned(),
        "/bff/session".to_owned(),
        "api/v1/workspaces".to_owned(),
    ] {
        let run = machine.on(&instance, &["api", "GET", &bad]).await;
        assert_eq!(run.code, 2, "{bad}: {}", run.err);
        assert!(run.err.contains("must start with /api/"), "{}", run.err);
    }
    assert_eq!(
        instance.idp.refreshes.load(Ordering::SeqCst),
        0,
        "a refused path sends nothing, not even a refresh"
    );

    let run = machine
        .on(&instance, &["api", "GET", "/api/v1/redirect"])
        .await;
    assert_eq!(run.code, 1);
    assert!(run.err.contains("302"), "{}", run.err);
    assert!(
        evil.received_requests().await.unwrap().is_empty(),
        "no redirect followed"
    );

    let missing = machine
        .on(&instance, &["api", "get", "/api/v1/missing"])
        .await;
    assert_eq!(missing.code, 1);
    assert!(
        missing.err.contains(
            "404 Not found: This resource does not exist, or you cannot see it. (not_found)"
        ),
        "{}",
        missing.err
    );
    let as_json = machine
        .on(&instance, &["--json", "api", "GET", "/api/v1/missing"])
        .await;
    assert_eq!(json_of(&as_json.err)["code"], "not_found");
    assert_eq!(machine.run(&["api", "TRACE", "/api/x"]).await.code, 2);
}

#[tokio::test]
async fn campbooks_token_is_used_as_it_is_and_nothing_is_stored() {
    let instance = Instance::start().await;
    let machine = Machine::new().with_var("CAMPBOOKS_TOKEN", "env-token-123");
    let run = machine.on(&instance, &["--json", "workspaces"]).await;
    assert_eq!(run.code, 0, "{}", run.err);
    assert_eq!(json_of(&run.out)["workspaces"][0]["id"], "w-home");
    assert_eq!(
        instance.idp.bearers.lock().unwrap().as_slice(),
        ["Bearer env-token-123"]
    );
    assert_eq!(instance.idp.refreshes.load(Ordering::SeqCst), 0);
    assert!(!machine.credentials().exists() && !machine.config().exists());
    let who = machine.on(&instance, &["whoami"]).await;
    assert!(who.out.contains("CAMPBOOKS_TOKEN"), "{}", who.out);
}

#[tokio::test]
async fn an_instance_whose_metadata_points_elsewhere_is_refused() {
    let server = MockServer::start().await;
    let uri = server.uri();
    Mock::given(method("GET"))
        .and(path("/.well-known/oauth-authorization-server"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "issuer": uri,
            "authorization_endpoint": format!("{uri}/oauth2/authorize"),
            "token_endpoint": "https://evil.example/token",
            "revocation_endpoint": format!("{uri}/oauth2/revoke"),
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/.well-known/oauth-protected-resource/api"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"resource": format!("{uri}/api")})),
        )
        .mount(&server)
        .await;
    let machine = Machine::new();
    let run = machine.run(&["--instance", &uri, "login"]).await;
    assert_eq!(run.code, 1);
    assert!(
        run.err.contains("doesn't look like a Campbooks instance"),
        "{}",
        run.err
    );
    let nothing = machine
        .run(&["--instance", "http://10.1.2.3", "login"])
        .await;
    assert_eq!(nothing.code, 2);
    assert!(
        nothing.err.contains("isn't a valid instance address"),
        "{}",
        nothing.err
    );
}

#[tokio::test]
async fn a_portuguese_terminal_is_told_in_portuguese() {
    for (lang, expected) in [
        (
            "pt_PT.UTF-8",
            "Não tem sessão iniciada. Execute `campbooks login`.",
        ),
        (
            "es_ES.UTF-8",
            "No has iniciado sesión. Ejecuta `campbooks login`.",
        ),
        (
            "fr_FR.UTF-8",
            "Vous n'êtes pas connecté. Lancez `campbooks login`.",
        ),
        (
            "de_DE.UTF-8",
            "You're not signed in. Run `campbooks login`.",
        ),
    ] {
        let machine = Machine::new().with_var("LANG", lang);
        let run = machine.run(&["whoami"]).await;
        assert_eq!(run.code, 3);
        assert_eq!(run.err.trim(), expected);
    }
    let machine = Machine::new().with_var("LANG", "pt_PT.UTF-8");
    let flagged = machine.run(&["--locale", "fr", "whoami"]).await;
    assert!(flagged.err.contains("pas connecté"), "{}", flagged.err);
    let json = machine.run(&["--json", "whoami"]).await;
    assert_eq!(json_of(&json.err)["error"]["code"], "not_signed_in");
}

#[tokio::test]
async fn usage_mistakes_exit_2_and_help_exits_0() {
    let machine = Machine::new();
    let bad = machine.run(&["frobnicate"]).await;
    assert_eq!(bad.code, 2);
    assert!(bad.err.contains("campbooks --help"), "{}", bad.err);
    let help = machine.run(&["--help"]).await;
    assert_eq!(help.code, 0);
    assert!(help.out.contains("login"), "{}", help.out);
}
