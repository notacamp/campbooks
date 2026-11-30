## 1. The module

- [x] 1.1 `crates/modules/mcp`: `McpConfig` (`CAMPBOOKS_MCP__ENABLED`), `McpDeps`, `router`
- [x] 1.2 Server: merge it where the issuer runs and it is not off

## 2. Transport and tools

- [x] 2.1 JSON-RPC parsing, Origin, protocol version, bearer auth, bound workspace, body cap, 202/405
- [x] 2.2 `initialize`, `ping`, `tools/list`, `tools/call`
- [x] 2.3 Tools from the catalogue: names, schemas with `$defs`, annotations, undo
- [x] 2.4 One log line per call, no arguments or results

## 3. Tests

- [x] 3.1 Unit: JSON-RPC, versions, Origin, auth, schemas over the real document, refused scopes
- [x] 3.2 Server e2e: register, allow for `/mcp`, initialize, list, call, undo, scopes, 404 elsewhere, 401 across resources, Origin, 405, revoked consent
- [x] 3.3 Server: no issuer or switched off, no `/mcp`

## 4. Security review of #744

- [x] 4.1 `/mcp` in the server's no-store paths
- [x] 4.2 Messages other than tool calls count as the agent's reads (429 `Retry-After`)
- [x] 4.3 An undo hint true for every pair
- [x] 4.4 `CAMPBOOKS_MCP__ENABLED=off` reaches the issuer: no `/mcp` tokens (authorize, token, refresh), no MCP metadata
- [x] 4.5 Nits: no 2025-03-26, ids in params errors, 400 for unreadable bodies, normalised Origin, `destructiveHint`, empty reads are errors, no `example` keywords, tests for fresh keys and the 256 KiB cap

## 5. Last

- [x] 5.1 OpenAPI regenerated
- [x] 5.2 Client types regenerated (unchanged: `x-campbooks` is not in them)
- [x] 5.3 Tracking plan unchanged (no operation, job or event added)
- [x] 5.4 Docs: architecture, deploy
- [x] 5.5 Changelog entry file (`changelog/unreleased/`)
- [x] 5.6 Gates green
