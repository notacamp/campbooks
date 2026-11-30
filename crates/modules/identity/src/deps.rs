//! What the module is composed with (constructor injection), read from the
//! environment at startup.
//!
//! The issuer runs **in this process** when the instance has a secret key
//! (`CAMPBOOKS_SECRET_KEY[_FILE]`) and no other identity provider is
//! configured (`CAMPBOOKS_AUTH__ISSUER` unset, or set to this instance's
//! public origin). An install whose `CAMPBOOKS_AUTH__ISSUER` names an outside
//! issuer keeps using it, and every identity endpoint answers 404.

use std::{path::PathBuf, sync::Arc};

use campbooks_kernel::{
    Config,
    auth::ScopeInfo,
    clock::{Clock, SystemClock},
    config::Environment,
    crypto::{Cipher, SecretKey, derive_secret},
};
use figment::Figment;
use secrecy::SecretString;
use serde::Deserialize;

use crate::{
    domain::{clients::Clients, keys::Keys},
    metadata::{Failures, FetcherPort, Guarded},
    upstream::{
        Provider,
        client::{Endpoints, Upstream, ZOHO_DEFAULT_ACCOUNTS_SERVER},
        redirect_uri,
    },
    web::Cookies,
};

/// The HKDF label of the key sealing what the issuer keeps (signing keys,
/// PKCE verifiers sent upstream, held provider grants). Never change it.
pub const SEALING_PURPOSE: &[u8] = b"campbooks identity sealing v1";

/// The HKDF label the web client's secret is derived from. The web BFF
/// derives the same value; never change it.
pub const WEB_CLIENT_SECRET_PURPOSE: &[u8] = b"campbooks identity client campbooks-web v1";

/// The path of the API's resource identifier under the public origin.
pub const API_RESOURCE_PATH: &str = "/api";

/// The path of the MCP server's resource identifier under the public origin.
pub const MCP_RESOURCE_PATH: &str = "/mcp";

/// The module's dependencies. `Default` is inert: no issuer in this process
/// (what the OpenAPI and events catalogues are built from).
#[derive(Clone, Default)]
pub struct Deps {
    /// The in-process issuer, when it is the instance's identity provider.
    pub issuer: Option<Arc<Issuer>>,
}

impl std::fmt::Debug for Deps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Deps")
            .field("issuer", &self.issuer.as_ref().map(|i| i.url.as_str()))
            .finish()
    }
}

