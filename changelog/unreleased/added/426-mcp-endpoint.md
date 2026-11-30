- **Connect an AI agent to Campbooks over MCP.** Agents such as Claude Code connect to
  `<your origin>/mcp` (`claude mcp add --transport http campbooks https://<host>/mcp`),
  and once you allow one in a workspace it can read your conversations, tasks, calendar,
  pages and what needs you, and make changes it can take back: archive, label, tasks,
  drafts, events. Each change names the tool that undoes it. An agent never sends mail,
  removes anything for good (but a draft) or changes who is in a workspace, and sees only the workspace
  you picked. Revoke it under Settings → Apps and integrations; self-hosters can turn the
  server off with `CAMPBOOKS_MCP__ENABLED=off`.
