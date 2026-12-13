# The `campbooks` command line

`campbooks` signs you in to a Campbooks instance through your browser and calls its API from a
terminal, a script or an agent. It is a small API client (`crates/cli`): it depends on no other
Campbooks crate, and your token never leaves your machine, except to your own instance.

## Install

**From a release.** Every `next-v*` release carries `campbooks-<version>-<target>.tar.gz` and a
`.sha256` for macOS (`aarch64-apple-darwin`, `x86_64-apple-darwin`) and Linux
(`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`):

```sh
gh release download next-v<version> -R notacamp/campbooks -p 'campbooks-*-aarch64-apple-darwin.tar.gz*'
shasum -a 256 -c campbooks-*.tar.gz.sha256      # must say OK
tar -xzf campbooks-*.tar.gz && mv campbooks-*/campbooks ~/.local/bin/
```

**From source**, with a Rust toolchain:

```sh
cargo install --locked --git https://github.com/notacamp/campbooks --branch next campbooks-cli
# or, from a checkout:
cargo install --path crates/cli
```

A package manager formula comes later.

## Sign in

```sh
campbooks login                                  # Campbooks' own cloud
campbooks login --instance https://app.example.com
campbooks login --no-browser                     # print the address instead of opening it
```

The CLI opens your browser at your instance's normal sign-in and consent screen ("Campbooks CLI",
shown as verified), and waits on `127.0.0.1` (this computer only, a random port) for the answer.
You have five minutes. If nothing opens, copy the address it prints into a browser **on the same
computer**: a sign-in from another machine, such as over SSH, is not supported yet.

By default it asks for **read-only** access: `openid email profile offline_access workspaces:read
conversations:read attention:read tasks:read schedule:read`. Ask for more with `--scope`
(repeatable); the consent screen lists everything it asks for. The CLI can never hold an account
or administration scope (`identity:*`, `workspaces:write`, `workspaces:admin`, `admin:access`).

If you have several workspaces, the first one listed is the default, and the CLI says how to
change it.

## Commands

| Command | What it does |
|---|---|
| `campbooks login` | Sign in through the browser. |
| `campbooks logout` | Revoke the sign-in at the instance, and forget it on this computer. |
| `campbooks whoami` | The instance, the account, the access you granted and the workspace. |
| `campbooks workspaces` | Your workspaces, the default marked with `*`. |
| `campbooks workspaces use <id or name>` | Make one the default. |
| `campbooks home` | What needs you, in Home's order and bands. |
| `campbooks inbox` | Your inbox, newest first. |
| `campbooks tasks` | Your open tasks, overdue first. |
| `campbooks today`, `tomorrow`, `day <date>` | One day: the calendar, the tasks and what needs an answer. |
| `campbooks token` | Print a fresh access token, for `curl`. |
| `campbooks api <METHOD> <PATH>` | Call the API. |

Options every command takes: `--json` (stable machine output, never translated), `--locale`,
`--instance` and `--workspace <id or name>`.

### The day

These only read, and need the default read-only access. Each prints plain lines in your language
(`--locale`, else your terminal's), and takes `--json` for the API's own objects, joined and never
renamed or translated.

```sh
campbooks home
campbooks inbox --unread --limit 10
campbooks inbox --stream receipts
campbooks tasks --overdue
campbooks tasks --due tomorrow
campbooks tomorrow
campbooks day 2026-12-01 --json
```

```
Tuesday 1 December

Calendar
  All day      Rita's birthday
  09:30–10:00  Weekly sync · Room 2

Tasks
  Pay the Lumen Studio invoice  due today

Needs you
  Now    Reply  Rita Costa    Venue for the March offsite  Overdue · 2 days
  Today  Pay    Lumen Studio  Invoice INV-2041             Due today
```

- **`home`** reads Home's open items (`attention`), then their conversations and tasks by id (at
  most 100 to a call), and prints them under Now, Today, This week and Whenever with the reason
  (Reply, Decide, Do, Pay, Nudge…) and why they are there, in Home's own words. A record you
  can't see, or of a kind the CLI doesn't know, shows by its reason alone. `--json` prints
  `{ items: [{ item, record }], counts, tasks_elsewhere }`.
