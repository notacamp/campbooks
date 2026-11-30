## 1. Contract and conversations

- [x] 1.1 `MessageChangeBatch.history` (schema, connectors, conversations)
- [x] 1.2 Migration: `conversations.messages.historical`
- [x] 1.3 `apply_changes`: historical rows; no taught rules, no need refresh, no wake, no tracked event, no mirroring
- [x] 1.4 Gates: `decide_message`, `read_structured`, `request_message_read`, `backfill_needs`, `needs::candidate`
- [x] 1.5 Tests: zero model calls, zero needs, zero attention events for a history batch; the live control

## 2. Connectors

- [x] 2.1 Migration: `connectors.history_imports`, trigger, existing streams
- [x] 2.2 Config: `CAMPBOOKS_CONNECTORS__HISTORY__*`, warnings, `deploy/.env.example`
- [x] 2.3 Dispatcher, job `connectors.read_history`, priority, ordering, budget (`take_leaving`), backoff
- [x] 2.4 Gmail history reader; Zoho history reader; history store without raw bytes
- [x] 2.5 Free-space guard (`BlobStore::local_root`, `nix`), pause and resume
- [x] 2.6 `StreamView.history`
- [x] 2.7 Tests: whole history, resumable, existing connection, live first, not before the window, disk pause and resume, off, `DAYS`, throttling, Zoho folders
- [ ] 2.8 IMAP and Microsoft history readers (follow-up, see proposal)

## 3. Client

- [x] 3.1 `HistoryLine` on the mailbox row; i18n en, pt-PT, es-ES, fr
- [x] 3.2 Stories and a recording scenario; tests

## 4. Last

- [x] 4.1 OpenAPI regenerated
- [x] 4.2 Client types regenerated
- [x] 4.3 Tracking plan: patch 0033, the job's Coverage row (no event: a history batch tracks nothing)
- [x] 4.4 Changelog entry file (`changelog/unreleased/`)
- [x] 4.5 `architecture.toml`: the history dispatcher's maintenance scope
- [ ] 4.6 Gates green
- [x] 4.7 UI verified at 375px and desktop (Storybook recording, demo data)
