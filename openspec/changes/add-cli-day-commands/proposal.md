## Why

Slice 1 of campbooks-cloud#427 lets a person sign in from the terminal and
call the API raw. To answer "what's on my plate?" they still have to know the
API: Home's items are references, which have to be batch-read from
conversations and tasks, and the calendar needs a window in their time zone.
This slice adds the commands that do that join and print the day in plain
words, plus a way to install the CLI.

Tracking: https://github.com/notacamp/campbooks-cloud/issues/427 (slice 2 of 2).

## What Changes

- `campbooks home`: what needs you, in Home's order and bands (Now,
  Today, This week, Whenever). Each item says its reason and its record:
  a conversation's sender and subject, or a task's title, with the due
  day. Reads `attention.list`, then `conversations.list?ids=` and
  `tasks.list?ids=` in batches.
- `campbooks inbox [--stream S] [--unread] [--limit N]`: the inbox, newest
  first: sender, subject, age, unread mark and Scout's need, if any.
- `campbooks tasks [--overdue] [--due today|tomorrow|DATE] [--undated]`:
  your open tasks.
- `campbooks today` / `campbooks tomorrow` / `campbooks day DATE`: one
  agenda for that day. It lists events (from `schedule.list_events`), the
  tasks due or planned that day, and what needs a reply (Home's Now and
  Today bands for today, and items due that day for another day).
- Every command passes the local UTC offset (`utc_offset`) and takes
  `--json`. The JSON is the joined records, and it is stable.
- Release binaries: `publish-next.yml` builds `campbooks` for macOS arm64
  and x86_64 and Linux x86_64 and arm64 on each `next-v*` release, and
  attaches them with SHA-256 sums. `docs/cli.md` covers install, either
  from a release or `cargo install`.

## Non-goals

- Acting from the terminal (reply, done, snooze). `campbooks api` already
  covers that for those who want it; the friendly verbs come later.
- Device-code sign-in, the MCP server, and a Homebrew tap.

## Impact

Only `crates/cli`, plus the release workflow and docs. There is no server
change, no new endpoint and no new scope.
