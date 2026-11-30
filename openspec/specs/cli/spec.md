# cli Specification

## Purpose
The `campbooks` command line (`crates/cli`): a person signs in from the
terminal through the instance's normal browser sign-in, as the first-party
public client `campbooks-cli`, then reads and acts on their workspaces
through the public API. It is an API client like the app. It depends on no
other Campbooks crate, and the token it holds only ever reaches its own
instance.

## Requirements

### Requirement: Terminal sign-in through the browser
`campbooks login [--instance URL]` SHALL sign the person in through the
instance's normal browser sign-in and consent, as the first-party public
client `campbooks-cli`. It SHALL use the authorization code flow with an
S256 PKCE challenge, a random `state` and `nonce`, the `resource` the
instance's protected-resource metadata names, and a redirect to
`http://127.0.0.1:<ephemeral port>/callback` on a listener bound to loopback
only. It SHALL find every endpoint from the instance's
`/.well-known/oauth-authorization-server` metadata. It SHALL open the
default browser, or print the URL with `--no-browser` or when no browser
opens. The listener SHALL answer only `GET /callback`, SHALL accept a
callback only when `state` matches and `iss` is the discovered issuer, SHALL
show the browser a self-contained page in the person's locale, and SHALL
give up after five minutes. Without `--scope` the CLI SHALL ask only for
`openid email profile offline_access workspaces:read conversations:read
attention:read tasks:read schedule:read`.

#### Scenario: Signing in
- **WHEN** a person runs `campbooks login --instance https://app.example.com`, signs in and presses Allow
- **THEN** the browser shows "You're signed in" and the terminal says which account and workspace it is signed in to

#### Scenario: Denying
- **WHEN** the person presses Deny on the consent screen
- **THEN** the browser shows the sign-in was cancelled, the terminal says so, nothing is stored, and the CLI exits 3

#### Scenario: A forged callback
- **WHEN** a request reaches the listener with another `state`, or an `iss` that is not the issuer
- **THEN** it is refused, and the CLI keeps waiting for the real one

#### Scenario: No browser
- **WHEN** a person runs `campbooks login --no-browser`
- **THEN** the CLI prints the authorize URL and waits for the callback on the same machine

### Requirement: Tokens stay on the machine and are refreshed
The CLI SHALL keep the refresh token in the macOS keychain, or, on other
systems, in a credentials file only its owner can read (created `0600`;
a file others can read SHALL be refused). It SHALL keep the profile
(instance, endpoints, account, scopes, default workspace) apart from
secrets, keep access tokens in memory only, and save a rotated refresh token
before using the new access token. It SHALL never print a token, except
that `campbooks token` prints a fresh access token. When a refresh answers
`invalid_grant`, it SHALL delete the stored token, tell the person to sign
in again, and exit 3. When `CAMPBOOKS_TOKEN` is set, it SHALL use that as the
access token and store nothing. `campbooks logout` SHALL revoke the refresh
token at the instance's revocation endpoint and delete what it stored,
saying so if revocation failed.

#### Scenario: Revoked in connected apps
- **WHEN** the person revokes "Campbooks CLI" in the app's connected apps and runs any CLI command
- **THEN** the CLI says the sign-in ended, removes the stored token and exits 3

#### Scenario: A readable credentials file
- **WHEN** the credentials file can be read by the group or others
- **THEN** the CLI refuses to use it and says how to fix it

#### Scenario: Logout
- **WHEN** a signed-in person runs `campbooks logout`
- **THEN** the refresh token is revoked at the instance, and the next command says they are not signed in

### Requirement: Account and workspace commands
`campbooks whoami` SHALL print the instance, the account (from the ID
token's claims), the granted scopes and the selected workspace.
`campbooks workspaces` SHALL list the person's workspaces, and
`campbooks workspaces use <id|name>` SHALL make one the default. Every
command SHALL take `--workspace <id|name>`, then `CAMPBOOKS_WORKSPACE`, then
the profile's default. When the person has several workspaces, login SHALL
pick the first one listed and say how to change it.

#### Scenario: Choosing a workspace
- **WHEN** a person with workspaces Home and Work runs `campbooks workspaces use Work`
- **THEN** later commands act in Work unless `--workspace` says otherwise

### Requirement: Raw API calls that keep the token on its instance
`campbooks api <METHOD> <PATH>` SHALL call the signed-in instance's API with
the bearer token and print the JSON answer. It SHALL accept only a path that
begins with `/api/`, never an absolute URL. It SHALL replace
`{workspace_id}` and `{ws}` with the selected workspace, and SHALL never
follow an HTTP redirect. `-f key=value` (typed), `-f key:=<json>` and
`--input FILE|-` SHALL build the body, or the query string for a GET. A
non-2xx answer SHALL print the problem's title, detail and code to stderr
and exit 1.

#### Scenario: Reading the inbox
- **WHEN** a signed-in person runs `campbooks api GET '/api/v1/w/{ws}/conversations' -f limit=5`
- **THEN** the CLI prints the first five conversations of the selected workspace as JSON

#### Scenario: Another host
- **WHEN** a person runs `campbooks api GET https://evil.example/steal`
- **THEN** the CLI refuses with a usage error (exit 2) and sends nothing

#### Scenario: A redirect
- **WHEN** the instance answers a call with a 302 to another host
- **THEN** the CLI does not follow it, and reports the 302

### Requirement: Machine and human output in four languages
Every command SHALL take `--json` and then print stable, untranslated JSON
to stdout. Every message a person reads SHALL exist in `en`, `pt-PT`,
`es-ES` and `fr`. The locale SHALL come from `--locale`, `CAMPBOOKS_LOCALE`,
`LC_ALL`, `LC_MESSAGES` or `LANG`, falling back to `en`, and SHALL be sent
as `Accept-Language`. Exit codes SHALL be 0 ok, 1 API error, 2 usage, 3 not
signed in or sign-in ended, 4 network.

#### Scenario: A Portuguese terminal
- **WHEN** `LANG=pt_PT.UTF-8` and the person is not signed in
- **THEN** the CLI says, in European Portuguese, to run `campbooks login`, and exits 3
