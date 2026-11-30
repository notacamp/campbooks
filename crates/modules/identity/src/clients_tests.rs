//! Clients other than the web app, end to end (slice S4): the native app's
//! consent on every authorization, third parties' consent (remembered only
//! for `https` redirects) bound to one workspace, a workspace's own clients
//! and `client_credentials`, dynamic registration, metadata documents,
//! resource indicators, and every refusal.

use axum::http::{Method, StatusCode};
use sqlx::PgPool;

use crate::{
    domain::clients::{CLI_CLIENT_ID, NATIVE_CLIENT_ID, WEB_CLIENT_ID},
    testkit::{FOREIGN, HOME, Kit, MEMBER_IN_HOME, MEMBER_ONLY, ORIGIN, Response, WORK, query},
    tracking_tests::{account_of, no_address, tracked},
};

const LOOPBACK: &str = "http://127.0.0.1:53124/callback";
const AGENT_CALLBACK: &str = "https://agent.example.com/callback";
const RESOURCE: &str = "http://localhost:8080/api";
const MCP_RESOURCE: &str = "http://localhost:8080/mcp";

/// Follow `url` (an authorization) to the consent screen; the request id.
async fn to_consent(kit: &Kit, url: &str) -> String {
    let response = kit.get(url).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER, "{response:?}");
    assert!(
        response.location().starts_with("/consent?request="),
        "{response:?}"
    );
    response.location_query()["request"].clone()
}

/// The consent screen's answer for request `id`.
async fn answer(kit: &Kit, id: &str, body: &serde_json::Value) -> Response {
    kit.request(
        Method::POST,
        &format!("/auth/consent/{id}"),
        &[
            ("x-campbooks-csrf", "1"),
            ("sec-fetch-site", "same-origin"),
            ("content-type", "application/json"),
        ],
        Some(body.to_string()),
    )
    .await
}

/// Allow request `id` (in `workspace`, when given); the code.
async fn allow(kit: &Kit, id: &str, workspace: Option<uuid::Uuid>) -> String {
    let answered = answer(
        kit,
        id,
        &serde_json::json!({ "decision": "allow", "workspace_id": workspace }),
    )
    .await;
    assert_eq!(answered.status, StatusCode::OK, "{answered:?}");
    query(answered.json["redirect"].as_str().unwrap_or_default())["code"].clone()
}

/// Redeem `code` as public client `client` at `redirect`.
async fn redeem_public(
    kit: &Kit,
    client: &str,
    code: &str,
    redirect: &str,
    verifier: &str,
) -> Response {
    kit.post_form(
        "/oauth2/token",
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect),
            ("code_verifier", verifier),
            ("client_id", client),
        ],
    )
    .await
}

/// How many apps the person behind `web` has let in.
async fn live(kit: &Kit, web: &str) -> usize {
    let apps = kit.api(Method::GET, "/api/v1/identity/consents", web).await;
    apps.json["items"].as_array().map_or(0, Vec::len)
}

/// Register a client dynamically.
async fn register(kit: &Kit, body: &serde_json::Value) -> Response {
    kit.request(
        Method::POST,
        "/oauth2/register",
        &[("content-type", "application/json")],
        Some(body.to_string()),
    )
    .await
}

