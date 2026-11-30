//! `connectors.read_history` — a mailbox's whole history
//! (campbooks-cloud#433): after a mail stream has read its live window, this
//! reads everything older, newest first, a few pages a run, into the same
//! index and the same change batches (marked `history`), so the older mail is
//! stored, threaded and searchable and nothing more.
//!
//! - **Below live sync.** Its runs are enqueued at a lower priority and under
//!   the stream's own ordering key, so one never overlaps a sync run of the
//!   same stream; it only starts when the stream is not due for a live run,
//!   is healthy and is not throttled; and it takes the provider's request
//!   budget only while half of it is left over (`schedule::take_leaving`).
//! - **Resumable.** The position (a page token, a folder and an offset…) is
//!   stored with each page in the transaction that stores the page, so a
//!   restart reads on from there; what is already stored is skipped.
//! - **Paced.** A run reads at most the configured pages and a bounded time;
//!   the next is due an interval later; trouble backs off, doubling.
//! - **Careful with the disk.** It pauses while the disk that holds the
//!   stored mail is nearly full and says so (the import's `paused_for`).
//!
//! A failure of the import never fails the job, never touches the stream's
//! health and never reaches the member: it backs off and looks again.

use std::time::{Duration, Instant};

use campbooks_kernel::{
    JobContext, JobError, blobs::BlobStore, db::BeginFor as _, jobs::JobHandler, redact,
    tenancy::WorkspaceId,
};
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{PgPool, Postgres, Transaction};

use super::{SyncStream, Target, load, replace_labels};
use crate::{
    config::HistorySettings,
    contract::{BATCH_CONTENT_TYPE, MessageChange, MessageChangeBatch},
    deps::Deps,
    domain::{
        credentials::{self, TokenError},
        emit, health,
        history::{
            self, Disk, Import, PausedFor, Progress, READ_HISTORY, ReadHistoryPayload, State,
        },
        model::{Health, InboxId, Phase, Provider, StreamId},
        schedule::{self, Rate},
    },
    gmail::{self, Reader},
    mail::{HistoryPage, IndexOp, ReadError},
    provider::ProviderError,
    zoho,
};

/// The longest one run reads for, whatever its pages: it holds a worker.
const RUN_LIMIT: Duration = Duration::from_secs(45);

/// How long a paused import waits before looking at the disk again.
const DISK_RECHECK: TimeDelta = TimeDelta::minutes(5);

/// How long an import waits when the stream cannot be read now (it needs the
/// member, is paused, or is still reading its live window).
const NOT_YET: TimeDelta = TimeDelta::minutes(10);

/// Runs `connectors.read_history`.
#[derive(Debug, Clone)]
pub struct ReadHistory {
    sync: SyncStream,
}

impl ReadHistory {
    /// The job handler, composed with the module's dependencies.
    pub fn new(deps: Deps) -> Self {
        Self {
            sync: SyncStream::new(deps),
        }
    }
}

impl JobHandler for ReadHistory {
    type Payload = ReadHistoryPayload;
    const NAME: &'static str = READ_HISTORY;
    const QUEUE: &'static str = "sync";
    // Never retried by the queue: the import backs itself off.
    const MAX_ATTEMPTS: u32 = 1;

    async fn run(&self, ctx: &mut JobContext, payload: ReadHistoryPayload) -> Result<(), JobError> {
        let workspace: WorkspaceId = ctx
            .workspace()
            .and_then(|w| w.parse().ok())
            .ok_or_else(|| JobError::fatal("history enqueued outside a workspace"))?;
        let settings = self.sync.deps.config.history.settings();
        let now = self.sync.deps.clock.now();
        if let Err(err) = self
            .import(ctx, workspace, payload.stream, &settings, now)
            .await
        {
            tracing::warn!(
                %workspace,
                stream = %payload.stream,
                error = %redact::error(&err),
                "reading a mailbox's history failed; trying again later"
            );
            let wait = history::backoff(settings.interval_seconds, 1, None);
            // On its own: the failed run's transaction is not trusted.
            let mut tx = ctx.pool().begin_for(workspace).await?;
            history::failed(&mut tx, payload.stream, now + wait).await?;
            tx.commit().await?;
        }
        Ok(())
    }
}

