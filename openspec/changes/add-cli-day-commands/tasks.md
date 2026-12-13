## 1. Commands

- [x] 1.1 Shared: `utc_offset` from the local zone; batched `ids=` reads (≤100); local date parsing (`today`, `tomorrow`, `YYYY-MM-DD`); catalogue keys for sections, reasons, bands, weekdays, months, "late by N days", "nothing"; a column-aligned table writer; TTY colour (respecting `NO_COLOR`).
- [x] 1.2 `campbooks home` (`--json`).
- [x] 1.3 `campbooks inbox [--stream S] [--unread] [--limit N]` (`--json`).
- [x] 1.4 `campbooks tasks [--overdue] [--due today|tomorrow|DATE] [--undated]` (`--json`).
- [x] 1.5 `campbooks today` / `tomorrow` / `day DATE` (`--json`).
- [x] 1.6 Tests with `wiremock`: each command's human and JSON output from demo fixtures shaped like the OpenAPI schemas; batching over 100 ids; unknown record types; an empty day; `--unread` paging; pt-PT output; the drift test extended.

## 2. Release and docs

- [x] 2.1 `release-next.yml`: the `cli` matrix job building and uploading the four binaries plus `.sha256` (actions pinned by SHA, `contents: write` on that job only).
- [x] 2.2 `docs/cli.md`: install (release / `cargo install --git … --branch next`), the day commands, and examples.
- [x] 2.3 Changelog entry file `changelog/unreleased/added/427-cli-day-commands.md`.

## 3. Finish

- [ ] 3.1 Gates green in CI (OpenAPI unchanged; no tracking-plan change).
- [ ] 3.2 `vhs` recording of `home`, `inbox`, `tomorrow` against a demo stand-in (lead).
- [ ] 3.3 `openspec archive add-cli-day-commands --yes` before merge (lead).