- **`inbox`** lists conversations newest first: an unread mark, the sender, the subject, how long
  ago, and what Scout says it needs. `--stream` picks a stream, `--unread` keeps only conversations
  with unread messages (it reads on, up to five pages, until it has `--limit`; default 20, at most
  100). `--json` prints `{ conversations }`.
- **`tasks`** lists open tasks, overdue first. `--overdue`, `--due today|tomorrow|YYYY-MM-DD` and
  `--undated` filter them. `--json` prints `{ tasks }`.
- **`today`, `tomorrow`, `day <YYYY-MM-DD>`** print one day by this computer's clock: events (all
  day first, then by time, in local time), the tasks due or planned that day, and what needs an
  answer (Home's Now and Today for today; the items due that day for another day). Each section
  says so when it is empty. `--json` prints `{ date, events, tasks, needs_you }`.

Every call that takes it carries this computer's UTC offset, and calendar days go as dates so the
instance cuts them in your own time zone. If this computer is in another zone than your calendar, a
late event can land on the day before or after; `--json` keeps the raw times. Colour (bold bands,
red for what is overdue) is used only on a terminal, and never when `NO_COLOR` is set.

### `api`

```sh
campbooks api GET '/api/v1/w/{ws}/conversations' -f limit=5
campbooks api POST '/api/v1/w/{ws}/tasks' -f title='Call the bank' -f 'tags:=["money"]'
campbooks api POST '/api/v1/w/{ws}/tasks' --input task.json     # or --input - for stdin
```

- The path must start with `/api/`. An absolute URL is refused, and an HTTP redirect is never
  followed, so the token can't be sent to another host.
- `{ws}` and `{workspace_id}` become the selected workspace: `--workspace`, then
  `CAMPBOOKS_WORKSPACE`, then the default.
- `-f key=value` builds a JSON body, or the query string for a `GET`. Numbers, `true`, `false` and
  `null` are typed; `key:=<json>` is raw JSON. `--input FILE` (or `-` for standard input) sends a
  body as it is.
- The answer is printed as JSON (indented on a terminal). A non-2xx answer prints the problem's
  title, detail and code to standard error (the whole problem with `--json`) and exits 1.

## Where things are kept

| What | Where |
|---|---|
| The refresh token | The macOS keychain (service `campbooks-cli`, one entry per instance). Elsewhere, `credentials.json` next to the profile, created `0600`; a file others can read is refused. `CAMPBOOKS_CREDENTIALS=file` uses the file on macOS too. |
| The profile (instance, endpoints, account, granted scopes, default workspace; no secret) | `config.toml` in `~/Library/Application Support/campbooks` (macOS), `$XDG_CONFIG_HOME/campbooks` or `~/.config/campbooks` (Linux), `%APPDATA%\campbooks` (Windows). `CAMPBOOKS_CONFIG_DIR` overrides it. |
| The access token | Memory only. Each run starts with a refresh; a rotated refresh token is saved first. |

For CI and agents, set `CAMPBOOKS_TOKEN` to an access token: it is used as it is, with no refresh
and nothing stored. `CAMPBOOKS_INSTANCE`, `CAMPBOOKS_WORKSPACE` and `CAMPBOOKS_LOCALE` stand in
for the options of the same name.

## Revoking

`campbooks logout` revokes the sign-in at the instance. You can also remove **Campbooks CLI** under
connected apps in the app: the next command says your sign-in ended, removes the stored token and
exits 3.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | OK |
| 1 | The API answered with an error (or another failure on this computer) |
| 2 | The command line doesn't make sense (a bad option, a path outside `/api/`…) |
| 3 | Not signed in, the sign-in ended, or it was cancelled or timed out |
| 4 | The network, or the instance, can't be reached |

## Languages

Messages are in English, European Portuguese, Spanish and French, chosen from `--locale`,
`CAMPBOOKS_LOCALE`, `LC_ALL`, `LC_MESSAGES` or `LANG` (anything else is English). The language is
also sent as `Accept-Language`, so the API's problem details come back in it. The help text of the
options themselves is English only.
