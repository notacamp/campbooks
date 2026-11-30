## MODIFIED Requirements

### Requirement: The kernel adds the envelope
Every tracked event SHALL carry an id (UUIDv7), name, version, occurrence
time, workspace, actor (`user`, `client`, `assistant`, `automation`,
`agent`, `system`, `admin` or `anonymous`, with an id where the type has
one; an `agent`'s id is its client id when Campbooks minted it),
optional `on_behalf_of`, the `operationId` when inside an operation, a
correlation id, a causation id when caused by a job or event, the server
role, the app version and the plan version, all taken from the ambient
context and never from the caller.

#### Scenario: A member archives a conversation
- **WHEN** Sam archives a conversation through the API
- **THEN** one `conversations.conversation_archived` event is written with actor `user` and Sam's account id, operation `conversations.archive`, the request's trace id as correlation, and a snapshot of the conversation as it is after archiving

#### Scenario: Work caused by a request
- **WHEN** a job enqueued while serving Sam's request tracks an event
- **THEN** its actor is `system` with the job's kind, `on_behalf_of` is Sam, and its correlation equals the request's

#### Scenario: No context
- **WHEN** an event is tracked outside any request or job
- **THEN** it is written with actor `system` and the command's name

#### Scenario: An agent makes a task
- **WHEN** an MCP agent Sam allowed in his workspace creates a task through the MCP server
- **THEN** the event's actor is `agent` with the agent's client id (none when the agent is known by a metadata document's URL), `on_behalf_of` is Sam, and its operation `tasks.create`
