- **Claude Code can sign in to the MCP server.** Signing in ended with `invalid_scope`:
  an agent that names no permissions of its own (Claude Code among them) was allowed to
  read only, then asked for everything the MCP server listed. Such an agent may now ask
  for what the MCP tools need, for the MCP server only; you still approve each permission
  on the consent screen, and the MCP server lists only those permissions.
