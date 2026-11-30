## 1. Kernel

- [x] 1.1 `Caller::Mcp`; `Operation::mcp` (`x-campbooks.mcp`); `Operation::allows`
- [x] 1.2 Rate limits: `Via::Mcp`, per (person, agent)
- [x] 1.3 Tracking: actor type `agent` (kernel, tracking plan, patch 0032)
- [x] 1.4 `invoke`: declared query parameters to the query string beside a body
- [x] 1.5 Kernel test: an MCP call is never the person's own, tracks the agent, reaches only MCP operations

## 2. Catalogue

- [x] 2.1 `cargo xtask arch`: risk, undo, workspace, JSON, secret, refused scopes (with tests)
- [x] 2.2 Opt the 62 passing assistant operations in (owner policy: no RSVP, push, hand-off, spam or pages create/trash)
- [x] 2.3 Reversal allowlist and scope allowlist in `cargo xtask arch`; input-name clashes
- [x] 2.4 Guards: agents' drafts only, proposed rules only, no events with guests, no corrections from invoked verdicts (with tests)
- [x] 2.5 `invoke`: an MCP call in its principal's workspace only; per-agent rate-limit test

## 3. Last

- [x] 3.1 OpenAPI regenerated
- [x] 3.2 Client types regenerated (unchanged: `x-campbooks` is not in them)
- [x] 3.3 Tracking plan regenerated (patch 0032)
- [x] 3.4 Docs: tracking
- [x] 3.5 Changelog entry file (`changelog/unreleased/`)
- [x] 3.6 Gates green
