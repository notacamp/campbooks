## 1. Issuer

- [x] 1.1 `MCP_RESOURCE_PATH`, `Issuer::mcp_resource`, `Issuer::accepts_resource` (exact match)
- [x] 1.2 `/oauth2/authorize` accepts either resource; the API stays the default
- [x] 1.3 `/oauth2/token`: either resource; a code or refresh token stays for its resource (`invalid_target`, rolled back); `client_credentials` for the named resource
- [x] 1.4 An MCP token carries only scopes a third party may hold (`invalid_scope` at authorize and `client_credentials`)
- [x] 1.5 `identity.tokens_issued` names the resource (`api` / `mcp`)

## 2. Discovery

- [x] 2.1 `GET /.well-known/oauth-protected-resource/mcp` (`identity.protected_resource_metadata_mcp`) and `mcp_resource_metadata_url`

## 3. Kernel

- [x] 3.1 `TokenVerifier::for_audience`, unit-tested both ways

## 4. Tests

- [x] 4.1 Identity: resource indicators (exact match, other origins), an MCP grant stays the MCP server's, discovery
- [x] 4.2 Server: an MCP agent registers, authorizes and exchanges for `/mcp`; the API refuses its token; refresh and `client_credentials`

## 5. Last

- [x] 5.1 OpenAPI regenerated
- [x] 5.2 Client types regenerated
- [x] 5.3 Tracking plan regenerated (Coverage row via a patch)
- [x] 5.4 Changelog entry file (`changelog/unreleased/`)
- [x] 5.5 Gates green
