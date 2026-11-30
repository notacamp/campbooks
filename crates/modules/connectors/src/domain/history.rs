//! A mailbox's whole history (campbooks-cloud#433): where the import of the
//! mail older than a stream's live window is, how it is scheduled, and the
//! free-space guard that pauses it.
//!
//! One row of `connectors.history_imports` per mail stream (made by a
//! trigger when the stream is, and by a migration for the streams of
//! mailboxes connected before). The row is the schedule: the one-minute
//! dispatcher ([`dispatch`]) enqueues `connectors.read_history` for the rows
//! that are due, a run pushes the row's `due_at` out again, and a run that
//! dies leaves the leased row, which comes due again.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use campbooks_kernel::{
    Result,
    jobs::{self, EnqueueOptions},
    tenancy::WorkspaceId,
};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

use super::model::StreamId;

/// How long a dispatched import's row stays out of the dispatcher's way.
pub const LEASE: TimeDelta = TimeDelta::minutes(15);

/// Most imports one dispatcher tick starts.
pub const DISPATCH_BATCH: i64 = 50;

/// The priority of an import's runs: below every live sync run (0), so a
/// worker that has both takes the live one.
pub const PRIORITY: i16 = -10;

/// Where the import is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waiting for the stream to finish reading its live window.
    #[default]
    Pending,
    /// Reading.
    Running,
    /// Waiting for something to change (see [`PausedFor`]).
    Paused,
    /// Every older message is stored.
    Done,
}

impl State {
    /// The database name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Paused => "paused",
            Self::Done => "done",
        }
    }

    /// Parse the database name (an unknown one reads as pending).
    pub fn parse(value: &str) -> Self {
        match value {
            "running" => Self::Running,
            "paused" => Self::Paused,
            "done" => Self::Done,
            _ => Self::Pending,
        }
    }
}

/// Why a paused import waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PausedFor {
    /// The disk that holds the stored mail is nearly full.
    LowDisk,
}

impl PausedFor {
    /// The database name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LowDisk => "low_disk",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        (value == "low_disk").then_some(Self::LowDisk)
    }
}

/// The import of one stream, as the API shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct HistoryView {
    /// Where it is.
    pub state: State,
    /// Why it waits, when `paused`.
    pub paused_for: Option<PausedFor>,
    /// Messages of the history stored so far.
    pub messages_read: i64,
    /// When the oldest message stored so far was received: how far back the
    /// import has got.
    pub oldest_at: Option<DateTime<Utc>>,
    /// When the import started reading.
    pub started_at: Option<DateTime<Utc>>,
    /// When it finished.
    pub finished_at: Option<DateTime<Utc>>,
}

/// An import's row.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Import {
    pub stream_id: StreamId,
    pub state: String,
    pub paused_reason: Option<String>,
    pub position: serde_json::Value,
    pub edge: DateTime<Utc>,
    pub messages_read: i64,
    pub oldest_at: Option<DateTime<Utc>>,
    pub failures: i32,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

impl Import {
    /// Where it is.
    pub fn state(&self) -> State {
        State::parse(&self.state)
    }

    /// As the API shows it.
    pub fn view(&self) -> HistoryView {
        HistoryView {
            state: self.state(),
            paused_for: self.paused_reason.as_deref().and_then(PausedFor::parse),
            messages_read: self.messages_read,
            oldest_at: self.oldest_at,
            started_at: self.started_at,
            finished_at: self.finished_at,
        }
    }
}

/// The import of `stream`, in the transaction's workspace.
pub async fn load(conn: &mut PgConnection, stream: StreamId) -> Result<Option<Import>> {
    Ok(sqlx::query_as::<_, Import>(
        "SELECT stream_id, state, paused_reason, position, edge, messages_read,
                oldest_at, failures, started_at, finished_at
           FROM connectors.history_imports WHERE stream_id = $1",
    )
    .bind(stream)
    .fetch_optional(conn)
    .await?)
}

