## MODIFIED Requirements

### Requirement: Operations are declared in the OpenAPI document
Every HTTP operation SHALL have an `operationId` of the form
`<module>.<verb>[_<noun>]`, where `<module>` is the module whose router serves
it, unique across the document. Every operation SHALL carry an `x-campbooks`
extension with `mutates` (boolean), `automation` (boolean), `assistant`
(boolean), `risk` (`low` or `high`), `records` (a list of the module's own
`<module>.<record>` types) and optionally `undo` (an `operationId`) and
`rate_limit` (`send`: the operation is counted in the send class of the
per-caller rate limits instead of the write class) and `secret_once`
(`true`: its successful answer shows a secret once, which the idempotency
layer never stores) and `mcp` (`true`: AI agents may call it as a tool of
the MCP server; written only when true). An
operation with `mutates: true` SHALL use POST, PUT, PATCH or DELETE, and one
with `mutates: false` SHALL use GET or HEAD. An `undo` SHALL name an existing
mutating operation and SHALL only appear on a mutating operation. A
`rate_limit` SHALL only appear on a mutating operation and SHALL only be
`send`. A `secret_once` SHALL be a boolean and SHALL only appear on a
mutating operation. An operation with `risk: high` SHALL NOT opt
automation, the assistant or MCP agents in (`automation`, `assistant` and
`mcp` false): a high-risk operation is the person's own request only, since
whether an invocation is "confirmed" is said by the code making it. An
operation with `mcp: true` SHALL be a route in a workspace (its path names
`{workspace_id}`), SHALL NOT be `secret_once`, SHALL answer every success
with `application/json` or no body, SHALL require at least one bearer
scope, every one of them an MCP scope (`workspaces:read`,
`conversations:read`, `pages:read`, `schedule:read`, `tasks:read`,
`attention:read`, `search:read`, `connectors:read`, `conversations:write`,
`conversations:send`, `pages:write`, `schedule:write`, `tasks:write`,
`attention:write`; any other scope, one added later included, is refused),
SHALL name each input once across its path parameters but the workspace,
its query parameters and its JSON body's properties (a body being a JSON
object), and, when it mutates, SHALL name an `undo` that itself has
`mcp: true`, or be a reversal the architecture check lists with its reason
that is the `undo` of an operation with `mcp: true`. A listed reversal that
takes back no MCP operation SHALL be reported. A mutating operation
whose answer below 400 has a field that looks like a secret, at any depth
of its schema, or that redirects (a 3xx, whose `Location` may carry a
ticket), SHALL declare `secret_once`, or the field (or `Location`) SHALL be
listed in the architecture check with the reason it is none; a listed field
no longer answered SHALL be reported. A field looks like a secret by its
words, in any case: split at `_`, `-`, `.`, a space, camelCase, the end of
a run of capitals (`IDToken`) and before a trailing number (`token2`). A
guarded word is `secret`, `token`, `ticket`, `password`, `passwd`,
`passphrase`, `credential`, `code`, `apikey` or `otp`, singular or plural.
An API, private, access, signing or secret key anywhere is guarded, and so
is `url`, `uri`, `link` or `key` as the last word. The architecture check SHALL fail on
any violation.

#### Scenario: Health and version are catalogued
- **WHEN** the OpenAPI document is generated
- **THEN** `GET /api/v1/system/health` has `operationId` `system.health` and `GET /api/v1/system/version` has `system.version`, each with an `x-campbooks` block of a non-mutating, low-risk operation callable by neither automation nor the assistant

#### Scenario: An operation of another module's prefix
- **WHEN** a handler served by module `mail` declares `operationId` `calendar.list`
- **THEN** `cargo xtask arch` fails naming the operation and the expected prefix `mail.`

#### Scenario: A dangling undo
- **WHEN** an operation's `x-campbooks.undo` names an operation that does not exist or does not mutate
- **THEN** `cargo xtask arch` fails naming both

#### Scenario: A send class on a read
- **WHEN** a non-mutating operation declares `x-campbooks.rate_limit: send`, or any operation declares another value
- **THEN** `cargo xtask arch` fails naming the operation

#### Scenario: A secret flag on a read
- **WHEN** a non-mutating operation declares `x-campbooks.secret_once: true`, or any operation declares it as a string
- **THEN** `cargo xtask arch` fails naming the operation

#### Scenario: A high-risk operation opted in for an invoker
- **WHEN** an operation declares `x-campbooks.risk: high` with `assistant: true`, `automation: true` or `mcp: true`
- **THEN** `cargo xtask arch` fails naming the operation and the caller kind