impl ReadHistory {
    /// One run: whether the import may go on, then pages until one of the
    /// run's limits or the end.
    #[allow(
        clippy::too_many_lines,
        reason = "one run read top to bottom: may it go on, then the pages"
    )]
    async fn import(
        &self,
        ctx: &mut JobContext,
        workspace: WorkspaceId,
        stream: StreamId,
        settings: &HistorySettings,
        now: DateTime<Utc>,
    ) -> Result<(), JobError> {
        let Some(target) = load(ctx, workspace, stream).await? else {
            return Ok(()); // Disconnected meanwhile.
        };
        let Some(import) = import_of(ctx.pool(), workspace, stream).await? else {
            return Ok(());
        };
        if import.state() == State::Done {
            return Ok(());
        }
        let interval = TimeDelta::seconds(i64::from(settings.interval_seconds));
        if !settings.enabled {
            return later(ctx.pool(), workspace, stream, now + TimeDelta::days(1)).await;
        }
        // Not now: the stream is not ready (still reading its live window),
        // needs the member, is paused or throttled.
        let Some(inbox) = target.inbox else {
            return later(ctx.pool(), workspace, stream, now + NOT_YET).await;
        };
        if target.paused
            || target.health == Health::NeedsReauth
            || target.phase != Phase::Incremental
        {
            return later(ctx.pool(), workspace, stream, now + NOT_YET).await;
        }
        if let Some(until) = target.throttled_until.filter(|until| *until > now) {
            return later(ctx.pool(), workspace, stream, until).await;
        }
        // A provider whose history is not read yet (campbooks-cloud#433), or
        // one this instance does not offer.
        if !history::supported(target.provider) {
            return later(ctx.pool(), workspace, stream, now + TimeDelta::days(30)).await;
        }
        if !self.configured(&target) {
            return later(ctx.pool(), workspace, stream, now + TimeDelta::days(1)).await;
        }
        // Live sync first: a stream that is due for a run (or whose run is
        // waiting for a worker) is read by that run.
        if live_run_due(ctx.pool(), workspace, stream, now).await? {
            return later(ctx.pool(), workspace, stream, now + interval).await;
        }
        // The disk.
        let paused = import.state() == State::Paused;
        let mut paths = settings.free_space_paths.clone();
        paths.extend(ctx.state().blobs.local_root().map(ToOwned::to_owned));
        if history::check(&paths, settings.min_free_bytes, paused) == Disk::Low {
            if !paused {
                tracing::warn!(
                    %workspace,
                    stream = %stream,
                    "the disk is nearly full: the history import pauses until space is free"
                );
            }
            let mut tx = ctx.pool().begin_for(workspace).await?;
            history::pause(&mut tx, stream, PausedFor::LowDisk, now + DISK_RECHECK).await?;
            tx.commit().await?;
            return Ok(());
        }
        let started = Instant::now();
        let mut position = import.position.clone();
        let mut failures = import.failures;
        let mut pages = 0;
        loop {
            if pages >= settings.pages_per_run || started.elapsed() >= RUN_LIMIT {
                return later(ctx.pool(), workspace, stream, now + interval).await;
            }
            // The next page: its budget first.
            match self.take_budget(ctx, workspace, &target).await? {
                Ok(()) => {}
                Err(wait) => {
                    let wait = TimeDelta::from_std(wait).unwrap_or(interval).max(interval);
                    return later(ctx.pool(), workspace, stream, now + wait).await;
                }
            }
            let read = self
                .read(ctx, workspace, &target, &import, &position, settings, now)
                .await;
            let page = match read {
                Ok(Some(page)) => page,
                // Nothing to read with now (the grant, the provider): a
                // wait, recorded.
                Ok(None) => {
                    return later(ctx.pool(), workspace, stream, now + NOT_YET).await;
                }
                Err(ReadError::Provider(err)) => {
                    failures = failures.saturating_add(1);
                    let retry_after = match &err {
                        ProviderError::RateLimited { retry_after } => *retry_after,
                        _ => None,
                    };
                    let wait = history::backoff(settings.interval_seconds, failures, retry_after);
                    tracing::info!(
                        %workspace, stream = %stream, failures,
                        "the provider refused a history page; backing off"
                    );
                    let mut tx = ctx.pool().begin_for(workspace).await?;
                    history::failed(&mut tx, stream, now + wait).await?;
                    tx.commit().await?;
                    return Ok(());
                }
                Err(other) => return Err(JobError::retry(other.to_string())),
            };
            pages += 1;
            let done = page.done;
            position = page.position.clone();
            // (A page cut short by a byte budget or a run's download limit
            // is read again, from the same position, by the next pass of
            // this loop: what it stored is held by then.)
            self.apply(ctx, workspace, &target, inbox, page, now + interval, now)
                .await?;
            if done {
                tracing::info!(%workspace, stream = %stream, "a mailbox's history is read");
                return Ok(());
            }
        }
    }

    /// Whether this instance reads `target`'s provider.
    fn configured(&self, target: &Target) -> bool {
        let deps = &self.sync.deps;
        match target.provider {
            Provider::Google => deps.google.is_some(),
            Provider::Zoho => deps.zoho.is_some(),
            Provider::Microsoft | Provider::Imap | Provider::Notion => false,
        }
    }

    /// Take a page's request budget, leaving half of what the provider
    /// allows for live sync.
    async fn take_budget(
        &self,
        ctx: &JobContext,
        workspace: WorkspaceId,
        target: &Target,
    ) -> Result<Result<(), Duration>, JobError> {
        let _ = workspace;
        let config = &self.sync.deps.config;
        let (key, cost, rate) = match target.provider {
            Provider::Google => (
                target.provider.as_str().to_owned(),
                gmail::UNITS_PER_RUN,
                Rate::per_second(config.google.units_per_second),
            ),
            Provider::Zoho => {
                // A listing and the downloads of a run, as much as half of
                // the login's minute allows: the rest is live sync's.
                let per_minute = config.zoho.requests_per_minute;
                (
                    schedule::connection_budget(target.connection),
                    u32::try_from(1 + zoho::read::MAX_NEW)
                        .unwrap_or(u32::MAX)
                        .min(per_minute / 2)
                        .max(1),
                    Rate::per_minute(per_minute),
                )
            }
            Provider::Microsoft | Provider::Imap | Provider::Notion => {
                return Ok(Ok(()));
            }
        };
        Ok(schedule::take_leaving(ctx.pool(), &key, cost, rate, half(rate)).await?)
    }

    /// One page from the provider. `None` when the grant cannot be used now.
    #[allow(clippy::too_many_arguments, reason = "one call site; distinct values")]
    async fn read(
        &self,
        ctx: &mut JobContext,
        workspace: WorkspaceId,
        target: &Target,
        import: &Import,
        position: &serde_json::Value,
        settings: &HistorySettings,
        now: DateTime<Utc>,
    ) -> Result<Option<HistoryPage>, ReadError> {
        let deps = &self.sync.deps;
        let floor = settings
            .days
            .map(|days| now - TimeDelta::days(i64::from(days)));
        match target.provider {
            Provider::Google => {
                let Some(google) = deps.google.clone() else {
                    return Ok(None);
                };
                let token =
                    match credentials::access_token(ctx.pool(), deps, workspace, target.connection)
                        .await
                    {
                        Ok(token) => token,
                        Err(TokenError::NeedsReauth(_)) => return Ok(None),
                        Err(TokenError::Provider(err)) => return Err(err.into()),
                        Err(TokenError::Database(err)) => return Err(err.into()),
                    };
                let state = ctx.state().clone();
                let reader = Reader {
                    gmail: google.gmail(&token),
                    pool: ctx.pool(),
                    blobs: &state.blobs,
                    workspace,
                    stream: target.stream,
                    phase: Phase::Incremental,
                    cursor: gmail::Cursor::default(),
                    now,
                    backfill_days: deps.config.gmail.backfill_days,
                    max_message_bytes: deps.config.gmail.max_message_bytes,
                    run_budget_bytes: deps.config.gmail.run_budget_bytes,
                    history: true,
                };
                let position = gmail::Position::from_value(position);
                reader
                    .read_history(&position, import.edge, floor)
                    .await
                    .map(Some)
            }
            Provider::Zoho => {
                let Some(zoho) = deps.zoho.clone() else {
                    return Ok(None);
                };
                let Some(centre) = target
                    .provider_server
                    .as_deref()
                    .and_then(|server| zoho.centre(server))
                else {
                    return Ok(None);
                };
                let token =
                    match credentials::access_token(ctx.pool(), deps, workspace, target.connection)
                        .await
                    {
                        Ok(token) => token,
                        Err(TokenError::NeedsReauth(_)) => return Ok(None),
                        Err(TokenError::Provider(err)) => return Err(err.into()),
                        Err(TokenError::Database(err)) => return Err(err.into()),
                    };
                let position = zoho::read::HistoryPosition::from_value(position);
                let state = ctx.state().clone();
                let reader = zoho::read::Reader {
                    mail: zoho.mail(&centre, &token, &target.mailbox_key),
                    pool: ctx.pool(),
                    blobs: &state.blobs,
                    workspace,
                    stream: target.stream,
                    phase: Phase::Incremental,
                    cursor: zoho::read::Cursor {
                        folders: position.folders.clone(),
                        ..zoho::read::Cursor::default()
                    },
                    now,
                    config: &deps.config.zoho,
                    labels: None,
                    history: true,
                };
                reader
                    .read_history(&position, import.edge, floor)
                    .await
                    .map(Some)
            }
            Provider::Microsoft | Provider::Imap | Provider::Notion => Ok(None),
        }
    }

    /// Store a page, and where the import got, in one transaction.
    #[allow(clippy::too_many_arguments, reason = "one call site; distinct values")]
    async fn apply(
        &self,
        ctx: &JobContext,
        workspace: WorkspaceId,
        target: &Target,
        inbox: InboxId,
        page: HistoryPage,
        next: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<(), JobError> {
        let state = ctx.state().clone();
        let key = workspace.to_string();
        let (stored, oldest) = tally(&page.index);
        let progress = Progress {
            position: page.position,
            stored,
            oldest,
            done: page.done,
        };
        let batch = batch_blob(&state.blobs, &key, inbox, page.changes).await?;
        let mut tx: Transaction<'static, Postgres> = ctx.pool().begin_for(workspace).await?;
        // The connection before the stream (removal's order).
        health::lock(&mut tx, target.connection).await?;
        if let Some(labels) = &page.labels {
            replace_labels(&mut tx, workspace, target.stream, labels).await?;
        }
        emit::apply_index(&mut tx, &state, workspace, target.stream, page.index).await?;
        if let Some((blob, count)) = &batch {
            emit::store_batch(
                &mut tx,
                &state,
                workspace,
                target.stream,
                inbox,
                blob,
                "history",
                *count,
                now,
            )
            .await?;
        }
        history::record(&mut tx, target.stream, &progress, next, now).await?;
        tx.commit().await?;
        Ok(())
    }
}