/// The issuer and everything it needs.
pub struct Issuer {
    /// The issuer identifier: this instance's public origin, no trailing
    /// slash (e.g. `https://app.example.com`).
    pub url: String,
    /// Cookie names and attributes.
    pub cookies: Cookies,
    /// Seals what the issuer must read back.
    pub cipher: Cipher,
    /// The clients that may ask for tokens.
    pub clients: Clients,
    /// The signing keys.
    pub keys: Arc<Keys>,
    /// The providers configured (`CAMPBOOKS_GOOGLE__*`,
    /// `CAMPBOOKS_MICROSOFT__*`, `CAMPBOOKS_ZOHO__*`), in display order.
    pub upstreams: Vec<Upstream>,
    /// The API's resource identifier (RFC 8707, RFC 9728):
    /// `<public origin>/api`, the `aud` of an access token when a client
    /// names no other resource.
    pub resource: String,
    /// The MCP server's resource identifier (RFC 8707, RFC 9728):
    /// `<public origin>/mcp`, the `aud` of a token a client asked for it.
    /// A token for one resource is never accepted by the other.
    pub mcp_resource: String,
    /// Whether the MCP server is served (`CAMPBOOKS_MCP__ENABLED`, on unless
    /// plainly off): when off, the issuer mints nothing for `mcp_resource`
    /// (`invalid_target`) and serves no metadata for it (404).
    pub mcp_served: bool,
    /// The API's scope catalogue: what first-party clients may ask for
    /// (third parties: all but `identity:*`).
    pub api_scopes: Vec<ScopeInfo>,
    /// Fetches Client ID Metadata Documents (through the SSRF guard).
    pub fetcher: FetcherPort,
    /// Metadata documents that recently failed, not asked for again yet.
    pub document_failures: Failures,
    /// The time.
    pub clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for Issuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Issuer")
            .field("url", &self.url)
            .field(
                "upstreams",
                &self
                    .upstreams
                    .iter()
                    .map(Upstream::provider)
                    .collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

/// `CAMPBOOKS_<PROVIDER>__*`. Google's are the same settings the connectors
/// module reads (one OAuth app per provider serves sign-in and mail).
/// Unknown keys are ignored: they belong to the connectors module.
#[derive(Debug, Default, Deserialize)]
struct ProviderConfig {
    client_id: Option<String>,
    client_secret: Option<SecretString>,
    client_secret_file: Option<PathBuf>,
    /// A fake laid out like the provider (development only).
    base_url: Option<String>,
    /// The path sent as `redirect_uri`, when the provider's app is
    /// registered on another path the proxy rewrites to ours.
    redirect_path: Option<String>,
    /// Microsoft only: `common`, `organizations`, `consumers` or a tenant id.
    tenant: Option<String>,
    /// Zoho only: the data centre's accounts server the sign-in request goes
    /// to (one of Zoho's; default `https://accounts.zoho.com`).
    accounts_server: Option<String>,
}

/// Where a provider's client secret comes from.
#[derive(Debug, Clone)]
pub enum ClientSecret {
    /// Inline (`…__CLIENT_SECRET`).
    Inline(SecretString),
    /// A file (`…__CLIENT_SECRET_FILE`), read when needed.
    File(PathBuf),
}

impl Deps {
    /// Read the settings from the environment. `api_scopes` is the scope
    /// catalogue. A broken setting is an error naming it.
    pub fn from_env(config: &Config, api_scopes: &[ScopeInfo]) -> Result<Self, String> {
        Self::from_figment(
            &campbooks_kernel::config::env_source(),
            config,
            SecretKey::from_env()?,
            api_scopes,
            Arc::new(SystemClock),
        )
    }

    /// [`from_env`](Self::from_env) over any source and clock (tests).
    pub fn from_figment(
        figment: &Figment,
        config: &Config,
        secret: Option<SecretKey>,
        api_scopes: &[ScopeInfo],
        clock: Arc<dyn Clock>,
    ) -> Result<Self, String> {
        let (url, secure) = public_origin(&config.public_url)?;
        if config
            .auth
            .issuer()
            .is_some_and(|issuer| issuer.trim_end_matches('/') != url)
        {
            // Another identity provider is configured.
            return Ok(Self::default());
        }
        let Some(secret) = secret else {
            return Ok(Self::default());
        };
        if !secure && config.env != Environment::Development {
            return Err(format!(
                "CAMPBOOKS_PUBLIC_URL={} is plain http: Campbooks' own sign-in needs https, so \
                 its cookies are Secure and __Host- prefixed (plain http is for \
                 CAMPBOOKS_ENV=development only)",
                config.public_url
            ));
        }
        // The tenant a Microsoft mail connection's round trip goes to: the
        // connectors module's setting (it refreshes the tokens there too);
        // unset, sign-in's own, so a single-tenant app never widens. Read
        // leniently: the connectors module refuses a bad one, and only while
        // Microsoft mail is on.
        let mail_tenant = match figment.find_value(MAIL_TENANT_KEY) {
            Err(_) => None,
            Ok(value) => Some(
                value
                    .as_str()
                    .map(|tenant| tenant.trim().to_owned())
                    .unwrap_or_default(),
            ),
        };
        let mut upstreams = Vec::new();
        for provider in Provider::ALL {
            let key = provider.as_str();
            let settings: ProviderConfig = if figment.contains(key) {
                figment
                    .extract_inner(key)
                    .map_err(|e| format!("{}*: {e}", env_prefix(provider)))?
            } else {
                ProviderConfig::default()
            };
            upstreams.extend(upstream_client(
                provider,
                settings,
                config,
                &url,
                mail_tenant.as_deref(),
            )?);
        }
        let oauth: OAuthConfig = if figment.contains("oauth") {
            figment
                .extract_inner("oauth")
                .map_err(|e| format!("CAMPBOOKS_OAUTH__*: {e}"))?
        } else {
            OAuthConfig::default()
        };
        let cipher = Cipher::new(&secret, SEALING_PURPOSE);
        let resource = format!("{url}{API_RESOURCE_PATH}");
        let mcp_resource = format!("{url}{MCP_RESOURCE_PATH}");
        let mut clients = Clients::first_party(
            &url,
            derive_secret(&secret, WEB_CLIENT_SECRET_PURPOSE),
            api_scopes,
        )
        .with_self_registration(
            oauth.dynamic_registration.0,
            oauth.client_metadata_documents.0,
        );
        clients.allow_instance_loopback(config.env == Environment::Development);
        let issuer = Issuer {
            clients,
            url,
            cookies: Cookies::new(secure),
            keys: Arc::new(Keys::new(
                Cipher::new(&secret, SEALING_PURPOSE),
                Arc::clone(&clock),
            )),
            cipher,
            upstreams,
            resource,
            mcp_resource,
            mcp_served: mcp_served(figment),
            api_scopes: api_scopes.to_vec(),
            fetcher: Arc::new(Guarded),
            document_failures: Failures::default(),
            clock,
        };
        Ok(Self {
            issuer: Some(Arc::new(issuer)),
        })
    }
}

/// Whether `CAMPBOOKS_MCP__ENABLED` leaves the MCP server on: off only when
/// it says so plainly (`off`, `false`, `0`, `no`); anything else, a missing
/// or oddly shaped value included, is on and never stops the server. The
/// server reads the same switch to serve `/mcp`.
pub fn mcp_served(figment: &Figment) -> bool {
    let value: Option<serde_json::Value> = figment.extract_inner("mcp.enabled").ok();
    let off = match value {
        Some(serde_json::Value::Bool(on)) => !on,
        Some(serde_json::Value::String(text)) => matches!(
            text.trim().to_ascii_lowercase().as_str(),
            "false" | "0" | "no" | "off"
        ),
        Some(serde_json::Value::Number(number)) => number.as_i64() == Some(0),
        _ => false,
    };
    !off
}

/// `CAMPBOOKS_OAUTH__*`: whether apps may register themselves. Both off by
/// default; an instance that wants MCP agents to connect without a person
/// setting them up turns them on.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct OAuthConfig {
    /// `CAMPBOOKS_OAUTH__DYNAMIC_REGISTRATION`: `/oauth2/register`
    /// (RFC 7591).
    dynamic_registration: Switch,
    /// `CAMPBOOKS_OAUTH__CLIENT_METADATA_DOCUMENTS`: an `https` URL as a
    /// client id, its metadata fetched from there.
    client_metadata_documents: Switch,
}

/// `on` or `off` (also `true`/`false`, `1`/`0`, `yes`/`no`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Switch(bool);

impl<'de> Deserialize<'de> for Switch {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Number(i64),
            Text(String),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Bool(on) => Ok(Self(on)),
            Raw::Number(1) => Ok(Self(true)),
            Raw::Number(0) => Ok(Self(false)),
            Raw::Text(text) => match text.trim().to_ascii_lowercase().as_str() {
                "on" | "true" | "1" | "yes" => Ok(Self(true)),
                "off" | "false" | "0" | "no" | "" => Ok(Self(false)),
                other => Err(serde::de::Error::custom(format!(
                    "`{other}` is not on or off"
                ))),
            },
            Raw::Number(other) => Err(serde::de::Error::custom(format!(
                "`{other}` is not on or off"
            ))),
        }
    }
}

