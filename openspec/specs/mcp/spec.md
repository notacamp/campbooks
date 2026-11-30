# mcp Specification

## Purpose
The MCP server (campbooks-cloud#426): AI agents a person connected call the
operations of the catalogue that opt MCP in, as tools, at `<origin>/mcp`,
over a stateless, JSON-only Streamable HTTP transport, in the one workspace
the person allowed them in.

## Requirements

### Requirement: The MCP server is served at the MCP resource
Where the in-process issuer serves the instance, the server SHALL serve the
MCP server at `<origin>/mcp`, the resource the issuer mints MCP tokens for,
unless `CAMPBOOKS_MCP__ENABLED` is `off`, `false`, `0` or `no` (default on; any
other value means on and never stops the server). Without the in-process
issuer, or switched off, `/mcp` SHALL not be served. Switched off, the
issuer SHALL mint nothing for `<origin>/mcp`: `resource=<origin>/mcp` SHALL be
`invalid_target` at `/oauth2/authorize` and `/oauth2/token`, and so SHALL be
redeeming a code or refreshing a token granted for it before, whether or not
the request names the resource; and
`/.well-known/oauth-protected-resource/mcp` SHALL be 404.

#### Scenario: No in-process issuer
- **WHEN** the instance signs people in with an outside identity provider and a client POSTs to `/mcp`
- **THEN** the answer is 404, as for any unknown path

#### Scenario: Switched off
- **WHEN** `CAMPBOOKS_MCP__ENABLED=off` and a client POSTs to `/mcp`
- **THEN** the answer is 404

#### Scenario: Switched off after tokens were granted
- **WHEN** the MCP server is switched off and an agent refreshes a token it got for `<origin>/mcp`, redeems a code for it, or asks anew
- **THEN** each answer is `invalid_target`, the MCP metadata is 404, and the API's is unchanged

### Requirement: Streamable HTTP, stateless and JSON only
`POST /mcp` SHALL carry one JSON-RPC 2.0 message and SHALL answer a request
with `Content-Type: application/json`, never an event stream, and no
`Mcp-Session-Id`, and every answer SHALL carry `Cache-Control: no-store`. A
batch SHALL be refused with `-32600`, a body that is not JSON with `-32700`
(both 400), params that are not an object with `-32602` naming the
request's id, a body over 1 MiB with 413, a body that cannot be read with
400. A notification or a client's response SHALL be answered 202 with no
body. `GET`, `DELETE` and every other method SHALL be 405 with
`Allow: POST`. A request with an `Origin` header that is not the instance's
public origin (by scheme, host in any case and port, a default port spelt
or not; one that does not parse, `null` included, is another) SHALL be 403;
one without `Origin` SHALL be allowed. An `MCP-Protocol-Version` header
naming a version other than `2025-11-25` or `2025-06-18` SHALL be 400
(`2025-03-26` requires batches). Every message but a tool call SHALL count
as one of the agent's reads, in the per-(person, agent) read budget its tool
calls count in: over it, 429 `rate_limited` with `Retry-After`.

#### Scenario: A page on another site
- **WHEN** a browser page on `https://evil.example.com` POSTs to `/mcp` with a valid token
- **THEN** the answer is 403 and nothing runs

#### Scenario: A batch
- **WHEN** an agent POSTs a JSON array of two requests
- **THEN** the answer is 400 with JSON-RPC error `-32600`

#### Scenario: A chatty agent
- **WHEN** an agent sends more `ping` and `tools/list` requests than its read limit allows
- **THEN** the next is 429 `rate_limited` with `Retry-After`

#### Scenario: The agent opens a stream
- **WHEN** an agent sends `GET /mcp`
- **THEN** the answer is 405 with `Allow: POST`

### Requirement: Every request carries a token for the MCP server
Every POST, `initialize` included, SHALL carry `Authorization: Bearer` with an
access token whose audience is `<origin>/mcp`, verified with every check of
the API's verifier, revocation included. Without one, or with a token for
another audience, the answer SHALL be 401 with
`WWW-Authenticate: Bearer resource_metadata="<origin>/.well-known/oauth-protected-resource/mcp"`.
The caller SHALL act in exactly one workspace: a person's token bound to the
workspace they allowed the agent in, or a workspace's own client; any other
token SHALL be 403.

#### Scenario: An API token
- **WHEN** an agent POSTs to `/mcp` with a valid token whose audience is `<origin>/api`
- **THEN** the answer is 401 naming the MCP server's metadata

#### Scenario: A revoked consent
- **WHEN** the person revokes the agent in their connected apps and the agent calls `tools/list` with its earlier token
- **THEN** the answer is 401

### Requirement: Methods
The server SHALL answer `initialize` with the client's protocol version when
it speaks it and else its newest, `capabilities.tools.listChanged: false`,
`serverInfo` (`campbooks`, its version) and short instructions; `ping` with
an empty result; `tools/list` with every tool the token's scopes allow, in
one page; and `tools/call`. Any other method SHALL be `-32601`.

#### Scenario: Version negotiation
- **WHEN** an agent initializes with `protocolVersion` `2025-06-18`
- **THEN** the result's `protocolVersion` is `2025-06-18`, and for an unknown version it is `2025-11-25`

### Requirement: Tools are the catalogue's MCP operations
The tools SHALL be generated from the operation catalogue: one per
operation with `x-campbooks.mcp: true`, named by its `operationId` with `.`
as `_` (at most 64 of `a-z`, `A-Z`, `0-9`, `_`, `-`, unique), titled by its
summary, described by its summary and description and whether it reads only
or changes data (and with which tool to undo it), with annotations
`readOnlyHint` and `idempotentHint` true only for reads, `destructiveHint` true
for a change that is an HTTP DELETE or whose verb deletes, trashes, removes or
discards, and `openWorldHint` false. Its input schema SHALL be one JSON object, with
`additionalProperties: false`, of the operation's path parameters but the
workspace (required), its query parameters (required as declared) and its
JSON body's properties (required as the body declares), every referenced
component copied into `$defs`, OpenAPI's `example` keyword left out. A
token SHALL see and call only the tools
whose scopes it holds, and never a tool requiring a scope outside the MCP
scopes (the kernel's allowlist: `identity:*`, `workspaces:write`,
`admin:access`, `connectors:write` and any later scope are outside it) or
requiring none, whatever it holds.

#### Scenario: Listing with some scopes
- **WHEN** an agent holding `conversations:read`, `conversations:write`, `tasks:read` and `tasks:write` lists its tools
- **THEN** the list has `conversations_list` and `tasks_create`, and has neither `conversations_send_draft`, `workspaces_delete` nor `conversations_create_draft` (which needs `conversations:send`)

#### Scenario: Every MCP operation is a tool
- **WHEN** tools are built from the committed OpenAPI document
- **THEN** every operation with `x-campbooks.mcp: true` is a tool with a valid name and an input schema whose references all resolve inside it

### Requirement: Calling a tool runs its operation for the agent
`tools/call` SHALL invoke the tool's operation as an MCP agent for the
token's principal in its one workspace, with a fresh idempotency key for a
change and never as confirmed, so the operation's scope, membership,
resource and own-request checks apply as over the API and the person's
own-request steps (sending mail, saying yes to a rule) stay theirs. An
unknown tool, or one whose scope the token lacks, SHALL be `-32602`. An
argument the tool does not take SHALL be a tool error. A success SHALL
answer the body as JSON text, as `structuredContent` when it is an object,
and for a change `_meta["campbooks/undo"]` naming the undo tool and a text
saying to call it, its input schema saying what it needs, the ids coming
from the result. A read answering no data (an empty or unreadable body)
SHALL be a tool error. Two identical calls of a change SHALL make two
changes (each call has its own idempotency key). A problem SHALL answer `isError: true` with its title,
detail, code and status and nothing internal; a 404 SHALL stay a 404. A
result over 256 KiB SHALL be a tool error asking to narrow the query. Each
call SHALL write one log line with the tool, the agent, the workspace, the
status and the duration, never its arguments or result.

#### Scenario: A task and its undo
- **WHEN** an agent calls `tasks_create` with a title, then `tasks_not_needed` with the new task's id and revision
- **THEN** the first result names `tasks_not_needed` in `_meta["campbooks/undo"]`, and the task ends not needed, as the person sees it

#### Scenario: Another workspace's record
- **WHEN** an agent allowed in Home calls `tasks_get` with the id of a task in Work
- **THEN** the result is an error saying 404, as for a task that does not exist

#### Scenario: A guard of the operation
- **WHEN** an agent calls `conversations_delete_draft` on a draft the person wrote
- **THEN** the result is an error naming 409 and `draft_not_the_agents`, and the draft stays; a draft the agent made with `conversations_create_draft` is discarded

#### Scenario: Naming a workspace
- **WHEN** an agent calls `tasks_list` with a `workspace_id` argument
- **THEN** the result is an error: the workspace is the token's
