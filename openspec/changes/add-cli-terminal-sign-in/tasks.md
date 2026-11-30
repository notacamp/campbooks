## 1. Identity: the `campbooks-cli` client

- [ ] 1.1 `domain/clients.rs`: add `CLI_CLIENT_ID = "campbooks-cli"` and the client (public, loopback `/callback` on `127.0.0.1` and `[::1]` only, code + refresh, native refresh lifetimes, `allowed_scopes = third_party_scopes(catalogue)`). `Clients::first_party` takes the scope catalogue; update `deps.rs` and the test constructors.
- [ ] 1.2 `domain/tracked.rs`: add the id to `FIRST_PARTY_CLIENT_IDS` (and to `client_kind_of`), and update its test.
- [ ] 1.3 Unit tests in `domain/clients.rs`: the CLI may ask for `conversations:read` and the OIDC scopes, never `identity:*`, `workspaces:write`, `workspaces:admin` or `admin:access`; it needs consent; it binds no workspace; it isn't confidential.
- [ ] 1.4 Flow tests in `clients_tests.rs`: consent every time over loopback (any port); the token's `aud` is the API with no `workspace_id`; `identity:read` gives `invalid_scope`; an `https` or custom-scheme redirect gives 400; the consent request names "Campbooks CLI" as verified.

## 2. CLI crate

- [ ] 2.1 `crates/cli` workspace member (`campbooks-cli`, bin `campbooks`, `publish = false`, workspace lints, `#![forbid(unsafe_code)]`). Dependencies from the workspace where present; new ones (`keyring` `apple-native` only, if needed `dirs`) pass `cargo deny` and `cargo machete`.
- [ ] 2.2 i18n: `crates/cli/i18n/{en,pt-PT,es-ES,fr}.json` + loader + locale detection + a unit test that the four files hold the same keys and placeholders.
- [ ] 2.3 Discovery + profile store (`config.toml`) + credential store (keychain on macOS, checked `0600` file elsewhere) + `CAMPBOOKS_TOKEN`.
- [ ] 2.4 `login`: loopback listener, PKCE/state/nonce, browser open / `--no-browser`, callback page, code exchange, ID-token claims, default workspace.
- [ ] 2.5 Token refresh with rotation saved first; `invalid_grant` gives exit 3 and clears the stored token.
- [ ] 2.6 `logout`, `whoami`, `workspaces [use]`, `token`.
- [ ] 2.7 `api`: path rules, `{ws}` substitution, `-f`/`:=`/`--input`, no redirects, problem output, exit codes.
- [ ] 2.8 Tests with `wiremock` as the instance: discovery, a full login through the listener (simulated browser hitting `/callback`), forged `state`/`iss`, refresh rotation, `invalid_grant`, logout revocation, `api` refusing absolute URLs and not following redirects, a `0600` check, the locale fallback, and the openapi field-drift test.

## 3. Finish

- [ ] 3.1 `docs/cli.md`: install from source (`cargo install --path crates/cli`), sign in, scopes, where tokens live, revoking, exit codes.
- [ ] 3.2 OpenAPI unchanged (`cargo xtask openapi --check`); tracking plan regenerated if 1.2 changed it.
- [ ] 3.3 Changelog entry file (`changelog/unreleased/added/427-cli-terminal-sign-in.md`).
- [ ] 3.4 Gates green in CI; a `vhs` recording of login → whoami → workspaces → api against a local stack, plus the consent screen in the browser at 375px and desktop.
- [ ] 3.5 `openspec archive add-cli-terminal-sign-in --yes` before merge.