/// Where the Microsoft mail tenant is set: `CAMPBOOKS_CONNECTORS__MICROSOFT__TENANT`
/// (unset: sign-in's tenant).
const MAIL_TENANT_KEY: &str = "connectors.microsoft.tenant";

/// `CAMPBOOKS_<PROVIDER>__`.
fn env_prefix(provider: Provider) -> String {
    format!("CAMPBOOKS_{}__", provider.as_str().to_uppercase())
}

/// `provider`'s client, when its client id and secret are set. For
/// Microsoft, with a second client for mail round trips when
/// `mail_tenant` is set and is not sign-in's tenant (unset, mail round trips
/// stay on sign-in's client; set to one that is not a tenant, too, with a
/// warning).
fn upstream_client(
    provider: Provider,
    settings: ProviderConfig,
    config: &Config,
    issuer: &str,
    mail_tenant: Option<&str>,
) -> Result<Option<Upstream>, String> {
    let prefix = env_prefix(provider);
    let present =
        |value: Option<String>| value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
    let client_id = present(settings.client_id);
    let secret = match (settings.client_secret_file, settings.client_secret) {
        (Some(path), _) if !path.as_os_str().is_empty() => Some(ClientSecret::File(path)),
        (_, Some(secret)) => Some(ClientSecret::Inline(secret)),
        _ => None,
    };
    let accounts_server = present(settings.accounts_server);
    if provider != Provider::Zoho && accounts_server.is_some() {
        return Err(format!("{prefix}ACCOUNTS_SERVER is a Zoho setting"));
    }
    let (Some(client_id), Some(secret)) = (client_id, secret) else {
        return Ok(None);
    };
    let tenant = present(settings.tenant).unwrap_or_else(|| "common".to_owned());
    let base_url = present(settings.base_url);
    let endpoints = match base_url.as_deref() {
        None => match provider {
            Provider::Google => Endpoints::google(),
            Provider::Microsoft => Endpoints::microsoft(&tenant)?,
            Provider::Zoho => Endpoints::zoho(
                accounts_server
                    .as_deref()
                    .unwrap_or(ZOHO_DEFAULT_ACCOUNTS_SERVER),
            )
            .map_err(|e| format!("{prefix}ACCOUNTS_SERVER={e}"))?,
        },
        Some(_) if config.env != Environment::Development => {
            return Err(format!(
                "{prefix}BASE_URL points {} at another server: it is for development only \
                 (CAMPBOOKS_ENV=development)",
                provider.as_str()
            ));
        }
        Some(base) => Endpoints::under(provider, base, &tenant)
            .map_err(|e| format!("{prefix}BASE_URL={base}: {e}"))?,
    };
    let redirect_uri = redirect_uri(provider, issuer, settings.redirect_path.as_deref())?;
    let mail_tenant = mail_tenant.filter(|mail| *mail != tenant);
    let mail = if let (Provider::Microsoft, Some(mail_tenant)) = (provider, mail_tenant) {
        let endpoints = match base_url.as_deref() {
            None => Endpoints::microsoft(mail_tenant),
            Some(base) => Endpoints::under(provider, base, mail_tenant),
        };
        if let Ok(endpoints) = endpoints {
            Some(Upstream::new(
                provider,
                client_id.clone(),
                secret.clone(),
                redirect_uri.clone(),
                endpoints,
            )?)
        } else {
            tracing::warn!(
                "CAMPBOOKS_CONNECTORS__MICROSOFT__TENANT is not common, organizations, \
                 consumers or a tenant id: Microsoft mail round trips use sign-in's tenant \
                 (CAMPBOOKS_MICROSOFT__TENANT)"
            );
            None
        }
    } else {
        None
    };
    let upstream = Upstream::new(provider, client_id, secret, redirect_uri, endpoints)?;
    Ok(Some(match mail {
        Some(mail) => upstream.with_mail(mail),
        None => upstream,
    }))
}

