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

### 1. A third caller kind and an opt-in flag

`Caller::Mcp` joins `Automation` and `Assistant`; `x-campbooks.mcp`
(`Operation::mcp()`, written only when true) opts an operation in, and
`invoke` refuses an MCP call of any other operation before dispatch. Every
exhaustive match on the caller follows:

- `Workspace::invoked_by` is `Some(Mcp)` and `on_own_request()` false, so
  every check that keeps a step for the person's own click (sending,
  saying yes to a rule, showing a sender's images, literal links in
  drafts) refuses agents as it refuses the assistant.
- Rate limits: `Via::Mcp`, counted per (person, agent client id) at the read
  and write limits: an agent has a budget of its own, apart from the same
  person's apps and from the assistant. No new setting.
- Tracking: the actor is the new type `agent`, its id the agent's client id
  when Campbooks minted it (`dcr_…`, `cb_…`, `app_…`; none for a metadata
  document's URL), on behalf of the person (or, for a workspace's own
  client, of that client).

`invoke` gained one thing: an operation with a body now takes its declared
query parameters (`OperationInfo::query_params`) from the input into the
query string, and the rest into the body. Before, everything but the path
went into the body, so `tasks.create`'s `utc_offset` or
`schedule.update_event`'s `occurrence` could not be given in-process. No
catalogued operation has a body property named like one of its query
parameters (checked when building tools).

### 2. Which operations opt in (`cargo xtask arch`)

An operation with `mcp: true` SHALL:

- (a) not be high-risk (the `check_risk` caller loop includes `mcp`);
- (b) when it mutates, name an undo that is itself an MCP operation, or be
  the undo of an MCP operation. The second half is a deviation from "every
  change has an undo": the reversals (`tasks.reopen`, `conversations.reopen_need`,
  `attention.unsnooze`, `conversations.remove_rule`, `conversations.delete_draft`,
  `tasks.take_back`) have no undo of their own, and requiring one would drop
  the changes they take back too;
- (c) be a `{workspace_id}` route: an agent's token reaches one workspace and
  account-wide routes answer it 404;
- (d) never be `secret_once`, and answer JSON only on success (no event
  stream such as `changes.stream`, no file download);
- (e) never require `identity:*`, `workspaces:write`, `workspaces:admin` or
  `admin:access` (defence in depth: the issuer already refuses those scopes
  to `/mcp` tokens, and the MCP server leaves such tools out whatever a
  token holds).

Every `assistant: true` operation that passes opts in: 71 tools, 40 of them
changes. Left out: `workspaces.list` (not in a workspace), and the
assistant's changes with no undo that undo nothing: `connectors.sync_now`,
`conversations.move_to_stream`, `conversations.update_draft`,
`conversations.update_rule`, `tasks.update`, `tasks.plan`.

### 3. The module

`crates/modules/mcp` depends on `campbooks-kernel` only. It adds no
operation to the catalogue, declares no scope, resource, job or event and
owns no schema, so it is not a `kernel::Module`: like the issuer's protocol
routes, it is one plain `Router` (`campbooks_mcp::router(state, McpDeps)`)
that the server merges. `cargo xtask new-module` was not used: it scaffolds
a migration, scopes, a client module and an OpenSpec change for a module
with a schema and a screen, none of which this one has.

The server builds it in `router_with`, after `operations::compose`, when the
in-process issuer runs and `CAMPBOOKS_MCP__ENABLED` is not off (default on;
read tolerantly, never stopping the server):

- `spec`: the composed OpenAPI document as JSON;
- `verifier`: `state.auth.for_audience(issuer.mcp_resource)`, derived from the
  verifier installed in the state, after `with_revocation`, so a suspended
  account, a revoked consent or refresh family stop an agent's token at
  once;
- `metadata_url`: `<origin>/.well-known/oauth-protected-resource/mcp`;
- `origin`: the issuer's public origin.

Without the issuer, `/mcp` is not mounted and falls to the 404 or the web
client. It runs inside the server's usual stack (tracking context, request
id, metrics, localized problems, the 30 s time limit, which a JSON answer
fits).

