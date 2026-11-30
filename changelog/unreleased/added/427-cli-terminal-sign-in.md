- **A command line for Campbooks.** `campbooks login` signs you in through your browser (any way
  in: Google, Microsoft, Zoho or a passkey), then `campbooks whoami`, `workspaces`, `token` and
  `api GET '/api/v1/w/{ws}/conversations'` read your day from a terminal, a script or an agent.
  It asks for read-only access by default, keeps its sign-in in the macOS keychain (a private file
  elsewhere), and shows up as "Campbooks CLI" under connected apps, where removing it ends the
  sign-in. Messages come in English, Portuguese, Spanish and French, and every command takes
  `--json`. See `docs/cli.md`.