/// The imports of `streams`, in the transaction's workspace.
pub async fn load_many(conn: &mut PgConnection, streams: &[StreamId]) -> Result<Vec<Import>> {
    let ids: Vec<uuid::Uuid> = streams.iter().map(|s| *s.as_uuid()).collect();
    Ok(sqlx::query_as::<_, Import>(
        "SELECT stream_id, state, paused_reason, position, edge, messages_read,
                oldest_at, failures, started_at, finished_at
           FROM connectors.history_imports WHERE stream_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(conn)
    .await?)
}

/// Make the import of `stream` due at `at`.
pub async fn set_due(conn: &mut PgConnection, stream: StreamId, at: DateTime<Utc>) -> Result<()> {
    sqlx::query(
        "UPDATE connectors.history_imports SET due_at = $2, updated_at = now()
          WHERE stream_id = $1 AND state <> 'done'",
    )
    .bind(stream)
    .bind(at)
    .execute(conn)
    .await?;
    Ok(())
}

/// What a read page leaves in the import's row.
#[derive(Debug, Clone)]
pub struct Progress {
    /// The adapter's position after the page.
    pub position: serde_json::Value,
    /// Messages the page stored.
    pub stored: i64,
    /// The oldest message the page stored.
    pub oldest: Option<DateTime<Utc>>,
    /// Every older message is stored.
    pub done: bool,
}

/// Record a page: the position, the count, how far back it got, and the
/// next run (`next`), or the end.
pub async fn record(
    conn: &mut PgConnection,
    stream: StreamId,
    progress: &Progress,
    next: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<()> {
    sqlx::query(
        "UPDATE connectors.history_imports
            SET state = CASE WHEN $3 THEN 'done' ELSE 'running' END,
                paused_reason = NULL,
                position = $2,
                messages_read = messages_read + $4,
                oldest_at = CASE
                    WHEN $5::timestamptz IS NULL THEN oldest_at
                    ELSE least(coalesce(oldest_at, $5), $5) END,
                failures = 0,
                due_at = $6,
                started_at = coalesce(started_at, $7),
                finished_at = CASE WHEN $3 THEN $7 ELSE NULL END,
                updated_at = now()
          WHERE stream_id = $1",
    )
    .bind(stream)
    .bind(&progress.position)
    .bind(progress.done)
    .bind(progress.stored)
    .bind(progress.oldest)
    .bind(next)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

/// Pause the import (`why`), to look again at `next`.
pub async fn pause(
    conn: &mut PgConnection,
    stream: StreamId,
    why: PausedFor,
    next: DateTime<Utc>,
) -> Result<()> {
    sqlx::query(
        "UPDATE connectors.history_imports
            SET state = 'paused', paused_reason = $2, due_at = $3, updated_at = now()
          WHERE stream_id = $1 AND state <> 'done'",
    )
    .bind(stream)
    .bind(why.as_str())
    .bind(next)
    .execute(conn)
    .await?;
    Ok(())
}

/// A run ended in trouble (the provider's, not the mail's): count it and
/// look again at `next`.
pub async fn failed(conn: &mut PgConnection, stream: StreamId, next: DateTime<Utc>) -> Result<()> {
    sqlx::query(
        "UPDATE connectors.history_imports
            SET failures = failures + 1, due_at = $2, updated_at = now()
          WHERE stream_id = $1 AND state <> 'done'",
    )
    .bind(stream)
    .bind(next)
    .execute(conn)
    .await?;
    Ok(())
}

/// How long to wait after `failures` runs in trouble in a row: `interval`,
/// doubled with each, at most an hour (a provider's own `retry_after`, when
/// longer, is waited for).
pub fn backoff(interval: u32, failures: i32, retry_after: Option<Duration>) -> TimeDelta {
    let doubled = i64::from(interval).saturating_mul(1_i64 << failures.clamp(0, 6));
    let wait = TimeDelta::seconds(doubled.min(3_600));
    retry_after
        .and_then(|d| TimeDelta::from_std(d).ok())
        .map_or(wait, |after| wait.max(after))
}

/// Whether the import reads `provider`'s mail: Gmail and Zoho today.
pub const fn supported(provider: super::model::Provider) -> bool {
    matches!(
        provider,
        super::model::Provider::Google | super::model::Provider::Zoho
    )
}

/// The job kind's name (`features::sync_stream::history::ReadHistory`).
pub const READ_HISTORY: &str = "connectors.read_history";

/// The payload of `connectors.read_history`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadHistoryPayload {
    /// The stream.
    pub stream: StreamId,
}

/// A run's enqueue options: one unfinished run per stream, below live sync,
/// and never alongside the stream's own sync run (the same ordering key).
pub fn run_options(workspace: WorkspaceId, stream: StreamId) -> EnqueueOptions {
    EnqueueOptions::for_workspace(workspace.to_string())
        .unique(format!("{READ_HISTORY}:{stream}"))
        .ordered_by(format!("{}:{stream}", super::schedule::SYNC_STREAM))
        .priority(PRIORITY)
}

/// Claim the imports due at `now` (at most [`DISPATCH_BATCH`]) whose stream
/// has read its live window, and enqueue their runs. Runs in the maintenance
/// scope, like the stream dispatcher (`schedule::dispatch`), and reads the
/// same kind of thing across workspaces: ids and times.
pub async fn dispatch(pool: &PgPool, now: DateTime<Utc>) -> Result<usize> {
    let mut tx = campbooks_kernel::db::begin_maintenance(pool).await?;
    let due: Vec<(WorkspaceId, StreamId)> = sqlx::query_as(
        "UPDATE connectors.history_imports h SET due_at = $2
          WHERE h.stream_id IN (
              SELECT stream_id FROM connectors.history_imports
               WHERE due_at <= $1 AND state <> 'done'
               ORDER BY due_at
               LIMIT $3
               FOR UPDATE SKIP LOCKED)
      RETURNING h.workspace_id, h.stream_id",
    )
    .bind(now)
    .bind(now + LEASE)
    .bind(DISPATCH_BATCH)
    .fetch_all(&mut *tx)
    .await?;
    for &(workspace, stream) in &due {
        jobs::enqueue_to_in::<crate::features::sync_stream::history::ReadHistory>(
            &mut tx,
            &workspace.to_string(),
            &ReadHistoryPayload { stream },
            run_options(workspace, stream),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(due.len())
}

// -- The free-space guard ---------------------------------------------------

/// The bytes free for non-privileged writes on the filesystem holding `path`
/// (`None` when it cannot be read).
#[allow(
    clippy::useless_conversion,
    reason = "the block counts are u32 on some platforms and u64 on others"
)]
pub fn free_bytes(path: &Path) -> Option<u64> {
    let stat = nix::sys::statvfs::statvfs(path).ok()?;
    let blocks = u64::from(stat.blocks_available());
    let size = u64::from(stat.fragment_size());
    Some(blocks.saturating_mul(size))
}

/// What the guard says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disk {
    /// Enough is free (or there is nothing to check).
    Enough,
    /// Less than the threshold is free: the import waits.
    Low,
}

/// Whether `free` bytes leave room to import: at least `min`, and once the
/// import is `paused`, a fifth more, so it does not flap at the line.
/// `None` (a path that cannot be read) never pauses, and `min` 0 is off.
pub fn room(free: Option<u64>, min: u64, paused: bool) -> Disk {
    let Some(free) = free else {
        return Disk::Enough;
    };
    if min == 0 {
        return Disk::Enough;
    }
    let needed = if paused {
        min.saturating_add(min / 5)
    } else {
        min
    };
    if free < needed {
        Disk::Low
    } else {
        Disk::Enough
    }
}

/// The least free space of `paths`, judged by [`room`].
pub fn check(paths: &[PathBuf], min: u64, paused: bool) -> Disk {
    let least = paths.iter().filter_map(|p| free_bytes(p)).min();
    room(least, min, paused)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn the_guard_pauses_below_the_minimum_and_resumes_a_fifth_above_it() {
        assert_eq!(room(Some(9 * GIB), 10 * GIB, false), Disk::Low);
        assert_eq!(room(Some(10 * GIB), 10 * GIB, false), Disk::Enough);
        // Paused: space returning to the line is not enough.
        assert_eq!(room(Some(10 * GIB), 10 * GIB, true), Disk::Low);
        assert_eq!(room(Some(11 * GIB), 10 * GIB, true), Disk::Low);
        assert_eq!(room(Some(12 * GIB), 10 * GIB, true), Disk::Enough);
    }

    #[test]
    fn the_guard_is_off_at_zero_and_never_pauses_on_a_path_it_cannot_read() {
        assert_eq!(room(Some(0), 0, false), Disk::Enough);
        assert_eq!(room(None, 10 * GIB, false), Disk::Enough);
        assert_eq!(check(&[], 10 * GIB, false), Disk::Enough);
        assert_eq!(
            check(&[PathBuf::from("/definitely/not/here")], u64::MAX, false),
            Disk::Enough
        );
    }

    #[test]
    fn a_real_directory_reports_its_free_space() {
        let free = free_bytes(&std::env::temp_dir()).expect("the temp directory is readable");
        assert!(free > 0);
        assert_eq!(
            check(&[std::env::temp_dir()], u64::MAX, false),
            Disk::Low,
            "no disk has that much free"
        );
        assert_eq!(check(&[std::env::temp_dir()], 1, false), Disk::Enough);
    }

    #[test]
    fn trouble_backs_off_by_doubling_to_an_hour_and_obeys_retry_after() {
        assert_eq!(backoff(60, 0, None), TimeDelta::seconds(60));
        assert_eq!(backoff(60, 1, None), TimeDelta::seconds(120));
        assert_eq!(backoff(60, 3, None), TimeDelta::seconds(480));
        assert_eq!(backoff(60, 40, None), TimeDelta::seconds(3_600));
        assert_eq!(
            backoff(60, 0, Some(Duration::from_mins(15))),
            TimeDelta::seconds(900)
        );
        assert_eq!(
            backoff(60, 1, Some(Duration::from_secs(5))),
            TimeDelta::seconds(120)
        );
    }
}
