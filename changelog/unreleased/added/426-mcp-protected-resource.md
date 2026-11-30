- **MCP agents can get tokens for Campbooks' MCP server.** An agent such as Claude Code that
  asks for `resource=<your origin>/mcp` now gets a token for that server alone, which the API
  refuses, and finds its metadata at `/.well-known/oauth-protected-resource/mcp`. The MCP
  server itself follows in the next release.
