## Context

The operation catalogue (ADR 0013) is the one list of what Campbooks can do:
every handler's `x-campbooks` says whether it mutates, its undo, its risk and
which in-process callers (automation, the assistant) may invoke it through
`kernel::operations::invoke`, which runs the same router, extractors, scope,
membership and resource checks as an HTTP request. The previous change
(`mcp-protected-resource`) let the in-process issuer mint tokens for
`<origin>/mcp`. The MCP server that will serve that resource (next change,
`mcp-endpoint`) calls operations as a third kind of caller; this change adds
that caller and decides which operations it may reach.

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

### Scopes

No operation, scope or route is added. An MCP tool will have exactly the
power of its operation over the API for the same scopes (the server adds no
capability of its own, only a narrower set), which is what keeps one
consent safe for both resources.

### Data, events, AI

- Data: no table, no column, no migration.
- Events: none published or consumed.
- AI: none.

### Tracked events

The new actor type `agent` (Actors sheet, `tracking/patches/0032-mcp-endpoint.yaml`):
its id is the agent's client id when Campbooks minted it (`dcr_…`, `cb_…`,
`app_…`; none for a metadata document's URL), on behalf of the person. The
40 events the MCP operations track list `agent` among who may cause them. No
Coverage row is added (no new operation, job, schedule or handler). Readers
of the event stream (the warehouse) meet a new value of `actor.type`.

## Alternatives considered

- **Opt every assistant operation in**: the assistant's changes that cannot be
  taken back (`conversations.update_draft`, `tasks.update`, …) would reach
  agents, against the owner's rule.
- **Require an undo of every change, reversals included**: `tasks.reopen`,
  `attention.unsnooze` and the like have no undo of their own, so their
  forward operations (`tasks.done`, `attention.snooze`) would drop out too.
- **Reuse `Caller::Assistant` for agents**: a person's agent is not Scout;
  limits, history and tracked events would mix them up.

## Known limits

- In a task's history, a change an agent made reads as Scout's, as an
  automation's does: the tasks module records who acted as member, Scout or
  calendar. Naming agents there is a follow-up.
- Reads the assistant does not have are not opted in; the PR lists them for
  the owner to decide.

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