/// `scheme://host[:port]` of the public URL and whether it is `https`. The
/// app must sit at the root of its origin.
fn public_origin(public_url: &str) -> Result<(String, bool), String> {
    let url = url::Url::parse(public_url.trim())
        .map_err(|e| format!("CAMPBOOKS_PUBLIC_URL={public_url} is not a URL: {e}"))?;
    let secure = match url.scheme() {
        "https" => true,
        "http" => false,
        _ => return Err(format!("CAMPBOOKS_PUBLIC_URL={public_url} must be http(s)")),
    };
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(format!(
            "CAMPBOOKS_PUBLIC_URL={public_url} must be an origin with no path: sign-in cookies \
             need the app at the root of its origin"
        ));
    }
    Ok((url.origin().ascii_serialization(), secure))
}

#[cfg(test)]
mod tests {
    use figment::providers::Serialized;

    use super::*;

    fn config(public_url: &str, issuer: Option<&str>) -> Config {
        let mut config = campbooks_kernel::testing::config("postgres://test@localhost/test");
        config.env = Environment::Development;
        config.public_url = public_url.to_owned();
        config.auth.issuer = issuer.map(ToOwned::to_owned);
        config
    }

    fn deps(
        config: &Config,
        secret: Option<SecretKey>,
        google: &serde_json::Value,
    ) -> Result<Deps, String> {
        deps_with(config, secret, &serde_json::json!({ "google": google }))
    }