#### Scenario: An MCP change an agent cannot take back
- **WHEN** a mutating operation declares `x-campbooks.mcp: true` and its `undo` does not opt MCP in, or it names no undo and is not a listed reversal of an MCP operation
- **THEN** `cargo xtask arch` fails naming the operation

#### Scenario: A destructive undo
- **WHEN** an MCP operation names as its undo a mutating operation that opts MCP in, has no undo of its own and is not listed as a reversal
- **THEN** `cargo xtask arch` fails naming that undo, so it never reaches agents just by being an undo

#### Scenario: An MCP operation outside a workspace, or not JSON
- **WHEN** an operation with `x-campbooks.mcp: true` is not a `{workspace_id}` route, is `secret_once`, answers a success with `text/event-stream` or a file, requires no scope or one outside the MCP scopes (`connectors:write`, `workspaces:write`, a new `invoices:read`), or names an input in both its URL and its body
- **THEN** `cargo xtask arch` fails naming the operation and the rule

#### Scenario: A secret-looking answer
- **WHEN** a mutating operation without `secret_once` answers 201 with a nested `refresh_token`, `clientSecret`, `api_key`, `invite_link` or `code`, or redirects (303)
- **THEN** `cargo xtask arch` fails naming the operation and the field (or `Location`), unless it is listed with its reason, while `tokenizer`, `codec` or `key_id` pass and `IDToken`, `OTPCode` or `public_key` do not

### Requirement: Invoke an operation by id
The kernel SHALL run an operation, given its `operationId`, an input, a
principal, a caller kind (automation, assistant or MCP agent), an optional
workspace and an optional idempotency key, through the same router HTTP
requests reach. The input's path parameters SHALL fill the path; when the
operation declares a body, its declared query parameters SHALL go to the
query string and the rest to the body, and otherwise the rest SHALL be the
query string. An MCP agent's call SHALL name a workspace equal to the one
its principal is bound to, and is refused before dispatch otherwise.
Before dispatching it SHALL refuse unknown operations, operations whose
`x-campbooks` does not allow the caller kind, high-risk operations not
confirmed by the user, and mutating operations without an idempotency key.
The operation's scope, membership and record checks SHALL apply exactly as
for an HTTP request carrying the principal's token. The principal SHALL only
be attachable in-process.

#### Scenario: A caller the operation does not opt in
- **WHEN** automation invokes an operation whose `x-campbooks.automation` is false
- **THEN** the call is refused before the handler runs

#### Scenario: A missing scope
- **WHEN** the assistant invokes an allowed operation for a principal lacking the operation's scope
- **THEN** the call fails with status 403 and the `insufficient_scope` problem, as over HTTP

#### Scenario: A retried mutation
- **WHEN** automation invokes the same mutating operation twice with the same idempotency key and input
- **THEN** the handler runs once and the second call returns the stored result marked as replayed

#### Scenario: A body and a query parameter
- **WHEN** an MCP agent invokes an operation that takes a JSON body and a declared query parameter `version`, with both in its input
- **THEN** `version` reaches the handler in the query string and the rest of the input as the body

#### Scenario: An MCP agent in another workspace
- **WHEN** an MCP agent bound to workspace Home is invoked for workspace Work, or for no workspace
- **THEN** the call is refused before the handler runs

#### Scenario: An MCP agent and an assistant-only operation
- **WHEN** an MCP agent invokes an operation whose `x-campbooks.mcp` is false
- **THEN** the call is refused before the handler runs

### Requirement: A handler knows who invoked it
The `Workspace<S>` extractor SHALL tell a handler who ran the request
in-process (`invoked_by`: the assistant, automation or an MCP agent,
through `invoke`) or
that it arrived over HTTP (`None`). The kernel SHALL set it only from a
request extension that `invoke` attaches, private to the kernel: no
header, token claim or body can set or clear it, and no module can make
one. A request the idempotency layer authenticated SHALL keep how it
arrived.

#### Scenario: The assistant calls an operation
- **WHEN** the assistant invokes an operation for Sam in his workspace
- **THEN** its handler sees `invoked_by` as the assistant, with Sam's access

#### Scenario: Sam's own request
- **WHEN** Sam's client calls the same operation over HTTP with his token, whatever headers it sends
- **THEN** its handler sees `invoked_by` as `None`

#### Scenario: An MCP agent calls an operation
- **WHEN** an MCP agent Sam allowed in his workspace invokes an operation there
- **THEN** its handler sees `invoked_by` as an MCP agent, never Sam's own request
