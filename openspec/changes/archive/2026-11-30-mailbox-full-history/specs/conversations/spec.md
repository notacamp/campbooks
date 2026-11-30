## ADDED Requirements

### Requirement: Mail read from a mailbox's history is never analysed
A message that arrives in a change batch marked `history`
(campbooks-cloud#433) SHALL be stored `historical`, threaded and searchable,
and SHALL spend no model call and raise no attention: no `decide` pass (the
event consumer, its backlog and the needs backfill), no structured read of its
dates, no read when a member opens it, no taught rule acted on arrival, no
need raised on it (a need's candidate is the newest inbound message that is
not historical), no wake of the needs waiting on its sender, no
`member_replied`, no mirroring of its stream to the provider and no tracked
batch event. It SHALL still be announced as received, for search.

#### Scenario: A history batch asks no model
- **WHEN** the batch of a mailbox's history (`history: true`) is applied while the decide window would take its messages
- **THEN** every message is stored `historical`, the model is called zero times, and no decision, need, read, `need_changed` or `member_replied` event exists

#### Scenario: The same mail live is asked
- **WHEN** the same batch arrives without `history`
- **THEN** the model is asked about its messages

#### Scenario: A refresh never raises a need on it
- **WHEN** a need refresh, a wake or a backfill runs over a conversation made of historical messages
- **THEN** no need is raised

#### Scenario: Opening historical mail reads nothing
- **WHEN** a member opens a historical message
- **THEN** no model read is queued for it
