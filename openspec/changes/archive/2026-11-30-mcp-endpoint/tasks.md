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

## 4. Last

- [x] 4.1 OpenAPI regenerated
- [x] 4.2 Client types regenerated (unchanged: `x-campbooks` is not in them)
- [x] 4.3 Tracking plan unchanged (no operation, job or event added)
- [x] 4.4 Docs: architecture, deploy
- [x] 4.5 Changelog entry file (`changelog/unreleased/`)
- [x] 4.6 Gates green
