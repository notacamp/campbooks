## Context

`GmailConfig`, Zoho and IMAP read `backfill_days` (default 90) once: a stream's
first sync lists the window, and from then on the incremental read ignores
older mail that was not stored ("older than the window stays out"). The whole
history of a large mailbox is hundreds of thousands of messages and tens of
gigabytes, on a host with limited disk, and must never cost a model call or
reach Home.

## Decisions

### 1. A second pass per stream, in a table of its own

The import is not a phase of the stream: its state is
`connectors.history_imports` (stream id, state `pending|running|paused|done`,
`paused_reason`, adapter `position` as JSON, `edge`, counts, `failures`,
`due_at`). Reasons:

- A page and its position commit in one transaction, so the import resumes
  from the position after any restart, and a live run never writes it (no
  cursor to share between two runs of one stream).
- One row per stream is the schedule: the dispatcher leases due rows under
  the same maintenance-scope rule as `sync_due` (ids and times, read and
  lease only; `architecture.toml` lists the file).
- A trigger makes the row with the stream, and the migration makes it for the
  streams that exist, so "new connections" and "existing connections" are the
  same code path. `edge` is the stream's `created_at`: the import reads mail
  received before it and skips what is indexed, so the live window it already
  holds costs only list pages and never depends on `backfill_days`.

### 2. Below live sync, within the quota

- `connectors.read_history` is enqueued at priority -10 with the stream's own
  ordering key (`connectors.sync_stream:<stream>`), so a worker with both
  takes the live run and the two never overlap on one stream.
- It does nothing while the stream is not `incremental` (still reading its
  window or resyncing), is paused or needs the member, is throttled, or has a
  live run due (`sync_due.due_at <= now`): it is made due again later.
- Each page takes the provider's request budget with `take_leaving`: Gmail's
  units, a Zoho login's requests, only while half of the bucket stays free for
  live sync. A shortfall waits for the bucket, never fails.
- A run reads at most `PAGES_PER_RUN` pages (default 6) and 45 seconds; the
  next is due `INTERVAL_SECONDS` later (default 60). Trouble (a 429, an
  outage) is recorded on the import only: `failures`, doubling the wait up to
  an hour, a provider's `retry_after` obeyed. The stream's health is the live
  sync's to say, so a history 429 never shows the mailbox as throttled.
- Gmail: `messages.list` with `before:<edge>` (and `after:` for `DAYS`),
  newest first, 50 ids a page, position = page token; an expired token starts
  the listing again (stored messages are skipped). Zoho: each tracked folder's
  listing, newest first, 200 a page, position = folders and the walk; a page
  with more new mail than one run downloads (50) is read again from the same
  position.

### 3. No AI on historical mail

The batch says `history` (and `backfill`); conversations stores every message
of it `historical` and gates, once each:

| Hook | Gate |
|---|---|
| `apply_changes` taught rules on arrival (stream placement, actions) | skipped for a history batch |
| `apply_changes` `finish`: need refresh, hearing-back wake, tracked batch event | skipped |
| `member_replied`, mirroring to the provider | skipped (a history batch is a backfill batch) |
| `decide_message` (event consumer and backlog job, both through `run`) | returns before the model for a historical message |
| `read_structured` (the sender's own dates) | `LOAD` excludes historical messages; the consumer returns before enqueuing it |
| `request_message_read` (a member opens it) | `Unavailable` for a historical message |
| `backfill_needs` unanswered / whose-move queries | `NOT historical` |
| `needs::candidate` (every refresh: wake, backlog, refresh job) | newest inbound message that is not historical |

`MessageReceived` is still published: search indexes from it (Postgres text
search, no model). Nothing else subscribes to it. Roles: none used for
history (no decide, embed, complete or vision call), so there is no fallback
and nothing to undo.

### 4. Disk

Bodies and attachments are content-addressed blobs (`<workspace>/<aa>/<sha256>`)
on local disk or an S3-compatible bucket; Postgres keeps metadata and the
search index. A message today stores its raw RFC 5322 bytes, its text and HTML
parts, each attachment (decoded) and its normalised document. The raw bytes
hold every attachment a second time, base64-encoded, so for mail with
attachments they are most of its size.

- **Raw bytes are not kept for history** (`raw: null` in the document;
  `NormalizedMessage.raw` was already optional). Nothing reads them back
  except the "view original" path that does not exist yet.
- **Attachments stay stored, not fetched lazily, in this change.** Lazy
  fetching means: attachment rows with no blob; conversations asking the
  connectors for the bytes on download (a new port, since modules never import
  each other) and the connectors re-fetching the message at the provider per
  provider, then caching it; a contract and a schema change. It is a feature of
  its own with its own undo (a download that fails offline). The guard below
  bounds the cost meanwhile.
- **Free-space guard.** Each run checks the free bytes (`statvfs`, via the
  `nix` crate's safe wrapper: `unsafe` is forbidden) of the blob directory
  (`BlobStore::local_root`, `None` for a bucket) and of
  `FREE_SPACE_PATHS`; the least wins. Below `MIN_FREE_GIB` the import is
  `paused` (`low_disk`), looks again every five minutes, and resumes when a
  fifth more than the minimum is free (so it does not flap). A path that
  cannot be read never pauses; `0` turns the guard off. With a bucket and no
  extra path there is nothing to check, and the docs say so.
- Live sync is never paused by the guard.

### 5. API and client

`StreamView.history` is `None` unless the instance reads history and the
provider's history is read (Gmail and Zoho). It needs no new scope: it is part
of `connectors.list_connections` / `get_connection`, which require
`connectors:read`. The Mailboxes row shows one line (`HistoryLine`); the
connections list refetches every 10 s while an import is `running`.

### 6. Config

All under `CAMPBOOKS_CONNECTORS__HISTORY__*`, read as text and falling back
(with a startup warning naming the variable) when unusable. History is on by
default, so the check never refuses to start: a bad value is a default.
Documented in `deploy/.env.example`.

## Risks

- **Disk growth.** A large Gmail is tens to hundreds of GB of attachments. The
  guard stops the import before the disk is full, and `DAYS` bounds it; the
  rest is capacity planning.
- **Thread joins.** History messages join live conversations by thread key and
  `Message-ID`; a conversation's counts and "last message" can change when an
  older message arrives. They are recounted like any new message.
- **Search index churn.** Each history message refreshes its conversation's
  search document; the import's pace bounds it.
