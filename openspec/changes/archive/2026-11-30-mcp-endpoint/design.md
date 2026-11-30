## Context

The operation catalogue (ADR 0013) is the one list of what Campbooks can do:
every handler's `x-campbooks` says whether it mutates, its undo, its risk and
which in-process callers (automation, the assistant) may invoke it through
`kernel::operations::invoke`, which runs the same router, extractors, scope,
membership and resource checks as an HTTP request. The previous change gave
the in-process issuer a second resource, `<origin>/mcp`, with its own
audience and metadata, and `TokenVerifier::for_audience`. Agents register
(RFC 7591 or a Client ID Metadata Document), a person allows them in one
workspace on the consent screen, and their tokens carry `workspace_id`.

## Decisions

### 1. The caller and the opt-ins

`Caller::Mcp`, the `x-campbooks.mcp` flag, its rules in `cargo xtask arch`,
the rate-limit bucket, the `agent` actor and the 62 operations that opt in
are the previous change, `mcp-tool-catalogue` (its design lists the tools).
This change serves them.

### 2. The module

`crates/modules/mcp` depends on `campbooks-kernel` only. It adds no
operation to the catalogue, declares no scope, resource, job or event and
owns no schema, so it is not a `kernel::Module`: like the issuer's protocol
routes, it is one plain `Router` (`campbooks_mcp::router(state, McpDeps)`)
that the server merges. `cargo xtask new-module` was not used: it scaffolds
a migration, scopes, a client module and an OpenSpec change for a module
with a schema and a screen, none of which this one has.

The server builds it in `router_with`, after `operations::compose`, when the
in-process issuer runs and serves it. The switch, `CAMPBOOKS_MCP__ENABLED`
(default on; off only when it plainly says `off`, `false`, `0` or `no`; read
tolerantly, never stopping the server), is read once, by the identity module
(`Issuer::mcp_served`), because the issuer must honour it too: switched off,
`resource=<origin>/mcp` is `invalid_target` at `/oauth2/authorize` and
`/oauth2/token`, redeeming a code or refreshing a token granted for it
before is `invalid_target` whether or not the request names it, and
`/.well-known/oauth-protected-resource/mcp` is 404. Nothing then mints a
token for a server that is not there. The server reads the same flag:

- `spec`: the composed OpenAPI document as JSON;
- `verifier`: `state.auth.for_audience(issuer.mcp_resource)`, derived from the
  verifier installed in the state, after `with_revocation`, so a suspended
  account, a revoked consent or refresh family stop an agent's token at
  once;
- `metadata_url`: `<origin>/.well-known/oauth-protected-resource/mcp`;
- `origin`: the issuer's public origin.

Without the issuer, `/mcp` is not mounted and falls to the 404 or the web
client. Like the providers' webhooks (`/hooks/*`), `/mcp` is not in the
OpenAPI document: it is no operation of the catalogue (nothing can invoke
it) and its protocol is MCP's; what it serves are the catalogue's own
operations. It runs inside the server's usual stack (tracking context, request
id, metrics, localized problems, the 30 s time limit, which a JSON answer
fits).

### 3. Transport: Streamable HTTP, stateless, JSON only

Hand-rolled, no SDK. `POST /mcp` carries one JSON-RPC 2.0 message, answered
as `application/json`; there is no `Mcp-Session-Id` and no SSE. In order:

1. An `Origin` header that is not the instance's origin: 403 (the
   specification's DNS-rebinding rule). Compared by scheme, host (case
   aside) and port (a default port spelt or not); one that does not parse,
   `null` included, is another. No `Origin` (native clients): allowed.
2. An `MCP-Protocol-Version` header not among `2025-11-25`, `2025-06-18`:
   400. (`2025-03-26` is left out: it requires batches.)
3. The bearer token, on every POST including `initialize`, verified for
   `<origin>/mcp` (an `/api` token is 401): 401 with
   `WWW-Authenticate: Bearer resource_metadata="<metadata url>"`.
4. The caller must act in one workspace: a person's token bound by a consent,
   or a workspace's own client. Otherwise 403.
5. A body over 1 MiB: 413; one that cannot be read: 400. Not JSON: 400
   `-32700`. A batch or not a request: 400 `-32600`; params that are not an
   object: 400 `-32602`, naming the request's id. A notification or a
   client's response: 202, no body.
6. Every message but a tool call counts as one of the agent's reads, in the
   same per-(person, agent) read bucket its tool calls count in
   (`ApiLimits::count_agent_read`): over it, 429 `rate_limited` with
   `Retry-After`, as the API answers. A tool call counts where its operation
   does.
7. `GET`, `DELETE` and the other methods: 405 `Allow: POST`.

Every answer carries `Cache-Control: no-store` (the server's `no_store`
layer lists `/mcp`): it holds people's data.

Methods: `initialize` (echoes the client's version when spoken, else the
newest; `capabilities.tools.listChanged: false`; `serverInfo`; short
`instructions`), `ping`, `tools/list` (no pagination), `tools/call`; anything
else `-32601`.

