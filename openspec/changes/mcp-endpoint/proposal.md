## Why

People want their AI agents (Claude Code, Claude Desktop, other MCP clients)
to work with their Campbooks: read what needs them, file a task, archive a
thread, find a free slot. The previous change (`mcp-protected-resource`)
lets the in-process issuer mint tokens for `<origin>/mcp`, a resource of its
own, and `mcp-tool-catalogue` decides which operations agents may call.
This change serves the MCP server at that URL, so an agent a person
allowed in one workspace can list and call Campbooks' operations as tools.

Tracking issue: https://github.com/notacamp/campbooks-cloud/issues/426

## Owner decisions (2026-11-30)

- Agents may do reads and low-risk changes that have an undo (archive, tasks,
  drafts, events and the like). Sending mail, deleting, membership changes
  and every other high-risk operation never reach agents.
- Every agent is approved by a person on the consent screen and bound to one
  workspace (already true for third-party tokens).

## What Changes

- **New module `crates/modules/mcp`**: the MCP server, Streamable HTTP,
  stateless, JSON only, hand-rolled (no SDK). Tools are generated from the
  operations that opt MCP in (previous change, `mcp-tool-catalogue`), and a
  call invokes its operation as `Caller::Mcp` in the one workspace the
  agent's token is bound to. It depends on the kernel only and adds no
  operation and no schema.
- **Server**: merges the MCP router where the in-process issuer runs and
  `CAMPBOOKS_MCP__ENABLED` is not off (default on).
- Docs: `docs/architecture.md`, `deploy/README.md` ("Connect an AI agent
  (MCP)"), `deploy/.env.example`.

Modules touched: a new module `mcp`, and the server. The new module depends
on `campbooks-kernel` only; no `architecture.toml` entry is needed.

## Non-goals

- MCP resources, prompts, sampling, elicitation or completion.
- SSE, server-initiated messages and sessions (`Mcp-Session-Id`).
- Hand-written tool descriptions: tools come from the OpenAPI document.
- Sending mail, or any high-risk operation, through an agent.
- MCP with an outside identity provider (no `/mcp` without the in-process
  issuer).
- Changes to the consent screen.
- Which operations agents may call (decided in `mcp-tool-catalogue`).
