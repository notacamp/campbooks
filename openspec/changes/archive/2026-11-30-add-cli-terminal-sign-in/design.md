## Context

The issuer (identity module, ADR 0014) already serves `campbooks-native`: a
public client using code + PKCE with loopback redirects on any port, the
consent screen every time, and tokens with no `workspace_id`. A CLI fits the
same mould, but it is a different app. A person should see "Campbooks CLI"
on the consent screen and under connected apps, revoke it without signing
out their desktop app, and never hand a terminal tool an account-level
scope.

## Decisions

### A first-party `campbooks-cli` client, not a reuse of `campbooks-native`
Reusing the native client would need no server change, but the consent
screen would say "Campbooks for desktop and mobile", revoking it would
revoke the desktop app too, and it would carry the full first-party ceiling
(including `identity:*` and `admin:access`). A dedicated client costs one
entry in `Clients::first_party`.

Alternatives rejected:
- **Dynamic registration or a metadata document per install.** Both are off
  by default on purpose, the app shows as "Unverified", and an unused one is
  pruned after 30 days.
- **An instance app.** That is CLI-registered by an admin and needs exact
  redirects, so an ephemeral loopback port can't be used.

The client:

| | |
|---|---|
| id | `campbooks-cli` |
| name | `Campbooks CLI` (a product name, the same in every locale, like the native client's) |
| kind | first-party (shows as verified; no workspace binding) |
| authentication | none (public, PKCE S256) |
| redirects | `http://127.0.0.1/callback`, `http://[::1]/callback`, any port (RFC 8252 §7.3); no custom scheme, no `https` |
| grants | `authorization_code`, `refresh_token` |
| allowed scopes | every catalogue scope a third party may hold (`third_party_scopes(catalogue)`), plus the OIDC scopes |
| refresh | the native lifetimes: 30 days idle, 90 days at most |
| consent | always (loopback, never remembered) |

`Client::may_ask_for` already applies `allowed_scopes` to a non-instance
client (`third_party_may_hold && in the list`), so the ceiling needs no new
branch. `Clients::first_party` takes the scope catalogue to build it.

### Sign-in flow (RFC 8252 + RFC 7636 + RFC 8707)
1. Discovery: `GET <instance>/.well-known/oauth-authorization-server` gives
   the issuer, `authorization_endpoint`, `token_endpoint` and
   `revocation_endpoint`; `GET <instance>/.well-known/oauth-protected-resource/api`
   gives the API's `resource`. Nothing is hard-coded but the two
   well-known paths.
2. The CLI binds `127.0.0.1:0` (loopback only, never `0.0.0.0`), and makes a
   32-byte random `state`, `nonce` and PKCE verifier (`aws-lc-rs`
   `SystemRandom`, base64url), with an S256 challenge.
3. It opens the authorize URL in the default browser (`open` on macOS,
   `xdg-open` on Linux, `cmd /c start` on Windows). With `--no-browser`, or
   when that fails, it prints the URL. Either way it prints "Waiting for
   you to finish in the browser…".
4. The listener answers only `GET /callback`; every other path gets a 404.
   It checks `state` in constant time and `iss` against the discovered
   issuer, then answers the browser with a tiny self-contained HTML page in
   the person's locale (signed in / cancelled / failed; no external assets,
   `Cache-Control: no-store`). It stops after one valid callback or after
   5 minutes.
5. It redeems the code at the token endpoint (`client_id=campbooks-cli`,
   `code_verifier`, `redirect_uri`, `resource`).
6. It reads the ID token's claims for display only (`sub`, `email`, `name`).
   It doesn't verify the signature: the token came straight from the token
   endpoint over TLS, and nothing is authorised on it. It checks the
   `nonce`.

### Tokens and profiles
- **Profile** (no secrets), at `<config dir>/campbooks/config.toml`
  (`dirs`-style: `~/Library/Application Support/campbooks` on macOS,
  `$XDG_CONFIG_HOME/campbooks` on Linux). It holds the instance origin, the
  issuer, the endpoints, the resource, the account `sub`/`email`/`name`,
  the granted scopes and the default workspace. One profile per instance
  origin; the last one signed in is current.