    fn deps_with(
        config: &Config,
        secret: Option<SecretKey>,
        settings: &serde_json::Value,
    ) -> Result<Deps, String> {
        Deps::from_figment(
            &Figment::from(Serialized::defaults(settings.clone())),
            config,
            secret,
            &[ScopeInfo {
                name: "system:read",
                description: "See the instance's health.",
            }],
            Arc::new(SystemClock),
        )
    }

    const KEY: Option<SecretKey> = Some(SecretKey::from_bytes([7; 32]));

    #[test]
    fn the_issuer_runs_here_unless_another_is_configured() {
        let here = deps(
            &config("https://app.example.com/", None),
            KEY,
            &serde_json::json!({}),
        )
        .unwrap();
        let issuer = here.issuer.unwrap();
        assert_eq!(issuer.url, "https://app.example.com");
        assert!(issuer.upstreams.is_empty());

        let same = deps(
            &config("https://app.example.com", Some("https://app.example.com/")),
            KEY,
            &serde_json::json!({}),
        )
        .unwrap();
        assert!(same.issuer.is_some());

        let outside = deps(
            &config(
                "https://app.example.com",
                Some("https://auth.example.com/auth/v1/"),
            ),
            KEY,
            &serde_json::json!({}),
        )
        .unwrap();
        assert!(outside.issuer.is_none());

        let no_secret = deps(
            &config("https://app.example.com", None),
            None,
            &serde_json::json!({}),
        )
        .unwrap();
        assert!(no_secret.issuer.is_none());
    }

    #[test]
    fn google_is_configured_by_id_and_secret_and_its_base_url_is_for_development() {
        let config = config("http://localhost:8080", None);
        let with_google = deps(
            &config,
            KEY,
            &serde_json::json!({ "client_id": "g-id", "client_secret": "g-secret", "unknown": 1 }),
        )
        .unwrap();
        let providers: Vec<Provider> = with_google
            .issuer
            .unwrap()
            .upstreams
            .iter()
            .map(Upstream::provider)
            .collect();
        assert_eq!(providers, [Provider::Google]);

        let mut config = config;
        config.env = Environment::Production;
        config.public_url = "https://app.example.com".to_owned();
        let fake = deps(
            &config,
            KEY,
            &serde_json::json!({ "client_id": "g", "client_secret": "s", "base_url": "http://127.0.0.1:9/" }),
        )
        .unwrap_err();
        assert!(fake.contains("development only"), "{fake}");
    }

    #[test]
    fn microsoft_and_zoho_are_configured_like_google_in_display_order() {
        let config = config("http://localhost:8080", None);
        let all = deps_with(
            &config,
            KEY,
            &serde_json::json!({
                "zoho": { "client_id": "z", "client_secret": "s" },
                "microsoft": { "client_id": "m", "client_secret": "s", "tenant": "organizations" },
                "google": { "client_id": "g", "client_secret": "s" },
            }),
        )
        .unwrap();
        let providers: Vec<Provider> = all
            .issuer
            .unwrap()
            .upstreams
            .iter()
            .map(Upstream::provider)
            .collect();
        assert_eq!(
            providers,
            [Provider::Google, Provider::Microsoft, Provider::Zoho]
        );

        let bad_tenant = deps_with(
            &config,
            KEY,
            &serde_json::json!({ "microsoft": { "client_id": "m", "client_secret": "s", "tenant": "../x" } }),
        )
        .unwrap_err();
        assert!(bad_tenant.contains("TENANT"), "{bad_tenant}");
    }

