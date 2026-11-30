## Why

People want their AI agents (Claude Code, Claude Desktop, other MCP clients)
to work with their Campbooks. The MCP server that serves them (next change,
`mcp-endpoint`) runs Campbooks' catalogued operations on an agent's behalf.
Before it can, the catalogue must say which operations an agent may call,
and the kernel must know an agent as a caller of its own: never the
person's own request, limited apart, tracked by name.

Tracking issue: https://github.com/notacamp/campbooks-cloud/issues/426

## Owner decisions (2026-11-30)

- Agents may do reads and low-risk changes that have an undo (archive, tasks,
  drafts, events and the like). Sending mail, deleting, membership changes
  and every other high-risk operation never reach agents.
- Every agent is approved by a person on the consent screen and bound to one
  workspace (already true for third-party tokens).

## What Changes

- **Kernel, operations**: a third kind of in-process caller, `Caller::Mcp`,
  and an opt-in flag `x-campbooks.mcp` (`Operation::mcp()`). An MCP call is
  never the person's own (`Workspace::invoked_by`). `invoke` sends an
  operation's declared query parameters to the query string when the
  operation also takes a body.
- **Kernel, rate limits**: MCP calls are counted in a bucket of their own per
  (person, agent), at the read and write limits.
- **Kernel and tracking plan**: a new actor type `agent` (the agent's client
  id when Campbooks minted it, on behalf of the person); the events of the
  operations agents may call list it.
- **`cargo xtask arch`**: an MCP operation is low-risk, in a workspace,
  answers JSON only, never shows a secret once, never requires `identity:*`,
  requires only MCP scopes (an allowlist), names each input once, and,
  when it changes data, names an MCP undo or is a listed reversal.
- **Opt-ins**: the 62 assistant operations that pass those rules and the
  owner's policy (never send mail or reach other people) opt MCP in (one
  `.mcp()` each, across conversations, tasks, schedule, pages, attention,
  search, connectors and workspaces).
- **Guards** for agents in conversations (drafts an agent wrote, proposed
  rules, no correction from an invoked verdict) and schedule (no event
  other people are on); `conversations.drafts.made_by_agent`.

Modules touched: kernel (operations, rate limits, tracking), the tracking
plan crate, xtask, and the modules above (metadata only). No module, route,
scope or dependency is added; nothing calls `Caller::Mcp` until the next
change.

## Non-goals

- The MCP server itself, its transport and tools (`mcp-endpoint`).
- Opting in reads the assistant does not have yet (listed in the PR for the
  owner to decide).
- Naming agents in the tasks module's own history.