- **Refresh token**: the macOS keychain (`keyring`, `apple-native` only;
  service `campbooks-cli`, account = instance origin). Elsewhere it goes in
  `<config dir>/campbooks/credentials.json`, created `0600` (on Unix,
  checked on read: a world- or group-readable file is refused). There is
  no secret-service/D-Bus dependency.
- **Access token**: in memory only. Each run starts with a refresh; a
  rotated refresh token is saved before the access token is used.
- **`invalid_grant`** on refresh means the sign-in has ended (revoked,
  expired, or a replay was detected). The CLI says "Your sign-in to <host>
  ended. Run `campbooks login`.", removes the stored token and exits 3.
- **`CAMPBOOKS_TOKEN`**: when set, it is used as the access token, with no
  refresh and no storage (for CI and agents).
- **`logout`** revokes the refresh token at `revocation_endpoint`, then
  deletes it and the profile. It still deletes them if revocation fails,
  and says so.

### Calling the API
- The bearer token is only ever sent to the profile's instance origin.
  `campbooks api` refuses any path that isn't `/api/…` and any absolute
  URL. HTTP redirects are not followed (`reqwest` `redirect::Policy::none()`),
  so a 3xx can't carry the token elsewhere.
- `{workspace_id}` and `{ws}` in a path are replaced with the selected
  workspace: `--workspace <id|name>`, then `CAMPBOOKS_WORKSPACE`, then the
  profile's default. At login the default is the only workspace, or, with
  several, the first one listed, with a note on how to change it.
- `-f key=value` builds a JSON body (numbers and true/false/null are typed,
  `key:=json` is raw JSON), and `--input` reads a body from a file or stdin.
  With no body, the fields go in the query string of a GET.
- The response JSON is printed pretty on a TTY and compact otherwise. A
  non-2xx answer prints the problem's `title`/`detail`/`code` to stderr (or
  the whole problem with `--json`) and exits 1.
- Every request sends `User-Agent: campbooks-cli/<version>` and
  `Accept-Language: <locale>`, so problem details come back in the
  person's language.
- Exit codes: 0 ok, 1 API error, 2 usage, 3 not signed in or sign-in ended,
  4 network or instance unreachable.

### Output and i18n
- Every message a person reads is in `crates/cli/i18n/{en,pt-PT,es-ES,fr}.json`
  (the server catalogue format, so `cargo xtask i18n` checks it). A small
  loader in the crate (`include_str!`, `{{placeholder}}` substitution)
  avoids depending on `campbooks-kernel`.
- Locale order: `--locale`, `CAMPBOOKS_LOCALE`, `LC_ALL`, `LC_MESSAGES`,
  `LANG`. `pt*` maps to `pt-PT`, `es*` to `es-ES`, `fr*` to `fr`, anything
  else to `en`.
- `--json` output is stable machine output and is never translated.
- No colour when stdout isn't a TTY or `NO_COLOR` is set.

### Crate boundaries
`campbooks-cli` depends on no internal crate. It is an API client, like
the app. It reads responses as `serde_json::Value` and picks named fields
for human output. A unit test checks that each field it reads exists in
`openapi/openapi.json`'s schema, so a renamed field fails CI. That is the
CLI's version of "clients never hand-write API types".

## Data, events, scopes
No schema, table, migration or event. No new endpoint. The CLI's default
scopes: `openid email profile offline_access workspaces:read
conversations:read attention:read tasks:read schedule:read`.

## Tracked events
None added. The issuer's existing sign-in and consent events record
`client_kind`. If the tracked plan enumerates first-party client ids
(`domain/tracked.rs`), `campbooks-cli` is added there and the plan
regenerated. The CLI itself sends no telemetry.

## Risks
- **Any local process can listen on a loopback port.** Consent is always
  shown, PKCE binds the code to this CLI run, and `state` is checked.
  This is the same model as the native client (RFC 8252 §8.6).
- **A refresh token on disk on Linux and Windows.** The file is `0600` and
  checked; the macOS keychain is the default there. Keychains for other
  platforms can come later.
- **Proxies or misconfiguration** could redirect the API. The bearer token
  never follows a redirect.