    #[test]
    fn a_microsoft_mail_round_trip_goes_to_the_mail_tenant() {
        let settings = |connectors: serde_json::Value| {
            serde_json::json!({
                "microsoft": { "client_id": "m", "client_secret": "s", "tenant": "organizations" },
                "connectors": connectors,
            })
        };
        let path = |deps: &Deps, mailbox: bool| -> String {
            let issuer = deps.issuer.as_ref().unwrap();
            let upstream = issuer
                .upstreams
                .iter()
                .find(|u| u.provider() == Provider::Microsoft)
                .unwrap();
            let url = upstream.for_mailbox(mailbox).authorize_url(
                &crate::upstream::client::AuthorizeRequest {
                    scopes: &[],
                    state: "st",
                    nonce: "no",
                    code_challenge: "ch",
                    consent: true,
                    offline: true,
                    login_hint: None,
                },
            );
            url::Url::parse(&url).unwrap().path().to_owned()
        };
        let config = config("https://app.example.com", None);
        // Unset: sign-in's tenant, so a single-tenant app never widens.
        let deps = deps_with(&config, KEY, &settings(serde_json::json!({}))).unwrap();
        assert_eq!(path(&deps, false), "/organizations/oauth2/v2.0/authorize");
        assert_eq!(path(&deps, true), "/organizations/oauth2/v2.0/authorize");
        let deps = deps_with(
            &config,
            KEY,
            &settings(serde_json::json!({ "microsoft": { "tenant": "common" } })),
        )
        .unwrap();
        assert_eq!(path(&deps, false), "/organizations/oauth2/v2.0/authorize");
        assert_eq!(path(&deps, true), "/common/oauth2/v2.0/authorize");
        let deps = deps_with(
            &config,
            KEY,
            &settings(serde_json::json!({ "microsoft": { "tenant": "consumers" } })),
        )
        .unwrap();
        assert_eq!(path(&deps, true), "/consumers/oauth2/v2.0/authorize");
        // An invalid one never stops identity: mail round trips stay on
        // sign-in's client (the connectors module refuses it while
        // Microsoft mail is on).
        for stray in [
            serde_json::json!({ "microsoft": { "tenant": "not a tenant" } }),
            serde_json::json!({ "microsoft": { "tenant": 7 } }),
        ] {
            let deps = deps_with(&config, KEY, &settings(stray)).unwrap();
            assert_eq!(path(&deps, true), "/organizations/oauth2/v2.0/authorize");
        }
    }

    #[test]
    fn microsoft_and_zoho_take_a_redirect_path_too() {
        let config = config("http://localhost:8080", None);
        let rails = deps_with(
            &config,
            KEY,
            &serde_json::json!({
                "microsoft": { "client_id": "m", "client_secret": "s", "redirect_path": "/oauth/microsoft/callback" },
                "zoho": { "client_id": "z", "client_secret": "s", "redirect_path": "/oauth/zoho/callback" },
            }),
        )
        .unwrap();
        let issuer = rails.issuer.unwrap();
        let uris: Vec<&str> = issuer
            .upstreams
            .iter()
            .map(Upstream::redirect_uri)
            .collect();
        assert_eq!(
            uris,
            [
                "http://localhost:8080/oauth/microsoft/callback",
                "http://localhost:8080/oauth/zoho/callback"
            ]
        );
        let err = deps_with(
            &config,
            KEY,
            &serde_json::json!({ "zoho": { "client_id": "z", "client_secret": "s", "redirect_path": "//evil.example.com" } }),
        )
        .unwrap_err();
        assert!(err.contains("CAMPBOOKS_ZOHO__REDIRECT_PATH"), "{err}");
    }

