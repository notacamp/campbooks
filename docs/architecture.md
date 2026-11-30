# Architecture

Campbooks is a **modular monolith**: one Rust API server composed from
domain modules, plus one TypeScript UI shipped to every platform through
Tauri. This page is the map; the *why* lives in `docs/adr/`.

```
                    ┌─────────────────────────────────────────────┐
  Web browser ──────┤ campbooks-server  (axum)                     │
  (cookie only)     │  /*       built web client + SPA fallback     │
                    │  /bff/*   session + OIDC code flow (ADR 0004) │
                    │  /api/v1/* resource server: JWT + scopes      │
  Tauri desktop ────┤  /openapi.json                                │
  Tauri iOS/Android │                                               │
  (token in OS      │  modules: system · conversations · schedule … │
   keychain, Rust)  └───────┬──────────────┬─────────────┬──────────┘
                            │              │             │
  External client ──OAuth──►│  Postgres    │  IdP        │  AI providers
  (client_credentials /     │  (+pgvector) │  (OIDC)     │  (OpenAI-compatible,
   auth code + PKCE)        │  schema per  │  ADR 0014   │   open-weight models,
                            │  module      │             │   ADR 0005)
```

## Repository layout

```
Cargo.toml                 workspace (kernel, ai, server, tracking-plan, crates/modules/*, xtask)
architecture.toml          module dependency allowlist, read by `cargo xtask arch`
crates/
  kernel/                  campbooks-kernel — config, errors (problem+json), db pool,
                           auth extractors, ids, clock, durable event bus and job
                           queue (schema `kernel`), blob storage, Module trait.
                           Depends on NO internal crate.
  ai/                      campbooks-ai — role-based AI gateway: decide (typed decision
                           model, ADR 0009), embed/complete/vision (OpenAI-compatible
                           protocol). Depends on kernel only.
  server/                  campbooks-server — the binary. Loads config, runs migrations,
                           composes modules into one router and one job registry,
                           serves OpenAPI, the web BFF (`/bff/*`, sessions in schema
                           `bff`) and, when CAMPBOOKS_WEB_DIR is set, the built web
                           client; runs as `all`, `api` or `worker`.
  tracking-plan/           campbooks-tracking-plan — the tracking plan's tooling (ADR 0020):
                           checks tracking/tracking-plan.xlsx and generates the typed
                           events and their JSON mirror. Depends on no internal crate.
  modules/
    system/                campbooks-system — health, version. The reference slice:
                           copy its shape for every new module.
    workspaces/            campbooks-workspaces — tenancy: users, workspaces, members
                           and roles, invitations, signup policy, security log;
                           implements the kernel's `Membership` port.
    connectors/            campbooks-connectors — connections to outside accounts,
                           credentials, the sync engine and the Gmail adapter;
                           implements the kernel's `GrantIntake` port; asks the
                           `OutboundRequests` port before it sends or changes mail.
    identity/              campbooks-identity — accounts and their ways in, provider
                           sign-in, and the in-process OAuth 2.1 issuer (ADR 0014).
    admin/                 campbooks-admin — instance administrators' profiles and the
                           admin audit trail (ADR 0015). Serves no route; profiles change
                           only through `campbooks-server admin`.
    search/                campbooks-search — one index over the records a member may
                           see, in Postgres (ADR 0016): kept current from events
                           through the kernel's `SearchSource` port; `search.query`.
    schedule/              campbooks-schedule — calendars (a member's own Campbooks
                           calendar and the provider calendars they connect), typed
                           events, the member's time zone and working hours, free time,
                           and the intents that write a change back to a provider.
                           Answers the kernel's `TimeZones`, `Availability` and
                           `CalendarRequests` ports (campbooks-cloud#42).
migrations/                <ts>_<module>__<desc>.sql, one Postgres schema per module;
                           <ts>_kernel__<desc>.sql for the kernel's `kernel` schema,
                           <ts>_bff__<desc>.sql for the web BFF's `bff` schema
openapi/openapi.json       generated, committed; the operation catalogue and the
                           contract for every client (ADR 0013)
openapi/admin.json         generated, committed; the admin API (ADR 0015), outside the
                           operation catalogue
openapi/events.json        generated, committed; the events catalogue
tracking/                  the tracking plan (tracking-plan.xlsx, the source of truth), its
                           generated mirror (tracking-plan.json) and the patches applied
                           to it (ADR 0020, docs/tracking.md)
xtask/                     `cargo xtask arch | openapi [--check] | events [--check] |
                           new-module | new-feature`
clients/                   pnpm workspace
  app/                     the one UI (React + TypeScript + Vite)
    src/app/               shell: entry, router, providers, module manifest
    src/lib/               business-agnostic toolbox (api client, ui, i18n, auth bridge)
    src/modules/<domain>/  1:1 with crates/modules/<domain>
    src-tauri/             Tauri 2 shell (desktop + iOS + Android); its own Cargo
                           workspace so GUI system deps never enter server CI
deploy/                    docker compose for self-hosters (server, postgres, optional AI)
openspec/                  specs (baseline) and changes (in flight)
docs/adr/                  numbered architecture decision records
```

## Anatomy of a module

A module is a Rust crate that hands the server one value:

```rust
// crates/modules/<domain>/src/lib.rs
pub fn module() -> campbooks_kernel::Module { … }   // name, scopes, router, background work
```

`cargo xtask new-module <name>` scaffolds one (crate, schema migration,
OpenSpec change, client module) and `cargo xtask new-feature <module>
<feature>` adds a slice. Inside it, code is sliced **by use case**, not by
layer:

```
crates/modules/mail/src/
  lib.rs                 module() + the public event types other modules may subscribe to
  features/
    list_threads/        mod.rs (handler + request/response + query) and tests
    send_message/
  domain/                types shared by several features of THIS module only
```

A feature owns everything it needs; when two features in one module share
something, it moves to `domain/`. Nothing is shared across modules except
through the kernel (types, events) — `cargo xtask arch` enforces it.

### Data

Every module owns a Postgres schema of its own name and touches nothing else.
Other modules' records are referenced by ID only (no cross-schema foreign
keys or joins). Two schemas belong to no module: `kernel`, the event log
and the job queue (ADR 0012), written only through the kernel's API; and
`bff`, the web BFF's sessions, owned by `campbooks-server`. `cargo xtask arch` checks that each migration touches only its owner's
schema. A read that needs data from two modules is composed in the
client, or by subscribing to the other module's events and keeping a local
projection.

**Tenancy in depth (ADR 0011).** Every workspace-owned table has a
`workspace_id` column, and queries filter on it. Behind that, Postgres
row-level security (enabled and forced) admits only the rows of the
workspace set for the transaction in `campbooks.workspace_id`:
`state.db.begin_for(workspace)` (`kernel::db::BeginFor`) for requests, and
`ctx.tx()` for jobs and event handlers. Superusers skip policies, so the
server never queries as the user it logs in with: migrations run first on a
connection of their own, then every pooled connection switches to the
runtime role `campbooks_app` (`CAMPBOOKS_DATABASE_ROLE`), which the kernel
migration creates. Each migration grants that role what its own tables need
and declares the policies of its workspace-owned tables (with
`nullif(current_setting('campbooks.workspace_id', true), '')::uuid`); a
server test fails if a table with a `workspace_id` column has no forced
policy, or if the runtime role cannot use a table. Module tests run under
the same role with `kernel::testing::app_role_pool`.

A transaction that sets no workspace sees nothing: no row of any table with
row-level security, the kernel's included (a server test checks every such
table). Work across workspaces (the job worker's claims, pruning, the blob
sweeper, replay, the admin's queue, the schedulers' dispatchers) runs in the
explicit **kernel scope**, `campbooks.kernel_scope = 'on'`, opened only by
`kernel::db::begin_kernel` or a job's `ctx.kernel_tx()`; outside the kernel,
only files listed under `[[access.kernel_scope]]` in `architecture.toml`
may call them (`cargo xtask arch`). Instance-wide events and jobs (no
workspace) can still be published and enqueued from a transaction that set
nothing: the kernel lifts it for that one insert.

### Files (blobs)

Message bodies (raw MIME), attachments and files are not stored in
Postgres but in object storage (ADR 0011), through `state.blobs`
(`kernel::blobs::BlobStore`): local disk by default, any S3-compatible
bucket otherwise (`CAMPBOOKS_BLOBS__*`). Blobs are content-addressed per
workspace (`<workspace>/<aa>/<sha256>`), so the same bytes are stored once.
A module `put`s the bytes (streamed and hashed; it gets a `BlobRef` of
hash, size and content type to keep on its record), then `attach`es the blob
to its record in the transaction that writes the record, and `detach`es it in
the transaction that removes it. The kernel's hourly `kernel.sweep_blobs`
deletes blobs nothing holds once `CAMPBOOKS_BLOBS__SWEEP_GRACE_HOURS` have
passed, and `purge_workspace` removes a deleted workspace's blobs (the
`workspaces.purge_workspace` job calls it when the grace period ends). The store
never serves blobs by URL: a module's download endpoint checks access, then
streams `get`.

### Endpoints and auth

The API is an OAuth 2.1 resource server (ADR 0004). A module declares its
scopes once (`<module>:<action>`, a `kernel::auth::ScopeName` type) and
lists them in `Module.scopes`. Every handler either requires one with the
`Scoped<S>` extractor and documents it with
`security(("bearer" = ["<scope>"]))`, or is explicitly public with
`security(())`. The extractor validates the bearer JWT against the IdP
configured by `CAMPBOOKS_AUTH__*` and yields the `Principal` (subject, kind,
client id, scopes, workspace, and a user's email and name). Bad tokens get
401, and missing scopes get 403. Whether the principal may see a given
record is the module's decision, and a read it may not see answers 404.

Workspace-owned resources live under `/api/v1/w/{workspace_id}/<module>/…`
(the workspace itself is `/api/v1/w/{workspace_id}`). Their handlers take
`kernel::tenancy::Workspace<S>` instead of `Scoped<S>`: after the token and
scope checks it reads the workspace from the path, requires a client
token's `workspace_id` claim to name it (and a user token that carries one,
from an app the person allowed in one workspace, to name it too), and asks
the `Membership` port —
a kernel trait the `workspaces` module implements and the server registers
in `AppState` — whether a user is a member, and with which role. Anything
else is 404. Handlers then open `state.db.begin_for(workspace.id)`. The path,
not a header, carries the workspace so URLs name it, generated clients must
pass it, and two tabs can work in two workspaces. Every operation's OpenAPI
`operation_id` is its catalogue name, `<module>.<verb>[_<noun>]` (ADR 0013). `campbooks-server scopes` prints the
catalogue the IdP mirrors. Module tests sign their own tokens with
`kernel::testing::TestIdp`.

### Ownership and access (ADR 0017)

Who may do what is declared once and checked in one place. Each module
lists its resource types in `Module.resources` (`kernel::authz::ResourceType`),
and each type declares:

- its tenancy;
- its owner: the member who created or connected it, the workspace's
  owners, the account, or nobody;
- the actions its owner takes: `read`, `write`, `delete`, `send`, `share`,
  `disconnect`, `create`;
- its sharing: grants to a workspace role, to a role in its container (an
  inbox's `reader` < `sender` < `manager`), to client tokens (always an
  explicit, narrower grant), or to anyone (public types).

The module also implements `ResourceFacts`. It answers, in the caller's
workspace transaction, whether one instance exists, who owns it, its
container, the caller's role there, and whether it is kept read-only.

Every handler then asks `authz::require(&state, &mut tx, &access, Action::Write, &resource, || reason)`
(or `require_type` for lists and creations, `require_account` for a
person's own records). The kernel answers from the catalogue and the facts.
It is deny by default: anyone who may not read a resource gets the same
404 as for one that does not exist, and 403 means "you see it, but may not
do that". Workspace owners and admins get nothing inside an inbox they are
not in. Row-level security (above) remains the second layer, now also on
the kernel's own tables. Every operation declares `x-campbooks.access =
{resource, action}`. `cargo xtask arch` fails an undeclared operation, a
handler that never asks, module code querying workspace tables outside a
workspace transaction, and an event nobody consumes without a stated reason.
The server's access matrix tests check every resource type × caller ×
action and every operation × caller.

### Operations: the catalogue (ADR 0013)

The generated OpenAPI document is the one list of what Campbooks can do.
There is no other registry: the command menu, the assistant's tools,
automation steps and MCP all read it. An operation is an ordinary handler
whose `#[utoipa::path]` carries three things besides its route and
responses:

```rust
#[utoipa::path(
    post,
    path = "/api/v1/conversations/threads/{id}/archive",
    operation_id = "conversations.archive",            // <module>.<verb>[_<noun>], never renamed
    security(("bearer" = ["conversations:write"])),    // or security(()) when public
    extensions(("x-campbooks" = json!(Operation::command(Risk::Low)
        .undo("conversations.unarchive")               // the inverse, itself an operation
        .automation()                                  // rules may call it
        .assistant()                                   // the assistant may call it
        .mcp()                                         // AI agents may call it, over MCP
        .records(["conversations.thread"])))),         // the record types it touches
    responses(…),
)]
```

`Operation::query()` starts a read (no mutation, low risk) and
`Operation::command(risk)` a write; both expose nothing to automation or the
assistant until opted in. High-risk operations always need the user's
confirmation. Undo is an operation, named in `undo`, which the activity log
offers; shortcuts and labels belong to the client, keyed by `operationId`.
`cargo xtask arch` fails unless every operation has an `operationId`
prefixed by the module whose router serves it (and unique), a complete
`x-campbooks` block whose `records` are the module's own, explicit security,
`mutates` matching the method (POST/PUT/PATCH/DELETE vs GET/HEAD), and an
`undo` naming an existing mutating operation. An operation that opts MCP in
must also be low-risk, a `{workspace_id}` route answering JSON, never
`secret_once`, need only MCP scopes (`kernel::operations::MCP_SCOPES`, an
allowlist), name each input once, and, when it changes data, name an MCP
undo or be a reversal `cargo xtask arch` lists with its reason.

**Calling an operation from inside.** Automation, the assistant and MCP
agents run built-in behaviour with `kernel::operations::invoke(&state, Invocation)`:
the `operationId`, the input (path parameters by name; with a JSON body, its
declared query parameters go to the query and the rest is the body; without
one, the rest is the query), the principal it acts for, the caller kind
(`Caller::Automation`, `Assistant` or `Mcp`) and, for `{workspace_id}`
routes, the workspace. A handler sees who invoked it
(`Workspace::invoked_by`), so a step that must be the person's own click
(sending mail, saying yes to a rule) refuses every invoked call; each kind
has its own rate-limit bucket, and what it tracks names it as the actor
(`assistant`, `automation`, `agent`), on behalf of the person. The kernel
refuses operations that do not opt the caller in, unconfirmed high-risk
calls, and mutating calls without an idempotency key; then it dispatches a
request through the very router HTTP traffic reaches, with the principal
attached in-process (nothing outside the process can set it), so the
handler's scope, membership and record checks apply unchanged. The server
builds that router with `kernel::operations::compose`.

**Idempotency.** One layer in front of every module route honours
`Idempotency-Key` on mutating operations (decided by the catalogue; no
per-operation opt-out): the first request's response is stored in
`kernel.idempotency` for 24 hours and replayed for an identical retry
(`Idempotency-Replayed: true`); a different request with the same key is
422, one still running is 409, and one that ended without a stored answer (its
process died, it hit the 30 s time limit, which answers 503 `request_timed_out`,
or its client hung up) is never run again (409 `idempotency_outcome_unknown`
once abandoned). Keys
belong to the authenticated caller (a
person through one app: the web app and each app acting for them keep
separate keys): row-level security admits a key only to a transaction
naming its caller, which only the layer opens. Server errors and auth
failures release the key. GET and HEAD ignore the header. An operation
declaring `x-campbooks.secret_once` (its answer shows a secret once) has no
answer below 400 stored: a replay of its key is 409
`idempotency_secret_shown_once`. `cargo xtask arch` requires the flag, or a
listed reason, on any mutating operation answering a field named like a
secret (`secret`, `token`, `ticket`, `password`, `*url`). The
kernel's `kernel.prune_idempotency` schedule deletes expired keys hourly,
in the kernel scope.

**Irreversible effects need a domain guard.** Idempotency runs an operation at
most once per key when its answer is lost, but a 5xx answered after a commit
releases the key (campbooks-cloud#266, parked). So an operation with an
irreversible external effect (a send, a change at a mail provider, a payment)
has its own guard, a state machine or a unique key on the effect, and never
relies on the `Idempotency-Key` alone. Mail's guard is the draft's send state.
A keyed request body is at most 10 MiB (the layer holds it to hash it): a
larger upload is stored in its own unkeyed step (blobs are content addressed)
and attached by reference in a small keyed operation.

**Record references.** A module that points at another module's record
stores a `kernel::RecordRef { type, id }`, with `type` =
`<module>.<record>`, never a foreign key.

### Cross-module communication

1. **Events (default).** A module declares its events as `DomainEvent` types
   (`NAME` = `<module>.<event>`, an explicit schema `VERSION`, the
   `workspace` they belong to, and `WORKSPACE_SCOPED` when they are
   instance-wide) and publishes them **in the transaction that
   makes the change**: `state.events.publish(&mut tx, &event)`. That writes
   the event to the retained log `kernel.events` and one job per registered
   consumer to `kernel.jobs` (fan-out at publish time), so an event exists
   exactly when its change does, and every consumer runs it at least once,
   even across restarts. A consumer is an `EventHandler` type named
   `<module>.<handler>`, registered in the module's `background`
   (`Background::new().on_event::<H>()`). Its database work goes through
   `ctx.tx()`, which carries the workspace (`campbooks.workspace_id`) and
   commits together with the delivery being marked done. The publisher
   declares each event type with `Background::new().publishes::<E>()` (`E`
   also derives `utoipa::ToSchema`); that lists it in the generated
   `openapi/events.json` (name, version, workspace-scoped, payload JSON
   Schema), which `cargo xtask events --check` keeps current. `cargo xtask
   arch` fails when a handler consumes an event no module publishes, or at
   another version. To rebuild a
   projection, `campbooks-server events replay <consumer> --since …`
   re-delivers logged events.
2. **Allowlisted dependency (exception).** If a module truly needs another's
   API, add `[[allow]] from = "x" to = "y" reason = "…"` to
   `architecture.toml`. Reviewed like an ADR.

### Languages (server side)

The server speaks the caller's language (`en`, `pt-PT`, `es-ES`, `fr`).
`kernel::i18n::Locale` is resolved per request, lazily: the user's saved
choice (the `LocalePreference` port, implemented by `workspaces` over
`users.locale`; `NULL` until they choose), then the first
`Accept-Language` entry we ship (`pt-BR` → `pt-PT`, `es-MX` → `es-ES`),
then `en`. A handler that renders text takes `locale: Locale` as an
extractor; jobs have no request, so a job that renders text carries the
recipient's `Locale` in its payload.

Text lives in one catalogue per crate, `i18n/<locale>.json` next to its
`Cargo.toml`, in the client's i18next format (nested keys, `{{name}}`,
plural forms `_one`/`_many`/`_other` chosen by `count` with CLDR rules),
embedded with `pub static MESSAGES: Catalogue = campbooks_kernel::catalogue!("<module>")`
and rendered with `MESSAGES.t(locale, "key", &[("name", value.into())])`
(falling back to English, then to the key). Errors carry a `Reason`,
`MESSAGES.reason("last_owner")`: problem+json then has a stable `code`, and
the kernel's `localize` middleware (installed by `compose` around the
idempotency layer, and by the server for its fallbacks) renders `title` and
`detail` in the request's locale with `Content-Language`. `cargo xtask i18n`
keeps every catalogue at parity.

### Background work

Anything that should not run inside a request — provider sync, the AI pass,
projections, maintenance — is a `Job` type (`NAME` = `<module>.<job>`, a
`QUEUE`, `MAX_ATTEMPTS`) registered with `.job::<J>()` and enqueued in a
transaction with `jobs::enqueue(&mut tx, &job, options)`. Options give it a
workspace, a delay, a priority, a `unique_key` (at most one unfinished job per
kind and key) or an `ordering_key` (jobs sharing it run one at a time, in
order). Both keys are per workspace, with instance-wide work as one more: a
workspace cannot hold or delay another workspace's key.
Recurring work is `.schedule::<J>(every)`; each tick runs once however many
workers run. A handler returns `JobError::Retry` (backoff with jitter) or
`JobError::Fatal` (marked failed and kept for inspection, 30 days by
default: `CAMPBOOKS_JOBS__FAILED_RETENTION_DAYS`; the event log is pruned
after `CAMPBOOKS_EVENTS__RETENTION_DAYS`, 90 by default, except events still
being delivered). Workers claim jobs
fairly across workspaces, lease them while they run, and reclaim jobs whose
worker died. The design and its trade-offs are ADR 0012.

### Process roles

One binary, `campbooks-server`, runs as:

| Command | Runs | Use |
| --- | --- | --- |
| `all` (default) | API + job worker | self-hosting, development; what the image runs |
| `api` | HTTP API, BFF, web client | scale on requests |
| `worker` | event deliveries, jobs, schedules | scale on queue depth |

Any number of `api` and `worker` processes share one database. The worker is
tuned with `CAMPBOOKS_JOBS__*` (concurrency, per-workspace limit, poll
interval, lease, retention, shutdown grace, retry backoff). A third role,
`sync`, arrives with the connectors (ADR 0011).

### Telemetry

Spans are `tracing` spans, bridged to OpenTelemetry by the server; metrics
use the OpenTelemetry metrics API. The kernel gives every request a server
span (route template, status, request id, `workspace.id` and
`principal.kind` recorded by the `Workspace`/`Scoped` extractors), every job
attempt a consumer span linked to whoever enqueued it, and the IdP fetch a
client span; `campbooks-ai` does the same for each provider call. Outbound
calls carry the trace on with `kernel::telemetry::inject`. A module adds
spans with `tracing::info_span!` like anywhere else, and **never puts
personal data or secrets in a span field, log field or metric attribute**,
nor ids in metric attributes. Nothing is exported unless
`CAMPBOOKS_TELEMETRY__OTLP_ENDPOINT` (OTLP/HTTP) or
`CAMPBOOKS_TELEMETRY__METRICS_ADDR` (a Prometheus page on its own port) is
set; see `deploy/README.md` → Monitoring.

### AI calls

A module asks `campbooks-ai` for a **role**, never a vendor (ADR 0005).
`embed`, `complete` and `vision` use the OpenAI-compatible protocol. `decide`
is typed (ADR 0009): `Gateway::decide(ctx, state, questions)` takes a compact
state built by the module and `choice` / `score` / `noul` questions, and
returns one answer per question with a probability per option and a
confidence. It is served by Laya over `laya-serve` (`protocol = laya`, the
default) or by an instruct model through a JSON-schema adapter
(`protocol = openai`, probabilities from logprobs when available). Questions
are checked before any call (at most 20 options: split larger sets into a
coarse choice and a fine one). Probabilities pass through a per (question
type, option count) temperature, from config today and refitted from user
corrections later. A module acts on an answer only through
`answer.accept_if(threshold)` and asks the user below it.

**Mail stays on the instance's network unless the operator opts in.** Every
call that carries content (`chat`, `embed`, `decide`) goes through
`AiConfig::provider_for_content`: a role whose base URL is off the
instance's network (anything but a loopback or private address, `localhost`,
a single-label compose name, or a host in `CAMPBOOKS_AI__INTERNAL_HOSTS`;
never decided by DNS) is refused with `Error::ExternalContentRefused` unless
`CAMPBOOKS_AI__<ROLE>__EXTERNAL_CONTENT=allow`. The health probe sends no
content and runs for every configured role. Provider error bodies are never
kept (`Error::Status` holds the code only), and errors that would quote data
are described by kind through `campbooks_kernel::redact` (a serde error's
category and position, a Postgres error's SQLSTATE, constraint and table).

The model is one **strategy** among several behind
`campbooks_ai::decide::strategy::Strategy`, which all return the same
`Answer` plus the reasons for it (for the UI's "Why?"): the facts
(`decide::signals::facts`, the only deterministic strategy: list and
automation headers, addresses, authentication results, attachment media
types, never an email's text, and only ever a "no", ADR 0018), k nearest
neighbours over the workspace's own corrections (`decide::knn`, on the
`embed` role or a model-free lexical embedder), the `decide` model (Laya,
Jev, or an instruct model), and a `Cascade` of them that asks each later
stage only the questions still open. Which strategy answers which question,
and from which confidence, is measured by `cargo xtask eval decide` on a
fictional labelled set (`crates/ai/evals/decide/mail-triage/`); the
conversations module's policy is pinned to the committed baseline's `facts`
and `jev` runs, and CI checks that the offline strategies hold it.

## Clients

One React/TypeScript UI, three delivery targets (ADR 0003):

| Target | How it talks to the API | Where tokens live |
| --- | --- | --- |
| Web | `/bff/*` on the same origin, httpOnly cookie | server session store |
| Desktop (macOS/Windows/Linux) | Tauri command → Rust HTTP client | OS keychain |
| iOS / Android / tablets | Tauri command → Rust HTTP client | Keychain / Keystore |

`src/lib/api` hides the difference behind one typed client generated from
`openapi/openapi.json`, so modules never know which target they run on.

Screens are composed from the design system, `@notacamp/ui` in `clients/ui`
(three-layer tokens, themes, components, the shortcut engine), through
`src/lib/ui` and `src/lib/shortcuts` (Campbooks' components and shortcut
catalogue on top); modules use them through `lib/ui/index.ts` and style nothing
themselves. See [`design-system.md`](design-system.md).

The web target is served by `campbooks-server` itself (ADR 0006): the release
image builds `clients/app` and sets `CAMPBOOKS_WEB_DIR`, so UI and API share
one origin and port.

### The change feed (ADR 0011)

Clients keep a cache per workspace and follow a stream of what changed
instead of refetching lists (`openspec/changes/change-feed/`). A
`DomainEvent` declares the records its change touched
(`fn changes() -> Vec<Change>`: a `RecordRef` and `upsert`/`delete`, ids
only); `publish` records them in `kernel.changes` in the same transaction.
The `kernel.sequence_changes` job numbers a workspace's changes densely, in
commit order (a shared/exclusive advisory-lock pair: producers never wait
for it, it never numbers past a producer still in flight), so a cursor is
never skipped. `GET /api/v1/w/{workspace_id}/changes` (`changes.stream`,
`workspaces:read`) streams them as Server-Sent Events from a cursor
(`Last-Event-ID` or `?after=`), filtered by the scopes of the read
operations that return each record type and, for records inside a
container, by the kernel's `Visibility` port; the web app reaches it through
`/bff/api/…` unchanged. Frames never carry record contents. On the client,
`lib/api/changes` turns frames into TanStack Query invalidations: query keys
are `[operationId, params]` (`operationKey`) and `records.gen.ts` (generated
from `x-campbooks.records`) says which operations read which record types.
A module whose events change records says so in `changes()`; nothing else
is needed for its screens to stay current.

### Search (ADR 0016)

The `search` module keeps one index, in its own schema, of the records other
modules let it search: *groups* (what a result is shown as, a conversation,
inside a container such as an inbox) and their *entries* (the text inside,
its messages). It learns that something changed from the owning module's
ordinary events (ids only), then reads the record's current state through
the kernel's `SearchSource` port (`kernel::search`), which the owning module
implements and the server registers with `AppState::with_search_sources`.
Text is matched with Postgres full-text search in the four shipped languages
(accents ignored by `unaccent`; `pg_trgm` for partial names and addresses).
At query time, results are limited to the containers the `Visibility` port
lists for the caller (`visible_containers`) and to record types the caller
holds a read scope for (`operations::ReadRules`, shared with the change
feed). A workspace's index is built in the background on its first event or
query, by paging through the same port.

### The web BFF

`campbooks-server` signs browsers in itself (ADR 0004,
`openspec/changes/web-bff/`). `/bff/login` runs the OIDC authorization-code
flow with PKCE as the confidential client `campbooks-web`; `/bff/callback`
validates the ID token (with the kernel's JWKS cache) and starts a session.
Sessions live in Postgres schema `bff`: the cookie value only as a hash, the
access, refresh and ID tokens encrypted (AES-256-GCM, key derived from
`CAMPBOOKS_SECRET_KEY`), as are a started sign-in's PKCE verifier and nonce.
The runtime role holds no privilege on these tables: the BFF reaches them
through `SECURITY DEFINER` functions in schema `bff`, each acting on the one
session a presented cookie's hash names, one sign-in, or one account
(campbooks-cloud#212). Like the kernel's rate-limit functions, they run as
`campbooks_definer`, a role that cannot log in, owns no table and holds only
the privileges their statements need, never as the migration login
(campbooks-cloud#214). The browser gets one `HttpOnly`, `SameSite=Strict`
`__Host-campbooks_session` cookie and nothing else. `/bff/api/*` attaches the
session's access token (refreshed just before it expires, once per session
however many requests race) and runs the request through the API router in
the same process; the API validates it like any client's token. Unsafe
methods need the `X-Campbooks-CSRF` header and a same-origin request.
`/bff/session` tells the client who is signed in; `/bff/logout` and the IdP's
back-channel logout end sessions; `bff.prune_sessions` deletes ended ones.
Settings are `CAMPBOOKS_BFF__*` (see `deploy/.env.example`).

### Campbooks as its own identity provider (ADR 0014)

The `identity` module is an OAuth 2.1 authorization server and OIDC
provider inside the server, on the app's origin: discovery at
`/.well-known/openid-configuration`, keys at `/oauth2/jwks`, and
`/oauth2/{authorize,token,revoke,end_session}`; provider round trips and the
sign-in screens' actions under `/auth/*`. It runs while
`CAMPBOOKS_AUTH__ISSUER` is unset or names the app's own origin (an outside
OIDC issuer, if one is configured, serves the instance and these endpoints
answer 404). Its protocol endpoints are mounted beside the BFF, not in the
operation catalogue. The API's verifier reads its Ed25519 keys
in-process (`kernel::auth::KeySource`), and the BFF reaches its token endpoint
through its router rather than the network; both are otherwise the same code
path any outside client and resource server would use. A new person's
provider sign-in asks for their mailbox in the same consent; `identity` holds
that grant until they put it in a workspace, then hands it to `connectors`
through the kernel's `GrantIntake` port (`kernel::connections`), which
`connectors` implements.

Clients other than the web app (slice S4) are stored in `identity.clients`,
under forced row-level security with a second policy for the protocol path:
a workspace's own clients (`client_credentials`, or sign-in apps), clients
that registered themselves (RFC 7591, `/oauth2/register`) and clients known
by their metadata document (an `https` `client_id`, fetched through an SSRF
guard). Every one of them, the native app included, gets a code only after
the person allows it on the consent screen (`/consent`); the answer is
remembered only for an exact `https` redirect, never for a loopback or
custom-scheme one (RFC 8252 §8.6). A third party's token is bound to the
workspace the person picked (`workspace_id`) and may hold no `identity:*`
scope nor `admin:access`. Access tokens name one resource URI as `aud`
(RFC 8707): the API's, `<origin>/api` (the default), or the MCP server's,
`<origin>/mcp`, which a client asks for with `resource=<origin>/mcp`. A
grant stays for the resource it was authorized for, each resource refuses
the other's tokens (the kernel's `TokenVerifier::for_audience`), and an MCP
token holds only scopes a third party may hold, whoever the client is.
`/.well-known/oauth-protected-resource/api` and `…/mcp` describe them
(RFC 9728), and the API's Bearer challenges point at the first, so an MCP
agent that knows only the API's URL finds the issuer.

**The MCP server** (`crates/modules/mcp`, campbooks-cloud#426) is a second
resource of the same issuer, `<origin>/mcp`, with its own audience (a token
for one resource is refused by the other) and metadata at
`/.well-known/oauth-protected-resource/mcp`. It is MCP's Streamable HTTP
transport, stateless and JSON only, hand-rolled: one JSON-RPC message per
`POST /mcp`, no session, no event stream (`GET` is 405). Every POST carries
a bearer token verified by the API's verifier (revocation included) for that
audience, bound to the one workspace the person allowed the agent in (or a
workspace's own client); an `Origin` other than the instance's is 403. Its
tools are generated from the catalogue, one per operation opting MCP in
(`tasks.create` is the tool `tasks_create`, its input schema the operation's
path, query and body inputs as one object), and a token sees and calls only
those its scopes allow. A call runs `invoke` as `Caller::Mcp` in the bound
workspace: exactly the power of the same operation over the API, never a
send, nothing that reaches other people, and a change's result names the
tool that takes it back; tokens need MCP scopes only (`campbooks_mcp::tools::ALLOWED_SCOPES`). The module adds no operation and owns no schema; the
server merges its router when the issuer runs, unless
`CAMPBOOKS_MCP__ENABLED=off`.

Endpoints anyone can call are
rate-limited per client address through `kernel::rate_limit`, whose
counters the runtime role reaches only through the kernel's
`kernel.take_rate_limit` and `kernel.prune_rate_limits` functions.

### Instance administration (ADR 0015)

An administrator is a user whose identity account has an **admin profile**
in the `admin` module: a set of `kernel::admin::Permission`s (`super`
implies all). The module serves no route; profiles are written only by
`campbooks-server admin grant|revoke|list|log`, on the migration login, and
the runtime role may only read profiles and append to `admin.actions`. The
rest of the system reads them through the kernel ports `AdminProfiles` and
`AdminAudit`, which the server wires to the `admin` module.

A module offers admin operations through `Module.admin_router`, at
`/admin/v1/<module>/…`. The server serves them as a separate API with its own
document, `openapi/admin.json`, never merged into `openapi/openapi.json`, so
`kernel::operations::invoke`, automation, the assistant and MCP cannot reach
them. Each handler takes `kernel::admin::Admin<P>`: a user's bearer token
with the `admin:access` scope (which the built-in issuer grants to
first-party clients only) and a profile allowing `P`, else **404** like an
unknown route; then a sign-in at most an hour old (`auth_time`), else 401
`admin_reauth_required`. The `kernel::admin::audit` middleware records every
request that passed the profile check. The web app reaches the admin API
through `/bff/admin/*`, like `/bff/api/*`; its Admin section lives in
`clients/app/src/app/admin/`, with panels contributed by client modules.

Admin reads across workspaces open `kernel::db::begin_admin` (only an
`AdminGrant` from `Admin<P>` can), which turns on the setting that
admin-read row-level-security policies check, on metadata tables only;
content tables never get one, and a server test pins the list. `cargo xtask
arch` keeps it that way: the admin module owns no operation, admin
operations sit under their module's prefix with the `admin` security scheme
and a known `x-campbooks-admin.permission`, and only the admin module and the
server's CLI name schema `admin`, only the kernel the admin-read setting.

## Domains and scaling

The module list, each module's language, how they talk and the order they
ship in are in [`domain-map.md`](domain-map.md). How the system scales — one
binary in `api`/`worker`/`sync` roles, connectors producing change streams,
projections from the event log, blobs in object storage, and the platform
seams every module declares — is in ADRs 0008, 0010, 0011 and 0012.