### 4. Transport: Streamable HTTP, stateless, JSON only

Hand-rolled, no SDK. `POST /mcp` carries one JSON-RPC 2.0 message, answered
as `application/json`; there is no `Mcp-Session-Id` and no SSE. In order:

1. An `Origin` header other than the instance's origin: 403 (the
   specification's DNS-rebinding rule). No `Origin` (native clients): allowed.
2. An `MCP-Protocol-Version` header not among `2025-11-25`, `2025-06-18`,
   `2025-03-26`: 400.
3. The bearer token, on every POST including `initialize`, verified for
   `<origin>/mcp` (an `/api` token is 401): 401 with
   `WWW-Authenticate: Bearer resource_metadata="<metadata url>"`.
4. The caller must act in one workspace: a person's token bound by a consent,
   or a workspace's own client. Otherwise 403.
5. A body over 1 MiB: 413. Not JSON: 400 `-32700`. A batch or not a request:
   400 `-32600`. A notification or a client's response: 202, no body.
6. `GET`, `DELETE` and the other methods: 405 `Allow: POST`.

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
change `_meta["campbooks/undo"]` with a second text naming the undo tool. A
problem answers `isError: true` with its title, detail, code and status,
nothing internal; a 404 stays a 404, so another workspace's records do not
exist for the agent. A result over 256 KiB asks the agent to narrow the
query. One log line per call: tool, agent (its client id when Campbooks
minted it, else `external`), workspace, status and duration; never the
arguments or the result.

### 5. Tools from the catalogue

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
  references rewritten to `#/$defs/…`;
- `annotations`: `readOnlyHint` = not mutating, `destructiveHint` false,
  `idempotentHint` = not mutating, `openWorldHint` false.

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
over the API would.

### Data, events, AI

- Data: no table, no column, no migration.
- Events: none published or consumed.
- AI: none. The agent is the person's; Campbooks runs no model for it.

### Tracked events

