## Context

The in-process issuer (ADR 0014) is the instance's OAuth 2.1 authorization
server. Every access token it mints carries `aud` = the grant's resource,
which until now could only be the API's, `<origin>/api`
(`identity.authorization_codes.resource`, `identity.refresh_families.resource`;
a NULL legacy row means the API). The API's verifier accepts that one
audience. MCP clients send their server's URI as `resource` in both requests
and expect a token for it.

## Decisions

### 1. A second resource, not a set of arbitrary resources

`Issuer` gets `mcp_resource` = `<origin>/mcp` next to `resource` =
`<origin>/api`, and `Issuer::accepts_resource` says whether a `resource` is
one of the two. There is no list to configure and no other origin: what the
issuer can mint for is fixed by the code, so a misconfiguration cannot widen
it.

### 2. Exact match

`resource` is compared byte for byte with the two identifiers. No
normalisation, no trailing-slash or case leniency, no prefix match:
`<origin>/mcp/`, `<origin>`, `<origin>/mcp?x` and another origin's `/mcp` are
all `invalid_target`. Real clients send the URI the protected-resource
metadata gives them, which is exactly ours.

### 3. The API stays the default

An authorization or `client_credentials` request that names no resource is
for the API, as today, so every existing client (the web BFF, the native
app, the CLI, registered apps) is unchanged. A code or refresh exchange that
names none keeps its grant's resource.

### 4. A grant is pinned to its resource

The resource is chosen at `/oauth2/authorize` and stored on the code; the
refresh family copies it. At `/oauth2/token`:

- `authorization_code`: a `resource` that differs from the code's is
  `invalid_target` (RFC 8707 §2.2). It is checked after every other check of
  the code (unknown, spent, another client or redirect, PKCE), so only the
  code's own client learns anything, and the transaction is rolled back: the
  code is not spent and no family is created.
- `refresh_token`: a `resource` that differs from the family's is
  `invalid_target`, checked after reuse detection and the family's validity
  (so a rotated token presented again still revokes its family, as before),
  and rolled back: nothing is rotated.
- Naming no resource at either step keeps the grant's.
- `client_credentials`: the token is for the form's `resource` (either one)
  or the API's.

So no exchange ever turns a grant for one resource into a token for the
other. A client that wants both asks for each in its own authorization.

A code redeemed with the wrong resource stays unspent, and that is
accepted: only the code's own authenticated client gets that far, after its
redirect URI and PKCE verifier matched, so no one else can learn from it or
use it; the code still expires within its minute and can be redeemed once.
Burning it would only make a client's typo cost the person a new sign-in.

Consent is not per resource. A person allows a client, for a set of scopes,
in a workspace; that client may then ask for the API or the MCP server with
those scopes. Both resources reach the same data with the same scopes, so a
second consent would ask the same question twice. If the MCP server ever
gives a scope more power than the API does, consent becomes per resource.

### 5. A separate audience per resource, so no token passthrough

The MCP spec forbids the MCP server to accept a token issued for another
resource, and forbids passing a client's token on to another service. We
could have kept every token's audience `<origin>/api` and let the MCP server
accept that, but MCP clients send `resource=<origin>/mcp` and validate that
the server they talk to is the token's audience, and an `/api` token reaching
the MCP server (or an `/mcp` token reaching the API) would be exactly the
passthrough the spec rules out. So each resource has its own audience:

- The API's verifier stays single-audience (`<origin>/api`); an `/mcp` token
  there is 401 `invalid_token`.
- `TokenVerifier::for_audience` makes a copy of a verifier for another
  audience: the same issuer, signing keys and key cache, strict `typ`, leeway
  and revocation (suspension, sign out everywhere, a revoked consent or
  family stop an MCP token too). The copy accepts its audience only. The MCP
  server (next slice) verifies with it. The server wiring does not change in
  this slice.

### 6. Discovery

`GET /.well-known/oauth-protected-resource/mcp`
(`identity.protected_resource_metadata_mcp`, public, `security(())`,
`x-campbooks` query with access `identity.discovery` read) answers the same
document as the API's with `resource` = `<origin>/mcp` and `resource_name` =
`Campbooks MCP`: the issuer, the scopes a third party may hold, and
`bearer_methods_supported` = `header`. `mcp_resource_metadata_url` gives its
URL for the MCP server's `WWW-Authenticate` challenge (next slice). The root
`/.well-known/oauth-protected-resource` stays the API's.

### Scopes

The new operation is public (`security(())`). The token endpoint and the
authorization endpoint are public protocol endpoints, as before. An MCP token
carries the scopes the person consented to, never more than a third party
may hold, whoever the client is: Campbooks' own apps (native, the CLI, the
web) may hold `identity:*`, `workspaces:write`, `workspaces:admin` and
`admin:access` for the API, but asking for one with `resource=<origin>/mcp`
is `invalid_scope` at `/oauth2/authorize` and at `client_credentials` (the
OIDC scopes stay allowed). The ceiling is the one third parties already
have (`third_party_may_hold`), not a second list. Which scopes the MCP
server requires per tool is the next slice's.

### Data, events, AI

- Data: no new table or column; `identity.authorization_codes.resource` and
  `identity.refresh_families.resource` (schema `identity`) already hold the
  resource per grant.
- Events: none published or consumed.
- AI: none.

### Tracked events

`identity.tokens_issued` v1 gains an optional `resource`
(`identity.token_resource`: `api` or `mcp`, never the URL), an additive
change: events from before it have none. Coverage: one row, `operation
identity.protected_resource_metadata_mcp`, exempt (a public read that
changes nothing). `identity.token` keeps its row: minting for the MCP server
tracks `identity.tokens_issued` as for the API.

## Risks

- An MCP client that sends a resource with a trailing slash is refused. That
  is deliberate (exact match); the metadata gives the exact URI.
- `/mcp` has no route yet; the reverse proxy forwards it when the next slice
  adds one.
