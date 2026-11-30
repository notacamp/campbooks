## MODIFIED Requirements

### Requirement: Authorization code with PKCE
`/oauth2/authorize` SHALL accept only `response_type=code` with an S256
`code_challenge`, and only scopes the client may ask for: the OIDC scopes,
for the web and native clients every scope of the catalogue, for
`campbooks-cli` and any other client only scopes a third party may hold
(for another client, the ones it registered), never an `identity:*` scope,
`workspaces:write`, `workspaces:admin` or `admin:access`. It SHALL
match `redirect_uri` exactly against the client's registered values, except
that a loopback redirect matches on any port (RFC 8252 §7.3). For an unknown
client or an unregistered redirect it SHALL answer 400 and never redirect.
Every other error, and every code, SHALL go back to the client's redirect
URI with `state` and `iss`. A browser already signed in to the issuer SHALL
get a code at once for the web client, or go through the consent rules
below for any other client, unless the client sends `prompt=login` or a
`max_age` it exceeds; with `prompt=none` and no session the client SHALL get
`error=login_required`, and with consent to ask `error=consent_required`.
Codes SHALL be single-use and expire after 60 seconds; redeeming one again
SHALL fail and revoke every token issued from it.

#### Scenario: Plain PKCE refused
- **WHEN** a client sends `code_challenge_method=plain`
- **THEN** the browser is redirected back with `error=invalid_request`, `state` and `iss`, and no code

#### Scenario: Unregistered redirect
- **WHEN** a request names a `redirect_uri` the client did not register
- **THEN** the response is 400 with `code` = `invalid_redirect_uri` and no `Location`

#### Scenario: Code replay
- **WHEN** a code is redeemed a second time
- **THEN** the token request fails with `invalid_grant` and the refresh token issued at the first redemption stops working

#### Scenario: A third party asks for an identity scope
- **WHEN** a dynamically registered client asks for `identity:write`
- **THEN** the browser is redirected back with `error=invalid_scope`

#### Scenario: The CLI asks for an identity scope
- **WHEN** `campbooks-cli` asks for `identity:read` or `admin:access`
- **THEN** the browser goes back to its loopback redirect with `error=invalid_scope`, and no consent screen is shown

### Requirement: First-party clients, the native one always asked
The web client `campbooks-web` (confidential, its secret derived from the
instance secret key), the native client `campbooks-native` (public,
PKCE, redirects `http://127.0.0.1:<any port>/callback`,
`http://[::1]:<any port>/callback` and
`com.notacamp.campbooks:/oauth/callback`) and the terminal client
`campbooks-cli` (named "Campbooks CLI"; public, PKCE, redirects
`http://127.0.0.1:<any port>/callback` and `http://[::1]:<any port>/callback`
only; its scopes capped at the ones a third party may hold; refresh tokens
lasting 30 days unused and 90 days at most) SHALL exist on every install
with no provisioning step. The web client SHALL get no consent screen. The
native and CLI clients SHALL get a code only after the person allows them
on the consent screen, for every authorization: their consent SHALL never
be remembered, because any process on a device can listen on a loopback
port or claim a custom scheme (RFC 8252 §8.6). Their tokens SHALL carry no
`workspace_id`, and they SHALL show as verified, Campbooks' own.

#### Scenario: The native client asks every time
- **WHEN** a signed-in browser is sent to `/oauth2/authorize` for `campbooks-native` with a loopback redirect, twice
- **THEN** both times the browser goes to `/consent?request=`, and no code reaches the redirect until the person presses Allow

#### Scenario: The native client's token
- **WHEN** the person allows the native client and it redeems the code with its PKCE verifier and no secret
- **THEN** it gets an access token whose `aud` is the API's resource URI and that carries no `workspace_id`, and a refresh token

#### Scenario: The CLI's token
- **WHEN** the person allows `campbooks-cli` through a loopback redirect on any port and it redeems the code with its PKCE verifier
- **THEN** it gets an access token whose `aud` is the API's resource URI, with no `workspace_id`, and a refresh token; the consent screen named "Campbooks CLI" as verified

#### Scenario: The CLI never registers an https redirect
- **WHEN** `campbooks-cli` asks to be redirected to an `https` URI or the native custom scheme
- **THEN** the issuer answers 400 and does not redirect
