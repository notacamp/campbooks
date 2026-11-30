## Why

Claude Code could not connect to the MCP server (campbooks-cloud#426):
signing in ended with `invalid_scope`. Claude Code identifies itself by its
Client ID Metadata Document, which names no scope, so Campbooks lets it read
only. MCP clients then ask for every scope the MCP server's metadata lists,
which named every scope a third party may hold, writes included. Asking for
more than it may have refuses the whole authorization, so no agent that
names no scope could ever sign in.

## What Changes

- For a token for the MCP server, an agent that described itself
  (dynamically registered, or by its metadata document) may ask for any of
  the MCP scopes, whatever it named. The consent screen still lists each
  scope, and the person allows the agent in one workspace as before.
- For the API nothing changes: such an agent gets only the scopes it named.
- The MCP server's protected-resource metadata lists only the OIDC scopes
  and the MCP scopes (what its tools need), so a client that asks for every
  listed scope asks for what an agent may hold.

## Impact

- `crates/modules/identity`: `Client::may_ask_for_mcp`, `/oauth2/authorize`
  scope check, MCP resource metadata.
- Spec: `identity-authorization-server` (resource indicators requirement).
