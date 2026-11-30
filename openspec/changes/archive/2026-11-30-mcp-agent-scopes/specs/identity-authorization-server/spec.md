## MODIFIED Requirements

### Requirement: Resource indicators and protected-resource metadata
The issuer SHALL mint tokens for two resources: the API's, `<public
origin>/api`, and the MCP server's, `<public origin>/mcp`. A `resource` at
`/oauth2/authorize` or `/oauth2/token` SHALL equal one of them exactly (no
normalisation, no trailing slash, no other origin), or be refused with
`invalid_target`. An authorization or `client_credentials` request that
names none SHALL be for the API; a code or refresh exchange that names none
SHALL keep its grant's resource. A code SHALL be for the resource it was
authorized for, and its refresh tokens for the same one: naming the other
resource when redeeming the code or refreshing SHALL be refused with
`invalid_target` and SHALL spend or rotate nothing. `client_credentials`
SHALL mint for the resource the request names, or the API's. A token for the
MCP server SHALL carry only scopes a third party may hold (and the OIDC
scopes), whoever the client is: asking for another SHALL be refused with
`invalid_scope`. An agent that described itself (registered, or by its
metadata document) MAY ask a token for the MCP server for any of the MCP
scopes (the kernel's allowlist the MCP tools are built from) besides the
scopes it named, since a metadata document rarely names Campbooks' scopes;
the consent screen SHALL still list each scope asked for, and for the API it
SHALL get only the scopes it named. Every access token's `aud` SHALL be its one resource, and a
token for one resource SHALL be refused by the other. The issuer SHALL serve RFC 9728
metadata for the API at `/.well-known/oauth-protected-resource/api` and
`/.well-known/oauth-protected-resource`, and for the MCP server at
`/.well-known/oauth-protected-resource/mcp` (`resource`,
`authorization_servers`, the OIDC scopes and the MCP scopes,
`bearer_methods_supported`), and every Bearer challenge of the API (401, and
403 `insufficient_scope`) SHALL carry
`resource_metadata="<origin>/.well-known/oauth-protected-resource/api"`.

#### Scenario: An agent finds the issuer
- **WHEN** an agent calls the API without a token
- **THEN** the 401 says `Bearer resource_metadata="<origin>/.well-known/oauth-protected-resource/api"`, and that document names the issuer

#### Scenario: Another resource
- **WHEN** a client asks for a token for `https://other.example.com/api`
- **THEN** the answer is `invalid_target`

#### Scenario: An MCP agent finds the issuer
- **WHEN** an agent reads `/.well-known/oauth-protected-resource/mcp`
- **THEN** the document's `resource` is `<origin>/mcp` and it names the issuer

#### Scenario: A token for the MCP server
- **WHEN** an agent authorizes with `resource=<origin>/mcp` and redeems the code with the same resource
- **THEN** the access token's `aud` is `<origin>/mcp`, and the API answers 401 to it

#### Scenario: A grant stays for its resource
- **WHEN** a code authorized for `<origin>/mcp` is redeemed, or its refresh token refreshed, with `resource=<origin>/api`
- **THEN** the answer is `invalid_target`, the code or refresh token still works for `<origin>/mcp`, and a refresh with no resource gives a token for `<origin>/mcp`

#### Scenario: Another origin's MCP server
- **WHEN** a client asks for a token for `https://other.example.com/mcp`, or for `<origin>/mcp/`
- **THEN** the answer is `invalid_target`

#### Scenario: An MCP token never carries identity or admin scopes
- **WHEN** Campbooks' own app (or any client) asks for `resource=<origin>/mcp` with an `identity:*` scope, `workspaces:write`, `workspaces:admin` or `admin:access`
- **THEN** the answer is `invalid_scope`, and the same request with only scopes a third party may hold is allowed

#### Scenario: A workspace's client for the MCP server
- **WHEN** a workspace's confidential client asks with `client_credentials` and `resource=<origin>/mcp`
- **THEN** the access token's `aud` is `<origin>/mcp`

#### Scenario: An agent that named no scope connects to the MCP server
- **WHEN** an agent whose metadata names no scope (such as Claude Code's metadata document) asks with `resource=<origin>/mcp` for every scope the MCP server's metadata lists
- **THEN** it reaches the consent screen, and once allowed its token's `aud` is `<origin>/mcp` and its `scope` is every scope it asked for

#### Scenario: The same agent for the API
- **WHEN** that agent asks for the same scopes without a resource (the API's)
- **THEN** the answer is `invalid_scope`: for the API it reads only

#### Scenario: What no MCP tool needs
- **WHEN** that agent asks with `resource=<origin>/mcp` for a scope outside the MCP scopes, such as `assistant:write`
- **THEN** the answer is `invalid_scope`, and the MCP server's metadata does not list it