    #[test]
    fn zoho_accounts_server_is_validated_at_load() {
        let config = config("http://localhost:8080", None);
        let zoho = |server: &str| {
            deps_with(
                &config,
                KEY,
                &serde_json::json!({ "zoho": { "client_id": "z", "client_secret": "s", "accounts_server": server } }),
            )
        };
        assert!(zoho("https://accounts.zoho.eu").is_ok());
        assert!(zoho("").is_ok(), "blank means the default");
        for bad in [
            "https://accounts.example.com",
            "http://accounts.zoho.eu",
            "https://accounts.zoho.eu/oauth",
        ] {
            let err = zoho(bad).unwrap_err();
            assert!(err.contains("CAMPBOOKS_ZOHO__ACCOUNTS_SERVER"), "{err}");
        }
    }

    #[test]
    fn the_google_redirect_path_defaults_and_is_validated_at_load() {
        let config = config("https://app.example.com", None);
        let redirect = |path: serde_json::Value| {
            deps(
                &config,
                KEY,
                &serde_json::json!({ "client_id": "g", "client_secret": "s", "redirect_path": path }),
            )
            .map(|deps| deps.issuer.unwrap().upstreams[0].redirect_uri().to_owned())
        };
        assert_eq!(
            redirect(serde_json::Value::Null).unwrap(),
            "https://app.example.com/auth/callback/google"
        );
        assert_eq!(
            redirect(serde_json::json!("")).unwrap(),
            "https://app.example.com/auth/callback/google"
        );
        assert_eq!(
            redirect(serde_json::json!("/oauth/gmail/callback")).unwrap(),
            "https://app.example.com/oauth/gmail/callback"
        );
        for bad in [
            "oauth/gmail/callback",
            "https://evil.example.com/cb",
            "//evil.example.com/cb",
            "/cb?x=1",
            "/cb#frag",
            "/a/../cb",
            "/a b",
            "/a\\b",
        ] {
            let err = redirect(serde_json::json!(bad)).unwrap_err();
            assert!(
                err.contains("CAMPBOOKS_GOOGLE__REDIRECT_PATH"),
                "{bad}: {err}"
            );
        }
    }

    #[test]
    fn plain_http_is_for_development_only() {
        let mut production = config("http://app.example.com", None);
        production.env = Environment::Production;
        let err = deps(&production, KEY, &serde_json::json!({})).unwrap_err();
        assert!(err.contains("https"), "{err}");
        production.public_url = "https://app.example.com".to_owned();
        assert!(
            deps(&production, KEY, &serde_json::json!({}))
                .unwrap()
                .issuer
                .is_some()
        );
        // Another identity provider: this check is not ours to make.
        let mut outside = config("http://app.example.com", Some("http://auth.example.com/"));
        outside.env = Environment::Production;
        assert!(
            deps(&outside, KEY, &serde_json::json!({}))
                .unwrap()
                .issuer
                .is_none()
        );
    }

    #[test]
    fn self_registration_is_off_unless_turned_on() {
        let config = config("https://app.example.com", None);
        let off = deps(&config, KEY, &serde_json::json!({})).unwrap();
        let issuer = off.issuer.unwrap();
        assert!(!issuer.clients.dynamic_registration());
        assert!(!issuer.clients.metadata_documents());
        let on = Deps::from_figment(
            &Figment::from(Serialized::defaults(serde_json::json!({
                "oauth": { "dynamic_registration": "on", "client_metadata_documents": "ON" }
            }))),
            &config,
            KEY,
            &[],
            Arc::new(SystemClock),
        )
        .unwrap()
        .issuer
        .unwrap();
        assert!(on.clients.dynamic_registration());
        assert!(on.clients.metadata_documents());
        let bad = Deps::from_figment(
            &Figment::from(Serialized::defaults(serde_json::json!({
                "oauth": { "dynamic_registration": "maybe" }
            }))),
            &config,
            KEY,
            &[],
            Arc::new(SystemClock),
        )
        .unwrap_err();
        assert!(bad.contains("CAMPBOOKS_OAUTH__"), "{bad}");
    }

    #[test]
    fn the_public_url_must_be_an_origin() {
        let err = deps(
            &config("https://app.example.com/app", None),
            KEY,
            &serde_json::json!({}),
        )
        .unwrap_err();
        assert!(err.contains("CAMPBOOKS_PUBLIC_URL"), "{err}");
    }
}