/// A dynamically registered agent with an `https` callback; its id.
async fn agent(kit: &Kit, scope: &str) -> String {
    let registered = register(
        kit,
        &serde_json::json!({
            "client_name": "Helpful Agent",
            "redirect_uris": [AGENT_CALLBACK, "http://localhost:3334/callback"],
            "grant_types": ["authorization_code", "refresh_token"],
            "scope": scope,
        }),
    )
    .await;
    assert_eq!(registered.status, StatusCode::CREATED, "{registered:?}");
    registered.json["client_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_native_app_is_asked_for_every_time_and_works_in_every_workspace(db: PgPool) {
    let kit = Kit::new(db).await;
    kit.sign_up().await;

    let (url, verifier) = Kit::authorize_url(
        NATIVE_CLIENT_ID,
        LOOPBACK,
        "openid offline_access identity:read",
    );
    let id = to_consent(&kit, &url).await;
    let shown = kit.get(&format!("/auth/consent/{id}")).await;
    assert_eq!(shown.status, StatusCode::OK, "{shown:?}");
    assert_eq!(
        shown.json["client"]["name"],
        "Campbooks for desktop and mobile"
    );
    assert_eq!(shown.json["client"]["verified"], true);
    assert_eq!(shown.json["client"]["device"], true);
    assert_eq!(shown.json["client"]["redirect_host"], "127.0.0.1");
    assert_eq!(shown.json["binds_workspace"], false);
    assert_eq!(shown.json["remembered"], false);
    assert_eq!(shown.json["workspaces"], serde_json::json!([]));
    assert_eq!(shown.json["account_email"], "test-user@example.com");

    // Another site cannot answer for the person.
    let forged = kit
        .request(
            Method::POST,
            &format!("/auth/consent/{id}"),
            &[("content-type", "application/json")],
            Some(serde_json::json!({ "decision": "allow" }).to_string()),
        )
        .await;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    assert_eq!(forged.json["code"], "csrf_check_failed");

    let code = allow(&kit, &id, None).await;
    let tokens = redeem_public(&kit, NATIVE_CLIENT_ID, &code, LOOPBACK, &verifier).await;
    assert_eq!(tokens.status, StatusCode::OK, "{tokens:?}");
    assert!(tokens.json["refresh_token"].is_string());
    let (_, claims) = Kit::decode(tokens.json["access_token"].as_str().unwrap_or_default());
    assert_eq!(claims["aud"], RESOURCE);
    assert_eq!(claims["client_id"], NATIVE_CLIENT_ID);
    assert!(claims.get("workspace_id").is_none(), "{claims}");
    // It works: the API accepts the token.
    let held = kit
        .api(
            Method::GET,
            "/api/v1/identity/held-grants",
            tokens.json["access_token"].as_str().unwrap_or_default(),
        )
        .await;
    assert_eq!(held.status, StatusCode::OK, "{held:?}");

    // A loopback redirect is never remembered: a local process could claim
    // it (RFC 8252 §8.6). The next authorization asks again; denying sends
    // `access_denied`.
    let (again, _) = Kit::authorize_url(NATIVE_CLIENT_ID, "http://[::1]:9999/callback", "openid");
    let id = to_consent(&kit, &again).await;
    let denied = answer(&kit, &id, &serde_json::json!({ "decision": "deny" })).await;
    let back = query(denied.json["redirect"].as_str().unwrap_or_default());
    assert_eq!(back["error"], "access_denied");
    assert_eq!(back["state"], "client-state");
    assert!(!back.contains_key("code"));
    // The request is spent either way.
    let replayed = answer(&kit, &id, &serde_json::json!({ "decision": "allow" })).await;
    assert_eq!(replayed.status, StatusCode::NOT_FOUND);

    // Tracked (ADR 0020): the yes with the consent, the no, and the code
    // the app redeemed; by nobody signed in to the API yet.
    let account = account_of(tokens.json["access_token"].as_str().unwrap_or_default());
    let granted = tracked(&kit, "identity.consent_granted").await;
    assert_eq!(granted.len(), 1);
    assert_eq!(
        granted[0].envelope["actor"],
        serde_json::json!({"type": "anonymous"})
    );
    assert_eq!(granted[0].envelope["operation"], "identity.answer_consent");
    let consent = &granted[0].body["consent"];
    assert_eq!(consent["account_id"], account.as_str());
    assert_eq!(consent["client_id"], NATIVE_CLIENT_ID);
    assert_eq!(consent["client_kind"], "first_party");
    assert_eq!(consent["scope_count"], 3);
    assert_eq!(consent["remembered"], false);
    assert!(consent.get("bound_workspace_id").is_none());
    no_address(&granted[0]);
    let denied = tracked(&kit, "identity.consent_denied").await;
    assert_eq!(denied.len(), 1);
    assert_eq!(denied[0].envelope["operation"], "identity.answer_consent");
    assert_eq!(
        denied[0].body,
        serde_json::json!({"account_id": account, "client_kind": "first_party",
            "client_id": NATIVE_CLIENT_ID})
    );
    let issued = tracked(&kit, "identity.tokens_issued").await;
    assert_eq!(
        issued.len(),
        1,
        "the native app's code; the web's was never redeemed"
    );
    assert_eq!(issued[0].body["client_id"], NATIVE_CLIENT_ID);
    assert_eq!(issued[0].body["refresh_token_issued"], true);
    assert_eq!(issued[0].body["workspace_bound"], false);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_cli_is_asked_every_time_over_loopback_and_holds_no_account_scope(db: PgPool) {
    let kit = Kit::new(db).await;
    kit.sign_up().await;

    // Any loopback port, and the consent screen names the CLI as verified.
    let (url, verifier) = Kit::authorize_url(
        CLI_CLIENT_ID,
        LOOPBACK,
        "openid offline_access conversations:read",
    );
    let id = to_consent(&kit, &url).await;
    let shown = kit.get(&format!("/auth/consent/{id}")).await;
    assert_eq!(shown.status, StatusCode::OK, "{shown:?}");
    assert_eq!(shown.json["client"]["name"], "Campbooks CLI");
    assert_eq!(shown.json["client"]["verified"], true);
    assert_eq!(shown.json["client"]["device"], true);
    assert_eq!(shown.json["binds_workspace"], false);
    assert_eq!(shown.json["remembered"], false);

    let code = allow(&kit, &id, None).await;
    let tokens = redeem_public(&kit, CLI_CLIENT_ID, &code, LOOPBACK, &verifier).await;
    assert_eq!(tokens.status, StatusCode::OK, "{tokens:?}");
    assert!(tokens.json["refresh_token"].is_string());
    let (_, claims) = Kit::decode(tokens.json["access_token"].as_str().unwrap_or_default());
    assert_eq!(claims["aud"], RESOURCE);
    assert_eq!(claims["client_id"], CLI_CLIENT_ID);
    assert!(claims.get("workspace_id").is_none(), "{claims}");

    // Asked again, on another port and loopback address, every time.
    let (again, _) = Kit::authorize_url(CLI_CLIENT_ID, "http://[::1]:9999/callback", "openid");
    to_consent(&kit, &again).await;

    // Never an account-level scope: back to the redirect, no screen.
    for scope in ["identity:read", "workspaces:write", "admin:access"] {
        let (asks, _) = Kit::authorize_url(CLI_CLIENT_ID, LOOPBACK, scope);
        let refused = kit.get(&asks).await;
        assert!(
            refused
                .location()
                .starts_with("http://127.0.0.1:53124/callback"),
            "{scope}: {refused:?}"
        );
        assert_eq!(
            refused.location_query()["error"],
            "invalid_scope",
            "{scope}"
        );
    }

    // It never registers an `https` redirect or the native custom scheme:
    // 400, never a redirect.
    for redirect in [
        AGENT_CALLBACK,
        "com.notacamp.campbooks:/oauth/callback",
        "http://localhost:53124/callback",
    ] {
        let (url, _) = Kit::authorize_url(CLI_CLIENT_ID, redirect, "openid");
        let refused = kit.get(&url).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{redirect}");
        assert_eq!(refused.json["code"], "invalid_redirect_uri", "{redirect}");
    }
}

/// Authorize the native app again (asked every time), allow, redeem: its
/// access token.
async fn native_sign_in(kit: &Kit, scope: &str) -> String {
    let (url, verifier) = Kit::authorize_url(NATIVE_CLIENT_ID, LOOPBACK, scope);
    let id = to_consent(kit, &url).await;
    let code = allow(kit, &id, None).await;
    let tokens = redeem_public(kit, NATIVE_CLIENT_ID, &code, LOOPBACK, &verifier).await;
    assert_eq!(tokens.status, StatusCode::OK, "{tokens:?}");
    tokens.json["access_token"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

#[sqlx::test(migrations = "../../../migrations")]
async fn an_app_asked_again_works_at_once_and_on_its_other_devices(db: PgPool) {
    // campbooks-cloud#143: an app's tokens name the consent they were minted
    // under (`cns`). Asked again for the same, the consent is kept: the new
    // token works at once and the first device's goes on. Revoking it stops
    // both; granted again, the next token works at once.
    let kit = Kit::new(db).await;
    let web = kit.signed_up().await;
    let probe = "/api/v1/identity/held-grants";
    let scope = "openid offline_access identity:read";
    let first = native_sign_in(&kit, scope).await;
    let second = native_sign_in(&kit, scope).await;
    for token in [&first, &second] {
        let reply = kit.api(Method::GET, probe, token).await;
        assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
    }
    let (_, one) = Kit::decode(&first);
    let (_, two) = Kit::decode(&second);
    assert!(one["cns"].is_string(), "{one}");
    assert_eq!(one["cns"], two["cns"], "the same consent, kept");
    assert_eq!(live(&kit, &web).await, 1);

    // Revoked explicitly: both stop at once.
    let consent = one["cns"].as_str().unwrap_or_default().to_owned();
    let revoked = kit
        .api(
            Method::DELETE,
            &format!("/api/v1/identity/consents/{consent}"),
            &web,
        )
        .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{revoked:?}");
    for token in [&first, &second] {
        let reply = kit.api(Method::GET, probe, token).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{reply:?}");
        assert_eq!(reply.json["code"], "invalid_token");
    }

    // Granted again: a new consent, and its token works at once.
    let third = native_sign_in(&kit, scope).await;
    let (_, three) = Kit::decode(&third);
    assert_ne!(three["cns"], one["cns"], "a new consent");
    let reply = kit.api(Method::GET, probe, &third).await;
    assert_eq!(reply.status, StatusCode::OK, "{reply:?}");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn the_consent_screen_follows_a_recent_sign_in(db: PgPool) {
    let kit = Kit::new(db).await;
    let access = kit.signed_up().await;
    kit.stale(&access).await;
    let (url, _) = Kit::authorize_url(NATIVE_CLIENT_ID, LOOPBACK, "openid");
    let to_sign_in = kit.get(&url).await;
    assert!(
        to_sign_in.location().starts_with("/sign-in?request="),
        "{to_sign_in:?}"
    );
    let request = to_sign_in.location_query()["request"].clone();
    // Signing in again leads to the screen.
    let back = kit.round_trip(Some(&request)).await;
    assert!(back.location().starts_with("/consent?request="), "{back:?}");
    let id = back.location_query()["request"].clone();

    // The screen sat open for an hour: Allow asks for a fresh sign-in.
    let stale = chrono::Utc::now() - chrono::TimeDelta::hours(1);
    sqlx::query("UPDATE identity.sessions SET auth_time = $1")
        .bind(stale)
        .execute(&kit.state.db)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let refused = answer(&kit, &id, &serde_json::json!({ "decision": "allow" })).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.json["code"], "step_up_required");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_consent_request_is_only_its_persons(db: PgPool) {
    let kit = Kit::new(db).await;
    kit.sign_up().await;
    let (url, _) = Kit::authorize_url(NATIVE_CLIENT_ID, LOOPBACK, "openid");
    let id = to_consent(&kit, &url).await;
    // Another browser (signed in as someone else, or not at all) sees nothing.
    kit.new_browser();
    assert_eq!(
        kit.get(&format!("/auth/consent/{id}")).await.status,
        StatusCode::NOT_FOUND
    );
    kit.google.set_user(campbooks_kernel::testing::TestUser {
        subject: "someone-else".to_owned(),
        email: "bea@example.com".to_owned(),
        ..campbooks_kernel::testing::TestUser::default()
    });
    kit.sign_up().await;
    assert_eq!(
        kit.get(&format!("/auth/consent/{id}")).await.status,
        StatusCode::NOT_FOUND
    );
    let answered = answer(&kit, &id, &serde_json::json!({ "decision": "allow" })).await;
    assert_eq!(answered.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_third_party_is_bound_to_the_workspace_the_person_picks_and_remembered(db: PgPool) {
    let kit = Kit::new(db).await;
    let web = kit.signed_up().await;
    let client = agent(&kit, "conversations:read").await;
    let (url, verifier) = Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read");
    let id = to_consent(&kit, &url).await;
    let shown = kit.get(&format!("/auth/consent/{id}")).await;
    assert_eq!(shown.json["client"]["name"], "Helpful Agent");
    assert_eq!(shown.json["client"]["verified"], false);
    assert_eq!(shown.json["client"]["kind"], "dynamic");
    assert_eq!(shown.json["client"]["device"], false);
    assert_eq!(shown.json["client"]["redirect_host"], "agent.example.com");
    assert_eq!(shown.json["binds_workspace"], true);
    assert_eq!(shown.json["remembered"], true);
    assert_eq!(shown.json["workspaces"][0]["name"], "Home");
    assert_eq!(shown.json["workspaces"][1]["name"], "Work");
    assert_eq!(shown.json["scopes"][0]["name"], "conversations:read");
    assert_eq!(
        shown.json["scopes"][0]["description"],
        "Read your conversations."
    );

    // It must name a workspace the person belongs to.
    let none = answer(&kit, &id, &serde_json::json!({ "decision": "allow" })).await;
    assert_eq!(none.status, StatusCode::BAD_REQUEST);
    assert_eq!(none.json["code"], "consent_needs_workspace");
    let foreign = answer(
        &kit,
        &id,
        &serde_json::json!({ "decision": "allow", "workspace_id": FOREIGN }),
    )
    .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);

    let code = allow(&kit, &id, Some(HOME)).await;
    let tokens = redeem_public(&kit, &client, &code, AGENT_CALLBACK, &verifier).await;
    assert_eq!(tokens.status, StatusCode::OK, "{tokens:?}");
    let (_, claims) = Kit::decode(tokens.json["access_token"].as_str().unwrap_or_default());
    assert_eq!(claims["workspace_id"], HOME.to_string());
    assert_eq!(claims["aud"], RESOURCE);
    assert_eq!(claims["scope"], "conversations:read");
    assert!(claims.get("email").is_none());
    assert!(
        tokens.json.get("refresh_token").is_none(),
        "no offline_access"
    );

    // Remembered for an https redirect: the next one needs no screen and
    // stays in that workspace.
    let (again, _) = Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read");
    let at_once = kit.get(&again).await;
    assert!(
        at_once.location().starts_with(AGENT_CALLBACK),
        "{at_once:?}"
    );
    // …unless the client asks for the screen, or for more.
    let (prompted, _) = Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read");
    to_consent(&kit, &format!("{prompted}&prompt=consent")).await;
    let (more, _) = Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read openid");
    to_consent(&kit, &more).await;
    // The same agent through its loopback callback is asked every time.
    let (local, _) = Kit::authorize_url(
        &client,
        "http://localhost:4000/callback",
        "conversations:read",
    );
    to_consent(&kit, &local).await;
    // `prompt=none` never shows a screen.
    let (silent, _) = Kit::authorize_url(
        &client,
        "http://localhost:4000/callback",
        "conversations:read",
    );
    let refused = kit.get(&format!("{silent}&prompt=none")).await;
    assert_eq!(refused.location_query()["error"], "consent_required");

    // Never an `identity:*` scope, registered or asked.
    let (asks, _) = Kit::authorize_url(&client, AGENT_CALLBACK, "identity:write");
    assert_eq!(
        kit.get(&asks).await.location_query()["error"],
        "invalid_scope"
    );

    // Connected apps lists it; the person picked Home.
    let apps = kit
        .api(Method::GET, "/api/v1/identity/consents", &web)
        .await;
    assert_eq!(apps.status, StatusCode::OK, "{apps:?}");
    let item = &apps.json["items"][0];
    assert_eq!(item["client_name"], "Helpful Agent");
    assert_eq!(item["workspace_id"], HOME.to_string());
    assert_eq!(item["verified"], false);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn revoking_a_consent_ends_its_tokens_and_asks_again(db: PgPool) {
    let kit = Kit::new(db).await;
    let web = kit.signed_up().await;
    let client = agent(&kit, "conversations:read").await;
    let (url, verifier) =
        Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read offline_access");
    let id = to_consent(&kit, &url).await;
    let code = allow(&kit, &id, Some(WORK)).await;
    let tokens = redeem_public(&kit, &client, &code, AGENT_CALLBACK, &verifier).await;
    let refresh = tokens.json["refresh_token"]
        .as_str()
        .unwrap_or_else(|| panic!("{tokens:?}"))
        .to_owned();
    let app_access = tokens.json["access_token"]
        .as_str()
        .unwrap_or_else(|| panic!("{tokens:?}"))
        .to_owned();
    // A route the app's scope does not reach: refused for its scope, not
    // as an invalid token, while the token stands.
    let probe = "/api/v1/identity/ways-in";
    let before = kit.api(Method::GET, probe, &app_access).await;
    assert_ne!(before.status, StatusCode::UNAUTHORIZED, "{before:?}");

    let apps = kit
        .api(Method::GET, "/api/v1/identity/consents", &web)
        .await;
    let consent = apps.json["items"][0]["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let revoked = kit
        .api(
            Method::DELETE,
            &format!("/api/v1/identity/consents/{consent}"),
            &web,
        )
        .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{revoked:?}");
    let again = kit
        .api(
            Method::DELETE,
            &format!("/api/v1/identity/consents/{consent}"),
            &web,
        )
        .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);

    // The app's access token stops at once (campbooks-cloud#143); the
    // person's own sign-in goes on.
    let stopped = kit.api(Method::GET, probe, &app_access).await;
    assert_eq!(stopped.status, StatusCode::UNAUTHORIZED, "{stopped:?}");
    assert_eq!(stopped.json["code"], "invalid_token");
    assert_eq!(
        kit.api(Method::GET, "/api/v1/identity/consents", &web)
            .await
            .status,
        StatusCode::OK
    );

    let refreshed = kit
        .post_form(
            "/oauth2/token",
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &refresh),
                ("client_id", &client),
            ],
        )
        .await;
    assert_eq!(refreshed.json["error"], "invalid_grant");
    let (next, _) = Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read");
    to_consent(&kit, &next).await;

    // Tracked (ADR 0020): the registration (never its name or redirect
    // URIs), the consent in Work, and its revocation by the person.
    let registered = tracked(&kit, "identity.dynamic_client_registered").await;
    assert_eq!(registered.len(), 1);
    assert_eq!(registered[0].envelope["operation"], "identity.register");
    assert_eq!(
        registered[0].body["client"],
        serde_json::json!({
            "client_id": client, "kind": "dynamic", "confidential": false, "scope_count": 1,
            "redirect_uri_count": 2,
            "created_at": registered[0].body["client"]["created_at"],
        })
    );
    assert!(!registered[0].body.to_string().contains("Helpful"));
    let granted = tracked(&kit, "identity.consent_granted").await;
    assert_eq!(granted.len(), 1);
    assert_eq!(granted[0].body["consent"]["client_kind"], "dynamic");
    assert_eq!(
        granted[0].body["consent"]["bound_workspace_id"],
        WORK.to_string()
    );
    assert_eq!(granted[0].body["consent"]["remembered"], true);
    let revoked = tracked(&kit, "identity.consent_revoked").await;
    assert_eq!(revoked.len(), 1, "revoking it again tracks nothing");
    let account = account_of(&web);
    assert_eq!(
        revoked[0].envelope["actor"],
        serde_json::json!({"type": "user", "id": account})
    );
    assert_eq!(revoked[0].envelope["operation"], "identity.revoke_consent");
    assert_eq!(revoked[0].body["consent"]["id"], consent.as_str());
    assert!(revoked[0].body["consent"]["revoked_at"].is_string());
    let issued = tracked(&kit, "identity.tokens_issued").await;
    assert_eq!(issued.last().unwrap().body["client_kind"], "dynamic");
    assert_eq!(issued.last().unwrap().body["workspace_bound"], true);
    no_address(&revoked[0]);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_member_leaving_or_a_workspace_going_ends_the_apps_allowed_there(db: PgPool) {
    use campbooks_kernel::db::BeginFor as _;

    let kit = Kit::new(db).await;
    let web = kit.signed_up().await;
    let client = agent(&kit, "conversations:read").await;
    for workspace in [HOME, WORK] {
        let (url, _) =
            Kit::authorize_url(&client, "http://localhost:1/callback", "conversations:read");
        let id = to_consent(&kit, &url).await;
        allow(&kit, &id, Some(workspace)).await;
    }
    // Only the last consent (Work) is live; give one in Home too.
    let other = agent(&kit, "conversations:read").await;
    let (url, _) = Kit::authorize_url(&other, AGENT_CALLBACK, "conversations:read");
    let id = to_consent(&kit, &url).await;
    allow(&kit, &id, Some(HOME)).await;
    assert_eq!(live(&kit, &web).await, 2);

    let member_left = || async {
        let home = campbooks_kernel::tenancy::WorkspaceId::from_uuid(HOME);
        let mut tx = kit
            .state
            .db
            .begin_for(home)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        kit.state
            .events
            .publish(
                &mut tx,
                &crate::events::MemberLeft {
                    workspace: HOME.to_string(),
                    user: MEMBER_IN_HOME,
                    subject: None,
                },
            )
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        tx.commit().await.unwrap_or_else(|e| panic!("{e}"));
        kit.run_jobs().await;
    };
    // Written in Home while they are still a member there: the event alone
    // is not believed (campbooks-cloud#211).
    kit.keep_member(HOME, MEMBER_IN_HOME);
    member_left().await;
    assert_eq!(
        live(&kit, &web).await,
        2,
        "nothing ended while still a member"
    );
    assert!(tracked(&kit, "identity.consents_revoked").await.is_empty());
    kit.member_gone(HOME, MEMBER_IN_HOME);
    member_left().await;
    assert_eq!(live(&kit, &web).await, 1, "the Home consent ended");
    // One summary in Home, by the handler (ADR 0020).
    let revoked = tracked(&kit, "identity.consents_revoked").await;
    assert_eq!(revoked.len(), 1);
    assert_eq!(revoked[0].workspace_id, Some(HOME));
    assert_eq!(
        revoked[0].envelope["actor"],
        serde_json::json!({"type": "system", "id": "identity.revoke_departed_consents"})
    );
    assert_eq!(
        revoked[0].body,
        serde_json::json!({"member_id": MEMBER_IN_HOME.to_string(), "consents": 1})
    );

    let deleting = || async {
        let work = campbooks_kernel::tenancy::WorkspaceId::from_uuid(WORK);
        let mut tx = kit
            .state
            .db
            .begin_for(work)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        kit.state
            .events
            .publish(
                &mut tx,
                &crate::events::WorkspaceDeleting {
                    workspace: WORK.to_string(),
                },
            )
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        tx.commit().await.unwrap_or_else(|e| panic!("{e}"));
        kit.run_jobs().await;
    };
    // Written in Work while it is live: not believed either.
    deleting().await;
    assert_eq!(
        live(&kit, &web).await,
        1,
        "nothing ended while Work is live"
    );
    kit.delete_workspace(WORK);
    deleting().await;
    assert_eq!(live(&kit, &web).await, 0, "the Work consent ended");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn dynamic_registration_takes_public_code_clients_only(db: PgPool) {
    let kit = Kit::new(db).await;
    let registered = register(
        &kit,
        &serde_json::json!({
            "redirect_uris": ["http://127.0.0.1:3334/callback"],
            "scope": "conversations:read identity:write",
        }),
    )
    .await;
    assert_eq!(registered.status, StatusCode::CREATED, "{registered:?}");
    assert_eq!(registered.headers["cache-control"], "no-store");
    assert!(
        registered.json["client_id"]
            .as_str()
            .unwrap_or_default()
            .starts_with("dcr_")
    );
    assert_eq!(registered.json["token_endpoint_auth_method"], "none");
    assert_eq!(registered.json["client_name"], "127.0.0.1");
    assert_eq!(
        registered.json["scope"], "conversations:read",
        "never identity:*"
    );
    assert!(registered.json.get("client_secret").is_none());

    for (body, error) in [
        (
            serde_json::json!({ "redirect_uris": ["http://agent.example.com/cb"] }),
            "invalid_redirect_uri",
        ),
        (
            serde_json::json!({ "redirect_uris": [] }),
            "invalid_redirect_uri",
        ),
        (
            serde_json::json!({ "redirect_uris": ["https://agent.example.com/cb#x"] }),
            "invalid_redirect_uri",
        ),
        (
            serde_json::json!({ "redirect_uris": ["com.example.agent:/cb"] }),
            "invalid_redirect_uri",
        ),
        (
            serde_json::json!({ "redirect_uris": [AGENT_CALLBACK], "token_endpoint_auth_method": "client_secret_basic" }),
            "invalid_client_metadata",
        ),
        (
            serde_json::json!({ "redirect_uris": [AGENT_CALLBACK], "grant_types": ["client_credentials"] }),
            "invalid_client_metadata",
        ),
        (
            serde_json::json!(["not", "metadata"]),
            "invalid_client_metadata",
        ),
    ] {
        let refused = register(&kit, &body).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(refused.json["error"], error, "{body}");
    }

    // A dynamic client can't use client credentials.
    let id = registered.json["client_id"].as_str().unwrap_or_default();
    let refused = kit
        .post_form(
            "/oauth2/token",
            &[("grant_type", "client_credentials"), ("client_id", id)],
        )
        .await;
    assert_eq!(refused.json["error"], "unauthorized_client");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn registration_and_tokens_are_rate_limited_per_address(db: PgPool) {
    let kit = Kit::new(db).await;
    kit.send_from(Some("203.0.113.7:4000"));
    let body = serde_json::json!({ "redirect_uris": [AGENT_CALLBACK] });
    for _ in 0..20 {
        assert_eq!(register(&kit, &body).await.status, StatusCode::CREATED);
    }
    let limited = register(&kit, &body).await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.json["code"], "rate_limited");
    assert!(limited.headers.contains_key("retry-after"));
    // Another address is not affected; the server's own calls never are.
    kit.send_from(Some("198.51.100.9:4000"));
    assert_eq!(register(&kit, &body).await.status, StatusCode::CREATED);
    kit.send_from(Some("198.51.100.9:4000"));
    for _ in 0..120 {
        kit.post_form("/oauth2/token", &[("grant_type", "client_credentials")])
            .await;
    }
    let limited = kit
        .post_form("/oauth2/token", &[("grant_type", "client_credentials")])
        .await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_workspace_registers_rotates_and_removes_its_own_clients(db: PgPool) {
    let kit = Kit::new(db).await;
    let web = kit.signed_up().await;
    let clients = format!("/api/v1/w/{HOME}/identity/clients");
    let created = kit
        .api_json(
            Method::POST,
            &clients,
            &web,
            &serde_json::json!({ "name": "Nightly sync", "type": "confidential",
                "scopes": ["conversations:read"] }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{created:?}");
    let client = created.json["client"]["client_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let secret = created.json["client_secret"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(secret.len() >= 43, "256 bits");

    let listed = kit.api(Method::GET, &clients, &web).await;
    assert_eq!(listed.json["items"][0]["client_id"], client.as_str());
    assert_eq!(listed.json["items"][0]["type"], "confidential");
    assert!(
        !listed.json.to_string().contains(&secret),
        "never shown again"
    );
    // Row-level security: outside the workspace and the authorization
    // server, the row is invisible.
    let hidden: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT secret_hash FROM identity.clients WHERE client_id = $1")
            .bind(&client)
            .fetch_optional(&kit.state.db)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(hidden, None);
    let mut tx = crate::domain::clients::begin_as_server(&kit.state.db)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT secret_hash FROM identity.clients WHERE client_id = $1")
            .bind(&client)
            .fetch_one(&mut *tx)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
    tx.commit().await.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        stored,
        campbooks_kernel::crypto::hash(&secret),
        "only its hash"
    );

    let credentials = |secret: String| {
        let client = client.clone();
        let kit = &kit;
        async move {
            kit.post_form(
                "/oauth2/token",
                &[
                    ("grant_type", "client_credentials"),
                    ("client_id", &client),
                    ("client_secret", &secret),
                ],
            )
            .await
        }
    };
    let token = credentials(secret.clone()).await;
    assert_eq!(token.status, StatusCode::OK, "{token:?}");
    assert!(token.json.get("refresh_token").is_none());
    assert!(token.json.get("id_token").is_none());
    let (header, claims) = Kit::decode(token.json["access_token"].as_str().unwrap_or_default());
    assert_eq!(header["typ"], "at+jwt");
    assert_eq!(claims["sub"], client.as_str());
    assert_eq!(claims["azp"], client.as_str());
    assert_eq!(claims["workspace_id"], HOME.to_string());
    assert_eq!(claims["aud"], RESOURCE);
    assert_eq!(claims["scope"], "conversations:read");

    // A stored scope above what a third party may hold (written before the
    // ceiling existed, or by hand) is dropped when a token is issued.
    let mut tx = crate::domain::clients::begin_as_server(&kit.state.db)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    sqlx::query(
        "UPDATE identity.clients
            SET allowed_scopes = ARRAY['conversations:read', 'identity:write', 'admin:access']
          WHERE client_id = $1",
    )
    .bind(&client)
    .execute(&mut *tx)
    .await
    .unwrap_or_else(|e| panic!("{e}"));
    tx.commit().await.unwrap_or_else(|e| panic!("{e}"));
    let widened = credentials(secret.clone()).await;
    assert_eq!(widened.status, StatusCode::OK, "{widened:?}");
    let (_, widened) = Kit::decode(widened.json["access_token"].as_str().unwrap_or_default());
    assert_eq!(widened["scope"], "conversations:read", "the ceiling holds");
    let asked = kit
        .post_form(
            "/oauth2/token",
            &[
                ("grant_type", "client_credentials"),
                ("client_id", &client),
                ("client_secret", &secret),
                ("scope", "identity:write"),
            ],
        )
        .await;
    assert_eq!(asked.json["error"], "invalid_scope", "{asked:?}");

    // The API sees a client bound to Home.
    let principal = kit
        .state
        .auth
        .verify(token.json["access_token"].as_str().unwrap_or_default())
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        principal.kind,
        campbooks_kernel::auth::PrincipalKind::Client
    );
    assert_eq!(
        principal.workspace.as_deref(),
        Some(HOME.to_string().as_str())
    );

    let wrong = credentials(format!("{secret}x")).await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let more = kit
        .post_form(
            "/oauth2/token",
            &[
                ("grant_type", "client_credentials"),
                ("client_id", &client),
                ("client_secret", &secret),
                ("scope", "connectors:write"),
            ],
        )
        .await;
    assert_eq!(more.json["error"], "invalid_scope");
    let elsewhere = kit
        .post_form(
            "/oauth2/token",
            &[
                ("grant_type", "client_credentials"),
                ("client_id", &client),
                ("client_secret", &secret),
                ("resource", "https://other.example.com/api"),
            ],
        )
        .await;
    assert_eq!(elsewhere.json["error"], "invalid_target");
    // It can't use the code flow.
    let (url, _) = Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read");
    let refused = kit.get(&url).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "no redirect URIs");

    // Rotation: the old secret stops at once.
    let rotated = kit
        .api(Method::POST, &format!("{clients}/{client}/secret"), &web)
        .await;
    assert_eq!(rotated.status, StatusCode::OK, "{rotated:?}");
    let fresh = rotated.json["client_secret"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert_eq!(
        credentials(secret.clone()).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(credentials(fresh.clone()).await.status, StatusCode::OK);

    // Removal: no more tokens.
    let removed = kit
        .api(Method::DELETE, &format!("{clients}/{client}"), &web)
        .await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT);
    assert_eq!(
        credentials(fresh.clone()).await.status,
        StatusCode::UNAUTHORIZED
    );
    let gone = kit
        .api(Method::DELETE, &format!("{clients}/{client}"), &web)
        .await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);

    // Tracked in Home (ADR 0020), never the name or a secret; the
    // client-credentials tokens are routine and not tracked.
    let person = serde_json::json!({"type": "user", "id": account_of(&web)});
    for (name, operation) in [
        ("identity.client_registered", "identity.register_client"),
        (
            "identity.client_secret_rotated",
            "identity.rotate_client_secret",
        ),
        ("identity.client_removed", "identity.remove_client"),
    ] {
        let events = tracked(&kit, name).await;
        assert_eq!(events.len(), 1, "{name}");
        let event = &events[0];
        assert_eq!(event.workspace_id, Some(HOME), "{name}");
        assert_eq!(event.envelope["actor"], person, "{name}");
        assert_eq!(event.envelope["operation"], operation, "{name}");
        let body = event.body.to_string();
        assert!(!body.contains("Nightly"), "{body}");
        assert!(!body.contains(&secret) && !body.contains(&fresh), "{body}");
        no_address(event);
    }
    let registered = &tracked(&kit, "identity.client_registered").await[0].body["client"];
    assert_eq!(registered["client_id"], client.as_str());
    assert_eq!(registered["kind"], "workspace");
    assert_eq!(registered["confidential"], true);
    assert_eq!(registered["scope_count"], 1);
    assert_eq!(registered["redirect_uri_count"], 0);
    let rotated = &tracked(&kit, "identity.client_secret_rotated").await[0].body["client"];
    assert!(rotated["secret_rotated_at"].is_string());
    assert_eq!(
        tracked(&kit, "identity.client_removed").await[0].body,
        serde_json::json!({"client_id": client, "cause": "removed", "consents_revoked": 0})
    );
    assert_eq!(
        tracked(&kit, "identity.tokens_issued").await.len(),
        1,
        "the web sign-in only"
    );
}

#[sqlx::test(migrations = "../../../migrations")]
async fn workspace_clients_are_for_admins_with_a_recent_sign_in(db: PgPool) {
    let kit = Kit::new(db).await;
    let web = kit.signed_up().await;
    let body = serde_json::json!({ "name": "Sync", "type": "confidential", "scopes": [] });
    let member = kit
        .api_json(
            Method::POST,
            &format!("/api/v1/w/{MEMBER_ONLY}/identity/clients"),
            &web,
            &body,
        )
        .await;
    assert_eq!(member.status, StatusCode::FORBIDDEN);
    assert_eq!(member.json["code"], "not_workspace_admin");
    let foreign = kit
        .api(
            Method::GET,
            &format!("/api/v1/w/{FOREIGN}/identity/clients"),
            &web,
        )
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);

    let clients = format!("/api/v1/w/{HOME}/identity/clients");
    for (bad, code) in [
        (
            serde_json::json!({ "name": "Sync", "type": "confidential", "scopes": ["identity:read"] }),
            "client_scope_not_allowed",
        ),
        (
            serde_json::json!({ "name": "Sync", "type": "confidential", "scopes": ["mail:send"] }),
            "client_scope_not_allowed",
        ),
        (
            serde_json::json!({ "name": "App", "type": "public", "scopes": [] }),
            "client_needs_redirect",
        ),
        (
            serde_json::json!({ "name": "App", "type": "public", "scopes": [], "redirect_uris": ["http://app.example.com/cb"] }),
            "client_needs_redirect",
        ),
        (
            serde_json::json!({ "name": "Sync", "type": "confidential", "scopes": [], "redirect_uris": [AGENT_CALLBACK] }),
            "client_needs_redirect",
        ),
        (
            serde_json::json!({ "name": " ", "type": "confidential", "scopes": [] }),
            "invalid_client_metadata",
        ),
    ] {
        let refused = kit.api_json(Method::POST, &clients, &web, &bad).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(refused.json["code"], code, "{bad}");
    }
    let stale = kit.stale(&web).await;
    let refused = kit.api_json(Method::POST, &clients, &stale, &body).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.json["code"], "step_up_required");

    // A token bound to this very workspace (an app let in here) manages
    // none of its apps, nor adopts a mailbox into it: 404.
    let created = kit.api_json(Method::POST, &clients, &web, &body).await;
    assert_eq!(created.status, StatusCode::CREATED, "{created:?}");
    let client = created.json["client"]["client_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let bound = kit.bound(&web, HOME).await;
    for (method, path) in [
        (Method::GET, clients.clone()),
        (Method::POST, clients.clone()),
        (Method::POST, format!("{clients}/{client}/secret")),
        (Method::DELETE, format!("{clients}/{client}")),
        (
            Method::POST,
            format!(
                "/api/v1/w/{HOME}/identity/held-grants/{}/adopt",
                uuid::Uuid::now_v7()
            ),
        ),
    ] {
        let refused = kit.api_json(method.clone(), &path, &bound, &body).await;
        assert_eq!(
            refused.status,
            StatusCode::NOT_FOUND,
            "{method} {path}: {refused:?}"
        );
    }
    let listed = kit.api(Method::GET, &clients, &web).await;
    assert_eq!(
        listed.json["items"].as_array().map(Vec::len),
        Some(1),
        "nothing registered or removed: {listed:?}"
    );
    assert_eq!(listed.json["items"][0]["client_id"], client.as_str());
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_workspaces_own_sign_in_app_is_allowed_in_that_workspace_only(db: PgPool) {
    let kit = Kit::new(db).await;
    let web = kit.signed_up().await;
    let created = kit
        .api_json(
            Method::POST,
            &format!("/api/v1/w/{HOME}/identity/clients"),
            &web,
            &serde_json::json!({ "name": "Team dashboard", "type": "public",
                "scopes": ["conversations:read"], "redirect_uris": [AGENT_CALLBACK] }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{created:?}");
    assert!(created.json["client_secret"].is_null());
    let client = created.json["client"]["client_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let (url, verifier) = Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read");
    let id = to_consent(&kit, &url).await;
    let shown = kit.get(&format!("/auth/consent/{id}")).await;
    // Named by its workspace, not "verified": an admin chose its name.
    assert_eq!(shown.json["client"]["verified"], false);
    assert_eq!(shown.json["client"]["workspace_name"], "Home");
    let listed: Vec<&str> = shown.json["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w["name"].as_str())
        .collect();
    assert_eq!(listed, ["Home"]);
    let elsewhere = answer(
        &kit,
        &id,
        &serde_json::json!({ "decision": "allow", "workspace_id": WORK }),
    )
    .await;
    assert_eq!(elsewhere.status, StatusCode::FORBIDDEN);
    assert_eq!(elsewhere.json["code"], "consent_wrong_workspace");
    let code = allow(&kit, &id, Some(HOME)).await;
    let tokens = redeem_public(&kit, &client, &code, AGENT_CALLBACK, &verifier).await;
    assert_eq!(tokens.status, StatusCode::OK, "{tokens:?}");
    // No secret to rotate, and no client credentials.
    let rotate = kit
        .api(
            Method::POST,
            &format!("/api/v1/w/{HOME}/identity/clients/{client}/secret"),
            &web,
        )
        .await;
    assert_eq!(rotate.status, StatusCode::CONFLICT);
    let refused = kit
        .post_form(
            "/oauth2/token",
            &[("grant_type", "client_credentials"), ("client_id", &client)],
        )
        .await;
    assert_eq!(refused.json["error"], "unauthorized_client");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_client_known_by_its_metadata_document(db: PgPool) {
    let kit = Kit::new(db).await;
    kit.sign_up().await;
    let id = "https://agent.example.com/oauth/client.json";
    kit.documents.serve(
        id,
        &serde_json::json!({
            "client_id": id,
            "client_name": "Doc Agent",
            "redirect_uris": ["http://localhost:3334/callback"],
            "grant_types": ["authorization_code"],
        }),
        Some(600),
    );
    let (url, verifier) =
        Kit::authorize_url(id, "http://localhost:9000/callback", "conversations:read");
    let request = to_consent(&kit, &url).await;
    let shown = kit.get(&format!("/auth/consent/{request}")).await;
    assert_eq!(shown.json["client"]["name"], "Doc Agent");
    assert_eq!(shown.json["client"]["kind"], "metadata_document");
    assert_eq!(shown.json["client"]["document_host"], "agent.example.com");
    assert_eq!(shown.json["client"]["device"], true);
    assert_eq!(shown.json["client"]["verified"], false);
    let code = allow(&kit, &request, Some(HOME)).await;
    let tokens = redeem_public(&kit, id, &code, "http://localhost:9000/callback", &verifier).await;
    assert_eq!(tokens.status, StatusCode::OK, "{tokens:?}");
    // Cached: the next authorization does not fetch it again.
    let (again, _) = Kit::authorize_url(id, "http://localhost:9000/callback", "conversations:read");
    to_consent(&kit, &again).await;
    assert_eq!(kit.documents.fetched(), [id]);

    // A document that lies about its id, or is not there, is no client.
    let liar = "https://agent.example.com/oauth/liar.json";
    kit.documents.serve(
        liar,
        &serde_json::json!({ "client_id": id, "redirect_uris": [AGENT_CALLBACK] }),
        None,
    );
    for missing in [liar, "https://agent.example.com/oauth/none.json"] {
        let (url, _) = Kit::authorize_url(missing, AGENT_CALLBACK, "openid");
        let refused = kit.get(&url).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{missing}");
        assert_eq!(refused.json["code"], "invalid_client");
        assert!(refused.headers.get("location").is_none());
    }
    // Looking documents up is limited per address: the server can't be
    // made to fetch without end.
    kit.send_from(Some("203.0.113.8:4000"));
    let mut limited = None;
    for n in 0..31 {
        let (url, _) = Kit::authorize_url(
            &format!("https://agent.example.com/oauth/{n}.json"),
            AGENT_CALLBACK,
            "openid",
        );
        let response = kit.get(&url).await;
        if response.status == StatusCode::TOO_MANY_REQUESTS {
            limited = Some(n);
            break;
        }
    }
    assert_eq!(limited, Some(30));
    kit.send_from(None);
    // An http client id is not a document to fetch.
    let (url, _) = Kit::authorize_url("http://agent.example.com/c.json", AGENT_CALLBACK, "openid");
    assert_eq!(kit.get(&url).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(kit.documents.fetched().len(), 33);
    // Its id is a URL: tracked by its kind only, and the URL reaches no
    // tracked event, in the body or the envelope (ADR 0020).
    let consent = &tracked(&kit, "identity.consent_granted").await[0].body["consent"];
    assert_eq!(consent["client_kind"], "metadata_document");
    assert!(consent.get("client_id").is_none(), "{consent}");
    let issued = tracked(&kit, "identity.tokens_issued").await;
    assert_eq!(issued.len(), 1);
    assert_eq!(issued[0].body["client_kind"], "metadata_document");
    assert!(issued[0].body.get("client_id").is_none());
    let everything: Vec<String> =
        sqlx::query_scalar("SELECT envelope::text || body::text FROM kernel.tracked_events")
            .fetch_all(&kit.owner)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
    assert!(!everything.is_empty());
    assert!(
        everything
            .iter()
            .all(|row| !row.contains("agent.example.com")),
        "{everything:?}"
    );
}

#[sqlx::test(migrations = "../../../migrations")]
async fn resource_indicators_name_the_api_or_the_mcp_server_only(db: PgPool) {
    let kit = Kit::new(db).await;
    kit.sign_up().await;
    for other in [
        "https%3A%2F%2Fother.example.com%2Fapi",
        "https%3A%2F%2Fother.example.com%2Fmcp",
        "http%3A%2F%2Flocalhost%3A8080%2Fmcp%2F",
        "http%3A%2F%2Flocalhost%3A8080",
    ] {
        let (url, _) = Kit::web_authorize();
        let refused = kit.get(&format!("{url}&resource={other}")).await;
        assert_eq!(
            refused.location_query()["error"],
            "invalid_target",
            "{other}"
        );
    }
    let (url, verifier) = Kit::web_authorize();
    let ok = kit
        .get(&format!(
            "{url}&resource=http%3A%2F%2Flocalhost%3A8080%2Fapi"
        ))
        .await;
    let tokens = kit.redeem(&ok.location_query()["code"], &verifier).await;
    let (_, claims) = Kit::decode(tokens.json["access_token"].as_str().unwrap_or_default());
    assert_eq!(claims["aud"], RESOURCE);
}

/// The scopes an MCP token may carry, as the web client asks for them.
const MCP_SCOPES: &str = "openid offline_access conversations:read";

/// A code for the web client for the MCP server; the code and its
/// verifier.
async fn web_mcp_code(kit: &Kit) -> (String, String) {
    let (url, verifier) =
        Kit::authorize_url(WEB_CLIENT_ID, &format!("{ORIGIN}/bff/callback"), MCP_SCOPES);
    let authorized = kit
        .get(&format!(
            "{url}&resource=http%3A%2F%2Flocalhost%3A8080%2Fmcp"
        ))
        .await;
    let code = authorized.location_query()["code"].clone();
    (code, verifier)
}

/// Redeem `code` as the web client, naming `resource` when given.
async fn web_redeem(kit: &Kit, code: &str, verifier: &str, resource: Option<&str>) -> Response {
    let redirect = format!("{ORIGIN}/bff/callback");
    let mut pairs = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect.as_str()),
        ("code_verifier", verifier),
    ];
    pairs.extend(resource.map(|r| ("resource", r)));
    web_token(kit, &pairs).await
}

/// Refresh `token` as the web client, naming `resource` when given.
async fn web_refresh(kit: &Kit, token: &str, resource: Option<&str>) -> Response {
    let mut pairs = vec![("grant_type", "refresh_token"), ("refresh_token", token)];
    pairs.extend(resource.map(|r| ("resource", r)));
    web_token(kit, &pairs).await
}

fn refresh_of(response: &Response) -> String {
    response.json["refresh_token"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn aud_of(response: &Response) -> serde_json::Value {
    Kit::decode(response.json["access_token"].as_str().unwrap_or_default()).1["aud"].clone()
}

#[sqlx::test(migrations = "../../../migrations")]
async fn an_mcp_token_never_carries_identity_or_admin_scopes(db: PgPool) {
    let kit = Kit::new(db).await;
    kit.sign_up().await;
    let mcp = "&resource=http%3A%2F%2Flocalhost%3A8080%2Fmcp";
    // Campbooks' own apps may hold these for the API, never for the MCP
    // server.
    for (client, redirect) in [
        (NATIVE_CLIENT_ID, LOOPBACK.to_owned()),
        (WEB_CLIENT_ID, format!("{ORIGIN}/bff/callback")),
    ] {
        for scope in [
            "openid identity:read",
            "openid offline_access identity:write",
            "openid workspaces:write",
            "openid conversations:read workspaces:admin",
            "openid admin:access",
        ] {
            let (url, _) = Kit::authorize_url(client, &redirect, scope);
            let refused = kit.get(&format!("{url}{mcp}")).await;
            assert_eq!(
                refused.location_query()["error"],
                "invalid_scope",
                "{client} {scope}"
            );
        }
    }
    // The same app, for the API: allowed as before.
    let (url, _) = Kit::authorize_url(NATIVE_CLIENT_ID, LOOPBACK, "openid identity:read");
    to_consent(&kit, &url).await;
    // For the MCP server, with what a third party may hold: allowed.
    let (url, verifier) = Kit::authorize_url(NATIVE_CLIENT_ID, LOOPBACK, MCP_SCOPES);
    let id = to_consent(&kit, &format!("{url}{mcp}")).await;
    let code = allow(&kit, &id, None).await;
    let tokens = redeem_public(&kit, NATIVE_CLIENT_ID, &code, LOOPBACK, &verifier).await;
    assert_eq!(tokens.status, StatusCode::OK, "{tokens:?}");
    assert_eq!(aud_of(&tokens), MCP_RESOURCE);
    assert_eq!(tokens.json["scope"], MCP_SCOPES);
    let issued = tracked(&kit, "identity.tokens_issued").await;
    assert_eq!(
        issued.last().map(|e| e.body["resource"].clone()),
        Some(serde_json::json!("mcp"))
    );
}

#[sqlx::test(migrations = "../../../migrations")]
async fn reuse_is_detected_whatever_resource_is_named(db: PgPool) {
    let kit = Kit::new(db).await;
    kit.sign_up().await;
    let reuses = || async {
        let audited: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM identity.audit_events WHERE kind = 'refresh_reuse_detected'",
        )
        .fetch_one(&kit.owner)
        .await
        .unwrap_or_default();
        (
            audited,
            tracked(&kit, "identity.refresh_reuse_detected").await.len(),
        )
    };

    // A rotated refresh token of an MCP family, presented for the API.
    let (code, verifier) = web_mcp_code(&kit).await;
    let first = web_redeem(&kit, &code, &verifier, Some(MCP_RESOURCE)).await;
    let r1 = refresh_of(&first);
    let second = web_refresh(&kit, &r1, None).await;
    assert_eq!(second.status, StatusCode::OK, "{second:?}");
    let r2 = refresh_of(&second);
    let reused = web_refresh(&kit, &r1, Some(RESOURCE)).await;
    assert_eq!(reused.json["error"], "invalid_grant", "{reused:?}");
    assert_eq!(
        web_refresh(&kit, &r2, None).await.json["error"],
        "invalid_grant",
        "the family is revoked"
    );
    assert_eq!(reuses().await, (1, 1));

    // A spent code, presented again for the API.
    let (code, verifier) = web_mcp_code(&kit).await;
    let spent = web_redeem(&kit, &code, &verifier, None).await;
    assert_eq!(spent.status, StatusCode::OK, "{spent:?}");
    let replayed = web_redeem(&kit, &code, &verifier, Some(RESOURCE)).await;
    assert_eq!(replayed.json["error"], "invalid_grant", "{replayed:?}");
    assert_eq!(
        web_refresh(&kit, &refresh_of(&spent), None).await.json["error"],
        "invalid_grant",
        "what the code issued is revoked"
    );
    assert_eq!(reuses().await, (2, 2));
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_family_from_before_resource_indicators_is_the_apis(db: PgPool) {
    let kit = Kit::new(db).await;
    let (code, verifier) = kit.sign_up().await;
    let tokens = kit.redeem(&code, &verifier).await;
    sqlx::query("UPDATE identity.refresh_families SET resource = NULL")
        .execute(&kit.owner)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let token = refresh_of(&tokens);
    let to_mcp = web_refresh(&kit, &token, Some(MCP_RESOURCE)).await;
    assert_eq!(to_mcp.json["error"], "invalid_target", "{to_mcp:?}");
    let renewed = web_refresh(&kit, &token, None).await;
    assert_eq!(renewed.status, StatusCode::OK, "{renewed:?}");
    assert_eq!(aud_of(&renewed), RESOURCE);
}

/// The web client's form for `grant_type` with `pairs`.
async fn web_token(kit: &Kit, pairs: &[(&str, &str)]) -> Response {
    let secret = Kit::web_secret();
    let mut form = vec![
        ("client_id", WEB_CLIENT_ID),
        ("client_secret", secret.as_str()),
    ];
    form.extend_from_slice(pairs);
    kit.post_form("/oauth2/token", &form).await
}

/// `CAMPBOOKS_MCP__ENABLED=off`: the issuer mints nothing for the MCP
/// server (asked anew, a code or a refresh token from before it was switched
/// off), and has no metadata for it; the API is unchanged. On by default.
#[sqlx::test(migrations = "../../../migrations")]
async fn with_the_mcp_server_off_nothing_is_minted_for_it(db: PgPool) {
    let on = Kit::new(db.clone()).await;
    on.sign_up().await;
    let metadata = on.get("/.well-known/oauth-protected-resource/mcp").await;
    assert_eq!(metadata.status, StatusCode::OK, "on by default");
    // Grants made while it was on.
    let (code, verifier) = web_mcp_code(&on).await;
    let tokens = web_redeem(&on, &code, &verifier, None).await;
    assert_eq!(tokens.status, StatusCode::OK, "{tokens:?}");
    let refresh = refresh_of(&tokens);
    let (unspent, unspent_verifier) = web_mcp_code(&on).await;

    let off = Kit::without_mcp(db).await;
    for resource in [None, Some(MCP_RESOURCE)] {
        let refreshed = web_refresh(&off, &refresh, resource).await;
        assert_eq!(refreshed.status, StatusCode::BAD_REQUEST, "{refreshed:?}");
        assert_eq!(refreshed.json["error"], "invalid_target", "{resource:?}");
        let redeemed = web_redeem(&off, &unspent, &unspent_verifier, resource).await;
        assert_eq!(redeemed.json["error"], "invalid_target", "{resource:?}");
    }
    let (url, _) = Kit::authorize_url(WEB_CLIENT_ID, &format!("{ORIGIN}/bff/callback"), MCP_SCOPES);
    let asked = off
        .get(&format!(
            "{url}&resource=http%3A%2F%2Flocalhost%3A8080%2Fmcp"
        ))
        .await;
    assert_eq!(asked.location_query()["error"], "invalid_target");
    let metadata = off.get("/.well-known/oauth-protected-resource/mcp").await;
    assert_eq!(metadata.status, StatusCode::NOT_FOUND);
    let api = off.get("/.well-known/oauth-protected-resource/api").await;
    assert_eq!(api.status, StatusCode::OK);
}

#[test]
fn the_mcp_switch_is_off_only_when_it_says_so() {
    use figment::{Figment, providers::Serialized};
    let read = |value: serde_json::Value| {
        crate::deps::mcp_served(&Figment::from(Serialized::defaults(value)))
    };
    assert!(crate::deps::mcp_served(&Figment::new()));
    assert!(read(serde_json::json!({})));
    for on in [
        serde_json::json!(true),
        serde_json::json!("on"),
        serde_json::json!("sometimes"),
        serde_json::json!([1]),
    ] {
        assert!(read(serde_json::json!({"mcp": {"enabled": on}})), "{on}");
    }
    for off in [
        serde_json::json!(false),
        serde_json::json!("off"),
        serde_json::json!(" OFF "),
        serde_json::json!("false"),
        serde_json::json!("0"),
        serde_json::json!("no"),
        serde_json::json!(0),
    ] {
        assert!(!read(serde_json::json!({"mcp": {"enabled": off}})), "{off}");
    }
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_token_for_the_mcp_server_stays_for_the_mcp_server(db: PgPool) {
    let kit = Kit::new(db).await;
    kit.sign_up().await;
    let (code, verifier) = web_mcp_code(&kit).await;
    let redirect = format!("{ORIGIN}/bff/callback");
    let redeem = |resource: Option<&'static str>| {
        let (kit, code, redirect, verifier) = (&kit, &code, &redirect, &verifier);
        async move {
            let mut pairs = vec![
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("redirect_uri", redirect.as_str()),
                ("code_verifier", verifier.as_str()),
            ];
            pairs.extend(resource.map(|r| ("resource", r)));
            web_token(kit, &pairs).await
        }
    };

    // Redeemed for the API: refused, and the code is not spent.
    let for_api = redeem(Some(RESOURCE)).await;
    assert_eq!(for_api.status, StatusCode::BAD_REQUEST, "{for_api:?}");
    assert_eq!(for_api.json["error"], "invalid_target");
    let tokens = redeem(Some(MCP_RESOURCE)).await;
    assert_eq!(tokens.status, StatusCode::OK, "{tokens:?}");
    let (_, claims) = Kit::decode(tokens.json["access_token"].as_str().unwrap_or_default());
    assert_eq!(claims["aud"], MCP_RESOURCE);

    // Refreshed for the API: refused, and nothing is rotated.
    let refresh = tokens.json["refresh_token"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let refreshed = |token: String, resource: Option<&'static str>| {
        let kit = &kit;
        async move {
            let mut pairs = vec![
                ("grant_type", "refresh_token"),
                ("refresh_token", token.as_str()),
            ];
            pairs.extend(resource.map(|r| ("resource", r)));
            web_token(kit, &pairs).await
        }
    };
    let for_api = refreshed(refresh.clone(), Some(RESOURCE)).await;
    assert_eq!(for_api.status, StatusCode::BAD_REQUEST, "{for_api:?}");
    assert_eq!(for_api.json["error"], "invalid_target");
    let mut token = refresh;
    for resource in [None, Some(MCP_RESOURCE)] {
        let next = refreshed(token, resource).await;
        assert_eq!(next.status, StatusCode::OK, "{resource:?}: {next:?}");
        let (_, claims) = Kit::decode(next.json["access_token"].as_str().unwrap_or_default());
        assert_eq!(claims["aud"], MCP_RESOURCE, "{resource:?}");
        token = next.json["refresh_token"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
    }
    let elsewhere = refreshed(token, Some("https://other.example.com/mcp")).await;
    assert_eq!(elsewhere.json["error"], "invalid_target");
    // The code was spent once: a replay is refused (and ends the family) as
    // before.
    assert_eq!(
        redeem(Some(MCP_RESOURCE)).await.json["error"],
        "invalid_grant"
    );

    // A token for the API asked without a resource stays the API's, and
    // naming the MCP server at its refresh is refused.
    let (url, verifier) = Kit::web_authorize();
    let code = kit.get(&url).await.location_query()["code"].clone();
    let api = kit.redeem(&code, &verifier).await;
    let (_, claims) = Kit::decode(api.json["access_token"].as_str().unwrap_or_default());
    assert_eq!(claims["aud"], RESOURCE);
    let to_mcp = refreshed(
        api.json["refresh_token"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        Some(MCP_RESOURCE),
    )
    .await;
    assert_eq!(to_mcp.json["error"], "invalid_target");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn discovery_names_registration_and_the_protected_resource(db: PgPool) {
    let kit = Kit::new(db).await;
    let metadata = kit.get("/.well-known/oauth-authorization-server").await;
    assert_eq!(
        metadata.json["registration_endpoint"],
        format!("{ORIGIN}/oauth2/register")
    );
    assert_eq!(metadata.json["client_id_metadata_document_supported"], true);
    assert!(
        metadata.json["grant_types_supported"]
            .as_array()
            .is_some_and(|g| g.iter().any(|g| g == "client_credentials"))
    );
    for (path, expected, name) in [
        (
            "/.well-known/oauth-protected-resource/api",
            RESOURCE,
            "Campbooks API",
        ),
        (
            "/.well-known/oauth-protected-resource",
            RESOURCE,
            "Campbooks API",
        ),
        (
            "/.well-known/oauth-protected-resource/mcp",
            MCP_RESOURCE,
            "Campbooks MCP",
        ),
    ] {
        let resource = kit.get(path).await;
        assert_eq!(resource.status, StatusCode::OK, "{path}");
        assert_eq!(resource.json["resource"], expected);
        assert_eq!(resource.json["resource_name"], name);
        assert_eq!(
            resource.json["authorization_servers"],
            serde_json::json!([ORIGIN])
        );
        let scopes = resource.json["scopes_supported"].to_string();
        assert!(scopes.contains("conversations:read"), "{scopes}");
        assert!(!scopes.contains("identity:"), "{scopes}");
    }
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_consent_stands_behind_every_token_of_its_app(db: PgPool) {
    let kit = Kit::new(db).await;
    let web = kit.signed_up().await;
    let client = agent(&kit, "conversations:read").await;
    let refresh_in = |workspace| {
        let kit = &kit;
        let client = client.clone();
        async move {
            let (url, verifier) = Kit::authorize_url(
                &client,
                "http://localhost:7000/callback",
                "conversations:read offline_access",
            );
            let id = to_consent(kit, &url).await;
            let code = allow(kit, &id, Some(workspace)).await;
            let tokens = redeem_public(
                kit,
                &client,
                &code,
                "http://localhost:7000/callback",
                &verifier,
            )
            .await;
            tokens.json["refresh_token"]
                .as_str()
                .unwrap_or_else(|| panic!("{tokens:?}"))
                .to_owned()
        }
    };
    let refresh = |token: String| {
        let kit = &kit;
        let client = client.clone();
        async move {
            kit.post_form(
                "/oauth2/token",
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", &token),
                    ("client_id", &client),
                ],
            )
            .await
        }
    };
    let home = refresh_in(HOME).await;
    // Allowing it again in Work ends the Home tokens.
    let work = refresh_in(WORK).await;
    assert_eq!(refresh(home).await.json["error"], "invalid_grant");
    let rotated = refresh(work).await;
    assert_eq!(rotated.status, StatusCode::OK, "{rotated:?}");

    // A code allowed, then the consent revoked before redemption: nothing.
    let (url, verifier) = Kit::authorize_url(
        &client,
        "http://localhost:7000/callback",
        "conversations:read",
    );
    let id = to_consent(&kit, &url).await;
    let code = allow(&kit, &id, Some(HOME)).await;
    let apps = kit
        .api(Method::GET, "/api/v1/identity/consents", &web)
        .await;
    let consent = apps.json["items"][0]["id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    kit.api(
        Method::DELETE,
        &format!("/api/v1/identity/consents/{consent}"),
        &web,
    )
    .await;
    let late = redeem_public(
        &kit,
        &client,
        &code,
        "http://localhost:7000/callback",
        &verifier,
    )
    .await;
    assert_eq!(late.json["error"], "invalid_grant");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_remembered_consent_covers_its_own_redirect_only(db: PgPool) {
    let kit = Kit::new(db).await;
    kit.sign_up().await;
    let registered = register(
        &kit,
        &serde_json::json!({
            "client_name": "Two Doors",
            "redirect_uris": [AGENT_CALLBACK, "https://other.example.com/callback"],
            "scope": "conversations:read",
        }),
    )
    .await;
    let client = registered.json["client_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let (url, _) = Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read");
    let id = to_consent(&kit, &url).await;
    allow(&kit, &id, Some(HOME)).await;
    let (same, _) = Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read");
    assert!(kit.get(&same).await.location().starts_with(AGENT_CALLBACK));
    let (other, _) = Kit::authorize_url(
        &client,
        "https://other.example.com/callback",
        "conversations:read",
    );
    to_consent(&kit, &other).await;

    // After 90 days the screen comes back.
    let (again, _) = Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read");
    let id = to_consent(&kit, &format!("{again}&prompt=consent")).await;
    allow(&kit, &id, Some(HOME)).await;
    sqlx::query("UPDATE identity.consents SET remember_until = now() - interval '1 second'")
        .execute(&kit.state.db)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let (expired, _) = Kit::authorize_url(&client, AGENT_CALLBACK, "conversations:read");
    to_consent(&kit, &expired).await;
}

#[sqlx::test(migrations = "../../../migrations")]
async fn nobody_else_may_be_called_campbooks(db: PgPool) {
    let kit = Kit::new(db).await;
    let web = kit.signed_up().await;
    let fake = register(
        &kit,
        &serde_json::json!({
            "client_name": "C\u{0430}mpbooks Desktop\u{202E}",
            "redirect_uris": [AGENT_CALLBACK],
        }),
    )
    .await;
    assert_eq!(fake.status, StatusCode::CREATED);
    assert_eq!(
        fake.json["client_name"], "agent.example.com",
        "its host instead"
    );
    assert_eq!(
        fake.json["scope"], "system:read conversations:read",
        "reading only by default"
    );
    let hidden = register(
        &kit,
        &serde_json::json!({
            "client_name": "Desk\u{202E}Agent\u{200B}",
            "redirect_uris": [AGENT_CALLBACK],
        }),
    )
    .await;
    assert_eq!(hidden.json["client_name"], "DeskAgent");
    let reserved = kit
        .api_json(
            Method::POST,
            &format!("/api/v1/w/{HOME}/identity/clients"),
            &web,
            &serde_json::json!({ "name": "Not A Camp sync", "type": "confidential", "scopes": [] }),
        )
        .await;
    assert_eq!(reserved.status, StatusCode::BAD_REQUEST);
    assert_eq!(reserved.json["code"], "client_name_reserved");
    let mixed = kit
        .api_json(
            Method::POST,
            &format!("/api/v1/w/{HOME}/identity/clients"),
            &web,
            &serde_json::json!({ "name": "P\u{0430}yroll sync", "type": "confidential", "scopes": [] }),
        )
        .await;
    assert_eq!(mixed.status, StatusCode::BAD_REQUEST);
    assert_eq!(mixed.json["code"], "client_name_mixed_scripts");
    let mixed_agent = register(
        &kit,
        &serde_json::json!({
            "client_name": "G\u{043E}\u{043E}gle Drive",
            "redirect_uris": [AGENT_CALLBACK],
        }),
    )
    .await;
    assert_eq!(mixed_agent.json["client_name"], "agent.example.com");
    let japanese = register(
        &kit,
        &serde_json::json!({
            "client_name": "メールアシスタントプロ",
            "redirect_uris": [AGENT_CALLBACK],
        }),
    )
    .await;
    assert_eq!(japanese.json["client_name"], "メールアシスタントプロ");
    let write = kit
        .api_json(
            Method::POST,
            &format!("/api/v1/w/{HOME}/identity/clients"),
            &web,
            &serde_json::json!({ "name": "Sync", "type": "confidential",
                "scopes": ["workspaces:write"] }),
        )
        .await;
    assert_eq!(
        write.json["code"], "client_scope_not_allowed",
        "Campbooks' own only"
    );
}

#[sqlx::test(migrations = "../../../migrations")]
async fn a_document_that_failed_is_not_fetched_again_at_once(db: PgPool) {
    let kit = Kit::new(db).await;
    kit.sign_up().await;
    let missing = "https://agent.example.com/oauth/gone.json";
    for _ in 0..3 {
        let (url, _) = Kit::authorize_url(missing, AGENT_CALLBACK, "openid");
        assert_eq!(kit.get(&url).await.status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(kit.documents.fetched(), [missing]);
}

#[sqlx::test(migrations = "../../../migrations")]
async fn self_registration_is_off_unless_the_instance_turns_it_on(db: PgPool) {
    let kit = Kit::without_self_registration(db).await;
    kit.sign_up().await;
    let refused = register(
        &kit,
        &serde_json::json!({ "redirect_uris": [AGENT_CALLBACK] }),
    )
    .await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND);
    let metadata = kit.get("/.well-known/oauth-authorization-server").await;
    assert!(
        metadata.json.get("registration_endpoint").is_none(),
        "{metadata:?}"
    );
    assert_eq!(
        metadata.json["client_id_metadata_document_supported"],
        false
    );

    // An https client id is no document to fetch: an unknown client.
    let id = "https://agent.example.com/oauth/client.json";
    kit.documents.serve(
        id,
        &serde_json::json!({ "client_id": id, "redirect_uris": [AGENT_CALLBACK] }),
        None,
    );
    let (url, _) = Kit::authorize_url(id, AGENT_CALLBACK, "openid");
    let unknown = kit.get(&url).await;
    assert_eq!(unknown.status, StatusCode::BAD_REQUEST);
    assert_eq!(unknown.json["code"], "invalid_client");
    assert!(kit.documents.fetched().is_empty(), "nothing fetched");

    // A client registered while it was on stops with it.
    let mut tx = crate::domain::clients::begin_as_server(&kit.state.db)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    sqlx::query(
        "INSERT INTO identity.clients
             (client_id, kind, name, redirect_uris, grant_types, auth_method, allowed_scopes,
              created_at)
         VALUES ('dcr_old', 'dynamic', 'Old Agent', $1, '{authorization_code}', 'none',
                 '{conversations:read}', now())",
    )
    .bind(vec![AGENT_CALLBACK.to_owned()])
    .execute(&mut *tx)
    .await
    .unwrap_or_else(|e| panic!("{e}"));
    tx.commit().await.unwrap_or_else(|e| panic!("{e}"));
    let (url, _) = Kit::authorize_url("dcr_old", AGENT_CALLBACK, "conversations:read");
    assert_eq!(kit.get(&url).await.json["code"], "invalid_client");
}

#[sqlx::test(migrations = "../../../migrations")]
async fn turned_on_both_are_advertised(db: PgPool) {
    let kit = Kit::new(db).await;
    let metadata = kit.get("/.well-known/oauth-authorization-server").await;
    assert_eq!(
        metadata.json["registration_endpoint"],
        format!("{ORIGIN}/oauth2/register")
    );
    assert_eq!(metadata.json["client_id_metadata_document_supported"], true);
}
