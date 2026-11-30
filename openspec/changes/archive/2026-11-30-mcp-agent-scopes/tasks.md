## 1. Issuer

- [x] 1.1 `Client::may_ask_for_mcp`: a dynamic or metadata-document client may ask for the MCP scopes in a token for the MCP server
- [x] 1.2 `/oauth2/authorize` checks scopes with it when `resource` is the MCP server's
- [x] 1.3 The MCP server's metadata lists the OIDC scopes and the MCP scopes only

## 2. Tests

- [x] 2.1 An agent that named no scope gets every listed scope for the MCP server, still reads only for the API, and is refused a scope no tool needs
