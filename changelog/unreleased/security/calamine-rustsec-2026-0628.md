- **Dependency audit clean again (RUSTSEC-2026-0628).** The spreadsheet reader behind the
  tracking-plan tool moves to calamine 0.39.0, which fixes crashes and runaway memory use on
  malformed `.xls`, `.xlsb` and `.ods` files. That tool only reads our own workbook, so the app
  and self-hosted servers were never exposed. Nothing changes for users.
