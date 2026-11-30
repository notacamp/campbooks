## Why

People want their AI agents (Claude Code, Claude Desktop, other MCP clients)
to work with their Campbooks: read what needs them, file a task, archive a
thread, find a free slot. The previous change (`mcp-protected-resource`)
lets the in-process issuer mint tokens for `<origin>/mcp`, a resource of its
own. This change serves the MCP server at that URL, so an agent a person
allowed in one workspace can list and call Campbooks' operations as tools.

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
  (person, agent), at the read and write limits, apart from the person's
  apps.
- **Kernel and tracking plan**: a new actor type `agent` (the agent's client
  id when Campbooks minted it, on behalf of the person); the events of the
  operations agents may call list it.
- **`cargo xtask arch`**: an MCP operation is low-risk, in a workspace,
  answers JSON only, never shows a secret once, never requires `identity:*`,
  `workspaces:write`, `workspaces:admin` or `admin:access`, and, when it
  changes data, names an MCP undo or is the undo of one.
- **Opt-ins**: the 71 assistant operations that pass those rules opt MCP in.
- **New module `crates/modules/mcp`**: the MCP server, Streamable HTTP,
  stateless, JSON only, hand-rolled (no SDK), with tools generated from the
  catalogue. It depends on the kernel only and adds no operation and no
  schema.
- **Server**: merges the MCP router where the in-process issuer runs and
  `CAMPBOOKS_MCP__ENABLED` is not off (default on).
- Docs: `docs/architecture.md`, `docs/tracking.md`, `deploy/README.md`
  ("Connect an AI agent (MCP)").

Modules touched: kernel (operations, rate limits, tracking), the tracking
plan crate, xtask, every module whose assistant operations opt MCP in (one
`.mcp()` each), a new module `mcp`, and the server. The new module depends
on `campbooks-kernel` only; no `architecture.toml` entry is needed.

## Non-goals

- MCP resources, prompts, sampling, elicitation or completion.
- SSE, server-initiated messages and sessions (`Mcp-Session-Id`).
- Hand-written tool descriptions: tools come from the OpenAPI document.
- Sending mail, or any high-risk operation, through an agent.
- MCP with an outside identity provider (no `/mcp` without the in-process
  issuer).
- Changes to the consent screen.
- Opting in reads the assistant does not have yet (listed in the PR for the
  owner to decide).
