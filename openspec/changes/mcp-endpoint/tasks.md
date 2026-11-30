## 1. Kernel, arch and opt-ins

- [x] 1.1 `Caller::Mcp`; `Operation::mcp` (`x-campbooks.mcp`); `Operation::allows`
- [x] 1.2 Rate limits: `Via::Mcp`, per (person, agent)
- [x] 1.3 Tracking: actor type `agent` (kernel, tracking plan, patch 0032)
- [x] 1.4 `invoke`: declared query parameters to the query string beside a body
- [x] 1.5 Kernel test: an MCP call is never the person's own, tracks the agent, reaches only MCP operations
- [x] 1.6 `cargo xtask arch`: risk, undo, workspace, JSON, secret, refused scopes (with tests)
- [x] 1.7 Opt the 71 passing assistant operations in

## 2. The module

- [x] 2.1 `crates/modules/mcp`: `McpConfig` (`CAMPBOOKS_MCP__ENABLED`), `McpDeps`, `router`
- [x] 2.2 Server: merge it where the issuer runs and it is not off

## 3. Transport and tools

- [x] 3.1 JSON-RPC parsing, Origin, protocol version, bearer auth, bound workspace, body cap, 202/405
- [x] 3.2 `initialize`, `ping`, `tools/list`, `tools/call`
- [x] 3.3 Tools from the catalogue: names, schemas with `$defs`, annotations, undo
- [x] 3.4 One log line per call, no arguments or results

## 4. Tests

- [x] 4.1 Unit: JSON-RPC, versions, Origin, auth, schemas over the real document, refused scopes
- [x] 4.2 Server e2e: register, allow for `/mcp`, initialize, list, call, undo, scopes, 404 elsewhere, 401 across resources, Origin, 405, revoked consent
- [x] 4.3 Server: no issuer or switched off, no `/mcp`

## 5. Last

- [x] 5.1 OpenAPI regenerated
- [x] 5.2 Client types regenerated (unchanged: `x-campbooks` is not in them)
- [x] 5.3 Tracking plan regenerated (patch 0032)
- [x] 5.4 Docs: architecture, tracking, deploy
- [x] 5.5 Changelog entry file (`changelog/unreleased/`)
- [x] 5.6 Gates green
