## ADDED Requirements

### Requirement: A mailbox reads its whole history
A mail stream SHALL, once it has read its live window (`incremental`, not
paused, not needing the member, not throttled, no live run due), read the rest
of its mailbox's history: every message received before the stream was made
that the stream does not hold, newest first, back to the oldest message (or
`CAMPBOOKS_CONNECTORS__HISTORY__DAYS` days back). The import SHALL be one row
per stream (`connectors.history_imports`, made with the stream, and made by a
migration for the streams that existed), its position SHALL be stored with
each page in the page's transaction so it resumes after a restart, and a
message the stream holds SHALL be skipped, never stored twice. Its change
batches SHALL be marked `history` and `backfill`, and the messages it stores
SHALL not keep their raw RFC 5322 bytes. Gmail and Zoho Mail SHALL be read;
other providers' rows SHALL stay parked and show no progress.

#### Scenario: A mailbox reads what is older than its live window
- **WHEN** a Gmail mailbox with 20 messages in its 90-day window and 120 older has read its window
- **THEN** its history import reads the 120 older messages, in batches marked `history` and `backfill`, none twice and none of the window's, and ends `done` with 120 read

#### Scenario: An existing connection reads its rest once
- **WHEN** the migration finds a mail stream made before the import
- **THEN** it has an import row, due within half an hour, that reads what the stream does not hold and then is `done`

#### Scenario: A restart resumes
- **WHEN** an import has read some pages and the process restarts
- **THEN** the next run reads on from the stored position, and what was stored is not stored again

#### Scenario: A history message has no raw bytes
- **WHEN** a history message is stored
- **THEN** its document has no `raw` blob, and its text, HTML and attachment blobs are stored

### Requirement: History never disturbs live sync
The import's runs SHALL be enqueued at a lower priority than a stream's own
run and under that run's ordering key, SHALL not read while the stream's live
run is due, SHALL take the provider's request budget only while half of it is
left for live sync, and SHALL record the provider's trouble on the import only
(its failures, a wait that doubles to an hour, a `retry_after` obeyed), never
on the connection's health.

#### Scenario: Live sync goes first
- **WHEN** a stream's live run is due when its import is dispatched
- **THEN** the import reads nothing and is made due again later, and reads once the live run has run

#### Scenario: A throttled history backs off quietly
- **WHEN** the provider answers a history page with 429
- **THEN** the import records one failure and waits at least twice its interval, and the connection's health stays `ok`

### Requirement: History pauses when the disk is nearly full
Before each run the import SHALL check the free bytes of the directory that
holds the stored mail (when local) and of `…__HISTORY__FREE_SPACE_PATHS`, and
SHALL pause (`paused`, `paused_for: low_disk`) while the least is below
`…__HISTORY__MIN_FREE_GIB` GiB (default 10; 0 turns the guard off), looking
again every five minutes and resuming when a fifth more than the minimum is
free. A path that cannot be read SHALL never pause it. Live sync SHALL never
be paused by it.

#### Scenario: A nearly full disk pauses and says so
- **WHEN** the free space is below the minimum
- **THEN** the import reads nothing, is `paused` with `paused_for: low_disk`, and the mailbox's view says so

#### Scenario: Space returning resumes it
- **WHEN** a paused import's disk has a fifth more than the minimum free
- **THEN** it reads on by itself and the paused state clears

### Requirement: History settings never stop the server
`CAMPBOOKS_CONNECTORS__HISTORY__ENABLED` (default true), `…__DAYS` (unset or
`all`: everything; 1 to 36500), `…__PAGES_PER_RUN` (1 to 100, default 6),
`…__INTERVAL_SECONDS` (30 to 86400, default 60), `…__MIN_FREE_GIB` (0 to
100000, default 10) and `…__FREE_SPACE_PATHS` SHALL each use their default,
with a warning naming the variable at startup, when set to something
unusable, and SHALL never stop the server. With `ENABLED=false` no import runs
and no progress is shown.

#### Scenario: An unusable value uses its default
- **WHEN** the server starts with `CAMPBOOKS_CONNECTORS__HISTORY__PAGES_PER_RUN=lots`
- **THEN** it starts, warns naming the variable and reads six pages a run

#### Scenario: History off
- **WHEN** `CAMPBOOKS_CONNECTORS__HISTORY__ENABLED=false`
- **THEN** no history page is read and the connection's streams show no `history`

#### Scenario: Limited by days
- **WHEN** `CAMPBOOKS_CONNECTORS__HISTORY__DAYS=150`
- **THEN** only messages received in the last 150 days are read

### Requirement: The mailbox shows where its older mail is
`connectors.list_connections` and `connectors.get_connection` SHALL show, on a
mail stream whose provider's history is read, `history` with its state
(`pending`, `running`, `paused`, `done`), `paused_for`, `messages_read`,
`oldest_at`, `started_at` and `finished_at`. The Mailboxes row SHALL say, in
en, pt-PT, es-ES and fr: "Older mail comes next" while pending, "Reading older
mail… N messages so far, back to <month year>" while running, "Older mail is
paused: the disk is nearly full. It goes on by itself once there is room."
while paused, and "All older mail is here, back to <month year>" when done
("There is no older mail to read" when there was none), and the list SHALL
refetch every ten seconds while an import runs. A mailbox that needs its member
SHALL say nothing of its history.

#### Scenario: Progress on the row
- **WHEN** an import has stored 18450 messages, the oldest received in March 2022
- **THEN** the row says "Reading older mail… 18,450 messages so far, back to March 2022"

#### Scenario: Paused for the disk
- **WHEN** the import is paused with `low_disk`
- **THEN** the row says older mail is paused because the disk is nearly full and that it goes on by itself