/// Half of what a budget holds: what live sync keeps.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a rate's burst is a small positive number of units"
)]
fn half(rate: Rate) -> u32 {
    (rate.per_second * rate.burst_seconds / 2.0) as u32
}

/// The import row of `stream`.
async fn import_of(
    pool: &PgPool,
    workspace: WorkspaceId,
    stream: StreamId,
) -> Result<Option<Import>, JobError> {
    let mut tx = pool.begin_for(workspace).await?;
    let import = history::load(&mut tx, stream).await?;
    tx.commit().await?;
    Ok(import)
}

/// Look at the import again at `at`.
async fn later(
    pool: &PgPool,
    workspace: WorkspaceId,
    stream: StreamId,
    at: DateTime<Utc>,
) -> Result<(), JobError> {
    let mut tx = pool.begin_for(workspace).await?;
    history::set_due(&mut tx, stream, at).await?;
    tx.commit().await?;
    Ok(())
}

/// Whether the stream's live run is due now (or overdue): that run goes
/// first.
async fn live_run_due(
    pool: &PgPool,
    workspace: WorkspaceId,
    stream: StreamId,
    now: DateTime<Utc>,
) -> Result<bool, JobError> {
    let mut tx = pool.begin_for(workspace).await?;
    let due: Option<DateTime<Utc>> =
        sqlx::query_scalar("SELECT due_at FROM connectors.sync_due WHERE stream_id = $1")
            .bind(stream)
            .fetch_optional(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(due.is_some_and(|due| due <= now))
}

/// How many messages `index` stores, and the oldest received.
fn tally(index: &[IndexOp]) -> (i64, Option<DateTime<Utc>>) {
    let mut stored = 0;
    let mut oldest: Option<DateTime<Utc>> = None;
    for op in index {
        if let IndexOp::Insert { internal_date, .. } = op {
            stored += 1;
            oldest = Some(oldest.map_or(*internal_date, |o| o.min(*internal_date)));
        }
    }
    (stored, oldest)
}

/// The batch document of `changes` for `inbox`, stored as a blob: marked
/// `history` (and `backfill`: its streams are never mirrored). `None` when
/// the page stored nothing.
async fn batch_blob(
    blobs: &BlobStore,
    workspace: &str,
    inbox: InboxId,
    changes: Vec<MessageChange>,
) -> Result<Option<(campbooks_kernel::blobs::BlobRef, usize)>, JobError> {
    if changes.is_empty() {
        return Ok(None);
    }
    let count = changes.len();
    let mut batch = MessageChangeBatch::new(inbox, changes);
    batch.backfill = true;
    batch.history = true;
    let bytes = serde_json::to_vec(&batch)
        .map_err(|e| JobError::fatal(format!("encoding a batch: {}", redact::json(&e))))?;
    let blob = blobs.put(workspace, bytes, BATCH_CONTENT_TYPE).await?;
    Ok(Some((blob, count)))
}

#[cfg(test)]
mod tests;
