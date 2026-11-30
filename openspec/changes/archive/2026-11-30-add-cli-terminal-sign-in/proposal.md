## Why

Campbooks has no way in from a terminal. The public API is complete (inbox,
Home, tasks, calendar), and the issuer already signs in desktop apps with
PKCE over a loopback redirect. But a person who wants a script, or an agent
such as Claude Code, to read their day has to hand-roll an OAuth flow, and
the API offers no long-lived personal tokens. A small first-party CLI gives
them their normal browser sign-in (any way in: Google, Microsoft, Zoho,
passkey) from the terminal, and calls the API with a token that stays on
their machine.

Tracking: https://github.com/notacamp/campbooks-cloud/issues/427 (slice 1
of 2).

## What Changes

- **identity**: a third first-party client, `campbooks-cli`. It is public
  (PKCE, no secret), its redirects are loopback only
  (`http://127.0.0.1:<any port>/callback`, `http://[::1]:<any port>/callback`),
  and it asks on the consent screen every time, as the native client does.
  Unlike the web and native clients, it has a scope ceiling: only the
  scopes a third party may hold, so never `identity:*`, `workspaces:write`,
  `workspaces:admin` or `admin:access`. Its tokens carry no `workspace_id`.
  It is listed under connected apps like any other client, and revoking it
  there ends its refresh tokens.
- **New crate `crates/cli`** (package `campbooks-cli`, binary `campbooks`):
  - `campbooks login [--instance URL] [--no-browser] [--scope S]…`
  - `campbooks logout`
  - `campbooks whoami`
  - `campbooks workspaces [use <id|name>]`
  - `campbooks token` (prints a fresh access token, for `curl`)
  - `campbooks api <METHOD> <PATH> [-f key=value]… [--input FILE|-]`
  - Every command takes `--json`. The CLI reads the issuer's metadata to
    find its endpoints, keeps the refresh token in the macOS keychain (or a
    `0600` file elsewhere), refreshes silently, and revokes it on logout.
    Every message it prints exists in `en`, `pt-PT`, `es-ES` and `fr`.
- Read-only by default: `openid email profile offline_access
  workspaces:read conversations:read attention:read tasks:read
  schedule:read`. `--scope` adds more, and the consent screen lists them.

## Non-goals

- Device-code sign-in (RFC 8628) for SSH or headless machines. It needs new
  endpoints and an "enter the code" page, and it is a known phishing vector.
  It can come later if needed.
- The day commands (`home`, `inbox`, `tasks`, `today`, `tomorrow`), install
  docs and release binaries. Those are slice 2 of #427.
- An MCP server (campbooks-cloud#426, a separate change). The CLI uses the
  existing API resource and touches no part of the MCP work.
- Long-lived personal access tokens.

## Impact

- `crates/modules/identity`: `domain/clients.rs` (the new client and its
  ceiling), `deps.rs` (passes the scope catalogue to `Clients::first_party`),
  `domain/tracked.rs` (first-party client ids), tests.
- New workspace member `crates/cli`. It depends on no internal crate, so no
  `architecture.toml` entry is needed. There is no new module, schema or
  migration.
- No new HTTP endpoint, so `openapi/openapi.json` does not change. The
  tracking plan is regenerated if the client kind list feeds it.
