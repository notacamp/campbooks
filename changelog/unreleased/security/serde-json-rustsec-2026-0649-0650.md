- **The JSON library moves to serde_json 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650).** The
  server and the desktop app read JSON with it. The fixed release stops deeply nested JSON
  from outside from overflowing the stack when it is read into a generic value, and checks raw
  JSON values that came out of a map. Nothing changes for users.
