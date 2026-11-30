## Why

A mailbox reads its last 90 days (`backfill_days`) and never further. The
owner's Gmail, connected mid-October, starts on 15 July: a February insurance
policy is not in Campbooks, so search, "what did they say before" and the
person's history are blind to everything older. A connected mailbox should hold
its whole history.

Tracking issue: https://github.com/notacamp/campbooks-cloud/issues/433

## Owner decisions (2026-11-30)

- New connections read everything; existing connections get a one-time job
  that reads the rest, back to the oldest message, skipping what is stored.
- It is resumable, paced within provider quotas, below live sync in priority,
  and visible on the mailbox ("Reading older mail…").
- **No AI on historical mail.** It is stored and searchable, never analysed,
  extracted from, put on Home or raised as a need. Scout stays on demand.
- **Disk guard.** The host has limited disk. Prefer fetching attachments
  lazily; either way pause the import below a free-space threshold and say so.
- `backfill_days` stays (the live window); an unset or `all` history setting
  means everything.

## What Changes

- **connectors**: a history import per mail stream (`connectors.history_imports`,
  one row made with the stream), read by a new job `connectors.read_history`
  after the stream has read its live window. Gmail (`messages.list`
  `before:`) and Zoho (folder listings) read older mail newest first, a few
  pages a run, into the same index and the same change batches, marked
  `history`. A migration gives every existing mail stream its row, so a
  mailbox connected before reads its rest once. The dispatcher (`dispatch_due`)
  also starts due imports, at a lower job priority, never while the stream's
  own run is due, and takes the provider's request budget only while half of
  it is left (`take_leaving`).
- **connectors, disk**: the import pauses while the disk that holds the stored
  mail (`CAMPBOOKS_BLOBS__PATH`, plus `…__HISTORY__FREE_SPACE_PATHS`) has less
  than `…__HISTORY__MIN_FREE_GIB` (default 10) free, resumes a fifth above it,
  and shows `paused` with `paused_for: low_disk`. History messages are stored
  without their raw RFC 5322 bytes (the bodies and attachments are kept).
- **connectors, API**: `StreamView.history` (state, paused_for, messages_read,
  oldest_at, started_at, finished_at) on `connectors.list_connections` and
  `connectors.get_connection`.
- **connectors, config**: `CAMPBOOKS_CONNECTORS__HISTORY__ENABLED`, `…__DAYS`
  (unset or `all`: everything), `…__PAGES_PER_RUN`, `…__INTERVAL_SECONDS`,
  `…__MIN_FREE_GIB`, `…__FREE_SPACE_PATHS`. Every one reads as text; an unusable
  value uses its default with a warning and never stops the server.
- **contract**: `MessageChangeBatch` v1 gains an optional `history` flag
  (absent is false). A history batch is also a backfill batch: its streams are
  never mirrored to the provider.
- **conversations**: `conversations.messages.historical`, set for every message
  of a history batch. A historical message is announced for search and nothing
  else: no model pass (`decide_message`, its backlog and the needs backfill), no
  structured read, no on-open read, no taught rule on arrival, no need raised
  (the need candidate skips it), no "hearing back" wake, no `member_replied`,
  no tracked batch event.
- **client**: the mailbox row says where the older mail is: "Older mail comes
  next", "Reading older mail… N messages so far, back to <month>", "Older mail
  is paused: the disk is nearly full…", "All older mail is here, back to
  <month>", in en, pt-PT, es-ES and fr; the list follows a running import every
  10 seconds.

Modules touched: connectors, conversations, the kernel (`BlobStore::local_root`),
the client's connectors module.

## Non-goals

- IMAP and Microsoft 365 history: their adapters keep the live window; their
  mailboxes show no progress. The import row exists for them (so enabling
  history for them later needs no migration) and is parked a month at a time.
- Fetching attachments lazily on open. It needs a port from conversations to
  the connectors' provider clients, a nullable attachment blob and a download
  path that fetches (see design, decision 4). Until then history messages
  keep their attachments (but not their raw bytes), and the disk guard bounds
  the risk.
- Analysing any historical message later "on demand" from a member's click:
  that is a separate decision.
- A tracked event: the import adds none (a history batch tracks nothing); the
  tracking plan only gains the Coverage row of the new job (patch 0033).
