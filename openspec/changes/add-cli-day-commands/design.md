## Context

Slice 1 (`2026-11-30-add-cli-terminal-sign-in`) gave `campbooks` a session,
a workspace selection, i18n and a safe HTTP layer. The day commands are
joins over existing read endpoints, all within the default read-only
scopes.

## Decisions

### Reads, never writes
| Command | Endpoints (scope) |
|---|---|
| `home` | `attention.list` (`attention:read`), then `conversations.list?ids=` (`conversations:read`) and `tasks.list?ids=` (`tasks:read`), at most 100 ids per call |
| `inbox` | `conversations.list?stream=&limit=` (`conversations:read`); `--unread` filters client-side and pages on (at most 5 pages) until `--limit` rows or the end |
| `tasks` | `tasks.list?state=open&overdue=&due_from=&due_to=&undated=` (`tasks:read`) |
| `today` / `tomorrow` / `day D` | `schedule.list_events?from=D&to=D+1` (dates, so the server cuts the day in the person's time zone; `schedule:read`), `tasks.list?state=open`, filtered client-side to `due_on == D` or `plan == date && plan_on == D`, and `attention.list` (for today, the `now` and `today` bands; for another day, the items whose `due_on` is D) |

Every call passes `utc_offset`, the machine's current offset in minutes
(chrono `Local`). A record `home` can't read, or a type it doesn't know,
is shown by its reason alone. It is never an error.

### Human output
Plain lines, columns aligned per section, no box drawing. Section titles,
reasons (Reply, Decide, Do, Pay, Nudge, Review, Worth a look), band names
(Now, Today, This week, Whenever), "late by N days", weekday and month names
all come from the catalogue in four languages. A date line reads like
"Tuesday 1 December" (in each locale's order). Times are local, `HH:MM`.
An empty section prints its "nothing" line. Colour only on a TTY without
`NO_COLOR`: band names bold, overdue red.

```
Tuesday 1 December

Calendar
  09:30–10:00  Weekly sync · Room 2
  All day      Rita's birthday

Tasks
  Pay the Lumen Studio invoice            due today

Needs you
  Now    Reply  Rita Costa      Venue for the March offsite   2 days late
  Today  Pay    Lumen Studio    Invoice INV-2041 due 1 December
```

### `--json`
Stable, untranslated, and the API's own objects joined, never renamed:
- `home`: `{ "items": [ { "item": <ItemView>, "record": <ConversationSummary|TaskView|null> } ], "counts": … }`
- `inbox`: `{ "conversations": [ <ConversationSummary> ] }`
- `tasks`: `{ "tasks": [ <TaskView> ] }`
- day commands: `{ "date": "YYYY-MM-DD", "events": [ <EventView> ], "tasks": [ <TaskView> ], "needs_you": [ { "item", "record" } ] }`

### Field drift
The slice 1 schema test is extended to every field the day commands read,
from `ItemView`, `ConversationSummary`, `TaskView` and `EventView`.

### Release binaries
`release-next.yml` gains a `cli` job, after the release is created: a
matrix over `aarch64-apple-darwin` (macos-14), `x86_64-apple-darwin`
(macos-13), `x86_64-unknown-linux-gnu` (ubuntu-latest) and
`aarch64-unknown-linux-gnu` (ubuntu-24.04-arm). Each job runs
`cargo build --release --locked -p campbooks-cli --target <t>`, then
packs `campbooks-<version>-<target>.tar.gz` and its `.sha256`, and runs
`gh release upload`. Only that job gets `contents: write`. Actions are
pinned by SHA, like the rest of the repo. `docs/cli.md` covers install
from a release, or from source on `next` with
`cargo install --locked --git https://github.com/notacamp/campbooks --branch next campbooks-cli`.

## Data, events, scopes
No server change. No new scope, endpoint, event or tracked event.

## Risks
- A big task list for the day commands: `tasks.list` returns all open
  tasks. That's acceptable for a person's own list, and the API caps it.
- Time zones: the server cuts events by the person's zone, and tasks are
  local days. If the machine's zone differs from the person's, a late
  event can land a day off. `--json` keeps the raw times.