`tools/call` runs `invoke(Caller::Mcp, principal, operation, arguments)` in
the bound workspace, with a fresh random idempotency key for a change
(`crypto::random_token`, 256 bits, rather than a UUIDv4: the workspace's
`uuid` has no v4 feature), never `confirmed`. A name that is unknown, or a
tool whose scope the token lacks, is `-32602`. An argument the tool does not
take (a `workspace_id` among them) is a tool error. A success answers the
body as JSON text, as `structuredContent` when it is an object, and for a
change `_meta["campbooks/undo"]` with a second text naming the undo tool:
"Undo: call `x` (its input schema says what it needs; ids come from this
result)", true for every pair (some undos take a revision or an undo token,
not the same ids). A read whose 2xx body is empty or unreadable is a tool
error, not "Done.". Each call of a change gets its own key, so two identical
calls make two changes. A problem answers `isError: true` with its title, detail, code and status,
nothing internal; a 404 stays a 404, so another workspace's records do not
exist for the agent. A result over 256 KiB asks the agent to narrow the
query. One log line per call: tool, agent (its client id when Campbooks
minted it, else `external`), workspace, status and duration; never the
arguments or the result.

### 4. Tools from the catalogue

Built once when the router is made, from `state.operations.catalogue()` (the
invocable operations) joined with the document for schemas:

- `name` = the `operationId` with `.` as `_` (`^[a-zA-Z0-9_-]{1,64}$`, unique);
  `title` = the summary; `description` = summary, description, and "Reads
  only." or "Changes data; undo with `<tool>`." (a reversal: "it takes back
  `<tool>`");
- `inputSchema`: one object of the path parameters but the workspace
  (required), the query parameters (required as declared) and the JSON body's
  properties (required as the body says), `additionalProperties: false`, with
  every component it refers to copied into `$defs` (cycle-safe) and its
  references rewritten to `#/$defs/…`, and OpenAPI's `example` keyword left
  out (JSON Schema's is `examples`; a property named `example` stays);
- `annotations`: `readOnlyHint` = not mutating, `destructiveHint` = a change
  that is an HTTP DELETE or whose verb deletes, trashes, removes or discards
  (`conversations.delete_draft`, `trash`, `remove_rule`, `remove_label`,
  `schedule.delete_event`), `idempotentHint` = not mutating,
  `openWorldHint` false.

An operation that cannot be a tool (a body that is not a JSON object, two
inputs of one name, a header parameter, a missing component) is left out and
logged; a unit test over the committed `openapi/openapi.json` fails if any
MCP operation is left out.

### Scopes and the consent

A token sees and calls exactly the tools whose scopes it holds. A tool has
exactly the power of its operation over the API for the same scopes: the MCP
server adds no capability of its own, only a narrower set (MCP operations
only). That is what keeps one consent safe for both resources: a person who
allows an agent `tasks:write` for `/mcp` allows no more than the same scope
over the API would. The scopes a tool may need are the kernel's allowlist,
`kernel::operations::MCP_SCOPES`, one source of truth for `cargo xtask arch`
(which refuses `x-campbooks.mcp` on an operation needing another) and for
the server (which builds no tool needing another, whatever a token holds,
nor one needing no scope).

The handlers' own refusals of agents (`mcp-tool-catalogue`: a draft the
member wrote, a rule no longer proposed, an event other people are on)
answer 409 problems; `tools/call` returns them as `isError: true` results
carrying their localized detail and code, so the agent reads why.

### Data, events, AI

- Data: no table, no column, no migration.
- Events: none published or consumed.
- AI: none. The agent is the person's; Campbooks runs no model for it.

### Tracked events

None added or changed (the `agent` actor came with `mcp-tool-catalogue`).
`/mcp` is not a catalogued operation and tracks nothing of its own: what an
agent changes is tracked by the operation it invoked, with the agent as its
actor. No Coverage row is added (no new operation, job, schedule or
handler).

## Alternatives considered

- **Hand-written tools, like Scout's**: a second list to keep in step with the
  catalogue, which ADR 0013 rules out; generated tools follow every operation
  as it changes.
- **Three meta-tools** (`list_operations`, `describe_operation`,
  `call_operation`): fewer tools to list, but agents pick tools by their
  definitions; a generic call hides scopes and undo from the client's own
  approval prompts.
- **The `rmcp` SDK**: a large dependency for a stateless JSON-only server of
  four methods; it brings sessions and SSE we do not serve, and its auth
  model would sit beside ours.
- **Reusing the `/api` audience**: forbidden by the MCP authorization
  specification (no token passthrough, audience validation); settled by the
  previous change.

## Known limits

- A workspace's own `client_credentials` token is not revocable before it
  expires (as for the API, unchanged here).
- In a task's history, a change an agent made reads as Scout's (see
  `mcp-tool-catalogue`).
- `initialize`, `ping` and `tools/list` count as reads only in this
  process's memory, like the API's reads and writes.

## The tools

The 62 tools are the operations that opt MCP in; the list, with each one's
kind and undo, is in `mcp-tool-catalogue`'s design.
