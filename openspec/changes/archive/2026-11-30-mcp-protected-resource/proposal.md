## Why

Outside AI agents (Claude Code and other MCP clients) are going to use
Campbooks through an MCP server at `<origin>/mcp` (campbooks-cloud#426). The
MCP authorization spec (2025-06-18 and 2025-11-25) makes that server an OAuth
protected resource of its own: it publishes RFC 9728 metadata, clients send
`resource=<the MCP server's URI>` (RFC 8707) in both the authorization and
the token request, and the server accepts only tokens whose audience is
itself (no token passthrough).

Today the issuer refuses every `resource` but `<origin>/api` with
`invalid_target`, so every real MCP client fails before it gets a token. This
change, the first slice of the MCP server, fixes the issuer side: it gets a
second resource, `<origin>/mcp`, with its own metadata and its own audience.
The MCP endpoint itself comes in the next slice.

Tracking: https://github.com/notacamp/campbooks-cloud/issues/426

## What Changes

- The issuer knows two resources: the API's, `<origin>/api` (still the
  default when a client names none), and the MCP server's, `<origin>/mcp`.
  Any other `resource` is still `invalid_target`, compared exactly.
- `/oauth2/authorize` accepts either; the code and the refresh tokens it
  leads to stay for the resource it was authorized for. At `/oauth2/token`,
  naming the other resource when redeeming the code or refreshing is
  `invalid_target`, and spends or rotates nothing.
- `client_credentials` mints for the resource the form names (either one),
  the API's when it names none.
- A token for the MCP server carries only scopes a third party may hold,
  even for Campbooks' own apps: `identity:*`, `workspaces:write`,
  `workspaces:admin` and `admin:access` are `invalid_scope` there.
- New public operation `GET /.well-known/oauth-protected-resource/mcp`
  (`identity.protected_resource_metadata_mcp`): the MCP server's RFC 9728
  metadata. The root document stays the API's.
- The kernel's `TokenVerifier` gains `for_audience`, a copy of a verifier
  that accepts another audience of the same issuer only (for the MCP server,
  next slice). The API keeps verifying `<origin>/api` only, so a token for
  the MCP server is refused there with 401.

## Capabilities

### Modified Capabilities

- `identity-authorization-server`: the "Resource indicators and
  protected-resource metadata" requirement names the MCP server's resource,
  its metadata, and the rule that a grant stays for its resource.
- `api-auth`: a verifier for a second resource of the same issuer.

## Impact

- Modules touched: `identity` (issuer, authorize, token, discovery) and the
  kernel's `auth` (the verifier). No new module, no cross-module dependency,
  no migration (the grant's `resource` column exists already).
- OpenAPI: one new public read operation; client types regenerated.
- Tracking plan: a Coverage row recording that the new read tracks nothing;
  `identity.tokens_issued` gains an optional `resource` (`api` / `mcp`).

## Non-goals

- The MCP endpoint itself (`/mcp`, `Caller::Mcp`, tools from the operation
  catalogue): the next slice.
- Consent-screen copy naming the resource an app asks for.
- MCP tokens from an outside identity provider: only the in-process issuer
  mints them.
- Arbitrary resources or a resource registry: there are exactly two.