The new actor type `agent` (Actors sheet, `tracking/patches/0032-mcp-endpoint.yaml`),
and the 40 events the MCP operations track list `agent` among who may cause
them. `/mcp` is not a catalogued operation and tracks nothing of its own:
what an agent changes is tracked by the operation it invoked, with the agent
as its actor. No Coverage row is added (no new operation, job, schedule or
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
- In a task's history, a change an agent made reads as Scout's, as an
  automation's does: the tasks module records who acted as member, Scout or
  calendar. Naming agents there is a follow-up.
- Reads the assistant does not have are not offered (see the PR for the list
  to decide on).

## The tools (71)

| Tool (operationId) | Kind | Undo | Scope |
| --- | --- | --- | --- |
| `attention.list` | read | — | `attention:read` |
| `attention.snooze` | change | `attention.unsnooze` | `attention:write` |
| `attention.unsnooze` | change | (undoes `attention.snooze`) | `attention:write` |
| `connectors.get_connection` | read | — | `connectors:read` |
| `connectors.list_connections` | read | — | `connectors:read` |
| `conversations.add_label` | change | `conversations.remove_label` | `conversations:write` |
| `conversations.archive` | change | `conversations.unarchive` | `conversations:write` |
| `conversations.confirm_need` | change | `conversations.reopen_need` | `conversations:write` |
| `conversations.create_draft` | change | `conversations.delete_draft` | `conversations:send` |
| `conversations.create_rule` | change | `conversations.remove_rule` | `conversations:write` |
| `conversations.decline_rule` | change | `conversations.restore_rule` | `conversations:write` |
| `conversations.delete_draft` | change | (undoes `conversations.create_draft`) | `conversations:send` |
| `conversations.get` | read | — | `conversations:read` |
| `conversations.get_draft` | read | — | `conversations:send` |
| `conversations.get_explanation` | read | — | `conversations:read` |
| `conversations.get_history` | read | — | `conversations:read` |
| `conversations.get_message_read` | read | — | `conversations:read` |
| `conversations.get_rule` | read | — | `conversations:read` |
| `conversations.get_rule_notice` | read | — | `conversations:read` |
| `conversations.list` | read | — | `conversations:read` |
| `conversations.list_drafts` | read | — | `conversations:send` |
| `conversations.list_inboxes` | read | — | `conversations:read` |
| `conversations.list_labels` | read | — | `conversations:read` |
| `conversations.list_rules` | read | — | `conversations:read` |
| `conversations.list_senders` | read | — | `conversations:read` |
| `conversations.list_streams` | read | — | `conversations:read` |
| `conversations.mark_read` | change | `conversations.mark_unread` | `conversations:write` |
| `conversations.mark_unread` | change | `conversations.mark_read` | `conversations:write` |
| `conversations.not_spam` | change | `conversations.report_spam` | `conversations:write` |
| `conversations.preview_rule` | read | — | `conversations:read` |
| `conversations.remove_label` | change | `conversations.add_label` | `conversations:write` |
| `conversations.remove_rule` | change | (undoes `conversations.create_rule`, `conversations.restore_rule`) | `conversations:write` |
| `conversations.reopen_need` | change | (undoes `conversations.confirm_need`, `conversations.resolve_need`) | `conversations:write` |
| `conversations.report_spam` | change | `conversations.not_spam` | `conversations:write` |
| `conversations.resolve_need` | change | `conversations.reopen_need` | `conversations:write` |
| `conversations.restore_rule` | change | `conversations.remove_rule` | `conversations:write` |
| `conversations.star` | change | `conversations.unstar` | `conversations:write` |
| `conversations.suggest_rules` | read | — | `conversations:read` |
| `conversations.trash` | change | `conversations.untrash` | `conversations:write` |
| `conversations.unarchive` | change | `conversations.archive` | `conversations:write` |
| `conversations.unstar` | change | `conversations.star` | `conversations:write` |
| `conversations.untrash` | change | `conversations.trash` | `conversations:write` |
| `pages.append` | change | `pages.unappend` | `pages:write` |
| `pages.create` | change | `pages.trash` | `pages:write` |
| `pages.get_sharing` | read | — | `pages:read` |
| `pages.list` | read | — | `pages:read` |
| `pages.read_text` | read | — | `pages:read` |
| `pages.trash` | change | `pages.restore` | `pages:write` |
| `pages.unappend` | change | `pages.append` | `pages:write` |
| `schedule.create_event` | change | `schedule.delete_event` | `schedule:write` |
| `schedule.delete_event` | change | `schedule.restore_event` | `schedule:write` |
| `schedule.free_slots` | read | — | `schedule:read` |
| `schedule.get_event` | read | — | `schedule:read` |
| `schedule.list_calendars` | read | — | `schedule:read` |
| `schedule.list_events` | read | — | `schedule:read` |
| `schedule.push_event` | change | `schedule.unpush_event` | `schedule:write` |
| `schedule.respond_event` | change | `schedule.respond_event` | `schedule:write` |
| `schedule.restore_event` | change | `schedule.delete_event` | `schedule:write` |
| `schedule.unpush_event` | change | `schedule.push_event` | `schedule:write` |
| `schedule.update_event` | change | `schedule.update_event` | `schedule:write` |
| `search.query` | read | — | `search:read` |
| `tasks.create` | change | `tasks.not_needed` | `tasks:write` |
| `tasks.done` | change | `tasks.reopen` | `tasks:write` |
| `tasks.get` | read | — | `tasks:read` |
| `tasks.hand_off` | change | `tasks.take_back` | `tasks:write` |
| `tasks.list` | read | — | `tasks:read` |
| `tasks.not_needed` | change | `tasks.reopen` | `tasks:write` |
| `tasks.reopen` | change | (undoes `tasks.done`, `tasks.not_needed`) | `tasks:write` |
| `tasks.take_back` | change | (undoes `tasks.hand_off`) | `tasks:write` |
| `workspaces.get` | read | — | `workspaces:read` |
| `workspaces.list_members` | read | — | `workspaces:read` |
